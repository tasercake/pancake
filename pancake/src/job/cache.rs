//! Bounded lossless IO for evicting full-resolution results independently of the UI.

use std::io::{Read, Write};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::config::{JobSettings, MAX_INPUT_COUNT};
use crate::image_io::{RgbImage, checked_pixel_count};
use crate::registration::Bounds;
#[cfg(not(target_family = "wasm"))]
use crate::registration::Transform;
use crate::result_view::DepthMap;
use crate::runtime::Backend;

use super::{FrameReview, QualityReport, StackResult, registration::SourceMap};

/// Versioned magic for a cached result, independent of edit document formats.
const MAGIC: [u8; 8] = *b"PCSTACK1";
/// Cap JSON and individual profile allocations before parsing either.
const MAX_HEADER: usize = 16 * 1024 * 1024;
/// Keep platform stream copies small even for 50 MP snapshots.
const CHUNK: usize = 256 * 1024;

/// Saved metadata that can be validated before allocating full image data.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Header {
    /// Shared numerical settings captured at submission.
    settings: JobSettings,
    /// Original paths for native attribution and retouch.
    #[serde(default)]
    sources: Vec<std::path::PathBuf>,
    /// Original canvas and exact delivered and valid crops.
    canvas: [usize; 2],
    /// Retained pixel rectangle in the original canvas.
    crop: [usize; 4],
    /// Largest shared usable region.
    safe: Option<[usize; 4]>,
    /// One registered source record in signed-off processing order.
    frames: Vec<Frame>,
    /// Bounded depth grid shape, followed by samples in the stream.
    depth: Option<[usize; 2]>,
    /// Whether full canvas source attribution follows the depth plane.
    attribution: bool,
    /// True for numerically encoded color.
    encoded: bool,
    /// True for a scalar array whose numeric values must survive export.
    scalar: bool,
    /// Actual GPU or CPU execution.
    backend: Backend,
    /// Reference photograph metadata safe for redelivery.
    metadata: crate::photo_metadata::PhotoMetadata,
    /// Length of optional ICC bytes following the metadata.
    profile_bytes: usize,
    /// Optional quality report for this exact render.
    sharpness: Option<f32>,
    /// Original and pixel identities for verified rebuilds of this result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provenance: Option<crate::project::Provenance>,
    /// Advisory analysis restored with the exact image and crop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quality: Option<QualityReport>,
    /// Nonfatal job diagnostics.
    warnings: Vec<String>,
}

/// Coverage and source maps needed for a later exact-pixel repair.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Frame {
    /// Upright original dimensions, measured evidence, and actual source map.
    review: FrameReview,
    /// Common-canvas map before size normalization.
    common: [[f32; 3]; 2],
    /// Common map when a perspective denominator was applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    common_projective: Option<[[f32; 3]; 3]>,
    /// Native relative step used in completion records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sequential: Option<[[f32; 3]; 2]>,
    /// Adjacent-frame map with a perspective denominator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sequential_projective: Option<[[f32; 3]; 3]>,
}

impl StackResult {
    /// Logical size of the retained raster and diagnostics.
    #[must_use]
    pub fn retained_bytes(&self) -> usize {
        size_of_val(self.image.samples())
            .saturating_add(self.depth().map_or(0, DepthMap::retained_bytes))
            .saturating_add(self.source_inspection_bytes())
    }

    /// Stream the complete result into local backing without a second image allocation.
    /// # Errors
    /// Returns invalid metadata or a failed write.
    pub fn write_cache(&self, mut target: impl Write) -> Result<(), String> {
        let header = Header::capture(self);
        let metadata = serde_json::to_vec(&header).map_err(message)?;
        if metadata.len() > MAX_HEADER {
            return Err("Result metadata is too large to cache.".into());
        }
        target.write_all(&MAGIC).map_err(message)?;
        let length = u32::try_from(metadata.len()).map_err(message)?;
        target.write_all(&length.to_le_bytes()).map_err(message)?;
        let mut digest = Sha256::new();
        write_bytes(&mut target, &mut digest, &metadata)?;
        write_bytes(
            &mut target,
            &mut digest,
            self.image.icc_profile().unwrap_or_default(),
        )?;
        write_words(&mut target, &mut digest, self.image.samples())?;
        if let Some(depth) = self.depth() {
            write_words(&mut target, &mut digest, depth.grid().1)?;
        }
        if let Some(codes) = &self.source_codes {
            write_words(&mut target, &mut digest, codes)?;
        }
        target.write_all(&digest.finalize()).map_err(message)?;
        target.flush().map_err(message)
    }

