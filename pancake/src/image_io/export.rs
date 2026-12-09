//! Full-precision encoding followed by same-directory atomic publication.

use std::borrow::Cow;
use std::ffi::OsStr;
use std::fs;
use std::io::{BufWriter, Cursor, ErrorKind, Seek, Write};
use std::path::{Path, PathBuf};

use image::codecs::jpeg::JpegEncoder;
use image::codecs::openexr::OpenExrEncoder;
use image::{ExtendedColorType, ImageEncoder};
use same_file::Handle;
use tempfile::NamedTempFile;
use tiff::encoder::{TiffEncoder, TiffValue, colortype};
use tiff::tags::Tag;

use super::{RgbImage, quantize16};
use crate::config::{BitDepth, options::Choice};

/// Format selected by the destination suffix.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    /// Lossless integer PNG.
    Png,
    /// Lossy eight-bit JPEG.
    #[serde(rename = "jpg")]
    Jpeg,
    /// Lossless integer TIFF.
    Tiff,
    /// Lossless floating-point RGB `OpenEXR`.
    Exr,
}

impl ExportFormat {
    /// Formats in workspace order, with the names used by settings and docs.
    pub const CHOICES: [Choice<Self>; 4] = [
        Choice {
            id: "png",
            label: "PNG",
            value: Self::Png,
        },
        Choice {
            id: "jpg",
            label: "JPEG",
            value: Self::Jpeg,
        },
        Choice {
            id: "tiff",
            label: "TIFF",
            value: Self::Tiff,
        },
        Choice {
            id: "exr",
            label: "OpenEXR",
            value: Self::Exr,
        },
    ];

    /// Whether the encoder supports a choice of integer precision.
    #[must_use]
    pub const fn has_integer_precision(self) -> bool {
        matches!(self, Self::Png | Self::Tiff)
    }

    /// Preferred filename suffix for this encoder.
    #[must_use]
    pub const fn suffix(self) -> &'static str {
        self.file_type().0
    }

    /// Describe the preferred extension, aliases, and media type together.
    pub(crate) const fn file_type(self) -> (&'static str, &'static [&'static str], &'static str) {
        match self {
            Self::Png => ("png", &["png"], "image/png"),
            Self::Jpeg => ("jpg", &["jpg", "jpeg"], "image/jpeg"),
            Self::Tiff => ("tif", &["tif", "tiff"], "image/tiff"),
            Self::Exr => ("exr", &["exr"], "image/x-exr"),
        }
    }

    /// Resolve the format before creating temporary output.
    ///
    /// # Errors
    /// Returns an error if the suffix is absent or unsupported.
    pub fn from_path(path: &Path) -> Result<Self, String> {
        let extension = path.extension().and_then(OsStr::to_str).unwrap_or_default();
        Self::CHOICES
            .into_iter()
            .map(|choice| choice.value)
            .find(|format| {
                format
                    .file_type()
                    .1
                    .iter()
                    .any(|suffix| extension.eq_ignore_ascii_case(suffix))
            })
            .ok_or_else(|| format!("unsupported export format: {}", path.display()))
    }

    /// Validate lossy quality before opening an export stream.
    ///
    /// # Errors
    /// Returns an error for JPEG qualities outside the percentage range.
    pub(crate) fn check_quality(self, quality: u8) -> Result<(), String> {
        if self == Self::Jpeg && !(1..=100).contains(&quality) {
            return Err(format!(
                "JPEG quality must be between 1 and 100; got {quality}"
            ));
        }
        Ok(())
    }

    /// Write the complete image to a seekable byte stream.
    ///
    /// # Errors
    /// Returns an encoder or write failure for the selected format.
    pub(crate) fn encode(
        self,
        file: &mut (impl Write + Seek),
        frame: &RgbImage,
        depth: BitDepth,
        jpeg_quality: u8,
    ) -> Result<(), String> {
        let width = u32::try_from(frame.width()).map_err(encoding_error)?;
        let height = u32::try_from(frame.height()).map_err(encoding_error)?;
        if self != Self::Exr && frame.is_grayscale_array() {
            require_grayscale_samples(frame)?;
        }
        match self {
            Self::Png => write_png(file, frame, width, height, depth),
            Self::Jpeg => write_jpeg(file, frame, width, height, jpeg_quality),
            Self::Tiff => match (depth, frame.is_grayscale_array()) {
                (BitDepth::Eight, false) => {
                    write_tiff::<colortype::RGB8>(file, frame, width, height, quantize8)
                }
                (BitDepth::Sixteen, false) => {
                    write_tiff::<colortype::RGB16>(file, frame, width, height, quantize16)
                }
                (BitDepth::Eight, true) => {
                    write_tiff::<colortype::Gray8>(file, frame, width, height, quantize8)
                }
                (BitDepth::Sixteen, true) => {
                    write_tiff::<colortype::Gray16>(file, frame, width, height, quantize16)
                }
            },
            Self::Exr => OpenExrEncoder::new(file)
                .write_image(
                    bytemuck::cast_slice(&crate::color::exr_samples(frame)?),
                    width,
                    height,
                    ExtendedColorType::Rgb32F,
                )
                .map_err(encoding_error),
        }
    }
}

