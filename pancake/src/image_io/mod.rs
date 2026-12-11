//! Bounded image decoding and full-precision RGB frames shared by both front ends.

mod export;
#[cfg(any(test, target_family = "wasm"))]
mod jpeg_codes;
mod npy;
mod raw;
mod strips;
mod tiled;

#[cfg(all(test, not(target_family = "wasm")))]
mod tests;

pub use export::{ExportFormat, PreparedExport, encode_bytes, export, prepare_export};
#[cfg(any(test, target_family = "wasm"))]
pub use jpeg_codes::{CameraCodes, MAX_PREFETCH_JPEG_BYTES, decode_camera_codes};
#[cfg(not(target_family = "wasm"))]
pub(crate) use strips::CompactImport;
pub(crate) use strips::PackedRgb16;

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Cursor, Read, Seek};
use std::path::Path;

use image::{ColorType, DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use tiff::decoder::Decoder;
use tiff::tags::{Tag, Type, ValueBuffer};

use crate::photo_metadata as metadata;

/// Per-axis limit applied to supported format headers before raster decode.
const MAX_AXIS: u32 = 32_768;

/// Maximum full-resolution pixels in one imported frame.
#[cfg(not(target_family = "wasm"))]
const MAX_PIXELS: usize = 110_000_000;

/// Wasm import area before the individual adapter's stricter limits.
#[cfg(target_family = "wasm")]
const MAX_PIXELS: usize = 50_000_000;

/// Decoder memory bound, independent of job-level frame and working-data budgets.
const MAX_DECODE_BYTES: u64 = if cfg!(target_family = "wasm") {
    768 * 1024 * 1024
} else {
    1536 * 1024 * 1024
};

/// Largest encoded source that the byte-backed reader will accept.
pub const MAX_ENCODED_BYTES: u32 = 512 * 1024 * 1024;

/// Encoded source sample representation before conversion to working f32.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SampleEncoding {
    /// Unsigned eight-bit samples.
    U8,
    /// Unsigned sixteen-bit samples, including fully developed RAW input.
    U16,
    /// Float samples, with the format-specific working scale applied.
    Float,
}

/// An owned full-precision RGB frame in validated row-major order.
///
/// Integer sources use normalized code values with the source transfer intact.
/// Float sources retain finite HDR samples. Display/export quantization is separate.
#[derive(Debug)]
pub struct RgbImage {
    /// Number of columns.
    width: usize,
    /// Number of rows.
    height: usize,
    /// Interleaved red, green and blue working samples.
    samples: Vec<f32>,
    /// Precision of the source raster.
    sample_encoding: SampleEncoding,
    /// Embedded profile, retained as metadata without implicit color conversion.
    icc_profile: Option<Vec<u8>>,
    /// Safe fields captured from the frame that establishes the document.
    pub(crate) metadata: metadata::PhotoMetadata,
    /// Whether this raster preserves a truly two-dimensional numeric array.
    grayscale_array: bool,
}

/// A decoded original, with compact device input available on matching RGB16 strips.
#[derive(Debug)]
pub(crate) enum Original {
    /// Validated floating-point working samples for any job operation.
    Rgb(RgbImage),
    /// Two unsigned sixteen-bit samples per portable device word.
    Packed(PackedRgb16),
}

impl Original {
    /// Return the original RGB code-space profile, if embedded.
    pub(crate) fn icc_profile(&self) -> Option<&[u8]> {
        match self {
            Self::Rgb(image) => image.icc_profile(),
            Self::Packed(image) => image.icc_profile(),
        }
    }

    /// Interpret packed strips with the original encoded sixteen-bit transfer.
    pub(crate) const fn sample_encoding(&self) -> SampleEncoding {
        match self {
            Self::Rgb(image) => image.sample_encoding(),
            Self::Packed(_) => SampleEncoding::U16,
        }
    }

    /// Whether the source was a numeric array with just one channel.
    pub(crate) const fn is_grayscale_array(&self) -> bool {
        matches!(self, Self::Rgb(image) if image.is_grayscale_array())
    }

    /// Obtain the original as full-precision host samples.
    /// # Errors
    /// Returns invalid raster geometry or an allocation failure.
    pub(crate) fn into_rgb(self) -> Result<RgbImage, String> {
        match self {
            Self::Rgb(image) => Ok(image),
            Self::Packed(image) => image.into_rgb(),
        }
    }
}

