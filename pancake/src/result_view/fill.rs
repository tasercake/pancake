//! Reconstruct uncovered output pixels from nearby background in two dimensions.

#[cfg(not(target_family = "wasm"))]
use rayon::prelude::*;

use super::{byte, coord, offset};

/// Use colors from the same background layer when reducing a neighborhood.
const BACKGROUND_TOLERANCE: u16 = 2_048;

/// A covered result sample or a hole, marked by zero alpha.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Projected {
    /// Display color with alpha reserved for coverage and reconstruction state.
    pixel: [u8; 4],
    /// Relative depth of the surface supplying this sample.
    depth: u16,
}

impl Projected {
    /// Construct one sample from a valid foreground or background surface.
    pub(super) const fn covered(pixel: [u8; 4], depth: u16) -> Self {
        Self { pixel, depth }
    }

    /// Read the display color if the projection supplied one.
    pub(super) fn color(self) -> Option<[u8; 4]> {
        let [_, _, _, alpha] = self.pixel;
        let [r, g, b, _] = self.pixel;
        (alpha != 0).then_some([r, g, b, 255])
    }

    /// Record a partial foreground sample with a known surface left behind it.
    pub(super) const fn partially_covered([r, g, b, _]: [u8; 4], depth: u16, coverage: u8) -> Self {
        Self {
            pixel: [r, g, b, coverage],
            depth,
        }
    }

    /// Depth of the background for a reconstruction or partially covered sample.
    pub(super) fn reconstruction(self) -> Option<u16> {
        (1..255).contains(&self.pixel[3]).then_some(self.depth)
    }

    /// Use opaque samples and known reconstructions as background seeds.
    fn seed(self) -> Option<[u8; 4]> {
        (self.pixel[3] == 1 || self.pixel[3] == 255)
            .then_some(self.pixel)
            .map(|[r, g, b, _]| [r, g, b, 255])
    }

    /// Blend a reconstructed rear sample using the foreground's actual coverage.
    pub(super) fn composite(self, [r, g, b, _]: [u8; 4]) -> [u8; 4] {
        let [red, green, blue, alpha] = self.pixel;
        if alpha == 1 {
            return [r, g, b, 255];
        }
        let front = f32::from(alpha) / 255.0;
        let mix = |near, far| {
            let near = f32::from(near);
            let far = f32::from(far);
            byte((near - far).mul_add(front, far) / 255.0)
        };
        [mix(red, r), mix(green, g), mix(blue, b), 255]
    }

    /// Mark a valid reconstruction while keeping holes uncovered.
    fn reconstructed(mut self) -> Self {
        if let Some([r, g, b, _]) = self.color() {
            self.pixel = [r, g, b, 1];
        }
        self
    }
}

/// Reconstruct newly exposed areas with a background-weighted pyramid.
///
/// The reduction prefers the farther surface at a depth edge. Expansion
/// interpolates the reconstructed background spatially and keeps all projected
/// pixels intact.
/// # Errors
/// Returns a working buffer allocation failure.
pub(super) fn disocclusions(pixels: &mut [Projected], size: [usize; 2]) -> Result<(), String> {
    if pixels.iter().all(|pixel| pixel.color().is_some()) {
        return Ok(());
    }

    let mut parent = Level::reduce(pixels, size)?;
    let mut levels = Vec::new();
    while parent.size != [1, 1] && parent.pixels.iter().any(|pixel| pixel.color().is_none()) {
        let next = Level::reduce(&parent.pixels, parent.size)?;
        levels.push(parent);
        parent = next;
    }
    while let Some(mut child) = levels.pop() {
        parent.fill(&mut child.pixels, child.size);
        parent = child;
    }
    parent.fill(pixels, size);
    Ok(())
}

/// A half-resolution view of the currently available background samples.
#[derive(Debug)]
struct Level {
    /// Width and height of this pyramid level.
    size: [usize; 2],
    /// Covered and reconstructed samples at this scale.
    pixels: Vec<Projected>,
}

impl Level {
    /// Gather deeper valid pixels from each two-by-two neighborhood.
    /// # Errors
    /// Returns a pyramid allocation error.
    fn reduce(source: &[Projected], size: [usize; 2]) -> Result<Self, String> {
        Self::build(size, |x, y| tap(source, size, x, y))
    }

