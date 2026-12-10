//! Refine the bounded focus estimate against native color boundaries.

#[cfg(not(target_family = "wasm"))]
use rayon::prelude::*;

use super::{DEPTH_MAX, DepthMap, coord, offset, sample_axis};
use crate::registration::Bounds;

/// A low-resolution depth sample and the native color at its center.
#[derive(Clone, Copy, Debug)]
struct Guide {
    /// Display color sampled at the center of this focus cell.
    color: [u8; 4],
    /// Relative position in the focus sweep.
    depth: f32,
}

/// Two adjacent focus cells and the linear weight of the upper cell.
#[derive(Clone, Copy, Debug)]
struct Axis {
    /// Index of the lower cell.
    lower: usize,
    /// Index of the upper cell.
    upper: usize,
    /// Interpolation weight in `[0, 1]`.
    fraction: f32,
}

impl Axis {
    /// Place a native pixel relative to the centers of the focus cells.
    #[expect(
        clippy::as_conversions,
        reason = "Convert a floating interpolation position to a cell index"
    )]
    #[expect(
        clippy::cast_possible_truncation,
        reason = "The position is bounded to the focus grid extent"
    )]
    #[expect(
        clippy::cast_sign_loss,
        reason = "The position is clamped to a nonnegative interval"
    )]
    fn new(pixel: usize, extent: usize, cells: usize) -> Self {
        let last = cells.saturating_sub(1);
        #[expect(
            clippy::suboptimal_flops,
            reason = "Use the same unfused coordinate arithmetic on all preview hosts"
        )]
        let position =
            ((coord(pixel) + 0.5) * (coord(cells) / coord(extent)) - 0.5).clamp(0.0, coord(last));
        let lower = position.floor() as usize;
        Self {
            lower,
            upper: lower.saturating_add(1).min(last),
            fraction: position.fract(),
        }
    }

    /// Supply the two bilinear interpolation taps.
    fn weights(self) -> [(usize, f32); 2] {
        [
            (self.lower, 1.0 - self.fraction),
            (self.upper, self.fraction),
        ]
    }
}

/// Bounded color guide shared by depth PNGs and native-resolution motion scenes.
#[expect(
    clippy::redundant_pub_crate,
    reason = "Result export uses the crate-visible re-export without exposing the sampler as a public API"
)]
pub(crate) struct DepthRefinement {
    /// Compact color and depth cells.
    guide: Vec<Guide>,
    /// Horizontal grid coordinates reused over the crop.
    columns: Vec<Axis>,
    /// Depth grid dimensions.
    size: [usize; 2],
    /// Height of the full reference canvas.
    canvas_height: usize,
    /// First crop row in the reference canvas.
    top: usize,
}

impl DepthRefinement {
    /// Pair the retained cells with colors from the exact rendered crop.
    /// # Errors
    /// Returns an invalid crop, absent guide pixel or allocation failure.
    pub(crate) fn new(
        map: &DepthMap,
        crop: Bounds,
        color_at: impl Fn(usize) -> Option<[u8; 4]>,
    ) -> Result<Self, String> {
        map.check_crop(crop)?;
        let [columns, rows] = map.size;
        let [cw, ch] = [map.canvas.width(), map.canvas.height()];
        let mut guide = Vec::new();
        guide
            .try_reserve_exact(map.values.len())
            .map_err(|error| error.to_string())?;
        for y in 0..rows {
            let source_y = sample_axis(y, rows, ch)
                .saturating_sub(crop.y())
                .min(crop.height().saturating_sub(1));
            for x in 0..columns {
                let source_x = sample_axis(x, columns, cw)
                    .saturating_sub(crop.x())
                    .min(crop.width().saturating_sub(1));
                let color = color_at(offset(crop.width(), source_x, source_y))
                    .ok_or("Result is missing a depth guide sample.")?;
                guide.push(Guide {
                    color,
                    depth: map.sample(x, y)?,
                });
            }
        }
        let mut coordinates = Vec::new();
        coordinates
            .try_reserve_exact(crop.width())
            .map_err(|error| error.to_string())?;
        coordinates
            .extend((0..crop.width()).map(|x| Axis::new(crop.x().saturating_add(x), cw, columns)));
        Ok(Self {
            guide,
            columns: coordinates,
            size: map.size,
            canvas_height: ch,
            top: crop.y(),
        })
    }