/// Encode an image with the normal export precision and metadata into owned bytes.
///
/// # Errors
///
/// Returns invalid JPEG quality, shape, or an encoding error.
pub fn encode_bytes(
    frame: &RgbImage,
    format: ExportFormat,
    depth: BitDepth,
    jpeg_quality: u8,
) -> Result<Vec<u8>, String> {
    format.check_quality(jpeg_quality)?;
    let mut output = Cursor::new(Vec::new());
    format.encode(&mut output, frame, depth, jpeg_quality)?;
    Ok(output.into_inner())
}

/// A complete encoded output which can be committed or discarded.
#[derive(Debug)]
pub struct PreparedExport {
    /// Staging file in the destination directory. Dropping it rolls back preparation.
    file: NamedTempFile,
    /// Absolute publication path with its parent already resolved.
    destination: PathBuf,
    /// Source aliases to recheck at commit.
    sources: Vec<PathBuf>,
    /// Format-specific reduction in requested precision.
    warning: Option<&'static str>,
}

impl PreparedExport {
    /// Resolve a candidate path and reject aliases of inputs before staging.
    /// # Errors
    /// Returns a missing directory, invalid path, or alias of a source.
    pub(crate) fn resolve_destination(path: &Path, sources: &[PathBuf]) -> Result<PathBuf, String> {
        let destination = absolute_destination(path)?;
        check_source_alias(&destination, sources)?;
        Ok(destination)
    }

    /// Stage any export with the existing destination and rollback contract.
    /// # Errors
    /// Returns a destination, source alias, encoding, or flush error.
    pub fn stage(
        path: &Path,
        sources: &[PathBuf],
        warning: Option<&'static str>,
        encode: impl FnOnce(&mut BufWriter<&mut fs::File>) -> Result<(), String>,
    ) -> Result<Self, String> {
        let destination = Self::resolve_destination(path, sources)?;
        let parent = destination
            .parent()
            .ok_or_else(|| format!("missing export directory: {}", destination.display()))?;
        let mut file =
            NamedTempFile::new_in(parent).map_err(|error| destination_error(path, &error))?;
        {
            let mut writer = BufWriter::new(file.as_file_mut());
            encode(&mut writer)?;
            writer
                .flush()
                .map_err(|error| destination_error(path, &error))?;
        }
        file.as_file()
            .sync_all()
            .map_err(|error| destination_error(path, &error))?;
        Ok(Self {
            file,
            destination,
            sources: sources.to_vec(),
            warning,
        })
    }

