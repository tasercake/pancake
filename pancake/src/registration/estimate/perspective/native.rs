//! Fine verification on bounded, retained samples from the unscaled reference.

use std::cell::Cell;

use num_traits::ToPrimitive as _;

use super::{Match, Search, Template, finite_float, patch_offsets, residual};
use crate::registration::{Affine, Bounds, Frame, Transform};

/// Use a prime pitch so nearby rows of an ordinary image do not share cache slots.
const LUMA_SLOTS: usize = 257;

/// Small per-source cache for the native samples shared by overlapping patch searches.
struct LumaCache {
    /// Source pixel index and its exact floating-point luminance.
    slots: [Cell<(usize, f32)>; LUMA_SLOTS],
}

impl LumaCache {
    /// Use a sentinel outside the addressable raster for each initially empty slot.
    fn new() -> Self {
        Self {
            slots: std::array::from_fn(|_| Cell::new((usize::MAX, 0.0))),
        }
    }

    /// Reuse exact luma or decode the requested source pixel on a miss.
    fn get(&self, index: usize, read: impl FnOnce() -> Option<f32>) -> Option<f32> {
        let slot = self.slots.get(index % LUMA_SLOTS)?;
        let (key, value) = slot.get();
        if key == index {
            return Some(value);
        }
        let value = read()?;
        slot.set((index, value));
        Some(value)
    }
}

/// Distributed native-resolution patches retained for a verified reference.
#[derive(Debug)]
#[expect(
    clippy::redundant_pub_crate,
    reason = "the registration job shares this item without exposing it as a public API"
)]
pub(crate) struct FineDetail {
    /// Samples in the reference's untrimmed canvas.
    patches: Vec<NativePatch>,
}

/// One conditioned patch and its independent role in verification.
#[derive(Debug)]
struct NativePatch {
    /// Position on the untrimmed reference.
    point: [f32; 2],
    /// Normalized native luminance.
    template: Template,
    /// Whether this patch checks the fit independently.
    held_out: bool,
}

impl FineDetail {
    /// Retain a sparse native grid when the input has detail the proxy cannot resolve.
    pub(crate) fn prepare(frame: Frame<'_>, canvas: Bounds) -> Option<Self> {
        if canvas.width().max(canvas.height()) < 768 {
            return None;
        }
        let projected = placement(frame, canvas)?;
        let size = [canvas.extent.width, canvas.extent.height].map(f32::from);
        let cache = LumaCache::new();
        let sample = |x, y| luma(frame, projected.point(x, y), &cache);
        let mut patches = Vec::new();
        for row in 0_u8..6 {
            for col in 0_u8..7 {
                let [x, y] = [
                    (f32::from(col) + 0.5) * size[0] / 7.0,
                    (f32::from(row) + 0.5) * size[1] / 6.0,
                ];
                let best = [
                    [x, y],
                    [x - 7.0, y - 7.0],
                    [x + 7.0, y + 7.0],
                    [x + 7.0, y - 7.0],
                    [x - 7.0, y + 7.0],
                ]
                .into_iter()
                .filter_map(|point| {
                    Template::read(&sample, Affine::IDENTITY, point)
                        .map(|template| (point, template))
                })
                .max_by(|a, b| a.1.variance.total_cmp(&b.1.variance));
                if let Some((point, template)) = best {
                    patches.push(NativePatch {
                        point,
                        template,
                        held_out: row.saturating_add(col) % 3 == 0,
                    });
                }
            }
        }
        (patches.len() >= 10).then_some(Self { patches })
    }

    /// Correct residual subpixel drift after verifying the proxy fit on held-out native tiles.
    pub(crate) fn refine(
        &self,
        frame: Frame<'_>,
        canvas: Bounds,
        map: Transform,
    ) -> Option<Transform> {
        let placed = placement(frame, canvas)?;
        let cache = LumaCache::new();
        let sample = |x, y| luma(frame, placed.point(x, y), &cache);
        let matches = self
            .patches
            .iter()
            .filter_map(|patch| patch.localize(&sample, map))
            .collect::<Vec<_>>();
        let fitted = matches
            .iter()
            .copied()
            .filter(|m| !m.held_out)
            .collect::<Vec<_>>();
        let held_out = matches
            .iter()
            .copied()
            .filter(|m| m.held_out)
            .collect::<Vec<_>>();
        if fitted.len() < 6 || held_out.len() < 4 {
            return None;
        }
        let correction = fit_translation(&fitted)?;
        let accepted = fitted
            .into_iter()
            .filter(|&m| residual(correction, m) < 0.75_f64)
            .collect::<Vec<_>>();
        if accepted.len() < 6 {
            return None;
        }
        let correction = fit_translation(&accepted)?;
        let identity = [
            1.0_f64, 0.0_f64, 0.0_f64, 0.0_f64, 1.0_f64, 0.0_f64, 0.0_f64, 0.0_f64,
        ];
        let gain = held_out
            .iter()
            .map(|&m| residual(identity, m).min(2.0) - residual(correction, m).min(2.0))
            .sum::<f64>();
        let inliers = held_out
            .iter()
            .filter(|&&m| residual(correction, m) < 0.75_f64)
            .count();
        if gain < 0.065_f64 * f64::from(u16::try_from(held_out.len()).ok()?)
            || inliers.saturating_mul(3) < held_out.len().saturating_mul(2)
        {
            return None;
        }
        let [_, _, dx, _, _, dy, ..] = correction.map(finite_float);
        let adjust = Affine::from_matrix([[1.0, 0.0, dx], [0.0, 1.0, dy]]).ok()?;
        Transform::affine(adjust).compose(map).ok()
    }
}

