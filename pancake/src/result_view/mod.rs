//! Bounded depth-from-focus and circular parallax for result previews.

mod depth;
mod fill;
mod orbit;
mod refine;
mod wiggle;

#[cfg(test)]
mod tests;

pub(crate) use depth::DepthEstimator;
pub(crate) use refine::DepthRefinement;
pub use wiggle::Wiggle;

use crate::{image_io::RgbImage, registration::Bounds};

/// Longest edge of the predicted depth grid and its grayscale preview.
const EDGE: usize = 1_024;

/// An unsigned normalized depth code preserves subpixel displacements at preview size.
const DEPTH_MAX: u16 = u16::MAX.saturating_sub(1);

/// Relative focus depth in the first-frame canvas.
///
/// Zero represents the first focus plane and one represents the last.
#[derive(Debug)]
pub struct DepthMap {
    /// The full-size canvas used before any result crop.
    canvas: Bounds,
    /// Dimensions of the bounded depth grid.
    size: [usize; 2],
    /// Row-major samples.
    values: Vec<f32>,
}

impl DepthMap {
    /// Reassemble the compact depth grid on a separate rendering worker.
    ///
    /// # Errors
    /// Rejects unsupported dimensions, mismatched sample counts, or invalid depth.
    pub fn from_grid(canvas: Bounds, size: [usize; 2], values: Vec<f32>) -> Result<Self, String> {
        let [width, height] = size;
        if !(1..=EDGE).contains(&width)
            || !(1..=EDGE).contains(&height)
            || width.checked_mul(height) != Some(values.len())
            || !values.iter().all(|value| (0.0..=1.0).contains(value))
        {
            return Err("Invalid result depth grid.".into());
        }
        Ok(Self {
            canvas,
            size,
            values,
        })
    }

    /// Full first-frame canvas of the automatic depth estimate.
    #[must_use]
    pub const fn canvas(&self) -> Bounds {
        self.canvas
    }

    /// Borrow the compact grid and its dimensions for transfer between workers.
    #[must_use]
    pub const fn grid(&self) -> ([usize; 2], &[f32]) {
        (self.size, self.values.as_slice())
    }

    /// Retained storage charged to the workspace's result budget.
    #[must_use]
    pub const fn retained_bytes(&self) -> usize {
        size_of_val(self.values.as_slice())
    }

    /// Prepare the exact result crop at its native color resolution.
    ///
    /// # Errors
    ///
    /// Returns inconsistent geometry or an allocation error.
    pub fn scene(&self, image: &RgbImage, crop: Bounds) -> Result<Scene, String> {
        self.check_crop(crop)?;
        let size = [crop.width(), crop.height()];
        if size != [image.width(), image.height()] {
            return Err("Result image dimensions do not match the depth crop.".into());
        }
        self.scene_from_colors(crop, scene_colors(image)?)
    }

    /// Prepare the same scene from native-size colors transferred by the owner.
    ///
    /// # Errors
    /// Returns mismatched crop geometry or depth.
    pub fn scene_from_colors(&self, crop: Bounds, colors: Vec<[u8; 4]>) -> Result<Scene, String> {
        self.check_crop(crop)?;
        let size = [crop.width(), crop.height()];
        if size[0].checked_mul(size[1]) != Some(colors.len()) {
            return Err("Result image dimensions do not match the depth crop.".into());
        }
        let depth = refine::native_depth(self, crop, &colors)?;
        let depth_range = depth.iter().fold([DEPTH_MAX, 0], |[near, far], &value| {
            [near.min(value), far.max(value)]
        });
        let backdrop = fill::Backdrop::new(fill::Reference::new(size, &colors, &depth))?;
        Ok(Scene {
            size,
            colors,
            depth,
            depth_range,
            backdrop,
        })
    }

    /// Sample the depth map as a bounded grayscale raster of the same crop.
    ///
    /// # Errors
    ///
    /// Returns a crop outside the canvas or an inconsistent depth grid.
    pub fn preview(&self, crop: Bounds) -> Result<([usize; 2], Vec<[u8; 4]>), String> {
        let size = preview_size(crop);
        Ok((size, self.preview_at(crop, size)?))
    }

    /// Sample the original depth grid over a crop at the requested display resolution.
    ///
    /// # Errors
    /// Returns a crop outside the canvas, an invalid raster size or an allocation error.
    pub fn preview_at(&self, crop: Bounds, size: [usize; 2]) -> Result<Vec<[u8; 4]>, String> {
        let samples = self.samples_at(crop, size)?;
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(size[0].saturating_mul(size[1]))
            .map_err(|error| error.to_string())?;
        for sample in samples {
            let gray = byte(1.0 - sample?);
            pixels.push([gray, gray, gray, 255]);
        }
        Ok(pixels)
    }