impl RgbImage {
    /// Construct a fully validated RGB frame from processing samples.
    ///
    /// # Errors
    ///
    /// Rejects invalid dimensions, a mismatched sample count and nonfinite samples.
    pub fn new(width: usize, height: usize, samples: Vec<f32>) -> Result<Self, String> {
        validate_samples(width, height, &samples)?;
        Ok(Self {
            width,
            height,
            samples,
            sample_encoding: SampleEncoding::Float,
            icc_profile: None,
            metadata: metadata::PhotoMetadata::default(),
            grayscale_array: false,
        })
    }

    /// Finish a private decoder's fully normalized unsigned sixteen-bit raster.
    ///
    /// The caller has replaced every sample with an unsigned code divided by
    /// the nonzero sixteen-bit white level, or initialized it to finite zero.
    ///
    /// # Errors
    ///
    /// Rejects invalid dimensions or a mismatched sample count.
    fn from_normalized_u16(
        width: usize,
        height: usize,
        samples: Vec<f32>,
        icc_profile: Option<Vec<u8>>,
    ) -> Result<Self, String> {
        Self::from_normalized_codes(width, height, samples, SampleEncoding::U16, icc_profile)
    }

    /// Admit an integer raster already converted to finite normalized samples.
    /// # Errors
    /// Returns invalid geometry or an incomplete decoded raster.
    fn from_normalized_codes(
        width: usize,
        height: usize,
        samples: Vec<f32>,
        sample_encoding: SampleEncoding,
        icc_profile: Option<Vec<u8>>,
    ) -> Result<Self, String> {
        validate_sample_count(width, height, samples.len())?;
        Ok(Self {
            width,
            height,
            samples,
            sample_encoding,
            icc_profile,
            metadata: metadata::PhotoMetadata::default(),
            grayscale_array: false,
        })
    }

    /// The width in pixels after orientation.
    #[must_use]
    pub const fn width(&self) -> usize {
        self.width
    }

    /// The height in pixels after orientation.
    #[must_use]
    pub const fn height(&self) -> usize {
        self.height
    }

    /// Contiguous RGB triples in row-major order.
    #[must_use]
    pub fn samples(&self) -> &[f32] {
        &self.samples
    }

    /// Convert the checked raster in place without changing its dimensions.
    pub(crate) fn samples_mut(&mut self) -> &mut [f32] {
        &mut self.samples
    }

    /// Replace the raster while retaining the original sample encoding and metadata.
    ///
    /// # Errors
    /// Rejects invalid dimensions, sample counts, or nonfinite samples.
    pub(crate) fn resampled(
        self,
        [width, height]: [usize; 2],
        samples: Vec<f32>,
    ) -> Result<Self, String> {
        validate_samples(width, height, &samples)?;
        Ok(Self {
            width,
            height,
            samples,
            ..self
        })
    }

    /// Transfer ownership of the interleaved RGB samples.
    #[must_use]
    pub fn into_samples(self) -> Vec<f32> {
        self.samples
    }

    /// Encoded source precision, for consumers that choose export precision.
    #[must_use]
    pub const fn sample_encoding(&self) -> SampleEncoding {
        self.sample_encoding
    }

    /// Whether a two-dimensional numeric array supplied the channel layout.
    #[must_use]
    pub const fn is_grayscale_array(&self) -> bool {
        self.grayscale_array
    }

    /// Preserve a two-dimensional array's one-channel representation.
    ///
    /// The original samples or all inputs to the resulting frame must come
    /// from grayscale arrays. Working pixels remain interleaved RGB.
    pub(crate) const fn mark_grayscale_array(&mut self) {
        self.grayscale_array = true;
    }

    /// Carry an existing profile through processing in the same RGB code space.
    pub fn set_icc_profile(&mut self, profile: Option<Vec<u8>>) {
        self.icc_profile = profile;
    }

    /// The original embedded ICC profile when the format supplied one.
    #[must_use]
    pub fn icc_profile(&self) -> Option<&[u8]> {
        self.icc_profile.as_deref()
    }
}