/// Fit the translation between the weighted centers of the matched patches.
fn fit_translation(matches: &[Match]) -> Option<[f64; 8]> {
    let mut total = 0.0_f64;
    let mut centers = [0.0_f64; 4];
    for m in matches {
        total += m.agreement;
        for (sum, value) in centers.iter_mut().zip(m.fixed.into_iter().chain(m.moving)) {
            *sum = value.mul_add(m.agreement, *sum);
        }
    }
    let [x, y, u, v] = centers.map(|sum| sum / total);
    let [dx, dy] = [u - x, v - y];
    (dx.is_finite() && dy.is_finite()).then_some([1.0, 0.0, dx, 0.0, 1.0, dy, 0.0, 0.0])
}

impl NativePatch {
    /// Localize the patch with its coarse rotation and scale already applied.
    fn localize(&self, read: &impl Fn(f32, f32) -> Option<f32>, map: Transform) -> Option<Match> {
        let [x, y] = self.point;
        let [px, py] = map.point(x, y)?;
        let mut offsets = [[0.0; 2]; 25];
        for (offset, [dx, dy]) in offsets.iter_mut().zip(patch_offsets()) {
            let [u, v] = map.point(x + dx, y + dy)?;
            *offset = [u - px, v - py];
        }
        let target = Template {
            offsets,
            samples: self.template.samples,
            variance: self.template.variance,
        };
        let search = Search {
            guess: [px, py],
            radius: 2,
            stride: 1,
        };
        let ([u, v], score) = search.sample_best(read, &target)?;
        ((u - px).hypot(v - py) <= 2.0).then_some(Match {
            fixed: [f64::from(px), f64::from(py)],
            moving: [f64::from(u), f64::from(v)],
            agreement: f64::from(score),
            held_out: self.held_out,
        })
    }
}

/// Resolve the native coordinates of the mixed-framing canvas.
fn placement(frame: Frame<'_>, canvas: Bounds) -> Option<Affine> {
    Affine::IDENTITY
        .placed_source(
            [canvas.width(), canvas.height()],
            [
                usize::from(frame.extent.width),
                usize::from(frame.extent.height),
            ],
        )
        .ok()
}

/// Read luma at a valid native pixel center without extrapolating a boundary.
fn luma(frame: Frame<'_>, [x, y]: [f32; 2], cache: &LumaCache) -> Option<f32> {
    let [last_x, last_y] = [
        frame.extent.width.saturating_sub(1),
        frame.extent.height.saturating_sub(1),
    ];
    if !(0.0..=f32::from(last_x)).contains(&x) || !(0.0..=f32::from(last_y)).contains(&y) {
        return None;
    }
    let [left, top] = [x.to_u16()?, y.to_u16()?];
    let right = left.saturating_add(1).min(last_x);
    let bottom = top.saturating_add(1).min(last_y);
    let sample = |col, row| {
        let index = usize::from(row)
            .saturating_mul(usize::from(frame.extent.width))
            .saturating_add(usize::from(col));
        cache.get(index, || {
            let &[red, green, blue] = frame.samples.as_chunks::<3>().0.get(index)?;
            Some(0.299_f32.mul_add(
                red.clamp(-1e12, 1e12),
                0.587_f32.mul_add(green.clamp(-1e12, 1e12), 0.114 * blue.clamp(-1e12, 1e12)),
            ))
        })
    };
    let [ul, ur, ll, lr] = [
        sample(left, top)?,
        sample(right, top)?,
        sample(left, bottom)?,
        sample(right, bottom)?,
    ];
    let upper = (ur - ul).mul_add(x.fract(), ul);
    let lower = (lr - ll).mul_add(x.fract(), ll);
    Some((lower - upper).mul_add(y.fract(), upper))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::LumaCache;

    /// Reuse the native luma of overlapping taps and keep keys distinct on collision.
    /// # Errors
    /// Returns a wrong value or an unnecessary second conversion.
    #[test]
    fn native_luma_cache_reuses_overlapping_taps() -> Result<(), String> {
        let cache = LumaCache::new();
        let reads = Cell::new(0_u8);
        let read = |value: f32| {
            reads.set(reads.get().saturating_add(1));
            Some(value)
        };
        let index = 11;
        let collision = index + super::LUMA_SLOTS;
        let results = [
            cache.get(index, || read(0.25)),
            cache.get(index, || read(0.75)),
            cache.get(collision, || read(1.0)),
            cache.get(index, || read(0.25)),
        ];
        if results != [Some(0.25), Some(0.25), Some(1.0), Some(0.25)] || reads.get() != 3 {
            return Err("Overlapping native patch taps were not reused correctly.".into());
        }
        Ok(())
    }
}
