//! Original-frame attribution for a streaming stack of slabs.

use std::collections::BTreeMap;

use cubecl::num_traits::ToPrimitive as _;

use crate::fusion::{FocusMethod, FocusTracking};

/// The supported interpretation of a pixel in the final blend.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Mode {
    /// Trace the exact selection through both Depth map passes.
    DepthMap,
    /// Combine each original's Parfait weights across both passes.
    Parfait,
}

impl Mode {
    /// Weight and index tracking needed while fusing originals within a slab.
    pub(super) const fn slab_tracking(self) -> FocusTracking {
        match self {
            Self::DepthMap => FocusTracking::Source,
            Self::Parfait => FocusTracking::SlabSources,
        }
    }

    /// Reserve host tracking data and leave both active passes enough device memory.
    ///
    /// The number of retained weight planes is bounded by overlap, independent
    /// of the number of slabs. A slab can share frames with both neighbors.
    pub(super) fn reserve(
        self,
        area: usize,
        kernel_size: u16,
        fusion_bytes: usize,
        size: usize,
        overlap: usize,
    ) -> Option<usize> {
        let method = match self {
            Self::DepthMap => FocusMethod::DepthMap,
            Self::Parfait => FocusMethod::Parfait,
        };
        let result_bytes = size_of::<Winner>().saturating_add(size_of::<u32>());
        let overhead = match self {
            Self::DepthMap => result_bytes,
            Self::Parfait => {
                let shared = size.min(overlap.saturating_mul(2));
                // Keep the incoming and outgoing shared weights in this slab
                // and only unfinished combined weights from earlier slabs.
                result_bytes
                    .saturating_add(size_of::<f32>().saturating_mul(shared))
                    .saturating_add(size_of::<f64>().saturating_mul(overlap))
                    .saturating_add(size_of::<f64>())
            }
        };
        let extra = area.checked_mul(overhead)?;
        let available = fusion_bytes.checked_sub(extra)?.checked_div(2)?;
        for tracking in [self.slab_tracking(), FocusTracking::SlabMerge] {
            method
                .check_budget(area, kernel_size, available, tracking)
                .ok()?;
        }
        Some(available)
    }
}

/// A pixel's current winner and its score before final normalization.
#[derive(Clone, Copy)]
struct Winner {
    /// Original index in the whole bracket.
    frame: u32,
    /// Final-pass Depth map score or effective, unnormalized Parfait weight.
    weight: f64,
}

impl Winner {
    /// Combine candidate decisions in any order, favoring an earlier original on a tie.
    fn consider(&mut self, frame: u32, weight: f64) {
        if weight > self.weight || (weight.to_bits() == self.weight.to_bits() && frame < self.frame)
        {
            *self = Self { frame, weight };
        }
    }
}

/// Raw weights for originals in the current Parfait slab that also occur elsewhere.
pub(super) struct SlabWeights {
    /// The first original in this slab.
    start: usize,
    /// Exclusive end of the previous slab, or zero for the first slab.
    previous_end: usize,
    /// First original in the next slab, or end of this slab for the last slab.
    next_start: usize,
    /// Raw per-original weight planes in capture order.
    shared: Vec<(usize, Vec<f32>)>,
}

impl SlabWeights {
    /// Locate the originals whose combined weights need tracking.
    pub(super) const fn new(start: usize, previous_end: usize, next_start: usize) -> Self {
        Self {
            start,
            previous_end,
            next_start,
            shared: Vec::new(),
        }
    }

    /// A frame's occurrences are consecutive across the ordered slab ranges.
    pub(super) const fn is_shared(&self, frame: usize) -> bool {
        frame < self.previous_end || frame >= self.next_start
    }

    /// Save the weight from the same kernel invocation that blended this original.
    pub(super) fn record(&mut self, frame: usize, weights: Vec<f32>) {
        self.shared.push((frame, weights));
    }
}

/// One result map and the partially accumulated weights of still-active originals.
pub(super) struct Inspection {
    /// Best candidate at each canvas position as evidence becomes available.
    best: Vec<Winner>,
    /// Unnormalized contributions for originals that appear in a later slab.
    pending: BTreeMap<usize, Vec<f64>>,
}

impl Inspection {
    /// Allocate a winner per pixel before starting fusion.
    ///
    /// # Errors
    /// Returns an allocation failure.
    pub(super) fn new(area: usize) -> Result<Self, String> {
        Ok(Self {
            best: filled(
                area,
                Winner {
                    frame: u32::MAX,
                    weight: f64::NEG_INFINITY,
                },
            )?,
            pending: BTreeMap::new(),
        })
    }

