//! Bounded advisory source checks which leave the fusion samples and weights intact.

use std::cell::RefCell;
use std::collections::BTreeSet;

use num_traits::ToPrimitive as _;
use serde::{Deserialize, Serialize};

use crate::config::Method;
use crate::image_io::{PackedRgb16, RgbImage};
use crate::registration::{Bounds, Coverage, Resampling, Sampling, sample_cubic};

use super::{NO_SOURCE_RECORD, unpack_source_record};

#[cfg(test)]
mod tests;

/// Largest number of independent spatial cells along a source axis.
const CELLS: usize = 12;
/// Center positions checked per axis and cell.
const PROBES: usize = 4;
/// Half-width of the focus measurement's line across a potential edge.
const EDGE_RADIUS: usize = 4;
/// Maximum number of separately navigable rectangles for one diagnosis.
const MAX_PER_ISSUE: usize = 12;
/// Finest sampling grid for the dominant-source summary of the delivered crop.
const ATTRIBUTION_EDGE: usize = 128;
/// Largest low-pass footprint to inspect per point during an advisory preflight.
const MAX_SOURCE_TAPS: usize = 128;

/// Advisory evidence in the same order and coordinates as the submitted bracket.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct QualityReport {
    /// One summary per submitted original, including unreadable sources.
    pub frames: Vec<FrameQuality>,
    /// The strongest spatial findings intersecting the retained image.
    pub regions: Vec<QualityRegion>,
}

/// Bounded summary of evidence available for an original.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct FrameQuality {
    /// Mean sampled peak one-pixel luminance change, from zero to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sharpness: Option<f32>,
    /// Median brightness of sampled cells in the common working space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brightness: Option<f32>,
    /// Signed fractional isolated brightness deviation from its adjacent frames.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exposure_deviation: Option<f32>,
    /// Fraction of valid sampled result pixels where this source has the largest weight.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dominant_share: Option<f32>,
}

/// A suspected result defect with a region the photographer can inspect or repair.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct QualityRegion {
    /// Column, row, width, and height in the uncropped reference canvas.
    pub bounds: [usize; 4],
    /// What the measurements suggest examining.
    pub issue: QualityIssue,
    /// Zero-based source indices whose evidence triggered this finding.
    pub related_frames: Vec<usize>,
    /// Source worth inspecting first, indexed in the original source order.
    pub donor: usize,
}

/// Spatial checks which can abstain when the available evidence is insufficient.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QualityIssue {
    /// Textured at a wider scale, with weak fine-scale peaks throughout the sweep.
    WeakFocus,
    /// Local change with altered structure or a corresponding gain and loss in flat regions.
    PossibleMotion,
    /// Local brightness change with the same sampled spatial structure.
    LocalBrightnessChange,
}

impl QualityIssue {
    /// Short advisory name for the graphical result inspector.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::WeakFocus => "Weak focus",
            Self::PossibleMotion => "Possible motion",
            Self::LocalBrightnessChange => "Local brightness change",
        }
    }
}

impl QualityReport {
    /// Check bounded shape and valid references before using persisted metadata.
    pub(super) fn plausible(&self, count: usize, canvas: Bounds) -> bool {
        self.frames.len() == count
            && self.regions.len() <= MAX_PER_ISSUE.saturating_mul(3)
            && self.regions.iter().all(|region| {
                let [x, y, width, height] = region.bounds;
                width > 0
                    && height > 0
                    && x.saturating_add(width) <= canvas.width()
                    && y.saturating_add(height) <= canvas.height()
                    && region.donor < count
                    && (1..=2).contains(&region.related_frames.len())
                    && region.related_frames.iter().all(|&index| index < count)
            })
    }
}

/// Spatial sample of one source and tile.
#[derive(Clone, Copy, Debug, Default)]
struct Observation {
    /// Mean luminance of the coarse cell samples.
    light: Option<f32>,
    /// Strongest adjacent-sample difference, across all sampled edge traces.
    fine: Option<f32>,
    /// Strongest change spanning a complete edge trace.
    broad: f32,
    /// Luminance at matched sites for comparison after a local gain and offset.
    probes: [Option<f32>; PROBES * PROBES],
}

