//! Stream focus peaks before any slabs collapse the original frame indices.

use super::{DepthMap, offset, preview_size, sample_axis};
use crate::registration::{Bounds, Coverage};

/// Keep the focus measurement local enough to distinguish narrow foreground detail.
const FOCUS_EDGE: usize = 512;

/// Give partially textured regions nearby context when no local peak wins.
const REGIONAL_WEIGHT: f32 = 0.14;

/// Keep isolated regions without focus evidence stable.
const NEUTRAL_WEIGHT: f32 = 0.012;

/// An anchor must be supported by the source sweep before bridging a gap.
const ANCHOR_CONFIDENCE: f32 = 0.46;

/// Bound how far a surface can be extended between reliable observations.
const MAX_BRIDGE: usize = 96;

/// Limit the depth change across an unsupported interval.
const BRIDGE_DEPTH_SPAN: f32 = 0.16;

/// Overlapping focus bands used to find a spatially coherent diffuse surface.
const FOCUS_BANDS: u16 = 8;

/// Evidence from one focus trace before the surrounding surface is considered.
struct Focus {
    /// Relative focus position, including sub-frame peak interpolation.
    depth: f32,
    /// Reliability of this pixel's individual trace.
    confidence: f32,
    /// Texture available to connect this pixel with a regional surface.
    texture: f32,
    /// Weaker evidence that can vote for a surface across a broad neighborhood.
    vote: f32,
}

/// Strongest focus peak, adjacent samples and the baseline from the entire sweep.
#[derive(Debug, Clone, Copy, Default)]
struct Peak {
    /// Maximum score.
    best: f32,
    /// Sum over all frames.
    total: f32,
    /// Total variation of the focus trace, including repeated fluctuations.
    variation: f32,
    /// First measurement in the focus sweep.
    first: f32,
    /// Latest measurement in the focus sweep.
    end: f32,
    /// Neighbor before the peak.
    left: f32,
    /// Neighbor after the peak.
    right: f32,
    /// Index of the winning original.
    index: u16,
    /// Number of observations with valid contrast support.
    observed: u16,
    /// Capture ordinal of the latest supported observation.
    last_seen: u16,
    /// Whether the peak has a real sample on its left.
    has_left: bool,
    /// Whether the peak has a real sample on its right.
    has_right: bool,
}

impl Peak {
    /// Keep the earlier frame on a tie and retain the neighbors of the winner.
    fn observe(&mut self, index: u16, previous: f32, score: f32) {
        let adjacent = self.observed != 0 && index == self.last_seen.saturating_add(1);
        self.total += score;
        self.end = score;
        if self.observed == 0 {
            self.first = score;
        } else if adjacent {
            self.variation += (score - previous).abs();
        }
        if score > self.best {
            self.best = score;
            self.left = if adjacent { previous } else { 0.0 };
            self.right = 0.0;
            self.index = index;
            self.has_left = adjacent;
            self.has_right = false;
        } else if index == self.index.saturating_add(1) {
            self.right = score;
            self.has_right = adjacent;
        }
        self.observed = self.observed.saturating_add(1);
        self.last_seen = index;
    }

