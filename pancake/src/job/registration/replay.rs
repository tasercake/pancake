//! Admission of frozen source maps and deliberate corrections.

use crate::job::StackReview;
use crate::registration::{Coverage, overlap_crop};

use super::{
    Affine, Alignment, AlignmentCorrection, Bounds, Candidate, JobError, JobSettings,
    RegistrationStatus, SourceMap, model_for,
};

impl SourceMap {
    /// Whether this source was moved by a photographer.
    pub(super) const fn corrected(&self) -> bool {
        matches!(self.evidence.status, RegistrationStatus::Corrected)
    }
}

impl StackReview {
    /// Show the canvas that an alignment-off request actually uses before a shift.
    /// # Errors
    /// Returns invalid source dimensions or a nonfinite placement transform.
    pub fn without_estimated_alignment(&self) -> Result<Self, String> {
        let [width, height] = self.canvas;
        let canvas = Bounds::new(0, 0, width, height)?;
        let mut report = self.clone();
        report.crop = None;
        report.crop_limited = false;
        for frame in &mut report.frames {
            if frame.error.is_some() {
                continue;
            }
            let placement = Affine::IDENTITY.placed_source(self.canvas, frame.size)?;
            frame.transform = placement.matrix();
            frame.status = RegistrationStatus::Off;
            frame.confidence = 0.0;
            frame.reference = None;
            frame.issue = None;
            frame.covered_pixels = Coverage::measure_partial(canvas, placement, frame.size)?;
        }
        Ok(report)
    }

    /// Move one readable original and recompute its usable crop around the existing maps.
    /// # Errors
    /// Returns a missing source, invalid map, or displacement outside the whole canvas.
    pub fn with_alignment_correction(
        &self,
        correction: AlignmentCorrection,
    ) -> Result<Self, String> {
        let mut adjusted = self.clone();
        let [width, height] = self.canvas;
        let canvas = Bounds::new(0, 0, width, height)?;
        let index = usize::try_from(correction.frame().saturating_sub(1))
            .map_err(|error| error.to_string())?;
        let frame = adjusted
            .frames
            .get_mut(index)
            .ok_or("This render has no frame at that position.")?;
        if frame.error.is_some() || frame.status == RegistrationStatus::Unreadable {
            return Err(
                "Relink or exclude the unreadable frame before adjusting its alignment.".into(),
            );
        }
        let map = correction.apply(Affine::from_matrix(frame.transform)?)?;
        frame.covered_pixels = Coverage::measure_partial(canvas, map, frame.size)?;
        if frame.covered_pixels == Some(0) {
            return Err("The alignment shift moves the frame outside the canvas.".into());
        }
        frame.transform = map.matrix();
        frame.status = RegistrationStatus::Corrected;
        frame.confidence = 0.0;
        frame.issue = None;
        let maps = adjusted
            .frames
            .iter()
            .filter(|frame| frame.error.is_none())
            .map(|frame| Affine::from_matrix(frame.transform).map(|map| (map, frame.size)))
            .collect::<Result<Vec<_>, _>>()?;
        adjusted.crop = overlap_crop(canvas, maps.into_iter())?
            .map(|bounds| [bounds.x(), bounds.y(), bounds.width(), bounds.height()]);
        adjusted.crop_limited = adjusted.crop.is_none();
        Ok(adjusted)
    }
}

impl Alignment {
    /// Restore source geometry without asking the pair estimator to fit it again.
    /// # Errors
    /// Returns an invalid or incomplete map or a different reference canvas.
    pub(in crate::job) fn restore(
        settings: &JobSettings,
        canvas: Bounds,
        source_count: usize,
        report: &StackReview,
    ) -> Result<Self, JobError> {
        let size = [canvas.width(), canvas.height()];
        if report.canvas != size || report.frames.len() != source_count {
            return Err("Saved registration does not match this bracket or canvas.".into());
        }
        let mut maps = Vec::with_capacity(source_count);
        #[cfg(not(target_family = "wasm"))]
        let mut prior = None::<Affine>;
        for frame in &report.frames {
            if frame.error.is_some()
                || frame.status == RegistrationStatus::Unreadable
                || frame.reference.is_some_and(|index| index >= source_count)
                || frame.size.contains(&0)
            {
                return Err("Saved registration has an unavailable source map.".into());
            }
            #[cfg(not(target_family = "wasm"))]
            let common = Affine::IDENTITY
                .placed_source(size, frame.size)?
                .inverse()?
                .compose(Affine::from_matrix(frame.transform)?)?;
            #[cfg(not(target_family = "wasm"))]
            let sequential =
                prior.map_or(Ok(Affine::IDENTITY), |map| common.compose(map.inverse()?))?;
            maps.push(SourceMap::from_cache(
                frame.clone(),
                #[cfg(not(target_family = "wasm"))]
                common.matrix(),
                #[cfg(not(target_family = "wasm"))]
                Some(sequential.matrix()),
            )?);
            #[cfg(not(target_family = "wasm"))]
            {
                prior = Some(common);
            }
        }
        Ok(Self {
            model: model_for(settings.alignment),
            canvas,
            reference: settings.alignment_reference,
            anchor: 0,
            trusted: None,
            max_scale_step: settings.max_scale_step,
            max_precision: settings.max_precision,
            scale_factor: settings.scale_factor,
            region: settings.alignment_region,
            transforms: Vec::with_capacity(source_count),
            frozen: Some(maps),
            correction: None,
            recent: std::collections::VecDeque::new(),
        })
    }

    /// Admit one replay source after comparing its actual raster to the recorded map.
    /// # Errors
    /// Returns a missing or changed source geometry.
    pub(super) fn frozen_source(
        &self,
        index: usize,
        size: [usize; 2],
    ) -> Result<Option<SourceMap>, JobError> {
        let Some(maps) = self.frozen.as_ref() else {
            return Ok(None);
        };
        let map = maps
            .get(index)
            .ok_or("Saved registration is missing a source map.")?;
        if map.size != size {
            return Err(format!(
                "Frame {} has changed dimensions since the saved render.",
                index.saturating_add(1)
            )
            .into());
        }
        Ok(Some(map.clone()))
    }

    /// Resolve a one-based shift against the actual included bracket order.
    pub(super) fn correction_for(&self, index: usize) -> Option<AlignmentCorrection> {
        self.correction
            .filter(|entry| usize::try_from(entry.frame()).ok() == index.checked_add(1))
    }

    /// Apply a user's local adjustment without moving the automatic reference network.
    /// # Errors
    /// Returns an invalid correction map.
    pub(super) fn apply_correction(
        &self,
        index: usize,
        candidate: &mut Candidate,
    ) -> Result<(), String> {
        if let Some(correction) = self.correction_for(index) {
            candidate.common = correction.apply(candidate.common)?;
            candidate.evidence.status = RegistrationStatus::Corrected;
            candidate.evidence.issue = None;
            candidate.evidence.confidence = 0.0;
        }
        Ok(())
    }
}
