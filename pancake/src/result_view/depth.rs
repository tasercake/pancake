//! Stream focus peaks before any slabs collapse the original frame indices.

use super::{DepthMap, offset, preview_size, sample_axis};
use crate::registration::Bounds;

/// Best focus peak, competing score and adjacent samples for interpolation.
#[derive(Debug, Clone, Copy, Default)]
struct Peak {
    /// Maximum score.
    best: f32,
    /// Highest nonwinning score.
    second: f32,
    /// Neighbor before the peak.
    left: f32,
    /// Neighbor after the peak.
    right: f32,
    /// Index of the winning original.
    index: u16,
}

impl Peak {
    /// Keep the earlier frame on a tie and retain the neighbors of the winner.
    fn observe(&mut self, index: u16, previous: f32, score: f32) {
        if score > self.best {
            *self = Self {
                best: score,
                second: self.best,
                left: previous,
                right: 0.0,
                index,
            };
        } else {
            self.second = self.second.max(score);
            if index == self.index.saturating_add(1) {
                self.right = score;
            }
        }
    }

    /// Estimate fractional depth and confidence, suppressing flat and tied profiles.
    fn estimate(self, last: u16) -> [f32; 2] {
        // Nine modified-Laplacian responses below this floor can be
        // explained by code-value noise. Favor strong, distinct focus peaks.
        let contrast = ((self.best - 0.08) / 0.48).clamp(0.0, 1.0);
        let confidence =
            contrast * ((self.best - self.second) / self.best.max(0.0001)).clamp(0.0, 1.0);
        let curvature = (self.best - self.left) + (self.best - self.right);
        let adjustment = if self.index > 0 && self.index < last && curvature > 0.0001 {
            ((self.right - self.left) / (2.0 * curvature)).clamp(-0.5, 0.5)
        } else {
            0.0
        };
        [
            (f32::from(self.index) + adjustment) / f32::from(last),
            confidence,
        ]
    }
}

/// Preview evidence with one bounded working grid, independent of bracket length.
#[derive(Debug)]
#[expect(
    clippy::redundant_pub_crate,
    reason = "The job stream needs the crate-visible re-export, while depth estimation stays outside the public API"
)]
pub(crate) struct DepthEstimator {
    /// Canvas shared by all registered sources.
    canvas: Bounds,
    /// Width and height of the depth preview.
    size: [usize; 2],
    /// Next original index. Slab overlap may repeat earlier originals.
    next: u16,
    /// Number of distinct inputs.
    count: u16,
    /// Best focus observations per preview sample.
    peaks: Vec<Peak>,
    /// Aggregated evidence from one frame before the current one.
    previous: Vec<f32>,
    /// Local focus energy for the current frame.
    energy: Vec<f32>,
    /// Sample locations along the original X and Y axes.
    columns: Vec<usize>,
    /// Sample rows along the original canvas.
    rows: Vec<usize>,
}

impl DepthEstimator {
    /// Reserve simultaneously live estimator, smoothing and output storage.
    pub(crate) fn working_bytes(canvas: Bounds) -> usize {
        let [width, height] = preview_size(canvas);
        width
            .saturating_mul(height)
            .saturating_mul(size_of::<Peak>().saturating_add(size_of::<[f32; 8]>()))
            .saturating_add(
                width
                    .saturating_add(height)
                    .saturating_mul(size_of::<usize>()),
            )
    }

    /// Prepare one ordered series without retaining any source image.
    ///
    /// # Errors
    ///
    /// Returns an unsupported number of frames.
    pub(crate) fn new(canvas: Bounds, count: usize) -> Result<Self, String> {
        let count = u16::try_from(count).map_err(|error| error.to_string())?;
        if count < 2 {
            return Err("A depth estimate needs at least two frames.".into());
        }
        let size = preview_size(canvas);
        let area = size[0].saturating_mul(size[1]);
        Ok(Self {
            canvas,
            size,
            next: 0,
            count,
            peaks: vec![Peak::default(); area],
            previous: vec![0.0; area],
            energy: vec![0.0; area],
            columns: (0..size[0])
                .map(|x| sample_axis(x, size[0], canvas.width()))
                .collect(),
            rows: (0..size[1])
                .map(|y| sample_axis(y, size[1], canvas.height()))
                .collect(),
        })
    }

    /// Track modified-Laplacian contrast on registered originals in capture order.
    ///
    /// # Errors
    ///
    /// Returns a frame ordering or geometry inconsistency.
    pub(crate) fn add_frame(&mut self, index: usize, samples: &[f32]) -> Result<(), String> {
        let index = u16::try_from(index).map_err(|error| error.to_string())?;
        if index < self.next {
            return Ok(());
        }
        if index != self.next || index >= self.count {
            return Err("Depth sources arrived out of order.".into());
        }
        let width = self.canvas.width();
        let height = self.canvas.height();
        let pixels = rgb_grid(self.canvas, samples)?;
        let step = width.max(height).div_ceil(super::EDGE).div_ceil(2);
        for (&y, grid_row) in self
            .rows
            .iter()
            .zip(self.energy.chunks_exact_mut(self.size[0]))
        {
            let y0 = y.saturating_sub(step);
            let y1 = y.saturating_add(step).min(height.saturating_sub(1));
            for (&x, energy) in self.columns.iter().zip(grid_row) {
                let x0 = x.saturating_sub(step);
                let x1 = x.saturating_add(step).min(width.saturating_sub(1));
                let center = luma_at(pixels, width, x, y);
                let horizontal = (luma_at(pixels, width, x0, y) - center)
                    + (luma_at(pixels, width, x1, y) - center);
                let vertical = (luma_at(pixels, width, x, y0) - center)
                    + (luma_at(pixels, width, x, y1) - center);
                *energy = horizontal.abs() + vertical.abs();
            }
        }
        let peak_rows = self.peaks.chunks_exact_mut(self.size[0]);
        let prior_rows = self.previous.chunks_exact_mut(self.size[0]);
        for (y, (peaks, prior)) in peak_rows.zip(prior_rows).enumerate() {
            for (x, (peak, previous)) in peaks.iter_mut().zip(prior).enumerate() {
                let score = neighborhood(&self.energy, self.size, x, y);
                peak.observe(index, *previous, score);
                *previous = score;
            }
        }
        self.next = self.next.saturating_add(1);
        Ok(())
    }

