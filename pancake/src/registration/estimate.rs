//! Bounded subpixel registration with a conservative confidence decision.

use super::{
    Bounds, ResidentRgb, frame_thumbnail,
    geometry::{Affine, Extent, Frame},
    kernels::{Pair, ScoreArea, make_luma, reduce_luma, reduce_luma_batch},
    warp_async,
};

mod perspective;
mod stationary;

#[expect(
    clippy::redundant_pub_crate,
    reason = "the registration job shares this item without exposing it as a public API"
)]
pub(crate) use perspective::{
    FineDetail, fit as fit_perspective, fit_supported, prefer_reference_map,
};

/// Longest side of an estimation thumbnail, independent of camera resolution.
pub(super) const THUMBNAIL_LIMIT: u16 = 384;
/// Preserve enough detail on the narrow axis to estimate small displacements.
const SHORT_AXIS_DETAIL: u32 = 160;
/// Native thumbnail budget, including elongated canvases.
const THUMBNAIL_PIXEL_LIMIT: u32 = 768 * 768;
/// Minimum independent row/column structure for an identifiable fit.
const MIN_SIDE: u16 = 12;
/// Sampled pixel spacing during wide integer translation search.
const SEARCH_STRIDE: u16 = 4;
/// Use every pixel in the scoring area for subpixel refinement and validation.
const REFINEMENT_STRIDE: u16 = 1;
/// Conservative minimum aligned correlation for structure to agree.
const MIN_CORRELATION: f32 = 0.75;
/// Limit the advantage required over an unaligned repeat on rough textures.
const MAX_REPEAT_ADVANTAGE: f32 = 0.006;
/// Smallest improvement distinguishable from reduction noise.
const MIN_MEASURABLE_GAIN: f32 = 0.000_02;
/// Fraction of unregistered detail error that the fit must remove.
const MIN_ERROR_REDUCTION: f32 = 0.35;
/// Bound the extra work and the smallest legal sampling grid.
const MAX_COARSE_LEVELS: usize = 4;
/// Allowed round-trip error for a fit recovered with reduced detail.
const COARSE_CYCLE_TOLERANCE: f32 = 0.35;

/// Allowed geometric degrees of freedom in a pair.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Model {
    /// Independent horizontal and vertical translation.
    Translation,
    /// Translation and a full linear map, including shear.
    Affine,
}

impl Model {
    /// Number of active optimization parameters.
    const fn parameters(self) -> usize {
        match self {
            Self::Translation => 2,
            Self::Affine => 6,
        }
    }
}

/// Compact luma proxy of a source normalized to the original first-frame canvas.
#[derive(Clone, Debug)]
pub struct Thumbnail {
    /// Coordinate extent used for estimating a pair.
    extent: Extent,
    /// Original common canvas before any estimation downsampling.
    canvas: Extent,
    /// Row-major luma samples produced by the shared device kernel.
    pixels: Vec<f32>,
    /// Partial source footprint before the pair is estimated.
    support: Option<[f32; 4]>,
}

/// Why the job used original placement for a source.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AlignmentIssue {
    /// The pair has too little measurable image texture.
    LowDetail,
    /// Multiple positions fit the available image structure.
    Ambiguous,
    /// The proposed map did not explain enough of the image difference.
    WeakMatch,
    /// The proposed transform exceeds the supported motion bounds.
    MotionLimit,
    /// The chosen crop contains too few proxy pixels.
    RegionTooSmall,
    /// The reference proxy could not be prepared.
    ReferenceUnavailable,
    /// The alignment calculation could not be completed.
    FitUnavailable,
    /// The source could not be resampled with the fitted map.
    WarpUnavailable,
    /// The frames have different aspect ratios on the matching grid.
    DifferentFraming,
    /// The available fusion budget could not represent the fitted footprint.
    CoverageUnavailable,
    /// Independently verified references disagree about this frame's position.
    #[serde(alias = "inconsistent")]
    ReferenceConflict,
}

impl AlignmentIssue {
    /// Explain what led to original placement using the available evidence.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::LowDetail => "Too little visible detail to establish a match.",
            Self::Ambiguous => "More than one position fits the visible detail.",
            Self::WeakMatch => "The proposed motion did not match enough of the reference.",
            Self::MotionLimit => "The proposed motion exceeded the alignment limits.",
            Self::RegionTooSmall => "The alignment region was too small to match.",
            Self::ReferenceUnavailable => "Pancake could not prepare the alignment reference.",
            Self::FitUnavailable => "Pancake could not finish calculating the alignment.",
            Self::WarpUnavailable => "Pancake could not apply the fitted alignment to this image.",
            Self::DifferentFraming => "The frame and matching grid use different aspect ratios.",
            Self::CoverageUnavailable => {
                "The fitted frame needs more working memory to blend its partial coverage."
            }
            Self::ReferenceConflict => {
                "The nearby frame and fixed reference gave different positions."
            }
        }
    }

    /// Give the photographer a next step tied to this specific outcome.
    #[must_use]
    pub const fn advice(self) -> &'static str {
        match self {
            Self::LowDetail => "Check both frames for a region that is sharp in common.",
            Self::Ambiguous => "Check for a distinct landmark shared with a nearby frame.",
            Self::WeakMatch => "Compare framing and focus with the reference before retrying.",
            Self::MotionLimit => "Check the shift, rotation, or size change against the reference.",
            Self::RegionTooSmall => "Choose a larger alignment region and try again.",
            Self::ReferenceUnavailable => {
                "Inspect the reference file and try a different reference if available."
            }
            Self::FitUnavailable => "Try stacking on another device or with smaller input images.",
            Self::WarpUnavailable => {
                "Try smaller input images or a device that can process the full frame."
            }
            Self::DifferentFraming => {
                "Use originals with matching aspect ratios to estimate motion."
            }
            Self::CoverageUnavailable => {
                "Use smaller originals or increase the working memory budget."
            }
            Self::ReferenceConflict => {
                "Retry with a fixed reference that shares clear detail with this frame."
            }
        }
    }
}