impl Observation {
    /// Compare the spatial pattern independently of an additive or multiplicative light change.
    /// Uniform or sparsely covered pairs supply no independent structural evidence.
    fn same_structure(self, other: Self) -> Option<bool> {
        let mut count = 0_u16;
        let (mut x, mut y, mut xx, mut yy, mut xy) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for (a, b) in self.probes.into_iter().zip(other.probes) {
            let (Some(a), Some(b)) = (a, b) else { continue };
            count = count.saturating_add(1);
            x += a;
            y += b;
            xx = a.mul_add(a, xx);
            yy = b.mul_add(b, yy);
            xy = a.mul_add(b, xy);
        }
        if count < 8 {
            return None;
        }
        let scale = f32::from(count).recip();
        let a = (x * x).mul_add(-scale, xx).max(0.0);
        let b = (y * y).mul_add(-scale, yy).max(0.0);
        let covariance = (x * y).mul_add(-scale, xy);
        let floor = f32::from(count) * (2.0_f32 / 255.0).powi(2);
        if a.max(b) < floor {
            return None;
        }
        // Pearson correlation of at least 0.95, without a division on flat input.
        Some(a.min(b) >= floor && covariance > 0.0 && covariance * covariance >= 0.9025 * a * b)
    }
}

/// Strongest useful focus and motion evidence for a fixed reference rectangle.
#[derive(Clone, Copy, Debug)]
struct Cell {
    /// Reference coordinates shared by all probes.
    bounds: [usize; 4],
    /// Highest fine and broad edge scores seen in this area.
    strongest: Observation,
    /// Frame which contributed the strongest fine evidence.
    donor: Option<usize>,
    /// Light and texture of the immediately preceding registered source.
    prior: Observation,
    /// Strongest local structural change and its later source index.
    motion: Option<(f32, usize)>,
    /// Strongest local illumination change and its later source index.
    brightness: Option<(f32, usize)>,
}

impl Cell {
    /// Begin without any capture evidence.
    fn new(bounds: [usize; 4]) -> Self {
        Self {
            bounds,
            strongest: Observation::default(),
            donor: None,
            prior: Observation::default(),
            motion: None,
            brightness: None,
        }
    }

    /// Isolate a local gain or loss from a common brightness shift in the bracket.
    fn change(self, current: Observation, baseline_delta: Option<f32>) -> Option<f32> {
        let local = current.light? - self.prior.light? - baseline_delta?;
        let contrast = current
            .broad
            .max(self.prior.broad)
            .max(current.fine.unwrap_or_default())
            .max(self.prior.fine.unwrap_or_default());
        (local.abs() >= 0.12 && contrast >= 0.045).then_some(local)
    }

    /// Retain independent findings for geometry, illumination and focus.
    fn add(&mut self, current: Observation, index: usize, local: Option<f32>, opposed: bool) {
        if let Some(local) = local {
            let motion = current
                .same_structure(self.prior)
                .map_or(opposed, |same| !same);
            let strongest = if motion {
                &mut self.motion
            } else {
                &mut self.brightness
            };
            if strongest.is_none_or(|(strength, _)| local.abs() > strength) {
                *strongest = Some((local.abs(), index));
            }
        }
        if let Some(fine) = current.fine {
            if self.strongest.fine.is_none_or(|prior| fine > prior) {
                self.strongest.fine = Some(fine);
                self.donor = Some(index);
            }
            self.strongest.broad = self.strongest.broad.max(current.broad);
        }
        self.prior = current;
    }

    /// Return a ranked focus candidate only when broad detail was visible in at least one source.
    fn weak_focus(self, crop: Bounds) -> Option<(f32, QualityRegion)> {
        let fine = self.strongest.fine?;
        let broad = self.strongest.broad;
        // Suppress both blank areas and weak texture indistinguishable from encoded noise.
        if broad < 0.048 || fine > 0.035 || fine >= broad * 0.34 {
            return None;
        }
        let donor = self.donor?;
        Some((
            broad - fine,
            QualityRegion {
                bounds: visible(self.bounds, crop)?,
                issue: QualityIssue::WeakFocus,
                related_frames: vec![donor],
                donor,
            },
        ))
    }

