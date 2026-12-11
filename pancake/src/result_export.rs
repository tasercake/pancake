//! Typed delivery of finished images and diagnostics using the same encoders on both hosts.

mod source_attribution;

use std::borrow::Cow;
use std::ffi::OsStr;
use std::io::{self, Cursor, Seek, SeekFrom, Write};
use std::path::Path;
#[cfg(not(target_family = "wasm"))]
use std::path::PathBuf;

use crate::config::BitDepth;
#[cfg(not(target_family = "wasm"))]
use crate::image_io::PreparedExport;
use crate::image_io::{ExportFormat, RgbImage, quantize16};
use crate::job::StackResult;
use crate::preview::{Quality, Raster};
use crate::registration::Bounds;
use crate::result_view::{DepthMap, DepthRefinement, Wiggle, scene_color};

/// Maximum size of an encoded result kept in memory for browser publication.
pub const MAX_ENCODED_BYTES: usize = 512 * 1024 * 1024;

/// Maximum per-frame area of a native-size animation. Covers 4K UHD and
/// bounds the color, depth, backdrop, and projection scratch allocations.
pub const MAX_WIGGLE_PIXELS: usize = 8 * 1024 * 1024;

/// Number of evenly spaced camera poses in a complete orbit.
const WIGGLE_FRAMES: u16 = 24;

/// Suggest a stable filename from the first included original and the result's completion name.
#[must_use]
pub fn render_stem(source: &Path, name: &str) -> String {
    let source = segment(
        source
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("pancake"),
        128,
    );
    let prefix = if source.is_empty() {
        "pancake"
    } else {
        &source
    };
    format!("{prefix}-{}", segment(name, 48))
}

/// Suggest a name for an exact queued render, including its job number.
#[must_use]
pub fn batch_render_stem(source: &Path, name: &str, job: u32) -> String {
    format!("{}-job-{job:02}", render_stem(source, name))
}

/// Suggest a portable, capture-derived filename stem for a result.
#[must_use]
pub fn suggest_stem(source: &Path, method: &str, index: usize) -> String {
    let source = segment(
        source
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default(),
        128,
    );
    let method = segment(&method.to_lowercase(), 48);
    let source = if source.is_empty() {
        "pancake"
    } else {
        &source
    };
    let method = if method.is_empty() { "stack" } else { &method };
    format!("{source}-{method}-{:02}", index.saturating_add(1))
}

/// Keep names readable while reserving a bounded byte budget per segment.
fn segment(label: &str, bytes: usize) -> String {
    let mut value = String::new();
    for character in label.chars() {
        if character.is_alphanumeric() || character == '_' {
            if value.len().saturating_add(character.len_utf8()) > bytes {
                break;
            }
            value.push(character);
        } else if !value.is_empty() && !value.ends_with('-') && value.len() < bytes {
            value.push('-');
        }
    }
    value.truncate(value.trim_end_matches('-').len());
    value
}

/// The exact output type and encoding settings chosen before a destination.
#[derive(Clone, Copy, Debug, serde::Deserialize, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[expect(
    variant_size_differences,
    reason = "This small copyable recipe carries the three independent motion controls"
)]
pub enum Artifact {
    /// The finished fused pixels in the selected photographic format.
    Image {
        /// Typed image encoder.
        format: ExportFormat,
        /// Bits per channel for integer formats. `OpenEXR` uses 32-bit float.
        depth: BitDepth,
        /// JPEG quality percentage.
        quality: u8,
    },
    /// A cropped grayscale 16-bit PNG of relative focus depth.
    Depth,
    /// Per-pixel original frame attribution in a cropped, self-describing RGB16 PNG.
    SourceAttribution,
    /// One continuous loop rendered from the same scene as the Wiggle viewer.
    Wiggle {
        /// Displacement across the depth range relative to the long edge.
        magnitude: f32,
        /// Full camera turns per second.
        speed: f32,
        /// Relative depth of the point held at the center.
        pivot: f32,
    },
}