/// Evidence retained by the job while preserving the matrix-only public API.
#[derive(Clone, Copy, Debug)]
pub struct PairFit {
    /// Accepted motion, or identity for an unchanged or rejected pair.
    pub estimate: Estimate,
    /// Rejection reason when the available evidence could not verify a fit.
    pub issue: Option<AlignmentIssue>,
}

impl PairFit {
    /// Identity supported by the sampled structure.
    const UNCHANGED: Self = Self {
        estimate: Estimate {
            stationary: true,
            ..Estimate::UNCERTAIN
        },
        issue: None,
    };

    /// Preserve the cause of a fit that could not be used.
    const fn rejected(issue: AlignmentIssue) -> Self {
        Self {
            estimate: Estimate::UNCERTAIN,
            issue: Some(issue),
        }
    }
}

/// A common-canvas map and evidence for accepting its motion.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Estimate {
    /// Reference-to-source map in coordinates of the common canvas.
    pub transform: Affine,
    /// Correlation times error reduction for a measured non-identity transform.
    pub confidence: f32,
    /// The unshifted pair already has nearly identical measured structure.
    pub stationary: bool,
}

impl Estimate {
    /// Ambiguous or unsupported geometry leaves coordinates unchanged.
    const UNCERTAIN: Self = Self {
        transform: Affine::IDENTITY,
        confidence: 0.0,
        stationary: false,
    };
}

/// Downsample and smooth the registration texture before comparing a pair.
///
/// Frame dimensions may differ; thumbnail coordinates still refer to the
/// supplied first-frame canvas. Prepared proxies avoid retaining full decoded
/// source images throughout sequential or middle-reference estimation.
///
/// # Errors
///
/// Returns an error for bad dimensions, insufficient memory or device readback.
/// The caller must supply a device whose runtime is linked and available.
pub fn thumbnail(
    device: &cubecl::Device,
    frame: Frame<'_>,
    reference_width: usize,
    reference_height: usize,
    budget: usize,
) -> Result<Thumbnail, String> {
    let canvas = Extent::new(reference_width, reference_height)?;
    cubecl::future::block_on(prepare_thumbnail(
        device,
        frame,
        canvas,
        u32::from(THUMBNAIL_LIMIT),
        budget,
        false,
    ))
    .map(|(thumbnail, _)| thumbnail)
}

/// Prepare a luma proxy using an explicit reduction factor on large inputs.
///
/// Native small images retain their resolution. Larger images allow a
/// configurable reduction. Panoramic images can retain a longer proxy within
/// the same pixel budget to preserve small motions on their narrow axis.
///
/// # Errors
///
/// Returns an error for invalid dimensions or factor, insufficient memory,
/// or a device readback error.
pub fn thumbnail_with_scale(
    device: &cubecl::Device,
    frame: Frame<'_>,
    reference_width: usize,
    reference_height: usize,
    scale_factor: u32,
    budget: usize,
) -> Result<Thumbnail, String> {
    cubecl::future::block_on(frame_thumbnail(
        device,
        frame,
        [reference_width, reference_height],
        scale_factor,
        budget,
        false,
    ))
    .map(|(thumbnail, _)| thumbnail)
}

/// Apply an aspect-preserving size limit and prepare the device luma proxy.
///
/// # Errors
///
/// Returns a shape, budget or readback error.
#[expect(
    clippy::future_not_send,
    reason = "The optional original upload stays with the calling stream"
)]
pub(super) async fn prepare_thumbnail(
    device: &cubecl::Device,
    frame: Frame<'_>,
    canvas: Extent,
    limit: u32,
    budget: usize,
    retain_input: bool,
) -> Result<(Thumbnail, Option<ResidentRgb>), String> {
    let extent = proxy_extent(canvas, limit)?;
    let (pixels, resident) = make_luma(device, frame, extent, budget, retain_input).await?;
    Ok((
        Thumbnail {
            extent,
            canvas,
            pixels,
            support: None,
        },
        resident,
    ))
}

/// Draw an aspect-preserving proxy with explicit support for mixed framing.
/// # Errors
/// Returns invalid geometry, budget, or device data.
pub(super) async fn prepare_placed(
    device: &cubecl::Device,
    frame: Frame<'_>,
    canvas: Extent,
    limit: u32,
    budget: usize,
) -> Result<Thumbnail, String> {
    let extent = proxy_extent(canvas, limit)?;
    let full = [usize::from(canvas.width), usize::from(canvas.height)];
    let small = [usize::from(extent.width), usize::from(extent.height)];
    let size = [
        usize::from(frame.extent.width),
        usize::from(frame.extent.height),
    ];
    let map = Affine::IDENTITY
        .placed_source(full, size)?
        .compose(Affine::IDENTITY.rescale_source(small, full)?)?;
    let bound = Bounds::new(0, 0, small[0], small[1])?;
    let pixels = warp_async(device, frame, map, bound, budget).await?;
    let luma = pixels
        .as_chunks::<3>()
        .0
        .iter()
        .map(|&[r, g, b]| {
            0.299_f32.mul_add(
                r.clamp(-1e12, 1e12),
                0.587_f32.mul_add(g.clamp(-1e12, 1e12), 0.114 * b.clamp(-1e12, 1e12)),
            )
        })
        .collect::<Vec<_>>();
    drop(pixels);
    let pixels = reduce_luma(device, &luma, extent, extent).await?;
    let from = map.inverse()?;
    let [x, y] = from.point(0.0, 0.0);
    let [right, bottom] = from.point(
        f32::from(frame.extent.width.saturating_sub(1)),
        f32::from(frame.extent.height.saturating_sub(1)),
    );
    let support = Some([x + 2.0, y + 2.0, right - 2.0, bottom - 2.0]);
    Ok(Thumbnail {
        extent,
        canvas,
        pixels,
        support,
    })
}

