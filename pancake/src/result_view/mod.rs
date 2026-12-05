//! Bounded depth-from-focus and circular parallax for result previews.

mod depth;
mod wiggle;

#[cfg(test)]
mod tests;

pub(crate) use depth::DepthEstimator;
pub use wiggle::Wiggle;

use crate::{image_io::RgbImage, registration::Bounds};

/// Longest edge of a depth raster or an animated frame.
const EDGE: usize = 384;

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
    /// Retained storage charged to the workspace's result budget.
    #[must_use]
    pub const fn retained_bytes(&self) -> usize {
        size_of_val(self.values.as_slice())
    }

    /// Pair the exact result crop with its depth samples for display.
    ///
    /// # Errors
    ///
    /// Returns inconsistent raster or crop geometry.
    pub fn scene(&self, image: &RgbImage, crop: Bounds) -> Result<Scene, String> {
        if [crop.width(), crop.height()] != [image.width(), image.height()]
            || crop.x().saturating_add(crop.width()) > self.canvas.width()
            || crop.y().saturating_add(crop.height()) > self.canvas.height()
        {
            return Err("Result depth does not cover the image crop.".into());
        }
        let size = preview_size(crop);
        let area = size[0].saturating_mul(size[1]);
        let mut colors = Vec::with_capacity(area);
        let mut depths = Vec::with_capacity(area);
        let rgb = image.samples().as_chunks::<3>().0;
        for y in 0..size[1] {
            let sy = sample_axis(y, size[1], crop.height());
            let dy = scale_axis(
                crop.y().saturating_add(sy),
                self.canvas.height(),
                self.size[1],
            );
            for x in 0..size[0] {
                let sx = sample_axis(x, size[0], crop.width());
                let dx = scale_axis(
                    crop.x().saturating_add(sx),
                    self.canvas.width(),
                    self.size[0],
                );
                let &[red, green, blue] = rgb
                    .get(offset(image.width(), sx, sy))
                    .ok_or("Result is missing an RGB sample.")?;
                let depth = self
                    .values
                    .get(offset(self.size[0], dx, dy))
                    .ok_or("Result is missing a depth sample.")?;
                colors.push([byte(red), byte(green), byte(blue), 255]);
                depths.push(*depth);
            }
        }
        Ok(Scene {
            size,
            colors,
            depths,
        })
    }
}

/// Display-only color and relative depth in one matching crop.
#[derive(Debug)]
pub struct Scene {
    /// Width and height of the preview raster.
    size: [usize; 2],
    /// Original RGBA display samples.
    colors: Vec<[u8; 4]>,
    /// Relative depth paired with each color sample.
    depths: Vec<f32>,
}

impl Scene {
    /// Dimensions of each returned RGBA raster.
    #[must_use]
    pub const fn dimensions(&self) -> [usize; 2] {
        self.size
    }

    /// Display depth in grayscale, with the first focus plane white.
    #[must_use]
    pub fn depth_pixels(&self) -> Vec<[u8; 4]> {
        self.depths
            .iter()
            .map(|&depth| {
                let gray = byte(1.0 - depth);
                [gray, gray, gray, 255]
            })
            .collect()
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
fn byte(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}