    /// Return a local finding in the actually delivered image.
    fn local_region(
        self,
        crop: Bounds,
        change: Option<(f32, usize)>,
        issue: QualityIssue,
    ) -> Option<(f32, QualityRegion)> {
        let (strength, later) = change?;
        let earlier = later.checked_sub(1)?;
        Some((
            strength,
            QualityRegion {
                bounds: visible(self.bounds, crop)?,
                issue,
                related_frames: vec![earlier, later],
                donor: self.donor.unwrap_or(earlier),
            },
        ))
    }
}

/// Streaming measurement on a small reference grid, independent of capture size.
pub(super) struct Quality {
    /// Reference dimensions, before any crop or pressure on the preview cache.
    canvas: Bounds,
    /// Whether a focus sweep is expected and exposure steps warrant an advisory.
    focus_stack: bool,
    /// Per-source numerical records, one per original rather than per slab.
    frames: Vec<FrameQuality>,
    /// Whether the previous frame had a usable registration for motion comparison.
    prior_verified: bool,
    /// Constant-size evidence gathered from all originals.
    cells: Vec<Cell>,
}

impl Quality {
    /// Preallocate the bounded grid and per-frame rows.
    pub(super) fn new(canvas: Bounds, count: usize, method: Method) -> Self {
        let columns = (canvas.width() / 16).clamp(1, CELLS);
        let rows = (canvas.height() / 16).clamp(1, CELLS);
        let cells = (0..rows)
            .flat_map(|row| {
                (0..columns).map(move |column| {
                    let [left, right] = span(column, columns, canvas.width());
                    let [top, bottom] = span(row, rows, canvas.height());
                    Cell::new([
                        left,
                        top,
                        right.saturating_sub(left),
                        bottom.saturating_sub(top),
                    ])
                })
            })
            .collect();
        Self {
            canvas,
            focus_stack: method == Method::Parfait,
            frames: Vec::with_capacity(count),
            prior_verified: false,
            cells,
        }
    }

    /// Sample an already registered original under its exact fusion coverage.
    pub(super) fn registered(
        &mut self,
        index: usize,
        samples: &[f32],
        coverage: &Coverage,
        verified: bool,
    ) {
        let width = self.canvas.width();
        let pixels = samples.as_chunks::<3>().0;
        self.observe(index, verified, |x, y| {
            let point = y.saturating_mul(width).saturating_add(x);
            coverage
                .contains(point)
                .then(|| pixels.get(point).copied().map(luma))
                .flatten()
        });
    }

    /// List every pixel the advisory measures can request in packed raster order.
    pub(super) fn readback_points(&self) -> Option<Vec<u32>> {
        let points = RefCell::new(BTreeSet::new());
        for cell in &self.cells {
            let _ = measure(self.canvas, cell.bounds, &|x, y| {
                let point = y.saturating_mul(self.canvas.width()).saturating_add(x);
                let _ = points.borrow_mut().insert(point);
                // Visiting a covered probe includes all possible samples on its traces.
                Some(0.0)
            });
        }
        points
            .into_inner()
            .into_iter()
            .map(|point| u32::try_from(point).ok())
            .collect()
    }

    /// Measure the same advisory evidence from just the selected registered pixels.
    pub(super) fn registered_samples(
        &mut self,
        index: usize,
        points: &[u32],
        samples: &[f32],
        coverage: &Coverage,
        verified: bool,
    ) {
        let width = self.canvas.width();
        let pixels = samples.as_chunks::<3>().0;
        self.observe(index, verified, |x, y| {
            let point = y.saturating_mul(width).saturating_add(x);
            if !coverage.contains(point) {
                return None;
            }
            let found = points.binary_search(&u32::try_from(point).ok()?).ok()?;
            pixels.get(found).copied().map(luma)
        });
    }

    /// Read sparse RGB16 samples before the packed source is transferred to the runtime.
    pub(super) fn packed(&mut self, index: usize, frame: &PackedRgb16) {
        let [width, _] = frame.size();
        self.observe(index, true, |x, y| {
            frame
                .pixel(y.saturating_mul(width).saturating_add(x))
                .map(luma)
        });
    }