/// Preserve the narrow axis while keeping the proxy small enough for fit scoring.
/// # Errors
/// Returns an unsupported extent.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "u16 axes bound the area and validation makes both axes nonzero"
)]
fn proxy_extent(canvas: Extent, limit: u32) -> Result<Extent, String> {
    let longest = u32::from(canvas.width.max(canvas.height));
    let shortest = u32::from(canvas.width.min(canvas.height));
    let detail = shortest.min(SHORT_AXIS_DETAIL);
    let panoramic = (longest * detail)
        .div_ceil(shortest)
        .min(THUMBNAIL_PIXEL_LIMIT / detail);
    let factor = limit.max(panoramic).min(longest);
    let shrink = |side: u16| -> Result<usize, String> {
        let size = (u32::from(side) * factor + longest / 2) / longest;
        usize::try_from(size.max(1)).map_err(|error| error.to_string())
    };
    Extent::new(shrink(canvas.width)?, shrink(canvas.height)?)
}

/// Estimate the reference-to-source map from one independent pair of proxies.
///
/// Coarse spectral and integer matching seed subpixel correlation refinement. Scoring
/// normalizes gain and bias and compares a fixed interior region. A proposed
/// transform must be plausible and explain enough detail error to beat identity.
/// Translations that move a full scoring sample also need to beat the reference's
/// similarity to itself at that displacement. A repeated structure can match
/// strongly after defocus without establishing a unique registration. The returned matrix
/// is lifted from thumbnail back to the common full-resolution canvas.
///
/// # Errors
///
/// Returns an error for incompatible canvases, invalid limits, device/readback
/// failures, or invalid estimated geometry.
pub fn estimate_pair(
    device: &cubecl::Device,
    reference: &Thumbnail,
    source: &Thumbnail,
    model: Model,
) -> Result<Estimate, String> {
    cubecl::future::block_on(estimate_pair_async(device, reference, source, model))
}

/// Estimate the original-canvas transform using asynchronous candidate reductions.
///
/// # Errors
/// Returns invalid geometry, parameters, or device readback errors.
pub async fn estimate_pair_async(
    device: &cubecl::Device,
    reference: &Thumbnail,
    source: &Thumbnail,
    model: Model,
) -> Result<Estimate, String> {
    fit_pair(device, reference, source, model)
        .await
        .map(|fit| fit.estimate)
}

/// Estimate motion and retain any reason for abstaining.
///
/// # Errors
/// Returns invalid geometry, parameters, or device readback errors.
pub async fn fit_pair(
    device: &cubecl::Device,
    reference: &Thumbnail,
    source: &Thumbnail,
    model: Model,
) -> Result<PairFit, String> {
    fit_pair_cached(
        device,
        reference,
        source,
        model,
        &mut PairProxies::default(),
    )
    .await
}

/// Prepared full-size fit and its reduced host luma planes.
#[derive(Default)]
struct PairProxies {
    /// Retain the original score cache for both model fits.
    full: Option<Refiner>,
    /// Keep the reduced pixels without holding their temporary device allocations.
    coarse: Vec<(Thumbnail, Thumbnail)>,
}

/// Try translation before affine motion, retaining the prepared pair between fits.
/// The flag indicates that the fit already has sufficient independent support.
#[expect(
    clippy::redundant_pub_crate,
    reason = "The registration job shares this helper within Pancake"
)]
pub(crate) async fn fit_preferred_models(
    device: &cubecl::Device,
    reference: &Thumbnail,
    source: &Thumbnail,
    region: Option<[u8; 4]>,
    local_affine: bool,
) -> (Result<PairFit, String>, bool) {
    if local_affine && region.is_none() && stationary::agrees(reference, source) {
        return (Ok(PairFit::UNCHANGED), true);
    }
    if local_affine
        && region.is_none()
        && reference.extent == source.extent
        && reference.canvas == source.canvas
        && reference.support.is_none()
        && source.support.is_none()
        && let Ok(Some(fit)) = fit_local_affine(device, reference, source).await
        && fit.confidence >= 0.85
        && let Some(transform) = fit.map.as_affine()
    {
        let estimate = Estimate {
            transform,
            confidence: fit.confidence,
            stationary: false,
        };
        return (
            Ok(PairFit {
                estimate,
                issue: None,
            }),
            true,
        );
    }
    let mut prepared = PairProxies::default();
    let mut fit = async |model| {
        if let Some(region) = region {
            fit_region(device, reference, source, model, region).await
        } else {
            fit_pair_cached(device, reference, source, model, &mut prepared).await
        }
    };
    let translation = fit(Model::Translation).await;
    let simplest = translation.as_ref().is_ok_and(|fit| {
        fit.issue.is_none() && (fit.estimate.stationary || fit.estimate.confidence >= 0.90)
    });
    if simplest {
        (translation, true)
    } else {
        (fit(Model::Affine).await, false)
    }
}

/// Verify an affine on fine landmarks, using a reduced grid to capture wider motion.
/// # Errors
/// Returns invalid proxy dimensions or a device reduction error.
async fn fit_local_affine(
    device: &cubecl::Device,
    fixed: &Thumbnail,
    moving: &Thumbnail,
) -> Result<Option<perspective::PerspectiveFit>, String> {
    if fixed.extent.width.min(fixed.extent.height) >= 192 {
        let extent = Extent::new(
            usize::from(fixed.extent.width.div_ceil(4)),
            usize::from(fixed.extent.height.div_ceil(4)),
        )?;
        let planes = reduce_luma_batch(
            device,
            [&fixed.pixels, &moving.pixels],
            fixed.extent,
            extent,
        )
        .await?;
        let [left, right] = planes.map(|pixels| Thumbnail {
            extent,
            canvas: fixed.canvas,
            pixels,
            support: None,
        });
        if let Some(coarse) =
            perspective::supported_affine(&left, &right, Affine::IDENTITY, (6, 2))?
            && let Some(map) = coarse.map.as_affine()
        {
            let seed = change_extent(map, fixed.canvas, fixed.extent)?;
            if let Some(fine) = perspective::supported_affine(fixed, moving, seed, (2, 1))?
                && fine.confidence >= 0.85
            {
                return Ok(Some(fine));
            }
        }
    }
    perspective::supported_affine(fixed, moving, Affine::IDENTITY, (5, 2))
}

