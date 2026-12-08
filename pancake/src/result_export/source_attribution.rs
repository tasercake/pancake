//! Exact packed source records in a portable RGB16 PNG with a UTF-8 manifest.
//!
//! Red is the zero-based frame index. Green is the retained Parfait weight
//! code divided by 65535 when interpreted as a fraction, or zero for Depth
//! map. Blue is 65535 for valid records and zero for missing records. The
//! affine rows map full-canvas pixel centers to the indexed original, before
//! border clamping. Add the crop origin to PNG coordinates before mapping.

use std::borrow::Cow;
use std::io::Write;

use crate::config::Method;
use crate::job::{StackResult, unpack_source_record};
use crate::registration::{Affine, Bounds};

use super::{advance, codec_error, png_dimensions};

/// The PNG international text keyword for the versioned JSON manifest.
const METADATA_KEY: &str = "pancake-source-attribution";

/// Borrow the original record plane and carry the small, ordered input manifest.
struct Attribution<'a> {
    /// Full first-frame canvas holding the packed records.
    canvas: Bounds,
    /// Output rectangle in the coordinate system of the canvas.
    crop: Bounds,
    /// Packed original index and weight code for every canvas pixel.
    records: &'a [u32],
    /// Original basenames in the same order used during fusion.
    frames: Vec<Cow<'a, str>>,
    /// Canvas-to-original transforms in matching order.
    transforms: Vec<[[f32; 3]; 2]>,
    /// Whether the method computed a normalized original weight.
    weighted: bool,
}

/// Stream the finished result's attribution without another full-size plane.
/// # Errors
/// Returns unavailable records or names, invalid geometry, cancellation, or a write error.
pub(super) fn write(
    sink: &mut impl Write,
    result: &StackResult,
    labels: Option<&[String]>,
    progress: &mut impl FnMut(u32, u32) -> bool,
) -> Result<(), String> {
    let records = result
        .source_records()
        .ok_or("This result has no retained source attribution.")?;
    let transforms = result.source_transforms();
    let frames = match labels {
        Some(labels) => labels
            .iter()
            .map(|label| {
                label
                    .rsplit(['/', '\\'])
                    .next()
                    .filter(|name| !name.is_empty())
                    .map(Cow::Borrowed)
                    .ok_or_else(|| "A source attribution label has no file name.".to_owned())
            })
            .collect::<Result<Vec<_>, _>>()?,
        None => native_labels(result)?,
    };
    if frames.len() != transforms.len() {
        return Err("Source attribution labels do not match the result's input count.".into());
    }
    Attribution {
        canvas: result.canvas(),
        crop: result.crop(),
        records,
        frames,
        transforms: transforms.map(Affine::matrix).collect(),
        weighted: result.settings().method == Method::Parfait,
    }
    .encode(sink, progress)
}

/// Obtain basenames from the native job's captured source paths.
/// # Errors
/// Returns an error if a source path cannot identify a file.
#[cfg(not(target_family = "wasm"))]
fn native_labels(result: &StackResult) -> Result<Vec<Cow<'_, str>>, String> {
    result
        .sources()
        .iter()
        .map(|path| {
            path.file_name()
                .map(std::ffi::OsStr::to_string_lossy)
                .ok_or_else(|| "A source attribution path has no file name.".to_owned())
        })
        .collect()
}

/// Require the browser's ordered file labels, which live with the worker result.
/// # Errors
/// Always returns a missing-labels error when the caller omitted browser labels.
#[cfg(target_family = "wasm")]
fn native_labels(_result: &StackResult) -> Result<Vec<Cow<'_, str>>, String> {
    Err("Source attribution requires the original file names for this browser result.".into())
}

