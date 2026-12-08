//! Bounded streaming from ordered sources to one full-precision numerical result.

use std::time::Duration;
#[cfg(not(target_family = "wasm"))]
use std::time::Instant;
use std::{borrow::Cow, ops::Range};
#[cfg(target_family = "wasm")]
use web_time::Instant;

use crate::config::{AlignmentMode, JobSettings, Method};
use crate::fusion::advanced::{
    AdvancedAccumulator, AdvancedMethod, automatic_parameters, slab_ranges,
};
use crate::fusion::{FocusAccumulator, FocusMethod, FocusTracking, sharpness_async};
use crate::image_io::{Original, RgbImage};
use crate::registration::{Bounds, ResidentRgb, symmetric_crop};
use crate::result_view::{DepthEstimator, DepthMap};
use crate::runtime::SelectedRuntime;

use super::registration::{Alignment, SourceMap};
use super::{Activity, JobControl, JobError, JobSnapshot, JobState, LivePreview, Stage};

use inspection::{Inspection, Mode, SlabWeights};

mod inspection;

#[cfg(test)]
mod tests;

/// Ordered originals with one asynchronous decode in flight.
pub(super) struct Frames<Load> {
    /// Number of originals.
    pub(super) count: usize,
    /// Decode an original by its stable zero-based index.
    pub(super) load: Load,
}

/// Logical budget and optional display computation for this request.
#[derive(Clone, Copy, Debug)]
pub(super) struct Resources {
    /// Available storage for registration, fusion and depth evidence.
    pub(super) bytes: usize,
    /// Whether to retain a bounded relative depth result.
    pub(super) preview_depth: bool,
    /// Whether the caller wants true frame attribution.
    pub(super) inspect_source: bool,
}

/// Send completed counters and sample a bounded composite when it can be shown.
pub(super) struct Updates<'a, Progress> {
    /// Existing frame-completion callback used by headless consumers.
    progress: Progress,
    /// Best-effort display subscriber for a graphical consumer.
    preview: Option<&'a mut dyn FnMut(LivePreview)>,
    /// Last published capture used to cap expensive readbacks.
    last_capture: Option<Instant>,
}

impl<'a, Progress: FnMut(JobSnapshot)> Updates<'a, Progress> {
    /// Keep preview readbacks entirely optional.
    pub(super) const fn new(
        progress: Progress,
        preview: Option<&'a mut dyn FnMut(LivePreview)>,
    ) -> Self {
        Self {
            progress,
            preview,
            last_capture: None,
        }
    }

    /// Check the cadence only after a real blend with its source already released.
    #[expect(
        clippy::future_not_send,
        reason = "The preview subscriber and device are owned by this job"
    )]
    async fn capture(&mut self, accumulator: &Accumulator, canvas: Bounds, snapshot: JobSnapshot) {
        let Some(publish) = &mut self.preview else {
            return;
        };
        if snapshot.state != JobState::Running
            || snapshot.stop_requested
            || snapshot.completed >= snapshot.total
            || self
                .last_capture
                .is_some_and(|last| last.elapsed() < Duration::from_millis(250))
        {
            return;
        }
        match accumulator.preview().await {
            Ok(Some(raster)) => {
                self.last_capture = Some(Instant::now());
                publish(LivePreview {
                    snapshot,
                    canvas,
                    size: raster.size,
                    pixels: raster.pixels,
                });
            }
            Ok(None) => {}
            Err(_) => self.preview = None,
        }
    }
}