impl Artifact {
    /// Keep the preferred extension, accepted aliases, and media type together.
    const fn file_type(self) -> (&'static str, &'static [&'static str], &'static str) {
        match self {
            Self::Image { format, .. } => format.file_type(),
            Self::Depth | Self::SourceAttribution => ("png", &["png"], "image/png"),
            Self::Wiggle { .. } => ("png", &["png", "apng"], "image/png"),
        }
    }

    /// Canonical extension, without its leading dot.
    #[must_use]
    pub const fn suffix(self) -> &'static str {
        self.file_type().0
    }

    /// All filename extensions accepted for this output, with the preferred one first.
    #[must_use]
    pub const fn suffixes(self) -> &'static [&'static str] {
        self.file_type().1
    }

    /// Browser media type for the actual encoded bytes.
    #[must_use]
    pub const fn mime(self) -> &'static str {
        self.file_type().2
    }

    /// Validate settings independently of a completed stack or native picker.
    /// # Errors
    /// Returns unsupported image precision, JPEG quality, or motion parameters.
    pub fn validate(self) -> Result<(), String> {
        match self {
            Self::Image {
                format,
                depth,
                quality,
            } => {
                if format == ExportFormat::Jpeg && depth != BitDepth::Eight {
                    return Err("JPEG export requires 8-bit precision.".into());
                }
                format.check_quality(quality)
            }
            Self::Depth | Self::SourceAttribution => Ok(()),
            Self::Wiggle {
                magnitude,
                speed,
                pivot,
            } => {
                let _view = Wiggle::new(0.0, magnitude, pivot)?;
                if !(0.25..=2.0).contains(&speed) {
                    return Err("Wiggle speed must be between 0.25 and 2 turns per second.".into());
                }
                Ok(())
            }
        }
    }

    /// Require the final destination name to identify the selected encoding.
    /// # Errors
    /// Returns an invalid recipe or a missing, unsupported, or conflicting suffix.
    pub fn validate_path(self, path: &Path) -> Result<(), String> {
        self.validate()?;
        let extension = path.extension().and_then(OsStr::to_str).unwrap_or_default();
        if self
            .suffixes()
            .iter()
            .any(|suffix| extension.eq_ignore_ascii_case(suffix))
        {
            Ok(())
        } else {
            Err(format!(
                "The file name {} must end in .{} for this export.",
                path.display(),
                self.suffix()
            ))
        }
    }
}

/// Resolve the native parent directory and reject an alias of an input.
/// The final entry is left intact for the caller to check for collisions.
/// # Errors
/// Returns a missing directory, invalid path, or source alias error.
#[cfg(not(target_family = "wasm"))]
pub fn validate_destination(path: &Path, sources: &[PathBuf]) -> Result<PathBuf, String> {
    PreparedExport::resolve_destination(path, sources)
}

