//! Bounded reference tracking while originals stream through one at a time.

use std::ops::Range;

use crate::config::{AlignmentCorrection, AlignmentMode, AlignmentReference, JobSettings};
use crate::image_io::{Original, RgbImage};
use crate::registration::{
    Affine, AlignmentIssue, Bounds, Coverage, Frame, Model, ResidentRgb, Thumbnail, fit_pair,
    fit_region, frame_thumbnail, warp_async,
};

use super::{
    Activity, FrameReview, JobControl, JobError, RegistrationStatus, Stage, stream::Frames,
};

mod recovery;
mod replay;

/// Registration metadata shared between a candidate and the applied geometry.
#[derive(Clone, Copy, Debug)]
struct Evidence {
    /// What the fit established.
    status: RegistrationStatus,
    /// Zero-based source used as reference, if there was a fit attempt.
    reference: Option<usize>,
    /// Reason for reverting to original placement.
    issue: Option<AlignmentIssue>,
    /// Accepted fit score, or zero without a measured transform.
    confidence: f32,
}

/// Geometry and fit outcome committed together for one original.
#[derive(Clone, Debug)]
pub(super) struct SourceMap {
    /// Common-canvas map retained for adjacent-step diagnostics.
    #[cfg(not(target_family = "wasm"))]
    pub(super) common: Affine,
    /// Reference-to-source map in the original raster's pixel coordinates.
    pub(super) original: Affine,
    /// Size of the original actually sampled by the warp.
    pub(super) size: [usize; 2],
    /// Map between consecutive frames' applied positions, independent of reference choice.
    #[cfg(not(target_family = "wasm"))]
    pub(super) sequential: Option<Affine>,
    /// Outcome of applying this geometry.
    evidence: Evidence,
    /// Codec or profile failure encountered during preflight.
    error: Option<String>,
    /// Covered pixel count when the applied footprint is partial.
    covered_pixels: Option<usize>,
}

impl SourceMap {
    /// Restore a stored result's exact source map.
    /// # Errors
    /// Returns a nonfinite or invalid cached transform.
    pub(super) fn from_cache(
        frame: FrameReview,
        #[cfg(not(target_family = "wasm"))] common: [[f32; 3]; 2],
        #[cfg(not(target_family = "wasm"))] sequential: Option<[[f32; 3]; 2]>,
    ) -> Result<Self, String> {
        let original = Affine::from_matrix(frame.transform)?;
        let _inverse = original.inverse()?;
        Ok(Self {
            #[cfg(not(target_family = "wasm"))]
            common: Affine::from_matrix(common)?,
            original,
            #[cfg(not(target_family = "wasm"))]
            sequential: sequential.map(Affine::from_matrix).transpose()?,
            size: frame.size,
            evidence: Evidence {
                status: frame.status,
                confidence: frame.confidence,
                reference: frame.reference,
                issue: frame.issue,
            },
            error: frame.error,
            covered_pixels: frame.covered_pixels,
        })
    }

    /// Transfer the evidence for the map that was actually used.
    pub(super) fn report(&self) -> FrameReview {
        FrameReview {
            size: self.size,
            status: self.evidence.status,
            confidence: self.evidence.confidence,
            transform: self.original.matrix(),
            error: self.error.clone(),
            reference: self.evidence.reference,
            issue: self.evidence.issue,
            covered_pixels: self.covered_pixels,
        }
    }
}

/// Source that can serve as a verified reference for later frames.
#[derive(Debug)]
struct Reference {
    /// Index in the original stack order.
    index: usize,
    /// Single compact source proxy in its unwarped coordinates.
    thumbnail: Thumbnail,
    /// Applied coordinates from the anchor to this source.
    common: Affine,
    /// Whether the proxy's resize preserves the source aspect ratio.
    same_aspect: bool,
    /// Bounded original-resolution landmarks retained for automatic verification.
    native: recovery::fine::Landmarks,
}

/// Pair evidence and allocations awaiting a successful warp.
struct Candidate {
    /// Proposed map in the common canvas.
    common: Affine,
    /// Proposed outcome, replaced if the warp fails.
    evidence: Evidence,
    /// Reusable original upload for an unchanged canvas.
    resident: Option<ResidentRgb>,
    /// Reference to promote after applying this fit.
    next: Option<Reference>,
}