/// Geometry, budget partitions, and derived parameters for a stack.
#[derive(Debug)]
struct Plan {
    /// Record the source transfer independently of numerical kernel behavior.
    encoded_color: bool,
    /// Common first-frame dimensions and zero crop origin.
    canvas: Bounds,
    /// Slab input ranges, or one original range without slabbing.
    slabs: Vec<Range<usize>>,
    /// Effective focus measurement window width.
    kernel_size: usize,
    /// Effective pyramid depth for multiscale methods.
    pyramid_levels: usize,
    /// Effective registration proxy scale factor.
    scale_factor: u32,
    /// Budget for one active accumulator, including its submitted frame.
    accumulator_bytes: usize,
    /// Budget for source normalization and registration staging.
    registration_bytes: usize,
    /// Full logical budget after active accumulators have been released.
    working_bytes: usize,
    /// Provenance is collected for a pass over the original frames.
    inspect_source: bool,
    /// Attribution between slab passes when the additional data fits.
    slab_inspection: Option<Mode>,
}

impl Plan {
    /// Account for simultaneous registration, current slab and final statistics.
    ///
    /// # Errors
    ///
    /// Returns dimension, parameter, or addressability errors.
    fn new(
        settings: &JobSettings,
        count: usize,
        first: &RgbImage,
        resources: Resources,
    ) -> Result<Self, String> {
        let [width, height] = [first.width(), first.height()];
        let (kernel_size, pyramid_levels, scale_factor) = if settings.auto {
            let auto = automatic_parameters(width, height, count)?;
            (
                auto.kernel_size,
                auto.pyramid_levels,
                u32::try_from(auto.alignment_scale_factor).map_err(|error| error.to_string())?,
            )
        } else {
            (
                to_usize(settings.kernel_size)?,
                to_usize(settings.pyramid_levels)?,
                settings.scale_factor,
            )
        };
        let slab_size = if settings.method == Method::ExposureFusion {
            0
        } else {
            to_usize(settings.slab_size)?
        };
        let slab_overlap = to_usize(settings.slab_overlap)?;
        let slabs = slab_ranges(count, slab_size, slab_overlap)?;
        let canvas = Bounds::new(0, 0, width, height)?;
        let preview_bytes = if resources.preview_depth {
            DepthEstimator::working_bytes(canvas)
        } else {
            0
        };
        let bytes = resources
            .bytes
            .checked_sub(preview_bytes)
            .ok_or("depth preview working-data budget exceeded")?;
        let registration_bytes = bytes.div_ceil(4);
        let fusion_bytes = bytes.saturating_sub(registration_bytes);
        let mut accumulator_bytes = if slabs.len() > 1 {
            fusion_bytes.checked_div(2).ok_or("invalid slab budget")?
        } else {
            fusion_bytes
        };
        let inspect_source = resources.inspect_source
            && settings.method.supports_source_attribution()
            && slabs.len() == 1;
        let slab_inspection = if resources.inspect_source && slabs.len() > 1 {
            let area = width
                .checked_mul(height)
                .ok_or("Source map area overflow.")?;
            let method = match settings.method {
                Method::DepthMap => Some(Mode::DepthMap),
                Method::Parfait => Some(Mode::Parfait),
                _ => None,
            };
            method.filter(|mode| {
                if let Ok(window) = u16::try_from(kernel_size)
                    && let Some(reserved) =
                        mode.reserve(area, window, fusion_bytes, slab_size, slab_overlap)
                {
                    accumulator_bytes = reserved;
                    true
                } else {
                    false
                }
            })
        } else {
            None
        };
        Ok(Self {
            encoded_color: first.sample_encoding() != crate::image_io::SampleEncoding::Float,
            canvas,
            slabs,
            kernel_size,
            pyramid_levels,
            scale_factor,
            accumulator_bytes,
            registration_bytes,
            working_bytes: bytes,
            inspect_source,
            slab_inspection,
        })
    }
}

/// A method-specific accumulation state using the same selected runtime.
#[derive(Debug)]
enum Accumulator {
    /// Contextual or local focus weighting, or the strongest focus source.
    Focus(Box<FocusAccumulator>),
    /// Multiscale Laplacian, Hybrid, or four-frame exposure batches.
    Advanced(Box<AdvancedAccumulator>),
}