/// Sample the selected delivery artifact independently of the workspace viewer.
/// Wiggle displays the first frame from its export orbit.
/// # Errors
/// Returns unavailable diagnostic data, invalid image geometry, or an allocation failure.
pub fn preview(result: &StackResult, artifact: Artifact) -> Result<Raster, String> {
    artifact.validate()?;
    let image = result.image();
    let crop = result.crop();
    let size = [crop.width(), crop.height()];
    match artifact {
        Artifact::Image { .. } => Raster::sample(image, Quality::Viewport([768, 576])),
        Artifact::Depth => {
            let depth = result.depth().ok_or("This result has no depth map.")?;
            let colors = image.samples().as_chunks::<3>().0;
            let refinement = DepthRefinement::new(depth, crop, |index| {
                colors.get(index).copied().map(scene_color)
            })?;
            sample_raster(size, |x, y| {
                let color = colors.get(y.checked_mul(size[0])?.checked_add(x)?)?;
                let sample = refinement.point(x, y, scene_color(*color))?;
                let gray = quantize16(1.0 - sample).to_be_bytes()[0];
                Some([gray, gray, gray, 255])
            })
        }
        Artifact::SourceAttribution => {
            let records = result
                .source_records()
                .ok_or("This result has no retained source attribution.")?;
            let stride = result.canvas().width();
            let sources = result.source_transforms().count();
            sample_raster(size, |x, y| {
                let index = crop.y().checked_add(y)?.checked_mul(stride)?;
                let record = records.get(index.checked_add(crop.x())?.checked_add(x)?)?;
                let channels = source_attribution::record_channels(*record, sources);
                Some([
                    channels[0].to_be_bytes()[0],
                    channels[1].to_be_bytes()[0],
                    channels[2].to_be_bytes()[0],
                    255,
                ])
            })
        }
        Artifact::Wiggle {
            magnitude, pivot, ..
        } => {
            check_wiggle_area(size)?;
            let depth = result
                .depth()
                .ok_or("This result has no depth for Wiggle.")?;
            let scene = depth.scene(image, crop)?;
            let pixels = scene.wiggle(Wiggle::new(0.0, magnitude, pivot)?)?;
            sample_raster(size, |x, y| {
                pixels.get(y.checked_mul(size[0])?.checked_add(x)?).copied()
            })
        }
    }
}

/// Take representative samples from the exact encoded crop on a bounded grid.
/// # Errors
/// Returns an allocation failure or a missing sample in the immutable result.
fn sample_raster(
    extent: [usize; 2],
    mut sample: impl FnMut(usize, usize) -> Option<[u8; 4]>,
) -> Result<Raster, String> {
    let step = extent[0].div_ceil(768).max(extent[1].div_ceil(576)).max(1);
    let size = extent.map(|axis| axis.div_ceil(step));
    let mut pixels = Vec::new();
    pixels
        .try_reserve_exact(size[0].saturating_mul(size[1]))
        .map_err(codec_error)?;
    let center = |coordinate: usize, axis: usize| {
        coordinate
            .saturating_mul(step)
            .saturating_add(step / 2)
            .min(axis.saturating_sub(1))
    };
    for y in 0..size[1] {
        for x in 0..size[0] {
            pixels.push(
                sample(center(x, extent[0]), center(y, extent[1]))
                    .ok_or("Missing export preview sample.")?,
            );
        }
    }
    Ok(Raster { size, pixels })
}

/// Encode an artifact into a bounded byte buffer.
///
/// Native source attribution uses the result's original basenames. For an
/// in-memory browser result, provide the captured names to
/// [`encode_with_source_labels`].
/// Progress reports completed work units, and returning false cancels encoding.
/// # Errors
/// Returns invalid settings, missing diagnostic data, an exceeded resource
/// budget, a cancelled operation, or an encoding error.
pub fn encode(
    result: &StackResult,
    artifact: Artifact,
    progress: impl FnMut(u32, u32) -> bool,
) -> Result<Vec<u8>, String> {
    encode_memory(result, artifact, None, progress)
}

/// Encode an artifact with the ordered original labels owned by the caller.
///
/// Source attribution copies only basenames to its metadata. Pass the labels
/// captured with this result in the same order used to compute it.
/// # Errors
/// Returns an encoding error, cancellation, unavailable data, or missing or
/// mismatched source labels for attribution.
pub fn encode_with_source_labels(
    result: &StackResult,
    artifact: Artifact,
    source_labels: &[String],
    progress: impl FnMut(u32, u32) -> bool,
) -> Result<Vec<u8>, String> {
    encode_memory(result, artifact, Some(source_labels), progress)
}

/// Encode into the same bounded buffer regardless of label ownership.
/// # Errors
/// Returns validation, cancellation, allocation, or encoding errors.
fn encode_memory(
    result: &StackResult,
    artifact: Artifact,
    source_labels: Option<&[String]>,
    progress: impl FnMut(u32, u32) -> bool,
) -> Result<Vec<u8>, String> {
    artifact.validate()?;
    let mut output = EncodedBytes::new(MAX_ENCODED_BYTES);
    encode_into(&mut output, result, artifact, source_labels, progress)?;
    Ok(output.into_inner())
}

