//! Direct import of packed sixteen-bit TIFF strips.

use std::io::{Read, Seek};
use std::mem::size_of;

use rayon::prelude::*;
use tiff::decoder::{ChunkType, Decoder, DecodingSampleType, Limits};
use tiff::tags::Tag;

use super::{MAX_DECODE_BYTES, RgbImage, checked_pixel_count, profile_from_tiff};

#[cfg(test)]
mod tests;

/// Leave small rasters on the calling thread and amortize parallel scheduling.
const PARALLEL_MIN_SAMPLES: usize = 1_048_576;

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
) -> Result<Option<RgbImage>, String> {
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
    let samples = normalize(codes)?;
    RgbImage::from_normalized_u16(width, height, samples, profile_from_tiff(decoder)).map(Some)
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
    let normalized = |&code| f32::from(code) / f32::from(u16::MAX);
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
