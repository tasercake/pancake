//! Display samples shared by the desktop and browser workspaces.

#[cfg(not(target_family = "wasm"))]
use std::path::Path;

use moxcms::TransformF32Executor;

use crate::image_io::RgbImage;
use crate::job::AlignmentPreview;
use crate::registration::{Affine, Bounds, Transform};

mod resize;

/// The raster resolutions used for source and result inspection.
#[derive(Clone, Copy, Debug)]
pub enum Quality {
    /// Small raster for the filmstrip.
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
    /// Read a file at viewer quality while retaining its original oriented dimensions.
    /// JPEG display can use the decoder's byte samples directly. Computation
    /// and export still use the original full-precision decoder.
    /// # Errors
    /// Returns a source decode, dimension, or display allocation error.
    #[cfg(not(target_family = "wasm"))]
    pub fn source(path: &Path, viewport: [u32; 2]) -> Result<(Self, [u32; 2]), String> {
        if let Some(jpeg) = crate::image_io::display_jpeg(path)
            .map_err(|error| format!("could not decode input {}: {error}", path.display()))?
        {
            let native = [jpeg.width(), jpeg.height()];
            let size = dimensions(fit_viewport(native, viewport)?)?;
            let source_size = dimensions(native)?;
            let source = jpeg.as_raw().as_chunks::<3>().0;
            if source_size == size {
                let mut pixels = Vec::new();
                pixels
                    .try_reserve_exact(source.len())
                    .map_err(|error| error.to_string())?;
                pixels.extend(source.iter().map(|&[r, g, b]| [r, g, b, 255]));
                return Ok((Self { size, pixels }, native));
            }
            return Ok((
                resize::sample(source, source_size, size, 1.0, None)?,
                native,
            ));
        }
        let image = crate::image_io::decode(path)?;
        let native = native_dimensions(&image)?;
        Ok((Self::sample(&image, Quality::Viewport(viewport))?, native))
    }

    /// Quantize the source's display code values on the desktop's sample grid.
    ///
    /// The display raster carries no source ICC tag. Full-resolution exports
    /// continue to use the original samples and their profile.
    ///
    /// # Errors
    /// Returns an inconsistent source shape or a failed display allocation.
    pub fn sample(image: &RgbImage, quality: Quality) -> Result<Self, String> {
        let display = crate::color::display_transform(image.icc_profile())?;
        let display = display.as_deref();
        let limit = match quality {
            Quality::Thumbnail => 160,
            Quality::Viewer => 2048,
            Quality::Viewport(viewport) => return Self::for_viewport(image, viewport, display),
        };
        let (width, height) = (image.width(), image.height());
        let step = width.max(height).div_ceil(limit).max(1);
        Self::from_samples(width, height, image.samples(), step, display)
    }