impl Accumulator {
    /// Select one of the shared numerical implementations.
    ///
    /// # Errors
    ///
    /// Returns shape, settings or budget validation errors.
    fn new(
        device: &cubecl::Device,
        plan: &Plan,
        method: Method,
        tracking: FocusTracking,
    ) -> Result<Self, String> {
        let constructor = |algorithm| {
            AdvancedAccumulator::new(
                device,
                plan.canvas.width(),
                plan.canvas.height(),
                algorithm,
                plan.kernel_size,
                plan.pyramid_levels,
                plan.accumulator_bytes,
            )
            .map(|advanced| Self::Advanced(Box::new(advanced)))
        };
        let focus = match method {
            Method::Laplacian => return constructor(AdvancedMethod::Laplacian),
            Method::Hybrid => return constructor(AdvancedMethod::Hybrid),
            Method::ExposureFusion => return constructor(AdvancedMethod::Exposure),
            Method::Parfait => FocusMethod::Parfait,
            Method::WeightedAverage => FocusMethod::WeightedAverage,
            Method::DepthMap => FocusMethod::DepthMap,
        };
        FocusAccumulator::for_job(
            device,
            [plan.canvas.width(), plan.canvas.height()],
            focus,
            u32::try_from(plan.kernel_size).map_err(|error| error.to_string())?,
            plan.accumulator_bytes,
            tracking,
        )
        .map(|focus| Self::Focus(Box::new(focus)))
    }

    /// Complete one real, synchronized device batch.
    ///
    /// # Errors
    ///
    /// Returns invalid sample or device completion errors.
    #[expect(
        clippy::future_not_send,
        reason = "The transferred registration upload belongs to this compute stream"
    )]
    async fn add_frame(
        &mut self,
        samples: Vec<f32>,
        resident: Option<ResidentRgb>,
        capture_weights: bool,
    ) -> Result<(), String> {
        match self {
            Self::Focus(accumulator) => {
                accumulator
                    .add_normalized_frame(Cow::Owned(samples), resident, capture_weights)
                    .await
            }
            Self::Advanced(accumulator) => {
                accumulator.add_normalized_frame(&samples, resident).await
            }
        }
    }

    /// Borrow the focus-specific evidence from an inspection-enabled pass.
    ///
    /// # Errors
    /// Returns an unsupported fusion method.
    fn focus(&self) -> Result<&FocusAccumulator, String> {
        match self {
            Self::Focus(accumulator) => Ok(accumulator),
            Self::Advanced(_) => Err("This stack cannot report focus weights.".to_owned()),
        }
    }

    /// Read back and relinquish the active device result.
    ///
    /// # Errors
    ///
    /// Returns numerical or device completion errors.
    async fn finish(self) -> Result<(Vec<f32>, Option<Vec<u32>>), String> {
        match self {
            Self::Focus(accumulator) => (*accumulator).finish_async().await,
            Self::Advanced(accumulator) => (*accumulator)
                .finish_async()
                .await
                .map(|samples| (samples, None)),
        }
    }

    /// Keep preview allocations within the drained accumulator's staging space.
    ///
    /// # Errors
    /// Returns a reconstruction or device readback failure.
    async fn preview(&self) -> Result<Option<crate::fusion::preview::PreviewRaster>, String> {
        match self {
            Self::Focus(accumulator) => accumulator.preview().await.map(Some),
            Self::Advanced(accumulator) => accumulator.preview().await,
        }
    }
}

/// Stream the original frames and retain only shared output metadata.
struct Originals<'a, Load> {
    /// Ordered decoder and source count.
    frames: &'a mut Frames<Load>,
    /// Geometry and logical budget shared by registration and fusion.
    plan: &'a Plan,
    /// Safe boundaries and authoritative progress counters for this run.
    control: &'a JobControl,
    /// Selected runtime for registration.
    device: &'a cubecl::Device,
    /// The already decoded frame that established the canvas.
    first: Option<RgbImage>,
    /// Registration proxies and compact transform evidence.
    alignment: Alignment,
    /// Optional result depth accumulated alongside RGB.
    depth: Option<DepthEstimator>,
    /// Whether registration can share the original upload with fusion.
    retain_input: bool,
    /// A profile describes unconverted code values only if every source shares it.
    common_profile: Option<Vec<u8>>,
    /// Whether every original is a grayscale array.
    grayscale_array: bool,
}

