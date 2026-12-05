//! Render a circular depth shear while keeping one depth plane fixed.

use std::f32::consts::TAU;
use std::ops::Range;

use super::{Scene, offset};

/// Validated parameters for one frame of the wiggle preview.
#[derive(Clone, Copy, Debug)]
pub struct Wiggle {
    /// Position in one turn of the circular path.
    turn: f32,
    /// Displacement across the full depth range, relative to the long edge.
    magnitude: f32,
    /// Depth plane that stays fixed.
    pivot: f32,
}

impl Wiggle {
    /// Set a phase in turns, a magnitude from 0 to 0.1, and a pivot from 0 to 1.
    ///
    /// # Errors
    ///
    /// Returns a nonfinite phase or a parameter outside the preview range.
    pub fn new(turn: f32, magnitude: f32, pivot: f32) -> Result<Self, String> {
        if !turn.is_finite() || !(0.0..=0.1).contains(&magnitude) || !(0.0..=1.0).contains(&pivot) {
            return Err("Wiggle parameters are outside the preview range.".into());
        }
        Ok(Self {
            turn: turn.rem_euclid(1.0),
            magnitude,
            pivot,
        })
    }
}

impl Scene {
    /// Render a full-size RGBA view, filling disocclusions from the farther edge.
    ///
    /// # Errors
    ///
    /// Returns an allocation error for the native-size raster or its depth buffer.
    pub fn wiggle(&self, view: Wiggle) -> Result<Vec<[u8; 4]>, String> {
        let mut output = Vec::new();
        output
            .try_reserve_exact(self.colors.len())
            .map_err(|error| error.to_string())?;
        if view.magnitude <= f32::EPSILON {
            output.extend_from_slice(&self.colors);
            return Ok(output);
        }
        let [width, height] = self.size;
        let (sine, cosine) = (view.turn * TAU).sin_cos();
        let magnitude = view.magnitude * coord(width.max(height));
        let mut depth = Vec::new();
        depth
            .try_reserve_exact(self.colors.len())
            .map_err(|error| error.to_string())?;
        depth.resize(self.colors.len(), f32::INFINITY);
        output.resize(self.colors.len(), [0; 4]);
        for tile in &self.tiles {
            let shift = (tile.depth - view.pivot) * magnitude;
            let (dx, dy) = (pixel_shift(shift * cosine), pixel_shift(shift * sine));
            let (columns, source_columns) = translated(&tile.horizontal, dx, width);
            let (rows, source_rows) = translated(&tile.vertical, dy, height);
            if columns.is_empty() {
                continue;
            }
            for (row, source_row) in rows.zip(source_rows) {
                let target = scanline(width, row, &columns);
                let source = scanline(width, source_row, &source_columns);
                if let (Some(colors), Some(z), Some(original)) = (
                    output.get_mut(target.clone()),
                    depth.get_mut(target),
                    self.colors.get(source),
                ) {
                    colors.copy_from_slice(original);
                    z.fill(tile.depth);
                }
            }
        }
        fill_holes(
            &mut output,
            &depth,
            &self.colors,
            self.size,
            cosine.abs() >= sine.abs(),
        );
        Ok(output)
    }
}

/// The supported image axes are at most 32,768 pixels.
fn coord(value: usize) -> f32 {
    f32::from(u16::try_from(value).unwrap_or(u16::MAX))
}

/// Round the displacement once for the whole tile.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "The finite shift is at most a tenth of a supported image axis"
)]
fn pixel_shift(value: f32) -> isize {
    (value + 0.5).floor() as isize
}

/// Clip the translated range and return the corresponding original positions.
fn translated(source: &Range<usize>, shift: isize, limit: usize) -> (Range<usize>, Range<usize>) {
    let start = source.start.saturating_add_signed(shift).min(limit);
    let end = source.end.saturating_add_signed(shift).min(limit);
    let inverse = shift.saturating_neg();
    (
        start..end,
        start.saturating_add_signed(inverse)..end.saturating_add_signed(inverse),
    )
}

/// Address one horizontal span in a native raster.
const fn scanline(width: usize, row: usize, columns: &Range<usize>) -> Range<usize> {
    offset(width, columns.start, row)..offset(width, columns.end, row)
}

/// Traverse along the major motion axis and extend the farther side of each gap.
fn fill_holes(
    pixels: &mut [[u8; 4]],
    visible: &[f32],
    original: &[[u8; 4]],
    [width, height]: [usize; 2],
    horizontal: bool,
) {
    let (lines, length, stride) = if horizontal {
        (height, width, 1)
    } else {
        (width, height, width)
    };
    for line in 0..lines {
        let base = if horizontal {
            line.saturating_mul(width)
        } else {
            line
        };
        let index = |position: usize| base.saturating_add(position.saturating_mul(stride));
        let mut previous = None;
        let mut start = 0;
        for position in 0..=length {
            let next = (position < length
                && visible.get(index(position)).is_some_and(|z| z.is_finite()))
            .then(|| index(position));
            if next.is_none() && position < length {
                continue;
            }
            if start < position {
                let before = previous.and_then(|i| visible.get(i).zip(pixels.get(i)));
                let after = next.and_then(|i| visible.get(i).zip(pixels.get(i)));
                let fill = match (before, after) {
                    (Some((left, color)), Some((right, _))) if left >= right => Some(*color),
                    _ => after.or(before).map(|(_, color)| *color),
                };
                for missing in start..position {
                    let cell = index(missing);
                    if let (Some(dst), Some(&fallback)) = (pixels.get_mut(cell), original.get(cell))
                    {
                        *dst = fill.unwrap_or(fallback);
                    }
                }
            }
            previous = next;
            start = position.saturating_add(1);
        }
    }
}