    /// Sample the retained depth over the crop without display quantization.
    /// # Errors
    /// Returns invalid geometry or a missing coordinate when sampled.
    pub(crate) fn samples_at(
        &self,
        crop: Bounds,
        size: [usize; 2],
    ) -> Result<impl Iterator<Item = Result<f32, String>> + '_, String> {
        self.check_crop(crop)?;
        if size.contains(&0) || size[0] > crop.width() || size[1] > crop.height() {
            return Err("Depth preview resolution exceeds the result crop or is empty.".into());
        }
        Ok((0..size[1]).flat_map(move |y| {
            let sy = sample_axis(y, size[1], crop.height());
            let dy = scale_axis(
                crop.y().saturating_add(sy),
                self.canvas.height(),
                self.size[1],
            );
            (0..size[0]).map(move |x| {
                let sx = sample_axis(x, size[0], crop.width());
                let dx = scale_axis(
                    crop.x().saturating_add(sx),
                    self.canvas.width(),
                    self.size[0],
                );
                self.sample(dx, dy)
            })
        }))
    }

    /// Reject a crop outside the original registered canvas.
    ///
    /// # Errors
    ///
    /// Returns an inconsistent crop origin or extent.
    fn check_crop(&self, crop: Bounds) -> Result<(), String> {
        if crop.x().saturating_add(crop.width()) > self.canvas.width()
            || crop.y().saturating_add(crop.height()) > self.canvas.height()
        {
            return Err("Result depth does not cover the image crop.".into());
        }
        Ok(())
    }

    /// Read one sample from the original depth grid.
    ///
    /// # Errors
    ///
    /// Returns an inconsistent depth grid.
    fn sample(&self, x: usize, y: usize) -> Result<f32, String> {
        self.values
            .get(offset(self.size[0], x, y))
            .copied()
            .ok_or_else(|| "Result is missing a depth sample.".into())
    }
}

/// Convert a native result to the display color plane shared by motion previews.
/// # Errors
/// Returns a display allocation error.
pub fn scene_colors(image: &RgbImage) -> Result<Vec<[u8; 4]>, String> {
    let rgb = image.samples().as_chunks::<3>().0;
    let mut colors = Vec::new();
    colors
        .try_reserve_exact(rgb.len())
        .map_err(|error| error.to_string())?;
    colors.extend(rgb.iter().copied().map(scene_color));
    Ok(colors)
}

/// Project one RGB sample onto the display color plane used for depth guidance.
pub(crate) fn scene_color([red, green, blue]: [f32; 3]) -> [u8; 4] {
    [byte(red), byte(green), byte(blue), 255]
}

/// Native-size display color and compact depth geometry for one result crop.
#[derive(Debug)]
pub struct Scene {
    /// Native width and height of the cropped result.
    size: [usize; 2],
    /// Original RGBA display samples.
    colors: Vec<[u8; 4]>,
    /// Relative depth refined against the fused color at every native pixel.
    depth: Vec<u16>,
    /// Depth extrema used to limit each stripe's source search.
    depth_range: [u16; 2],
    /// Background samples held in a common reference view across the orbit.
    backdrop: fill::Backdrop,
}

impl Scene {
    /// Dimensions of each returned RGBA raster.
    #[must_use]
    pub const fn dimensions(&self) -> [usize; 2] {
        self.size
    }
}

/// Keep the aspect ratio to within one pixel while bounding all allocations.
fn preview_size(bounds: Bounds) -> [usize; 2] {
    let longest = bounds.width().max(bounds.height());
    let edge = longest.min(EDGE);
    [bounds.width(), bounds.height()].map(|axis| axis.saturating_mul(edge).div_ceil(longest))
}

/// Map a preview cell to the central source sample it represents.
fn sample_axis(index: usize, from: usize, to: usize) -> usize {
    scale_axis(
        index.saturating_mul(2).saturating_add(1),
        from.saturating_mul(2),
        to,
    )
}

/// Map an axis coordinate between nonempty deterministic grids.
fn scale_axis(index: usize, from: usize, to: usize) -> usize {
    index.saturating_mul(to).checked_div(from).unwrap_or(0)
}

/// Address one sample in a row-major raster.
const fn offset(width: usize, x: usize, y: usize) -> usize {
    y.saturating_mul(width).saturating_add(x)
}

/// Convert validated display code values to an integer channel.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "The rounded value is explicitly bounded to the byte channel range"
)]
pub(crate) fn byte(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Convert a bounded image coordinate or size to an exact floating sample position.
fn coord(value: usize) -> f32 {
    f32::from(u16::try_from(value).unwrap_or(u16::MAX))
}
