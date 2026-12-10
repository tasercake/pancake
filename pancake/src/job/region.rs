//! Bounded original-resolution Parfait proofs and crops of immutable renders.

use std::borrow::Cow;
use std::str::FromStr;

use crate::config::{JobSettings, MAX_INPUT_COUNT, Method};
use crate::fusion::{ParfaitAccumulator, automatic_parameters};
use crate::image_io::{Original, RgbImage};
use crate::registration::{Bounds, Coverage, Frame, Resampling, Transform, warp_with_sampling};
use crate::runtime::SelectedRuntime;

use super::registration::Alignment;
use super::stream::{Frames, copy_crop};
use super::{Activity, JobControl, JobError, Stage, settle};

#[cfg(all(test, not(target_family = "wasm")))]
mod tests;

/// Cap requested 1:1 proof data independently of full-frame admission.
const MAX_PIXELS: usize = 1_048_576;
/// Default comparison width and height, each still subject to actual overlap.
const DEFAULT_SIDE: usize = 512;

/// A bounded rectangle in zero-based absolute capture-canvas coordinates.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProofRegion(Bounds);

impl ProofRegion {
    /// Validate nonempty, addressable coordinates and the 1,048,576-pixel limit.
    /// # Errors
    /// Returns an invalid or excessive proof rectangle.
    pub fn new([x, y, width, height]: [usize; 4]) -> Result<Self, String> {
        let bounds = Bounds::new(x, y, width, height)?;
        if width.saturating_mul(height) > MAX_PIXELS {
            return Err("Choose a proof region of at most 1,048,576 pixels.".into());
        }
        Ok(Self(bounds))
    }

    /// Absolute coordinates in column, row, width and height order.
    #[must_use]
    pub const fn bounds(self) -> Bounds {
        self.0
    }

    /// Center a starting selection in the shared delivered region.
    /// # Errors
    /// Returns an error if the saved renders have no common pixels.
    pub fn centered(left: Bounds, right: Bounds) -> Result<Self, String> {
        let x = left.x().max(right.x());
        let y = left.y().max(right.y());
        let width = far_x(left).min(far_x(right)).saturating_sub(x);
        let height = far_y(left).min(far_y(right)).saturating_sub(y);
        if width == 0 || height == 0 {
            return Err("These renders have no common crop to compare.".into());
        }
        let selected_width = width.min(DEFAULT_SIDE);
        let selected_height = height.min(DEFAULT_SIDE);
        Self::new([
            x.saturating_add(width.saturating_sub(selected_width) / 2),
            y.saturating_add(height.saturating_sub(selected_height) / 2),
            selected_width,
            selected_height,
        ])
    }

    /// Check that a view can display every requested pixel at its original position.
    /// # Errors
    /// Returns an error if any of the selected region lies outside the view.
    pub fn check_within(self, source: Bounds) -> Result<(), String> {
        if self.0.x() < source.x()
            || self.0.y() < source.y()
            || far_x(self.0) > far_x(source)
            || far_y(self.0) > far_y(source)
        {
            return Err("The proof region must lie inside every image being reviewed.".into());
        }
        Ok(())
    }

    /// Copy exact pixels from a completed render without changing it or its crop.
    /// # Errors
    /// Returns invalid crop placement or a bounded allocation error.
    pub fn copy_pixels(self, image: &RgbImage, crop: Bounds) -> Result<RgbImage, String> {
        self.check_within(crop)?;
        if [image.width(), image.height()] != [crop.width(), crop.height()] {
            return Err("The saved crop does not match the render's pixel dimensions.".into());
        }
        copy_crop(image, crop, self.0)
    }

