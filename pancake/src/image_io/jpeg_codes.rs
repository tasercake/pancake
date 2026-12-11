//! Bounded RGB8 transfer between the browser's input and compute workers.

use std::io::Cursor;
use std::path::Path;

use image::{DynamicImage, ImageFormat};

use super::{
    RgbImage, SampleEncoding, detect_raster, extension, inspect_raster_dimensions, read_raster,
};

/// Encoded bytes allowed in one of the optional concurrent reads.
pub const MAX_PREFETCH_JPEG_BYTES: u32 = 16 * 1024 * 1024;
/// Limit each prefetched RGB raster independently of the ordinary decoder limit.
const MAX_PREFETCH_JPEG_PIXELS: u32 = 12 * 1024 * 1024;

/// One subsequent decoded JPEG suitable for a bounded worker transfer.
#[derive(Debug)]
pub struct CameraCodes {
    /// Upright width and height from the source codec.
    pub size: [u32; 2],
    /// Interleaved red, green and blue after applying the source orientation.
    pub rgb: Vec<u8>,
    /// Embedded source profile, if present.
    pub profile: Option<Vec<u8>>,
}

impl CameraCodes {
    /// Number of interleaved bytes in one supported transfer.
    #[must_use]
    pub fn rgb_len([width, height]: [u32; 2]) -> Option<u32> {
        width
            .checked_mul(height)
            .filter(|count| (1..=MAX_PREFETCH_JPEG_PIXELS).contains(count))?
            .checked_mul(3)
    }

    /// Expand the prepared RGB codes into the same working raster as a normal JPEG decode.
    /// # Errors
    /// Returns invalid or incomplete transfer dimensions.
    pub fn into_image(self) -> Result<RgbImage, String> {
        let [width, height] = self.size;
        let count = Self::rgb_len(self.size).ok_or("Prepared JPEG exceeds the transfer limit.")?;
        if self.rgb.len() != usize::try_from(count).map_err(|error| error.to_string())? {
            return Err("Prepared JPEG does not match its transfer dimensions.".into());
        }
        let width = usize::try_from(width).map_err(|error| error.to_string())?;
        let height = usize::try_from(height).map_err(|error| error.to_string())?;
        let rgb = self
            .rgb
            .into_iter()
            .map(|value| f32::from(value) / f32::from(u8::MAX))
            .collect();
        RgbImage::from_normalized_codes(width, height, rgb, SampleEncoding::U8, self.profile)
    }
}

/// Decode a compatible JPEG without expanding its original eight-bit channels.
/// # Errors
/// Returns an unreadable JPEG, invalid orientation or malformed source profile.
pub fn decode_camera_codes(name: &str, bytes: Vec<u8>) -> Result<Option<CameraCodes>, String> {
    if !matches!(extension(Path::new(name)).as_deref(), Some("jpg" | "jpeg"))
        || u32::try_from(bytes.len()).map_or(true, |count| count > MAX_PREFETCH_JPEG_BYTES)
    {
        return Ok(None);
    }
    let mut stream = Cursor::new(bytes);
    if detect_raster(&mut stream)? != Some(ImageFormat::Jpeg) {
        return Ok(None);
    }
    let Some([width, height]) = inspect_raster_dimensions(name, Cursor::new(stream.get_ref()))?
    else {
        return Ok(None);
    };
    if width
        .checked_mul(height)
        .is_none_or(|count| count > usize::try_from(MAX_PREFETCH_JPEG_PIXELS).unwrap_or(usize::MAX))
    {
        return Ok(None);
    }
    let (image, profile, _) = read_raster(&mut stream, Some(ImageFormat::Jpeg))?;
    let DynamicImage::ImageRgb8(image) = image else {
        return Ok(None);
    };
    Ok(Some(CameraCodes {
        size: [image.width(), image.height()],
        rgb: image.into_raw(),
        profile,
    }))
}
