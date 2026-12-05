//! Bounded depth-from-focus and circular parallax for result previews.

mod depth;
mod wiggle;

#[cfg(test)]
mod tests;

pub(crate) use depth::DepthEstimator;
pub use wiggle::Wiggle;

use std::ops::Range;

use crate::{image_io::RgbImage, registration::Bounds};

/// Longest edge of the predicted depth grid and its grayscale preview.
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
        let rgb = image.samples().as_chunks::<3>().0;
        let mut colors = Vec::new();
        colors
            .try_reserve_exact(rgb.len())
            .map_err(|error| error.to_string())?;
        colors.extend(
            rgb.iter()
                .map(|&[red, green, blue]| [byte(red), byte(green), byte(blue), 255]),
        );
        let columns = depth_spans(crop.x(), crop.width(), self.canvas.width(), self.size[0]);
        let rows = depth_spans(crop.y(), crop.height(), self.canvas.height(), self.size[1]);
        let mut tiles = Vec::with_capacity(columns.len().saturating_mul(rows.len()));
        for (dy, vertical) in rows {
            for (dx, horizontal) in &columns {
                tiles.push(DepthTile {
                    horizontal: horizontal.clone(),
                    vertical: vertical.clone(),
                    depth: self.sample(*dx, dy)?,
                });
            }
        }
        // Draw the near surfaces last so a translated tile can be copied a row at a time.
        tiles.sort_unstable_by(|left, right| right.depth.total_cmp(&left.depth));
        Ok(Scene {
            size,
            colors,
            tiles,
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
        self.check_crop(crop)?;
        if size.contains(&0) || size[0] > crop.width() || size[1] > crop.height() {
            return Err("Depth preview resolution exceeds the result crop or is empty.".into());
        }
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(size[0].saturating_mul(size[1]))
            .map_err(|error| error.to_string())?;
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
                let gray = byte(1.0 - self.sample(dx, dy)?);
                pixels.push([gray, gray, gray, 255]);
            }
        }
        Ok(pixels)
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

/// Native-size display color and compact depth geometry for one result crop.
#[derive(Debug)]
pub struct Scene {
    /// Native width and height of the cropped result.
    size: [usize; 2],
    /// Original RGBA display samples.
    colors: Vec<[u8; 4]>,
    /// Rectangles sharing a focus-depth sample, ordered from far to near.
    tiles: Vec<DepthTile>,
}

/// One bounded depth sample covering a rectangle at native resolution.
#[derive(Debug)]
struct DepthTile {
    /// Source columns in the cropped result.
    horizontal: Range<usize>,
    /// Source rows in the cropped result.
    vertical: Range<usize>,
    /// Relative focus depth of the rectangle.
    depth: f32,
}

impl Scene {
    /// Dimensions of each returned RGBA raster.
    #[must_use]
    pub const fn dimensions(&self) -> [usize; 2] {
        self.size
    }
}

/// Group consecutive native coordinates that use the same depth sample.
fn depth_spans(
    start: usize,
    length: usize,
    canvas: usize,
    grid: usize,
) -> Vec<(usize, Range<usize>)> {
    let mut spans: Vec<(usize, Range<usize>)> = Vec::with_capacity(grid.min(length));
    for pixel in 0..length {
        let sample = scale_axis(start.saturating_add(pixel), canvas, grid);
        let end = pixel.saturating_add(1);
        if let Some((previous, range)) = spans.last_mut()
            && *previous == sample
        {
            range.end = end;
        } else {
            spans.push((sample, pixel..end));
        }
    }
    spans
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