impl Candidate {
    /// Begin with original placement and no device ownership.
    const fn original(status: RegistrationStatus) -> Self {
        Self {
            common: Affine::IDENTITY,
            evidence: Evidence {
                status,
                reference: None,
                issue: None,
                confidence: 0.0,
            },
            resident: None,
            next: None,
        }
    }

    /// Restore the original placement while preserving the attempted reference.
    fn fallback(&mut self, reason: AlignmentIssue) {
        self.common = Affine::IDENTITY;
        self.evidence.status = RegistrationStatus::Uncertain;
        self.evidence.issue = Some(reason);
        self.evidence.confidence = 0.0;
        self.next = None;
    }
}

/// Resources available when admitting a fitted frame into fusion.
pub(super) struct FrameAdmission {
    /// Working bytes for the proxy and RGB warp.
    pub(super) budget: usize,
    /// Allow the original upload to pass through for unchanged geometry.
    pub(super) retain_input: bool,
    /// Whether fusion has enough storage for a fitted partial footprint.
    pub(super) allow_partial: bool,
}

/// Input-by-input alignment and compact reference image ownership.
#[derive(Debug)]
pub(super) struct Alignment {
    /// Method chosen by the user or disabled entirely.
    model: Option<Model>,
    /// Fixed first-frame canvas.
    canvas: Bounds,
    /// Whether verified fits replace the reference.
    reference: AlignmentReference,
    /// Index of the fixed anchor.
    anchor: usize,
    /// Latest verified reference.
    trusted: Option<Reference>,
    /// Scale bound from shared user settings.
    max_scale_step: f32,
    /// User preference for denser subpixel scoring.
    max_precision: bool,
    /// Estimation scale selected manually or derived from image dimensions.
    scale_factor: u32,
    /// Optional region with informative registration detail.
    region: Option<[u8; 4]>,
    /// Previously applied maps, indexed by monotonic source order.
    transforms: Vec<SourceMap>,
    /// Source maps supplied by a verified saved render.
    frozen: Option<Vec<SourceMap>>,
    /// Displacement requested for one original before its fit is recorded.
    correction: Option<AlignmentCorrection>,
    /// Nearby sources verified against the fixed automatic anchor.
    recent: std::collections::VecDeque<Reference>,
}