    /// Keep the original picked by the slab selected in the outer Depth map pass.
    ///
    /// # Errors
    /// Returns mismatched source or weight planes, or an invalid original index.
    pub(super) fn depth_slab(
        &mut self,
        start: usize,
        sources: &[u32],
        scores: &[f32],
    ) -> Result<(), String> {
        if sources.len() != self.best.len() || scores.len() != self.best.len() {
            return Err("Depth map inspection does not match the canvas.".to_owned());
        }
        let start = u32::try_from(start).map_err(|error| error.to_string())?;
        for ((best, &source), &score) in self.best.iter_mut().zip(sources).zip(scores) {
            let weight = f64::from(score);
            // Match the outer kernel's first input and strict comparison,
            // including infinite or NaN focus scores from extended RGB.
            if best.frame == u32::MAX || weight > best.weight {
                let frame = start
                    .checked_add(source)
                    .ok_or("Invalid slab original index.")?;
                *best = Winner { frame, weight };
            }
        }
        Ok(())
    }

    /// Compose Parfait weights using the original device weights and the slab's
    /// own normalization. For originals appearing once, the slab leader
    /// suffices. A frame that ties or beats a single-slab original inside its
    /// slab will still tie or beat it when later contributions are included.
    ///
    /// # Errors
    /// Returns a malformed plane, invalid frame index or allocation failure.
    pub(super) fn parfait_slab(
        &mut self,
        slab: SlabWeights,
        winners: &[u32],
        inner: &[f32],
        outer: &[f32],
    ) -> Result<(), String> {
        let area = self.best.len();
        let (sources, weights) = winners
            .split_at_checked(area)
            .ok_or("Missing slab winners.")?;
        if weights.len() != area
            || inner.len() != area
            || outer.len() != area
            || inner.iter().any(|&total| total <= 0.0)
        {
            return Err("Parfait slab weights do not match the canvas.".to_owned());
        }
        let start = u32::try_from(slab.start).map_err(|error| error.to_string())?;
        let mut scale = Vec::new();
        scale
            .try_reserve_exact(area)
            .map_err(|error| error.to_string())?;
        scale.extend(
            outer
                .iter()
                .zip(inner)
                .map(|(&a, &b)| f64::from(a) / f64::from(b)),
        );
        for (((best, &local), &bits), &factor) in
            self.best.iter_mut().zip(sources).zip(weights).zip(&scale)
        {
            let frame = start
                .checked_add(local)
                .ok_or("Invalid slab original index.")?;
            best.consider(frame, factor * f64::from(f32::from_bits(bits)));
        }
        for (frame, weights) in slab.shared {
            self.shared_original(frame, slab.next_start, &weights, &scale)?;
        }
        Ok(())
    }

    /// Sum repeated occurrences and compare complete weights as originals leave the overlap.
    ///
    /// # Errors
    /// Returns an invalid source plane, original index or allocation failure.
    fn shared_original(
        &mut self,
        frame: usize,
        next_start: usize,
        weights: &[f32],
        scale: &[f64],
    ) -> Result<(), String> {
        if weights.len() != self.best.len() {
            return Err("Shared original weights do not match the canvas.".to_owned());
        }
        let mut combined = match self.pending.remove(&frame) {
            Some(earlier) => earlier,
            None => filled(weights.len(), 0.0_f64)?,
        };
        for ((weight, &sample), &factor) in combined.iter_mut().zip(weights).zip(scale) {
            *weight = factor.mul_add(f64::from(sample), *weight);
        }
        if frame >= next_start {
            let _earlier = self.pending.insert(frame, combined);
        } else {
            let frame = u32::try_from(frame).map_err(|error| error.to_string())?;
            for (best, weight) in self.best.iter_mut().zip(combined) {
                best.consider(frame, weight);
            }
        }
        Ok(())
    }

    /// Publish the current source-map format, rounding Parfait weights only once.
    ///
    /// # Errors
    /// Returns unfinished overlap, invalid scores or unaddressable indices.
    pub(super) fn finish(self, totals: Option<&[f32]>) -> Result<Vec<u32>, String> {
        if !self.pending.is_empty() {
            return Err("Unfinished overlap in the source map.".to_owned());
        }
        let Some(totals) = totals else {
            return Ok(self.best.into_iter().map(|winner| winner.frame).collect());
        };
        if totals.len() != self.best.len() {
            return Err("Final Parfait weights do not match the canvas.".to_owned());
        }
        self.best
            .into_iter()
            .zip(totals)
            .map(|(winner, &total)| {
                let weight = (winner.weight / f64::from(total)).clamp(0.0, 1.0);
                let code = (weight * f64::from(u16::MAX))
                    .round()
                    .to_u16()
                    .ok_or("Invalid normalized source weight.")?;
                let frame = u16::try_from(winner.frame).map_err(|_| "Invalid original index.")?;
                Ok(u32::from(frame) | (u32::from(code) << u16::BITS))
            })
            .collect()
    }
}

