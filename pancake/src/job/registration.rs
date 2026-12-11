//! Bounded reference tracking while originals stream through one at a time.

use std::ops::Range;
use std::sync::Arc;

use crate::config::{AlignmentCorrection, AlignmentMode, AlignmentReference, JobSettings};
use crate::image_io::{Original, RgbImage};
use crate::registration::{
    Affine, AlignmentIssue, Bounds, Coverage, FineDetail, Frame, Model, Resampling, ResidentRgb,
    Thumbnail, Transform, fit_perspective, fit_preferred_models, fit_supported, frame_thumbnail,
    prefer_reference_map, warp_resident, warp_with_sampling,
};

use super::{
    Activity, FrameFinding, FrameReview, JobControl, JobError, RegistrationStatus, Stage,
    stream::{Frames, StagedOriginals},
};

mod replay;

/// Only a short interruption can use established placement from adjacent captures.
const NEARBY_FRAMES: usize = 8;

/// Registration metadata shared between a candidate and the applied geometry.
#[derive(Clone, Copy, Debug)]
struct Evidence {
    /// What the fit established.
    status: RegistrationStatus,
    /// Zero-based source used as reference, if there was a fit attempt.
    reference: Option<usize>,
    /// Reason the source used a fallback placement.
    issue: Option<AlignmentIssue>,
    /// Accepted fit score, or zero without a measured transform.
    confidence: f32,
}

/// Geometry and fit outcome committed together for one original.
#[derive(Clone, Debug)]
pub(super) struct SourceMap {
    /// Common-canvas map retained for adjacent-step diagnostics.
    #[cfg(not(target_family = "wasm"))]
    pub(super) common: Transform,
    /// Reference-to-source map in the original raster's pixel coordinates.
    pub(super) original: Transform,
    /// Size of the original actually sampled by the warp.
    pub(super) size: [usize; 2],
    /// Map between consecutive frames' applied positions, independent of reference choice.
    #[cfg(not(target_family = "wasm"))]
    pub(super) sequential: Option<Transform>,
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
        #[cfg(not(target_family = "wasm"))] common: Transform,
        #[cfg(not(target_family = "wasm"))] sequential: Option<Transform>,
    ) -> Result<Self, String> {
        let original = frame.source_mapping()?;
        let _inverse = original.inverse()?;
        Ok(Self {
            #[cfg(not(target_family = "wasm"))]
            common,
            original,
            #[cfg(not(target_family = "wasm"))]
            sequential,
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
            transform: self.original.linear_rows(),
            projective_transform: self.original.perspective_rows(),
            error: self.error.clone(),
            reference: self.evidence.reference,
            issue: self.evidence.issue,
            covered_pixels: self.covered_pixels,
        }
    }
}

/// Source that can serve as a verified reference for later frames.
#[derive(Clone, Debug)]
struct Reference {
    /// Index in the original stack order.
    index: usize,
    /// Single compact source proxy in its unwarped coordinates.
    thumbnail: Arc<Thumbnail>,
    /// Native detail that can verify and refine a fit beyond the proxy lattice.
    detail: Option<Arc<FineDetail>>,
    /// Applied coordinates from the anchor to this source.
    common: Transform,
    /// Whether the proxy's resize preserves the source aspect ratio.
    same_aspect: bool,
}

/// Evidence from one reference, projected into the common canvas.
#[derive(Clone, Copy, Debug)]
struct Link {
    /// Applied map if this evidence is selected.
    map: Transform,
    /// Verified pair score.
    confidence: f32,
    /// Original that supplied the link.
    reference: usize,
}

/// Pair evidence and allocations awaiting a successful warp.
struct Candidate {
    /// Proposed map in the common canvas.
    common: Transform,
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
            common: Transform::IDENTITY,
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
        self.common = Transform::IDENTITY;
        self.evidence.status = RegistrationStatus::Uncertain;
        self.evidence.issue = Some(reason);
        self.evidence.confidence = 0.0;
        self.next = None;
    }

    /// Keep a nearby verified placement across a short gap without promoting it as a fit.
    fn hold_placement(&mut self, index: usize, reference: usize, map: Transform) {
        let gap = index.checked_sub(reference);
        if self.evidence.status == RegistrationStatus::Uncertain
            && gap.is_some_and(|gap| (1..=NEARBY_FRAMES).contains(&gap))
            && map != Transform::IDENTITY
        {
            self.common = map;
            self.evidence.status = RegistrationStatus::Provisional;
            self.evidence.reference = Some(reference);
        }
    }
}

/// Resources available when admitting a fitted frame into fusion.
pub(super) struct FrameAdmission<'a> {
    /// Working bytes for the proxy and RGB warp.
    pub(super) budget: usize,
    /// Allow the original upload to pass through for unchanged geometry.
    pub(super) retain_input: bool,
    /// Allow fusion to consume the resident result of a cubic warp.
    pub(super) warp_resident: bool,
    /// Whether fusion has enough storage for a fitted partial footprint.
    pub(super) allow_partial: bool,
    /// Advisory sample positions when fusion can consume RGB on the device.
    pub(super) readback: Option<&'a [u32]>,
}