/// Stage the exact chosen artifact next to its native destination.
/// Progress reports completed work units, and returning false discards staging.
/// # Errors
/// Returns a mismatched destination, invalid settings, a source alias, missing
/// diagnostic data, cancellation, a resource limit, or an encoding error.
#[cfg(not(target_family = "wasm"))]
pub fn prepare(
    result: &StackResult,
    artifact: Artifact,
    path: &Path,
    progress: impl FnMut(u32, u32) -> bool,
) -> Result<PreparedExport, String> {
    artifact.validate_path(path)?;
    PreparedExport::stage(path, result.sources(), None, |writer| {
        encode_into(writer, result, artifact, None, progress)
    })
}

/// Encode into a seekable sink without any external publication side effects.
/// # Errors
/// Returns a cancellation, data, rendering, or codec error.
fn encode_into(
    sink: &mut (impl Write + Seek),
    result: &StackResult,
    artifact: Artifact,
    source_labels: Option<&[String]>,
    mut progress: impl FnMut(u32, u32) -> bool,
) -> Result<(), String> {
    match artifact {
        Artifact::SourceAttribution => {
            source_attribution::write(sink, result, source_labels, &mut progress)
        }
        Artifact::Wiggle {
            magnitude,
            speed,
            pivot,
        } => write_wiggle(sink, result, magnitude, speed, pivot, &mut progress),
        Artifact::Depth => {
            advance(&mut progress, 0, 1)?;
            let map = result
                .depth()
                .ok_or("This result has no relative depth map.")?;
            write_depth(sink, map, result.image(), result.crop())?;
            advance(&mut progress, 1, 1)
        }
        Artifact::Image {
            format,
            depth,
            quality,
        } => {
            advance(&mut progress, 0, 1)?;
            format.encode(sink, result.image(), depth, quality)?;
            advance(&mut progress, 1, 1)
        }
    }
}

/// Preserve the remaining cancellation boundary after each unit of encoding.
/// # Errors
/// Returns an export cancellation when the observer declines to continue.
fn advance(
    progress: &mut impl FnMut(u32, u32) -> bool,
    done: u32,
    total: u32,
) -> Result<(), String> {
    if progress(done, total) {
        Ok(())
    } else {
        Err("Export cancelled.".into())
    }
}

/// Refine the retained grid against the result color through one PNG row buffer.
/// # Errors
/// Returns invalid depth geometry or a PNG write failure.
fn write_depth(
    sink: &mut impl Write,
    depth: &DepthMap,
    image: &RgbImage,
    crop: Bounds,
) -> Result<(), String> {
    let [width, height] = [crop.width(), crop.height()];
    if [image.width(), image.height()] != [width, height] {
        return Err("Result image dimensions do not match the depth crop.".into());
    }
    let pixels = image.samples().as_chunks::<3>().0;
    let refinement = DepthRefinement::new(depth, crop, |pixel| {
        pixels.get(pixel).copied().map(scene_color)
    })?;
    let row_bytes = width
        .checked_mul(2)
        .ok_or("Depth row exceeds addressable bytes.")?;
    let mut row = Vec::new();
    row.try_reserve_exact(row_bytes).map_err(codec_error)?;
    let [png_width, png_height] = png_dimensions([width, height])?;
    let mut encoder = png::Encoder::new(sink, png_width, png_height);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Sixteen);
    let mut writer = encoder.write_header().map_err(codec_error)?;
    let mut stream = writer.stream_writer().map_err(codec_error)?;
    for (y, colors) in pixels.chunks_exact(width).enumerate() {
        row.clear();
        for sample in refinement.row(y, colors.iter().copied().map(scene_color)) {
            row.extend_from_slice(&quantize16(1.0 - sample).to_be_bytes());
        }
        stream.write_all(&row).map_err(codec_error)?;
    }
    stream.finish().map_err(codec_error)?;
    writer.finish().map_err(codec_error)
}

