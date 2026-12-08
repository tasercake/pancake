//! Bounded subpixel registration with a conservative confidence decision.

use super::{
    ResidentRgb, frame_thumbnail,
    geometry::{Affine, Extent, Frame},
    kernels::{Pair, ScoreArea, make_luma, reduce_luma},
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
    /// Translation and rotation, with unit scale.
    Euclidean,
    /// Translation, rotation and isotropic scale.
    Similarity,
    /// Translation and a full linear map, including shear.
    Affine,
    /// Translation and bounded isotropic scale.
    Breathing,
}

impl Model {
    /// Number of active optimization parameters.
    const fn parameters(self) -> usize {
        match self {
            Self::Translation => 2,
            Self::Euclidean | Self::Breathing => 3,
            Self::Similarity => 4,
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
    /// Independent alignment paths disagree on the same source location.
    Inconsistent,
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
}

impl AlignmentIssue {
    /// Explain what led to original placement using the available evidence.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::LowDetail => "Too little visible detail to establish a match.",
            Self::Ambiguous => "More than one position fits the visible detail.",
            Self::WeakMatch => "The proposed motion did not match enough of the reference.",
            Self::Inconsistent => "Verified alignment paths disagree about this frame.",
            Self::MotionLimit => "The proposed motion exceeded the alignment limits.",
            Self::RegionTooSmall => "The alignment region was too small to match.",
            Self::ReferenceUnavailable => "Pancake could not prepare the alignment reference.",
            Self::FitUnavailable => "Pancake could not finish calculating the alignment.",
            Self::WarpUnavailable => "Pancake could not apply the fitted alignment to this image.",
            Self::DifferentFraming => "The frame and matching grid use different aspect ratios.",
            Self::CoverageUnavailable => {
                "The fitted frame needs more working memory to blend its partial coverage."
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
            Self::Inconsistent => {
                "Compare the fitted frame with a nearby reference or set a manual shift."
            }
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
    pub(crate) const fn rejected(issue: AlignmentIssue) -> Self {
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
    clippy::arithmetic_side_effects,
    reason = "u16 dimensions bound the area, and the longest side is nonzero"
)]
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
    let extent = Extent::new(shrink(canvas.width)?, shrink(canvas.height)?)?;
    let (pixels, resident) = make_luma(device, frame, extent, budget, retain_input).await?;
    Ok((
        Thumbnail {
            extent,
            canvas,
            pixels,
        },
        resident,
    ))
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
    max_scale_step: f32,
    max_precision: bool,
) -> Result<Estimate, String> {
    cubecl::future::block_on(estimate_pair_async(
        device,
        reference,
        source,
        model,
        max_scale_step,
        max_precision,
    ))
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
    max_scale_step: f32,
    max_precision: bool,
) -> Result<Estimate, String> {
    fit_pair(
        device,
        reference,
        source,
        model,
        max_scale_step,
        max_precision,
    )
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
    max_scale_step: f32,
    max_precision: bool,
) -> Result<PairFit, String> {
    if reference.extent != source.extent || reference.canvas != source.canvas {
        return Err("registration thumbnails must share the same canvas".to_owned());
    }
    if !max_scale_step.is_finite() || max_scale_step <= 0.0 || max_scale_step >= 1.0 {
        return Err("max scale step must be finite and between zero and one".to_owned());
    }
    let options = FitOptions {
        model,
        max_scale_step,
        max_precision,
    };
    let initial = fit_level(device, reference, source, options, None).await?;
    let (mut fit, extent) = if initial.issue == Some(AlignmentIssue::WeakMatch)
        && let Some(recovered) = recover_coarse(device, reference, source, options).await?
    {
        recovered
    } else {
        (initial, source.extent)
    };
    if fit.estimate.transform != Affine::IDENTITY {
        fit.estimate.transform = lift_map(fit.estimate.transform, extent, source.canvas)?;
    }
    Ok(fit)
}

/// Geometric and sampling constraints shared by the levels of a fit.
#[derive(Clone, Copy)]
struct FitOptions {
    /// Geometric model allowed at every resolution.
    model: Model,
    /// Allowed breathing when that model is active.
    max_scale_step: f32,
    /// Evaluate subpixel probes on a denser grid.
    max_precision: bool,
}

/// Search and validate a pair in the coordinates of a single proxy level.
/// # Errors
/// Returns invalid geometry or a device scoring failure.
async fn fit_level(
    device: &cubecl::Device,
    reference: &Thumbnail,
    source: &Thumbnail,
    FitOptions {
        model,
        max_scale_step,
        max_precision,
    }: FitOptions,
    seed_map: Option<Affine>,
) -> Result<PairFit, String> {
    let extent = reference.extent;
    if extent.width.min(extent.height) < MIN_SIDE
        || !has_detail(reference.pixels.iter().copied())
        || !has_detail(source.pixels.iter().copied())
    {
        return Ok(PairFit::rejected(AlignmentIssue::LowDetail));
    }
    let pair = Pair::new(device, &reference.pixels, &source.pixels, extent);
    let stride = if max_precision { 1 } else { 2 };
    let coordinates = Coordinates::new(extent);
    let interior = has_interior_detail(reference) && has_interior_detail(source);
    let mut search = Refiner {
        pair: &pair,
        coordinates,
        model,
        stride,
        area: if interior {
            ScoreArea::Interior
        } else {
            ScoreArea::Whole
        },
        scale_limit: (model == Model::Breathing).then_some(max_scale_step * coordinates.span),
    };
    let identical = reference.pixels == source.pixels;
    let mut fit = search.fit(max_precision, identical, seed_map).await?;
    if interior
        && matches!(
            fit.issue,
            Some(AlignmentIssue::WeakMatch | AlignmentIssue::Ambiguous)
        )
    {
        search.area = ScoreArea::Whole;
        fit = search.fit(max_precision, identical, seed_map).await?;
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
    options: FitOptions,
) -> Result<Option<(PairFit, Extent)>, String> {
    let options = FitOptions {
        max_precision: true,
        ..options
    };
    let mut reduced = Vec::<(Thumbnail, Thumbnail)>::new();
    for _ in 0..MAX_COARSE_LEVELS {
        let (fixed, moving) = reduced.last().map_or((reference, source), |(a, b)| (a, b));
        let [w, h] = [
            fixed.extent.width.div_ceil(2),
            fixed.extent.height.div_ceil(2),
        ];
        if w.min(h) < MIN_SIDE {
            break;
        }
        let extent = Extent::new(usize::from(w), usize::from(h))?;
        let a = fixed.reduce(device, extent).await?;
        let b = moving.reduce(device, extent).await?;
        let fit = fit_level(device, &a, &b, options, None).await?;
        if fit.estimate.confidence > 0.0 {
            let reverse = fit_level(device, &b, &a, options, None).await?;
            if reverse.estimate.confidence > 0.0
                && consistent_at_corners(
                    fit.estimate.transform,
                    reverse.estimate.transform,
                    extent,
                )?
            {
                let levels = reduced
                    .iter()
                    .rev()
                    .map(|(a, b)| (a, b))
                    .chain(std::iter::once((reference, source)));
                return refine_recovered(device, levels, options, fit, extent)
                    .await
                    .map(Some);
            }
        }
        reduced.push((a, b));
    }
    Ok(None)
}

/// Conjugate a map between two grids with the same underlying image extent.
/// # Errors
/// Returns an invalid coordinate mapping.
fn lift_map(map: Affine, from: Extent, to: Extent) -> Result<Affine, String> {
    let full = [usize::from(to.width), usize::from(to.height)];
    let small = [usize::from(from.width), usize::from(from.height)];
    let down = Affine::IDENTITY.rescale_source(full, small)?;
    let up = Affine::IDENTITY.rescale_source(small, full)?;
    up.compose(map)?.compose(down)
}

/// Refine a verified coarse pose on finer data without accepting a new unrelated peak.
/// # Errors
/// Returns an invalid coordinate mapping or device error.
async fn refine_recovered<'a>(
    device: &cubecl::Device,
    levels: impl Iterator<Item = (&'a Thumbnail, &'a Thumbnail)>,
    options: FitOptions,
    mut fit: PairFit,
    mut extent: Extent,
) -> Result<(PairFit, Extent), String> {
    for (reference, source) in levels {
        let hint = lift_map(fit.estimate.transform, extent, source.extent)?;
        let finer = fit_level(device, reference, source, options, Some(hint)).await?;
        if finer.issue.is_some() || !agreement(finer.estimate.transform, hint, source.extent, 2.0) {
            continue;
        }
        let reverse = fit_level(device, source, reference, options, Some(hint.inverse()?)).await?;
        if reverse.issue.is_none()
            && consistent_at_corners(
                finer.estimate.transform,
                reverse.estimate.transform,
                source.extent,
            )?
        {
            (fit, extent) = (finer, source.extent);
        }
    }
    Ok((fit, extent))
}

impl Thumbnail {
    /// Whether a potential anchor has measurable texture on the proxy grid.
    #[must_use]
    pub(crate) fn observable(&self) -> bool {
        has_detail(self.pixels.iter().copied())
    }

    /// Compare paths over the whole canvas in the finest available proxy pixels.
    /// # Errors
    /// Returns an invalid coordinate transform.
    pub(crate) fn agrees(&self, a: Affine, b: Affine) -> Result<bool, String> {
        let a = lift_map(a, self.canvas, self.extent)?;
        let b = lift_map(b, self.canvas, self.extent)?;
        Ok(agreement(a, b, self.extent, 0.65))
    }

    /// Prefilter another level without retaining the original RGB.
    /// # Errors
    /// Returns a device or geometry error.
    async fn reduce(&self, device: &cubecl::Device, extent: Extent) -> Result<Self, String> {
        Ok(Self {
            extent,
            canvas: self.canvas,
            pixels: reduce_luma(device, &self.pixels, self.extent, extent).await?,
        })
    }
}

/// Verify both fitted directions agree over the full reduced raster.
/// # Errors
/// Returns a nonfinite composed map.
fn consistent_at_corners(forward: Affine, reverse: Affine, extent: Extent) -> Result<bool, String> {
    let cycle = reverse.compose(forward)?;
    Ok(agreement(
        cycle,
        Affine::IDENTITY,
        extent,
        COARSE_CYCLE_TOLERANCE,
    ))
}

/// Compare all corner displacements to a threshold measured in the same sample grid.
fn agreement(original: Affine, candidate: Affine, extent: Extent, tolerance: f32) -> bool {
    let right = f32::from(extent.width.saturating_sub(1));
    let bottom = f32::from(extent.height.saturating_sub(1));
    [[0.0, 0.0], [right, 0.0], [0.0, bottom], [right, bottom]]
        .into_iter()
        .all(|[column, row]| {
            let [original_x, original_y] = original.point(column, row);
            let [candidate_x, candidate_y] = candidate.point(column, row);
            (original_x - candidate_x)
                .abs()
                .max((original_y - candidate_y).abs())
                <= tolerance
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
#[expect(
    clippy::redundant_pub_crate,
    reason = "The shared job uses regional alignment without exposing it as a public API"
)]
pub(crate) async fn fit_region(
    device: &cubecl::Device,
    reference: &Thumbnail,
    source: &Thumbnail,
    model: Model,
    max_scale_step: f32,
    max_precision: bool,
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
        })
    };
    let mut fit = fit_pair(
        device,
        &crop(reference)?,
        &crop(source)?,
        model,
        max_scale_step,
        max_precision,
    )
    .await?;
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