    /// Fill uncertain depths from confident neighbors in the fused image.
    ///
    /// # Errors
    ///
    /// Returns an incomplete bracket or inconsistent fusion dimensions.
    pub(crate) fn finish(self, fused: &[f32]) -> Result<DepthMap, String> {
        if self.next != self.count {
            return Err("Depth estimation did not receive every original frame.".into());
        }
        let pixels = rgb_grid(self.canvas, fused)?;
        let evidence = self
            .peaks
            .into_iter()
            .map(|peak| peak.estimate(self.count.saturating_sub(1)))
            .collect::<Vec<_>>();
        let mut guide = self.energy;
        for (&y, row) in self.rows.iter().zip(guide.chunks_exact_mut(self.size[0])) {
            for (&x, value) in self.columns.iter().zip(row) {
                *value = luma_at(pixels, self.canvas.width(), x, y);
            }
        }
        let mut smoothed = evidence
            .iter()
            .map(|&[depth, weight]| [depth * weight, weight])
            .collect::<Vec<_>>();
        let [width, height] = self.size;
        for y in 0..height {
            let line = (0..width).map(|x| offset(width, x, y));
            gather(&mut smoothed, &guide, line.clone());
            gather(&mut smoothed, &guide, line.rev());
        }
        for x in 0..width {
            let line = (0..height).map(|y| offset(width, x, y));
            gather(&mut smoothed, &guide, line.clone());
            gather(&mut smoothed, &guide, line.rev());
        }
        let values = evidence
            .into_iter()
            .zip(smoothed)
            .map(|([depth, certainty], [sum, weight])| {
                // Keep unsupported regions near neutral rather than letting a
                // weak, faraway peak set their motion.
                const NEUTRAL_WEIGHT: f32 = 0.08;
                let neighboring_depth =
                    (0.5_f32.mul_add(NEUTRAL_WEIGHT, sum)) / (weight + NEUTRAL_WEIGHT);
                neighboring_depth
                    .mul_add(1.0 - certainty, depth * certainty)
                    .clamp(0.0, 1.0)
            })
            .collect();
        Ok(DepthMap {
            canvas: self.canvas,
            size: self.size,
            values,
        })
    }
}

/// Validate the registered RGB layout before sampling it.
///
/// # Errors
///
/// Returns a mismatch between the RGB grid and the depth canvas.
fn rgb_grid(canvas: Bounds, samples: &[f32]) -> Result<&[[f32; 3]], String> {
    let (pixels, remainder) = samples.as_chunks::<3>();
    if pixels.len() != canvas.width().saturating_mul(canvas.height()) || !remainder.is_empty() {
        return Err("Depth input does not match the registered canvas.".into());
    }
    Ok(pixels)
}

/// Local luma using the same channel weights as the fusion focus scores.
fn luma_at(pixels: &[[f32; 3]], width: usize, x: usize, y: usize) -> f32 {
    let [red, green, blue] = pixels.get(offset(width, x, y)).copied().unwrap_or_default();
    blue.mul_add(0.114, green.mul_add(0.587, red * 0.299))
        .clamp(0.0, 1.0)
}

/// Aggregate a compact neighborhood of focus responses.
fn neighborhood(energy: &[f32], [width, height]: [usize; 2], x: usize, y: usize) -> f32 {
    let mut sum = 0.0;
    for row in y.saturating_sub(1)..=y.saturating_add(1).min(height.saturating_sub(1)) {
        let start = offset(width, x.saturating_sub(1), row);
        let end = offset(width, x.saturating_add(2).min(width), row);
        sum += energy
            .get(start..end)
            .iter()
            .flat_map(|values| values.iter())
            .sum::<f32>();
    }
    sum
}

/// Diffuse weighted depth along one line, reducing flow across image edges.
fn gather(evidence: &mut [[f32; 2]], guide: &[f32], indices: impl Iterator<Item = usize>) {
    let mut previous = [0.0, 0.0];
    let mut last = 0.0;
    for index in indices {
        if let (Some(current), Some(&luma)) = (evidence.get_mut(index), guide.get(index)) {
            let decay = 0.92 / 12.0_f32.mul_add((luma - last).abs(), 1.0);
            let [sum, weight] = *current;
            previous = [
                decay.mul_add(previous[0], sum),
                decay.mul_add(previous[1], weight),
            ];
            *current = previous;
            last = luma;
        }
    }
}
