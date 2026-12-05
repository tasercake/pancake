//! Subpixel circular reprojection around a fixed focus plane.

#[cfg(not(target_family = "wasm"))]
use rayon::prelude::*;

use super::fill::{self, Projected, Reference};
use super::orbit::{Orbit, Plane};
use super::{Scene, byte, coord};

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
    /// Depth of the point held at the frame center.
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

        let [width, _] = self.size;
        let motion = Motion::new(view, self.size, self.depth_range);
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
        let reference = Reference::new(self.size, &self.colors, &self.depth);
        output.resize(self.colors.len(), [0; 4]);
        fill::for_rows(&mut output, width, |(y, row)| {
            let start = y.saturating_mul(width);
            let end = start.saturating_add(width);
            if let (Some(samples), Some(colors)) =
                (projected.get(start..end), self.colors.get(start..end))
            {
                for (x, ((pixel, sample), &original)) in
                    row.iter_mut().zip(samples).zip(colors).enumerate()
                {
                    *pixel = sample
                        .reconstruction()
                        .and_then(|depth| {
                            let source = motion
                                .orbit
                                .unproject([coord(x), coord(y)], motion.orbit.plane(depth));
                            self.backdrop
                                .color(reference, source, depth)
                                .map(|color| sample.composite(color))
                        })
                        .or_else(|| sample.color())
                        .unwrap_or(original);
                }
            }
        });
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
        let first = top.saturating_sub(motion.margin);
        let end = bottom.saturating_add(motion.margin).min(height);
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
            let y = coord(y);
            for (x, (&depth, &color)) in depths.iter().zip(colors).enumerate() {
                if let Some(&plane) = motion
                    .planes
                    .get(usize::from(depth.saturating_sub(motion.first_depth)))
                {
                    let [tx, ty] = motion.orbit.project([coord(x), y], plane);
                    let xs = Taps::new(tx).samples();
                    for (ty, wy) in Taps::new(ty).samples().into_iter().flatten() {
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

/// The camera and compact transform table shared by the output stripes.
struct Motion {
    /// Perspective projection at this animation phase.
    orbit: Orbit,
    /// Per-depth coefficients for the current pose.
    planes: Vec<Plane>,
    /// Depth code at the start of the table.
    first_depth: u16,
    /// Conservative source-row search margin for every output stripe.
    margin: usize,
}

impl Motion {
    /// Prepare the pose and its transform for every occupied depth code.
    fn new(view: Wiggle, size: [usize; 2], [near, far]: [u16; 2]) -> Self {
        let orbit = Orbit::new(size, view.turn, view.magnitude, view.pivot);
        let margin = orbit.row_margin(orbit.plane(near), orbit.plane(far));
        let planes = (near..=far).map(|depth| orbit.plane(depth)).collect();
        Self {
            orbit,
            planes,
            first_depth: near,
            margin,
        }
    }
}

/// Two subpixel taps on one axis of the projection.
struct Taps {
    /// Integer coordinate of the first tap.
    whole: i32,
    /// Coverage of the second tap.
    fraction: f32,
}

impl Taps {
    /// Decompose one finite destination coordinate into two linear taps.
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        reason = "The image extent and bounded perspective keep coordinates well within i32"
    )]
    fn new(coordinate: f32) -> Self {
        let integer = coordinate.floor();
        Self {
            whole: integer as i32,
            fraction: coordinate - integer,
        }
    }

    /// Skip zero-weight taps and coordinates outside the lower image edge.
    #[inline]
    fn samples(self) -> [Option<(usize, f32)>; 2] {
        let lower = usize::try_from(self.whole)
            .ok()
            .map(|pixel| (pixel, 1.0 - self.fraction));
        let upper = if self.fraction > f32::EPSILON {
            usize::try_from(self.whole.saturating_add(1))
                .ok()
                .map(|pixel| (pixel, self.fraction))
        } else {
            None
        };
        [lower, upper]
    }
}

/// Accumulate coverage and color for the nearest surface reaching one pixel.
#[derive(Clone, Copy)]
struct Splat {
    /// Weighted red, green and blue in display code values.
    channels: [f32; 3],
    /// Coverage accumulated from contributing source pixels.
    weight: f32,
    /// Nearest contributing depth code.
    depth: u16,
    /// First rear surface, or a sentinel exceeding every valid depth.
    rear: u16,
}

impl Default for Splat {
    fn default() -> Self {
        Self {
            channels: [0.0; 3],
            weight: 0.0,
            depth: u16::MAX,
            rear: u16::MAX,
        }
    }
}

impl Splat {
    /// Combine neighboring samples without averaging with an occluded layer.
    #[inline]
    #[expect(
        clippy::suboptimal_flops,
        reason = "Separate operations let generic CPU builds avoid software FMA on every projection tap"
    )]
    fn add(&mut self, [r, g, b, _]: [u8; 4], depth: u16, weight: f32) {
        if weight < MIN_COVERAGE {
            return;
        }
        if self.weight > 0.0 && depth.saturating_sub(self.depth) > LAYER_TOLERANCE {
            self.rear = self.rear.min(depth);
            return;
        }
        if self.depth.saturating_sub(depth) > LAYER_TOLERANCE {
            *self = Self {
                depth,
                rear: self.depth.min(self.rear),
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
        let color = [r, g, b, 255];
        let coverage = byte(self.weight);
        if self.rear < u16::MAX && coverage < 255 {
            Projected::partially_covered(color, self.rear, coverage.max(2))
        } else {
            Projected::covered(color, self.depth)
        }
    }
}
