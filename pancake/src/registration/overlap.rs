//! Crop to source coverage in the same coordinate system as the applied warp.

use std::ops::Range;

use super::{Affine, Bounds, Transform};

/// Two source-bound constraints for one reference-to-source map.
#[derive(Clone, Copy)]
struct Footprint {
    /// Map rows in output x/y order.
    rows: [[f64; 3]; 3],
    /// Last usable pixel centers in the original source.
    last: [f64; 2],
}

impl Footprint {
    /// Use the dimensions of the original actually sampled by the warp.
    /// # Errors
    /// Returns an invalid original extent.
    fn new(map: Transform, [width, height]: [usize; 2]) -> Result<Self, String> {
        Ok(Self {
            rows: map.rows().map(|row| row.map(f64::from)),
            last: [last_center(width)?, last_center(height)?],
        })
    }

    /// Clip one output row to usable centers in the original raster.
    #[expect(
        clippy::many_single_char_names,
        reason = "row intersection uses the conventional half-plane matrix coefficients"
    )]
    fn row(&self, canvas: Bounds, row: u16) -> Range<usize> {
        let mut span = Span {
            low: 0.0,
            high: f64::from(canvas.extent.width.saturating_sub(1)),
        };
        let x = f64::from(canvas.x);
        let y = f64::from(canvas.y) + f64::from(row);
        let [horizontal, vertical, [p, q, w]] = self.rows;
        let denominator = p.mul_add(x, q.mul_add(y, w));
        span.lower(p, denominator - 0.000_001);
        for ([a, b, translation], limit) in [horizontal, vertical].into_iter().zip(self.last) {
            let offset = a.mul_add(x, b.mul_add(y, translation));
            span.lower(a, offset);
            span.lower(limit.mul_add(p, -a), limit.mul_add(denominator, -offset));
        }
        span.pixels()
    }

    /// An affine footprint covering all four corners covers the whole grid.
    fn covers(&self, canvas: Bounds) -> bool {
        let columns = 0..canvas.width();
        self.row(canvas, 0) == columns
            && self.row(canvas, canvas.extent.height.saturating_sub(1)) == columns
    }
}

/// Supported output centers, packed into one bit per canvas pixel when needed.
#[derive(Debug)]
#[expect(
    clippy::redundant_pub_crate,
    reason = "Job, fusion and depth share this mask without exposing it as a public image API"
)]
pub(crate) enum Coverage {
    /// All output centers are usable without a mask or a device upload.
    Full,
    /// A partial or empty footprint in canvas order.
    Partial {
        /// Packed row-major support, with clear padding at the last word.
        words: Vec<u32>,
        /// Set bits in the grid.
        count: usize,
    },
}

impl Coverage {
    /// Build the union of the applied source footprints in this output grid.
    /// # Errors
    /// Returns invalid source dimensions or unaddressable mask storage.
    pub(crate) fn union(
        canvas: Bounds,
        sources: impl IntoIterator<Item = (impl Into<Transform>, [usize; 2])>,
    ) -> Result<Self, String> {
        let area = canvas.extent.area()?;
        let width = canvas.width();
        let height = canvas.extent.height;
        let mut mask = None;
        for (map, size) in sources {
            let footprint = Footprint::new(map.into(), size)?;
            if footprint.covers(canvas) {
                return Ok(Self::Full);
            }
            let words = match &mut mask {
                Some(words) => words,
                None => mask.insert(empty_mask(area)?),
            };
            for row in 0..height {
                let span = footprint.row(canvas, row);
                let start = usize::from(row).saturating_mul(width);
                fill_span(
                    words,
                    start.saturating_add(span.start)..start.saturating_add(span.end),
                );
            }
        }
        let words = match mask {
            Some(words) => words,
            None => empty_mask(area)?,
        };
        let count = count_support(&words);
        if area == count {
            Ok(Self::Full)
        } else {
            Ok(Self::Partial { words, count })
        }
    }

    /// Test full coverage without allocating a mask.
    /// # Errors
    /// Returns an invalid source extent.
    pub(crate) fn fully_covers(
        canvas: Bounds,
        map: impl Into<Transform>,
        size: [usize; 2],
    ) -> Result<bool, String> {
        Ok(Footprint::new(map.into(), size)?.covers(canvas))
    }

    /// Measure the footprint during preflight without allocating a full-size mask.
    /// # Errors
    /// Returns an invalid source extent.
    pub(crate) fn measure_partial(
        canvas: Bounds,
        map: impl Into<Transform>,
        size: [usize; 2],
    ) -> Result<Option<usize>, String> {
        let footprint = Footprint::new(map.into(), size)?;
        if footprint.covers(canvas) {
            return Ok(None);
        }
        Ok(Some(
            (0..canvas.extent.height)
                .map(|row| footprint.row(canvas, row).len())
                .sum(),
        ))
    }