    /// Report a reduction in requested precision independent of publication.
    #[must_use]
    pub const fn warning(&self) -> Option<&'static str> {
        self.warning
    }

    /// Actual publication path after resolving the destination directory.
    #[must_use]
    pub fn destination(&self) -> &Path {
        &self.destination
    }

    /// Include other currently loaded originals in the commit-time alias guard.
    /// # Errors
    /// Returns an error if the staged destination already aliases an added source.
    pub fn protect_sources(&mut self, sources: &[PathBuf]) -> Result<(), String> {
        check_source_alias(&self.destination, sources)?;
        self.sources.extend_from_slice(sources);
        Ok(())
    }

    /// Keep a complete file under a queue-owned name for durable publication.
    /// # Errors
    /// Returns an invalid parent, staging, or ownership error.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn keep_for_queue(self) -> Result<PathBuf, String> {
        let path = &self.destination;
        let directory = path
            .parent()
            .ok_or("The queued destination is missing its directory.")?;
        let reserved = tempfile::Builder::new()
            .prefix(crate::project::QUEUE_STAGE_PREFIX)
            .tempfile_in(directory)
            .map_err(|error| destination_error(path, &error))?
            .into_temp_path();
        let _encoded = self
            .file
            .persist(&reserved)
            .map_err(|error| destination_error(path, &error.error))?;
        reserved
            .keep()
            .map_err(|error| destination_error(path, &error.error))
    }

    /// Publish a new file without replacing an existing destination entry.
    ///
    /// # Errors
    /// Returns a collision, source alias, or other publication error. Dropping
    /// the staged file on error preserves the previous destination.
    pub fn publish_no_replace(self) -> Result<PathBuf, String> {
        check_source_alias(&self.destination, &self.sources)?;
        let _published = self
            .file
            .persist_noclobber(&self.destination)
            .map_err(|error| destination_error(&self.destination, &error.error))?;
        Ok(self.destination)
    }

    /// Atomically install the complete output. Failed installation preserves
    /// existing data and discards staging.
    ///
    /// # Errors
    ///
    /// Returns an error if the destination aliases a source or cannot be replaced.
    pub fn publish(self) -> Result<(), String> {
        check_source_alias(&self.destination, &self.sources)?;
        let _published = self
            .file
            .persist(&self.destination)
            .map_err(|error| destination_error(&self.destination, &error.error))?;
        Ok(())
    }
}

/// Encode and flush an export alongside a destination without changing it.
/// Dropping the returned handle discards the encoded output.
///
/// # Errors
///
/// Returns an error for unsupported formats, invalid dimensions or quality,
/// a destination that aliases a source, or a staging/encoding failure.
pub fn prepare_export(
    path: &Path,
    frame: &RgbImage,
    depth: BitDepth,
    jpeg_quality: u8,
    sources: &[PathBuf],
) -> Result<PreparedExport, String> {
    let format = ExportFormat::from_path(path)?;
    format.check_quality(jpeg_quality)?;
    let warning = (format == ExportFormat::Jpeg && depth == BitDepth::Sixteen).then_some(
        "JPEG supports 8-bit samples; the 16-bit request will be exported as 8-bit JPEG.",
    );
    PreparedExport::stage(path, sources, warning, |writer| {
        format
            .encode(writer, frame, depth, jpeg_quality)
            .map_err(|error| encoding_error_at(path, &error))
    })
}

/// Export and commit a complete image in one operation.
///
/// # Errors
///
/// Returns an error if preparation or publication fails, preserving sources
/// and any old destination.
pub fn export(
    path: &Path,
    frame: &RgbImage,
    depth: BitDepth,
    jpeg_quality: u8,
    sources: &[PathBuf],
) -> Result<(), String> {
    prepare_export(path, frame, depth, jpeg_quality, sources)?.publish()
}