/// Decode one complete image while retaining source precision in the working samples.
///
/// Supported inputs include standard raster formats, `NumPy` grayscale/RGB arrays
/// and fully developed DNG and CR3 camera RAW.
///
/// # Errors
///
/// Returns a source-path diagnostic for unsupported, malformed, nonfinite or
/// oversized images and for filesystem errors.
pub fn decode(path: &Path) -> Result<RgbImage, String> {
    decode_original(path, &mut Vec::new())?.into_rgb()
}

/// Decode an original, keeping an eligible TIFF's integer allocation for a later original.
/// # Errors
/// Returns the same named input errors as one-shot decoding.
pub(crate) fn decode_original(
    path: &Path,
    strip_buffer: &mut Vec<u16>,
) -> Result<Original, String> {
    decode_file(path, strip_buffer)
        .map_err(|error| format!("could not decode input {}: {error}", path.display()))
}

/// Read only a compatible packed source, leaving other formats for the job owner.
/// # Errors
/// Returns a named filesystem or malformed TIFF error.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn try_decode_compact(
    path: &Path,
    staging: CompactImport,
) -> Result<Option<Original>, String> {
    let read = || {
        if matches!(extension(path).as_deref(), Some("dng" | "cr3" | "npy")) {
            return Ok(None);
        }
        let mut stream = BufReader::new(open_regular(path)?);
        if detect_raster(&mut stream)? != Some(ImageFormat::Tiff) {
            return Ok(None);
        }
        strips::decode(&mut stream, &mut Vec::new(), Some(staging))
    };
    read().map_err(|error| format!("could not decode input {}: {error}", path.display()))
}

/// Decode one owned source without a filesystem.
///
/// Only the suffix is used to identify camera RAW and numeric arrays. Other
/// images are identified from their contents and use the normal raster limits.
///
/// # Errors
///
/// Returns a named error for malformed, oversized or unsupported input.
pub fn decode_bytes(name: &str, bytes: Vec<u8>) -> Result<RgbImage, String> {
    let path = Path::new(name);
    decode_owned(path, bytes).map_err(|error| format!("could not decode input {name}: {error}"))
}

/// Read ordinary raster header dimensions without decoding or allocating pixels.
///
/// Camera raws, `NumPy` arrays and `OpenEXR` keep their existing codec admission.
/// The caller can supply a bounded reader and fall back to that admission if
/// the header is unavailable. Orientation can swap the two axes.
/// # Errors
/// Returns a read or header error from the selected decoder.
pub fn inspect_raster_dimensions(
    name: &str,
    stream: impl BufRead + Seek,
) -> Result<Option<[usize; 2]>, String> {
    if matches!(
        extension(Path::new(name)).as_deref(),
        Some("cr3" | "dng" | "npy")
    ) {
        return Ok(None);
    }
    let reader = ImageReader::new(stream)
        .with_guessed_format()
        .map_err(|error| error.to_string())?;
    if !matches!(
        reader.format(),
        Some(ImageFormat::Bmp | ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::Tiff)
    ) {
        return Ok(None);
    }
    let (width, height) = reader
        .into_dimensions()
        .map_err(|error| error.to_string())?;
    Ok(Some([
        usize::try_from(width).map_err(|error| error.to_string())?,
        usize::try_from(height).map_err(|error| error.to_string())?,
    ]))
}

/// Dispatch a byte-backed source to the shared codec or camera developer.
///
/// # Errors
///
/// Returns a byte-limit or format-specific failure.
fn decode_owned(path: &Path, bytes: Vec<u8>) -> Result<RgbImage, String> {
    if u32::try_from(bytes.len()).map_or(true, |length| length > MAX_ENCODED_BYTES) {
        return Err("encoded image exceeds the byte limit".to_owned());
    }
    match extension(path).as_deref() {
        Some("dng" | "cr3") => raw::decode_owned(bytes, path, None),
        Some("npy") => npy::decode(Cursor::new(bytes)),
        _ => {
            let mut stream = Cursor::new(bytes);
            let format = detect_raster(&mut stream)?;
            decode_raster(&mut stream, format, &mut Vec::new())?.into_rgb()
        }
    }
}

/// Select the actual format decoder for a regular file.
///
/// # Errors
///
/// Returns regular-file, filesystem, or format-specific errors.
fn decode_file(path: &Path, strip_buffer: &mut Vec<u16>) -> Result<Original, String> {
    let input = open_regular(path)?;
    decode_opened(path, input, strip_buffer)
}