/// Render and encode one image at a time from the immutable cropped scene.
/// # Errors
/// Returns missing depth, invalid geometry, cancellation, or an encoding error.
fn write_wiggle(
    sink: &mut impl Write,
    result: &StackResult,
    magnitude: f32,
    speed: f32,
    pivot: f32,
    progress: &mut impl FnMut(u32, u32) -> bool,
) -> Result<(), String> {
    let crop = result.crop();
    let size = [crop.width(), crop.height()];
    check_wiggle_area(size)?;
    let depth = result
        .depth()
        .ok_or("This result has no depth for Wiggle.")?;
    let frames = u32::from(WIGGLE_FRAMES);
    advance(progress, 0, frames)?;
    let scene = depth.scene(result.image(), crop)?;
    let [width, height] = png_dimensions(size)?;
    let mut info = png::Info::with_size(width, height);
    info.color_type = png::ColorType::Rgba;
    info.icc_profile = result.image().icc_profile().map(Cow::Borrowed);
    let mut encoder = png::Encoder::with_info(sink, info).map_err(codec_error)?;
    encoder.set_animated(frames, 0).map_err(codec_error)?;
    encoder
        .set_frame_delay(delay_ms(speed), 1000)
        .map_err(codec_error)?;
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header().map_err(codec_error)?;
    for frame in 0..WIGGLE_FRAMES {
        let turn = f32::from(frame) / f32::from(WIGGLE_FRAMES);
        let pixels = scene.wiggle(Wiggle::new(turn, magnitude, pivot)?)?;
        writer
            .write_image_data(bytemuck::cast_slice(&pixels))
            .map_err(codec_error)?;
        advance(progress, u32::from(frame) + 1, frames)?;
    }
    writer.finish().map_err(codec_error)
}

/// Reject animation requests before allocating a projection or backdrop.
/// # Errors
/// Returns a resource limit when the area is unaddressable or too large.
fn check_wiggle_area([width, height]: [usize; 2]) -> Result<(), String> {
    if width
        .checked_mul(height)
        .is_none_or(|area| area > MAX_WIGGLE_PIXELS)
    {
        return Err(format!(
            "Wiggle export is limited to {MAX_WIGGLE_PIXELS} pixels per frame; this result is {width} × {height}."
        ));
    }
    Ok(())
}

/// Round the frame delay in milliseconds from a validated orbit speed.
#[expect(
    clippy::as_conversions,
    reason = "Validated speed yields a rounded millisecond count from 21 to 167"
)]
#[expect(
    clippy::cast_possible_truncation,
    reason = "The rounded millisecond count fits in u16"
)]
#[expect(
    clippy::cast_sign_loss,
    reason = "Validated orbit timing has a positive delay"
)]
fn delay_ms(speed: f32) -> u16 {
    (1000.0 / (speed * f32::from(WIGGLE_FRAMES))).round() as u16
}

/// Place checked raster dimensions in the PNG header representation.
/// # Errors
/// Returns a size that cannot be represented in the codec.
fn png_dimensions([width, height]: [usize; 2]) -> Result<[u32; 2], String> {
    Ok([
        u32::try_from(width).map_err(codec_error)?,
        u32::try_from(height).map_err(codec_error)?,
    ])
}