/// Fallibly allocate one full-canvas plane.
///
/// # Errors
/// Returns an allocation or addressability failure.
fn filled<T: Clone>(length: usize, value: T) -> Result<Vec<T>, String> {
    let mut values = Vec::new();
    values
        .try_reserve_exact(length)
        .map_err(|error| error.to_string())?;
    values.resize(length, value);
    Ok(values)
}

#[cfg(test)]
mod tests {
    use std::cmp::Reverse;

    use super::{Inspection, SlabWeights};
    use crate::fusion::advanced::slab_ranges;

    /// The largest final contribution can come from a frame that led neither slab.
    ///
    /// # Errors
    /// Returns an invalid test plane or an incorrect winner or weight.
    #[test]
    fn compose_a_shared_original_below_each_slabs_winner() -> Result<(), String> {
        let mut inspection = Inspection::new(1)?;
        let mut left = SlabWeights::new(0, 0, 1);
        left.record(1, vec![0.45]);
        inspection.parfait_slab(left, &[0, 0.55_f32.to_bits()], &[1.0], &[3.0])?;
        let mut right = SlabWeights::new(1, 2, 3);
        right.record(1, vec![0.60]);
        inspection.parfait_slab(right, &[1, 0.90_f32.to_bits()], &[1.5], &[2.0])?;
        let packed = inspection.finish(Some(&[5.0]))?;
        let [code] = packed.as_slice() else {
            return Err("The source map must contain one pixel.".to_owned());
        };
        // B contributes (3 * 0.45 / 1 + 2 * 0.60 / 1.5) / 5 = 0.43.
        if code & 0xffff != 1 || code >> u16::BITS != 28_180 {
            return Err(format!(
                "Expected original B at 43%, got packed source {code}."
            ));
        }
        Ok(())
    }

    /// Compare the rolling attribution with direct sums over all small valid slab geometries.
    ///
    /// # Errors
    /// Returns an invalid test plan or a mismatch with the direct per-original weights.
    #[test]
    fn overlapping_ranges_match_direct_per_original_sums() -> Result<(), String> {
        for count in 2..=8_usize {
            for size in 2..=count {
                for overlap in 0..size {
                    check_parfait_ranges(count, size, overlap)?;
                }
            }
        }
        Ok(())
    }

    /// Sum contributions directly, using a slab weight equal to its inner total.
    ///
    /// # Errors
    /// Returns an invalid fixture or a different packed winner or weight.
    fn check_parfait_ranges(count: usize, size: usize, overlap: usize) -> Result<(), String> {
        let ranges = slab_ranges(count, size, overlap)?;
        let mut inspection = Inspection::new(1)?;
        let mut direct = vec![0_u32; count];
        let mut previous_end = 0;
        for (group, range) in ranges.iter().enumerate() {
            let next_start = ranges
                .get(group.saturating_add(1))
                .map_or(range.end, |next| next.start);
            let mut slab = SlabWeights::new(range.start, previous_end, next_start);
            let mut weights = Vec::new();
            for frame in range.clone() {
                let weight = 1_u16.saturating_add(
                    u16::try_from(frame.saturating_add(group.saturating_mul(2)) % 5)
                        .map_err(|error| error.to_string())?,
                );
                let total = direct.get_mut(frame).ok_or("Original outside fixture.")?;
                *total = total.saturating_add(u32::from(weight));
                weights.push(weight);
                if slab.is_shared(frame) {
                    slab.record(frame, vec![f32::from(weight)]);
                }
            }
            let (winner, &weight) = weights
                .iter()
                .enumerate()
                .max_by_key(|&(frame, weight)| (weight, Reverse(frame)))
                .ok_or("Empty slab.")?;
            let total = weights.into_iter().sum::<u16>();
            inspection.parfait_slab(
                slab,
                &[
                    u32::try_from(winner).map_err(|error| error.to_string())?,
                    f32::from(weight).to_bits(),
                ],
                &[f32::from(total)],
                &[f32::from(total)],
            )?;
            previous_end = range.end;
        }
        let (frame, &weight) = direct
            .iter()
            .enumerate()
            .max_by_key(|&(frame, weight)| (weight, Reverse(frame)))
            .ok_or("No original frames.")?;
        let total = direct.into_iter().sum::<u32>();
        let encoded = weight
            .saturating_mul(u32::from(u16::MAX))
            .saturating_add(total.saturating_div(2))
            .checked_div(total)
            .ok_or("The fixture has zero total weight.")?;
        let frame = u32::try_from(frame).map_err(|error| error.to_string())?;
        let total = u16::try_from(total).map_err(|error| error.to_string())?;
        if inspection.finish(Some(&[f32::from(total)]))? != [frame | (encoded << u16::BITS)] {
            return Err(format!(
                "Attribution mismatch for {count} frames, slab size {size}, overlap {overlap}."
            ));
        }
        Ok(())
    }
}