    /// Keep artificial regional boundaries outside the support of the selected pixels.
    /// # Errors
    /// Returns a rectangle outside the source's full working canvas.
    fn with_context(self, canvas: Bounds, halo: usize) -> Result<Bounds, String> {
        self.check_within(canvas)?;
        let x = self.0.x().saturating_sub(halo).max(canvas.x());
        let y = self.0.y().saturating_sub(halo).max(canvas.y());
        let right = far_x(self.0).saturating_add(halo).min(far_x(canvas));
        let bottom = far_y(self.0).saturating_add(halo).min(far_y(canvas));
        Bounds::new(x, y, right.saturating_sub(x), bottom.saturating_sub(y))
    }
}

impl FromStr for ProofRegion {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let [x, y, width, height] = text
            .split(',')
            .map(str::trim)
            .map(str::parse::<usize>)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| "Enter four integers for column, row, width and height.")?
            .try_into()
            .map_err(|_| "Enter four integers for column, row, width and height.")?;
        Self::new([x, y, width, height])
    }
}

/// Exclusive right edge of addressable capture bounds.
fn far_x(bounds: Bounds) -> usize {
    bounds.x().saturating_add(bounds.width())
}

/// Exclusive lower edge of addressable capture bounds.
fn far_y(bounds: Bounds) -> usize {
    bounds.y().saturating_add(bounds.height())
}

/// Settings for an independent region render with an ordered source loader.
#[derive(Clone, Copy, Debug)]
pub struct Request<'a> {
    /// Current stack settings, interpreted on the full capture canvas.
    pub settings: &'a JobSettings,
    /// Requested output in the same absolute coordinates as the full stack.
    pub region: ProofRegion,
    /// Ordered number of included originals.
    pub frames: usize,
    /// Bounded budget for the current source, geometry and regional fusion.
    pub working_bytes: usize,
}

/// Actual geometry and budgets shared by all frames of one proof.
struct Plan {
    /// First capture's full dimensions used by the registration estimator.
    canvas: Bounds,
    /// Region including full-resolution boundary context, in the full canvas.
    context: Bounds,
    /// Effective focus stencil width derived from the full source geometry.
    kernel: u32,
    /// Effective registration reduction factor derived from the full source.
    factor: u32,
    /// Reconstruction rule used by the full stack for registered frames.
    sampling: Resampling,
    /// Budget reserved for source normalization and the single frame warp.
    registration_bytes: usize,
    /// Budget reserved for regional Parfait working planes.
    fusion_bytes: usize,
}

impl Plan {
    /// Keep automatic parameters tied to the capture rather than the proof rectangle.
    /// # Errors
    /// Returns invalid canvas, crop, sizing parameters or resource allowances.
    fn new(request: Request<'_>, first: &RgbImage) -> Result<Self, String> {
        let [width, height] = [first.width(), first.height()];
        let canvas = Bounds::new(0, 0, width, height)?;
        let (kernel, factor) = if request.settings.auto {
            let automatic = automatic_parameters(width, height, request.frames)?;
            (
                u32::try_from(automatic.kernel_size).map_err(message)?,
                u32::try_from(automatic.alignment_scale_factor).map_err(message)?,
            )
        } else {
            (request.settings.kernel_size, request.settings.scale_factor)
        };
        let halo = ParfaitAccumulator::context_halo(u16::try_from(kernel).map_err(message)?);
        let context = request.region.with_context(canvas, halo)?;
        let area = context.width().saturating_mul(context.height());
        let fusion_bytes =
            ParfaitAccumulator::minimum_bytes(area, u16::try_from(kernel).map_err(message)?);
        let registration_bytes = request
            .working_bytes
            .checked_sub(
                fusion_bytes.saturating_add(Coverage::working_bytes(context).saturating_mul(3)),
            )
            .ok_or("The proof exceeds the working-data budget. Choose a smaller region.")?;
        let bytes = size_of_val(first.samples());
        if bytes > registration_bytes {
            return Err(
                "The capture cannot be decoded within the proof working-data budget.".into(),
            );
        }
        Ok(Self {
            canvas,
            context,
            kernel,
            factor,
            sampling: request.settings.alignment_resampling,
            registration_bytes,
            fusion_bytes,
        })
    }
}