/// Propagate a render, staging or codec error to the adapter boundary.
fn codec_error(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// Seekable, fallibly grown in-memory sink for browser exports.
#[derive(Debug)]
pub(crate) struct EncodedBytes {
    /// Cursor supports TIFF directory updates without a second copy.
    bytes: Cursor<Vec<u8>>,
    /// Maximum byte count before publication.
    limit: usize,
}

impl EncodedBytes {
    /// Set the byte limit before allocating output.
    pub(crate) const fn new(limit: usize) -> Self {
        Self {
            bytes: Cursor::new(Vec::new()),
            limit,
        }
    }

    /// Move the encoded bytes to the delivery adapter without copying them.
    pub(crate) fn into_inner(self) -> Vec<u8> {
        self.bytes.into_inner()
    }
}

impl Write for EncodedBytes {
    /// Reserve bounded capacity before allowing the cursor to grow.
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let limit = self.limit;
        let end = usize::try_from(self.bytes.position())
            .ok()
            .and_then(|position| position.checked_add(bytes.len()))
            .filter(|&end| end <= limit)
            .ok_or_else(|| {
                io::Error::other(format!(
                    "Encoded export exceeds the in-memory limit of {limit} bytes."
                ))
            })?;
        let buffer = self.bytes.get_mut();
        if end > buffer.capacity() {
            let capacity = buffer.capacity().saturating_mul(2).max(end).min(limit);
            buffer
                .try_reserve_exact(capacity.saturating_sub(buffer.len()))
                .map_err(io::Error::other)?;
        }
        self.bytes.write(bytes)
    }

    /// Flush the in-memory cursor.
    fn flush(&mut self) -> io::Result<()> {
        self.bytes.flush()
    }
}

impl Seek for EncodedBytes {
    /// Seek to a codec offset. A subsequent write must remain within the limit.
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.bytes.seek(position)
    }
}

#[cfg(test)]
mod tests {
    //! Exact depth encoding and limits without allocating oversized fixtures.

    use super::{
        Bounds, Cursor, DepthMap, EncodedBytes, MAX_ENCODED_BYTES, MAX_WIGGLE_PIXELS, RgbImage,
    };
    use std::io::{Seek as _, SeekFrom, Write as _};

    /// Cropping preserves relative orientation and uses genuine 16-bit samples.
    /// # Errors
    /// Returns fixture, codec, or sample comparison failures.
    #[test]
    fn depth_crop_preserves_sub_byte_relative_values() -> Result<(), Box<dyn std::error::Error>> {
        let canvas = Bounds::new(0, 0, 3, 1)?;
        let crop = Bounds::new(1, 0, 2, 1)?;
        let map = DepthMap::from_grid(canvas, [3, 1], vec![0.25, 0.0, 0.75])?;
        let image = RgbImage::new(2, 1, vec![0.4; 6])?;
        let mut encoded = Vec::new();
        super::write_depth(&mut encoded, &map, &image, crop)?;
        let mut reader = png::Decoder::new(Cursor::new(encoded)).read_info()?;
        let mut bytes = [0; 4];
        let raster = reader.next_frame(&mut bytes)?;
        if raster.width != 2 || raster.height != 1 || bytes != [255, 255, 64, 0] {
            return Err("Depth crop changed the near-white and far-dark 16-bit codes.".into());
        }
        Ok(())
    }