impl Attribution<'_> {
    /// Emit a versioned UTF-8 manifest with each transform keyed by red channel index.
    fn metadata(&self) -> String {
        serde_json::json!({
            "schema": "pancake-source-attribution-v1",
            "crop": [self.crop.x(), self.crop.y(), self.crop.width(), self.crop.height()],
            "frames": self.frames,
            "canvas_to_original": self.transforms,
            "weight": if self.weighted { "parfait-normalized-u16" } else { "unweighted" },
        })
        .to_string()
    }

    /// Write the exact data channels one cropped row at a time.
    /// # Errors
    /// Returns inconsistent canvas geometry, an allocation failure, cancellation, or a codec error.
    fn encode(
        &self,
        sink: &mut impl Write,
        progress: &mut impl FnMut(u32, u32) -> bool,
    ) -> Result<(), String> {
        let [x, y, width, height] = [
            self.crop.x(),
            self.crop.y(),
            self.crop.width(),
            self.crop.height(),
        ];
        let stride = self.canvas.width();
        let rows = self.canvas.height();
        let right = x.checked_add(width).filter(|&end| end <= stride);
        let bottom = y.checked_add(height).filter(|&end| end <= rows);
        let (Some(right), Some(bottom)) = (right, bottom) else {
            return Err("Source attribution crop is outside the result canvas.".into());
        };
        if stride.checked_mul(rows) != Some(self.records.len()) {
            return Err("Source attribution records do not match the result canvas.".into());
        }
        let [png_width, png_height] = png_dimensions([width, height])?;
        advance(progress, 0, png_height)?;
        let row_bytes = width
            .checked_mul(6)
            .ok_or("Source attribution row exceeds addressable bytes.")?;
        let mut row = Vec::new();
        row.try_reserve_exact(row_bytes).map_err(codec_error)?;
        let mut encoder = png::Encoder::new(sink, png_width, png_height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Sixteen);
        encoder
            .add_itxt_chunk(METADATA_KEY.to_owned(), self.metadata())
            .map_err(codec_error)?;
        let mut writer = encoder.write_header().map_err(codec_error)?;
        let mut stream = writer.stream_writer().map_err(codec_error)?;
        let source_rows = self.records.chunks_exact(stride).take(bottom).skip(y);
        for (done, source_row) in (1..=png_height).zip(source_rows) {
            row.clear();
            let cropped = source_row
                .get(x..right)
                .ok_or("Source attribution row is outside the result canvas.")?;
            for &record in cropped {
                let [frame, weight] = unpack_source_record(record);
                let pixel = if usize::from(frame) < self.frames.len() {
                    [frame, if self.weighted { weight } else { 0 }, u16::MAX]
                } else {
                    [0; 3]
                };
                row.extend(pixel.into_iter().flat_map(u16::to_be_bytes));
            }
            stream.write_all(&row).map_err(codec_error)?;
            advance(progress, done, png_height)?;
        }
        stream.finish().map_err(codec_error)?;
        writer.finish().map_err(codec_error)
    }
}

#[cfg(test)]
mod tests {
    //! Byte-level tests of crop, weight codes, and missing source records.

    use std::borrow::Cow;
    use std::io::Cursor;

    use super::{Affine, Attribution, Bounds};

    /// Cropping skips the surrounding records and preserves the exact stored bits.
    /// # Errors
    /// Returns geometry, codec, or channel comparison failures.
    #[test]
    fn cropped_records_preserve_frame_weight_and_validity_codes()
    -> Result<(), Box<dyn std::error::Error>> {
        let canvas = Bounds::new(0, 0, 4, 3)?;
        let crop = Bounds::new(1, 1, 2, 2)?;
        let records = [
            0,
            0,
            0,
            0,
            0,
            0x1234_0001,
            u32::MAX,
            0,
            0,
            0x4321_0000,
            0xffff_0001,
            0,
        ];
        let transform = Affine::from_matrix([[1.0, 0.0, -2.0], [0.0, 1.0, 3.0]])?;
        let mut attribution = Attribution {
            canvas,
            crop,
            records: &records,
            frames: vec![Cow::Borrowed("前.png"), Cow::Borrowed("후.png")],
            transforms: vec![Affine::IDENTITY.matrix(), transform.matrix()],
            weighted: true,
        };
        let expected = [
            [1, 0x1234, u16::MAX],
            [0, 0, 0],
            [0, 0x4321, u16::MAX],
            [1, u16::MAX, u16::MAX],
        ];
        check_png(&attribution, expected, "parfait-normalized-u16")?;
        attribution.weighted = false;
        check_png(
            &attribution,
            expected.map(|[frame, _, valid]| [frame, 0, valid]),
            "unweighted",
        )
    }

    /// Decode the raw samples and metadata to check both attribution variants.
    /// # Errors
    /// Returns codec or contract comparison failures.
    fn check_png(
        attribution: &Attribution<'_>,
        expected: [[u16; 3]; 4],
        weight: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut encoded = Vec::new();
        let mut updates = Vec::new();
        attribution.encode(&mut encoded, &mut |done, total| {
            updates.push((done, total));
            true
        })?;
        let mut reader = png::Decoder::new(Cursor::new(encoded)).read_info()?;
        let mut pixels = [0; 24];
        let raster = reader.next_frame(&mut pixels)?;
        let samples = pixels
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_be_bytes);
        let chunk = reader
            .info()
            .utf8_text
            .first()
            .ok_or("Attribution PNG is missing the UTF-8 manifest.")?;
        let metadata: serde_json::Value = serde_json::from_str(&chunk.get_text()?)?;
        if raster.width == 2
            && raster.height == 2
            && samples.eq(expected.into_iter().flatten())
            && updates == [(0, 2), (1, 2), (2, 2)]
            && metadata
                == serde_json::json!({
                    "schema": "pancake-source-attribution-v1",
                    "crop": [1, 1, 2, 2],
                    "frames": ["前.png", "후.png"],
                    "canvas_to_original": [[[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
                                           [[1.0, 0.0, -2.0], [0.0, 1.0, 3.0]]],
                    "weight": weight,
                })
        {
            Ok(())
        } else {
            Err("Attribution differs from the retained cropped source records.".into())
        }
    }
}