/// Host access to a normalized source and its optional retained device raster.
pub(super) enum NormalizedFrame {
    /// Full host raster and a reusable upload when available.
    Full(Vec<f32>, Option<ResidentRgb>),
    /// Packed advisory pixels in plan order and the full raster on the device.
    Sampled(Vec<f32>, ResidentRgb),
}

impl From<(Vec<f32>, Option<ResidentRgb>)> for NormalizedFrame {
    fn from((pixels, resident): (Vec<f32>, Option<ResidentRgb>)) -> Self {
        Self::Full(pixels, resident)
    }
}

/// Input-by-input alignment and compact reference image ownership.
#[derive(Debug)]
pub(super) struct Alignment {
    /// Whether to estimate registration for each source.
    enabled: bool,
    /// Fixed first-frame canvas.
    canvas: Bounds,
    /// Index of the fixed anchor.
    anchor: usize,
    /// Latest verified reference.
    trusted: Option<Reference>,
    /// Fixed anchor kept while nearby references advance.
    fixed: Option<Reference>,
    /// One additional nearby fit available to bridge a failed link.
    nearby: Option<Reference>,
    /// Estimation scale selected manually or derived from image dimensions.
    scale_factor: u32,
    /// Optional region with informative registration detail.
    region: Option<[u8; 4]>,
    /// Try a short, independently checked affine fit for Parfait.
    local_affine: bool,
    /// Resampler frozen with this recipe.
    sampling: Resampling,
    /// Previously applied maps, indexed by monotonic source order.
    transforms: Vec<SourceMap>,
    /// Maps supplied by a verified saved render, before their sources are admitted.
    frozen: Option<Vec<SourceMap>>,
    /// Displacement requested for one original before its fit is recorded.
    correction: Option<AlignmentCorrection>,
}