    /// Interpret a coarser accepted map as model parameters on this grid.
    fn parameters(self, model: Model, map: Affine) -> Parameters {
        let [horizontal, vertical] = map.point(self.x, self.y);
        let [[a, b, _], [c, d, _]] = map.matrix();
        let [scale, skew, shear, vertical_scale] = match model {
            Model::Translation => [0.0; 4],
            Model::Euclidean => [c.atan2(a), 0.0, 0.0, 0.0],
            Model::Similarity => [a - 1.0, c, 0.0, 0.0],
            Model::Breathing => [a.midpoint(d) - 1.0, 0.0, 0.0, 0.0],
            Model::Affine => [a - 1.0, b, c, d - 1.0],
        };
        Parameters([
            horizontal - self.x,
            vertical - self.y,
            scale * self.span,
            skew * self.span,
            shear * self.span,
            vertical_scale * self.span,
        ])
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
            Model::Euclidean => {
                let (s, cos) = increase.sin_cos();
                [[cos - 1.0, -s], [s, cos - 1.0]]
            }
            Model::Similarity => [[increase, -slope], [slope, increase]],
            Model::Breathing => [[increase, 0.0], [0.0, increase]],
            Model::Affine => [[increase, slope], [third / self.span, fourth / self.span]],
        };
        let tx = (-da).mul_add(self.x, (-b).mul_add(self.y, dx));
        let ty = (-c).mul_add(self.x, (-dd).mul_add(self.y, dy));
        Affine::from_matrix([[1.0 + da, b, tx], [c, 1.0 + dd, ty]])
    }
}

