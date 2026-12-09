//! Admission of frozen source maps and deliberate corrections.

use crate::job::StackReview;
use crate::registration::{Coverage, mapped_crop};

use super::{
    Affine, Alignment, AlignmentCorrection, Bounds, Candidate, FrameAdmission, JobError,
    JobSettings, RegistrationStatus, ResidentRgb, RgbImage, SourceMap, Transform, model_for,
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
            let placement =
                Transform::affine(Affine::IDENTITY.placed_source(self.canvas, frame.size)?);
            frame.transform = placement.linear_rows();
            frame.projective_transform = None;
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
        let map = correction
            .apply(frame.source_mapping()?)?
            .validate_canvas(canvas)?;
        frame.covered_pixels = Coverage::measure_partial(canvas, map, frame.size)?;
        if frame.covered_pixels == Some(0) {
            return Err("The alignment shift moves the frame outside the canvas.".into());
        }
        frame.transform = map.linear_rows();
        frame.projective_transform = map.perspective_rows();
        frame.status = RegistrationStatus::Corrected;
        frame.confidence = 0.0;
        frame.issue = None;
        let maps = adjusted
            .frames
            .iter()
            .filter(|frame| frame.error.is_none())
            .map(|frame| frame.source_mapping().map(|map| (map, frame.size)))
            .collect::<Result<Vec<_>, _>>()?;
        adjusted.crop = mapped_crop(canvas, maps.into_iter())?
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
        let mut prior = None::<Transform>;
        for frame in &report.frames {
            if frame.error.is_some()
                || frame.status == RegistrationStatus::Unreadable
                || frame.reference.is_some_and(|index| index >= source_count)
                || frame.size.contains(&0)
            {
                return Err("Saved registration has an unavailable source map.".into());
            }
            let original = frame.source_mapping()?.validate_canvas(canvas)?;
            let _inverse = original.inverse()?;
            #[cfg(not(target_family = "wasm"))]
            let common = Transform::affine(Affine::IDENTITY.placed_source(size, frame.size)?)
                .inverse()?
                .compose(original)?;
            #[cfg(not(target_family = "wasm"))]
            let sequential = prior.map_or(Some(Transform::IDENTITY), |map| {
                map.inverse().and_then(|back| common.compose(back)).ok()
            });
            maps.push(SourceMap::from_cache(
                frame.clone(),
                #[cfg(not(target_family = "wasm"))]
                common,
                #[cfg(not(target_family = "wasm"))]
                sequential,
            )?);
            #[cfg(not(target_family = "wasm"))]
            {
                prior = Some(common);
            }
        }
        Ok(Self {
            model: model_for(settings.alignment),
            mode: settings.alignment,
            canvas,
            reference: settings.alignment_reference,
            anchor: 0,
            trusted: None,
            fixed: None,
            nearby: None,
            automatic: false,
            max_scale_step: settings.max_scale_step,
            max_precision: settings.max_precision,
            scale_factor: settings.scale_factor,
            region: settings.alignment_region,
            sampling: settings.alignment_resampling,
            transforms: Vec::with_capacity(source_count),
            frozen: Some(maps),
            correction: None,
        })
    }

    /// Render a reused geometry with the recipe's original sampling rules.
    /// # Errors
    /// Returns a changed source size or a failed resample.
    pub(super) async fn render_recorded(
        &self,
        device: &cubecl::Device,
        image: RgbImage,
        map: &SourceMap,
        admission: &FrameAdmission,
    ) -> Result<(Vec<f32>, Option<ResidentRgb>), JobError> {
        if map.size != [image.width(), image.height()] {
            return Err("A source changed dimensions while its registration was reused.".into());
        }
        let pixels = self
            .render(
                device,
                &image,
                map.original,
                admission.budget,
                map.corrected(),
            )
            .await?;
        Ok((pixels.unwrap_or_else(|| image.into_samples()), None))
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
            candidate.common = correction
                .apply(candidate.common)?
                .validate_canvas(self.canvas)?;
            candidate.evidence.status = RegistrationStatus::Corrected;
            candidate.evidence.issue = None;
            candidate.evidence.confidence = 0.0;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::config::AlignmentMode;
    use crate::job::FrameReview;
    use crate::registration::Resampling;

    use super::{
        Alignment, AlignmentCorrection, Bounds, JobSettings, RegistrationStatus, StackReview,
        Transform,
    };

    /// Adjust projective geometry in canvas coordinates and replay the same sampling contract.
    /// # Errors
    /// Returns a lost projective map, changed reference, or incompatible sampler.
    #[test]
    fn correction_replays_the_full_map_and_recipe_sampler() -> Result<(), String> {
        let dimensions = [32, 24];
        let bounds = Bounds::new(0, 0, 32, 24)?;
        let projective =
            Transform::projective([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.001, -0.0005, 1.0]])?;
        let frame = |map: Transform, status, reference| FrameReview {
            size: dimensions,
            status,
            confidence: 0.0,
            transform: map.linear_rows(),
            projective_transform: map.perspective_rows(),
            error: None,
            reference,
            issue: None,
            covered_pixels: None,
        };
        let review = StackReview {
            canvas: dimensions,
            crop: None,
            frames: vec![
                frame(Transform::IDENTITY, RegistrationStatus::Reference, None),
                frame(projective, RegistrationStatus::Aligned, Some(0)),
            ],
            crop_limited: false,
            resources: None,
            quality: None,
        };
        let corrected =
            review.with_alignment_correction(AlignmentCorrection::new(2, [3.25, -2.0])?)?;
        let [reference, moved] = corrected.frames.as_slice() else {
            return Err("The correction did not retain the bracket.".into());
        };
        let saved = moved.source_mapping()?;
        let [expected_x, expected_y] = projective
            .point(8.75, 10.0)
            .ok_or("Missing original sample.")?;
        let [actual_x, actual_y] = saved.point(12.0, 8.0).ok_or("Missing corrected sample.")?;
        if reference.source_mapping()? != Transform::IDENTITY
            || moved.status != RegistrationStatus::Corrected
            || saved.perspective_rows().is_none()
            || (expected_x - actual_x).hypot(expected_y - actual_y) > 0.000_01
            || corrected.crop.is_none()
        {
            return Err(
                "Correction did not preserve the perspective map in canvas coordinates.".into(),
            );
        }
        for (report, expected, sampling) in [
            (&review, projective, Resampling::Cubic),
            (&corrected, saved, Resampling::Cubic),
            (
                &corrected.without_estimated_alignment()?,
                Transform::IDENTITY,
                Resampling::Bilinear,
            ),
        ] {
            let settings = JobSettings {
                alignment: AlignmentMode::Perspective,
                alignment_resampling: sampling,
                ..JobSettings::default()
            };
            let replay = Alignment::restore(&settings, bounds, 2, report)
                .map_err(|error| error.to_string())?;
            let map = replay
                .frozen_source(1, dimensions)
                .map_err(|error| error.to_string())?
                .ok_or("The saved alignment is missing its corrected map.")?;
            if map.original != expected || replay.sampling != sampling {
                return Err("Replay changed the original map or its sampler.".into());
            }
        }
        Ok(())
    }
}
