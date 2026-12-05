//! Reconstruct uncovered output pixels from nearby background in two dimensions.

#[cfg(not(target_family = "wasm"))]
use rayon::prelude::*;

use super::{byte, offset};

/// Use colors from the same background layer when reducing a neighborhood.
const BACKGROUND_TOLERANCE: u16 = 2_048;

/// A covered result sample or a hole, marked by zero alpha.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Projected {
    /// Color in the display raster.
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
        (alpha != 0).then_some(self.pixel)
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
    fn reduce(source: &[Projected], [width, height]: [usize; 2]) -> Result<Self, String> {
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
                *pixel =
                    background(taps.map(|(tx, ty)| (tap(source, [width, height], tx, ty), 1.0)));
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
                    ]);
                }
            }
        };
        for_rows(dest, width, fill_row);
    }
}

/// Parallelize wide levels while processing small levels on the calling thread.
fn for_rows(
    pixels: &mut [Projected],
    width: usize,
    row: impl Fn((usize, &mut [Projected])) + Send + Sync,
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
        .filter(|(sample, _)| sample.color().is_some())
        .map(|(sample, _)| sample.depth)
        .max();
    let Some(far) = far else {
        return Projected::default();
    };

    let (mut red, mut green, mut blue, mut weight) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
    for (sample, coverage) in taps {
        if let Some([r, g, b, _]) = sample.color()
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