/// Qualify a native device against the proof's own working set and caller ceiling.
/// # Errors
/// Returns invalid geometry or insufficient space for the source and focus stencil.
#[cfg(not(target_family = "wasm"))]
fn native_budget(request: Request<'_>, first: &RgbImage) -> Result<usize, String> {
    let plan = Plan::new(request, first)?;
    let regional_fusion = request
        .working_bytes
        .saturating_sub(plan.registration_bytes);
    let regional_rgb = plan
        .context
        .width()
        .saturating_mul(plan.context.height())
        .saturating_mul(size_of::<[f32; 3]>());
    // Cover a retained first frame, a fresh decode and upload, and the worst
    // staging layout for one warp while sharing room for reference proxies.
    let registration = size_of_val(first.samples())
        .saturating_mul(3)
        .saturating_add(regional_rgb.saturating_mul(5))
        .saturating_add(32 * 1024 * 1024);
    Ok(request
        .working_bytes
        .min(regional_fusion.saturating_add(registration)))
}

/// Display one source-resolution Parfait region while streaming the original frames.
///
/// Registration is estimated in the full capture canvas, then only the region
/// and its required filter context are warped and fused. Crop and artifact
/// delivery choices belong to full stack jobs.
///
/// # Errors
/// Returns cancellation, a geometry or device limit, incompatible settings,
/// or a decode, registration, or numerical failure.
#[expect(
    clippy::future_not_send,
    reason = "The decoder and runtime are owned by the calling worker"
)]
pub async fn render(
    request: Request<'_>,
    runtime: &SelectedRuntime,
    control: &JobControl,
    mut load: impl AsyncFnMut(usize) -> Result<RgbImage, String>,
) -> Result<RgbImage, JobError> {
    request.settings.validate()?;
    if request.settings.method != Method::Parfait
        || request.settings.slab_size != 0
        || request.settings.check_frames
    {
        return Err("Regional proof requires Parfait with Slabs turned off.".into());
    }
    if !u32::try_from(request.frames).is_ok_and(|count| (2..=MAX_INPUT_COUNT).contains(&count)) {
        return Err("Choose at least two included frames for the proof.".into());
    }
    runtime.check_job_budget(request.working_bytes)?;
    control.claim(request.frames)?;
    let mut frames = Frames {
        count: request.frames,
        load: async |index| load(index).await.map(Original::Rgb),
    };
    let outcome = render_frames(request, runtime, control, &mut frames).await;
    settle(control, outcome)
}

/// Run a regional proof using the same ordered file descriptors as a native stack.
/// # Errors
/// Returns input, runtime, geometry, or cancellation errors.
#[cfg(not(target_family = "wasm"))]
pub fn render_files(
    config: &crate::config::JobConfig,
    options: &super::Options,
    control: &JobControl,
    region: ProofRegion,
) -> Result<RgbImage, JobError> {
    let source = |index: usize| {
        let path = config
            .inputs()
            .get(index)
            .ok_or("Missing proof frame.")?
            .as_path();
        crate::image_io::decode(path).map_err(|error| super::original_failure(path, &error))
    };
    let first = source(0)?;
    let dimensions = [first.width(), first.height()];
    let request = Request {
        settings: config.settings(),
        region,
        frames: config.inputs().len(),
        working_bytes: options.working_bytes,
    };
    let working_bytes = native_budget(request, &first)?;
    let runtime = super::choose_runtime(config.settings(), options, working_bytes, dimensions)?;
    let mut first = Some(first);
    let request = Request {
        working_bytes,
        ..request
    };
    cubecl::future::block_on(render(request, &runtime, control, async |index| {
        if index == 0
            && let Some(image) = first.take()
        {
            return Ok(image);
        }
        source(index)
    }))
}