    /// Gather farther pixels from a native or reduced raster.
    /// # Errors
    /// Returns a pyramid allocation error.
    fn build(
        [width, height]: [usize; 2],
        source: impl Fn(usize, usize) -> Projected + Send + Sync,
    ) -> Result<Self, String> {
        let size = [width.div_ceil(2), height.div_ceil(2)];
        let [cols, rows] = size;
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(cols.saturating_mul(rows))
            .map_err(|error| error.to_string())?;
        pixels.resize(cols.saturating_mul(rows), Projected::default());
        let reduce_row = |(y, line): (usize, &mut [Projected])| {
            let iy = y.saturating_mul(2);
            for (x, pixel) in line.iter_mut().enumerate() {
                let ix = x.saturating_mul(2);
                let next_x = ix.saturating_add(1);
                let next_y = iy.saturating_add(1);
                let taps = [(ix, iy), (next_x, iy), (ix, next_y), (next_x, next_y)];
                *pixel = background(taps.map(|(tx, ty)| (source(tx, ty), 1.0)));
            }
        };
        for_rows(&mut pixels, cols, reduce_row);
        Ok(Self { size, pixels })
    }

    /// Interpolate only the holes in the finer level, keeping the projection.
    fn fill(&self, dest: &mut [Projected], [width, _]: [usize; 2]) {
        let [cols, rows] = self.size;
        let fill_row = |(y, line): (usize, &mut [Projected])| {
            let ys = taps(y, rows);
            for (x, pixel) in line.iter_mut().enumerate() {
                if pixel.color().is_none() {
                    let [(x0, wx0), (x1, wx1)] = taps(x, cols);
                    let [(y0, wy0), (y1, wy1)] = ys;
                    *pixel = background([
                        (tap(&self.pixels, self.size, x0, y0), wx0 * wy0),
                        (tap(&self.pixels, self.size, x1, y0), wx1 * wy0),
                        (tap(&self.pixels, self.size, x0, y1), wx0 * wy1),
                        (tap(&self.pixels, self.size, x1, y1), wx1 * wy1),
                    ])
                    .reconstructed();
                }
            }
        };
        for_rows(dest, width, fill_row);
    }
}

/// Parallelize wide levels while processing small levels on the calling thread.
pub(super) fn for_rows<T: Send>(
    pixels: &mut [T],
    width: usize,
    row: impl Fn((usize, &mut [T])) + Send + Sync,
) {
    #[cfg(not(target_family = "wasm"))]
    if pixels.len() >= 65_536 {
        pixels.par_chunks_exact_mut(width).enumerate().for_each(row);
        return;
    }
    pixels.chunks_exact_mut(width).enumerate().for_each(row);
}

/// Read a pyramid sample when both axes are within the current level.
fn tap(samples: &[Projected], [width, height]: [usize; 2], x: usize, y: usize) -> Projected {
    if x < width && y < height {
        samples
            .get(offset(width, x, y))
            .copied()
            .unwrap_or_default()
    } else {
        Projected::default()
    }
}

/// Map a child pixel center to two parent pixel centers, clamped at the edge.
fn taps(pixel: usize, extent: usize) -> [(usize, f32); 2] {
    let center = (pixel / 2).min(extent.saturating_sub(1));
    let neighbor = if pixel.is_multiple_of(2) {
        center.saturating_sub(1)
    } else {
        center.saturating_add(1).min(extent.saturating_sub(1))
    };
    [(center, 0.75), (neighbor, 0.25)]
}

/// Interpolate colors from the farthest visible layer in this neighborhood.
#[expect(
    clippy::suboptimal_flops,
    reason = "Separate operations avoid software fused multiply-add calls in the per-pixel filter"
)]
fn background(taps: [(Projected, f32); 4]) -> Projected {
    let far = taps
        .iter()
        .filter(|(sample, coverage)| *coverage > 0.0 && sample.seed().is_some())
        .map(|(sample, _)| sample.depth)
        .max();
    let Some(far) = far else {
        return Projected::default();
    };

    let (mut red, mut green, mut blue, mut weight) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
    for (sample, coverage) in taps {
        if let Some([r, g, b, _]) = sample.seed()
            && far.saturating_sub(sample.depth) <= BACKGROUND_TOLERANCE
        {
            red += coverage * f32::from(r);
            green += coverage * f32::from(g);
            blue += coverage * f32::from(b);
            weight += coverage;
        }
    }
    let scale = (255.0 * weight).recip();
    Projected::covered(
        [
            byte(red * scale),
            byte(green * scale),
            byte(blue * scale),
            255,
        ],
        far,
    )
}