    /// Check a source using a retained fit without allocating a warped raster.
    pub(super) fn preflight(
        &mut self,
        index: usize,
        frame: Option<(&RgbImage, Sampling)>,
        verified: bool,
    ) {
        self.observe(index, verified, |x, y| {
            let (image, sampling) = frame?;
            let point = [x.to_f32()?, y.to_f32()?];
            preflight_luma(image, sampling, point).map(|value| value.clamp(0.0, 1.0))
        });
    }

    /// Accumulate one source. Repeated slabs reuse the original's first observation.
    fn observe(
        &mut self,
        index: usize,
        verified: bool,
        pixel: impl Fn(usize, usize) -> Option<f32>,
    ) {
        if index != self.frames.len() {
            return;
        }
        let observations = self
            .cells
            .iter()
            .map(|cell| measure(self.canvas, cell.bounds, &pixel))
            .collect::<Vec<_>>();
        let brightness = median_light(&observations);
        let baseline_delta = self
            .frames
            .last()
            .and_then(|prior| prior.brightness)
            .zip(brightness)
            .map(|(before, now)| now - before)
            .filter(|change| verified && self.prior_verified && change.abs() <= 0.075);
        let (loss, gain) = self.cells.iter().zip(&observations).fold(
            (0.0_f32, 0.0_f32),
            |(loss, gain), (cell, &observation)| {
                let delta = cell.change(observation, baseline_delta).unwrap_or_default();
                (loss.min(delta), gain.max(delta))
            },
        );
        for (cell, &observation) in self.cells.iter_mut().zip(&observations) {
            let local = cell.change(observation, baseline_delta);
            // A feature larger than a cell may leave only a gain on one cell
            // and an equivalent loss elsewhere. A one-sided step lacks this evidence.
            let opposed = local.is_some_and(|delta| {
                let opposite = if delta > 0.0 { -loss } else { gain };
                opposite >= 0.75 * delta.abs() && opposite <= 1.33 * delta.abs()
            });
            cell.add(observation, index, local, opposed);
        }
        self.prior_verified = verified;
        let peaks = observations.iter().filter_map(|value| value.fine);
        let (sum, samples) = peaks.fold((0.0_f32, 0_u16), |(sum, count), peak| {
            (sum + peak, count.saturating_add(1))
        });
        self.frames.push(FrameQuality {
            brightness,
            sharpness: (samples > 0).then(|| sum / f32::from(samples)),
            ..FrameQuality::default()
        });
    }

    /// Project the report onto the delivered crop and, when available, its actual source weights.
    pub(super) fn finish(mut self, crop: Bounds, source_codes: Option<&[u32]>) -> QualityReport {
        let mut regions =
            ranked(self.cells.iter().filter_map(|cell| {
                cell.local_region(crop, cell.motion, QualityIssue::PossibleMotion)
            }));
        regions.extend(ranked(self.cells.iter().filter_map(|cell| {
            cell.local_region(crop, cell.brightness, QualityIssue::LocalBrightnessChange)
        })));
        if self.focus_stack {
            mark_exposure_outliers(&mut self.frames);
            regions.extend(ranked(
                self.cells.iter().filter_map(|cell| cell.weak_focus(crop)),
            ));
        }
        if let Some(codes) = source_codes {
            tally_shares(&mut self.frames, self.canvas, crop, codes);
        }
        QualityReport {
            frames: self.frames,
            regions,
        }
    }
}

/// Axis interval with adjacent cells sharing a boundary.
const fn span(cell: usize, divisions: usize, extent: usize) -> [usize; 2] {
    let left = cell.saturating_mul(extent).checked_div(divisions);
    let right = cell
        .saturating_add(1)
        .saturating_mul(extent)
        .checked_div(divisions);
    match (left, right) {
        (Some(left), Some(right)) => [left, right],
        _ => [0, 0],
    }
}

/// Offset of a probe at the center of its subdivision.
const fn probe(location: usize, length: usize, ordinal: usize) -> usize {
    let [start, stop] = span(ordinal, PROBES, length);
    location.saturating_add(start.midpoint(stop))
}