impl<Load: AsyncFnMut(usize) -> Result<Original, String>> Originals<'_, Load> {
    /// Fuse all input ranges in order, preserving confirmed previews and the final checkpoint.
    ///
    /// # Errors
    /// Returns a failed source, cancellation, fusion or attribution error.
    #[expect(
        clippy::future_not_send,
        reason = "Frame loading and live previews belong to the job owner"
    )]
    async fn fuse(
        &mut self,
        method: Method,
        updates: &mut Updates<'_, impl FnMut(JobSnapshot)>,
    ) -> Result<(Vec<f32>, Option<Vec<u32>>), JobError> {
        let plan = self.plan;
        let control = self.control;
        let mut merge = (plan.slabs.len() > 1)
            .then(|| SlabMerge::new(self.device, plan, method))
            .transpose()?;
        let mut single_slab_result = None;
        let tracking = plan.slab_inspection.map_or(
            if plan.inspect_source {
                FocusTracking::Source
            } else {
                FocusTracking::Off
            },
            Mode::slab_tracking,
        );
        let mut previous_end = 0;
        for (group, slab) in plan.slabs.iter().enumerate() {
            let slab_progress =
                (plan.slabs.len() > 1).then_some([group.saturating_add(1), plan.slabs.len()]);
            let group_activity = Activity {
                frame: None,
                slab: slab_progress,
            };
            control
                .checkpoint_at_async(Stage::Prepare, Some(group_activity))
                .await?;
            let next_start = plan
                .slabs
                .get(group.saturating_add(1))
                .map_or(slab.end, |next| next.start);
            let mut weights = (plan.slab_inspection == Some(Mode::Parfait))
                .then(|| SlabWeights::new(slab.start, previous_end, next_start));
            let mut accumulator = Accumulator::new(self.device, plan, method, tracking)?;
            self.blend(
                slab.clone(),
                slab_progress,
                &mut accumulator,
                weights.as_mut(),
                updates,
            )
            .await?;
            let stage = if slab_progress.is_some() {
                Stage::Fuse
            } else {
                Stage::Finalize
            };
            control
                .checkpoint_at_async(stage, Some(group_activity))
                .await?;
            if let Some(merge) = &mut merge {
                merge.add(slab.start, accumulator, weights, control).await?;
                updates
                    .capture(&merge.accumulator, plan.canvas, control.snapshot()?)
                    .await;
            } else {
                single_slab_result = Some(accumulator.finish().await?);
            }
            previous_end = slab.end;
        }
        control
            .checkpoint_at_async(Stage::Finalize, Some(Activity::default()))
            .await?;
        Ok(if let Some(merge) = merge {
            merge.finish().await?
        } else {
            single_slab_result.ok_or("stack produced no fusion result")?
        })
    }

    /// Accumulate one range, publishing only images with confirmed source counts.
    ///
    /// # Errors
    /// Returns a cancelled, unreadable, or failed frame.
    #[expect(
        clippy::future_not_send,
        reason = "The decoder and registration uploads stay on the job owner"
    )]
    async fn blend(
        &mut self,
        range: Range<usize>,
        slab: Option<[usize; 2]>,
        accumulator: &mut Accumulator,
        mut weights: Option<&mut SlabWeights>,
        updates: &mut Updates<'_, impl FnMut(JobSnapshot)>,
    ) -> Result<(), JobError> {
        for index in range {
            self.control
                .checkpoint_at_async(
                    Stage::Decode,
                    Some(Activity {
                        frame: Some(index),
                        slab,
                    }),
                )
                .await?;
            let image = if let Some(first) = self.first.take() {
                Original::Rgb(first)
            } else {
                (self.frames.load)(index).await?
            };
            if self.common_profile.as_deref() != image.icc_profile() {
                self.common_profile = None;
            }
            self.grayscale_array &= image.is_grayscale_array();
            let capture = weights
                .as_ref()
                .is_some_and(|weights| weights.is_shared(index));
            self.blend_source(index, image, accumulator, capture)
                .await?;
            if let Some(weights) = &mut weights
                && capture
            {
                weights.record(index, accumulator.focus()?.frame_weights().await?);
            }
            if index == self.control.snapshot()?.completed {
                self.control.complete_frame()?;
                let snapshot = self.control.snapshot()?;
                (updates.progress)(snapshot);
                if slab.is_none() {
                    updates
                        .capture(accumulator, self.plan.canvas, snapshot)
                        .await;
                }
            }
        }
        Ok(())
    }

    /// Accumulate one source, expanding compact data on the device when possible.
    /// # Errors
    /// Returns a registration, cancellation or fusion error.
    #[expect(
        clippy::future_not_send,
        reason = "The decoder and accumulation stream are owned by the job"
    )]
    async fn blend_source(
        &mut self,
        index: usize,
        image: Original,
        accumulator: &mut Accumulator,
        capture_weights: bool,
    ) -> Result<(), JobError> {
        let image = match image {
            Original::Packed(frame) => {
                if let Accumulator::Focus(focus) = &mut *accumulator
                    && self.depth.is_none()
                    && self.alignment.record_identity(index, frame.size())?
                {
                    self.control.checkpoint_async(Stage::Fuse).await?;
                    return focus
                        .add_packed_rgb16(frame, capture_weights)
                        .await
                        .map_err(JobError::from);
                }
                frame.into_rgb()?
            }
            Original::Rgb(image) => image,
        };
        let (pixels, resident) = self
            .alignment
            .normalize(
                self.device,
                index,
                image,
                self.plan.registration_bytes,
                self.control,
                self.retain_input,
            )
            .await?;
        self.control.checkpoint_async(Stage::Fuse).await?;
        if let Some(estimate) = &mut self.depth {
            estimate.add_frame(index, &pixels)?;
        }
        accumulator
            .add_frame(pixels, resident, capture_weights)
            .await?;
        Ok(())
    }
}

