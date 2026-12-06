//! Bounded reference tracking while originals stream through one at a time.

use crate::config::{AlignmentMode, AlignmentReference, JobSettings};
use crate::image_io::{Original, RgbImage};
use crate::registration::{
    Affine, Bounds, Frame, Model, ResidentRgb, Thumbnail, estimate_pair_async, frame_thumbnail,
    warp_async,
};

use super::{Activity, JobControl, JobError, Stage, stream::Frames};

/// Expected geometry of one registered source.
#[derive(Clone, Copy, Debug)]
pub(super) struct SourceMap {
    /// Common-canvas map used to calculate symmetric crop.
    pub(super) common: Affine,
    /// Reference-to-source map in the original raster's pixel coordinates.
    pub(super) original: Affine,
    /// Local map before compounding previous-reference steps.
    #[cfg(not(target_family = "wasm"))]
    pub(super) sequential: Affine,
}

/// Input-by-input alignment and compact reference image ownership.
#[derive(Debug)]
pub(super) struct Alignment {
    /// Method chosen by the user or disabled entirely.
    model: Option<Model>,
    /// Fixed first-frame canvas.
    canvas: Bounds,
    /// Whether each estimate updates the reference to the most recent frame.
    reference: AlignmentReference,
    /// Index of the First/Middle fixed anchor.
    anchor: usize,
    /// Thumbnail of the current fixed or previous-frame reference.
    proxy: Option<Thumbnail>,
    /// Scale bound from shared user settings.
    max_scale_step: f32,
    /// User preference for denser subpixel scoring.
    max_precision: bool,
    /// Estimation scale selected manually or derived from image dimensions.
    scale_factor: u32,
    /// Latest accumulated common-canvas transform for sequential mode.
    accumulated: Affine,
    /// Previously estimated transforms, indexed by monotonic source order.
    transforms: Vec<SourceMap>,
}