/// Limit precise interpolation to thin missing strips in the reference view.
const LOCAL_GAP_RADIUS: usize = 12;

/// Background colors cached in reference coordinates and reused at every pose.
#[derive(Debug)]
pub(super) struct Backdrop {
    /// Farthest supported color at progressively broader spatial scales.
    levels: Vec<Level>,
}

/// Full-size visible colors and depths borrowed from the prepared scene.
#[derive(Clone, Copy)]
pub(super) struct Reference<'a> {
    /// Raster size.
    size: [usize; 2],
    /// Reference color samples.
    colors: &'a [[u8; 4]],
    /// Surface depth for each reference pixel.
    depths: &'a [u16],
}

impl<'a> Reference<'a> {
    /// Borrow the already validated reference rasters.
    pub(super) const fn new(size: [usize; 2], colors: &'a [[u8; 4]], depths: &'a [u16]) -> Self {
        Self {
            size,
            colors,
            depths,
        }
    }

    /// Read an original pixel and its depth.
    fn tap(self, x: usize, y: usize) -> Projected {
        let [width, height] = self.size;
        let location = offset(width, x, y);
        if x < width
            && y < height
            && let (Some(&rgba), Some(&depth)) =
                (self.colors.get(location), self.depths.get(location))
        {
            return Projected::covered(rgba, depth);
        }
        Projected::default()
    }

    /// Interpolate from visible samples on opposing edges of a thin strip.
    fn across_gap(self, point: [f32; 2], depth: u16) -> Option<[u8; 4]> {
        let [x, y] = point;
        let [width, height] = self.size;
        let [column, row] = [position(x, width).0, position(y, height).0];
        let horizontal = Self::span(x, column, width, depth, |sample| self.tap(sample, row));
        let vertical = Self::span(y, row, height, depth, |sample| self.tap(column, sample));
        horizontal
            .into_iter()
            .chain(vertical)
            .min_by_key(|&(width, _)| width)
            .map(|(_, color)| color)
    }

    /// Find same-depth samples on either side and reconstruct in their coordinates.
    fn span(
        at: f32,
        center: usize,
        extent: usize,
        depth: u16,
        tap: impl Fn(usize) -> Projected,
    ) -> Option<(usize, [u8; 4])> {
        let visible = |index| {
            let sample = tap(index);
            (sample.depth.abs_diff(depth) <= BACKGROUND_TOLERANCE)
                .then(|| sample.color())
                .flatten()
                .map(|color| (index, color))
        };
        let reach = center
            .saturating_add(LOCAL_GAP_RADIUS)
            .saturating_add(1)
            .min(extent);
        let (left, before) = (center.saturating_sub(LOCAL_GAP_RADIUS)..=center)
            .rev()
            .find_map(visible)?;
        let (right, after) = (center.saturating_add(1)..reach).find_map(visible)?;
        let width = right.saturating_sub(left);
        let fraction = ((at - coord(left)) / coord(width)).clamp(0.0, 1.0);
        let rgb = std::array::from_fn(|channel| {
            let a = before.get(channel).copied().unwrap_or_default();
            let b = after.get(channel).copied().unwrap_or_default();
            byte((f32::from(b) - f32::from(a)).mul_add(fraction, f32::from(a)) / 255.0)
        });
        let [red, green, blue] = rgb;
        Some((width, [red, green, blue, 255]))
    }
}

impl Backdrop {
    /// Build a compact source-space pyramid once, from real visible colors.
    /// # Errors
    /// Returns a pyramid allocation failure.
    pub(super) fn new(reference: Reference<'_>) -> Result<Self, String> {
        let mut levels = Vec::new();
        let mut level = Level::build(reference.size, |x, y| reference.tap(x, y))?;
        loop {
            let next = if level.size == [1, 1] {
                None
            } else {
                Some(Level::reduce(&level.pixels, level.size)?)
            };
            levels.push(level);
            let Some(next) = next else {
                break;
            };
            level = next;
        }
        Ok(Self { levels })
    }

