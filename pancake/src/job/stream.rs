//! Bounded streaming from ordered sources to one full-precision numerical result.

use std::time::Duration;
#[cfg(not(target_family = "wasm"))]
use std::time::Instant;
use std::{borrow::Cow, ops::Range};
#[cfg(target_family = "wasm")]
use web_time::Instant;

use crate::config::{AlignmentMode, JobSettings, Method};
use crate::fusion::exposure::ExposureAccumulator;
use crate::fusion::{
    FocusTracking, ParfaitAccumulator, automatic_parameters, sharpness_async, slab_ranges,
};
use crate::image_io::{Original, RgbImage};
use crate::registration::{Bounds, Coverage, ResidentRgb, mapped_crop};
use crate::result_view::{DepthEstimator, DepthMap};
use crate::runtime::SelectedRuntime;

use super::quality::Quality;
use super::registration::{Alignment, FrameAdmission, NormalizedFrame, SourceMap};
use super::{Activity, JobControl, JobError, JobSnapshot, JobState, LivePreview, Stage};

use inspection::{Inspection, SlabWeights};

mod inspection;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod input_tests {
    //! Input reuse during reference selection.

    use crate::config::{AlignmentMode, AlignmentReference, JobSettings};
    use crate::image_io::{Original, RgbImage};
    use crate::job::{Generation, JobControl};

    use super::{Frames, preflight};

    /// Reference selection can use the first original that opened the canvas.
    /// # Errors
    /// Returns a preflight error or a redundant load of the first original.
    #[test]
    fn preflight_reuses_the_decoded_first_original() -> Result<(), String> {
        let original = || {
            let samples = (0_u16..768).map(|value| f32::from(value) / 768.0).collect();
            RgbImage::new(16, 16, samples)
        };
        let first = original()?;
        let settings = JobSettings {
            alignment: AlignmentMode::Auto,
            alignment_reference: AlignmentReference::Auto,
            ..JobSettings::default()
        };
        let device = cubecl::Device::cpu().map_err(|error| error.to_string())?;
        let control = JobControl::new(Generation::from_counter(1), 2)?;
        let mut loaded = Vec::new();
        let mut frames = Frames {
            count: 2,
            load: async |index| {
                loaded.push(index);
                original().map(Original::Rgb)
            },
        };
        let _review = cubecl::future::block_on(preflight(
            &settings,
            &mut frames,
            first,
            &device,
            16_777_216,
            &control,
            |_| {},
        ))
        .map_err(|error| error.to_string())?;
        if loaded.contains(&0) {
            return Err("Reference selection reloaded the decoded first original.".to_owned());
        }
        Ok(())
    }

    /// A probe already decoded in the same job can supply the following blend.
    /// # Errors
    /// Returns a stack error or a redundant read of the probed original.
    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn stack_reuses_an_original_decoded_during_reference_selection() -> Result<(), String> {
        use crate::config::{DevicePreference, Method};
        use crate::runtime::select_runtime;

        use super::{Resources, Updates, process};

        let original = || {
            let samples = (0_u16..768)
                .map(|value| f32::from(value % 53) / 53.0)
                .collect();
            RgbImage::new(16, 16, samples)
        };
        let bytes = 16_777_216;
        let runtime = select_runtime(DevicePreference::Cpu, None, bytes, None)?;
        for alignment_reference in [AlignmentReference::Auto, AlignmentReference::Middle] {
            let settings = JobSettings {
                method: Method::Parfait,
                alignment: AlignmentMode::Auto,
                alignment_reference,
                ..JobSettings::default()
            };
            let control = JobControl::new(Generation::from_counter(1), 2)?;
            let mut loaded = Vec::new();
            let mut frames = Frames {
                count: 2,
                load: async |index| {
                    loaded.push(index);
                    original().map(Original::Rgb)
                },
            };
            let product = cubecl::future::block_on(process(
                (&settings, None),
                &mut frames,
                original()?,
                &runtime,
                Resources {
                    bytes,
                    preview_depth: false,
                    inspect_source: false,
                },
                &control,
                Updates::new(|_| {}, None),
            ))
            .map_err(|error| error.to_string())?;
            if product.transforms.len() != 2 {
                return Err("The stack did not use both originals.".to_owned());
            }
            if loaded != [1] {
                return Err(format!(
                    "The blend reloaded a source decoded during reference selection: {loaded:?}."
                ));
            }
        }
        Ok(())
    }
}