/// Resolve only the parent directory so a destination symlink remains detectable.
///
/// # Errors
/// Returns an error when the file name is missing or the directory is inaccessible.
fn absolute_destination(path: &Path) -> Result<PathBuf, String> {
    let file_name = path
        .file_name()
        .ok_or_else(|| format!("missing export file name: {}", path.display()))?;
    let directory = path
        .parent()
        .filter(|directory| !directory.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let parent = fs::canonicalize(directory).map_err(|error| destination_error(path, &error))?;
    Ok(parent.join(file_name))
}

/// Detect aliases by file identity, including hardlinks and followed symlinks.
///
/// # Errors
/// Returns an error when an input matches the destination or identity inspection fails.
fn check_source_alias(destination: &Path, sources: &[PathBuf]) -> Result<(), String> {
    match fs::metadata(destination) {
        Ok(info) if info.is_file() => {}
        Ok(_) => {
            return Err(format!(
                "export destination {} is not a regular file",
                destination.display()
            ));
        }
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(destination_error(destination, &error)),
    }
    if sources.is_empty() {
        return Ok(());
    }
    let target =
        Handle::from_path(destination).map_err(|error| destination_error(destination, &error))?;
    for source in sources {
        match Handle::from_path(source) {
            Ok(handle) if handle == target => {
                return Err(format!(
                    "export destination {} aliases input {}",
                    destination.display(),
                    source.display()
                ));
            }
            Ok(_) => {}
            // Retained GUI images remain usable after a source is removed.
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => {
                return Err(format!(
                    "cannot inspect input {}: {error}",
                    source.display()
                ));
            }
        }
    }
    Ok(())
}

/// Stream rows of big-endian PNG samples with at most one row of staging bytes.
///
/// # Errors
/// Returns an allocation, encoding, or write failure.
fn write_png(
    file: &mut impl Write,
    frame: &RgbImage,
    width: u32,
    height: u32,
    depth: BitDepth,
) -> Result<(), String> {
    let mut info = png::Info::with_size(width, height);
    info.color_type = if frame.is_grayscale_array() {
        png::ColorType::Grayscale
    } else {
        png::ColorType::Rgb
    };
    info.bit_depth = match depth {
        BitDepth::Eight => png::BitDepth::Eight,
        BitDepth::Sixteen => png::BitDepth::Sixteen,
    };
    info.icc_profile = frame.icc_profile().map(Cow::Borrowed);
    info.exif_metadata = frame.metadata.exif()?.map(Cow::Owned);
    let encoder = png::Encoder::with_info(file, info).map_err(encoding_error)?;
    let mut writer = encoder.write_header().map_err(encoding_error)?;
    let mut stream = writer.stream_writer().map_err(encoding_error)?;
    let row_sample_count = frame.width().checked_mul(3).ok_or("PNG row is too wide")?;
    let stride = integer_sample_stride(frame);
    let row_byte_count = row_sample_count
        .div_ceil(stride)
        .checked_mul(if depth == BitDepth::Eight { 1 } else { 2 })
        .ok_or("PNG row byte count overflow")?;
    let mut row = Vec::new();
    row.try_reserve_exact(row_byte_count)
        .map_err(encoding_error)?;
    for channels in frame.samples().chunks_exact(row_sample_count) {
        row.clear();
        let samples = channels.iter().copied().step_by(stride);
        match depth {
            BitDepth::Eight => row.extend(samples.map(quantize8)),
            BitDepth::Sixteen => {
                row.extend(samples.flat_map(|sample| quantize16(sample).to_be_bytes()));
            }
        }
        stream.write_all(&row).map_err(encoding_error)?;
    }
    stream.finish().map_err(encoding_error)?;
    writer.finish().map_err(encoding_error)
}

/// Encode eight-bit JPEG with the source layout, quality, and ICC metadata.
///
/// # Errors
/// Returns an allocation, encoding, or write failure.
fn write_jpeg(
    file: &mut impl Write,
    frame: &RgbImage,
    width: u32,
    height: u32,
    quality: u8,
) -> Result<(), String> {
    let stride = integer_sample_stride(frame);
    let mut samples = Vec::new();
    samples
        .try_reserve_exact(frame.samples().len().div_ceil(stride))
        .map_err(encoding_error)?;
    samples.extend(
        frame
            .samples()
            .iter()
            .copied()
            .step_by(stride)
            .map(quantize8),
    );
    let color_type = if frame.is_grayscale_array() {
        ExtendedColorType::L8
    } else {
        ExtendedColorType::Rgb8
    };
    let mut encoder = JpegEncoder::new_with_quality(file, quality);
    if let Some(exif) = frame.metadata.exif()? {
        encoder.set_exif_metadata(exif).map_err(encoding_error)?;
    }
    if let Some(profile) = frame.icc_profile() {
        encoder
            .set_icc_profile(profile.to_vec())
            .map_err(encoding_error)?;
    }
    encoder
        .write_image(&samples, width, height, color_type)
        .map_err(encoding_error)
}

/// Write direct typed TIFF strips into a spool using one reusable conversion buffer.
///
/// # Errors
/// Returns an allocation, encoding, or write failure.
fn write_tiff<C: colortype::ColorType>(
    file: &mut (impl Write + Seek),
    frame: &RgbImage,
    width: u32,
    height: u32,
    quantize: fn(f32) -> C::Inner,
) -> Result<(), String>
where
    [C::Inner]: TiffValue,
{
    let mut encoder = TiffEncoder::new(file).map_err(encoding_error)?;
    let capture = frame.metadata.write_capture(&mut encoder)?;
    let mut image = encoder
        .new_image::<C>(width, height)
        .map_err(encoding_error)?;
    if let Some(profile) = frame.icc_profile() {
        image
            .encoder()
            .write_tag(Tag::IccProfile, profile)
            .map_err(encoding_error)?;
    }
    frame.metadata.write(image.encoder(), capture)?;
    let mut samples = frame
        .samples()
        .iter()
        .copied()
        .step_by(integer_sample_stride(frame));
    let mut strip = Vec::new();
    while image.next_strip_sample_count() != 0 {
        let count = usize::try_from(image.next_strip_sample_count()).map_err(encoding_error)?;
        strip.clear();
        strip.try_reserve_exact(count).map_err(encoding_error)?;
        strip.extend(samples.by_ref().take(count).map(quantize));
        image.write_strip(&strip).map_err(encoding_error)?;
    }
    image.finish().map_err(encoding_error)
}

/// Select one channel from each validated gray RGB triple, or every RGB sample.
const fn integer_sample_stride(frame: &RgbImage) -> usize {
    if frame.is_grayscale_array() { 3 } else { 1 }
}

/// Verify that writing one sample per source pixel preserves the fused result.
///
/// # Errors
/// Returns an error if any pixel marked grayscale contains unequal channels.
fn require_grayscale_samples(frame: &RgbImage) -> Result<(), String> {
    if frame
        .samples()
        .as_chunks::<3>()
        .0
        .iter()
        .all(|[red, green, blue]| {
            red.to_bits() == green.to_bits() && red.to_bits() == blue.to_bits()
        })
    {
        Ok(())
    } else {
        Err("grayscale array result contains unequal RGB samples".to_owned())
    }
}

/// Round clamped normalized samples to eight-bit codes.
#[expect(
    clippy::as_conversions,
    reason = "Clamped rounded float converted to its integer code"
)]
#[expect(
    clippy::cast_possible_truncation,
    reason = "Rounded value is in the full u8 range"
)]
#[expect(
    clippy::cast_sign_loss,
    reason = "Clamping guarantees a nonnegative sample"
)]
fn quantize8(sample: f32) -> u8 {
    (sample.clamp(0.0, 1.0) * f32::from(u8::MAX)).round() as u8
}

/// Convert write and allocation errors to the shared image boundary type.
fn encoding_error(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// Add the requested path to the encoder's failure.
fn encoding_error_at(path: &Path, error: &str) -> String {
    format!("cannot encode {}: {error}", path.display())
}

/// Identify the destination of a failed write, flush, or rename.
fn destination_error(path: &Path, error: &std::io::Error) -> String {
    format!("cannot publish export {}: {error}", path.display())
}