/// Measure fine and coarse changes along both axes through a cell's center probes.
fn measure(
    canvas: Bounds,
    [left, top, width, height]: [usize; 4],
    pixel: &impl Fn(usize, usize) -> Option<f32>,
) -> Observation {
    let (mut brightness, mut valid, mut traces) = (0.0_f32, 0_u16, 0_usize);
    let (mut fine, mut broad) = (0.0_f32, 0.0_f32);
    let mut probes = [None; PROBES * PROBES];
    for (site, sample) in probes.iter_mut().enumerate() {
        let y = probe(top, height, site / PROBES);
        let x = probe(left, width, site % PROBES);
        let Some(light) = pixel(x, y) else { continue };
        *sample = Some(light);
        brightness += light;
        valid = valid.saturating_add(1);
        let edges = [
            trace(x, canvas.width(), |p| pixel(p, y)),
            trace(y, canvas.height(), |p| pixel(x, p)),
        ];
        for [narrow, wide] in edges.into_iter().flatten() {
            fine = fine.max(narrow);
            broad = broad.max(wide);
            traces = traces.saturating_add(1);
        }
    }
    Observation {
        light: (valid >= 8).then(|| brightness / f32::from(valid)),
        fine: (traces >= 4).then_some(fine),
        broad,
        probes,
    }
}

/// Inspect every adjacent pair in a wide trace so a sharp step can't look like a broad ramp.
fn trace(center: usize, extent: usize, sample: impl Fn(usize) -> Option<f32>) -> Option<[f32; 2]> {
    let first = center.checked_sub(EDGE_RADIUS)?;
    let last = center.saturating_add(EDGE_RADIUS);
    if last >= extent {
        return None;
    }
    let start = sample(first)?;
    let mut prior = start;
    let mut near = 0.0_f32;
    for i in first.saturating_add(1)..=last {
        let current = sample(i)?;
        near = near.max((current - prior).abs());
        prior = current;
    }
    Some([near, (prior - start).abs()])
}

/// Use a robust global brightness so isolated local motion does not look like a flash failure.
fn median_light(observations: &[Observation]) -> Option<f32> {
    let mut values = observations
        .iter()
        .filter_map(|row| row.light)
        .collect::<Vec<_>>();
    if values.len() < observations.len().div_ceil(2) {
        return None;
    }
    values.sort_unstable_by(f32::total_cmp);
    values.get(values.len() / 2).copied()
}

/// Test only remarks corroborated by both immediate neighbors.
fn mark_exposure_outliers(frames: &mut [FrameQuality]) {
    let levels = frames.iter().map(|row| row.brightness).collect::<Vec<_>>();
    for (index, window) in levels.windows(3).enumerate() {
        let [Some(before), Some(middle), Some(after)] = window else {
            continue;
        };
        let baseline = before.midpoint(*after);
        let separation = (middle - baseline).abs();
        if (before - after).abs() <= 0.05
            && separation > 0.08
            && separation >= baseline * 0.28
            && let Some(row) = frames.get_mut(index.saturating_add(1))
        {
            row.exposure_deviation = Some((middle - baseline) / baseline.max(0.05));
        }
    }
}

/// Restrict highlights and Retouch selections to the actual result crop.
fn visible([left, top, width, height]: [usize; 4], crop: Bounds) -> Option<[usize; 4]> {
    let x = left.max(crop.x());
    let y = top.max(crop.y());
    let width = left
        .saturating_add(width)
        .min(crop.x().saturating_add(crop.width()))
        .checked_sub(x)?;
    let height = top
        .saturating_add(height)
        .min(crop.y().saturating_add(crop.height()))
        .checked_sub(y)?;
    (width > 0 && height > 0).then_some([x, y, width, height])
}

/// Retain the most pronounced candidates, with stable ties in top-left order.
fn ranked(regions: impl Iterator<Item = (f32, QualityRegion)>) -> Vec<QualityRegion> {
    let mut candidates = regions.collect::<Vec<_>>();
    candidates.sort_by(|(a, _), (b, _)| b.total_cmp(a));
    candidates
        .into_iter()
        .take(MAX_PER_ISSUE)
        .map(|(_, region)| region)
        .collect()
}

