//! Bounded readers for immutable donor samples and their embedded profiles.

use std::sync::Arc;

use crate::image_io::RgbImage;

/// Native donors larger than this are streamed to a temporary backing file.
pub const DONOR_RESIDENT_LIMIT: usize = 16 * 1024 * 1024;
/// Read this many adjacent RGB pixels per storage request.
pub const PAGE_PIXELS: usize = 4096;

/// Immutable, random-access donor provider. Coordinates are post-orientation.
pub trait RasterBacking: std::fmt::Debug + Send + Sync {
    /// Read a consecutive range of checked RGB pixels from the backing store.
    ///
    /// # Errors
    /// Returns an unavailable storage page or a short read.
    fn read(&self, first: usize, pixels: &mut [[f32; 3]]) -> Result<(), String>;
}

/// A donor resident in working memory or backed by an event-owner storage adapter.
#[derive(Clone, Debug)]
pub(super) enum RasterData {
    /// Direct access to the automatic result or a small immutable donor.
    Resident(Arc<RgbImage>),
    /// Metadata and reference to bounded page storage.
    Paged(Arc<Paged>),
}

/// Shared temporary backing with a small, disposable cache of real samples.
#[derive(Debug)]
pub(super) struct Paged {
    /// Upright raster dimensions.
    size: [usize; 2],
    /// Embedded RGB profile, when the original specified one.
    profile: Option<Vec<u8>>,
    /// Platform file reader.
    backing: Box<dyn RasterBacking>,
    /// Cache restricted to four most recently used RGB pages.
    cache: std::sync::Mutex<std::collections::VecDeque<Page>>,
}

/// Contiguous samples in a bounded page.
#[derive(Debug)]
struct Page {
    /// Starting pixel index in the oriented donor.
    first: usize,
    /// Exact donor values, including finite negative and extended samples.
    pixels: Vec<[f32; 3]>,
}

impl RasterData {
    /// Construct a checked immutable raster and its cache.
    ///
    /// # Errors
    /// Rejects unsupported dimensions or profile sizes.
    pub(super) fn paged(
        size: [usize; 2],
        profile: Option<Vec<u8>>,
        backing: Box<dyn RasterBacking>,
    ) -> Result<Self, String> {
        let [w, h] = size;
        if w == 0
            || h == 0
            || w > 32_768
            || h > 32_768
            || w.saturating_mul(h) > 50_000_000
            || profile
                .as_ref()
                .is_some_and(|bytes| bytes.len() > 4 * 1024 * 1024)
        {
            return Err("The donor exceeds its supported raster or profile size.".into());
        }
        Ok(Self::Paged(Arc::new(Paged {
            size,
            profile,
            backing,
            cache: std::sync::Mutex::default(),
        })))
    }

    /// Color profile copied from the donor.
    pub(super) fn profile(&self) -> Option<&[u8]> {
        match self {
            Self::Resident(image) => image.icc_profile(),
            Self::Paged(paged) => paged.profile.as_deref(),
        }
    }

    /// Dimensions after orientation.
    pub(super) fn size(&self) -> [usize; 2] {
        match self {
            Self::Resident(image) => [image.width(), image.height()],
            Self::Paged(paged) => paged.size,
        }
    }

    /// Raster bytes requiring resident storage before a donor can be admitted.
    pub(super) fn resident_bytes(&self) -> usize {
        match self {
            Self::Resident(image) => size_of_val(image.samples()),
            Self::Paged(_) => PAGE_PIXELS
                .saturating_mul(4)
                .saturating_mul(size_of::<[f32; 3]>()),
        }
    }

    /// Return the exact sample, drawing from a cached page if disk-backed.
    ///
    /// # Errors
    /// Rejects an invalid offset or a failed storage read.
    pub(super) fn pixel(&self, index: usize) -> Result<[f32; 3], String> {
        match self {
            Self::Resident(image) => image
                .samples()
                .as_chunks::<3>()
                .0
                .get(index)
                .copied()
                .ok_or_else(|| "The raster sample is outside the donor.".into()),
            Self::Paged(paged) => paged.pixel(index),
        }
    }