impl Alignment {
    /// Prepare the reference with the original already decoded for the canvas, when available.
    /// # Errors
    /// Returns cancellation or an unreadable original.
    #[expect(
        clippy::future_not_send,
        reason = "Reference selection uses the job owner's source loader"
    )]
    pub(super) async fn prepare(
        device: &cubecl::Device,
        settings: &JobSettings,
        (frames, first, staged): (
            &mut Frames<impl AsyncFnMut(usize) -> Result<Original, String>>,
            Option<&RgbImage>,
            &mut StagedOriginals,
        ),
        canvas: Bounds,
        scale_factor: u32,
        budget: usize,
        control: &JobControl,
    ) -> Result<Self, JobError> {
        let enabled = settings.alignment == AlignmentMode::Auto;
        if settings.alignment_correction.is_some_and(|correction| {
            usize::try_from(correction.frame()).map_or(true, |frame| frame > frames.count)
        }) {
            return Err("The alignment shift refers to a frame outside this bracket.".into());
        }
        let reference = settings.alignment_reference;
        let selected = if enabled && reference == AlignmentReference::Auto {
            select_anchor(
                device,
                (frames, first, &mut *staged),
                canvas,
                scale_factor,
                budget,
                control,
            )
            .await?
        } else {
            None
        };
        let anchor = match (enabled, reference) {
            (true, AlignmentReference::Middle) => frames.count / 2,
            (true, AlignmentReference::Frame(frame)) if frame > 0 => {
                let index =
                    usize::try_from(frame.saturating_sub(1)).map_err(|error| error.to_string())?;
                if index >= frames.count {
                    return Err("The reference frame is outside the submitted bracket.".into());
                }
                index
            }
            _ => selected.as_ref().map_or(0, |reference| reference.index),
        };
        let trusted = if selected.is_some() || anchor == 0 {
            selected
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
            let image = (frames.load)(anchor)
                .await
                .and_then(Original::into_rgb)
                .map_err(|message| JobError::Unreadable {
                    frame: anchor,
                    message,
                })?;
            control.checkpoint_async(Stage::Register).await?;
            let reference = make_proxy(device, &image, canvas, scale_factor, budget, false)
                .await
                .ok()
                .map(|(thumbnail, _)| Reference {
                    index: anchor,
                    thumbnail: Arc::new(thumbnail),
                    detail: native_detail(canvas, &image, settings.alignment_resampling),
                    common: Transform::IDENTITY,
                    same_aspect: matches_canvas_aspect(canvas, &image),
                });
            staged.retain(anchor, image);
            reference
        };
        Ok(Self {
            enabled,
            canvas,
            anchor,
            fixed: trusted.clone(),
            trusted,
            nearby: None,
            scale_factor,
            region: settings.alignment_region,
            local_affine: settings.method == crate::config::Method::Parfait
                && settings.alignment_resampling == Resampling::Cubic,
            sampling: settings.alignment_resampling,
            transforms: Vec::with_capacity(frames.count),
            frozen: None,
            correction: settings.alignment_correction,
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
        if self.enabled
            || self.correction_for(index).is_some()
            || size != [self.canvas.width(), self.canvas.height()]
        {
            return Ok(false);
        }
        if let Some(map) = self.transforms.get(index) {
            return Ok(map.original == Transform::IDENTITY);
        }
        if index != self.transforms.len() {
            return Err("registration inputs were not presented in order".into());
        }
        if let Some(map) = self.frozen_source(index, size)? {
            if map.original != Transform::IDENTITY || map.evidence.status != RegistrationStatus::Off
            {
                return Ok(false);
            }
            self.transforms.push(map);
            return Ok(true);
        }
        self.record(
            Candidate::original(RegistrationStatus::Off),
            Transform::IDENTITY,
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
        admission: FrameAdmission<'_>,
    ) -> Result<NormalizedFrame, JobError> {
        let stage = if self.enabled || self.correction_for(index).is_some() || self.frozen.is_some()
        {
            Stage::Register
        } else {
            Stage::Decode
        };
        control.checkpoint_async(stage).await?;
        let size = [image.width(), image.height()];
        let matching_canvas = size == [self.canvas.width(), self.canvas.height()];
        if let Some(previous) = self.transforms.get(index) {
            // Slab overlaps reuse the first pass's geometry and outcome.
            return self
                .render_recorded(device, image, previous, &admission)
                .await
                .map(NormalizedFrame::from);
        }
        if index != self.transforms.len() {
            return Err("registration inputs were not presented in order".into());
        }
        if let Some(map) = self.frozen_source(index, size)? {
            let rendered = self
                .render_recorded(device, image, &map, &admission)
                .await?;
            self.transforms.push(map);
            return Ok(rendered.into());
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
            && candidate.common != Transform::IDENTITY
            && !Coverage::fully_covers(self.canvas, original, size)?
        {
            if corrected {
                return Err("The working memory budget cannot blend the shifted frame.".into());
            }
            candidate.fallback(AlignmentIssue::CoverageUnavailable);
            original = self.original_map(candidate.common, &image)?;
        }
        let reuse_resident_warp = admission.warp_resident && self.sampling == Resampling::Cubic;
        if original != Transform::IDENTITY && !reuse_resident_warp {
            drop(candidate.resident.take());
        }
        control.checkpoint_async(stage).await?;
        if original != Transform::IDENTITY
            && let Some(reusable) = candidate.resident.take()
            && let Ok(Some((pixels, resident))) = warp_resident(
                device,
                frame(&image)?,
                original,
                self.canvas,
                admission.budget,
                reusable,
                admission.readback,
            )
            .await
        {
            self.record(candidate, original, size, None);
            return Ok(if admission.readback.is_some() {
                NormalizedFrame::Sampled(pixels, resident)
            } else {
                NormalizedFrame::Full(pixels, Some(resident))
            });
        }
        let pixels = match self
            .render(device, &image, original, admission.budget, corrected)
            .await
        {
            Ok(pixels) => pixels,
            Err(error) if !corrected && candidate.common != Transform::IDENTITY => {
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
        Ok(NormalizedFrame::Full(
            pixels.unwrap_or_else(|| image.into_samples()),
            resident,
        ))
    }

    /// Render the map used for fusion, returning no buffer for a direct original.
    /// # Errors
    /// Returns an unrenderable map or device allocation error.
    async fn render(
        &self,
        device: &cubecl::Device,
        image: &RgbImage,
        original: Transform,
        budget: usize,
        corrected: bool,
    ) -> Result<Option<Vec<f32>>, String> {
        if original == Transform::IDENTITY
            && [image.width(), image.height()] == [self.canvas.width(), self.canvas.height()]
        {
            return Ok(None);
        }
        if self.enabled || corrected || !matches_canvas_aspect(self.canvas, image) {
            warp_with_sampling(
                device,
                frame(image)?,
                original,
                self.canvas,
                budget,
                self.sampling,
            )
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
                if covered_pixels == Some(0)
                    && candidate.evidence.status == RegistrationStatus::Corrected
                {
                    return Err("The alignment shift moves the frame outside the canvas.".into());
                }
                self.record(candidate, original, size, None);
                if let Some(map) = self.transforms.last_mut() {
                    map.covered_pixels = covered_pixels;
                }
            }
            Err(error) if self.frozen.is_some() => return Err(error.into()),
            Err(error) => self.record(
                Candidate::original(RegistrationStatus::Unreadable),
                Transform::IDENTITY,
                [0, 0],
                Some(error),
            ),
        }
        Ok(())
    }

    /// Fetch the most recent source map for the selected review preview.
    pub(super) fn last_transform(&self) -> Option<Transform> {
        self.transforms.last().map(|map| map.original)
    }

    /// Read the finding from the committed map without decoding or fitting again.
    pub(super) fn frame_finding(&self, index: usize) -> Option<FrameFinding> {
        let map = self.transforms.get(index)?;
        let canvas = [self.canvas.width(), self.canvas.height()];
        let report = map.report();
        report.needs_attention(canvas).then_some(FrameFinding {
            frame: index,
            issue: report.fallback_issue(),
            status: report.status,
            mixed_size: report.size != canvas,
            unreadable: report.error.is_some(),
        })
    }

    /// Whether the applied map provides credible coordinates for motion comparison.
    pub(super) fn motion_comparable(&self, index: usize) -> bool {
        self.transforms.get(index).is_some_and(|map| {
            !matches!(
                map.evidence.status,
                RegistrationStatus::Uncertain
                    | RegistrationStatus::Provisional
                    | RegistrationStatus::Unreadable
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
        if !self.enabled {
            return Ok(Candidate::original(RegistrationStatus::Off));
        }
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
        if self.trusted.is_none() {
            candidate.fallback(AlignmentIssue::ReferenceUnavailable);
            return Ok(candidate);
        }
        let same_aspect = matches_canvas_aspect(self.canvas, image);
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
        let (common, confidence, used) = match self
            .resolve_links(device, index, (&source, image), control)
            .await?
        {
            Ok(fit) => fit,
            Err(issue) => {
                candidate.fallback(issue);
                if same_aspect
                    && let Some(reference) = &self.trusted
                    && reference.same_aspect
                {
                    candidate.hold_placement(index, reference.index, reference.common);
                }
                return Ok(candidate);
            }
        };
        candidate.common = common;
        candidate.evidence.reference = Some(used);
        if common != Transform::IDENTITY {
            candidate.evidence.status = RegistrationStatus::Aligned;
            candidate.evidence.confidence = confidence;
        }
        candidate.next = Some(Reference {
            index,
            thumbnail: Arc::new(source),
            detail: native_detail(self.canvas, image, self.sampling),
            common,
            same_aspect,
        });
        Ok(candidate)
    }

    /// Compare fixed and nearby links before retaining an anchor-space map.
    /// # Errors
    /// Returns cancellation or a classified failure of the available paths.
    #[cfg_attr(
        target_family = "wasm",
        expect(
            clippy::future_not_send,
            reason = "The browser job-control token belongs to this worker"
        )
    )]
    async fn resolve_links(
        &self,
        device: &cubecl::Device,
        index: usize,
        (source, image): (&Thumbnail, &RgbImage),
        control: &JobControl,
    ) -> Result<Result<(Transform, f32, usize), AlignmentIssue>, JobError> {
        let Some(trusted) = self.trusted.as_ref() else {
            return Ok(Err(AlignmentIssue::ReferenceUnavailable));
        };
        let same_aspect = matches_canvas_aspect(self.canvas, image);
        let alternatives = [Some(trusted), self.fixed.as_ref(), self.nearby.as_ref()];
        let mut fits = Vec::with_capacity(alternatives.len());
        let mut issue = AlignmentIssue::FitUnavailable;
        let mut attempted = Vec::with_capacity(alternatives.len());
        for reference in alternatives.into_iter().flatten() {
            if attempted.contains(&reference.index) {
                continue;
            }
            attempted.push(reference.index);
            control.checkpoint_async(Stage::Register).await?;
            let members = (reference.thumbnail.as_ref(), source);
            let fit = self
                .measure(device, members, !reference.same_aspect || !same_aspect)
                .await;
            let (common, confidence) = match fit.and_then(|(map, score)| {
                let map = if self.region.is_none() && self.sampling == Resampling::Cubic {
                    reference
                        .detail
                        .as_ref()
                        .and_then(|detail| detail.refine(frame(image).ok()?, self.canvas, map))
                        .unwrap_or(map)
                } else {
                    map
                };
                map.compose(reference.common)
                    .and_then(|map| map.validate_canvas(self.canvas))
                    .map(|map| (map, score))
                    .map_err(|_| AlignmentIssue::MotionLimit)
            }) {
                Ok(fit) => fit,
                Err(reason) => {
                    if reference.index == trusted.index {
                        issue = reason;
                    }
                    continue;
                }
            };
            let link = Link {
                map: common,
                confidence,
                reference: reference.index,
            };
            fits.push(link);
            if (fits.len() == 1 && reference.index == self.anchor)
                || (fits.len() >= 2
                    && select_link(self.canvas, self.anchor, index, &fits, issue).is_ok())
            {
                break;
            }
        }
        let selected = select_link(self.canvas, self.anchor, index, &fits, issue);
        let selected = if self.region.is_none()
            && selected.is_ok_and(|link| link.confidence == 0.0)
            && let [first, second, ..] = fits.as_slice()
            && let Some(anchor) = self.anchor_over_stationary(index, [*first, *second])
        {
            Ok(anchor)
        } else {
            selected.or_else(|issue| {
                if issue == AlignmentIssue::ReferenceConflict
                    && let [first, second, ..] = fits.as_slice()
                {
                    return self
                        .prefer_conflicting_link(index, source, [*first, *second])
                        .ok_or(issue);
                }
                Err(issue)
            })
        };
        Ok(selected.map(|link| (link.map, link.confidence, link.reference)))
    }

    /// Compare conflicting fits on the same measured detail from a verified reference.
    fn prefer_conflicting_link(
        &self,
        index: usize,
        source: &Thumbnail,
        links: [Link; 2],
    ) -> Option<Link> {
        let [first, second] = links;
        if maps_agree(self.canvas, first.map, second.map) {
            return None;
        }
        if self.region.is_none() {
            let anchor = self.fixed.as_ref()?;
            let maps = [first.map, second.map];
            prefer_reference_map(&anchor.thumbnail, source, maps)
                .and_then(|choice| links.get(choice).copied())
                .or_else(|| self.anchor_over_stationary(index, links))
                .or_else(|| {
                    self.prefer_nearby_map(index, source, maps)
                        .and_then(|choice| links.get(choice).copied())
                })
        } else {
            ((first.confidence - second.confidence).abs() >= 0.25).then_some(
                if second.confidence > first.confidence {
                    second
                } else {
                    first
                },
            )
        }
    }

    /// Use a verified absolute fit if a close proxy only measured stationarity.
    /// A small difference at native size can fall below the proxy's resolution.
    fn anchor_over_stationary(&self, index: usize, [first, second]: [Link; 2]) -> Option<Link> {
        let (absolute, local) = if first.reference == self.anchor {
            (first, second)
        } else {
            (second, first)
        };
        (absolute.reference == self.anchor
            && absolute.confidence >= 0.25
            && index.abs_diff(local.reference) <= NEARBY_FRAMES
            && local.confidence == 0.0
            && maps_agree_within(self.canvas, absolute.map, local.map, 0.004, 1.2))
        .then_some(absolute)
    }

    /// Rescore both proposals on recent, verified sources if the anchor cannot decide.
    /// Disagreement between nearby witnesses leaves the conflict unresolved.
    fn prefer_nearby_map(
        &self,
        index: usize,
        source: &Thumbnail,
        maps: [Transform; 2],
    ) -> Option<usize> {
        let mut preferred = None;
        for reference in [&self.trusted, &self.nearby].into_iter().flatten() {
            if reference.index == self.anchor || index.abs_diff(reference.index) > NEARBY_FRAMES {
                continue;
            }
            let local = reference.common.inverse().ok()?;
            let [first, second] = maps.map(|map| map.compose(local).ok());
            if let Some(choice) =
                prefer_reference_map(&reference.thumbnail, source, [first?, second?])
            {
                if preferred.is_some_and(|prior| prior != choice) {
                    return None;
                }
                preferred = Some(choice);
            }
        }
        preferred
    }

    /// Measure a pair on shared observations in one reference's coordinate system.
    /// # Errors
    /// Returns a classified reason why no reliable map could be retained.
    async fn measure(
        &self,
        device: &cubecl::Device,
        (reference, source): (&Thumbnail, &Thumbnail),
        mixed: bool,
    ) -> Result<(Transform, f32), AlignmentIssue> {
        if mixed {
            if self.sampling == Resampling::Bilinear {
                return Err(AlignmentIssue::DifferentFraming);
            }
            let mixed = fit_supported(reference, source, Model::Affine)
                .ok()
                .flatten();
            return mixed
                .map(|fit| (fit.map, fit.confidence))
                .ok_or(AlignmentIssue::DifferentFraming);
        }
        let (fit, simplest) =
            fit_preferred_models(device, reference, source, self.region, self.local_affine).await;
        let seed = fit
            .as_ref()
            .map_or(Affine::IDENTITY, |pair| pair.estimate.transform);
        if !simplest
            && self.region.is_none()
            && let Some(improved) = fit_perspective(reference, source, seed).ok().flatten()
        {
            return Ok((improved.map, improved.confidence));
        }
        if self.sampling == Resampling::Cubic
            && self.region.is_none()
            && fit.as_ref().is_ok_and(|pair| pair.issue.is_some())
            && let Some(recovered) = fit_supported(reference, source, Model::Translation)
                .ok()
                .flatten()
        {
            return Ok((recovered.map, recovered.confidence));
        }
        let fit = fit.map_err(|_| AlignmentIssue::FitUnavailable)?;
        if let Some(reason) = fit.issue {
            return Err(reason);
        }
        Ok((fit.estimate.transform.into(), fit.estimate.confidence))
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
        if let Some(reference) = &self.fixed {
            // The verified anchor is now the immediately preceding source.
            // Carrying an older chain through here can let its drift reject
            // otherwise supported fits on the far side of the anchor.
            anchor.next = Some(reference.clone());
        } else if self.anchor == 0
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
                thumbnail: Arc::new(thumbnail),
                detail: native_detail(self.canvas, image, self.sampling),
                common: Transform::IDENTITY,
                same_aspect: true,
            });
            anchor.resident = resident;
        }
        anchor
    }

    /// Lift common coordinates into the actual original raster.
    /// # Errors
    /// Returns invalid raster dimensions or nonfinite geometry.
    fn original_map(&self, common: Transform, image: &RgbImage) -> Result<Transform, String> {
        let placement = Affine::IDENTITY.placed_source(
            [self.canvas.width(), self.canvas.height()],
            [image.width(), image.height()],
        )?;
        Transform::affine(placement).compose(common)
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

    /// Whether this frame was normalized and can save a resampling pass during a slab overlap.
    pub(super) fn resampled(&self, index: usize) -> bool {
        self.transforms.get(index).is_some_and(|map| {
            map.original != Transform::IDENTITY
                || map.size != [self.canvas.width(), self.canvas.height()]
        })
    }

    /// Commit only the geometry and outcome used by fusion.
    fn record(
        &mut self,
        candidate: Candidate,
        original: Transform,
        size: [usize; 2],
        error: Option<String>,
    ) {
        #[cfg(not(target_family = "wasm"))]
        let sequential = self
            .transforms
            .last()
            .map_or(Some(Transform::IDENTITY), |previous| {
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
            if reference.index == self.anchor {
                self.fixed = Some(reference.clone());
            }
            self.nearby = self.trusted.replace(reference);
        }
    }

    /// Release the reference and take the evidence recorded for the result.
    pub(super) fn into_transforms(self) -> Vec<SourceMap> {
        self.transforms
    }
}

/// Choose a fixed anchor whose informative regions recur across the bracket.
/// # Errors
/// Returns a pause or cancellation failure. An unusable probe is skipped.
#[expect(
    clippy::future_not_send,
    reason = "Reference selection uses the stack owner's source decoder and compute stream"
)]
async fn select_anchor(
    device: &cubecl::Device,
    (frames, first, staged): (
        &mut Frames<impl AsyncFnMut(usize) -> Result<Original, String>>,
        Option<&RgbImage>,
        &mut StagedOriginals,
    ),
    canvas: Bounds,
    factor: u32,
    budget: usize,
    control: &JobControl,
) -> Result<Option<Reference>, JobError> {
    let mut probes = Vec::new();
    let mut previous = None;
    let mut retained = 0_usize;
    for step in 0_usize..=4 {
        let index = frames.count.saturating_sub(1).saturating_mul(step) / 4;
        if previous == Some(index) {
            continue;
        }
        previous = Some(index);
        control
            .checkpoint_at_async(
                Stage::Register,
                Some(Activity {
                    frame: Some(index),
                    slab: None,
                }),
            )
            .await?;
        let mut decoded = None;
        let image: &RgbImage = if let Some(image) = first.filter(|_| index == 0) {
            image
        } else {
            let Ok(image) = (frames.load)(index).await.and_then(Original::into_rgb) else {
                continue;
            };
            decoded.insert(image)
        };
        let Ok((thumbnail, _)) = make_proxy(
            device,
            image,
            canvas,
            factor,
            budget.saturating_sub(retained),
            false,
        )
        .await
        else {
            continue;
        };
        let detail = thumbnail.shared_detail();
        if detail.iter().copied().sum::<f32>() <= 0.001 {
            continue;
        }
        retained = retained.saturating_add(thumbnail.retained_bytes());
        probes.push((
            Reference {
                index,
                thumbnail: Arc::new(thumbnail),
                detail: native_detail(canvas, image, Resampling::Cubic),
                common: Transform::IDENTITY,
                same_aspect: matches_canvas_aspect(canvas, image),
            },
            detail,
        ));
        if let Some(image) = decoded {
            staged.retain(index, image);
        }
    }
    let rank = |cells: &[f32; 30]| {
        probes
            .iter()
            .flat_map(|(_, detail)| cells.iter().zip(detail))
            .map(|(&a, &b)| a.min(b))
            .sum::<f32>()
    };
    Ok(probes
        .iter()
        .max_by(|a, b| {
            rank(&a.1)
                .total_cmp(&rank(&b.1))
                .then_with(|| b.0.index.cmp(&a.0.index))
        })
        .map(|(reference, _)| reference.clone()))
}

/// Collect bounded native evidence only for the new fitting and sampling contract.
fn native_detail(
    canvas: Bounds,
    image: &RgbImage,
    sampling: Resampling,
) -> Option<Arc<FineDetail>> {
    if sampling == Resampling::Bilinear {
        return None;
    }
    FineDetail::prepare(frame(image).ok()?, canvas).map(Arc::new)
}

/// Bound the displacement of two anchor-space paths across the whole image.
fn maps_agree(canvas: Bounds, a: Transform, b: Transform) -> bool {
    maps_agree_within(canvas, a, b, 0.001, 0.7)
}

/// Evaluate agreement at the four corners and center, including extrapolated motion.
fn maps_agree_within(
    canvas: Bounds,
    a: Transform,
    b: Transform,
    fraction: f32,
    padding: f32,
) -> bool {
    let [width, height] = [canvas.width(), canvas.height()]
        .map(|axis| u16::try_from(axis.saturating_sub(1)).map_or_default(f32::from));
    let tolerance = fraction.mul_add(width.max(height), padding);
    [
        [0.0, 0.0],
        [width, 0.0],
        [0.0, height],
        [width, height],
        [width * 0.5, height * 0.5],
    ]
    .into_iter()
    .all(|[x, y]| {
        a.point(x, y)
            .zip(b.point(x, y))
            .is_some_and(|([u, v], [r, s])| (u - r).hypot(v - s) <= tolerance)
    })
}

/// Select an agreed fit or recover through independently verified references.
/// # Errors
/// Returns the fit issue if there is no verified map or no supported resolution to a conflict.
fn select_link(
    canvas: Bounds,
    anchor: usize,
    index: usize,
    fits: &[Link],
    issue: AlignmentIssue,
) -> Result<Link, AlignmentIssue> {
    let [first, rest @ ..] = fits else {
        return Err(issue);
    };
    let Some(second) = rest.first() else {
        return Ok(*first);
    };
    if maps_agree(canvas, first.map, second.map) {
        return Ok(if second.reference == anchor {
            *second
        } else {
            *first
        });
    }
    // A stale chained link cannot corroborate a fresh direct fit after the
    // anchor has been reached. This also lets a run recover from a long gap.
    if index > anchor {
        for (fixed, local) in [(first, second), (second, first)] {
            if fixed.reference == anchor && index.abs_diff(local.reference) > NEARBY_FRAMES {
                return Ok(*fixed);
            }
        }
    }
    let witness = rest.get(1).ok_or(AlignmentIssue::ReferenceConflict)?;
    let supported = match (
        maps_agree(canvas, first.map, witness.map),
        maps_agree(canvas, second.map, witness.map),
    ) {
        (true, false) => first,
        (false, true) => second,
        _ => return Err(AlignmentIssue::ReferenceConflict),
    };
    // The anchor can be corroborated from any independently verified reference.
    // A pair overruling the anchor must both be close to the current focus plane.
    if supported.reference == anchor
        || [supported.reference, witness.reference]
            .into_iter()
            .all(|reference| index.abs_diff(reference) <= NEARBY_FRAMES)
    {
        Ok(*supported)
    } else {
        Err(AlignmentIssue::ReferenceConflict)
    }
}

/// The registration proxy preserves shape when both axes have the same scale.
fn matches_canvas_aspect(canvas: Bounds, image: &RgbImage) -> bool {
    canvas.matches_aspect([image.width(), image.height()])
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

#[cfg(test)]
mod tests {
    //! Agreement between independent routes into the alignment canvas.

    use super::{
        Affine, Alignment, AlignmentIssue, Arc, Bounds, Candidate, Link, Reference,
        RegistrationStatus, Resampling, Thumbnail, Transform, select_link,
    };

    /// When distant common detail is absent, compare both maps on nearby reserved patches.
    /// # Errors
    /// Returns invalid fixtures or an unsupported registration decision.
    #[test]
    fn nearby_detail_can_resolve_inconclusive_anchor() -> Result<(), String> {
        let size = [224, 192];
        let canvas = Bounds::new(0, 0, size[0], size[1])?;
        let blank = Arc::new(Thumbnail::from_test_luma(size, |_, _| 0.23)?);
        let local = Arc::new(Thumbnail::from_test_luma(size, |x, y| {
            let (x, y) = (f32::from(x), f32::from(y));
            let rows = 0.22_f32.mul_add(y.mul_add(0.03, x * 0.27).sin(), 0.60);
            0.15_f32.mul_add(y.mul_add(-0.11, x * 0.07).cos(), rows)
        })?);
        let good = link(13, 19.0)?;
        let alternative = link(111, -17.0)?;
        let mut alignment = Alignment {
            enabled: true,
            canvas,
            anchor: alternative.reference,
            trusted: Some(Reference {
                index: good.reference,
                thumbnail: Arc::clone(&local),
                detail: None,
                common: good.map,
                same_aspect: true,
            }),
            fixed: Some(Reference {
                index: alternative.reference,
                thumbnail: Arc::clone(&blank),
                detail: None,
                common: Transform::IDENTITY,
                same_aspect: true,
            }),
            nearby: None,
            scale_factor: 6,
            region: None,
            local_affine: true,
            sampling: Resampling::Cubic,
            transforms: Vec::new(),
            frozen: None,
            correction: None,
        };
        let wrong_local = Link {
            map: alternative.map,
            ..good
        };
        let right_anchor = Link {
            map: good.map,
            ..alternative
        };
        for (links, expected) in [
            ([good, alternative], good.reference),
            ([wrong_local, right_anchor], alternative.reference),
        ] {
            let fit = alignment.prefer_conflicting_link(14, &local, links);
            if fit.is_none_or(|fit| fit.reference != expected) {
                return Err(format!(
                    "Expected nearby support for frame {expected}, got {fit:?}."
                ));
            }
        }
        if alignment
            .prefer_conflicting_link(22, &local, [good, alternative])
            .is_some()
        {
            return Err("An old nearby frame resolved a distant conflict.".into());
        }
        if let Some(reference) = alignment.trusted.as_mut() {
            reference.thumbnail = Arc::clone(&blank);
        }
        if alignment
            .prefer_conflicting_link(14, &blank, [good, alternative])
            .is_some()
        {
            return Err("Blank reference detail resolved two incompatible placements.".into());
        }
        let stationary = Link {
            confidence: 0.0,
            ..good
        };
        let anchored = link(111, 21.0)?;
        if alignment
            .prefer_conflicting_link(14, &blank, [stationary, anchored])
            .is_none_or(|fit| fit.reference != anchored.reference)
        {
            return Err("A verified small correction stalled behind proxy stationarity.".into());
        }
        if alignment
            .prefer_conflicting_link(14, &blank, [stationary, alternative])
            .is_some()
            || alignment
                .prefer_conflicting_link(22, &blank, [stationary, anchored])
                .is_some()
        {
            return Err("A stationary or stale link admitted an unsupported correction.".into());
        }
        Ok(())
    }

    /// A distant reference cannot overrule two neighboring fits that agree.
    /// # Errors
    /// Returns invalid geometry or an incorrect decision about the alignment conflict.
    #[test]
    fn nearby_witness_resolves_fixed_reference_conflict() -> Result<(), String> {
        let canvas = Bounds::new(0, 0, 1200, 800)?;
        let nearby = link(13, 20.1)?;
        let fixed = link(111, -12.0)?;
        let witness = link(12, 20.4)?;
        let result = select_link(
            canvas,
            fixed.reference,
            14,
            &[nearby, fixed, witness],
            AlignmentIssue::WeakMatch,
        );
        if result.is_ok_and(|fit| fit.reference == nearby.reference) {
            Ok(())
        } else {
            Err(format!(
                "Expected the corroborated nearby placement, got {result:?}."
            ))
        }
    }

    /// One valid route paired with another incompatible route still requires review.
    /// # Errors
    /// Returns invalid geometry or an accepted unsupported fit.
    #[test]
    fn unresolved_competing_fits_remain_unverified() -> Result<(), String> {
        let canvas = Bounds::new(0, 0, 1200, 800)?;
        let fits = [link(13, 20.1)?, link(111, -12.0)?, link(12, 8.0)?];
        let result = select_link(canvas, 111, 14, &fits, AlignmentIssue::WeakMatch);
        if matches!(result, Err(AlignmentIssue::ReferenceConflict)) {
            Ok(())
        } else {
            Err(format!("An unsupported fit was accepted: {result:?}."))
        }
    }

    /// An old locally chained fit cannot veto a verified anchor across a long gap.
    /// # Errors
    /// Returns invalid geometry or failure to return to the fixed coordinate system.
    #[test]
    fn a_stale_local_link_does_not_block_recovery_at_the_anchor() -> Result<(), String> {
        let canvas = Bounds::new(0, 0, 1200, 800)?;
        let fits = [link(21, 20.1)?, link(24, -12.0)?];
        let result = select_link(canvas, 24, 34, &fits, AlignmentIssue::WeakMatch);
        if result.is_ok_and(|fit| fit.reference == 24) {
            Ok(())
        } else {
            Err(format!(
                "Expected recovery via the fixed anchor, got {result:?}."
            ))
        }
    }

    /// A short gap can retain known placement without becoming a verified reference.
    /// # Errors
    /// Returns a bad map or a fallback presented as a confirmed fit.
    #[test]
    fn fallback_preserves_recent_geometry_and_uncertainty() -> Result<(), String> {
        let prior = link(13, 20.1)?;
        for (index, expected) in [
            (12, Transform::IDENTITY),
            (14, prior.map),
            (21, prior.map),
            (22, Transform::IDENTITY),
        ] {
            let mut candidate = Candidate::original(RegistrationStatus::Stationary);
            candidate.fallback(AlignmentIssue::ReferenceConflict);
            candidate.hold_placement(index, prior.reference, prior.map);
            let status = if expected == Transform::IDENTITY {
                RegistrationStatus::Uncertain
            } else {
                RegistrationStatus::Provisional
            };
            if candidate.common != expected
                || candidate.evidence.status != status
                || candidate.evidence.issue != Some(AlignmentIssue::ReferenceConflict)
                || candidate.next.is_some()
            {
                return Err(format!("Unexpected fallback at source {index}."));
            }
        }
        Ok(())
    }

    /// Supply equally plausible translation fits to exercise geometry rather than score ranking.
    /// # Errors
    /// Returns a nonfinite translation.
    fn link(reference: usize, shift: f32) -> Result<Link, String> {
        let map = Affine::from_matrix([[1.0, 0.0, shift], [0.0, 1.0, 0.0]])?;
        Ok(Link {
            map: Transform::affine(map),
            confidence: 0.42,
            reference,
        })
    }
}