/// Decode a native snapshot using the same bounded file codecs as an ordinary original.
/// # Errors
/// Returns a codec, metadata, or raster failure.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn decode_snapshot(input: File, name: &str) -> Result<RgbImage, String> {
    decode_opened(Path::new(name), input, &mut Vec::new())?.into_rgb()
}

/// Select the codec using an already opened regular file and its source format name.
/// # Errors
/// Returns a decoder, orientation, or allocation failure.
fn decode_opened(
    path: &Path,
    input: File,
    strip_buffer: &mut Vec<u16>,
) -> Result<Original, String> {
    let extension = extension(path);
    if matches!(extension.as_deref(), Some("dng" | "cr3" | "npy")) {
        *strip_buffer = Vec::new();
    }
    match extension.as_deref() {
        Some("dng" | "cr3") => raw::decode(input, path).map(Original::Rgb),
        Some("npy") => npy::decode(BufReader::new(input)).map(Original::Rgb),
        _ => {
            let mut stream = BufReader::new(input);
            let format = detect_raster(&mut stream)?;
            if format == Some(ImageFormat::Tiff) {
                if let Some(mut frame) = tiled::decode(stream.get_ref())? {
                    *strip_buffer = Vec::new();
                    frame.metadata = read_tiff_metadata(&mut stream);
                    return Ok(Original::Rgb(frame));
                }
                stream.rewind().map_err(|error| error.to_string())?;
            }
            decode_raster(&mut stream, format, strip_buffer)
        }
    }
}

/// Normalize extensions for formats that dispatch by name.
fn extension(path: &Path) -> Option<String> {
    path.extension()
        .and_then(OsStr::to_str)
        .map(str::to_ascii_lowercase)
}

/// Read ordinary JPEGs for display without expanding their byte samples to float.
/// # Errors
/// Returns a file, image limit, orientation, or JPEG decoding error.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn display_jpeg(path: &Path) -> Result<Option<image::RgbImage>, String> {
    if !path
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("jpg") || extension.eq_ignore_ascii_case("jpeg")
        })
    {
        return Ok(None);
    }
    let mut stream = BufReader::new(open_regular(path)?);
    if detect_raster(&mut stream)? != Some(ImageFormat::Jpeg) {
        return Ok(None);
    }
    let (jpeg, profile, _) = read_raster(&mut stream, Some(ImageFormat::Jpeg))?;
    Ok(profile.is_none().then(|| jpeg.into_rgb8()))
}

/// Open an image only after rejecting special files.
/// # Errors
/// Returns an inaccessible, nonregular, or unreadable file.
pub(crate) fn open_regular(path: &Path) -> Result<File, String> {
    if !fs::metadata(path)
        .map_err(|error| error.to_string())?
        .is_file()
    {
        return Err("expected a regular image file".to_owned());
    }
    File::open(path).map_err(|error| error.to_string())
}

/// Sniff a raster format without advancing its seekable input.
///
/// # Errors
/// Returns an input read or seek error.
fn detect_raster(stream: &mut (impl BufRead + Seek)) -> Result<Option<ImageFormat>, String> {
    ImageReader::new(stream)
        .with_guessed_format()
        .map(|reader| reader.format())
        .map_err(|error| error.to_string())
}

/// Apply header limits and orientation before converting raster samples.
///
/// # Errors
///
/// Returns header-limit, malformed-raster, or conversion errors.
fn decode_raster(
    stream: &mut (impl BufRead + Seek),
    format: Option<ImageFormat>,
    strip_buffer: &mut Vec<u16>,
) -> Result<Original, String> {
    if format == Some(ImageFormat::Tiff) {
        if let Some(mut frame) = strips::decode(stream, strip_buffer, None)? {
            if let Original::Rgb(image) = &mut frame {
                image.metadata = read_tiff_metadata(stream);
            }
            return Ok(frame);
        }
        stream.rewind().map_err(|error| error.to_string())?;
    }
    *strip_buffer = Vec::new();
    let (image, profile, metadata) = read_raster(stream, format)?;
    let mut image = raster_to_rgb(image, format, profile)?;
    image.metadata = metadata;
    Ok(Original::Rgb(image))
}