    /// Interpolate a native row at the supplied colors without allocating a raster.
    pub(crate) fn row(
        &self,
        y: usize,
        colors: impl Iterator<Item = [u8; 4]>,
    ) -> impl Iterator<Item = f32> {
        let [columns, rows] = self.size;
        let vertical = Axis::new(self.top.saturating_add(y), self.canvas_height, rows);
        colors.zip(&self.columns).map(move |(rgb, &horizontal)| {
            interpolate(rgb, horizontal, vertical, &self.guide, columns)
        })
    }

    /// Interpolate one selected native sample for the bounded export preview.
    pub(crate) fn point(&self, x: usize, y: usize, color: [u8; 4]) -> Option<f32> {
        let [columns, rows] = self.size;
        let vertical = Axis::new(self.top.saturating_add(y), self.canvas_height, rows);
        Some(interpolate(
            color,
            *self.columns.get(x)?,
            vertical,
            &self.guide,
            columns,
        ))
    }
}

/// Refine depth once when preparing a scene.
/// # Errors
/// Returns invalid guide dimensions or an allocation failure.
pub(super) fn native_depth(
    map: &DepthMap,
    crop: Bounds,
    colors: &[[u8; 4]],
) -> Result<Vec<u16>, String> {
    let width = crop.width();
    let refinement = DepthRefinement::new(map, crop, |pixel| colors.get(pixel).copied())?;
    let mut result = Vec::new();
    result
        .try_reserve_exact(colors.len())
        .map_err(|error| error.to_string())?;
    result.resize(colors.len(), 0_u16);
    let refine_row = |(y, (output, color)): (usize, (&mut [u16], &[[u8; 4]]))| {
        for (pixel, sample) in output
            .iter_mut()
            .zip(refinement.row(y, color.iter().copied()))
        {
            *pixel = depth_code(sample);
        }
    };
    #[cfg(not(target_family = "wasm"))]
    if result.len() >= 65_536 {
        result
            .par_chunks_exact_mut(width)
            .zip(colors.par_chunks_exact(width))
            .enumerate()
            .for_each(refine_row);
        return Ok(result);
    }
    result
        .chunks_exact_mut(width)
        .zip(colors.chunks_exact(width))
        .enumerate()
        .for_each(refine_row);
    Ok(result)
}

/// Store the motion scene's clamped distance as an unsigned depth code.
#[expect(
    clippy::as_conversions,
    reason = "Quantize relative depth to the scene's unsigned depth code"
)]
#[expect(
    clippy::cast_possible_truncation,
    reason = "The rounded code cannot exceed the maximum depth code"
)]
#[expect(
    clippy::cast_sign_loss,
    reason = "The normalized depth is clamped to a nonnegative interval"
)]
fn depth_code(depth: f32) -> u16 {
    (depth * f32::from(DEPTH_MAX)).round() as u16
}

/// Combine the surrounding focus samples using bilateral color weights.
#[expect(
    clippy::suboptimal_flops,
    reason = "The per-pixel filter avoids software fused multiply-add calls on generic CPU targets"
)]
fn interpolate(
    rgb: [u8; 4],
    horizontal: Axis,
    vertical: Axis,
    guide: &[Guide],
    width: usize,
) -> f32 {
    let [r, g, b, _] = rgb.map(f32::from);
    let (mut sum, mut weight) = (0.0_f32, 0.0_f32);
    for (row, wy) in vertical.weights() {
        for (column, wx) in horizontal.weights() {
            if let Some(&tap) = guide.get(offset(width, column, row)) {
                let [red, green, blue, _] = tap.color.map(f32::from);
                let [dr, dg, db] = [r - red, g - green, b - blue];
                let distance = dr * dr + dg * dg + db * db;
                // A smooth rational weight strongly rejects taps across a
                // chromatic edge without requiring a color threshold in each tile.
                let color_weight = (distance / 324.0 + 1.0).recip();
                let tap_weight = wx * wy * color_weight * color_weight;
                sum += tap_weight * tap.depth;
                weight += tap_weight;
            }
        }
    }
    let depth = if weight > 0.0 { sum / weight } else { 0.5 };
    depth.clamp(0.0, 1.0)
}