impl Alignment {
    /// Prepare the fixed middle-frame reference, when selected.
    ///
    /// # Errors
    /// Returns cancellation or an unreadable original.
    #[expect(
        clippy::future_not_send,
        reason = "The source decoder and GPU work belong to the job owner"
    )]
    pub(super) async fn new(
        device: &cubecl::Device,
        settings: &JobSettings,
        frames: &mut Frames<impl AsyncFnMut(usize) -> Result<Original, String>>,
        canvas: Bounds,
        scale_factor: u32,
        budget: usize,
        control: &JobControl,
    ) -> Result<Self, JobError> {
        let model = model_for(settings.alignment);
        let reference = settings.alignment_reference;
        if settings.alignment_correction.is_some_and(|correction| {
            usize::try_from(correction.frame()).map_or(true, |frame| frame > frames.count)
        }) {
            return Err("The alignment shift refers to a frame outside this bracket.".into());
        }
        let proxy = recovery::Proxy {
            canvas,
            scale_factor,
            budget,
        };
        let automatic = if reference == AlignmentReference::Auto {
            if let Some(model) = model {
                recovery::anchor(device, frames, proxy, settings, model, control).await?
            } else {
                None
            }
        } else {
            None
        };
        let anchor = match (model, reference) {
            (_, AlignmentReference::Auto) => automatic.as_ref().map_or(0, |entry| entry.index),
            (Some(_), AlignmentReference::Middle) => frames.count / 2,
            (Some(_), AlignmentReference::Frame(frame)) if frame > 0 => {
                let index =
                    usize::try_from(frame.saturating_sub(1)).map_err(|error| error.to_string())?;
                if index >= frames.count {
                    return Err("The reference frame is outside the submitted bracket.".into());
                }
                index
            }
            _ => 0,
        };
        let trusted = if automatic.is_some() || anchor == 0 {
            automatic
        } else {
            control
                .checkpoint_at_async(
                    Stage::Decode,
                    Some(Activity {
                        frame: Some(anchor),
                        slab: None,
                    }),
                )
                .await?;
            let image = (frames.load)(anchor).await?.into_rgb()?;
            control.checkpoint_async(Stage::Register).await?;
            make_proxy(device, &image, canvas, scale_factor, budget, false)
                .await
                .ok()
                .map(|(thumbnail, _)| Reference {
                    index: anchor,
                    thumbnail,
                    common: Affine::IDENTITY,
                    same_aspect: matches_canvas_aspect(canvas, &image),
                    native: recovery::fine::Landmarks::default(),
                })
        };
        Ok(Self {
            model,
            canvas,
            reference,
            anchor,
            trusted,
            max_scale_step: settings.max_scale_step,
            max_precision: settings.max_precision,
            scale_factor,
            region: settings.alignment_region,
            transforms: Vec::with_capacity(frames.count),
            frozen: None,
            correction: settings.alignment_correction,
            recent: std::collections::VecDeque::new(),
        })
    }

    /// Record an unregistered original which already shares the working grid.
    /// # Errors
    /// Returns an error if the job requested source maps out of order.
    pub(super) fn record_identity(
        &mut self,
        index: usize,
        size: [usize; 2],
    ) -> Result<bool, JobError> {
        if self.model.is_some()
            || self.correction_for(index).is_some()
            || size != [self.canvas.width(), self.canvas.height()]
        {
            return Ok(false);
        }
        if let Some(map) = self.transforms.get(index) {
            return Ok(map.original == Affine::IDENTITY);
        }
        if index != self.transforms.len() {
            return Err("registration inputs were not presented in order".into());
        }
        if let Some(map) = self.frozen_source(index, size)? {
            if map.original != Affine::IDENTITY || map.evidence.status != RegistrationStatus::Off {
                return Ok(false);
            }
            self.transforms.push(map);
            return Ok(true);
        }
        self.record(
            Candidate::original(RegistrationStatus::Off),
            Affine::IDENTITY,
            size,
            None,
        );
        Ok(true)
    }

    /// Apply and record each fit, keeping the original when registration fails.
    ///
    /// # Errors
    /// Returns cancellation, invalid source geometry, or inability to place the original.
    #[expect(
        clippy::future_not_send,
        reason = "The decoded source and any resident upload stay on the calling stream"
    )]
    pub(super) async fn normalize(
        &mut self,
        device: &cubecl::Device,
        index: usize,
        image: RgbImage,
        control: &JobControl,
        admission: FrameAdmission,
    ) -> Result<(Vec<f32>, Option<ResidentRgb>), JobError> {
        let stage = if self.model.is_some() {
            Stage::Register
        } else {
            Stage::Decode
        };
        control.checkpoint_async(stage).await?;
        let matching_canvas =
            [image.width(), image.height()] == [self.canvas.width(), self.canvas.height()];
        let size = [image.width(), image.height()];
        if let Some(previous) = self.transforms.get(index) {
            // Slab overlaps reuse the first pass's geometry and outcome.
            if previous.size != size {
                return Err("An input changed dimensions during stacking.".into());
            }
            let pixels = self
                .render(
                    device,
                    &image,
                    previous.original,
                    admission.budget,
                    previous.corrected(),
                )
                .await?;
            return Ok((pixels.unwrap_or_else(|| image.into_samples()), None));
        }
        if index != self.transforms.len() {
            return Err("registration inputs were not presented in order".into());
        }
        if let Some(map) = self.frozen_source(index, size)? {
            let pixels = self
                .render(
                    device,
                    &image,
                    map.original,
                    admission.budget,
                    map.corrected(),
                )
                .await?;
            self.transforms.push(map);
            return Ok((pixels.unwrap_or_else(|| image.into_samples()), None));
        }
        let mut candidate = self
            .estimate(
                device,
                index,
                &image,
                admission.budget,
                control,
                admission.retain_input && matching_canvas,
            )
            .await?;
        self.apply_correction(index, &mut candidate)?;
        let mut original = self.original_map(candidate.common, &image)?;
        let corrected = candidate.evidence.status == RegistrationStatus::Corrected;
        if corrected && Coverage::measure_partial(self.canvas, original, size)? == Some(0) {
            return Err("The alignment shift moves the frame outside the canvas.".into());
        }
        if !admission.allow_partial
            && candidate.common != Affine::IDENTITY
            && !Coverage::fully_covers(self.canvas, original, [image.width(), image.height()])?
        {
            if corrected {
                return Err("The working memory budget cannot blend the shifted frame.".into());
            }
            candidate.fallback(AlignmentIssue::CoverageUnavailable);
            original = self.original_map(candidate.common, &image)?;
        }
        if original != Affine::IDENTITY {
            drop(candidate.resident.take());
        }
        control.checkpoint_async(stage).await?;
        let pixels = match self
            .render(device, &image, original, admission.budget, corrected)
            .await
        {
            Ok(pixels) => pixels,
            Err(error) if !corrected && candidate.common != Affine::IDENTITY => {
                candidate.fallback(AlignmentIssue::WarpUnavailable);
                original = self.original_map(candidate.common, &image)?;
                control.checkpoint_async(stage).await?;
                self.render(device, &image, original, admission.budget, false)
                    .await
                    .map_err(|_| error)?
            }
            Err(error) => return Err(error.into()),
        };
        let resident = candidate.resident.take();
        self.record(candidate, original, size, None);
        Ok((pixels.unwrap_or_else(|| image.into_samples()), resident))
    }

    /// Render the map used for fusion, returning no buffer for a direct original.
    /// # Errors
    /// Returns an unrenderable map or device allocation error.
    async fn render(
        &self,
        device: &cubecl::Device,
        image: &RgbImage,
        original: Affine,
        budget: usize,
        corrected: bool,
    ) -> Result<Option<Vec<f32>>, String> {
        if original == Affine::IDENTITY
            && [image.width(), image.height()] == [self.canvas.width(), self.canvas.height()]
        {
            return Ok(None);
        }
        if self.model.is_some() || corrected || !matches_canvas_aspect(self.canvas, image) {
            warp_async(device, frame(image)?, original, self.canvas, budget)
                .await
                .map(Some)
        } else {
            crate::fusion::resize_async(
                device,
                [image.width(), image.height()],
                [self.canvas.width(), self.canvas.height()],
                image.samples(),
                budget,
            )
            .await
            .map(Some)
        }
    }

    /// Retain a preflight fit without rendering or fusing full-resolution pixels.
    /// # Errors
    /// Returns invalid geometry, ordering, or cancellation.
    #[expect(
        clippy::future_not_send,
        reason = "Preflight shares the stack owner's registration device"
    )]
    pub(super) async fn check(
        &mut self,
        device: &cubecl::Device,
        index: usize,
        image: Result<&RgbImage, String>,
        budget: usize,
        control: &JobControl,
    ) -> Result<(), JobError> {
        if index != self.transforms.len() {
            return Err("registration inputs were not presented in order".into());
        }
        match image {
            Ok(image) => {
                let size = [image.width(), image.height()];
                if let Some(map) = self.frozen_source(index, size)? {
                    self.transforms.push(map);
                    return Ok(());
                }
                let mut candidate = self
                    .estimate(device, index, image, budget, control, false)
                    .await?;
                self.apply_correction(index, &mut candidate)?;
                let original = self.original_map(candidate.common, image)?;
                let covered_pixels = Coverage::measure_partial(self.canvas, original, size)?;
                self.record(candidate, original, size, None);
                if let Some(map) = self.transforms.last_mut() {
                    map.covered_pixels = covered_pixels;
                }
            }
            Err(error) if self.frozen.is_some() => return Err(error.into()),
            Err(error) => self.record(
                Candidate::original(RegistrationStatus::Unreadable),
                Affine::IDENTITY,
                [0, 0],
                Some(error),
            ),
        }
        Ok(())
    }

    /// Fetch the most recent source map for the selected review preview.
    pub(super) fn last_transform(&self) -> Option<Affine> {
        self.transforms.last().map(|map| map.original)
    }

    /// Read the finding from the committed map without decoding or fitting again.
    pub(super) fn frame_needs_attention(&self, index: usize) -> bool {
        self.transforms.get(index).is_some_and(|map| {
            map.report()
                .needs_attention([self.canvas.width(), self.canvas.height()])
        })
    }

    /// Whether this source has geometry fit for a bounded motion comparison.
    pub(super) fn motion_comparable(&self, index: usize) -> bool {
        self.transforms.get(index).is_some_and(|map| {
            !matches!(
                map.evidence.status,
                RegistrationStatus::Uncertain | RegistrationStatus::Unreadable
            )
        })
    }

    /// Prepare a fit without changing the trusted reference until it is applied.
    ///
    /// # Errors
    /// Returns cancellation before starting the estimator.
    #[expect(
        clippy::future_not_send,
        reason = "The resident registration input stays on the calling stream"
    )]
    async fn estimate(
        &self,
        device: &cubecl::Device,
        index: usize,
        image: &RgbImage,
        budget: usize,
        control: &JobControl,
        retain_input: bool,
    ) -> Result<Candidate, JobError> {
        let Some(model) = self.model else {
            return Ok(Candidate::original(RegistrationStatus::Off));
        };
        if index == self.anchor {
            return Ok(self
                .anchor_candidate(device, image, budget, retain_input)
                .await);
        }
        let mut candidate = Candidate::original(RegistrationStatus::Stationary);
        candidate.evidence.reference = Some(
            self.trusted
                .as_ref()
                .map_or(self.anchor, |reference| reference.index),
        );
        let Some(reference) = self.trusted.as_ref() else {
            candidate.fallback(AlignmentIssue::ReferenceUnavailable);
            return Ok(candidate);
        };
        if !reference.same_aspect || !matches_canvas_aspect(self.canvas, image) {
            candidate.fallback(AlignmentIssue::DifferentFraming);
            return Ok(candidate);
        }
        let Ok((source, resident)) = make_proxy(
            device,
            image,
            self.canvas,
            self.scale_factor,
            budget,
            retain_input,
        )
        .await
        else {
            candidate.fallback(AlignmentIssue::FitUnavailable);
            return Ok(candidate);
        };
        candidate.resident = resident;
        control.checkpoint_async(Stage::Register).await?;
        if self.reference == AlignmentReference::Auto {
            self.estimate_automatic(
                device,
                index,
                (source, image),
                model,
                &mut candidate,
                control,
            )
            .await?;
            return Ok(candidate);
        }
        let fit = if let Some(region) = self.region {
            fit_region(
                device,
                &reference.thumbnail,
                &source,
                model,
                self.max_scale_step,
                self.max_precision,
                region,
            )
            .await
        } else {
            fit_pair(
                device,
                &reference.thumbnail,
                &source,
                model,
                self.max_scale_step,
                self.max_precision,
            )
            .await
        };
        let Ok(fit) = fit else {
            candidate.fallback(AlignmentIssue::FitUnavailable);
            return Ok(candidate);
        };
        if let Some(reason) = fit.issue {
            candidate.fallback(reason);
            return Ok(candidate);
        }
        let Ok(common) = fit.estimate.transform.compose(reference.common) else {
            candidate.fallback(AlignmentIssue::MotionLimit);
            return Ok(candidate);
        };
        candidate.common = common;
        if fit.estimate.transform != Affine::IDENTITY {
            candidate.evidence.status = RegistrationStatus::Aligned;
            candidate.evidence.confidence = fit.estimate.confidence;
        }
        if self.reference == AlignmentReference::Previous {
            candidate.next = Some(Reference {
                index,
                thumbnail: source,
                common,
                same_aspect: true,
                native: recovery::fine::Landmarks::default(),
            });
        }
        Ok(candidate)
    }

    /// Record original placement and prepare the first-frame reference when needed.
    #[expect(
        clippy::future_not_send,
        reason = "The optional original upload remains on its compute stream"
    )]
    async fn anchor_candidate(
        &self,
        device: &cubecl::Device,
        image: &RgbImage,
        budget: usize,
        retain_input: bool,
    ) -> Candidate {
        let mut anchor = Candidate::original(RegistrationStatus::Reference);
        if self.trusted.is_none()
            && let Ok((thumbnail, resident)) = make_proxy(
                device,
                image,
                self.canvas,
                self.scale_factor,
                budget,
                retain_input,
            )
            .await
        {
            anchor.next = Some(Reference {
                index: self.anchor,
                thumbnail,
                common: Affine::IDENTITY,
                same_aspect: true,
                native: recovery::fine::Landmarks::default(),
            });
            anchor.resident = resident;
        }
        anchor
    }

    /// Lift common coordinates into the actual original raster.
    /// # Errors
    /// Returns invalid raster dimensions or nonfinite geometry.
    fn original_map(&self, common: Affine, image: &RgbImage) -> Result<Affine, String> {
        common.placed_source(
            [self.canvas.width(), self.canvas.height()],
            [image.width(), image.height()],
        )
    }

    /// Reuse each original's applied geometry for its individual or slab mask.
    /// # Errors
    /// Returns missing maps or invalid coverage geometry.
    pub(super) fn coverage(&self, frames: Range<usize>) -> Result<Coverage, String> {
        let maps = self
            .transforms
            .get(frames)
            .ok_or("missing applied source geometry")?;
        Coverage::union(self.canvas, maps.iter().map(|map| (map.original, map.size)))
    }

    /// Build one source mask and retain its measured coverage with the result.
    /// # Errors
    /// Returns missing maps or invalid coverage geometry.
    pub(super) fn coverage_for_frame(&mut self, index: usize) -> Result<Coverage, String> {
        let map = self
            .transforms
            .get_mut(index)
            .ok_or("missing applied source geometry")?;
        let coverage = Coverage::union(self.canvas, [(map.original, map.size)])?;
        map.covered_pixels = coverage.partial_count();
        Ok(coverage)
    }

    /// Commit only the geometry and outcome used by fusion.
    fn record(
        &mut self,
        candidate: Candidate,
        original: Affine,
        size: [usize; 2],
        error: Option<String>,
    ) {
        #[cfg(not(target_family = "wasm"))]
        let sequential = self
            .transforms
            .last()
            .map_or(Some(Affine::IDENTITY), |previous| {
                previous
                    .common
                    .inverse()
                    .and_then(|back| candidate.common.compose(back))
                    .ok()
            });
        self.transforms.push(SourceMap {
            #[cfg(not(target_family = "wasm"))]
            common: candidate.common,
            original,
            size,
            #[cfg(not(target_family = "wasm"))]
            sequential,
            evidence: candidate.evidence,
            error,
            covered_pixels: None,
        });
        if let Some(reference) = candidate.next {
            if self.reference == AlignmentReference::Auto && self.trusted.is_some() {
                const RECENT_REFERENCES: usize = 2;
                if self.recent.len() == RECENT_REFERENCES {
                    drop(self.recent.pop_back());
                }
                self.recent.push_front(reference);
            } else {
                self.trusted = Some(reference);
            }
        }
    }

    /// Release the reference and take the evidence recorded for the result.
    pub(super) fn into_transforms(self) -> Vec<SourceMap> {
        self.transforms
    }
}