/// Ordered originals with one asynchronous decode in flight.
pub(super) struct Frames<Load> {
    /// Number of originals.
    pub(super) count: usize,
    /// Decode an original by its stable zero-based index.
    pub(super) load: Load,
}

/// Original rasters already decoded by reference selection within this job.
#[derive(Debug, Default)]
pub(super) struct StagedOriginals {
    /// Unused part of the working budget available during reference selection.
    remaining: usize,
    /// Only probed originals are retained, keyed by their bracket position.
    images: Vec<(usize, RgbImage)>,
}

impl StagedOriginals {
    /// Limit staging to space reserved by the stack plan.
    const fn new(bytes: usize) -> Self {
        Self {
            remaining: bytes,
            images: Vec::new(),
        }
    }

    /// Keep ownership of an admitted probe when it fits the remaining allocation.
    pub(super) fn retain(&mut self, index: usize, image: RgbImage) {
        let bytes = size_of_val(image.samples());
        if let Some(remaining) = self.remaining.checked_sub(bytes) {
            self.remaining = remaining;
            self.images.push((index, image));
        }
    }

    /// Supply a staged original once, at its normal position in the ordered blend.
    fn take(&mut self, index: usize) -> Option<RgbImage> {
        let entry = self.images.iter().position(|(frame, _)| *frame == index)?;
        Some(self.images.swap_remove(entry).1)
    }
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
    async fn capture(
        &mut self,
        accumulator: &Accumulator,
        canvas: Bounds,
        snapshot: JobSnapshot,
        profile: Option<&[u8]>,
    ) {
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
            Ok(Some(mut raster)) => {
                let display = crate::color::display_transform(profile).and_then(|transform| {
                    transform.map_or(Ok(()), |transform| {
                        crate::color::transform_in_place(transform.as_ref(), &mut raster.samples)
                    })
                });
                if display.is_err() {
                    self.preview = None;
                    return;
                }
                self.last_capture = Some(Instant::now());
                let pixels = raster
                    .samples
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .map(|&[r, g, b]| {
                        use crate::result_view::byte;
                        [byte(r), byte(g), byte(b), 255]
                    })
                    .collect();
                publish(LivePreview {
                    snapshot,
                    canvas,
                    size: raster.size,
                    pixels,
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
    /// Effective pyramid depth for Exposure Fusion.
    pyramid_levels: usize,
    /// Effective registration proxy scale factor.
    scale_factor: u32,
    /// Budget for one active accumulator, including its submitted frame.
    accumulator_bytes: usize,
    /// Budget for source normalization and registration staging.
    registration_bytes: usize,
    /// Allow one warped original to survive the next overlapping slab.
    reuse_warp: bool,
    /// Full logical budget after active accumulators have been released.
    working_bytes: usize,
    /// Attribution collected while blending originals, within a slab or directly.
    tracking: FocusTracking,
    /// Aligned Parfait may reuse one shader variant across both coverage layouts.
    bind_full_coverage: bool,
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
        [width, height]: [usize; 2],
        resources: Resources,
    ) -> Result<Self, String> {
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
        let registration_share = bytes.div_ceil(4);
        // A partial frame can have one host mask, an owned upload and one
        // device mask alive while its pixels move into the accumulator.
        let registration_bytes =
            registration_share.saturating_sub(Coverage::working_bytes(canvas).saturating_mul(3));
        let replay_bytes = width
            .saturating_mul(height)
            .saturating_mul(size_of::<[f32; 3]>());
        let reuse_warp =
            slab_overlap != 0 && slabs.len() > 1 && replay_bytes <= registration_bytes / 8;
        let registration_bytes = if reuse_warp {
            registration_bytes.saturating_sub(replay_bytes)
        } else {
            registration_bytes
        };
        let fusion_bytes = bytes.saturating_sub(registration_share);
        let mut accumulator_bytes = if slabs.len() > 1 {
            fusion_bytes.checked_div(2).ok_or("invalid slab budget")?
        } else {
            fusion_bytes
        };
        let tracking =
            if !resources.inspect_source || !settings.method.supports_source_attribution() {
                FocusTracking::Off
            } else if slabs.len() == 1 {
                FocusTracking::Source
            } else {
                let area = width
                    .checked_mul(height)
                    .ok_or("Source map area overflow.")?;
                if let Ok(window) = u16::try_from(kernel_size)
                    && let Some(reserved) =
                        Inspection::reserve(area, window, fusion_bytes, slab_size, slab_overlap)
                {
                    accumulator_bytes = reserved;
                    FocusTracking::SlabSources
                } else {
                    FocusTracking::Off
                }
            };
        let mask_bytes = Coverage::working_bytes(canvas).saturating_mul(2);
        let mask_budget = accumulator_bytes.saturating_sub(mask_bytes);
        let bind_full_coverage = settings.method == Method::Parfait
            && settings.alignment == AlignmentMode::Auto
            && slabs.len() == 1
            && ParfaitAccumulator::check_budget(
                width.saturating_mul(height),
                u16::try_from(kernel_size).unwrap_or_default(),
                mask_budget,
                tracking,
            )
            .is_ok();
        if bind_full_coverage {
            accumulator_bytes = mask_budget;
        }
        Ok(Self {
            encoded_color: first.sample_encoding() != crate::image_io::SampleEncoding::Float,
            canvas,
            slabs,
            kernel_size,
            pyramid_levels,
            scale_factor,
            accumulator_bytes,
            registration_bytes,
            reuse_warp,
            working_bytes: bytes,
            tracking,
            bind_full_coverage,
        })
    }

    /// Reserve staging in the accumulator's unused budget, keeping its full tracking mode.
    fn stage_originals(&self, settings: &JobSettings, first: &RgbImage) -> StagedOriginals {
        if settings.method != Method::Parfait
            || settings.alignment != AlignmentMode::Auto
            || self.slabs.len() != 1
        {
            return StagedOriginals::default();
        }
        let samples = first.samples();
        let frame_bytes = size_of_val(samples);
        let window = u16::try_from(self.kernel_size).unwrap_or_default();
        // Automatic reference selection can probe four originals past the first.
        let budget = (1_usize..=4)
            .rev()
            .map(|count| frame_bytes.saturating_mul(count))
            .find(|&bytes| {
                ParfaitAccumulator::check_budget(
                    samples.len() / 3,
                    window,
                    self.accumulator_bytes.saturating_sub(bytes),
                    self.tracking,
                )
                .is_ok()
            })
            .unwrap_or_default();
        StagedOriginals::new(budget)
    }
}

/// A method-specific accumulation state using the same selected runtime.
#[derive(Debug)]
enum Accumulator {
    /// Parfait focus fusion.
    Parfait(Box<ParfaitAccumulator>),
    /// Multiscale fusion in four-frame exposure batches.
    Exposure(Box<ExposureAccumulator>),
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
        match method {
            Method::ExposureFusion => ExposureAccumulator::new(
                device,
                plan.canvas.width(),
                plan.canvas.height(),
                plan.pyramid_levels,
                plan.accumulator_bytes,
            )
            .map(|exposure| Self::Exposure(Box::new(exposure))),
            Method::Parfait => ParfaitAccumulator::for_job(
                device,
                [plan.canvas.width(), plan.canvas.height()],
                u32::try_from(plan.kernel_size).map_err(|error| error.to_string())?,
                plan.accumulator_bytes,
                tracking,
            )
            .map(|parfait| {
                let parfait = if plan.bind_full_coverage {
                    parfait.with_full_coverage_mask()
                } else {
                    parfait
                };
                Self::Parfait(Box::new(parfait))
            }),
        }
    }

    /// Whether a fitted frame with uncovered pixels can enter this accumulator.
    const fn accepts_partial_coverage(&self) -> bool {
        match self {
            Self::Parfait(_) => true,
            Self::Exposure(accumulator) => accumulator.accepts_partial_coverage(),
        }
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
        samples: Cow<'_, [f32]>,
        resident: Option<ResidentRgb>,
        coverage: &Coverage,
        capture_weights: bool,
    ) -> Result<(), String> {
        match self {
            Self::Parfait(accumulator) => {
                accumulator
                    .add_normalized_frame(samples, resident, coverage, capture_weights)
                    .await
            }
            Self::Exposure(accumulator) => {
                accumulator
                    .add_normalized_frame(&samples, resident, coverage)
                    .await
            }
        }
    }

    /// Borrow the focus-specific evidence from an inspection-enabled pass.
    ///
    /// # Errors
    /// Returns an unsupported fusion method.
    fn parfait(&self) -> Result<&ParfaitAccumulator, String> {
        match self {
            Self::Parfait(accumulator) => Ok(accumulator),
            Self::Exposure(_) => Err("This stack cannot report focus weights.".to_owned()),
        }
    }

    /// Read back and relinquish the active device result.
    ///
    /// # Errors
    ///
    /// Returns numerical or device completion errors.
    async fn finish(self) -> Result<(Vec<f32>, Option<Vec<u32>>), String> {
        match self {
            Self::Parfait(accumulator) => (*accumulator).finish_async().await,
            Self::Exposure(accumulator) => (*accumulator)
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
            Self::Parfait(accumulator) => accumulator.preview().await.map(Some),
            Self::Exposure(accumulator) => accumulator.preview().await,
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
    /// Reference probe originals waiting for their place in the stack.
    staged: StagedOriginals,
    /// Registration proxies and compact transform evidence.
    alignment: Alignment,
    /// Most recent reusable registered frame and its position in the frozen bracket.
    warped: Option<(usize, Vec<f32>)>,
    /// Optional result depth accumulated alongside RGB.
    depth: Option<DepthEstimator>,
    /// Bounded advisory evidence accumulated alongside the actual blend.
    quality: Quality,
    /// Sparse advisory readback for a retained GPU warp without other host consumers.
    readback: Option<Vec<u32>>,
    /// Whether registration can share the original upload with fusion.
    retain_input: bool,
    /// Reference RGB interpretation shared by every frame fed to fusion.
    color: crate::color::WorkingColor,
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
            .then(|| SlabMerge::new(self.device, plan))
            .transpose()?;
        let operations = plan.slabs.iter().fold(0_usize, |count, slab| {
            count
                .saturating_add(slab.len())
                .saturating_add(usize::from(merge.is_some()))
        });
        control.plan_work(operations)?;
        let mut single_slab_result = None;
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
            let mut weights = (plan.tracking == FocusTracking::SlabSources)
                .then(|| SlabWeights::new(slab.start, previous_end, next_start));
            let mut accumulator = Accumulator::new(self.device, plan, method, plan.tracking)?;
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
                let coverage = self.alignment.coverage(slab.clone())?;
                merge.add(accumulator, weights, &coverage, control).await?;
                control.complete_work()?;
                updates
                    .capture(
                        &merge.accumulator,
                        plan.canvas,
                        control.snapshot()?,
                        self.color.display_profile(),
                    )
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
        let next_warp = (self.plan.reuse_warp && range.end < self.frames.count)
            .then_some(range.end.saturating_sub(1));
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
            let capture = weights
                .as_ref()
                .is_some_and(|weights| weights.is_shared(index));
            if self
                .warped
                .as_ref()
                .is_some_and(|(frame, _)| *frame == index)
            {
                let (_, pixels) = self
                    .warped
                    .take()
                    .ok_or("The reusable registered frame is unavailable.")?;
                let coverage = self.alignment.coverage_for_frame(index)?;
                self.control.checkpoint_async(Stage::Fuse).await?;
                // Quality and depth already observed these pixels during the original warp.
                accumulator
                    .add_frame(Cow::Owned(pixels), None, &coverage, capture)
                    .await?;
            } else {
                let image = if let Some(first) = self.first.take() {
                    Original::Rgb(first)
                } else if let Some(staged) = self.staged.take(index) {
                    Original::Rgb(staged)
                } else {
                    (self.frames.load)(index)
                        .await
                        .map_err(|message| JobError::Unreadable {
                            frame: index,
                            message,
                        })?
                };
                self.grayscale_array &= image.is_grayscale_array();
                let image = self
                    .color
                    .normalize(image)
                    .map_err(|error| format!("Frame {}: {error}", index.saturating_add(1)))?;
                self.blend_source(index, image, accumulator, capture, next_warp == Some(index))
                    .await?;
            }
            if let Some(weights) = &mut weights
                && capture
            {
                weights.record(index, accumulator.parfait()?.frame_weights().await?);
            }
            if index == self.control.snapshot()?.completed {
                self.control
                    .complete_checked_frame(self.alignment.frame_finding(index))?;
                let snapshot = self.control.snapshot()?;
                (updates.progress)(snapshot);
                if slab.is_none() {
                    updates
                        .capture(
                            accumulator,
                            self.plan.canvas,
                            snapshot,
                            self.color.display_profile(),
                        )
                        .await;
                }
            } else {
                self.control.complete_work()?;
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
        reuse: bool,
    ) -> Result<(), JobError> {
        let image = match image {
            Original::Packed(frame) => {
                if let Accumulator::Parfait(parfait) = &mut *accumulator
                    && self.depth.is_none()
                    && self.alignment.record_identity(index, frame.size())?
                {
                    self.control.checkpoint_async(Stage::Fuse).await?;
                    self.quality.packed(index, &frame);
                    return parfait
                        .add_packed_rgb16(frame, capture_weights)
                        .await
                        .map_err(JobError::from);
                }
                frame.into_rgb()?
            }
            Original::Rgb(image) => image,
        };
        let readback = self.readback.as_deref().filter(|_| !reuse);
        let frame = self
            .alignment
            .normalize(
                self.device,
                index,
                image,
                self.control,
                FrameAdmission {
                    budget: self.plan.registration_bytes,
                    retain_input: self.retain_input,
                    warp_resident: matches!(accumulator, Accumulator::Parfait(_)),
                    allow_partial: accumulator.accepts_partial_coverage(),
                    readback,
                },
            )
            .await?;
        let coverage = self.alignment.coverage_for_frame(index)?;
        self.control.checkpoint_async(Stage::Fuse).await?;
        let (pixels, resident) = match frame {
            NormalizedFrame::Full(pixels, resident) => (pixels, resident),
            NormalizedFrame::Sampled(samples, resident) => {
                let points = readback.ok_or("Missing advisory warp readback positions.")?;
                self.quality.registered_samples(
                    index,
                    points,
                    &samples,
                    &coverage,
                    self.alignment.motion_comparable(index),
                );
                return accumulator
                    .add_frame(
                        Cow::Borrowed(&[]),
                        Some(resident),
                        &coverage,
                        capture_weights,
                    )
                    .await
                    .map_err(JobError::from);
            }
        };
        self.quality.registered(
            index,
            &pixels,
            &coverage,
            self.alignment.motion_comparable(index),
        );
        if let Some(estimate) = &mut self.depth {
            estimate.add_frame(index, &pixels, &coverage)?;
        }
        if reuse && self.alignment.resampled(index) {
            accumulator
                .add_frame(Cow::Borrowed(&pixels), resident, &coverage, capture_weights)
                .await?;
            self.warped = Some((index, pixels));
        } else {
            accumulator
                .add_frame(Cow::Owned(pixels), resident, &coverage, capture_weights)
                .await?;
        }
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
    /// Advisory bracket evidence in the delivered coordinate system.
    pub(super) quality: Option<super::QualityReport>,
}

/// The second fusion pass and optional attribution composed as each slab arrives.
struct SlabMerge {
    /// Normal RGB fusion of the completed slabs.
    accumulator: Accumulator,
    /// Attribution also carries the slab's original inputs through this pass.
    inspection: Option<Inspection>,
}

impl SlabMerge {
    /// Allocate the running inspection map and initialize the outer Parfait pass.
    ///
    /// # Errors
    /// Returns invalid geometry, a memory limit or a focus configuration error.
    fn new(device: &cubecl::Device, plan: &Plan) -> Result<Self, String> {
        let inspection = if plan.tracking == FocusTracking::SlabSources {
            let area = plan
                .canvas
                .width()
                .checked_mul(plan.canvas.height())
                .ok_or("Source map area overflow.")?;
            Some(Inspection::new(area)?)
        } else {
            None
        };
        let tracking = if inspection.is_some() {
            FocusTracking::SlabMerge
        } else {
            FocusTracking::Off
        };
        Ok(Self {
            accumulator: Accumulator::new(device, plan, Method::Parfait, tracking)?,
            inspection,
        })
    }

    /// Fuse a slab and use its outer blend weights to update original-frame attribution.
    ///
    /// # Errors
    /// Returns a cancellation, device fault or invalid source readback.
    #[expect(
        clippy::future_not_send,
        reason = "Both fusion passes belong to the job owner"
    )]
    async fn add(
        &mut self,
        slab: Accumulator,
        weights: Option<SlabWeights>,
        coverage: &Coverage,
        control: &JobControl,
    ) -> Result<(), JobError> {
        let evidence = if let Some(weights) = weights {
            let parfait = slab.parfait()?;
            Some((
                weights,
                parfait.slab_winners().await?,
                parfait.total_weights().await?,
            ))
        } else {
            None
        };
        let (rgb, _) = slab.finish().await?;
        control.checkpoint_async(Stage::Fuse).await?;
        self.accumulator
            .add_frame(Cow::Owned(rgb), None, coverage, self.inspection.is_some())
            .await?;
        if let Some(inspection) = &mut self.inspection {
            let (slab_weights, winners, totals) =
                evidence.ok_or("Missing Parfait slab sources.")?;
            let outer = self.accumulator.parfait()?.frame_weights().await?;
            inspection.add_slab(slab_weights, &winners, &totals, &outer)?;
        }
        Ok(())
    }

    /// Return fused RGB and a source map in the same format as an unslabbed job.
    ///
    /// # Errors
    /// Returns a device fault or invalid final attribution.
    async fn finish(self) -> Result<(Vec<f32>, Option<Vec<u32>>), String> {
        let codes = if let Some(inspection) = self.inspection {
            let totals = self.accumulator.parfait()?.total_weights().await?;
            Some(inspection.finish(&totals)?)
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
    (settings, replay): (&JobSettings, Option<&super::StackReview>),
    frames: &mut Frames<impl AsyncFnMut(usize) -> Result<Original, String>>,
    first: RgbImage,
    runtime: &SelectedRuntime,
    resources: Resources,
    control: &JobControl,
    mut updates: Updates<'_, impl FnMut(JobSnapshot)>,
) -> Result<Product, JobError> {
    if settings.check_frames {
        return preflight(
            settings,
            frames,
            first,
            runtime.device(),
            resources.bytes,
            control,
            updates.progress,
        )
        .await;
    }
    let device = runtime.device();
    let dimensions = replay.map_or_else(|| [first.width(), first.height()], |review| review.canvas);
    let plan = Plan::new(settings, frames.count, &first, dimensions, resources)?;
    let metadata = first.metadata.clone();
    let depth = resources
        .preview_depth
        .then(|| DepthEstimator::new(plan.canvas, frames.count))
        .transpose()?;
    let retain_input = settings.slab_size == 0;
    let mut staged = plan.stage_originals(settings, &first);
    let alignment = if let Some(report) = replay {
        Alignment::restore(settings, plan.canvas, frames.count, report)?
    } else {
        Alignment::prepare(
            device,
            settings,
            (frames, Some(&first), &mut staged),
            plan.canvas,
            plan.scale_factor,
            plan.registration_bytes,
            control,
        )
        .await?
    };
    control.checkpoint_async(Stage::Prepare).await?;
    let quality = Quality::new(plan.canvas, frames.count, settings.method);
    let readback = (retain_input
        && depth.is_none()
        && settings.method == Method::Parfait
        && settings.alignment == AlignmentMode::Auto)
        .then(|| quality.readback_points())
        .flatten()
        .filter(|points| !points.is_empty());
    let mut originals = Originals {
        quality,
        readback,
        frames,
        plan: &plan,
        control,
        device,
        color: crate::color::WorkingColor::new(&first)?,
        first: Some(first),
        staged,
        alignment,
        warped: None,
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
    if originals.grayscale_array {
        product.image.mark_grayscale_array();
    } else {
        product.image.set_icc_profile(Some(originals.color.tag()?));
    }
    product.image.metadata = metadata;
    product.quality = Some(
        originals
            .quality
            .finish(product.crop, product.source_codes.as_deref()),
    );
    Ok(product)
}

/// Review an ordered bracket before committing work to any fusion accumulator.
/// # Errors
/// Returns a failed reference decode, cancellation, or registration error.
#[expect(
    clippy::future_not_send,
    reason = "The decoder and device stay on the owning worker"
)]
async fn preflight(
    settings: &JobSettings,
    frames: &mut Frames<impl AsyncFnMut(usize) -> Result<Original, String>>,
    first: RgbImage,
    device: &cubecl::Device,
    budget: usize,
    control: &JobControl,
    mut progress: impl FnMut(JobSnapshot),
) -> Result<Product, JobError> {
    let canvas = Bounds::new(0, 0, first.width(), first.height())?;
    let color = crate::color::WorkingColor::new(&first)?;
    let mut alignment = Alignment::prepare(
        device,
        settings,
        (frames, Some(&first), &mut StagedOriginals::default()),
        canvas,
        settings.scale_factor,
        budget,
        control,
    )
    .await?;
    let mut quality = Quality::new(canvas, frames.count, settings.method);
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
        let decoded;
        let image = if index == 0 {
            Ok(&first)
        } else {
            decoded = (frames.load)(index)
                .await
                .and_then(|input| color.normalize(input)?.into_rgb());
            decoded.as_ref().map_err(Clone::clone)
        };
        control.checkpoint_async(Stage::Register).await?;
        alignment
            .check(device, index, image.clone(), budget, control)
            .await?;
        let map = alignment.last_transform();
        let sampling = map.map(|map| (map, settings.alignment_resampling).into());
        quality.preflight(
            index,
            image.as_ref().ok().copied().zip(sampling),
            alignment.motion_comparable(index),
        );
        control.complete_checked_frame(alignment.frame_finding(index))?;
        progress(control.snapshot()?);
    }
    let transforms = alignment.into_transforms();
    let safe_crop = mapped_crop(
        canvas,
        transforms
            .iter()
            .filter(|frame| frame.size != [0, 0])
            .map(|map| (map.original, map.size)),
    )?;
    Ok(Product {
        image: first,
        encoded_color: false,
        depth: None,
        source_codes: None,
        canvas,
        crop: canvas,
        safe_crop,
        transforms,
        sharpness: None,
        quality: Some(quality.finish(canvas, None)),
    })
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
    let valid = mapped_crop(
        canvas,
        transforms.iter().map(|map| (map.original, map.size)),
    )?;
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
        quality: None,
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
    cropped.metadata = image.metadata.clone();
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

/// Fuse already registered donor pixels and their measured coverage.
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
    (first, coverage): (&RgbImage, &Coverage),
    mut images: impl Iterator<Item = Result<(RgbImage, Coverage), String>>,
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
        [first.width(), first.height()],
        Resources {
            bytes: budget,
            preview_depth: false,
            inspect_source: false,
        },
    )?;
    let mut accumulator = Accumulator::new(device, &plan, settings.method, FocusTracking::Off)?;
    accumulator
        .add_frame(Cow::Borrowed(first.samples()), None, coverage, false)
        .await?;
    for image in &mut images {
        let (image, coverage) = image?;
        if [image.width(), image.height()] != [first.width(), first.height()] {
            return Err("Registered restack frames have different dimensions.".into());
        }
        accumulator
            .add_frame(Cow::Owned(image.into_samples()), None, &coverage, false)
            .await?;
    }
    accumulator.finish().await.map(|result| result.0)
}
