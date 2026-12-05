//! Bounded display sampling from the shared full-precision RGB image.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use pancake::image_io::RgbImage;
use pancake::preview::{Quality, Raster};
use pancake::runtime::SelectedRuntime;
use slint::wgpu_30::wgpu;
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use slint_interpreter::{ComponentInstance, Struct, Value};

/// Read the viewer extent measured by Slint in physical pixels.
/// # Errors
/// Returns an unavailable workspace binding or nonnumeric dimension.
pub(super) fn viewport(window: &ComponentInstance) -> Result<[u32; 2], String> {
    let Value::Struct(size) = window
        .get_property("preview-viewport")
        .map_err(|error| error.to_string())?
    else {
        return Err("The preview viewport is unavailable.".into());
    };
    let axis = |name| {
        size.get_field(name)
            .cloned()
            .and_then(|value| u32::try_from(value).ok())
            .ok_or_else(|| format!("The preview viewport {name} is unavailable."))
    };
    Ok([axis("width")?, axis("height")?])
}

/// A raster covers each physical axis up to the original's resolution.
pub(super) fn covers(
    [width, height]: [u32; 2],
    [image_width, image_height]: [u32; 2],
    [view_width, view_height]: [u32; 2],
) -> bool {
    pancake_ui::covers_viewport(
        width,
        height,
        image_width,
        image_height,
        view_width,
        view_height,
    )
}

/// Downsample into a bounded color preview, retaining native geometry metadata.
#[derive(Clone, Debug, Default)]
pub struct Preview {
    /// Pixel raster consumed only by the renderer.
    pub picture: Image,
    /// Native image width.
    pub width: u32,
    /// Native image height.
    pub height: u32,
}

impl Preview {
    /// Copy an oriented source image to bounded display storage.
    ///
    /// # Errors
    ///
    /// Returns an error if the frame's geometry or sample access is inconsistent.
    pub fn new(frame: &RgbImage, viewport: [u32; 2]) -> Result<Self, String> {
        Ok(PreviewRaster::viewer(frame, viewport)?.into_preview())
    }

    /// Check whether the bitmap can still be shown after a resize.
    fn covers(&self, viewport: [u32; 2]) -> bool {
        let size = self.picture.size();
        covers(
            [size.width, size.height],
            [self.width, self.height],
            viewport,
        )
    }

    /// Represent the display samples and their native geometry in the workspace.
    pub(super) fn into_source(self) -> Value {
        self.with_index(-1)
    }

    /// Publish the pixels and the source ordinal that produced them together.
    pub(super) fn with_index(self, index: i32) -> Value {
        self.into_source_state(index, false)
    }

    /// Publish a raster or a definitive thumbnail decode failure.
    pub(super) fn into_source_state(self, index: i32, failed: bool) -> Value {
        let fields = [
            ("failed".into(), failed.into()),
            ("picture".into(), self.picture.into()),
            ("width".into(), self.width.into()),
            ("height".into(), self.height.into()),
            ("index".into(), index.into()),
        ];
        Value::Struct(fields.into_iter().collect::<Struct>())
    }
}

/// Transfer diagnostic pixels to Slint without changing viewer geometry.
///
/// # Errors
///
/// Returns a dimension conversion error.
pub(super) fn effect_image(
    [width, height]: [usize; 2],
    pixels: &[[u8; 4]],
) -> Result<Image, String> {
    effect_raster([width, height], pixels).map(Image::from_rgba8)
}

/// Copy a checked raster into storage transferable to Slint's event thread.
///
/// # Errors
///
/// Returns an invalid length or an unsupported display dimension.
pub(super) fn effect_raster(
    [width, height]: [usize; 2],
    pixels: &[[u8; 4]],
) -> Result<SharedPixelBuffer<Rgba8Pixel>, String> {
    if width.checked_mul(height) != Some(pixels.len()) {
        return Err("Result view raster does not match its dimensions.".into());
    }
    Ok(SharedPixelBuffer::clone_from_slice(
        pixels.as_flattened(),
        display_dimension(width)?,
        display_dimension(height)?,
    ))
}

/// Source samples and native geometry, transferable to the Slint event thread.
#[derive(Clone, Debug)]
pub(super) struct PreviewRaster {
    /// Oriented display samples with no connection to renderer resources.
    raster: SharedPixelBuffer<Rgba8Pixel>,
    /// Native source width.
    width: u32,
    /// Native source height.
    height: u32,
}