/// Successful pure processing before external publication.
#[derive(Debug)]
pub(super) struct Product {
    /// Full-precision result after optional crop.
    pub(super) image: RgbImage,
    /// Whether the input bracket uses encoded RGB samples.
    pub(super) encoded_color: bool,
    /// Optional preview depth extracted in the original registered canvas.
    pub(super) depth: Option<DepthMap>,
    /// Optional packed source information in the original registered canvas.
    pub(super) source_codes: Option<Vec<u32>>,
    /// Canvas shared by all normalized images.
    pub(super) canvas: Bounds,
    /// Bounds of the retained result within the original canvas.
    pub(super) crop: Bounds,
    /// Symmetric crop usable by native manual crop tools.
    pub(super) safe_crop: Option<Bounds>,
    /// Input-ordered reference-to-source matrix evidence.
    pub(super) transforms: Vec<SourceMap>,
    /// Real focus measurement computed on the completed output if requested.
    pub(super) sharpness: Option<f32>,
}

/// The second fusion pass and optional attribution composed as each slab arrives.
struct SlabMerge {
    /// Normal RGB fusion of the completed slabs.
    accumulator: Accumulator,
    /// Attribution also carries the slab's original inputs through this pass.
    inspection: Option<(Mode, Inspection)>,
}

impl SlabMerge {
    /// Allocate the running inspection map and initialize the original fusion route.
    ///
    /// # Errors
    /// Returns invalid geometry, a memory limit or a focus configuration error.
    fn new(device: &cubecl::Device, plan: &Plan, method: Method) -> Result<Self, String> {
        let inspection = plan
            .slab_inspection
            .map(|mode| {
                let area = plan
                    .canvas
                    .width()
                    .checked_mul(plan.canvas.height())
                    .ok_or("Source map area overflow.")?;
                Ok::<_, String>((mode, Inspection::new(area)?))
            })
            .transpose()?;
        let tracking = if inspection.is_some() {
            FocusTracking::SlabMerge
        } else {
            FocusTracking::Off
        };
        Ok(Self {
            accumulator: Accumulator::new(device, plan, method, tracking)?,
            inspection,
        })
    }