/// Apply the same decoder limits and orientation to display and stack inputs.
/// # Errors
/// Returns a codec, image limit, orientation, or profile error.
fn read_raster(
    stream: &mut (impl BufRead + Seek),
    format: Option<ImageFormat>,
) -> Result<(DynamicImage, Option<Vec<u8>>, metadata::PhotoMetadata), String> {
    let mut reader = ImageReader::new(&mut *stream);
    if let Some(format) = format {
        reader.set_format(format);
    }
    let is_tiff = format == Some(ImageFormat::Tiff);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_AXIS);
    limits.max_image_height = Some(MAX_AXIS);
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder().map_err(|error| error.to_string())?;
    let (width, height) = decoder.dimensions();
    let _count = checked_pixel_count(
        usize::try_from(width).map_err(|error| error.to_string())?,
        usize::try_from(height).map_err(|error| error.to_string())?,
    )?;
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    limits
        .reserve(decoder.total_bytes())
        .map_err(|error| error.to_string())?;
    decoder
        .set_limits(limits)
        .map_err(|error| error.to_string())?;
    let orientation = decoder.orientation().map_err(|error| error.to_string())?;
    let profile = if is_tiff {
        None
    } else {
        decoder.icc_profile().map_err(|error| error.to_string())?
    };
    let metadata = if is_tiff {
        metadata::PhotoMetadata::default()
    } else {
        decoder
            .exif_metadata()
            .ok()
            .flatten()
            .map_or_else(metadata::PhotoMetadata::default, |bytes| {
                metadata::PhotoMetadata::from_exif(&bytes)
            })
    };
    let mut image = DynamicImage::from_decoder(decoder).map_err(|error| error.to_string())?;
    image.apply_orientation(orientation);
    let profile = if is_tiff {
        read_tiff_profile(stream)?
    } else {
        profile
    };
    let metadata = if is_tiff {
        read_tiff_metadata(stream)
    } else {
        metadata
    };
    Ok((image, profile, metadata))
}

/// Read the reference metadata without making optional tags a decode dependency.
fn read_tiff_metadata(stream: &mut (impl Read + Seek)) -> metadata::PhotoMetadata {
    stream
        .rewind()
        .ok()
        .and_then(|()| Decoder::new(stream).ok())
        .map_or_else(
            metadata::PhotoMetadata::default,
            metadata::PhotoMetadata::from_tiff,
        )
}

/// Read optional TIFF ICC metadata using the native directory's bounded byte API.
///
/// This uses the native TIFF IFD value budget, without relying on image
/// decoder profile handling. Keep the original bytes without applying a
/// color transformation.
///
/// # Errors
/// Returns a stream seek or directory read error.
fn read_tiff_profile(stream: &mut (impl Read + Seek)) -> Result<Option<Vec<u8>>, String> {
    stream.rewind().map_err(|error| error.to_string())?;
    let decoder = Decoder::new(stream).map_err(|error| error.to_string())?;
    Ok(profile_from_tiff(decoder))
}

/// Return a TIFF's optional byte profile within the native directory metadata budget.
fn profile_from_tiff<R: Read + Seek>(decoder: Decoder<R>) -> Option<Vec<u8>> {
    let mut limits = tiff::decoder::Limits::default();
    // The pinned byte-buffer reader charges tag storage against the decoder's data cap.
    limits.decoding_buffer_size = limits.ifd_value_size;
    let mut decoder = decoder.with_limits(limits);
    let mut payload = ValueBuffer::empty(Type::UNDEFINED);
    let found = decoder
        .image_ifd()
        .find_tag_buf(Tag::IccProfile, &mut payload)
        .ok()
        .flatten()
        .is_some();
    (found && matches!(payload.data_type(), Type::BYTE | Type::UNDEFINED))
        .then(|| payload.as_bytes().to_vec())
}

