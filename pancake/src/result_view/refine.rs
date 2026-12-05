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

/// Refine depth once when preparing a scene.
///
/// Four spatial taps interpolate gentle slopes, with RGB similarity keeping them on the correct side of a
/// visible silhouette even when the edge crosses a focus cell.
/// # Errors
/// Returns invalid guide dimensions or an allocation failure.
pub(super) fn native_depth(
    map: &DepthMap,
    crop: Bounds,
    colors: &[[u8; 4]],
) -> Result<Vec<u16>, String> {
    let [columns, rows] = map.size;
    let width = crop.width();
    let height = crop.height();
    let [cw, ch] = [map.canvas.width(), map.canvas.height()];
    let mut guide = Vec::new();
    guide
        .try_reserve_exact(map.values.len())
        .map_err(|error| error.to_string())?;
    for y in 0..rows {
        let source_y = sample_axis(y, rows, ch)
            .saturating_sub(crop.y())
            .min(height.saturating_sub(1));
        for x in 0..columns {
            let source_x = sample_axis(x, columns, cw)
                .saturating_sub(crop.x())
                .min(width.saturating_sub(1));
            let color = *colors
                .get(offset(width, source_x, source_y))
                .ok_or("Result is missing a depth guide sample.")?;
            guide.push(Guide {
                color,
                depth: map.sample(x, y)?,
            });
        }
    }

    let x_samples = (0..width)
        .map(|x| Axis::new(crop.x().saturating_add(x), cw, columns))
        .collect::<Vec<_>>();
    let mut result = Vec::new();
    result
        .try_reserve_exact(colors.len())
        .map_err(|error| error.to_string())?;
    result.resize(colors.len(), 0_u16);
    let refine_row = |(y, (output, color)): (usize, (&mut [u16], &[[u8; 4]]))| {
        let row = Axis::new(crop.y().saturating_add(y), ch, rows);
        for ((pixel, &rgb), &column) in output.iter_mut().zip(color).zip(&x_samples) {
            *pixel = interpolate(rgb, column, row, &guide, columns);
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

/// Combine the surrounding focus samples using bilateral color weights.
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
) -> u16 {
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
    (depth.clamp(0.0, 1.0) * f32::from(DEPTH_MAX)).round() as u16
}
