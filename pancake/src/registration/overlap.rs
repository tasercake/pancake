//! Crop to source coverage in the same coordinate system as the applied warp.

use std::ops::Range;

use super::{Affine, Bounds};

/// Two source-bound constraints for one reference-to-source map.
#[derive(Clone, Copy)]
struct Footprint {
    /// Map rows in output x/y order.
    rows: [[f64; 3]; 2],
    /// Last usable pixel centers in the original source.
    last: [f64; 2],
}

impl Footprint {
    /// Use the dimensions of the original actually sampled by the warp.
    /// # Errors
    /// Returns an invalid original extent.
    fn new(map: Affine, [width, height]: [usize; 2]) -> Result<Self, String> {
        Ok(Self {
            rows: map.matrix().map(|row| row.map(f64::from)),
            last: [last_center(width)?, last_center(height)?],
        })
    }
}

/// Closed interval of possible output coordinates.
struct Span {
    /// Lowest supported output coordinate.
    low: f64,
    /// Highest supported output coordinate.
    high: f64,
}

impl Span {
    /// Intersect with the source's bound for a linear coordinate.
    fn clip(&mut self, slope: f64, offset: f64, limit: f64) {
        if slope > 0.0_f64 {
            self.low = self.low.max(-offset / slope);
            self.high = self.high.min((limit - offset) / slope);
        } else if slope < 0.0_f64 {
            self.low = self.low.max((limit - offset) / slope);
            self.high = self.high.min(-offset / slope);
        } else if !(0.0_f64..=limit).contains(&offset) {
            self.high = -1.0_f64;
        }
    }

    /// Convert a canvas-clipped interval into an inclusive set of centers.
    #[expect(
        clippy::as_conversions,
        reason = "the initial canvas bounds both nonempty endpoints"
    )]
    #[expect(
        clippy::cast_possible_truncation,
        reason = "ceil and floor give integer coordinates"
    )]
    #[expect(
        clippy::cast_sign_loss,
        reason = "the nonempty interval lies inside the canvas"
    )]
    fn pixels(self) -> Range<usize> {
        let low = self.low.ceil();
        let high = self.high.floor();
        if low > high {
            return 0..0;
        }
        (low as usize)..(high as usize).saturating_add(1)
    }
}

/// Convert a checked raster size to the last pixel center.
/// # Errors
/// Returns an error for an empty or oversized raster.
fn last_center(size: usize) -> Result<f64, String> {
    u16::try_from(size)
        .ok()
        .and_then(|size| size.checked_sub(1))
        .map(f64::from)
        .ok_or_else(|| "Invalid raster dimensions for registration coverage.".to_owned())
}

/// Find a largest pixel-aligned rectangle covered by every applied source map.
///
/// # Errors
/// Returns an error for invalid raster or crop dimensions.
pub fn overlap_crop(
    canvas: Bounds,
    sources: impl Iterator<Item = (Affine, [usize; 2])>,
) -> Result<Option<Bounds>, String> {
    let footprints = sources
        .map(|(map, size)| Footprint::new(map, size))
        .collect::<Result<Vec<_>, _>>()?;
    let width = canvas.width();
    let height = canvas.height();
    let right = last_center(width)?;
    let bottom = last_center(height)?;
    if footprints.iter().all(|footprint| {
        let [[_, b, _], [c, _, _]] = footprint.rows;
        b.abs() <= f64::EPSILON && c.abs() <= f64::EPSILON
    }) {
        let mut x = Span {
            low: 0.0,
            high: right,
        };
        let mut y = Span {
            low: 0.0,
            high: bottom,
        };
        for footprint in footprints {
            let [[a, _, tx], [_, d, ty]] = footprint.rows;
            let [last_x, last_y] = footprint.last;
            x.clip(a, tx, last_x);
            y.clip(d, ty, last_y);
        }
        let x = x.pixels();
        let y = y.pixels();
        return if x.is_empty() || y.is_empty() {
            Ok(None)
        } else {
            Bounds::new(x.start, y.start, x.len(), y.len()).map(Some)
        };
    }

    let rows = (0..=u16::try_from(height.saturating_sub(1)).map_err(|error| error.to_string())?)
        .map(|row| {
            let y = f64::from(row);
            let mut span = Span {
                low: 0.0,
                high: right,
            };
            for footprint in &footprints {
                for ([a, b, translation], limit) in footprint.rows.into_iter().zip(footprint.last) {
                    span.clip(a, b.mul_add(y, translation), limit);
                }
            }
            span.pixels()
        });
    largest_rectangle(width, rows)
}

/// Find the largest rectangle across the row spans with one column histogram.
/// # Errors
/// Returns unaddressable crop bounds.
fn largest_rectangle(
    width: usize,
    rows: impl Iterator<Item = Range<usize>>,
) -> Result<Option<Bounds>, String> {
    let mut heights = vec![0_usize; width];
    let mut runs = Vec::<(usize, usize)>::with_capacity(width);
    let mut largest = None;
    let mut largest_area = 0;
    for (row, span) in rows.enumerate() {
        for (column, height) in heights.iter_mut().enumerate() {
            *height = if span.contains(&column) {
                height.saturating_add(1)
            } else {
                0
            };
        }
        runs.clear();
        for (column, height) in heights
            .iter()
            .copied()
            .chain(std::iter::once(0))
            .enumerate()
        {
            let mut start = column;
            while let Some((left, previous)) = runs
                .last()
                .copied()
                .filter(|&(_, previous)| previous > height)
            {
                let _ = runs.pop();
                let columns = column.saturating_sub(left);
                let area = columns.saturating_mul(previous);
                if area > largest_area {
                    largest = Some(Bounds::new(
                        left,
                        row.saturating_add(1).saturating_sub(previous),
                        columns,
                        previous,
                    )?);
                    largest_area = area;
                }
                start = left;
            }
            if height != 0 && runs.last().is_none_or(|&(_, previous)| previous != height) {
                runs.push((start, height));
            }
        }
    }
    Ok(largest)
}

#[cfg(test)]
mod tests;