    /// Fit the display to the physical screen using a filtered raster.
    /// # Errors
    /// Returns invalid dimensions or an allocation error.
    fn for_viewport(
        image: &RgbImage,
        viewport: [u32; 2],
        display: Option<&TransformF32Executor>,
    ) -> Result<Self, String> {
        let source = [image.width(), image.height()];
        let size = dimensions(viewport_size(image, viewport)?)?;
        if size == source {
            return Self::from_samples(image.width(), image.height(), image.samples(), 1, display);
        }
        resize::sample(
            image.samples().as_chunks::<3>().0,
            source,
            size,
            255.0,
            display,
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
        display: Option<&TransformF32Executor>,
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
            for &sample in row.iter().step_by(step) {
                let [red, green, blue] = crate::color::display_sample(display, sample)?;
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

/// Viewport-independent geometry for rebuilding a single alignment comparison.
#[derive(Clone, Copy, Debug, serde::Deserialize, serde::Serialize)]
pub struct AlignmentSample {
    /// Canvas shared by both pictures.
    pub canvas: [usize; 2],
    /// Upright source dimensions used to fit the map.
    pub source: [usize; 2],
    /// Applied map from canvas pixels back to the source.
    pub transform: [[f32; 3]; 2],
    /// Complete perspective coefficients when the map is not affine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projective_transform: Option<[[f32; 3]; 3]>,
}

impl AlignmentSample {
    /// Produce the original and transformed raster from an existing map.
    /// # Errors
    /// Returns an invalid map, changed source geometry, or raster failure.
    pub fn render(self, source: &RgbImage) -> Result<[Raster; 2], String> {
        if self.source != [source.width(), source.height()] {
            return Err("The source dimensions changed. Preview this bracket again.".into());
        }
        let [width, height] = self.canvas;
        let canvas = Bounds::new(0, 0, width, height)?;
        let color = crate::color::WorkingColor::new(source)?;
        let pair = alignment_pair(
            0,
            source,
            canvas,
            Transform::restore(self.transform, self.projective_transform)?,
            color.display_profile(),
        )?;
        Ok([pair.before, pair.aligned])
    }
}

/// Sample both alignment views on the same bounded first-frame grid.
/// # Errors
/// Returns invalid transforms, raster dimensions, or display profiles.
pub(crate) fn alignment_pair(
    index: usize,
    image: &RgbImage,
    canvas: Bounds,
    transform: impl Into<Transform>,
    profile: Option<&[u8]>,
) -> Result<AlignmentPreview, String> {
    use num_traits::ToPrimitive as _;
    let full = [canvas.width(), canvas.height()];
    let step = full.into_iter().max().unwrap_or(1).div_ceil(720).max(1);
    let size = full.map(|axis| axis.div_ceil(step));
    let identity = Affine::IDENTITY.placed_source(full, [image.width(), image.height()])?;
    let last_x = f32::from(
        u16::try_from(image.width().saturating_sub(1)).map_err(|error| error.to_string())?,
    );
    let last_y = f32::from(
        u16::try_from(image.height().saturating_sub(1)).map_err(|error| error.to_string())?,
    );
    let samples = image.samples().as_chunks::<3>().0;
    let display = crate::color::display_transform(profile)?;
    let sample = |map: Transform| -> Result<Raster, String> {
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(size[0].saturating_mul(size[1]))
            .map_err(|e| e.to_string())?;
        for y in (0..canvas.height()).step_by(step) {
            for x in (0..canvas.width()).step_by(step) {
                let [x, y] = [x, y].map(|axis| u16::try_from(axis).map_or_default(f32::from));
                let pixel = map.point(x, y).and_then(|[sx, sy]| {
                    sx.round()
                        .to_usize()
                        .zip(sy.round().to_usize())
                        .filter(|_| (0.0..=last_x).contains(&sx) && (0.0..=last_y).contains(&sy))
                        .and_then(|(x, y)| {
                            samples.get(y.saturating_mul(image.width()).saturating_add(x))
                        })
                });
                pixels.push(if let Some(&sample) = pixel {
                    let [red, green, blue] =
                        crate::color::display_sample(display.as_deref(), sample)?;
                    [channel(red)?, channel(green)?, channel(blue)?, 255]
                } else {
                    [0; 4]
                });
            }
        }
        Ok(Raster { size, pixels })
    };
    Ok(AlignmentPreview {
        frame: index,
        before: sample(identity.into())?,
        aligned: sample(transform.into())?,
    })
}

/// Preserve aspect ratio while covering both display axes without enlarging the source.
/// # Errors
/// Returns image or display dimensions that cannot be represented.
pub fn viewport_size(image: &RgbImage, viewport: [u32; 2]) -> Result<[u32; 2], String> {
    fit_viewport(native_dimensions(image)?, viewport)
}

/// Read the original dimensions using the viewer's numeric representation.
/// # Errors
/// Returns an unrepresentable axis.
fn native_dimensions(image: &RgbImage) -> Result<[u32; 2], String> {
    Ok([
        u32::try_from(image.width()).map_err(|error| error.to_string())?,
        u32::try_from(image.height()).map_err(|error| error.to_string())?,
    ])
}

/// Convert display dimensions into checked buffer dimensions.
/// # Errors
/// Returns an unrepresentable axis.
fn dimensions([width, height]: [u32; 2]) -> Result<[usize; 2], String> {
    Ok([
        usize::try_from(width).map_err(|error| error.to_string())?,
        usize::try_from(height).map_err(|error| error.to_string())?,
    ])
}

/// Resize either decoded representation to cover both physical viewport axes.
/// # Errors
/// Returns an unrepresentable aspect-preserving dimension.
fn fit_viewport(
    [width, height]: [u32; 2],
    [view_width, view_height]: [u32; 2],
) -> Result<[u32; 2], String> {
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
    use image::{ImageBuffer, Rgb, imageops::FilterType};

    use super::{Quality, Raster, RgbImage, viewport_size};

    /// Tagged float previews retain distinct dark tones below one source byte.
    /// # Errors
    /// Returns an invalid color profile, raster, or display code.
    #[test]
    fn tagged_preview_converts_before_rounding() -> Result<(), String> {
        let mut image = RgbImage::new(6, 2, [0.001, 0.002, 0.003].repeat(12))?;
        let profile = crate::color::linear_srgb()
            .encode()
            .map_err(|error| error.to_string())?;
        image.set_icc_profile(Some(profile));
        for quality in [
            Quality::Thumbnail,
            Quality::Viewer,
            Quality::Viewport([6, 2]),
            Quality::Viewport([3, 1]),
        ] {
            let raster = Raster::sample(&image, quality)?;
            if raster.pixels.iter().any(|pixel| {
                pixel
                    .iter()
                    .zip([3_u8, 7, 10, 255])
                    .any(|(&code, expected)| code.abs_diff(expected) > 1)
            }) {
                return Err(format!(
                    "The dark tones were quantized before conversion at {quality:?}."
                ));
            }
        }
        Ok(())
    }

    /// Native filtering retains the reference triangle weights, including odd and narrow axes.
    /// # Errors
    /// Returns a fixture, sample shape, or display pixel mismatch.
    #[test]
    fn viewport_filter_matches_triangle_reference() -> Result<(), String> {
        let tones = [
            0.0_f32, 0.17, 1.0, 0.04, 0.97, 0.42, 0.7, 0.38, 0.5, 0.57, 0.21,
        ];
        for [width, height] in [[53_u32, 73], [11, 5], [1, 45], [63, 1]] {
            let width_usize = usize::try_from(width).map_err(|error| error.to_string())?;
            let height_usize = usize::try_from(height).map_err(|error| error.to_string())?;
            let count = width_usize.saturating_mul(height_usize).saturating_mul(3);
            let image = RgbImage::new(
                width_usize,
                height_usize,
                tones.into_iter().cycle().take(count).collect(),
            )?;
            let input = ImageBuffer::<Rgb<f32>, _>::from_raw(width, height, image.samples())
                .ok_or("Invalid reference raster.")?;
            for extent in [[1, 1], [11, 13], [32, 23], [1200, 1000]] {
                let [columns, rows] = viewport_size(&image, extent)?;
                let reference =
                    image::imageops::resize(&input, columns, rows, FilterType::Triangle);
                let reference = Raster::from_samples(
                    usize::try_from(columns).map_err(|error| error.to_string())?,
                    usize::try_from(rows).map_err(|error| error.to_string())?,
                    reference.as_raw(),
                    1,
                    None,
                )?;
                let actual = Raster::sample(&image, Quality::Viewport(extent))?;
                if actual.size != reference.size
                    || actual
                        .pixels
                        .iter()
                        .zip(&reference.pixels)
                        .any(|(actual, expected)| {
                            actual
                                .iter()
                                .zip(expected)
                                .any(|(&a, &b)| a.abs_diff(b) > 1)
                        })
                {
                    return Err(format!(
                        "Triangle samples differ for {width}×{height} at {extent:?}."
                    ));
                }
            }
        }
        Ok(())
    }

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