    /// Fuse a slab and use the real outer scores to update original-frame attribution.
    ///
    /// # Errors
    /// Returns a cancellation, device fault or invalid source readback.
    #[expect(
        clippy::future_not_send,
        reason = "Both fusion passes belong to the job owner"
    )]
    async fn add(
        &mut self,
        start: usize,
        slab: Accumulator,
        weights: Option<SlabWeights>,
        control: &JobControl,
    ) -> Result<(), JobError> {
        let parfait = if let Some(weights) = weights {
            let focus = slab.focus()?;
            Some((
                weights,
                focus.slab_winners().await?,
                focus.total_weights().await?,
            ))
        } else {
            None
        };
        let (rgb, sources) = slab.finish().await?;
        control.checkpoint_async(Stage::Fuse).await?;
        self.accumulator
            .add_frame(rgb, None, self.inspection.is_some())
            .await?;
        if let Some((mode, inspection)) = &mut self.inspection {
            let outer = self.accumulator.focus()?.frame_weights().await?;
            match mode {
                Mode::DepthMap => {
                    inspection.depth_slab(
                        start,
                        &sources.ok_or("Missing Depth map slab sources.")?,
                        &outer,
                    )?;
                }
                Mode::Parfait => {
                    let (slab_weights, winners, totals) =
                        parfait.ok_or("Missing Parfait slab sources.")?;
                    inspection.parfait_slab(slab_weights, &winners, &totals, &outer)?;
                }
            }
        }
        Ok(())
    }

    /// Return fused RGB and a source map in the same format as an unslabbed job.
    ///
    /// # Errors
    /// Returns a device fault or invalid final attribution.
    async fn finish(self) -> Result<(Vec<f32>, Option<Vec<u32>>), String> {
        let codes = if let Some((mode, inspection)) = self.inspection {
            let totals = if mode == Mode::Parfait {
                Some(self.accumulator.focus()?.total_weights().await?)
            } else {
                None
            };
            Some(inspection.finish(totals.as_deref())?)
        } else {
            None
        };
        let (rgb, _) = self.accumulator.finish().await?;
        Ok((rgb, codes))
    }
}

/// Stream original sources, keeping only reference proxies and one active frame.
///
/// # Errors
///
/// Returns cancellation, file, shape, numerical or resource failures.
#[expect(
    clippy::future_not_send,
    reason = "Frame loading and registered uploads remain on the job owner"
)]
pub(super) async fn process(
    settings: &JobSettings,
    frames: &mut Frames<impl AsyncFnMut(usize) -> Result<Original, String>>,
    first: RgbImage,
    runtime: &SelectedRuntime,
    resources: Resources,
    control: &JobControl,
    mut updates: Updates<'_, impl FnMut(JobSnapshot)>,
) -> Result<Product, JobError> {
    let device = runtime.device();
    let plan = Plan::new(settings, frames.count, &first, resources)?;
    let depth = resources
        .preview_depth
        .then(|| DepthEstimator::new(plan.canvas, frames.count))
        .transpose()?;
    let retain_input = matches!(
        settings.method,
        Method::Parfait | Method::Hybrid | Method::ExposureFusion | Method::WeightedAverage
    ) && settings.slab_size == 0;
    let alignment = Alignment::new(
        device,
        settings,
        frames,
        plan.canvas,
        plan.scale_factor,
        plan.registration_bytes,
        control,
    )
    .await?;
    control.checkpoint_async(Stage::Prepare).await?;
    let mut originals = Originals {
        frames,
        plan: &plan,
        control,
        device,
        common_profile: first.icc_profile().map(<[u8]>::to_vec),
        first: Some(first),
        alignment,
        depth,
        retain_input,
        grayscale_array: true,
    };
    let (samples, source_codes) = originals.fuse(settings.method, &mut updates).await?;
    let depth = originals
        .depth
        .map(|estimate| estimate.finish(&samples))
        .transpose()?;
    let mut product = finish(
        device,
        &plan,
        originals.alignment.into_transforms(),
        (samples, source_codes),
        depth,
        settings,
        control,
    )
    .await?;
    product.image.set_icc_profile(originals.common_profile);
    if originals.grayscale_array {
        product.image.mark_grayscale_array();
    }
    Ok(product)
}