    /// Restore a cached render at its original resolution and data precision.
    /// # Errors
    /// Returns invalid geometry, a size violation, or corrupt or unreadable bytes.
    pub fn read_cache(mut source: impl Read) -> Result<Self, String> {
        let mut magic = [0_u8; 8];
        source.read_exact(&mut magic).map_err(message)?;
        if magic != MAGIC {
            return Err("Unrecognized stack result backing.".into());
        }
        let mut length = [0_u8; 4];
        source.read_exact(&mut length).map_err(message)?;
        let length = usize::try_from(u32::from_le_bytes(length)).map_err(message)?;
        if length > MAX_HEADER {
            return Err("Stack result metadata exceeds its size limit.".into());
        }
        let mut digest = Sha256::new();
        let metadata: Vec<u8> = read_words(&mut source, &mut digest, length)?;
        let header: Header = serde_json::from_slice(&metadata).map_err(message)?;
        let (canvas, crop, safe_crop) = header.validate()?;
        let result = header.read_arrays(&mut source, &mut digest, canvas, crop, safe_crop)?;
        let mut expected = [0_u8; 32];
        source.read_exact(&mut expected).map_err(message)?;
        if <[u8; 32]>::from(digest.finalize()) != expected
            || source.read(&mut [0]).map_err(message)? != 0
        {
            return Err("The stored stack is incomplete or its checksum differs.".into());
        }
        Ok(result)
    }
}

impl Header {
    /// Describe the stored state without reading or duplicating its raster.
    fn capture(result: &StackResult) -> Self {
        Self {
            settings: *result.settings(),
            #[cfg(not(target_family = "wasm"))]
            sources: result.sources().to_vec(),
            #[cfg(target_family = "wasm")]
            sources: Vec::new(),
            canvas: [result.canvas.width(), result.canvas.height()],
            crop: region(result.crop),
            safe: result.safe_crop.map(region),
            frames: result
                .transforms
                .iter()
                .map(|frame| Frame {
                    review: frame.report(),
                    #[cfg(not(target_family = "wasm"))]
                    common: frame.common.linear_rows(),
                    #[cfg(target_family = "wasm")]
                    common: crate::registration::Affine::IDENTITY.matrix(),
                    #[cfg(not(target_family = "wasm"))]
                    common_projective: frame.common.perspective_rows(),
                    #[cfg(target_family = "wasm")]
                    common_projective: None,
                    #[cfg(not(target_family = "wasm"))]
                    sequential: frame.sequential.map(Transform::linear_rows),
                    #[cfg(target_family = "wasm")]
                    sequential: None,
                    #[cfg(not(target_family = "wasm"))]
                    sequential_projective: frame.sequential.and_then(Transform::perspective_rows),
                    #[cfg(target_family = "wasm")]
                    sequential_projective: None,
                })
                .collect(),
            depth: result.depth().map(|depth| depth.grid().0),
            attribution: result.source_codes.is_some(),
            encoded: result.encoded_color,
            scalar: result.image.is_grayscale_array(),
            backend: result.backend,
            metadata: result.image.metadata.clone(),
            profile_bytes: result.image.icc_profile().map_or(0, <[u8]>::len),
            sharpness: result.sharpness,
            provenance: result.provenance.clone(),
            quality: result.quality.clone(),
            warnings: result.warnings.clone(),
        }
    }

    /// Check geometry and bounds before allocating a raster or diagnostic.
    /// # Errors
    /// Returns invalid canvas, crop, shape or frame count.
    fn validate(&self) -> Result<(Bounds, Bounds, Option<Bounds>), String> {
        self.settings.validate()?;
        let [width, height] = self.canvas;
        let _pixels = checked_pixel_count(width, height)?;
        let canvas = Bounds::new(0, 0, width, height)?;
        let crop = contained(self.crop, canvas)?;
        let safe = self
            .safe
            .map(|rectangle| contained(rectangle, canvas))
            .transpose()?;
        let frame_count = u32::try_from(self.frames.len()).map_err(message)?;
        if self.profile_bytes > 4 * 1024 * 1024
            || !(2..=MAX_INPUT_COUNT).contains(&frame_count)
            || self.settings.check_frames
            || self
                .provenance
                .as_ref()
                .is_some_and(|record| record.sources.len() != self.frames.len())
            || self
                .depth
                .is_some_and(|[w, h]| !(1..=1024).contains(&w) || !(1..=1024).contains(&h))
            || self
                .quality
                .as_ref()
                .is_some_and(|quality| !quality.plausible(self.frames.len(), canvas))
        {
            return Err("Invalid stack-result backing dimensions or metadata.".into());
        }
        #[cfg(not(target_family = "wasm"))]
        if self.sources.len() != self.frames.len() {
            return Err("Stored native result is missing its originals.".into());
        }
        Ok((canvas, crop, safe))
    }