/// Fit motion with reusable state for the same full-size proxy pair.
/// # Errors
/// Returns invalid geometry, parameters, or device readback errors.
async fn fit_pair_cached(
    device: &cubecl::Device,
    reference: &Thumbnail,
    source: &Thumbnail,
    model: Model,
    prepared: &mut PairProxies,
) -> Result<PairFit, String> {
    if reference.extent != source.extent || reference.canvas != source.canvas {
        return Err("registration thumbnails must share the same canvas".to_owned());
    }
    let initial =
        fit_level_cached(device, reference, source, model, None, &mut prepared.full).await?;
    let (mut fit, extent) = if initial.issue == Some(AlignmentIssue::WeakMatch)
        && let Some(recovered) =
            recover_coarse(device, reference, source, model, &mut prepared.coarse).await?
    {
        recovered
    } else {
        (initial, source.extent)
    };
    if fit.estimate.transform != Affine::IDENTITY {
        let lifted = change_extent(fit.estimate.transform, extent, source.canvas)?;
        let canvas_coordinates = Coordinates::new(source.canvas);
        fit.estimate.transform =
            canvas_coordinates.convert(model, canvas_coordinates.parameters(model, lifted))?;
    }
    Ok(fit)
}

/// Search and validate a pair in the coordinates of a single proxy level.
/// # Errors
/// Returns invalid geometry or a device scoring failure.
async fn fit_level(
    device: &cubecl::Device,
    reference: &Thumbnail,
    source: &Thumbnail,
    model: Model,
    initial: Option<Affine>,
) -> Result<PairFit, String> {
    fit_level_cached(device, reference, source, model, initial, &mut None).await
}

/// Share the input planes and their measurements between models at the same level.
/// # Errors
/// Returns invalid geometry or a device scoring failure.
async fn fit_level_cached(
    device: &cubecl::Device,
    reference: &Thumbnail,
    source: &Thumbnail,
    model: Model,
    initial: Option<Affine>,
    prepared: &mut Option<Refiner>,
) -> Result<PairFit, String> {
    let search = match prepared {
        Some(search) => search,
        slot @ None => {
            let extent = reference.extent;
            if extent.width.min(extent.height) < MIN_SIDE
                || !has_detail(reference.pixels.iter().copied())
                || !has_detail(source.pixels.iter().copied())
            {
                return Ok(PairFit::rejected(AlignmentIssue::LowDetail));
            }
            slot.insert(Refiner {
                pair: Pair::new(device, &reference.pixels, &source.pixels, extent),
                coordinates: Coordinates::new(extent),
                model,
                area: ScoreArea::Whole,
                interior: has_interior_detail(reference) && has_interior_detail(source),
                identical: reference.pixels == source.pixels,
            })
        }
    };
    search.model = model;
    search.area = if search.interior {
        ScoreArea::Interior
    } else {
        ScoreArea::Whole
    };
    let prior = initial.map(|map| search.coordinates.parameters(model, map));
    let mut fit = search.fit(prior).await?;
    if search.interior
        && matches!(
            fit.issue,
            Some(AlignmentIssue::WeakMatch | AlignmentIssue::Ambiguous)
        )
    {
        search.area = ScoreArea::Whole;
        fit = search.fit(prior).await?;
    }
    Ok(fit)
}

/// Try reduced detail where different planes of focus dominate the fine fit.
/// # Errors
/// Returns invalid geometry or a device scoring failure.
async fn recover_coarse(
    device: &cubecl::Device,
    reference: &Thumbnail,
    source: &Thumbnail,
    model: Model,
    reduced: &mut Vec<(Thumbnail, Thumbnail)>,
) -> Result<Option<(PairFit, Extent)>, String> {
    for index in 0..MAX_COARSE_LEVELS {
        if index == reduced.len() {
            let (fixed, moving) = reduced.last().map_or((reference, source), |(a, b)| (a, b));
            let [width, height] = [
                fixed.extent.width.div_ceil(2),
                fixed.extent.height.div_ceil(2),
            ];
            if width.min(height) < MIN_SIDE {
                break;
            }
            let extent = Extent::new(usize::from(width), usize::from(height))?;
            let [fixed_pixels, moving_pixels] = reduce_luma_batch(
                device,
                [&fixed.pixels, &moving.pixels],
                fixed.extent,
                extent,
            )
            .await?;
            let pair = [(fixed.canvas, fixed_pixels), (moving.canvas, moving_pixels)].map(
                |(canvas, pixels)| Thumbnail {
                    extent,
                    canvas,
                    pixels,
                    support: None,
                },
            );
            reduced.push(pair.into());
        }
        let ((fixed, moving), finer) = reduced
            .get(..=index)
            .and_then(<[_]>::split_last)
            .ok_or("Registration pyramid does not contain the requested proxy.")?;
        let extent = fixed.extent;
        let fit = fit_level(device, fixed, moving, model, None).await?;
        if fit.estimate.confidence > 0.0 {
            let reverse = fit_level(device, moving, fixed, model, None).await?;
            if reverse.estimate.confidence > 0.0
                && consistent_at_corners(
                    fit.estimate.transform,
                    reverse.estimate.transform,
                    extent,
                )?
            {
                let levels = finer
                    .iter()
                    .rev()
                    .map(|(a, b)| (a, b))
                    .chain(std::iter::once((reference, source)));
                return refine_recovered(device, fit, extent, levels, model)
                    .await
                    .map(Some);
            }
        }
    }
    Ok(None)
}