impl Alignment {
    /// Prepare the fixed middle-frame reference, when selected.
    ///
    /// # Errors
    ///
    /// Returns cancellation, dimension, decode or compute errors.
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
        let model = match settings.alignment {
            AlignmentMode::Off => None,
            AlignmentMode::Translation => Some(Model::Translation),
            AlignmentMode::Euclidean => Some(Model::Euclidean),
            AlignmentMode::Similarity => Some(Model::Similarity),
            AlignmentMode::Affine => Some(Model::Affine),
            AlignmentMode::Breathing => Some(Model::Breathing),
        };
        let reference = settings.alignment_reference;
        let anchor = if reference == AlignmentReference::Middle && model.is_some() {
            frames.count / 2
        } else {
            0
        };
        let proxy = if anchor == 0 {
            None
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
            let (proxy, _) =
                make_proxy(device, &image, canvas, scale_factor, budget, false).await?;
            Some(proxy)
        };
        Ok(Self {
            model,
            canvas,
            reference,
            anchor,
            proxy,
            max_scale_step: settings.max_scale_step,
            max_precision: settings.max_precision,
            scale_factor,
            accumulated: Affine::IDENTITY,
            transforms: Vec::with_capacity(frames.count),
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
        if self.model.is_some() || size != [self.canvas.width(), self.canvas.height()] {
            return Ok(false);
        }
        if let Some(map) = self.transforms.get(index) {
            return Ok(map.original == Affine::IDENTITY);
        }
        if index != self.transforms.len() {
            return Err("registration inputs were not presented in order".into());
        }
        self.transforms.push(SourceMap {
            common: Affine::IDENTITY,
            original: Affine::IDENTITY,
            #[cfg(not(target_family = "wasm"))]
            sequential: Affine::IDENTITY,
        });
        Ok(true)
    }

    /// Match a new source, or reuse the cached geometry for an overlap frame.
    ///
    /// # Errors
    ///
    /// Returns cancellation, invalid source geometry, or compute failure.
    #[expect(
        clippy::future_not_send,
        reason = "The decoded source and any resident upload stay on the calling stream"
    )]
    pub(super) async fn normalize(
        &mut self,
        device: &cubecl::Device,
        index: usize,
        image: RgbImage,
        budget: usize,
        control: &JobControl,
        retain_input: bool,
    ) -> Result<(Vec<f32>, Option<ResidentRgb>), JobError> {
        let stage = if self.model.is_some() {
            Stage::Register
        } else {
            Stage::Decode
        };
        control.checkpoint_async(stage).await?;
        let matching_canvas =
            image.width() == self.canvas.width() && image.height() == self.canvas.height();
        let (map, resident) = if let Some(previous) = self.transforms.get(index) {
            (*previous, None)
        } else {
            if index != self.transforms.len() {
                return Err("registration inputs were not presented in order".into());
            }
            let (new, resident) = self
                .estimate(
                    device,
                    index,
                    &image,
                    budget,
                    control,
                    retain_input && matching_canvas,
                )
                .await?;
            self.transforms.push(new);
            (new, resident)
        };
        if map.original == Affine::IDENTITY && matching_canvas {
            return Ok((image.into_samples(), resident));
        }
        drop(resident);
        control.checkpoint_async(stage).await?;
        let samples = if self.model.is_some() {
            warp_async(device, frame(&image)?, map.original, self.canvas, budget).await?
        } else {
            crate::fusion::resize_async(
                device,
                [image.width(), image.height()],
                [self.canvas.width(), self.canvas.height()],
                image.samples(),
                budget,
            )
            .await?
        };
        Ok((samples, None))
    }

    /// Include no more than one prior reference image in the working set.
    ///
    /// # Errors
    ///
    /// Returns malformed geometry or device errors.
    #[expect(
        clippy::future_not_send,
        reason = "The resident registration input stays on the calling stream"
    )]
    async fn estimate(
        &mut self,
        device: &cubecl::Device,
        index: usize,
        image: &RgbImage,
        budget: usize,
        control: &JobControl,
        retain_input: bool,
    ) -> Result<(SourceMap, Option<ResidentRgb>), JobError> {
        #[cfg(not(target_family = "wasm"))]
        let mut sequential = Affine::IDENTITY;
        let mut common = Affine::IDENTITY;
        let mut resident = None;
        if let Some(model) = self.model {
            if index == self.anchor && self.proxy.is_none() {
                let (proxy, input) = make_proxy(
                    device,
                    image,
                    self.canvas,
                    self.scale_factor,
                    budget,
                    retain_input,
                )
                .await?;
                self.proxy = Some(proxy);
                resident = input;
            } else if index != self.anchor {
                let (source, input) = make_proxy(
                    device,
                    image,
                    self.canvas,
                    self.scale_factor,
                    budget,
                    retain_input,
                )
                .await?;
                resident = input;
                let reference = self
                    .proxy
                    .as_ref()
                    .ok_or("registration reference missing")?;
                control.checkpoint_async(Stage::Register).await?;
                let relative = estimate_pair_async(
                    device,
                    reference,
                    &source,
                    model,
                    self.max_scale_step,
                    self.max_precision,
                )
                .await?
                .transform;
                if self.reference == AlignmentReference::Previous {
                    #[cfg(not(target_family = "wasm"))]
                    {
                        sequential = relative;
                    }
                    common = relative.compose(self.accumulated)?;
                    self.proxy = Some(source);
                } else {
                    common = relative;
                }
            }
        }
        #[cfg(not(target_family = "wasm"))]
        if self.reference != AlignmentReference::Previous && index != 0 {
            sequential = common.compose(self.accumulated.inverse()?)?;
        }
        self.accumulated = common;
        let original = common.rescale_source(
            [self.canvas.width(), self.canvas.height()],
            [image.width(), image.height()],
        )?;
        Ok((
            SourceMap {
                common,
                original,
                #[cfg(not(target_family = "wasm"))]
                sequential,
            },
            resident,
        ))
    }

    /// Release compact reference data and take the geometry for result export.
    pub(super) fn into_transforms(self) -> Vec<SourceMap> {
        self.transforms
    }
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