    /// Visit one bounded page of pixels at a time during project publication.
    ///
    /// # Errors
    /// Returns read, range, or writer errors.
    pub(super) fn pages(
        &self,
        mut emit: impl FnMut(&[[f32; 3]]) -> Result<(), String>,
    ) -> Result<(), String> {
        match self {
            Self::Resident(image) => {
                for page in image.samples().as_chunks::<3>().0.chunks(PAGE_PIXELS) {
                    emit(page)?;
                }
            }
            Self::Paged(paged) => {
                let [w, h] = paged.size;
                let end = w.saturating_mul(h);
                let mut pixels = vec![[0.0; 3]; PAGE_PIXELS];
                for first in (0..end).step_by(PAGE_PIXELS) {
                    let page = pixels
                        .get_mut(..end.saturating_sub(first).min(PAGE_PIXELS))
                        .ok_or("Invalid storage page.")?;
                    paged.backing.read(first, page)?;
                    emit(page)?;
                }
            }
        }
        Ok(())
    }
}

impl Paged {
    /// Resolve one cached page. Failed reads cannot create valid black pixels.
    ///
    /// # Errors
    /// Returns invalid storage offsets or a host read failure.
    fn pixel(&self, index: usize) -> Result<[f32; 3], String> {
        let [w, h] = self.size;
        let end = w.saturating_mul(h);
        if index >= end {
            return Err("The raster sample is outside the donor.".into());
        }
        let first = index.saturating_sub(index % PAGE_PIXELS);
        let mut cache = self
            .cache
            .lock()
            .map_err(|_| "The retouch storage cache is unavailable.")?;
        let cached = cache.iter().position(|page| page.first == first);
        let page = if let Some(cached) = cached {
            cache.remove(cached).ok_or("Invalid cached donor page.")?
        } else {
            let mut pixels = vec![[0.0; 3]; end.saturating_sub(first).min(PAGE_PIXELS)];
            self.backing.read(first, &mut pixels)?;
            if pixels.iter().flatten().any(|value| !value.is_finite()) {
                return Err("Retouch storage returned a nonfinite sample.".into());
            }
            Page { first, pixels }
        };
        let result = page
            .pixels
            .get(index.saturating_sub(first))
            .copied()
            .ok_or("Incomplete donor page.")?;
        cache.push_front(page);
        cache.truncate(4);
        drop(cache);
        Ok(result)
    }
}

/// A private, automatically cleaned up disk-backed raster on desktop.
#[cfg(not(target_family = "wasm"))]
#[derive(Debug)]
struct FileBacking(std::sync::Mutex<std::fs::File>);

#[cfg(not(target_family = "wasm"))]
impl RasterBacking for FileBacking {
    /// Decode unchanged native-endian float samples in the sealed scratch file.
    fn read(&self, first: usize, pixels: &mut [[f32; 3]]) -> Result<(), String> {
        use std::io::{Read as _, Seek as _};

        let offset = first
            .checked_mul(size_of::<[f32; 3]>())
            .and_then(|bytes| u64::try_from(bytes).ok())
            .ok_or("Donor file offset is out of range.")?;
        let mut file = self.0.lock().map_err(|_| "Donor storage is unavailable.")?;
        let _position = file
            .seek(std::io::SeekFrom::Start(offset))
            .map_err(|error| error.to_string())?;
        file.read_exact(bytemuck::cast_slice_mut(pixels))
            .map_err(|error| error.to_string())
    }
}

/// Spill large decoded donors without retaining a second permanent raster.
///
/// # Errors
/// Returns disk space, placement, or input size errors.
#[cfg_attr(
    target_family = "wasm",
    expect(
        clippy::missing_const_for_fn,
        reason = "Native donor admission can spill to disk"
    ),
    expect(
        clippy::unnecessary_wraps,
        reason = "Share a fallible admission contract with native"
    )
)]
pub(super) fn store(image: Arc<RgbImage>) -> Result<RasterData, String> {
    #[cfg(not(target_family = "wasm"))]
    if size_of_val(image.samples()) > DONOR_RESIDENT_LIMIT {
        use std::io::Write as _;
        let mut file = tempfile::tempfile().map_err(|error| error.to_string())?;
        file.write_all(bytemuck::cast_slice(image.samples()))
            .map_err(|error| error.to_string())?;
        return file_storage(
            [image.width(), image.height()],
            image.icc_profile().map(<[u8]>::to_vec),
            file,
        );
    }
    Ok(RasterData::Resident(image))
}

/// Use a sealed native file as the read-only backing for a decoded donor.
/// # Errors
/// Returns invalid geometry or oversized profile.
#[cfg(not(target_family = "wasm"))]
pub(super) fn file_storage(
    size: [usize; 2],
    profile: Option<Vec<u8>>,
    file: std::fs::File,
) -> Result<RasterData, String> {
    RasterData::paged(
        size,
        profile,
        Box::new(FileBacking(std::sync::Mutex::new(file))),
    )
}