/// Retain geometry and crop the actual full-precision readback if requested.
///
/// # Errors
///
/// Returns invalid output or crop geometry and failed quality measurements.
#[cfg_attr(
    target_family = "wasm",
    expect(
        clippy::future_not_send,
        reason = "The browser controller belongs to its Web Worker"
    )
)]
async fn finish(
    device: &cubecl::Device,
    plan: &Plan,
    transforms: Vec<SourceMap>,
    (mut samples, source_codes): (Vec<f32>, Option<Vec<u32>>),
    depth: Option<DepthMap>,
    settings: &JobSettings,
    control: &JobControl,
) -> Result<Product, JobError> {
    let canvas = plan.canvas;
    let valid = if settings.alignment == AlignmentMode::Off {
        Some(canvas)
    } else {
        let common = transforms.iter().map(|map| map.common).collect::<Vec<_>>();
        symmetric_crop(canvas.width(), canvas.height(), &common).ok()
    };
    let crop = if settings.auto_crop {
        let bounds = valid.unwrap_or(canvas);
        if bounds != canvas {
            crop_samples(&mut samples, canvas, bounds)?;
        }
        bounds
    } else {
        canvas
    };
    let image = RgbImage::new(crop.width(), crop.height(), samples)?;
    let quality = if settings.quality_report {
        control.checkpoint_async(Stage::Finalize).await?;
        Some(
            sharpness_async(
                device,
                image.width(),
                image.height(),
                image.samples(),
                plan.working_bytes,
            )
            .await?,
        )
    } else {
        None
    };
    Ok(Product {
        image,
        encoded_color: plan.encoded_color,
        depth,
        source_codes,
        canvas,
        crop,
        safe_crop: valid,
        transforms,
        sharpness: quality,
    })
}

/// Compact an RGB result to an exact rectangular subset in place.
///
/// # Errors
///
/// Returns invalid geometry or address overflow.
fn crop_samples(samples: &mut Vec<f32>, old: Bounds, crop: Bounds) -> Result<(), String> {
    let row_width = rgb_stride(crop.width())?;
    for (target_row, range) in crop_rows(old, crop, samples.len())?.enumerate() {
        let target = target_row
            .checked_mul(row_width)
            .ok_or("crop destination overflow")?;
        samples.copy_within(range?, target);
    }
    let len = crop
        .height()
        .checked_mul(row_width)
        .ok_or("crop destination size overflow")?;
    samples.truncate(len);
    Ok(())
}

/// Copy only the selected reference rectangle, preserving the original raster.
///
/// # Errors
///
/// Returns invalid geometry, allocation failure or invalid samples.
pub(super) fn copy_crop(image: &RgbImage, old: Bounds, crop: Bounds) -> Result<RgbImage, String> {
    let original = image.samples();
    let mut samples = Vec::new();
    let count = rgb_stride(crop.width())?
        .checked_mul(crop.height())
        .ok_or("crop destination size overflow")?;
    samples
        .try_reserve_exact(count)
        .map_err(|error| error.to_string())?;
    for range in crop_rows(old, crop, original.len())? {
        samples.extend_from_slice(original.get(range?).ok_or("crop row exceeded its input")?);
    }
    let mut cropped = RgbImage::new(crop.width(), crop.height(), samples)?;
    cropped.set_icc_profile(image.icc_profile().map(<[u8]>::to_vec));
    if image.is_grayscale_array() {
        cropped.mark_grayscale_array();
    }
    Ok(cropped)
}

