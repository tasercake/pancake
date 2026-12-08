//! Bounded automatic reference selection and verification on the shared canvas.

use crate::registration::PairFit;

pub(super) mod fine;

use super::{
    Activity, Affine, Alignment, AlignmentIssue, Bounds, Candidate, Frames, JobControl, JobError,
    JobSettings, Model, Original, Reference, RegistrationStatus, Stage, Thumbnail, fit_pair,
    fit_region, make_proxy, matches_canvas_aspect,
};

/// Shapes and budget shared by the three sampled anchor candidates.
#[derive(Clone, Copy)]
pub(super) struct Proxy {
    /// First-frame canvas.
    pub(super) canvas: Bounds,
    /// Largest acceptable reduction factor.
    pub(super) scale_factor: u32,
    /// Allocation cap for one prepared image.
    pub(super) budget: usize,
}

/// Choose the sampled frame with the strongest supported links across the capture sweep.
/// # Errors
/// Returns cancellation or an invalid job state.
#[expect(
    clippy::future_not_send,
    reason = "The decoder and registration device share the job owner"
)]
pub(super) async fn anchor(
    device: &cubecl::Device,
    frames: &mut Frames<impl AsyncFnMut(usize) -> Result<Original, String>>,
    proxy: Proxy,
    settings: &JobSettings,
    model: Model,
    control: &JobControl,
) -> Result<Option<Reference>, JobError> {
    let middle = frames.count / 2;
    let mut candidates = Vec::new();
    for index in [middle, 0, frames.count.saturating_sub(1)] {
        if candidates
            .iter()
            .any(|(entry, _, _): &(Reference, u8, f32)| entry.index == index)
        {
            continue;
        }
        control
            .checkpoint_at_async(
                Stage::Decode,
                Some(Activity {
                    frame: Some(index),
                    slab: None,
                }),
            )
            .await?;
        let Ok(image) = (frames.load)(index).await.and_then(Original::into_rgb) else {
            continue;
        };
        if !matches_canvas_aspect(proxy.canvas, &image) {
            continue;
        }
        control.checkpoint_async(Stage::Register).await?;
        if let Ok((thumbnail, _)) = make_proxy(
            device,
            &image,
            proxy.canvas,
            proxy.scale_factor,
            proxy.budget,
            false,
        )
        .await
            && thumbnail.observable()
        {
            let native = fine::Landmarks::capture(&image, proxy.canvas, settings.alignment_region)?;
            candidates.push((
                Reference {
                    index,
                    thumbnail,
                    common: Affine::IDENTITY,
                    same_aspect: true,
                    native,
                },
                0_u8,
                0.0_f32,
            ));
        }
    }
    let search = Search {
        device,
        model,
        region: settings.alignment_region,
        max_scale_step: settings.max_scale_step,
    };
    let mut rest = candidates.as_mut_slice();
    while let Some(((a, links, evidence), others)) = rest.split_first_mut() {
        for (b, other_links, other_evidence) in &mut *others {
            control.checkpoint_async(Stage::Register).await?;
            if let Ok(fit) = search.verified(a, &b.thumbnail, b.index).await
                && fit.issue.is_none()
            {
                *links = links.saturating_add(1);
                *other_links = other_links.saturating_add(1);
                let score = if fit.estimate.stationary {
                    1.0
                } else {
                    fit.estimate.confidence
                };
                *evidence = 1.0_f32.mul_add(score, *evidence);
                *other_evidence = 1.0_f32.mul_add(score, *other_evidence);
            }
        }
        rest = others;
    }
    Ok(candidates
        .into_iter()
        .max_by(|(a, links_a, score_a), (b, links_b, score_b)| {
            links_a
                .cmp(links_b)
                .then_with(|| score_a.total_cmp(score_b))
                .then_with(|| middle.abs_diff(b.index).cmp(&middle.abs_diff(a.index)))
                .then_with(|| b.index.cmp(&a.index))
        })
        .map(|(entry, _, _)| entry))
}

/// Inputs that should match for the forward and reverse attempts.
struct Search<'a> {
    /// Owner of both prepared registrations.
    device: &'a cubecl::Device,
    /// User-selected affine family.
    model: Model,
    /// Optional informative area requested by the photographer.
    region: Option<[u8; 4]>,
    /// Allowed fractional breathing per acquisition step.
    max_scale_step: f32,
}