impl PreviewRaster {
    /// Sample a source for its filmstrip tile.
    /// # Errors
    /// Returns a sample or source geometry mismatch.
    pub(super) fn thumbnail(frame: &RgbImage) -> Result<Self, String> {
        Self::new(frame, Quality::Thumbnail)
    }

    /// Sample a source to cover the viewer's physical pixel dimensions.
    /// # Errors
    /// Returns a sample or source geometry mismatch.
    pub(super) fn viewer(frame: &RgbImage, viewport: [u32; 2]) -> Result<Self, String> {
        Self::new(frame, Quality::Viewport(viewport))
    }

    /// Decode a file for viewing, preserving its physical extent and native geometry.
    /// # Errors
    /// Returns a decode, display buffer, or source geometry error.
    pub(super) fn source(path: &Path, viewport: [u32; 2]) -> Result<Self, String> {
        let (raster, [width, height]) = Raster::source(path, viewport)?;
        Self::from_raster(&raster, width, height)
    }

    /// Keep the original geometry separately from the sampled raster.
    /// # Errors
    /// Returns a sample or source geometry mismatch.
    fn new(frame: &RgbImage, quality: Quality) -> Result<Self, String> {
        Self::from_raster(
            &Raster::sample(frame, quality)?,
            display_dimension(frame.width())?,
            display_dimension(frame.height())?,
        )
    }

    /// Transfer display samples into the pixel buffer passed to Slint.
    /// # Errors
    /// Returns an inconsistent or unrepresentable display raster.
    fn from_raster(raster: &Raster, width: u32, height: u32) -> Result<Self, String> {
        Ok(Self {
            raster: effect_raster(raster.size, &raster.pixels)?,
            width,
            height,
        })
    }

    /// Check whether the bitmap can still be shown after a resize.
    pub(super) fn covers(&self, viewport: [u32; 2]) -> bool {
        covers(
            [self.raster.width(), self.raster.height()],
            [self.width, self.height],
            viewport,
        )
    }

    /// Count the sampled pixels held by the decoder.
    pub(super) fn pixels(&self) -> u64 {
        u64::from(self.raster.width()).saturating_mul(u64::from(self.raster.height()))
    }

    /// Attach the native renderer image on the view thread.
    pub(super) fn into_preview(self) -> Preview {
        Preview {
            picture: Image::from_rgba8(self.raster),
            width: self.width,
            height: self.height,
        }
    }
}

/// Convert one supported raster dimension to the toolkit representation.
/// # Errors
/// Returns a representation error for an oversized axis.
fn display_dimension(axis: usize) -> Result<u32, String> {
    u32::try_from(axis).map_err(|error| format!("Preview dimension: {error}"))
}

/// Identity of an unchanged source or an immutable result representation.
#[derive(Debug, Eq, PartialEq)]
pub enum ImageKey {
    /// The identity of a regular source and its actual current filesystem stamp.
    Source {
        /// Absolute source path from the ordered catalog.
        path: PathBuf,
        /// Most recent content modification.
        modified: SystemTime,
        /// Current byte count.
        bytes: u64,
    },
    /// Retained stack ordinal.
    Result(usize),
}

impl ImageKey {
    /// Recheck a real source before reusing any already-produced preview.
    ///
    /// # Errors
    ///
    /// Returns an inaccessible source or a metadata inspection error.
    pub fn source(path: &Path) -> Result<Self, String> {
        let metadata = path
            .metadata()
            .map_err(|error| format!("{}: {error}", path.display()))?;
        let modified = metadata.modified().map_err(|error| error.to_string())?;
        Ok(Self::Source {
            path: path.to_path_buf(),
            modified,
            bytes: metadata.len(),
        })
    }
}

/// Least recently used display rasters, limited to four entries and 64 MiB.
#[derive(Debug)]
pub(super) struct Recent<T>(VecDeque<(ImageKey, T, u64)>);

impl<T> Default for Recent<T> {
    fn default() -> Self {
        Self(VecDeque::new())
    }
}