    /// Estimate fractional depth, peak confidence and local texture support.
    fn estimate(self, last: u16) -> Focus {
        if self.observed < 2 {
            return Focus {
                depth: 0.5,
                confidence: 0.0,
                texture: 0.0,
                vote: 0.0,
            };
        }
        let intervals = self.observed.saturating_sub(1);
        let baseline = (self.total - self.best) / f32::from(intervals);
        let prominence = ((0.9 - baseline / self.best.max(0.0001)) / 0.45).clamp(0.0, 1.0);
        let persistence = self.left.max(self.right) / self.best.max(0.0001);
        let contrast = ((self.best - 0.075) / 0.31).clamp(0.0, 1.0);
        let repeated = ((persistence - 0.34) / 0.28).clamp(0.0, 1.0);
        let strong = ((self.best - 0.69) / 1.05).clamp(0.0, 1.0);
        let excursion = (self.best - self.first) + (self.best - self.end);
        let coherence = (excursion / self.variation.max(0.0001)).clamp(0.0, 1.0);
        let stable = ((coherence - 0.28) / 0.55).clamp(0.0, 1.0);
        // A dim repeated peak is evidence. An equally dim isolated flash or
        // coding fluctuation cannot anchor a new layer.
        let unique = if intervals < 4 {
            strong
        } else {
            strong * persistence.mul_add(0.55, 0.45)
        };
        let sustained = if intervals < 4 {
            unique
        } else {
            unique * coherence
        };
        let confidence = prominence * (contrast * repeated * stable * stable).max(sustained);
        let curvature = (self.best - self.left) + (self.best - self.right);
        let adjustment = if self.has_left && self.has_right && curvature > 0.0001 {
            ((self.right - self.left) / (2.0 * curvature)).clamp(-0.5, 0.5)
        } else {
            0.0
        };
        Focus {
            depth: (f32::from(self.index) + adjustment) / f32::from(last),
            confidence,
            texture: ((self.best - 0.09) / 0.63).clamp(0.0, 1.0),
            vote: prominence * (contrast * repeated).max(unique),
        }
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
            .saturating_mul(size_of::<Peak>().saturating_add(size_of::<[f32; 16]>()))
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
    pub(crate) fn add_frame(
        &mut self,
        index: usize,
        samples: &[f32],
        coverage: &Coverage,
    ) -> Result<(), String> {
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
        let step = width.max(height).div_ceil(FOCUS_EDGE).div_ceil(2);
        let stride = self
            .size
            .into_iter()
            .max()
            .unwrap_or(1)
            .div_ceil(FOCUS_EDGE);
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
                if ![[x, y], [x0, y], [x1, y], [x, y0], [x, y1]]
                    .into_iter()
                    .all(|[x, y]| coverage.contains(offset(width, x, y)))
                {
                    *energy = -1.0;
                    continue;
                }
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
                if self
                    .energy
                    .get(offset(self.size[0], x, y))
                    .is_some_and(|&energy| energy < 0.0)
                {
                    continue;
                }
                let score = neighborhood(&self.energy, self.size, x, y, stride);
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
        let mut evidence = self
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
        let mut smoothed = weighted_depth(&evidence);
        if self.count > 3 {
            spread(&mut smoothed, self.size, Some(&guide), 0.93);
            for (focus, [sum, weight]) in evidence.iter_mut().zip(&smoothed) {
                if *weight > 0.012 {
                    let deviation = (focus.depth - sum / weight).abs();
                    let disagreement = ((deviation - 0.06) / 0.24).clamp(0.0, 1.0);
                    focus.confidence *= disagreement.mul_add(-0.94, 1.0);
                }
            }
            smoothed = weighted_depth(&evidence);
        }
        let mut regional = smoothed.clone();
        spread(&mut regional, self.size, None, 0.975);
        spread(&mut smoothed, self.size, Some(&guide), 0.93);
        let mut bridged = bridge_surfaces(&evidence, self.size);
        spread(&mut bridged, self.size, Some(&guide), 0.87);
        let diffuse = diffuse_surfaces(&evidence, self.size);
        let values = evidence
            .into_iter()
            .zip(smoothed)
            .zip(regional)
            .zip(bridged)
            .zip(diffuse)
            .map(
                |(
                    (
                        ((focus, [sum, weight]), [regional_sum, regional_weight]),
                        [bridge_sum, bridge_weight],
                    ),
                    [diffuse_sum, diffuse_weight],
                )| {
                    let Focus {
                        depth,
                        confidence,
                        texture,
                        vote: _,
                    } = focus;
                    let regional_strength = REGIONAL_WEIGHT * texture * texture;
                    let uncertainty = 1.0 - confidence;
                    let diffuse_strength = (2.0 * texture).min(1.0) * uncertainty * uncertainty;
                    let inferred_sum = diffuse_strength.mul_add(diffuse_sum, bridge_sum);
                    let inferred_weight = diffuse_strength.mul_add(diffuse_weight, bridge_weight);
                    let numerator = texture.mul_add(
                        sum,
                        regional_strength
                            .mul_add(regional_sum, 0.5_f32.mul_add(NEUTRAL_WEIGHT, inferred_sum)),
                    );
                    let denominator = texture.mul_add(
                        weight,
                        regional_strength
                            .mul_add(regional_weight, inferred_weight + NEUTRAL_WEIGHT),
                    );
                    let nearby_depth = numerator / denominator;
                    nearby_depth
                        .mul_add(uncertainty, depth * confidence)
                        .clamp(0.0, 1.0)
                },
            )
            .collect();
        Ok(DepthMap {
            canvas: self.canvas,
            size: self.size,
            values,
        })
    }
}

/// Premultiply the focus position so spatial filters also carry its confidence.
fn weighted_depth(evidence: &[Focus]) -> Vec<[f32; 2]> {
    evidence
        .iter()
        .map(|focus| [focus.depth * focus.confidence, focus.confidence])
        .collect()
}

/// Keep weak evidence only when many nearby traces agree on the same depth band.
fn diffuse_surfaces(evidence: &[Focus], size: [usize; 2]) -> Vec<[f32; 2]> {
    let mut result = vec![[0.0_f32; 3]; evidence.len()];
    let mut band = vec![[0.0; 2]; evidence.len()];
    for index in 0..=FOCUS_BANDS {
        for (smoothed, focus) in band.iter_mut().zip(evidence) {
            let distance = f32::from(FOCUS_BANDS)
                .mul_add(focus.depth, -f32::from(index))
                .abs();
            let weight = focus.vote * (1.0 - distance).max(0.0);
            *smoothed = [focus.depth * weight, weight];
        }
        spread(&mut band, size, None, 0.982);
        for ([sum, best, total], &[distance_sum, weight]) in result.iter_mut().zip(&band) {
            *total += weight;
            if weight > *best {
                *sum = distance_sum;
                *best = weight;
            }
        }
    }
    result
        .into_iter()
        .map(|[sum, weight, total]| {
            let share = weight / total.max(0.0001);
            let agreement = ((share - 0.28) / 0.35).clamp(0.0, 1.0);
            let support = 0.4 * agreement;
            [sum * support, weight * support]
        })
        .collect()
}

/// Extend a surface through the uncertain intervals enclosed by reliable focus.
fn bridge_surfaces(evidence: &[Focus], [width, height]: [usize; 2]) -> Vec<[f32; 2]> {
    let mut bridges = vec![[0.0, 0.0]; evidence.len()];
    for y in 0..height {
        bridge_line(evidence, &mut bridges, width, y, false);
    }
    for x in 0..width {
        bridge_line(evidence, &mut bridges, height, x, true);
    }
    bridges
}

/// Let two agreeing anchors support a gap, without extending an isolated subject
/// past its silhouette into an open, untextured region.
fn bridge_line(
    evidence: &[Focus],
    bridges: &mut [[f32; 2]],
    length: usize,
    line: usize,
    vertical: bool,
) {
    let width = if vertical {
        evidence.len().checked_div(length).unwrap_or(0)
    } else {
        length
    };
    let at = |along| {
        if vertical {
            offset(width, line, along)
        } else {
            offset(width, along, line)
        }
    };
    let mut anchor: Option<(usize, f32, f32)> = None;
    for current in 0..length {
        let Some(&Focus {
            depth, confidence, ..
        }) = evidence.get(at(current))
        else {
            continue;
        };
        if confidence < ANCHOR_CONFIDENCE {
            continue;
        }
        if let Some((previous, start_depth, start_confidence)) =
            anchor.replace((current, depth, confidence))
        {
            let span = current.saturating_sub(previous);
            if !(2..=MAX_BRIDGE).contains(&span) || (start_depth - depth).abs() > BRIDGE_DEPTH_SPAN
            {
                continue;
            }
            let weight = 0.32 * confidence.min(start_confidence);
            for between in previous.saturating_add(1)..current {
                if let Some([sum, total]) = bridges.get_mut(at(between)) {
                    let progress =
                        super::coord(between.saturating_sub(previous)) / super::coord(span);
                    let interpolated = (depth - start_depth).mul_add(progress, start_depth);
                    *sum = interpolated.mul_add(weight, *sum);
                    *total += weight;
                }
            }
        }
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

/// Sample a fixed scene-scale neighborhood around each focus cell.
fn neighborhood(
    energy: &[f32],
    [width, height]: [usize; 2],
    x: usize,
    y: usize,
    stride: usize,
) -> f32 {
    let columns = neighbors(x, width, stride);
    let mut sum = 0.0;
    for row in neighbors(y, height, stride).into_iter().flatten() {
        for column in columns.into_iter().flatten() {
            sum += energy
                .get(offset(width, column, row))
                .copied()
                .unwrap_or_default()
                .max(0.0);
        }
    }
    sum
}

/// Return the center and its neighbors that fit inside this axis.
fn neighbors(center: usize, length: usize, stride: usize) -> [Option<usize>; 3] {
    [
        center.checked_sub(stride),
        Some(center),
        center.checked_add(stride).filter(|&value| value < length),
    ]
}

/// Spread evidence in both directions on each axis using one shared guide.
fn spread(
    evidence: &mut [[f32; 2]],
    [width, height]: [usize; 2],
    guide: Option<&[f32]>,
    decay: f32,
) {
    for y in 0..height {
        let line = (0..width).map(|x| offset(width, x, y));
        gather(evidence, guide, decay, line.clone());
        gather(evidence, guide, decay, line.rev());
    }
    for x in 0..width {
        let line = (0..height).map(|y| offset(width, x, y));
        gather(evidence, guide, decay, line.clone());
        gather(evidence, guide, decay, line.rev());
    }
}

/// Filter evidence with normalized confidence weights.
///
/// A color guide reduces the contribution across image edges.
fn gather(
    evidence: &mut [[f32; 2]],
    guide: Option<&[f32]>,
    decay: f32,
    indices: impl Iterator<Item = usize>,
) {
    let mut previous = [0.0, 0.0];
    let mut last_luma = None;
    for index in indices {
        if let Some(current) = evidence.get_mut(index) {
            let luma = guide.and_then(|samples| samples.get(index)).copied();
            let retention =
                luma.zip(last_luma)
                    .map_or(decay, |(value, previous_value): (f32, f32)| {
                        decay / 12.0_f32.mul_add((value - previous_value).abs(), 1.0)
                    });
            let own = 1.0 - retention;
            let [sum, weight] = *current;
            let [previous_sum, previous_weight] = previous;
            previous = [
                retention.mul_add(previous_sum, own * sum),
                retention.mul_add(previous_weight, own * weight),
            ];
            *current = previous;
            last_luma = luma;
        }
    }
}
