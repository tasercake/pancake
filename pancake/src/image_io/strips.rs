//! Direct import of packed sixteen-bit TIFF strips.

use std::io::{Read, Seek};
use std::mem::size_of;

use rayon::prelude::*;
use tiff::decoder::{ChunkType, Decoder, DecodingSampleType, Limits};
use tiff::tags::Tag;

use super::{MAX_DECODE_BYTES, Original, RgbImage, checked_pixel_count, profile_from_tiff};

#[cfg(test)]
mod tests;

/// Leave small rasters on the calling thread and amortize parallel scheduling.
const PARALLEL_MIN_SAMPLES: usize = 1_048_576;

/// Validated RGB16 strips packed into device words without changing their codes.
#[derive(Debug)]
pub(crate) struct PackedRgb16 {
    /// Width followed by height.
    size: [usize; 2],
    /// Number of real samples, excluding a possible final pad.
    count: usize,
    /// Successive codes in each word's low and high halves.
    words: Vec<u32>,
    /// Embedded RGB profile in the original code space.
    profile: Option<Vec<u8>>,
}

impl PackedRgb16 {
    /// Original canvas dimensions.
    pub(crate) const fn size(&self) -> [usize; 2] {
        self.size
    }

    /// Number of original component samples to expand.
    pub(crate) const fn count(&self) -> usize {
        self.count
    }

    /// Preserve the source profile through composition.
    pub(crate) fn icc_profile(&self) -> Option<&[u8]> {
        self.profile.as_deref()
    }

    /// Give the device ownership of the compact input.
    pub(crate) fn into_words(self) -> Vec<u32> {
        self.words
    }

    /// Expand the source when a job operation requires host pixels.
    /// # Errors
    /// Returns invalid geometry or an allocation failure.
    pub(crate) fn into_rgb(self) -> Result<RgbImage, String> {
        let mut samples = Vec::new();
        samples
            .try_reserve_exact(self.count)
            .map_err(|error| error.to_string())?;
        samples.extend(
            self.words
                .into_iter()
                .flat_map(|word| {
                    let [a, b, c, d] = word.to_le_bytes();
                    [
                        normalize_code(u16::from_le_bytes([a, b])),
                        normalize_code(u16::from_le_bytes([c, d])),
                    ]
                })
                .take(self.count),
        );
        let [width, height] = self.size;
        RgbImage::from_normalized_u16(width, height, samples, self.profile)
    }
}

/// Identify a packed, uncompressed and already oriented RGB16 strip raster.
fn supported(decoder: &mut Decoder<impl Read + Seek>) -> bool {
    decoder.get_chunk_type() == ChunkType::Strip
        && matches!(decoder.colortype(), Ok(tiff::ColorType::RGB(16)))
        && matches!(
            decoder.find_tag_unsigned::<u16>(Tag::Compression),
            Ok(None | Some(1))
        )
        && matches!(
            decoder.find_tag_unsigned::<u16>(Tag::Orientation),
            Ok(None | Some(1))
        )
        && decoder
            .find_tag_unsigned_vec::<u16>(Tag::SampleFormat)
            .is_ok_and(|formats| {
                formats.is_none_or(|formats| formats.into_iter().all(|format| format == 1))
            })
}

/// Read native samples into their final integer buffer without the raster adapter's copy.
///
/// # Errors
/// Reports invalid dimensions, oversized strips or a malformed supported raster.
pub(super) fn decode(
    stream: &mut (impl Read + Seek),
    codes: &mut Vec<u16>,
    compact_canvas: Option<[usize; 2]>,
) -> Result<Option<Original>, String> {
    let Ok(mut decoder) = Decoder::new(stream) else {
        return Ok(None);
    };
    if !supported(&mut decoder) {
        return Ok(None);
    }
    let (width, height) = decoder.dimensions().map_err(|error| error.to_string())?;
    let width = usize::try_from(width).map_err(|error| error.to_string())?;
    let height = usize::try_from(height).map_err(|error| error.to_string())?;
    let sample_count = checked_pixel_count(width, height)?
        .checked_mul(3)
        .ok_or("RGB TIFF sample count overflowed")?;
    let bytes = sample_count
        .checked_mul(size_of::<u16>())
        .ok_or("RGB TIFF byte count overflowed")?;
    if !decoder.image_buffer_layout().is_ok_and(|layout| {
        layout.planes == 1
            && layout.sample_type == Some(DecodingSampleType::U16)
            && layout.complete_len == bytes
    }) {
        return Ok(None);
    }
    // Match the raster adapter's size limits even though it needs another full buffer.
    let limit = usize::try_from(MAX_DECODE_BYTES).map_err(|error| error.to_string())?;
    let intermediate = limit.saturating_sub(bytes.saturating_mul(2));
    let mut limits = Limits::default();
    limits.decoding_buffer_size = bytes;
    limits.intermediate_buffer_size = intermediate;
    limits.ifd_value_size = intermediate;
    let mut decoder = decoder.with_limits(limits);
    codes
        .try_reserve_exact(sample_count.saturating_sub(codes.len()))
        .map_err(|error| error.to_string())?;
    codes.resize(sample_count, 0);
    decoder
        .read_image_bytes(bytemuck::cast_slice_mut(codes.as_mut_slice()))
        .map_err(|error| error.to_string())?;
    let profile = profile_from_tiff(decoder);
    if compact_canvas == Some([width, height]) {
        return Ok(Some(Original::Packed(PackedRgb16 {
            size: [width, height],
            count: sample_count,
            words: pack(codes)?,
            profile,
        })));
    }
    let samples = normalize(codes)?;
    RgbImage::from_normalized_u16(width, height, samples, profile)
        .map(Original::Rgb)
        .map(Some)
}

/// Pack pairs in numerical low-to-high order on any host. The final word is zero-padded.
/// # Errors
/// Returns an allocation failure for the compact staging buffer.
fn pack(codes: &[u16]) -> Result<Vec<u32>, String> {
    let (pairs, tail) = codes.as_chunks::<2>();
    let mut words = Vec::new();
    words
        .try_reserve_exact(codes.len().div_ceil(2))
        .map_err(|error| error.to_string())?;
    let pair = |&[low, high]: &[u16; 2]| u32::from(low) | (u32::from(high) << 16);
    words.extend(pairs.iter().map(pair));
    words.extend(tail.iter().copied().map(u32::from));
    Ok(words)
}

/// Preserve the raster adapter's normalized unsigned sixteen-bit samples.
fn normalize_code(code: u16) -> f32 {
    f32::from(code) / f32::from(u16::MAX)
}

/// Expand finite sixteen-bit codes with the raster adapter's exact rounding.
///
/// # Errors
/// Returns an allocation failure for the working RGB raster.
fn normalize(codes: &[u16]) -> Result<Vec<f32>, String> {
    let mut samples = Vec::new();
    samples
        .try_reserve_exact(codes.len())
        .map_err(|error| error.to_string())?;
    let normalized = |&code| normalize_code(code);
    if codes.len() < PARALLEL_MIN_SAMPLES {
        samples.extend(codes.iter().map(normalized));
    } else {
        codes
            .par_iter()
            .with_min_len(PARALLEL_MIN_SAMPLES / 4)
            .map(normalized)
            .collect_into_vec(&mut samples);
    }
    Ok(samples)
}