    /// Read stable background at the point where an output ray meets its estimated depth.
    pub(super) fn color(
        &self,
        reference: Reference<'_>,
        mut point: [f32; 2],
        depth: u16,
    ) -> Option<[u8; 4]> {
        let [width, height] = reference.size;
        point[0] = point[0].clamp(0.0, coord(width.saturating_sub(1)));
        point[1] = point[1].clamp(0.0, coord(height.saturating_sub(1)));
        let mut result = sample(point, reference.size, depth, |x, y| reference.tap(x, y));
        if result[3] >= 0.999 {
            return rendered_color(result);
        }

        // Preserve exact coordinates across thin holes. Larger strips use
        // increasingly broad real color samples, with fractional coverage
        // shared between levels so the fallback has no hard transition.
        if let Some([r, g, b, _]) = reference.across_gap(point, depth) {
            combine(&mut result, [f32::from(r), f32::from(g), f32::from(b), 1.0]);
        } else {
            for level in &self.levels {
                point = point.map(|value| 0.5_f32.mul_add(value, -0.25));
                combine(
                    &mut result,
                    sample(point, level.size, depth, |x, y| {
                        tap(&level.pixels, level.size, x, y)
                    }),
                );
                if result[3] >= 0.999 {
                    break;
                }
            }
        }
        rendered_color(result)
    }
}

/// Map a fractional position to a clamped cell and its linear weight.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "The cell coordinate is clamped to the valid nonnegative raster extent"
)]
fn position(value: f32, length: usize) -> (usize, f32) {
    let at = value.clamp(0.0, coord(length.saturating_sub(1)));
    (at.floor() as usize, at.fract())
}

/// Sample only colors compatible with the rear surface along this view ray.
fn sample(
    [x, y]: [f32; 2],
    [width, height]: [usize; 2],
    depth: u16,
    tap: impl Fn(usize, usize) -> Projected,
) -> [f32; 4] {
    let (x0, fx) = position(x, width);
    let (y0, fy) = position(y, height);
    let mut sample = [0.0; 4];
    for (y, wy) in [(y0, 1.0 - fy), (y0.saturating_add(1), fy)] {
        for (x, wx) in [(x0, 1.0 - fx), (x0.saturating_add(1), fx)] {
            let tap = tap(x, y);
            if tap.depth.abs_diff(depth) <= BACKGROUND_TOLERANCE
                && let Some([r, g, b, _]) = tap.color()
            {
                let weight = wx * wy;
                let [red, green, blue, coverage] = sample;
                sample = [
                    f32::from(r).mul_add(weight, red),
                    f32::from(g).mul_add(weight, green),
                    f32::from(b).mul_add(weight, blue),
                    coverage + weight,
                ];
            }
        }
    }
    sample
}

/// Fill only the coverage that the previous scale did not supply.
fn combine(result: &mut [f32; 4], next: [f32; 4]) {
    let remaining = (1.0 - result[3]).clamp(0.0, 1.0);
    for (channel, additional) in result.iter_mut().zip(next) {
        *channel = additional.mul_add(remaining, *channel);
    }
}

/// Normalize color once a useful fraction of the ray has support.
fn rendered_color([r, g, b, coverage]: [f32; 4]) -> Option<[u8; 4]> {
    (coverage > 0.125).then(|| {
        let scale = (255.0 * coverage).recip();
        [byte(r * scale), byte(g * scale), byte(b * scale), 255]
    })
}

#[cfg(test)]
mod tests {
    use super::{Projected, background};

    /// A farther tap with no coverage must leave the visible color alone.
    /// # Errors
    /// Returns a color or depth mismatch.
    #[test]
    fn an_outside_bilinear_tap_does_not_hide_covered_color() -> Result<(), String> {
        let near = Projected::covered([20, 65, 149, 255], 0);
        let far = Projected::covered([195, 40, 8, 255], u16::MAX);
        let merged = background([(near, 1.0), (far, 0.0), (far, 0.0), (near, 0.0)]);
        if merged.color() != near.color() {
            return Err("A zero-weight tap overrode the covered background.".into());
        }
        Ok(())
    }
}