    /// Recreate the result in place, one bounded read at a time.
    /// # Errors
    /// Returns invalid samples, insufficient memory, or a truncated stream.
    fn read_arrays(
        self,
        input: &mut impl Read,
        digest: &mut Sha256,
        canvas: Bounds,
        crop: Bounds,
        safe_crop: Option<Bounds>,
    ) -> Result<StackResult, String> {
        let profile = read_words(input, digest, self.profile_bytes)?;
        let samples = read_words(input, digest, pixels(crop).saturating_mul(3))?;
        let mut image = RgbImage::new(crop.width(), crop.height(), samples)?;
        image.set_icc_profile((self.profile_bytes > 0).then_some(profile));
        image.metadata = self.metadata;
        if self.scalar {
            image.mark_grayscale_array();
        }
        let depth = self
            .depth
            .map(|size| {
                let data = read_words(input, digest, size[0].saturating_mul(size[1]))?;
                DepthMap::from_grid(canvas, size, data).map(Arc::new)
            })
            .transpose()?;
        let source_codes = self
            .attribution
            .then(|| read_words(input, digest, pixels(canvas)))
            .transpose()?;
        let transforms = self
            .frames
            .into_iter()
            .map(|frame| {
                let _map = frame.review.source_mapping()?.validate_canvas(canvas)?;
                SourceMap::from_cache(
                    frame.review,
                    #[cfg(not(target_family = "wasm"))]
                    Transform::restore(frame.common, frame.common_projective)?,
                    #[cfg(not(target_family = "wasm"))]
                    frame
                        .sequential
                        .map(|rows| Transform::restore(rows, frame.sequential_projective))
                        .transpose()?,
                )
            })
            .collect::<Result<_, _>>()?;
        Ok(StackResult {
            image: Arc::new(image),
            encoded_color: self.encoded,
            depth,
            source_codes,
            #[cfg(not(target_family = "wasm"))]
            config: crate::config::JobConfig::restored(self.sources, self.settings),
            #[cfg(target_family = "wasm")]
            settings: self.settings,
            canvas,
            crop,
            safe_crop,
            transforms,
            backend: self.backend,
            sharpness: self.sharpness,
            provenance: self.provenance,
            quality: self.quality,
            warnings: self.warnings,
            review_preview: None,
        })
    }
}

/// Checked area of an already validated result rectangle.
fn pixels(bounds: Bounds) -> usize {
    bounds.width().saturating_mul(bounds.height())
}

/// Describe a checked crop using platform-independent coordinates.
fn region(bounds: Bounds) -> [usize; 4] {
    [bounds.x(), bounds.y(), bounds.width(), bounds.height()]
}

/// Admit the stored rectangle only when wholly contained within the canvas.
/// # Errors
/// Returns a nonempty crop outside the canvas or invalid dimensions.
fn contained([x, y, w, h]: [usize; 4], canvas: Bounds) -> Result<Bounds, String> {
    if x.saturating_add(w) > canvas.width() || y.saturating_add(h) > canvas.height() {
        return Err("Stored crop lies outside the stack canvas.".into());
    }
    Bounds::new(x, y, w, h)
}

/// Write only small sections across a platform storage boundary.
/// # Errors
/// Returns an incomplete write or failed storage operation.
fn write_bytes(target: &mut impl Write, digest: &mut Sha256, bytes: &[u8]) -> Result<(), String> {
    for chunk in bytes.chunks(CHUNK) {
        target.write_all(chunk).map_err(message)?;
        digest.update(chunk);
    }
    Ok(())
}

/// Stream exact word representations. All supported GUI packages use little endian.
/// # Errors
/// Returns an incomplete write or unsupported byte order.
fn write_words<T: bytemuck::Pod>(
    target: &mut impl Write,
    digest: &mut Sha256,
    words: &[T],
) -> Result<(), String> {
    if cfg!(target_endian = "big") {
        return Err("Stack result backing requires a little-endian host.".into());
    }
    write_bytes(target, digest, bytemuck::cast_slice(words))
}

/// Allocate exactly the validated plane, reading directly into its final storage.
/// # Errors
/// Returns insufficient memory, unsupported byte order, or an incomplete read.
fn read_words<T: bytemuck::Pod + Default>(
    source: &mut impl Read,
    digest: &mut Sha256,
    len: usize,
) -> Result<Vec<T>, String> {
    if cfg!(target_endian = "big") {
        return Err("Stack result backing requires a little-endian host.".into());
    }
    let mut words = Vec::new();
    words.try_reserve_exact(len).map_err(message)?;
    for _ in 0..len {
        words.push(T::default());
    }
    for chunk in bytemuck::cast_slice_mut(&mut words).chunks_mut(CHUNK) {
        source.read_exact(chunk).map_err(message)?;
        digest.update(chunk);
    }
    Ok(words)
}

/// Convert a storage error to the shared job diagnostic.
fn message(error: impl std::fmt::Display) -> String {
    error.to_string()
}