/// Use the verified coarse solution as a seed and check both directions at each finer grid.
/// # Errors
/// Returns invalid coordinates or a device scoring failure.
async fn refine_recovered<'a>(
    device: &cubecl::Device,
    mut accepted: PairFit,
    mut extent: Extent,
    levels: impl Iterator<Item = (&'a Thumbnail, &'a Thumbnail)>,
    model: Model,
) -> Result<(PairFit, Extent), String> {
    for (fixed, moving) in levels {
        let guess = change_extent(accepted.estimate.transform, extent, fixed.extent)?;
        let forward = fit_level(device, fixed, moving, model, Some(guess)).await?;
        let reverse_guess = guess.inverse()?;
        if forward.estimate.confidence <= 0.0
            || !within_lattice(
                reverse_guess.compose(forward.estimate.transform)?,
                fixed.extent,
                2.0,
            )
        {
            continue;
        }
        let reverse = fit_level(device, moving, fixed, model, Some(reverse_guess)).await?;
        if reverse.estimate.confidence > 0.0
            && consistent_at_corners(
                forward.estimate.transform,
                reverse.estimate.transform,
                fixed.extent,
            )?
        {
            accepted = forward;
            extent = fixed.extent;
        }
    }
    Ok((accepted, extent))
}

/// Express a fit on a new sampling lattice without changing its geometric center.
/// # Errors
/// Returns a nonfinite map.
fn change_extent(map: Affine, from: Extent, to: Extent) -> Result<Affine, String> {
    let small = [usize::from(from.width), usize::from(from.height)];
    let large = [usize::from(to.width), usize::from(to.height)];
    let down = Affine::IDENTITY.rescale_source(large, small)?;
    let up = Affine::IDENTITY.rescale_source(small, large)?;
    up.compose(map)?.compose(down)
}

impl Thumbnail {
    /// Retained luma allocation used when bounding the reference search.
    pub(crate) const fn retained_bytes(&self) -> usize {
        size_of_val(self.pixels.as_slice())
    }

    /// Measure observable contrast in distributed cells for reference selection.
    pub(crate) fn shared_detail(&self) -> [f32; 30] {
        let w = f32::from(self.extent.width);
        let h = f32::from(self.extent.height);
        std::array::from_fn(|index| {
            let col = u8::try_from(index % 6).unwrap_or_default();
            let row = u8::try_from(index / 6).unwrap_or_default();
            let [x, y] = [
                (f32::from(col) + 0.5) * w / 6.0,
                (f32::from(row) + 0.5) * h / 5.0,
            ];
            let mut gradient = [0.0_f32; 2];
            for dy in [-2.0, 0.0, 2.0] {
                for dx in [-2.0, 0.0, 2.0] {
                    let (x, y) = (x + dx, y + dy);
                    if let Some((a, b)) = self.sample(x - 1.0, y).zip(self.sample(x + 1.0, y)) {
                        gradient[0] += (a - b).abs().min(0.1);
                    }
                    if let Some((a, b)) = self.sample(x, y - 1.0).zip(self.sample(x, y + 1.0)) {
                        gradient[1] += (a - b).abs().min(0.1);
                    }
                }
            }
            gradient[0].min(gradient[1])
        })
    }

    /// Rectangle whose samples can be compared across sources.
    fn valid(&self) -> [f32; 4] {
        self.support.unwrap_or_else(|| {
            [
                0.0,
                0.0,
                f32::from(self.extent.width.saturating_sub(1)),
                f32::from(self.extent.height.saturating_sub(1)),
            ]
        })
    }

    /// Bilinearly sample a measured point, rejecting any missing support.
    #[expect(
        clippy::many_single_char_names,
        reason = "the four neighboring lattice centers are evaluated in x and y order"
    )]
    fn sample(&self, x: f32, y: f32) -> Option<f32> {
        use num_traits::ToPrimitive as _;
        let [w, h] = [self.extent.width, self.extent.height];
        let [left, top, right, bottom] = self.valid();
        if !(left.max(0.0)..=right.min(f32::from(w.saturating_sub(1)))).contains(&x)
            || !(top.max(0.0)..=bottom.min(f32::from(h.saturating_sub(1)))).contains(&y)
        {
            return None;
        }
        let [a, b] = [x.to_u16()?, y.to_u16()?];
        let [c, d] = [
            a.saturating_add(1).min(w.saturating_sub(1)),
            b.saturating_add(1).min(h.saturating_sub(1)),
        ];
        let at = |x, y| {
            self.pixels
                .get(
                    usize::from(y)
                        .saturating_mul(usize::from(w))
                        .saturating_add(usize::from(x)),
                )
                .copied()
        };
        let [dx, dy] = [x - f32::from(a), y - f32::from(b)];
        let [ul, ur, ll, lr] = [at(a, b)?, at(c, b)?, at(a, d)?, at(c, d)?];
        let top = (ur - ul).mul_add(dx, ul);
        let bottom = (lr - ll).mul_add(dx, ll);
        Some((bottom - top).mul_add(dy, top))
    }
}

/// Verify both fitted directions agree over the full reduced raster.
/// # Errors
/// Returns a nonfinite composed map.
fn consistent_at_corners(forward: Affine, reverse: Affine, extent: Extent) -> Result<bool, String> {
    Ok(within_lattice(
        reverse.compose(forward)?,
        extent,
        COARSE_CYCLE_TOLERANCE,
    ))
}

/// Verify that a proposed adjustment stays close to the preceding estimate.
fn within_lattice(cycle: Affine, extent: Extent, tolerance: f32) -> bool {
    let right = f32::from(extent.width.saturating_sub(1));
    let bottom = f32::from(extent.height.saturating_sub(1));
    [[0.0, 0.0], [right, 0.0], [0.0, bottom], [right, bottom]]
        .into_iter()
        .all(|[x, y]| {
            let [u, v] = cycle.point(x, y);
            (u - x).abs().max((v - y).abs()) <= tolerance
        })
}

/// Reject a range too narrow to reach the correlation variance floor.
fn has_detail(pixels: impl Iterator<Item = f32>) -> bool {
    let (min, max) = pixels.fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), sample| {
        (lo.min(sample), hi.max(sample))
    });
    max - min > 0.000_632
}