/// Resolve exact RGB sample rows for absolute reference-space bounds.
///
/// # Errors
///
/// Returns invalid geometry or address overflow rather than clipping a crop.
fn crop_rows(
    old: Bounds,
    crop: Bounds,
    sample_count: usize,
) -> Result<impl Iterator<Item = Result<Range<usize>, String>>, String> {
    let stride = rgb_stride(old.width())?;
    let row_width = rgb_stride(crop.width())?;
    let column = crop
        .x()
        .checked_sub(old.x())
        .ok_or("crop precedes its source column")?;
    let offset = rgb_stride(column)?;
    let source_y = crop
        .y()
        .checked_sub(old.y())
        .ok_or("crop precedes its source row")?;
    let source_y_end = source_y
        .checked_add(crop.height())
        .ok_or("crop y overflow")?;
    let row_end = offset.checked_add(row_width).ok_or("crop x overflow")?;
    if source_y_end > old.height() || row_end > stride {
        return Err("crop extends outside the completed result".to_owned());
    }

    Ok((source_y..source_y_end).map(move |source_row| {
        let start = source_row
            .checked_mul(stride)
            .and_then(|row| row.checked_add(offset))
            .ok_or("crop source overflow")?;
        let end = start
            .checked_add(row_width)
            .filter(|&end| end <= sample_count)
            .ok_or("crop source exceeds the complete raster")?;
        Ok(start..end)
    }))
}

/// Address checked interleaved RGB samples.
///
/// # Errors
///
/// Returns integer overflow.
fn rgb_stride(width: usize) -> Result<usize, String> {
    width
        .checked_mul(3)
        .ok_or_else(|| "RGB crop stride overflow".to_owned())
}

/// Convert a validated u32 setting to a host index.
///
/// # Errors
///
/// Returns host address-space overflow.
fn to_usize(value: u32) -> Result<usize, String> {
    usize::try_from(value).map_err(|error| error.to_string())
}

/// Fuse already registered donor pixels through the ordinary accumulation path.
///
/// # Errors
/// Returns invalid frame, fusion, budget, or cancellation errors.
#[expect(
    clippy::future_not_send,
    reason = "Normalized frames and accumulator remain on the owning worker"
)]
#[expect(
    clippy::redundant_pub_crate,
    reason = "Keep the crate-visible fusion path private to Pancake"
)]
pub(crate) async fn fuse_registered(
    device: &cubecl::Device,
    settings: &JobSettings,
    first: &RgbImage,
    mut images: impl Iterator<Item = Result<RgbImage, String>>,
    frames: usize,
    budget: usize,
) -> Result<Vec<f32>, String> {
    let options = JobSettings {
        slab_size: 0,
        slab_overlap: 0,
        ..*settings
    };
    let plan = Plan::new(
        &options,
        frames,
        first,
        Resources {
            bytes: budget,
            preview_depth: false,
            inspect_source: false,
        },
    )?;
    let mut accumulator = Accumulator::new(device, &plan, settings.method, FocusTracking::Off)?;
    accumulator
        .add_frame(first.samples().to_vec(), None, false)
        .await?;
    for image in &mut images {
        let image = image?;
        if [image.width(), image.height()] != [first.width(), first.height()] {
            return Err("Registered restack frames have different dimensions.".into());
        }
        accumulator
            .add_frame(image.into_samples(), None, false)
            .await?;
    }
    accumulator.finish().await.map(|result| result.0)
}
