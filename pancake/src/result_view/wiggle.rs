//! Render a circular depth shear while keeping one depth plane fixed.

use std::f32::consts::TAU;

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
    /// Return a depth-tested RGBA view, filling disocclusions from the farther edge.
    #[must_use]
    pub fn wiggle(&self, view: Wiggle) -> Vec<[u8; 4]> {
        if view.magnitude <= f32::EPSILON {
            return self.colors.clone();
        }
        let [width, height] = self.size;
        let (sine, cosine) = (view.turn * TAU).sin_cos();
        let magnitude = view.magnitude * coord(width.max(height));
        let mut depth = vec![f32::INFINITY; self.depths.len()];
        let mut output = vec![[0; 4]; self.depths.len()];
        let depth_rows = self.depths.chunks_exact(width);
        let color_rows = self.colors.chunks_exact(width);
        for (row, (depth_row, color_row)) in depth_rows.zip(color_rows).enumerate() {
            let y = coord(row);
            for (column, (&z, &color)) in depth_row.iter().zip(color_row).enumerate() {
                let shift = (z - view.pivot) * magnitude;
                let dx = shift.mul_add(cosine, coord(column));
                let dy = shift.mul_add(sine, y);
                if let (Some(x), Some(y)) = (pixel(dx, width), pixel(dy, height)) {
                    let destination = offset(width, x, y);
                    if let (Some(visible), Some(sample)) =
                        (depth.get_mut(destination), output.get_mut(destination))
                        && z < *visible
                    {
                        *visible = z;
                        *sample = color;
                    }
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
        output
    }
}

/// Bounded preview coordinates are exactly representable as floats.
fn coord(value: usize) -> f32 {
    f32::from(u16::try_from(value).unwrap_or(u16::MAX))
}

/// Round a projected coordinate, clipping samples outside the output.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "The rounded coordinate is checked against the small preview axis before conversion"
)]
fn pixel(value: f32, length: usize) -> Option<usize> {
    let rounded = value.round();
    (0.0..coord(length))
        .contains(&rounded)
        .then_some(rounded as usize)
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