/// Only prefer an interior search if detail is present there in both frames.
fn has_interior_detail(image: &Thumbnail) -> bool {
    let (width, height) = (
        usize::from(image.extent.width),
        usize::from(image.extent.height),
    );
    let x = ScoreArea::Interior.margin(width);
    let y = ScoreArea::Interior.margin(height);
    let central_columns = x..width.saturating_sub(x);
    let rows = height.saturating_sub(y.saturating_mul(2));
    has_detail(
        image
            .pixels
            .chunks_exact(width)
            .skip(y)
            .take(rows)
            .filter_map(|row| row.get(central_columns.clone()))
            .flatten()
            .copied(),
    )
}

/// Estimate on a photographer-selected rectangle, then lift it to the full canvas.
/// # Errors
/// Returns a region with inadequate sampling support or failed registration.
async fn fit_region(
    device: &cubecl::Device,
    reference: &Thumbnail,
    source: &Thumbnail,
    model: Model,
    region: [u8; 4],
) -> Result<PairFit, String> {
    let [left, top, right, bottom] = region;
    let width = usize::from(reference.extent.width);
    let height = usize::from(reference.extent.height);
    let edge = |percent, axis: usize| axis.saturating_mul(usize::from(percent)) / 100;
    let x = edge(left, width);
    let y = edge(top, height);
    let w = edge(right, width).saturating_sub(x);
    let h = edge(bottom, height).saturating_sub(y);
    if w < usize::from(MIN_SIDE) || h < usize::from(MIN_SIDE) {
        return Ok(PairFit::rejected(AlignmentIssue::RegionTooSmall));
    }
    let extent = Extent::new(w, h)?;
    let crop = |image: &Thumbnail| -> Result<Thumbnail, String> {
        let mut pixels = Vec::new();
        for row in image.pixels.chunks_exact(width).skip(y).take(h) {
            pixels.extend_from_slice(
                row.get(x..x.saturating_add(w))
                    .ok_or("Invalid alignment region row.")?,
            );
        }
        Ok(Thumbnail {
            extent,
            canvas: extent,
            pixels,
            support: None,
        })
    };
    let mut fit = fit_pair(device, &crop(reference)?, &crop(source)?, model).await?;
    if fit.estimate.transform != Affine::IDENTITY {
        let x = f32::from(u16::try_from(x).map_err(|error| error.to_string())?);
        let y = f32::from(u16::try_from(y).map_err(|error| error.to_string())?);
        let to_proxy = Affine::IDENTITY.rescale_source(
            [
                usize::from(reference.canvas.width),
                usize::from(reference.canvas.height),
            ],
            [width, height],
        )?;
        let origin = Affine::from_matrix([[1.0, 0.0, -x], [0.0, 1.0, -y]])?.compose(to_proxy)?;
        fit.estimate.transform = origin
            .inverse()?
            .compose(fit.estimate.transform)?
            .compose(origin)?;
    }
    Ok(fit)
}

/// Parameters express center displacement and edge movement in pixels.
#[derive(Clone, Copy, Debug, Default)]
struct Parameters([f32; 6]);

/// Constrain rotation and scaling around the canvas center.
#[derive(Clone, Copy, Debug)]
struct Coordinates {
    /// Center pixel x-coordinate.
    x: f32,
    /// Center pixel y-coordinate.
    y: f32,
    /// Normalize scale/shear parameters to roughly one pixel of edge motion.
    span: f32,
}

impl Coordinates {
    /// Prepare symmetric coordinates from checked dimensions.
    fn new(extent: Extent) -> Self {
        let x = 0.5_f32.mul_add(f32::from(extent.width), -0.5);
        let y = 0.5_f32.mul_add(f32::from(extent.height), -0.5);
        Self {
            x,
            y,
            span: x.max(y).max(1.0),
        }
    }

    /// Convert one candidate for correlation scoring or final publication.
    ///
    /// # Errors
    ///
    /// Returns an error for nonfinite coefficients.
    fn convert(self, model: Model, parameters: Parameters) -> Result<Affine, String> {
        let Parameters([dx, dy, scale, second, third, fourth]) = parameters;
        let increase = scale / self.span;
        let slope = second / self.span;
        let [[da, b], [c, dd]] = match model {
            Model::Translation => [[0.0, 0.0], [0.0, 0.0]],
            Model::Affine => [[increase, slope], [third / self.span, fourth / self.span]],
        };
        let tx = (-da).mul_add(self.x, (-b).mul_add(self.y, dx));
        let ty = (-c).mul_add(self.x, (-dd).mul_add(self.y, dy));
        Affine::from_matrix([[1.0 + da, b, tx], [c, 1.0 + dd, ty]])
    }

    /// Project a lifted guess onto the intended model while retaining the mapped center.
    #[expect(
        clippy::many_single_char_names,
        reason = "the equations use conventional homogeneous matrix and coordinate notation"
    )]
    fn parameters(self, model: Model, map: Affine) -> Parameters {
        let [[a, b, _], [c, d, _]] = map.matrix();
        let [x, y] = map.point(self.x, self.y);
        let [dx, dy] = [x - self.x, y - self.y];
        let shape = match model {
            Model::Translation => [0.0; 4],
            Model::Affine => [
                (a - 1.0) * self.span,
                b * self.span,
                c * self.span,
                (d - 1.0) * self.span,
            ],
        };
        let [a, b, c, d] = shape;
        Parameters([dx, dy, a, b, c, d])
    }
}

/// Compare spectral and spatial seeds, rejecting widely separated near-equal peaks.
///
/// # Errors
///
/// Returns a device error or an empty search result.
async fn seed(
    pair: &mut Pair,
    coords: Coordinates,
    area: ScoreArea,
) -> Result<(Parameters, bool), String> {
    let step = (coords.span / 32.0).round().clamp(3.0, 6.0);
    let mut trials = Vec::new();
    for y in -4_i16..=4 {
        for x in -4_i16..=4 {
            trials.push(Parameters([
                f32::from(x) * step,
                f32::from(y) * step,
                0.0,
                0.0,
                0.0,
                0.0,
            ]));
        }
    }
    for &[dx, dy] in pair.spectral_seeds().await? {
        trials.push(Parameters([dx, dy, 0.0, 0.0, 0.0, 0.0]));
    }
    let maps = trials
        .iter()
        .map(|&p| coords.convert(Model::Translation, p))
        .collect::<Result<Vec<_>, _>>()?;
    let scores = pair.correlation(&maps, SEARCH_STRIDE, area).await?;
    let (&chosen, &score) = trials
        .iter()
        .zip(&scores)
        .max_by(|(_, a), (_, b)| a.total_cmp(b))
        .ok_or("registration search returned no candidates")?;
    let Parameters([x, y, ..]) = chosen;
    let ambiguous = score >= MIN_CORRELATION
        && trials
            .iter()
            .zip(&scores)
            .any(|(&Parameters([u, v, ..]), &other)| {
                ((x - u).abs() > 2.0 * step || (y - v).abs() > 2.0 * step) && score - other < 0.001
            });
    Ok((chosen, ambiguous))
}