/// Translate a configured alignment mode into its numerical degrees of freedom.
const fn model_for(mode: AlignmentMode) -> Option<Model> {
    match mode {
        AlignmentMode::Off => None,
        AlignmentMode::Translation => Some(Model::Translation),
        AlignmentMode::Euclidean => Some(Model::Euclidean),
        AlignmentMode::Similarity => Some(Model::Similarity),
        AlignmentMode::Affine => Some(Model::Affine),
        AlignmentMode::Breathing => Some(Model::Breathing),
    }
}

/// The registration proxy preserves shape when both axes have the same scale.
fn matches_canvas_aspect(canvas: Bounds, image: &RgbImage) -> bool {
    image.width().saturating_mul(canvas.height()) == image.height().saturating_mul(canvas.width())
}

/// Create a thumbnail at the common reference scale, without retaining a full frame.
///
/// # Errors
///
/// Returns checked geometry or registration resource errors.
#[expect(
    clippy::future_not_send,
    reason = "The proxy may carry a resident upload owned by the caller"
)]
async fn make_proxy(
    device: &cubecl::Device,
    image: &RgbImage,
    canvas: Bounds,
    factor: u32,
    budget: usize,
    retain_input: bool,
) -> Result<(Thumbnail, Option<ResidentRgb>), String> {
    frame_thumbnail(
        device,
        frame(image)?,
        [canvas.width(), canvas.height()],
        factor,
        budget,
        retain_input,
    )
    .await
}

/// Borrow RGB for the registration package's checked entry point.
///
/// # Errors
///
/// Returns a dimension/count validation error.
fn frame(image: &RgbImage) -> Result<Frame<'_>, String> {
    Frame::new(image.width(), image.height(), image.samples())
}
