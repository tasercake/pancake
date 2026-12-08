//! Bounded reference tracking while originals stream through one at a time.

use crate::config::{AlignmentMode, AlignmentReference, JobSettings};
use crate::image_io::{Original, RgbImage};
use crate::registration::{
    Affine, Bounds, Frame, Model, ResidentRgb, Thumbnail, estimate_pair_async, estimate_region,
    frame_thumbnail, warp_async,
};

use super::{
    Activity, FrameReview, JobControl, JobError, RegistrationStatus, Stage, stream::Frames,
};

/// Expected geometry of one registered source.
#[derive(Clone, Debug)]
pub(super) struct SourceMap {
    /// Common-canvas map used to calculate symmetric crop.
    pub(super) common: Affine,
    /// Reference-to-source map in the original raster's pixel coordinates.
    pub(super) original: Affine,
    /// Local map before compounding previous-reference steps.
    #[cfg(not(target_family = "wasm"))]
    pub(super) sequential: Affine,
    /// Oriented input dimensions.
    size: [usize; 2],
    /// Evidence behind the chosen transform.
    status: RegistrationStatus,
    /// Score of a measured non-identity registration.
    confidence: f32,
    /// A failed codec or RGB admission during preflight.
    error: Option<String>,
}

impl SourceMap {
    /// Transfer a compact record to the viewer or diagnostic report.
    pub(super) fn report(&self) -> FrameReview {
        FrameReview {
            size: self.size,
            status: self.status,
            confidence: self.confidence,
            transform: self.original.matrix(),
            error: self.error.clone(),
        }
    }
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
    /// Optional rectangle containing meaningful alignment features.
    region: Option<[u8; 4]>,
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
        let anchor = match (model, reference) {
            (Some(_), AlignmentReference::Middle) => frames.count / 2,
            (Some(_), AlignmentReference::Frame(index)) if index > 0 => {
                let index =
                    usize::try_from(index.saturating_sub(1)).map_err(|error| error.to_string())?;
                if index >= frames.count {
                    return Err("The reference frame is outside the submitted bracket.".into());
                }
                index
            }
            _ => 0,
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
            region: settings.alignment_region,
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
            size,
            status: RegistrationStatus::Off,
            confidence: 0.0,
            error: None,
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
            (previous.clone(), None)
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
            self.transforms.push(new.clone());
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

    /// Record one preflight outcome without warping or fusing full-resolution pixels.
    /// # Errors
    /// Returns invalid geometry or a failed registration estimate.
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
        let map = match image {
            Ok(image) => {
                self.estimate(device, index, image, budget, control, false)
                    .await?
                    .0
            }
            Err(error) => SourceMap {
                common: Affine::IDENTITY,
                original: Affine::IDENTITY,
                #[cfg(not(target_family = "wasm"))]
                sequential: Affine::IDENTITY,
                size: [0, 0],
                status: RegistrationStatus::Unreadable,
                confidence: 0.0,
                error: Some(error),
            },
        };
        self.transforms.push(map);
        Ok(())
    }

    /// Fetch the most recent source map for the selected review preview.
    pub(super) fn last_transform(&self) -> Option<Affine> {
        self.transforms.last().map(|map| map.original)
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
        let mut status = RegistrationStatus::Off;
        let mut confidence = 0.0;
        if let Some(model) = self.model {
            status = RegistrationStatus::Reference;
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
                let estimate = self.measure(device, reference, &source, model).await?;
                confidence = estimate.confidence;
                status = if estimate.stationary {
                    RegistrationStatus::Stationary
                } else if confidence > 0.0 {
                    RegistrationStatus::Aligned
                } else {
                    RegistrationStatus::Uncertain
                };
                let relative = estimate.transform;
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
                size: [image.width(), image.height()],
                status,
                confidence,
                error: None,
            },
            resident,
        ))
    }

    /// Run the same estimator on the chosen portion of the canvas.
    ///
    /// # Errors
    /// Returns unsupported geometry or compute errors.
    async fn measure(
        &self,
        device: &cubecl::Device,
        reference: &Thumbnail,
        source: &Thumbnail,
        model: Model,
    ) -> Result<crate::registration::Estimate, String> {
        if let Some(region) = self.region {
            estimate_region(
                device,
                reference,
                source,
                model,
                self.max_scale_step,
                self.max_precision,
                region,
            )
            .await
        } else {
            estimate_pair_async(
                device,
                reference,
                source,
                model,
                self.max_scale_step,
                self.max_precision,
            )
            .await
        }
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