/// Numeric context shared by fits on the same proxy level.
struct Refiner {
    /// Prepared device luma and scoring operations.
    pair: Pair,
    /// Center and scale used for geometric constraints.
    coordinates: Coordinates,
    /// Active model coefficients.
    model: Model,
    /// Sampling region to optimize before validating over the whole frame.
    area: ScoreArea,
    /// Both images have enough detail to try the interior first.
    interior: bool,
    /// Both luma planes contain identical samples.
    identical: bool,
}

impl Refiner {
    /// Estimate and validate a map in proxy coordinates.
    /// # Errors
    /// Returns a geometry or device scoring failure.
    async fn fit(&mut self, prior: Option<Parameters>) -> Result<PairFit, String> {
        let baseline = one(&self
            .pair
            .correlation(&[Affine::IDENTITY], REFINEMENT_STRIDE, self.area)
            .await?)?;
        if baseline >= 0.9998 && self.identical {
            return Ok(PairFit::UNCHANGED);
        }
        let initial = if let Some(parameters) = prior {
            parameters
        } else {
            let (parameters, ambiguous) = seed(&mut self.pair, self.coordinates, self.area).await?;
            if ambiguous {
                return Ok(PairFit::rejected(AlignmentIssue::Ambiguous));
            }
            parameters
        };
        let starting = self.model_seed(initial).await?;
        let direct = if self.model == Model::Affine && self.interior {
            self.direct_affine(starting, baseline).await.ok().flatten()
        } else {
            None
        };
        let parameters = if let Some(parameters) = direct {
            parameters
        } else {
            self.run(starting, baseline).await?
        };
        let chosen = self.coordinates.convert(self.model, parameters)?;
        let [original, score] = self
            .pair
            .compare_on_support(chosen, REFINEMENT_STRIDE)
            .await?;
        let improvement = score - original;
        let removed = improvement / (1.0 - original).max(MIN_MEASURABLE_GAIN);
        if score < MIN_CORRELATION
            || improvement < MIN_MEASURABLE_GAIN
            || removed < MIN_ERROR_REDUCTION
        {
            let stationary = original >= 0.9998
                && (chosen == Affine::IDENTITY
                    || one(&self
                        .pair
                        .correlation(&[Affine::IDENTITY], REFINEMENT_STRIDE, ScoreArea::Whole)
                        .await?)?
                        >= 0.9998);
            return Ok(if stationary {
                PairFit::UNCHANGED
            } else {
                PairFit::rejected(AlignmentIssue::WeakMatch)
            });
        }
        if !is_plausible(chosen, self.coordinates) {
            return Ok(PairFit::rejected(AlignmentIssue::MotionLimit));
        }
        let Parameters([dx, dy, ..]) = parameters;
        if dx.abs().max(dy.abs()) >= f32::from(REFINEMENT_STRIDE) {
            let repeated = one(&self
                .pair
                .reference_correlation(&[chosen], REFINEMENT_STRIDE)
                .await?)?;
            let advantage = ((1.0 - repeated) * MIN_ERROR_REDUCTION)
                .clamp(MIN_MEASURABLE_GAIN, MAX_REPEAT_ADVANTAGE);
            if score <= repeated + advantage {
                return Ok(PairFit::rejected(AlignmentIssue::Ambiguous));
            }
        }
        Ok(PairFit {
            estimate: Estimate {
                transform: chosen,
                confidence: score * removed,
                stationary: false,
            },
            issue: None,
        })
    }