impl Search<'_> {
    /// Independently fit a pair in both directions and verify their round trip.
    /// # Errors
    /// Returns invalid pair geometry or a device fault.
    async fn verified(
        &self,
        reference: &Reference,
        source: &Thumbnail,
        index: usize,
    ) -> Result<PairFit, String> {
        // A non-adjacent anchor may accumulate more breathing than one capture step.
        let steps =
            u16::try_from(index.abs_diff(reference.index)).map_err(|error| error.to_string())?;
        let limit = (self.max_scale_step.ln_1p() * f32::from(steps))
            .exp_m1()
            .min(0.19);
        let forward = self.one_way(&reference.thumbnail, source, limit).await?;
        if forward.issue.is_some() {
            return Ok(forward);
        }
        let backward = self.one_way(source, &reference.thumbnail, limit).await?;
        let both = backward
            .estimate
            .transform
            .compose(forward.estimate.transform)?;
        if backward.issue.is_some() || !source.agrees(both, Affine::IDENTITY)? {
            return Ok(PairFit::rejected(AlignmentIssue::Inconsistent));
        }
        Ok(forward)
    }

    /// Measure motion at the finest available proxy resolution after coarse initialization.
    /// # Errors
    /// Returns invalid geometry or a scoring error.
    async fn one_way(
        &self,
        reference: &Thumbnail,
        source: &Thumbnail,
        limit: f32,
    ) -> Result<PairFit, String> {
        if let Some(region) = self.region {
            fit_region(
                self.device,
                reference,
                source,
                self.model,
                limit,
                true,
                region,
            )
            .await
        } else {
            fit_pair(self.device, reference, source, self.model, limit, true).await
        }
    }
}

impl Alignment {
    /// Verify alternatives against the fixed anchor canvas before admitting a link.
    /// # Errors
    /// Returns cancellation or an invalid mapped comparison.
    #[expect(
        clippy::future_not_send,
        reason = "The candidate owns a registration upload on this job thread"
    )]
    pub(super) async fn estimate_automatic(
        &self,
        device: &cubecl::Device,
        index: usize,
        source: (Thumbnail, &crate::image_io::RgbImage),
        model: Model,
        candidate: &mut Candidate,
        control: &JobControl,
    ) -> Result<(), JobError> {
        let (source, image) = source;
        let search = Search {
            device,
            model,
            region: self.region,
            max_scale_step: self.max_scale_step,
        };
        let mut best = None::<(usize, Affine, f32)>;
        let mut issue = AlignmentIssue::ReferenceUnavailable;
        for reference in self.trusted.iter().chain(&self.recent) {
            control.checkpoint_async(Stage::Register).await?;
            let fit = search
                .verified(reference, &source, index)
                .await
                .unwrap_or_else(|_| PairFit::rejected(AlignmentIssue::FitUnavailable));
            if let Some(reason) = fit.issue {
                if best.is_none() && reference.index == self.anchor {
                    issue = reason;
                }
                continue;
            }
            let fine = reference
                .native
                .verify(image, self.canvas, fit.estimate.transform)?;
            let fine::Verification::Refined(transform) = fine else {
                issue = AlignmentIssue::Inconsistent;
                continue;
            };
            let common = transform.compose(reference.common)?;
            if let Some((_, fixed, _)) = best {
                if !source.agrees(fixed, common)? {
                    candidate.fallback(AlignmentIssue::Inconsistent);
                    return Ok(());
                }
            } else {
                // Prefer a direct link so verified chains cannot drift from an observable anchor.
                best = Some((reference.index, common, fit.estimate.confidence));
            }
        }
        if let Some((reference, common, confidence)) = best {
            candidate.common = common;
            candidate.evidence.reference = Some(reference);
            if common != Affine::IDENTITY {
                candidate.evidence.status = RegistrationStatus::Aligned;
                candidate.evidence.confidence = confidence;
            }
            let native = fine::Landmarks::capture(image, self.canvas, self.region)?;
            candidate.next = Some(Reference {
                index,
                thumbnail: source,
                common,
                same_aspect: true,
                native,
            });
        } else {
            candidate.fallback(issue);
        }
        Ok(())
    }
}
