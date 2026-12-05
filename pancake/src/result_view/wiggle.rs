//! Subpixel circular reprojection around a fixed focus plane.

#[cfg(not(target_family = "wasm"))]
use rayon::prelude::*;
use std::f32::consts::TAU;

use super::fill::{self, Projected};
use super::{DEPTH_MAX, Scene, byte, coord};

/// Bound the number of floating-point accumulators in one output stripe.
const STRIPE_PIXELS: usize = 512 * 1024;

/// Let neighboring estimates on a surface blend, but prefer nearer surfaces
/// at a depth discontinuity.
const LAYER_TOLERANCE: u16 = 1_024;

/// Ignore which side of a cardinal axis numerical roundoff falls on.
const MIN_COVERAGE: f32 = 0.001;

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
    /// Render a full-size RGBA view using subpixel motion and background-aware fill.
    /// # Errors
    /// Returns an allocation error for the native raster or its working buffers.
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
        let motion = Motion::new(view, width.max(height), self.depth_range);
        let stripe_rows = STRIPE_PIXELS.div_ceil(width);
        let stripe_pixels = stripe_rows.saturating_mul(width);
        let mut projected = Vec::new();
        projected
            .try_reserve_exact(self.colors.len())
            .map_err(|error| error.to_string())?;
        projected.resize(self.colors.len(), Projected::default());
        let project = |(stripe, pixels): (usize, &mut [Projected])| {
            self.project(stripe.saturating_mul(stripe_rows), pixels, &motion)
        };
        #[cfg(not(target_family = "wasm"))]
        let parallel = projected.len() > stripe_pixels;
        #[cfg(target_family = "wasm")]
        let parallel = false;
        if parallel {
            #[cfg(not(target_family = "wasm"))]
            projected
                .par_chunks_mut(stripe_pixels)
                .enumerate()
                .try_for_each(project)?;
        } else {
            projected
                .chunks_mut(stripe_pixels)
                .enumerate()
                .try_for_each(project)?;
        }

        fill::disocclusions(&mut projected, self.size)?;
        output.extend(
            projected
                .into_iter()
                .zip(&self.colors)
                .map(|(sample, &original)| sample.color().unwrap_or(original)),
        );
        Ok(output)
    }

    /// Draw all source samples that can reach this disjoint output stripe.
    /// # Errors
    /// Returns an allocation failure for the stripe accumulator.
    fn project(&self, top: usize, output: &mut [Projected], motion: &Motion) -> Result<(), String> {
        let [width, height] = self.size;
        let rows = output
            .len()
            .checked_div(width)
            .ok_or("Wiggle canvas has no columns.")?;
        let bottom = top.saturating_add(rows);
        let first = top.saturating_add_signed(motion.y_max.saturating_neg());
        let end = bottom
            .saturating_add_signed(motion.y_min.saturating_neg())
            .min(height);
        let mut sums = Vec::new();
        sums.try_reserve_exact(output.len())
            .map_err(|error| error.to_string())?;
        sums.resize(output.len(), Splat::default());
        let rows = self
            .depth
            .chunks_exact(width)
            .zip(self.colors.chunks_exact(width))
            .enumerate()
            .skip(first)
            .take(end.saturating_sub(first));
        for (y, (depths, colors)) in rows {
            for (x, (&depth, &color)) in depths.iter().zip(colors).enumerate() {
                if let Some(&[dx, dy]) = motion
                    .steps
                    .get(usize::from(depth.saturating_sub(motion.first_depth)))
                {
                    let xs = dx.taps(x);
                    for (ty, wy) in dy.taps(y).into_iter().flatten() {
                        let Some(row) = ty.checked_sub(top).and_then(|dy| {
                            let begin = dy.saturating_mul(width);
                            sums.get_mut(begin..begin.saturating_add(width))
                        }) else {
                            continue;
                        };
                        for (tx, wx) in xs.into_iter().flatten() {
                            if let Some(cell) = row.get_mut(tx) {
                                cell.add(color, depth, wx * wy);
                            }
                        }
                    }
                }
            }
        }
        for (target, sum) in output.iter_mut().zip(sums) {
            *target = sum.resolve();
        }
        Ok(())
    }
}

