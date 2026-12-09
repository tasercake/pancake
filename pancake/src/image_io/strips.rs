//! Direct import of packed sixteen-bit TIFF strips.

use std::io::{Read, Seek};
use std::mem::size_of;
use std::sync::mpsc::SyncSender;

use cubecl_environment::bytes::{AllocationProperty, Bytes};
use rayon::prelude::*;
use tiff::decoder::{ChunkType, Decoder, DecodingSampleType, Limits};
use tiff::tags::Tag;

use super::{MAX_DECODE_BYTES, Original, RgbImage, checked_pixel_count, profile_from_tiff};

#[cfg(test)]
mod tests;

/// Leave small rasters on the calling thread and amortize parallel scheduling.
const PARALLEL_MIN_SAMPLES: usize = 1_048_576;

/// Canvas and optional reusable storage for compact TIFF import.
#[derive(Debug)]
#[expect(
    clippy::redundant_pub_crate,
    reason = "The native reader needs the crate-visible re-export, while decoding stays private"
)]
pub(crate) struct CompactImport {
    /// Packed inputs are eligible only on the requested canvas.
    size: [usize; 2],
    /// Initial allocation, returned to the reader after its last reference is gone.
    buffer: UploadWords,
}

#[cfg(any(test, not(target_family = "wasm")))]
impl CompactImport {
    /// Read compact data from a source without an active background reader.
    #[cfg(test)]
    pub(crate) const fn new(size: [usize; 2]) -> Self {
        Self {
            size,
            buffer: UploadWords {
                words: Vec::new(),
                recycle: None,
            },
        }
    }

    /// Reuse a completed upload's allocation and return it when the next upload releases it.
    pub(crate) const fn reusing(
        size: [usize; 2],
        words: Vec<u32>,
        recycle: SyncSender<Vec<u32>>,
    ) -> Self {
        Self {
            size,
            buffer: UploadWords {
                words,
                recycle: Some(recycle),
            },
        }
    }
}

/// Own the exact allocation passed from the TIFF reader to the shared runtime.
#[derive(Debug)]
struct UploadWords {
    /// Successive codes in each word's low and high halves.
    words: Vec<u32>,
    /// One optional spare slot kept by the reader.
    recycle: Option<SyncSender<Vec<u32>>>,
}

impl AsRef<[u8]> for UploadWords {
    fn as_ref(&self) -> &[u8] {
        bytemuck::cast_slice(&self.words)
    }
}

impl Drop for UploadWords {
    fn drop(&mut self) {
        if let Some(recycle) = &self.recycle {
            // A full or disconnected queue already has its spare or has finished the job.
            let _returned = recycle.try_send(std::mem::take(&mut self.words));
        }
    }
}

/// Validated RGB16 strips packed into device words without changing their codes.
#[derive(Debug)]
#[expect(
    clippy::redundant_pub_crate,
    reason = "The focus stream needs the crate-visible re-export without a public input format"
)]
pub(crate) struct PackedRgb16 {
    /// Width followed by height.
    size: [usize; 2],
    /// Number of real samples, excluding a possible final pad.
    count: usize,
    /// Packed bytes in the original decoder allocation.
    buffer: UploadWords,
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

    /// Read one RGB pixel for bounded advisory analysis without expanding the raster.
    pub(crate) fn pixel(&self, index: usize) -> Option<[f32; 3]> {
        let first = index.checked_mul(3)?;
        let sample = |channel: usize| {
            let index = first.checked_add(channel)?;
            let [a, b, c, d] = self.buffer.words.get(index / 2)?.to_le_bytes();
            let value = if index.is_multiple_of(2) {
                [a, b]
            } else {
                [c, d]
            };
            Some(normalize_code(u16::from_le_bytes(value)))
        };
        (first.saturating_add(2) < self.count).then_some(())?;
        Some([sample(0)?, sample(1)?, sample(2)?])
    }

    /// Preserve the source profile through composition.
    pub(crate) fn icc_profile(&self) -> Option<&[u8]> {
        self.profile.as_deref()
    }

    /// Transfer ownership without copying and recycle only after runtime use.
    pub(crate) fn into_upload(self) -> Bytes {
        Bytes::from_shared(
            bytes::Bytes::from_owner(self.buffer),
            AllocationProperty::Native,
        )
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
            self.buffer
                .words
                .iter()
                .copied()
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
    compact: Option<CompactImport>,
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
    if compact
        .as_ref()
        .is_some_and(|request| request.size != [width, height])
    {
        return Ok(None);
    }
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
    if let Some(mut compact) = compact {
        *codes = Vec::new();
        read_words(&mut decoder, &mut compact.buffer.words, sample_count, bytes)?;
        return Ok(Some(Original::Packed(PackedRgb16 {
            size: compact.size,
            count: sample_count,
            buffer: compact.buffer,
            profile: profile_from_tiff(decoder),
        })));
    }
    codes
        .try_reserve_exact(sample_count.saturating_sub(codes.len()))
        .map_err(|error| error.to_string())?;
    codes.resize(sample_count, 0);
    decoder
        .read_image_bytes(bytemuck::cast_slice_mut(codes.as_mut_slice()))
        .map_err(|error| error.to_string())?;
    let samples = normalize(codes)?;
    RgbImage::from_normalized_u16(width, height, samples, profile_from_tiff(decoder))
        .map(Original::Rgb)
        .map(Some)
}

/// Fill the packed upload directly, padding the last word and retaining its sample order.
/// # Errors
/// Returns an allocation, layout or TIFF decoding error.
fn read_words(
    decoder: &mut Decoder<impl Read + Seek>,
    words: &mut Vec<u32>,
    samples: usize,
    bytes: usize,
) -> Result<(), String> {
    let count = samples.div_ceil(2);
    words
        .try_reserve_exact(count.saturating_sub(words.len()))
        .map_err(|error| error.to_string())?;
    words.resize(count, 0);
    if let Some(last) = words.last_mut() {
        *last = 0;
    }
    let raster = bytemuck::cast_slice_mut(words.as_mut_slice());
    decoder
        .read_image_bytes(
            raster
                .get_mut(..bytes)
                .ok_or("packed TIFF shape mismatch")?,
        )
        .map_err(|error| error.to_string())?;
    // TIFF writes native u16s. Use numerical low-to-high halves for device words.
    if cfg!(target_endian = "big") {
        for word in words {
            *word = word.rotate_left(16);
        }
    }
    Ok(())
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