/// Return a checked pixel count before allocating a buffer or reading samples.
///
/// # Errors
///
/// Rejects empty, oversized, or unaddressable dimensions.
pub(crate) fn checked_pixel_count(width: usize, height: usize) -> Result<usize, String> {
    let pixels = width
        .checked_mul(height)
        .ok_or_else(|| "image area overflowed".to_owned())?;
    let axis_limit = usize::try_from(MAX_AXIS).map_err(|error| error.to_string())?;
    if width > axis_limit || height > axis_limit || pixels > MAX_PIXELS {
        return Err(format!(
            "dimensions {width}×{height} exceed the image limit of {MAX_PIXELS} pixels and {MAX_AXIS} per axis"
        ));
    }
    if pixels == 0 {
        return Err("image dimensions must be nonzero".to_owned());
    }
    Ok(pixels)
}

/// Validate length and finite values at the boundary to full-precision processing.
///
/// # Errors
///
/// Rejects shape, sample count, and nonfinite values.
fn validate_samples(width: usize, height: usize, samples: &[f32]) -> Result<(), String> {
    validate_sample_count(width, height, samples.len())?;
    if samples.iter().any(|sample| !sample.is_finite()) {
        return Err("image contains nonfinite samples".to_owned());
    }
    Ok(())
}

/// Require a fully sized packed RGB raster.
///
/// # Errors
///
/// Rejects invalid dimensions, unaddressable RGB or a mismatched sample count.
fn validate_sample_count(width: usize, height: usize, samples: usize) -> Result<(), String> {
    let count = checked_pixel_count(width, height)?
        .checked_mul(3)
        .ok_or_else(|| "RGB sample count overflowed".to_owned())?;
    if samples != count {
        return Err("sample count does not match image dimensions".to_owned());
    }
    Ok(())
}

/// Convert native samples directly to working RGB without an eight-bit intermediate.
///
/// # Errors
///
/// Returns unsupported color or invalid working-frame errors.
fn raster_to_rgb(
    image: DynamicImage,
    format: Option<ImageFormat>,
    icc_profile: Option<Vec<u8>>,
) -> Result<RgbImage, String> {
    let width = usize::try_from(image.width()).map_err(|error| error.to_string())?;
    let height = usize::try_from(image.height()).map_err(|error| error.to_string())?;
    let sample_encoding = match image.color() {
        ColorType::L8 | ColorType::La8 | ColorType::Rgb8 | ColorType::Rgba8 => SampleEncoding::U8,
        ColorType::L16 | ColorType::La16 | ColorType::Rgb16 | ColorType::Rgba16 => {
            SampleEncoding::U16
        }
        ColorType::Rgb32F | ColorType::Rgba32F => SampleEncoding::Float,
        _ => return Err("unsupported native sample precision".to_owned()),
    };
    let samples = match image {
        DynamicImage::ImageRgb8(rgb) => rgb
            .into_raw()
            .into_iter()
            .map(|sample| f32::from(sample) / f32::from(u8::MAX))
            .collect(),
        image => image.into_rgb32f().into_raw(),
    };
    if sample_encoding != SampleEncoding::Float {
        return RgbImage::from_normalized_codes(
            width,
            height,
            samples,
            sample_encoding,
            icc_profile,
        );
    }
    let mut frame = RgbImage::new(width, height, samples)?;
    // Float TIFF workflows can encode 0–255 values instead of normalized 0–1.
    // Limit the compatibility conversion to that range; retain arbitrary HDR.
    if format == Some(ImageFormat::Tiff) {
        normalize_float_codes(&mut frame.samples);
    }
    frame.icc_profile = icc_profile;
    Ok(frame)
}

/// Interpret a nonnegative float raster in the normalized or 8-bit code range.
fn normalize_float_codes(samples: &mut [f32]) {
    let (min, max) = samples
        .iter()
        .copied()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), sample| {
            (low.min(sample), high.max(sample))
        });
    if min >= 0.0 && max > 1.0 && max <= 255.0 {
        for sample in samples {
            *sample /= 255.0;
        }
    }
}

/// Round clamped normalized samples to full sixteen-bit codes.
#[expect(
    clippy::as_conversions,
    reason = "Clamped rounded float converted to its integer code"
)]
#[expect(
    clippy::cast_possible_truncation,
    reason = "Rounded value is in the full u16 range"
)]
#[expect(
    clippy::cast_sign_loss,
    reason = "Clamping guarantees a nonnegative sample"
)]
pub(crate) fn quantize16(sample: f32) -> u16 {
    (sample.clamp(0.0, 1.0) * f32::from(u16::MAX)).round() as u16
}