/// Motion taps for each quantized depth, shared by the output stripes.
struct Motion {
    /// Horizontal and vertical taps indexed by depth code.
    steps: Vec<[Shift; 2]>,
    /// Depth code at the start of the displacement table.
    first_depth: u16,
    /// Minimum projected row offset.
    y_min: isize,
    /// Maximum projected row offset, including the second interpolation tap.
    y_max: isize,
}

impl Motion {
    /// Precompute frame displacement so every native sample uses the same orbit.
    fn new(view: Wiggle, edge: usize, [near, far]: [u16; 2]) -> Self {
        let (sine, cosine) = (view.turn * TAU).sin_cos();
        let amplitude = view.magnitude * coord(edge);
        let amount = |depth| (f32::from(depth) / f32::from(DEPTH_MAX) - view.pivot) * amplitude;
        let first = Shift::new(amount(near) * sine).whole;
        let last = Shift::new(amount(far) * sine).whole;
        let steps = (near..=far)
            .map(|depth| {
                let shift = amount(depth);
                [Shift::new(shift * cosine), Shift::new(shift * sine)]
            })
            .collect();
        Self {
            steps,
            first_depth: near,
            y_min: isize::from(first.min(last)),
            y_max: isize::from(first.max(last)).saturating_add(1),
        }
    }
}

/// One axis of a subpixel displacement.
#[derive(Clone, Copy)]
struct Shift {
    /// Integer offset of the first tap.
    whole: i16,
    /// Coverage of the second tap.
    fraction: f32,
}

impl Shift {
    /// Decompose a finite displacement into two linear interpolation taps.
    #[expect(
        clippy::as_conversions,
        reason = "Convert the floor of a fractional displacement to a signed tap offset"
    )]
    #[expect(
        clippy::cast_possible_truncation,
        reason = "A legal displacement is bounded to a tenth of the image extent"
    )]
    fn new(amount: f32) -> Self {
        let integer = amount.floor();
        Self {
            whole: integer as i16,
            fraction: amount - integer,
        }
    }

    /// Skip zero-weight taps and coordinates that left the lower image edge.
    #[inline]
    fn taps(self, source: usize) -> [Option<(usize, f32)>; 2] {
        let lower = source
            .checked_add_signed(isize::from(self.whole))
            .map(|pixel| (pixel, 1.0 - self.fraction));
        let upper = if self.fraction > f32::EPSILON {
            source
                .checked_add_signed(isize::from(self.whole).saturating_add(1))
                .map(|pixel| (pixel, self.fraction))
        } else {
            None
        };
        [lower, upper]
    }
}

/// Accumulate coverage and color for the nearest surface reaching one pixel.
#[derive(Clone, Copy, Default)]
struct Splat {
    /// Weighted red, green and blue in display code values.
    channels: [f32; 3],
    /// Coverage accumulated from contributing source pixels.
    weight: f32,
    /// Nearest contributing depth code.
    depth: u16,
}

impl Splat {
    /// Combine neighboring samples without averaging with an occluded layer.
    #[inline]
    #[expect(
        clippy::suboptimal_flops,
        reason = "Separate operations let generic CPU builds avoid software FMA on every projection tap"
    )]
    fn add(&mut self, [r, g, b, _]: [u8; 4], depth: u16, weight: f32) {
        if weight < MIN_COVERAGE
            || (self.weight > 0.0 && depth.saturating_sub(self.depth) > LAYER_TOLERANCE)
        {
            return;
        }
        if self.weight <= 0.0 || self.depth.saturating_sub(depth) > LAYER_TOLERANCE {
            *self = Self {
                depth,
                ..Self::default()
            };
        }
        self.depth = self.depth.min(depth);
        let [red, green, blue] = self.channels;
        self.channels = [
            red + weight * f32::from(r),
            green + weight * f32::from(g),
            blue + weight * f32::from(b),
        ];
        self.weight += weight;
    }

    /// Normalize covered colors and keep an explicit hole when no source arrived.
    fn resolve(self) -> Projected {
        if self.weight <= f32::EPSILON {
            return Projected::default();
        }
        let scale = (255.0 * self.weight).recip();
        let [r, g, b] = self.channels.map(|channel| byte(channel * scale));
        Projected::covered([r, g, b, 255], self.depth)
    }
}