/// Execute registered fusion within a checked region and publish only after completion.
/// # Errors
/// Returns cancellation or a decode, geometry, registration or device failure.
#[expect(
    clippy::future_not_send,
    reason = "The control, device, and asynchronous input loader share one execution thread"
)]
async fn render_frames(
    request: Request<'_>,
    runtime: &SelectedRuntime,
    control: &JobControl,
    frames: &mut Frames<impl AsyncFnMut(usize) -> Result<Original, String>>,
) -> Result<RgbImage, JobError> {
    control.checkpoint_async(Stage::Decode).await?;
    let initial = (frames.load)(0).await?.into_rgb()?;
    let metadata = initial.metadata.clone();
    let color = crate::color::WorkingColor::new(&initial)?;
    let plan = Plan::new(request, &initial)?;
    let device = runtime.device();
    let mut accumulator = ParfaitAccumulator::new(
        device,
        plan.context.width(),
        plan.context.height(),
        plan.kernel,
        plan.fusion_bytes,
    )?;
    let mut alignment = Alignment::new(
        device,
        request.settings,
        frames,
        plan.canvas,
        plan.factor,
        plan.registration_bytes,
        control,
    )
    .await?;
    let mut initial = Some(initial);
    let mut grayscale = true;
    control.plan_work(frames.count)?;
    for index in 0..frames.count {
        control
            .checkpoint_at_async(
                Stage::Decode,
                Some(Activity {
                    frame: Some(index),
                    slab: None,
                }),
            )
            .await?;
        let source = if let Some(first) = initial.take() {
            Original::Rgb(first)
        } else {
            (frames.load)(index).await?
        };
        grayscale &= source.is_grayscale_array();
        let image = color.normalize(source)?.into_rgb()?;
        if [image.width(), image.height()] != [plan.canvas.width(), plan.canvas.height()] {
            return Err(
                "Regional proof requires every original to have the same upright dimensions."
                    .into(),
            );
        }
        alignment
            .check(device, index, Ok(&image), plan.registration_bytes, control)
            .await?;
        let map = alignment
            .last_transform()
            .ok_or("Missing proof registration.")?;
        let coverage = Coverage::union(plan.context, [(map, [image.width(), image.height()])])?;
        let pixels = sample_region(device, &image, map, &plan).await?;
        control.checkpoint_async(Stage::Fuse).await?;
        accumulator
            .add_normalized_frame(Cow::Owned(pixels), None, &coverage, false)
            .await?;
        control.complete_checked_frame(alignment.frame_finding(index))?;
    }
    control.checkpoint_async(Stage::Finalize).await?;
    let (pixels, _) = accumulator.finish_async().await?;
    let mut image = RgbImage::new(plan.context.width(), plan.context.height(), pixels)?;
    if grayscale {
        image.mark_grayscale_array();
    } else {
        image.set_icc_profile(Some(color.tag()?));
    }
    image.metadata = metadata;
    let image = request.region.copy_pixels(&image, plan.context)?;
    runtime.synchronize_async().await.map_err(message)?;
    control.commit()?;
    Ok(image)
}

/// Use the full job's sampler for changed geometry and direct copying for identity.
/// # Errors
/// Returns an invalid frame, sampling or allocation error.
async fn sample_region(
    device: &cubecl::Device,
    image: &RgbImage,
    map: Transform,
    plan: &Plan,
) -> Result<Vec<f32>, String> {
    if map == Transform::IDENTITY {
        return copy_crop(image, plan.canvas, plan.context).map(RgbImage::into_samples);
    }
    let frame = Frame::new(image.width(), image.height(), image.samples())?;
    warp_with_sampling(
        device,
        frame,
        map,
        plan.context,
        plan.registration_bytes,
        plan.sampling,
    )
    .await
}

/// Preserve the diagnostic through the proof's platform-neutral boundary.
fn message(error: impl std::fmt::Display) -> String {
    error.to_string()
}