/// Compare spectral and spatial seeds, rejecting widely separated near-equal peaks.
///
/// # Errors
///
/// Returns a device error or an empty search result.
async fn seed(
    pair: &Pair,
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
    if let Some([dx, dy]) = pair.spectral_seed().await? {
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

/// Numeric context shared across refinement levels.
struct Refiner<'a> {
    /// Prepared device luma and scoring operations.
    pair: &'a Pair,
    /// Center and scale used for geometric constraints.
    coordinates: Coordinates,
    /// Active model coefficients.
    model: Model,
    /// Pixel sampling rate used for subpixel refinement.
    stride: u16,
    /// Sampling region to optimize before validating over the whole frame.
    area: ScoreArea,
    /// Maximum edge displacement caused by breathing scale.
    scale_limit: Option<f32>,
}

impl Refiner<'_> {
    /// Estimate and validate a map in proxy coordinates.
    /// # Errors
    /// Returns a geometry or device scoring failure.
    async fn fit(
        &self,
        max_precision: bool,
        identical: bool,
        seed_map: Option<Affine>,
    ) -> Result<PairFit, String> {
        let baseline = one(&self
            .pair
            .correlation(&[Affine::IDENTITY], self.stride, self.area)
            .await?)?;
        if baseline >= 0.9998 && identical {
            return Ok(PairFit::UNCHANGED);
        }
        let first = if let Some(map) = seed_map {
            self.bounded(self.coordinates.parameters(self.model, map))
        } else {
            let (translation, ambiguous_peak) =
                seed(self.pair, self.coordinates, self.area).await?;
            if ambiguous_peak {
                return Ok(PairFit::rejected(AlignmentIssue::Ambiguous));
            }
            translation
        };
        let parameters = self
            .run(first, baseline, max_precision, seed_map.is_some())
            .await?;
        let chosen = self.coordinates.convert(self.model, parameters)?;
        let [original, score] = self.pair.compare_on_support(chosen, self.stride).await?;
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
                        .correlation(&[Affine::IDENTITY], self.stride, ScoreArea::Whole)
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
        if dx.abs().max(dy.abs()) >= f32::from(self.stride) {
            let repeated = one(&self
                .pair
                .reference_correlation(&[chosen], self.stride)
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

    /// Constrain scale before evaluating the map and before retaining the candidate.
    fn bounded(&self, parameters: Parameters) -> Parameters {
        let Parameters([dx, dy, scale, rotation, shear, vertical]) = parameters;
        self.scale_limit.map_or(parameters, |limit| {
            Parameters([
                dx,
                dy,
                scale.clamp(-limit, limit),
                rotation,
                shear,
                vertical,
            ])
        })
    }

    /// Map and evaluate a batch of refinement candidates.
    ///
    /// # Errors
    ///
    /// Returns a map error or device scoring failure.
    async fn scores(&self, candidates: &[Parameters]) -> Result<Vec<f32>, String> {
        let maps = candidates
            .iter()
            .map(|&p| self.coordinates.convert(self.model, p))
            .collect::<Result<Vec<_>, _>>()?;
        self.pair.correlation(&maps, self.stride, self.area).await
    }

    /// Refine translation and model coefficients at progressively finer steps.
    ///
    /// # Errors
    ///
    /// Returns a geometry or device scoring error.
    async fn run(
        &self,
        seed: Parameters,
        baseline: f32,
        max_precision: bool,
        refine: bool,
    ) -> Result<Parameters, String> {
        let mut score = one(&self.scores(&[seed]).await?)?;
        let mut parameters = seed;
        if score < baseline {
            parameters = Parameters::default();
            score = baseline;
        }
        let levels = [4.0, 2.0, 1.0, 0.5, 0.25, 0.125];
        let level_count = if max_precision { 6_usize } else { 5_usize };
        for step in levels
            .into_iter()
            .take(level_count)
            .skip(if refine { 2 } else { 0 })
        {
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

    /// Probe each active axis and try a combined bounded quadratic step.
    ///
    /// # Errors
    ///
    /// Returns a bad-model or device scoring error.
    async fn improve(
        &self,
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
                probes.push(self.bounded(trial));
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
        let refinement = [self.bounded(combined), self.bounded(half)];
        let refined_scores = self.scores(&refinement).await?;
        Ok(probes
            .into_iter()
            .zip(neighbors)
            .chain(refinement.into_iter().zip(refined_scores))
            .filter(|&(_, next_score)| next_score > score + 1e-6)
            .max_by(|(_, a), (_, b)| a.total_cmp(b)))
    }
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