/// Count which source dominates valid sampled pixels in the real cropped result.
fn tally_shares(frames: &mut [FrameQuality], canvas: Bounds, crop: Bounds, codes: &[u32]) {
    let mut counts = vec![0_u16; frames.len()];
    let mut total = 0_u16;
    let right = crop.x().saturating_add(crop.width());
    let bottom = crop.y().saturating_add(crop.height());
    let dx = crop.width().div_ceil(ATTRIBUTION_EDGE);
    let dy = crop.height().div_ceil(ATTRIBUTION_EDGE);
    for y in (crop.y()..bottom).step_by(dy) {
        for x in (crop.x()..right).step_by(dx) {
            let offset = y.saturating_mul(canvas.width()).saturating_add(x);
            if let Some(&record) = codes
                .get(offset)
                .filter(|&&value| value != NO_SOURCE_RECORD)
                && let Some(count) = counts.get_mut(usize::from(unpack_source_record(record)[0]))
            {
                *count = count.saturating_add(1);
                total = total.saturating_add(1);
            }
        }
    }
    if total > 0 {
        for (frame, count) in frames.iter_mut().zip(counts) {
            frame.dominant_share = Some(f32::from(count) / f32::from(total));
        }
    }
}

/// Sample interpolated source luminance for advisory review and registration witnesses.
pub(super) fn preview_luma(image: &RgbImage, x: f32, y: f32) -> Option<f32> {
    if x < 0.0
        || y < 0.0
        || x > image.width().saturating_sub(1).to_f32()?
        || y > image.height().saturating_sub(1).to_f32()?
    {
        return None;
    }
    let [left, top] = [x.floor().to_usize()?, y.floor().to_usize()?];
    let right = left.saturating_add(1).min(image.width().saturating_sub(1));
    let bottom = top.saturating_add(1).min(image.height().saturating_sub(1));
    let dx = x.fract();
    let dy = y.fract();
    let pixels = image.samples().as_chunks::<3>().0;
    let sample = |column: usize, row: usize| {
        pixels
            .get(row.saturating_mul(image.width()).saturating_add(column))
            .copied()
            .map(working_luma)
    };
    let top_left = sample(left, top)?;
    let bottom_left = sample(left, bottom)?;
    let a = (sample(right, top)? - top_left).mul_add(dx, top_left);
    let b = (sample(right, bottom)? - bottom_left).mul_add(dx, bottom_left);
    Some((b - a).mul_add(dy, a))
}

/// Use the actual applied map and reconstruction rule without allocating a registered frame.
fn preflight_luma(image: &RgbImage, sampling: Sampling, [x, y]: [f32; 2]) -> Option<f32> {
    if sampling.filter == Resampling::Bilinear {
        let [column, row] = sampling.transform.point(x, y)?;
        return preview_luma(image, column, row);
    }
    let [width, height] = [image.width(), image.height()];
    let buffer = image.samples().as_chunks::<3>().0;
    let mut remaining = MAX_SOURCE_TAPS;
    sample_cubic(
        sampling.transform,
        [x, y],
        [width, height],
        |column, row| {
            // A very wide reduction filter is valid for fusion but too expensive to probe here.
            remaining = remaining
                .checked_sub(1)
                .ok_or("Quality probe exceeded its tap budget.")?;
            buffer
                .get(row.saturating_mul(width).saturating_add(column))
                .copied()
                .ok_or_else(|| "Quality probe exceeded the source bounds.".into())
        },
    )
    .ok()
    .flatten()
    .map(working_luma)
}

/// Interpret RGB luminance in its existing transfer and range.
fn working_luma([red, green, blue]: [f32; 3]) -> f32 {
    red.mul_add(0.2126, green.mul_add(0.7152, blue * 0.0722))
}

/// Bound exposure-review samples without changing the pixels used by fusion.
fn luma(pixel: [f32; 3]) -> f32 {
    working_luma(pixel).clamp(0.0, 1.0)
}