    /// Number of covered pixels when the footprint omits part of the canvas.
    pub(crate) const fn partial_count(&self) -> Option<usize> {
        match self {
            Self::Full => None,
            Self::Partial { count, .. } => Some(*count),
        }
    }

    /// Check one reference-space pixel before using recovered image evidence.
    pub(crate) fn contains(&self, pixel: usize) -> bool {
        match self {
            Self::Full => true,
            Self::Partial { words, .. } => words
                .get(pixel / 32)
                .is_some_and(|word| (word >> (pixel % 32)) & 1 != 0),
        }
    }

    /// Maximum contiguous storage for a partial footprint on this canvas.
    pub(crate) fn working_bytes(canvas: Bounds) -> usize {
        canvas
            .width()
            .saturating_mul(canvas.height())
            .div_ceil(32)
            .saturating_mul(size_of::<u32>())
    }
}

/// Reserve a bit per canvas pixel, leaving unused trailing bits clear.
/// # Errors
/// Returns a host allocation failure.
fn empty_mask(area: usize) -> Result<Vec<u32>, String> {
    let length = area.div_ceil(32);
    let mut words = Vec::new();
    words
        .try_reserve_exact(length)
        .map_err(|error| error.to_string())?;
    words.resize(length, 0);
    Ok(words)
}

/// Set the covered centers in one clipped output row without branching per pixel.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "the nonempty span bounds subtraction and each shift is less than 32"
)]
fn fill_span(words: &mut [u32], span: Range<usize>) {
    if span.is_empty() {
        return;
    }
    let last = span.end - 1;
    let leading = u32::MAX << (span.start % 32);
    let trailing = u32::MAX >> (31 - last % 32);
    if let Some(words) = words.get_mut(span.start / 32..=last / 32) {
        match words {
            [word] => *word |= leading & trailing,
            [first, middle @ .., last] => {
                *first |= leading;
                middle.fill(u32::MAX);
                *last |= trailing;
            }
            [] => {}
        }
    }
}

/// Count set bits. Padding past the end of the canvas remains clear.
fn count_support(words: &[u32]) -> usize {
    words
        .iter()
        .map(|word| usize::try_from(word.count_ones()).unwrap_or_default())
        .sum()
}

/// Closed interval of possible output coordinates.
struct Span {
    /// Lowest supported output coordinate.
    low: f64,
    /// Highest supported output coordinate.
    high: f64,
}

impl Span {
    /// Intersect a positive half-plane evaluated along the current output row.
    fn lower(&mut self, slope: f64, offset: f64) {
        if slope > 0.0_f64 {
            self.low = self.low.max(-offset / slope);
        } else if slope < 0.0_f64 {
            self.high = self.high.min(-offset / slope);
        } else if offset < 0.0_f64 {
            self.high = -1.0_f64;
        }
    }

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
    mapped_crop(canvas, sources.map(|(map, size)| (map.into(), size)))
}

/// Find the largest shared rectangle for affine or perspective source maps.
/// # Errors
/// Returns an invalid source or crop extent.
#[expect(
    clippy::redundant_pub_crate,
    reason = "the registration job shares this item without exposing it as a public API"
)]
pub(crate) fn mapped_crop(
    canvas: Bounds,
    sources: impl Iterator<Item = (Transform, [usize; 2])>,
) -> Result<Option<Bounds>, String> {
    let footprints = sources
        .map(|(map, size)| Footprint::new(map, size))
        .collect::<Result<Vec<_>, _>>()?;
    let width = canvas.width();
    let height = canvas.height();
    let right = last_center(width)?;
    let bottom = last_center(height)?;
    if footprints.iter().all(|footprint| {
        let [[_, b, _], [c, _, _], [p, q, _]] = footprint.rows;
        [b, c, p, q]
            .into_iter()
            .all(|value| value.abs() <= f64::EPSILON)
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
            let [[a, _, tx], [_, d, ty], _] = footprint.rows;
            let [last_x, last_y] = footprint.last;
            x.clip(a, a.mul_add(f64::from(canvas.x), tx), last_x);
            y.clip(d, d.mul_add(f64::from(canvas.y), ty), last_y);
        }
        let x = x.pixels();
        let y = y.pixels();
        return if x.is_empty() || y.is_empty() {
            Ok(None)
        } else {
            Bounds::new(
                canvas.x().saturating_add(x.start),
                canvas.y().saturating_add(y.start),
                x.len(),
                y.len(),
            )
            .map(Some)
        };
    }

    let rows = (0..canvas.extent.height).map(|row| {
        footprints.iter().fold(0..width, |shared, footprint| {
            let covered = footprint.row(canvas, row);
            shared.start.max(covered.start)..shared.end.min(covered.end)
        })
    });
    largest_rectangle(width, rows)?
        .map(|crop| {
            Bounds::new(
                canvas.x().saturating_add(crop.x()),
                canvas.y().saturating_add(crop.y()),
                crop.width(),
                crop.height(),
            )
        })
        .transpose()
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