impl<T: Clone> Recent<T> {
    /// Reuse only a raster with enough samples for the current viewport.
    pub(super) fn get(&mut self, key: &ImageKey, usable: impl Fn(&T) -> bool) -> Option<T> {
        let index = self
            .0
            .iter()
            .position(|(identity, raster, _)| identity == key && usable(raster))?;
        let entry = self.0.remove(index)?;
        let raster = entry.1.clone();
        self.0.push_back(entry);
        Some(raster)
    }

    /// Remember a display raster if it fits the budget alongside any recent entries.
    pub(super) fn remember(&mut self, key: ImageKey, raster: T, pixels: u64) {
        const CAPACITY: usize = 4;
        const PIXEL_BUDGET: u64 = 16 * 1024 * 1024;
        if pixels > PIXEL_BUDGET {
            return;
        }
        self.0.retain(|(identity, _, _)| *identity != key);
        let mut total = pixels.saturating_add(self.0.iter().map(|(_, _, count)| count).sum());
        while self.0.len() >= CAPACITY || total > PIXEL_BUDGET {
            let Some((_, _, count)) = self.0.pop_front() else {
                break;
            };
            total = total.saturating_sub(count);
        }
        self.0.push_back((key, raster, pixels));
    }

    /// Release non-visible previews from a replaced collection.
    pub(super) fn clear(&mut self) {
        self.0.clear();
    }
}

/// Renderer images for recent results and comparison sources.
///
/// The viewer can additionally reference its two displayed images and stage
/// one new raster. These lifetimes are independent of full-precision results.
#[derive(Debug, Default)]
pub struct Cache {
    /// Least recently accessed previews first.
    entries: Recent<Preview>,
    /// Shared renderer handles for the lifetime of this workspace.
    device: Option<PreviewDevice>,
}

impl Cache {
    /// Cache textures on the active Slint device, or rasters on software.
    #[must_use]
    pub fn for_runtime(runtime: Option<&SelectedRuntime>) -> Self {
        let device = runtime
            .and_then(SelectedRuntime::wgpu_setup)
            .map(|setup| PreviewDevice {
                device: setup.device.clone(),
                queue: setup.queue.clone(),
            });
        Self {
            device,
            ..Self::default()
        }
    }

    /// Retrieve a prior preview or render exactly one current frame.
    ///
    /// # Errors
    ///
    /// Returns a failed preview build or inconsistent cache access.
    pub fn get(
        &mut self,
        key: ImageKey,
        viewport: [u32; 2],
        build: impl FnOnce() -> Result<Preview, String>,
    ) -> Result<Preview, String> {
        if let Some(picture) = self.entries.get(&key, |picture| picture.covers(viewport)) {
            return Ok(picture);
        }
        let mut picture = build()?;
        if let Some(device) = &self.device {
            picture.picture = device.retain(&picture.picture)?;
        }
        let size = picture.picture.size();
        self.entries.remember(
            key,
            picture.clone(),
            u64::from(size.width).saturating_mul(u64::from(size.height)),
        );
        Ok(picture)
    }

    /// Remove previews from the replaced source and result collections.
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

/// Device-local resources never outlive their owning viewer session.
#[derive(Debug)]
struct PreviewDevice {
    /// The exact device Slint uses for its presentation surfaces.
    device: wgpu::Device,
    /// The matching queue, so resource creation precedes any frame that samples it.
    queue: wgpu::Queue,
}

impl PreviewDevice {
    /// Retain the same bounded display samples as one native Slint texture.
    ///
    /// # Errors
    ///
    /// Returns an invalid raster or a texture import error.
    fn retain(&self, image: &Image) -> Result<Image, String> {
        let size = image.size();
        let max_dimension = self.device.limits().max_texture_dimension_2d;
        if size.width > max_dimension || size.height > max_dimension {
            return Ok(image.clone());
        }
        let raster = image.to_rgba8().ok_or("Preview raster is unavailable.")?;
        let row_bytes = raster
            .width()
            .checked_mul(4_u32)
            .ok_or("Preview upload row is too large.")?;
        let size = wgpu::Extent3d {
            width: raster.width(),
            height: raster.height(),
            depth_or_array_layers: 1,
        };
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Pancake Stacker viewer preview"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        self.queue.write_texture(
            texture.as_image_copy(),
            raster.as_bytes(),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row_bytes),
                rows_per_image: None,
            },
            size,
        );
        Image::try_from(texture).map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests;