    /// Probe isotropic scale for an affine fit before refining the individual coefficients.
    /// # Errors
    /// Returns a device or transform error.
    #[expect(
        clippy::many_single_char_names,
        reason = "the candidate parameters are read in coefficient order"
    )]
    async fn model_seed(&mut self, start: Parameters) -> Result<(Parameters, f32), String> {
        let Parameters([x, y, a, b, c, d]) = start;
        let mut trials = vec![start];
        if self.model == Model::Affine {
            let step = self.coordinates.span * 0.025;
            for scale in [-step, 0.0, step] {
                trials.push(Parameters([x, y, a + scale, b, c, d + scale]));
            }
        }
        let scores = self.scores(&trials).await?;
        trials
            .into_iter()
            .zip(scores)
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .ok_or_else(|| "Input supplied no registration seed.".into())
    }

    /// Map and evaluate a batch of refinement candidates.
    ///
    /// # Errors
    ///
    /// Returns a map error or device scoring failure.
    async fn scores(&mut self, candidates: &[Parameters]) -> Result<Vec<f32>, String> {
        let maps = candidates
            .iter()
            .map(|&p| self.coordinates.convert(self.model, p))
            .collect::<Result<Vec<_>, _>>()?;
        self.pair
            .correlation(&maps, REFINEMENT_STRIDE, self.area)
            .await
    }

    /// Refine the seeded affine and photometric model before sampling it densely.
    /// # Errors
    /// Returns an invalid proposed map or a device measurement error.
    async fn direct_affine(
        &mut self,
        (mut parameters, seed_score): (Parameters, f32),
        baseline: f32,
    ) -> Result<Option<Parameters>, String> {
        let mut gain = 1.0_f32;
        let mut bias = 0.0_f32;
        for _ in 0..8_u8 {
            let map = self.coordinates.convert(Model::Affine, parameters)?;
            if !is_plausible(map, self.coordinates) {
                return Ok(None);
            }
            let evidence = self.pair.affine_update(map, gain, bias, self.area).await?;
            let Some([dx, dy, xx, xy, yx, yy, dg, db]) = solve_affine_update(&evidence) else {
                return Ok(None);
            };
            let corrections = [dx, dy, xx, xy, yx, yy];
            for (value, delta) in parameters.0.iter_mut().zip(corrections) {
                *value += delta.clamp(-2.0, 2.0);
            }
            gain += dg.clamp(-0.25, 0.25);
            bias += db.clamp(-0.125, 0.125);
            if !(0.25..=4.0).contains(&gain) || bias.abs() > 1.0 {
                return Ok(None);
            }
            if corrections.into_iter().fold(0.0_f32, |v, d| v.max(d.abs())) < 0.025
                && dg.abs().max(db.abs()) < 0.002
            {
                break;
            }
        }
        let score = one(&self.scores(&[parameters]).await?)?;
        // The faster proposal still passes the normal shared-support validation.
        Ok(
            (score >= seed_score.max(baseline + MIN_MEASURABLE_GAIN).max(0.94))
                .then_some(parameters),
        )
    }

    /// Refine translation and model coefficients at progressively finer steps.
    ///
    /// # Errors
    ///
    /// Returns a geometry or device scoring error.
    async fn run(
        &mut self,
        (seed, mut score): (Parameters, f32),
        baseline: f32,
    ) -> Result<Parameters, String> {
        let mut parameters = seed;
        if score < baseline {
            parameters = Parameters::default();
            score = baseline;
        }
        for step in [4.0, 2.0, 1.0, 0.5, 0.25, 0.125] {
            for _ in 0..7_usize {
                let Some((next, next_score)) = self.improve(parameters, score, step).await? else {
                    break;
                };
                parameters = next;
                score = next_score;
            }
        }
        Ok(parameters)
    }

    /// Probe each active axis and try a combined quadratic step.
    ///
    /// # Errors
    ///
    /// Returns a bad-model or device scoring error.
    async fn improve(
        &mut self,
        current: Parameters,
        score: f32,
        step: f32,
    ) -> Result<Option<(Parameters, f32)>, String> {
        let mut probes = Vec::new();
        for axis in 0..self.model.parameters() {
            for direction in [-1.0_f32, 1.0] {
                let mut trial = current;
                let value = trial
                    .0
                    .get_mut(axis)
                    .ok_or("registration model parameter is missing")?;
                *value = direction.mul_add(step, *value);
                probes.push(trial);
            }
        }
        let neighbors = self.scores(&probes).await?;
        let (pairs, _) = neighbors.as_chunks::<2>();
        let fraction = |&[left, right]: &[f32; 2]| {
            let curvature = 2.0_f32.mul_add(score, -(left + right));
            if curvature > 1e-6 {
                ((right - left) / (2.0_f32 * curvature)).clamp(-1.0, 1.0)
            } else if right > left {
                1.0
            } else {
                -1.0
            }
        };
        let mut combined = current;
        let mut half = current;
        for ((full, damped), displacement) in combined
            .0
            .iter_mut()
            .zip(&mut half.0)
            .zip(pairs.iter().map(fraction))
        {
            *full = step.mul_add(displacement, *full);
            *damped = (0.5 * step).mul_add(displacement, *damped);
        }
        let refinement = [combined, half];
        let refined_scores = self.scores(&refinement).await?;
        Ok(probes
            .into_iter()
            .zip(neighbors)
            .chain(refinement.into_iter().zip(refined_scores))
            .filter(|&(_, next_score)| next_score > score + 1e-6)
            .max_by(|(_, a), (_, b)| a.total_cmp(b)))
    }
}

/// Recover an affine and photometric update from the packed symmetric normal equation.
fn solve_affine_update(moments: &[f64; 45]) -> Option<[f32; 8]> {
    let mut matrix = [[0.0_f64; 9]; 8];
    let mut remaining = moments.iter().copied();
    for row in 0..8_usize {
        for column in row..8_usize {
            let value = remaining.next()?;
            *matrix.get_mut(row)?.get_mut(column)? = value;
            *matrix.get_mut(column)?.get_mut(row)? = value;
        }
        *matrix.get_mut(row)?.last_mut()? = remaining.next()?;
    }
    if remaining.next()? < 30.0_f64 {
        return None;
    }
    let step = perspective::solve_matrix(matrix, 8)?;
    let mut update = [0.0_f32; 8];
    for (output, input) in update.iter_mut().zip(step) {
        let rounded = num_traits::ToPrimitive::to_f32(&input)?;
        if !rounded.is_finite() {
            return None;
        }
        *output = rounded;
    }
    Some(update)
}

/// Confirm transform scale, orthogonality, skew, rotation and center drift.
fn is_plausible(map: Affine, coordinates: Coordinates) -> bool {
    let [[xx, xy, _], [yx, yy, _]] = map.matrix();
    let [u, v] = map.point(coordinates.x, coordinates.y);
    let drift = (u - coordinates.x).abs().max((v - coordinates.y).abs());
    let sx = xx.hypot(yx);
    let sy = xy.hypot(yy);
    let determinant = xx.mul_add(yy, -(xy * yx));
    let cosine = xx.mul_add(xy, yx * yy) / (sx * sy);
    (0.82..=1.2).contains(&sx)
        && (0.82..=1.2).contains(&sy)
        && (0.85..=1.18).contains(&(sx / sy))
        && cosine.abs() <= 0.15
        && (0.7..=1.45).contains(&determinant)
        && xy.abs().max(yx.abs()) <= 0.195
        && drift <= coordinates.span * 0.65
}

/// Require exactly one score for a single-map evaluation.
///
/// # Errors
///
/// Returns an error if no single score was returned.
fn one(scores: &[f32]) -> Result<f32, String> {
    let &[score] = scores else {
        return Err("registration did not return one candidate score".to_owned());
    };
    Ok(score)
}

#[cfg(test)]
mod tests;
