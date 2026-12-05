//! Display samples shared by the desktop and browser workspaces.

use image::{ImageBuffer, Rgb, imageops::FilterType};

use crate::image_io::RgbImage;

/// The raster resolutions used for source and result inspection.
#[derive(Clone, Copy, Debug)]
pub enum Quality {
    /// Smallest raster for the filmstrip and its immediate viewer fallback.
    Thumbnail,
    /// Detailed raster for the viewer.
    Viewer,
    /// A raster covering both physical viewport axes, bounded by the original.
    Viewport([u32; 2]),
}

/// An opaque RGBA display raster, independent of the full-precision export.
#[derive(Debug)]
pub struct Raster {
    /// Sampled display width and height.
    pub size: [usize; 2],
    /// Display code values in the renderer's RGB space.
    pub pixels: Vec<[u8; 4]>,
}

impl Raster {
    /// Quantize the source's display code values on the desktop's sample grid.
    ///
    /// The display raster carries no source ICC tag. Full-resolution exports
    /// continue to use the original samples and their profile.
    ///
    /// # Errors
    /// Returns an inconsistent source shape or a failed display allocation.
    pub fn sample(image: &RgbImage, quality: Quality) -> Result<Self, String> {
        let limit = match quality {
            Quality::Thumbnail => 160,
            Quality::Viewer => 2048,
            Quality::Viewport(viewport) => return Self::for_viewport(image, viewport),
        };
        let (width, height) = (image.width(), image.height());
        let step = width.max(height).div_ceil(limit).max(1);
        Self::from_samples(width, height, image.samples(), step)
    }

    /// Fit the display to the physical screen using a filtered raster.
    /// # Errors
    /// Returns invalid dimensions or an allocation error.
    fn for_viewport(image: &RgbImage, viewport: [u32; 2]) -> Result<Self, String> {
        let [width, height] = [
            u32::try_from(image.width()).map_err(|error| error.to_string())?,
            u32::try_from(image.height()).map_err(|error| error.to_string())?,
        ];
        let [columns, rows] = viewport_size(image, viewport)?;
        if [columns, rows] == [width, height] {
            return Self::from_samples(image.width(), image.height(), image.samples(), 1);
        }
        let pixels = ImageBuffer::<Rgb<f32>, _>::from_raw(width, height, image.samples())
            .ok_or("Invalid source preview geometry.")?;
        let fitted = image::imageops::resize(&pixels, columns, rows, FilterType::Triangle);
        Self::from_samples(
            usize::try_from(columns).map_err(|error| error.to_string())?,
            usize::try_from(rows).map_err(|error| error.to_string())?,
            fitted.as_raw(),
            1,
        )
    }

    /// Quantize complete RGB pixels to opaque display samples.
    /// # Errors
    /// Returns an incomplete raster, invalid sample or allocation error.
    fn from_samples(
        width: usize,
        height: usize,
        samples: &[f32],
        step: usize,
    ) -> Result<Self, String> {
        let size = [width.div_ceil(step), height.div_ceil(step)];
        let [columns, rows] = size;
        let count = columns.checked_mul(rows).ok_or("Preview is too large.")?;
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(count)
            .map_err(|error| error.to_string())?;
        let (original, remainder) = samples.as_chunks::<3>();
        if !remainder.is_empty() {
            return Err("Preview source has incomplete RGB pixels.".into());
        }
        for row in original.chunks_exact(width).step_by(step) {
            for &[red, green, blue] in row.iter().step_by(step) {
                pixels.push([channel(red)?, channel(green)?, channel(blue)?, 255]);
            }
        }
        if pixels.len() != count {
            return Err("Preview source dimensions do not match its RGB pixels.".into());
        }
        Ok(Self { size, pixels })
    }

    /// Transfer identical display samples to the browser as a lossless PNG.
    /// # Errors
    /// Returns invalid dimensions or a PNG encoding error.
    pub fn png(&self) -> Result<Vec<u8>, String> {
        let [width, height] = self.size;
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(
            &mut bytes,
            u32::try_from(width).map_err(|error| error.to_string())?,
            u32::try_from(height).map_err(|error| error.to_string())?,
        );
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().map_err(|error| error.to_string())?;
        writer
            .write_image_data(self.pixels.as_flattened())
            .map_err(|error| error.to_string())?;
        writer.finish().map_err(|error| error.to_string())?;
        Ok(bytes)
    }
}

/// Preserve aspect ratio while covering both display axes without enlarging the source.
/// # Errors
/// Returns image or display dimensions that cannot be represented.
pub fn viewport_size(
    image: &RgbImage,
    [view_width, view_height]: [u32; 2],
) -> Result<[u32; 2], String> {
    let width = u32::try_from(image.width()).map_err(|error| error.to_string())?;
    let height = u32::try_from(image.height()).map_err(|error| error.to_string())?;
    let min_width = view_width.clamp(1, width);
    let min_height = view_height.clamp(1, height);
    let aspect = |axis: u32, required: u32, other: u32| {
        u32::try_from(
            u64::from(axis)
                .saturating_mul(u64::from(required))
                .div_ceil(u64::from(other)),
        )
        .map_err(|error| error.to_string())
    };
    Ok([
        min_width.max(aspect(width, min_height, height)?),
        min_height.max(aspect(height, min_width, width)?),
    ])
}

/// Convert a sample using the desktop preview's rounding rule.
/// # Errors
/// Returns an invalid display sample.
#[expect(
    clippy::as_conversions,
    reason = "The finite result has been clamped to byte channels"
)]
#[expect(
    clippy::cast_possible_truncation,
    reason = "The result has already been rounded"
)]
#[expect(
    clippy::cast_sign_loss,
    reason = "The result has been clamped to a nonnegative range"
)]
fn channel(sample: f32) -> Result<u8, String> {
    let sample = sample.clamp(0.0, 1.0).mul_add(255.0, 0.5).floor();
    if !sample.is_finite() {
        return Err("Preview received a nonfinite color component.".into());
    }
    Ok(sample as u8)
}

#[cfg(test)]
mod tests {
    use super::{Quality, Raster, RgbImage};

    /// A wide source keeps the same pixels and dimensions after PNG transport.
    /// # Errors
    /// Returns a raster allocation, codec, or sample parity failure.
    #[test]
    fn preview_transport_preserves_native_samples() -> Result<(), String> {
        let width = 2050;
        let rgba = [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let image = RgbImage::new(
            width,
            2,
            rgba.into_iter().cycle().take(4100).flatten().collect(),
        )?;
        let raster = Raster::sample(&image, Quality::Viewer)?;
        if raster.size != [1025, 1] {
            return Err("Preview did not use an integer source stride.".into());
        }
        if raster.pixels.iter().any(|pixel| *pixel != [255, 0, 0, 255]) {
            return Err("Preview did not preserve the sampled columns.".into());
        }
        let png = raster.png()?;
        let decoded = crate::image_io::decode_bytes("preview.png", png)?;
        if [decoded.width(), decoded.height()] != raster.size {
            return Err("Preview transport changed the display dimensions.".into());
        }
        if decoded
            .samples()
            .as_chunks::<3>()
            .0
            .iter()
            .any(|&[r, g, b]| r <= 0.99 || g >= 0.01 || b >= 0.01)
        {
            return Err("Preview transport changed the display colors.".into());
        }
        Ok(())
    }
}