    /// Upsampling a bounded depth grid across a smooth region should keep a smooth slope.
    /// # Errors
    /// Returns a depth fixture, codec, or quantization error.
    #[test]
    fn depth_export_does_not_repeat_coarse_cells() -> Result<(), Box<dyn std::error::Error>> {
        let canvas = Bounds::new(0, 0, 15, 1)?;
        let crop = Bounds::new(2, 0, 11, 1)?;
        let map = DepthMap::from_grid(canvas, [2, 1], vec![0.2, 0.8])?;
        let image = RgbImage::new(11, 1, vec![0.4; 33])?;
        let mut encoded = Vec::new();
        super::write_depth(&mut encoded, &map, &image, crop)?;
        let mut reader = png::Decoder::new(Cursor::new(encoded)).read_info()?;
        let mut bytes = [0; 22];
        let _raster = reader.next_frame(&mut bytes)?;
        let values = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_be_bytes)
            .collect::<Vec<_>>();
        let steps = values
            .windows(2)
            .filter(|pair| matches!(pair, [a, b] if a > b))
            .count();
        if steps < 6 {
            return Err(
                format!("Depth PNG repeated coarse cells across the slope: {values:?}.").into(),
            );
        }
        Ok(())
    }

    /// The depth edge should follow a visible edge inside a coarse cell.
    /// # Errors
    /// Returns a depth fixture, codec, or edge-location error.
    #[test]
    fn depth_export_follows_the_visible_edge() -> Result<(), Box<dyn std::error::Error>> {
        let canvas = Bounds::new(0, 0, 15, 1)?;
        let crop = Bounds::new(2, 0, 11, 1)?;
        let map = DepthMap::from_grid(canvas, [2, 1], vec![0.2, 0.8])?;
        let colors = (0_usize..11)
            .flat_map(|x| {
                if x < 4 {
                    [0.91, 0.08, 0.03]
                } else {
                    [0.03, 0.08, 0.91]
                }
            })
            .collect();
        let image = RgbImage::new(11, 1, colors)?;
        let mut encoded = Vec::new();
        super::write_depth(&mut encoded, &map, &image, crop)?;
        let mut reader = png::Decoder::new(Cursor::new(encoded)).read_info()?;
        let mut bytes = [0; 22];
        let _raster = reader.next_frame(&mut bytes)?;
        let cells = bytes.as_chunks::<2>().0;
        let near = cells
            .get(3)
            .copied()
            .map(u16::from_be_bytes)
            .ok_or("Missing near pixel.")?;
        let far = cells
            .get(4)
            .copied()
            .map(u16::from_be_bytes)
            .ok_or("Missing far pixel.")?;
        if near < 50_000 || far > 15_500 {
            return Err(format!("Depth crossed the edge between samples {near} and {far}.").into());
        }
        Ok(())
    }

    /// A seek beyond the cap cannot grow the output buffer or erase prior bytes.
    /// # Errors
    /// Returns an IO error or an unexpected mutation around the limit.
    #[test]
    fn encoded_bytes_checks_write_offsets_before_growing() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut encoded = EncodedBytes::new(MAX_ENCODED_BYTES);
        encoded.write_all(b"header")?;
        let limit = u64::try_from(MAX_ENCODED_BYTES)?;
        let _position = encoded.seek(SeekFrom::Start(limit))?;
        if encoded.write_all(b"above limit").is_ok() || encoded.bytes.get_ref() != b"header" {
            return Err("A native encoder may seek, but writes past the cap must fail.".into());
        }
        let _position = encoded.seek(SeekFrom::Start(0))?;
        encoded.write_all(b"HEADER")?;
        if encoded.bytes.get_ref() != b"HEADER" {
            return Err("An in-limit header rewrite should succeed.".into());
        }
        Ok(())
    }

    /// A separate export budget permits its exact boundary and rejects any further growth.
    /// # Errors
    /// Returns an IO error or a mismatch at the configured boundary.
    #[test]
    fn encoded_bytes_uses_the_requested_limit() -> Result<(), Box<dyn std::error::Error>> {
        let mut encoded = EncodedBytes::new(5);
        encoded.write_all(b"12345")?;
        if encoded.write_all(b"6").is_ok() || encoded.into_inner() != b"12345" {
            return Err(
                "The encoded buffer must preserve writes within the supplied limit.".into(),
            );
        }
        Ok(())
    }

    /// Allow 4K frames and report oversized or overflowing shapes.
    /// # Errors
    /// Returns a diagnostic when a frame's dimensions cross the published limit.
    #[test]
    fn wiggle_limit_covers_4k_and_checks_arithmetic() -> Result<(), String> {
        super::check_wiggle_area([3840, 2160])?;
        super::check_wiggle_area([MAX_WIGGLE_PIXELS, 1])?;
        if super::check_wiggle_area([MAX_WIGGLE_PIXELS, 2]).is_ok()
            || super::check_wiggle_area([usize::MAX, 2]).is_ok()
        {
            return Err("The animation check must reject oversize or overflowing area.".into());
        }
        Ok(())
    }
}
