//! Streaming Parfait focus fusion and output sharpness measurement.

use std::{borrow::Cow, fmt};

use cubecl::{prelude::*, std::tensor::TensorHandle};

use crate::image_io::PackedRgb16;
use crate::registration::{Coverage, ResidentRgb};

use super::FocusTracking;
use super::buffers::{
    ImageShape, elementwise, empty, read_image, upload, upload_coverage, upload_owned,
};

use convolution::{gaussian_coefficients, reflect};
use inspection::Inspection;

mod compact;
mod convolution;
mod inspection;
mod parfait;

/// GPU/CPU state for one Parfait stack. Scratch lives across frames; each
/// submission completes before accepting a subsequent application operation.
#[derive(Debug)]
pub struct ParfaitAccumulator {
    /// The runtime selected for this job.
    device: cubecl::Device,
    /// The pixel grid shared by inputs, maps and result.
    shape: ImageShape,
    /// Aggregation size selected by the job (normalized to an odd width at use).
    kernel_size: u16,
    /// Device tensors exist only once the first valid frame has arrived.
    state: Result<Option<FocusState>, String>,
    /// Reusable device staging for successive packed frames.
    compact: Option<compact::Staging>,
    /// Next original ordinal when per-pixel source information is requested.
    source_index: Option<u32>,
    /// Which source data the owner will consume from this pass.
    tracking: FocusTracking,
    /// Use one kernel variant for full and partial coverage during alignment.
    bind_full_coverage: bool,
}

/// Validated host or resident samples entering the focus compute stream.
enum FocusInput<'a> {
    /// Normalized interleaved floats.
    Rgb(Cow<'a, [f32]>),
    /// An upload already made during registration.
    Resident(ResidentRgb),
    /// Original RGB16 samples which will be expanded after transfer.
    Packed(PackedRgb16),
}

/// Properties of one submitted input shared by the focus kernels.
#[derive(Clone, Copy)]
struct Submission {
    /// Initialize the accumulator on the first input.
    first: bool,
    /// Ordinal in this pass.
    source: u32,
    /// Save the full weight plane for this particular input.
    capture_weights: bool,
}

/// Allocations reused in every frame. A successful add commits a frame to the
/// running result and synchronizes owned outputs before returning.
struct FocusState {
    /// Client issuing all buffer operations.
    client: Client,
    /// Single-channel input reused between energy and horizontal aggregation.
    luma: TensorHandle,
    /// Spatial contrast energy.
    energy: TensorHandle,
    /// Current frame focus map.
    weights: TensorHandle,
    /// Running total weight.
    scores: TensorHandle,
    /// Running weighted mean of the RGB pixels.
    image: TensorHandle,
    /// Local Gaussian coefficients.
    coefficients: TensorHandle,
    /// Wider contextual evidence for Parfait.
    context: parfait::Context,
    /// Per-pixel source decisions when requested and within budget.
    inspection: Option<Inspection>,
    /// All-covered footprint shared by frames that fill this canvas.
    full_coverage: Option<TensorHandle>,
}

impl fmt::Debug for FocusState {
    /// Report the running image allocation without exposing runtime internals.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("FocusState")
            .field("image", &self.image)
            .finish_non_exhaustive()
    }
}

impl ParfaitAccumulator {
    /// Validate a reference grid, the focus window, and a logical memory budget.
    ///
    /// The image working set reserves 72 bytes per pixel, including the
    /// contextual evidence plane, plus space for both Gaussian stencils.
    /// Runtime pools and compiler overhead are outside this logical budget.
    ///
    /// # Errors
    /// Returns an error for invalid dimensions, a kernel size outside 1–63 or
    /// an insufficient working-data budget. No runtime is started here.
    pub fn new(
        device: &cubecl::Device,
        width: usize,
        height: usize,
        kernel_size: u32,
        max_working_bytes: usize,
    ) -> Result<Self, String> {
        Self::for_job(
            device,
            [width, height],
            kernel_size,
            max_working_bytes,
            FocusTracking::Off,
        )
    }

    /// Check the fusion footprint including the device and readback planes for attribution.
    /// # Errors
    /// Returns an unaddressable layout or a working-data limit error.
    pub(crate) fn check_budget(
        area: usize,
        kernel_size: u16,
        bytes: usize,
        tracking: FocusTracking,
    ) -> Result<(), String> {
        let window = kernel_size | 1;
        let coefficients = window.saturating_add(parfait::Context::width(window));
        let overhead = usize::from(coefficients).saturating_mul(8);
        let additional = match tracking {
            FocusTracking::Off => 0,
            FocusTracking::Source | FocusTracking::SlabMerge => 12,
            FocusTracking::SlabSources => 20,
        };
        crate::validate_working_budget(
            area,
            72_usize.saturating_add(additional),
            bytes.saturating_sub(overhead),
        )
    }

    /// Minimum fusion bytes for the standard focus accumulator before diagnostics.
    pub(crate) fn minimum_bytes(area: usize, kernel: u16) -> usize {
        let window = kernel | 1;
        let coefficients = window.saturating_add(parfait::Context::width(window));
        area.saturating_mul(72)
            .saturating_add(usize::from(coefficients).saturating_mul(8))
    }

    /// Full source neighborhood for a regional proof using this same stencil.
    pub(crate) fn context_halo(kernel: u16) -> usize {
        let window = kernel | 1;
        let broad = parfait::Context::width(window) / 2;
        // Two separable axes use the same support. Each energy sample can
        // reach a wide probe or two neighboring sites in a one-pixel strip.
        // Each blend-weight tap depends on this entire footprint.
        usize::from(broad.max(window / 2))
            .saturating_add(usize::from(parfait::Context::probe(window).max(2)))
            .saturating_add(parfait::WEIGHT_RADIUS)
    }

    /// Validate the normal stack first, keeping source inspection within its working budget.
    /// # Errors
    /// Returns an invalid shape, focus window, or insufficient fusion budget.
    pub(crate) fn for_job(
        device: &cubecl::Device,
        dimensions: [usize; 2],
        kernel_size: u32,
        max_working_bytes: usize,
        tracking: FocusTracking,
    ) -> Result<Self, String> {
        let shape = ImageShape::new(dimensions)?;
        if !(1..=63).contains(&kernel_size) {
            return Err(format!("focus kernel size {kernel_size} is outside 1–63"));
        }
        let kernel_size = u16::try_from(kernel_size).map_err(|error| error.to_string())?;
        Self::check_budget(
            shape.area,
            kernel_size,
            max_working_bytes,
            FocusTracking::Off,
        )?;
        let tracking =
            if Self::check_budget(shape.area, kernel_size, max_working_bytes, tracking).is_err() {
                FocusTracking::Off
            } else {
                tracking
            };
        Ok(Self {
            device: device.clone(),
            shape,
            kernel_size,
            state: Ok(None),
            compact: None,
            source_index: tracking.tracks_sources().then_some(0),
            tracking,
            bind_full_coverage: false,
        })
    }

    /// Reuse the masked kernels for full coverage when the job has reserved its mask.
    pub(crate) const fn with_full_coverage_mask(mut self) -> Self {
        self.bind_full_coverage = true;
        self
    }

    /// Incorporate a finite packed RGB frame. Identity inputs retain their
    /// original f32 precision.
    ///
    /// Submit from one worker on a qualified device. The return marks a real
    /// frame boundary at which no work from this method remains pending.
    ///
    /// # Errors
    /// Returns a sample validation or runtime error. A failed runtime
    /// submission invalidates the accumulator.
    pub fn add_frame(&mut self, samples: &[f32]) -> Result<(), String> {
        self.shape.validate(samples)?;
        cubecl::future::block_on(self.add_normalized_frame(
            Cow::Borrowed(samples),
            None,
            &Coverage::Full,
            false,
        ))
    }

    /// Use validated host samples or the current frame's existing registration input.
    /// The job obtains finite samples from RGB import or checked device readback.
    /// Transfer an owned raster directly to the compute runtime when available.
    ///
    /// # Errors
    /// Returns a sample, layout, device ownership, or runtime completion error.
    #[expect(
        clippy::future_not_send,
        reason = "The original upload belongs to the calling compute stream"
    )]
    pub(crate) async fn add_normalized_frame(
        &mut self,
        samples: Cow<'_, [f32]>,
        resident: Option<ResidentRgb>,
        coverage: &Coverage,
        capture_weights: bool,
    ) -> Result<(), String> {
        let input = if let Some(resident) = resident {
            FocusInput::Resident(resident)
        } else {
            self.shape.validate_count(samples.len())?;
            FocusInput::Rgb(samples)
        };
        self.add_input(input, coverage, capture_weights).await
    }

    /// Transfer RGB16 codes before expanding them to their normalized working samples.
    /// # Errors
    /// Returns a layout or runtime completion error.
    #[expect(
        clippy::future_not_send,
        reason = "Compact expansion and focus fusion share the owning stream"
    )]
    pub(crate) async fn add_packed_rgb16(
        &mut self,
        image: PackedRgb16,
        capture_weights: bool,
    ) -> Result<(), String> {
        self.shape.validate_count(image.count())?;
        self.add_input(FocusInput::Packed(image), &Coverage::Full, capture_weights)
            .await
    }

    /// Submit one validated source and consume the updated result boundary.
    /// # Errors
    /// Returns an invalid resident input or runtime completion error.
    #[expect(
        clippy::future_not_send,
        reason = "The source tensor belongs to the accumulator's stream"
    )]
    async fn add_input(
        &mut self,
        input: FocusInput<'_>,
        coverage: &Coverage,
        capture_weights: bool,
    ) -> Result<(), String> {
        if capture_weights && !self.tracking.captures_weights() {
            return Err("Frame weight capture is unavailable for this focus pass.".to_owned());
        }
        let previous = self.state.as_mut().map_err(|error| error.clone())?;
        let first = previous.is_none();
        // Reject incompatible input before allocating the state that marks the first frame.
        let client = previous
            .as_ref()
            .map_or_else(|| self.device.client(), |state| state.client.clone());
        if !matches!(&input, FocusInput::Packed(_)) {
            self.compact = None;
        }
        let frame = match input {
            FocusInput::Rgb(samples) => upload_owned(&client, samples.into_owned()),
            FocusInput::Resident(input) => {
                input.into_tensor(&client, self.shape.width, self.shape.height)?
            }
            FocusInput::Packed(image) => {
                let count = image.count();
                self.compact
                    .get_or_insert_with(|| compact::Staging::new(&client, count))
                    .expand(&client, image.into_upload())
            }
        };
        let coverage = upload_coverage(&client, coverage);
        let state = previous.get_or_insert_with(|| {
            FocusState::new(
                client,
                self.shape,
                self.kernel_size | 1,
                self.tracking,
                self.bind_full_coverage,
            )
        });
        let submission = Submission {
            first,
            source: self.source_index.unwrap_or_default(),
            capture_weights,
        };
        if let Err(error) = state
            .process(
                self.shape,
                &frame,
                coverage.as_ref().or(state.full_coverage.as_ref()),
                self.kernel_size,
                submission,
            )
            .await
        {
            self.state = Err(error.clone());
            self.compact = None;
            return Err(error);
        }
        self.source_index = self.source_index.map(|index| index.saturating_add(1));
        Ok(())
    }

    /// Return the full-precision fused RGB image without display conversion.
    ///
    /// # Errors
    /// Returns an error for an empty stack or an invalid runtime readback.
    pub fn finish(self) -> Result<Vec<f32>, String> {
        cubecl::future::block_on(self.finish_async()).map(|(samples, _)| samples)
    }

    /// Drain submitted focus kernels and transfer the full-precision result.
    ///
    /// # Errors
    /// Returns an empty-stack or invalid readback error.
    pub(crate) async fn finish_async(self) -> Result<(Vec<f32>, Option<Vec<u32>>), String> {
        let state = self.state?.ok_or("focus accumulator has no frames")?;
        let inspection = if self.tracking == FocusTracking::Source
            && let Some(inspection) = state.inspection
        {
            Some(
                inspection
                    .finish(&state.client, &state.scores, self.shape.area)
                    .await?,
            )
        } else {
            None
        };
        let samples = read_image(&state.client, state.image, self.shape.samples).await?;
        Ok((samples, inspection))
    }

    /// Read Parfait's unquantized winner indices and weights for the current slab.
    ///
    /// # Errors
    /// Returns missing inspection state or a device readback error.
    pub(crate) async fn slab_winners(&self) -> Result<Vec<u32>, String> {
        let state = self.readback_state()?;
        state
            .inspection
            .as_ref()
            .ok_or("Missing slab source records.")?
            .read(&state.client, self.shape.area, 0, 2)
            .await
    }

    /// Read the Parfait weight of the last submitted input.
    ///
    /// # Errors
    /// Returns missing state or an invalid device readback.
    pub(crate) async fn frame_weights(&self) -> Result<Vec<f32>, String> {
        let state = self.readback_state()?;
        let inspection = state.inspection.as_ref().ok_or("Missing frame weights.")?;
        let plane = if self.tracking.tracks_sources() { 2 } else { 0 };
        let words = inspection
            .read(&state.client, self.shape.area, plane, 1)
            .await?;
        let weights: Vec<_> = words.into_iter().map(f32::from_bits).collect();
        if weights.iter().any(|weight| !weight.is_finite()) {
            return Err("The device returned a nonfinite Parfait weight.".to_owned());
        }
        Ok(weights)
    }

    /// Read the normalization denominator used in this Parfait pass.
    ///
    /// # Errors
    /// Returns missing state or an invalid device readback.
    pub(crate) async fn total_weights(&self) -> Result<Vec<f32>, String> {
        let state = self.readback_state()?;
        read_image(&state.client, state.scores.clone(), self.shape.area).await
    }

    /// Borrow the live device state after at least one successful submission.
    ///
    /// # Errors
    /// Returns an empty accumulator or a failed runtime submission.
    fn readback_state(&self) -> Result<&FocusState, String> {
        self.state
            .as_ref()
            .map_err(Clone::clone)?
            .as_ref()
            .ok_or_else(|| "focus accumulator has no frames".to_owned())
    }

    /// Sample the last successfully blended image at a drained frame boundary.
    ///
    /// # Errors
    /// Returns an empty accumulator or a failed device readback.
    pub(crate) async fn preview(&self) -> Result<super::preview::PreviewRaster, String> {
        let state = self.readback_state()?;
        super::preview::capture(&state.client, &state.image, self.shape, 1).await
    }
}

impl FocusState {
    /// Allocate reusable input, accumulation and separable-filter buffers.
    fn new(
        client: Client,
        shape: ImageShape,
        window: u16,
        tracking: FocusTracking,
        bind_full_coverage: bool,
    ) -> Self {
        let coefficients = upload(&client, &gaussian_coefficients(window));
        let context = parfait::Context::new(&client, window);
        let records_sources = tracking.tracks_sources();
        let capture_weights = tracking.captures_weights();
        let inspection = (records_sources || capture_weights)
            .then(|| Inspection::new(&client, shape.area, records_sources, capture_weights));
        Self {
            coefficients,
            context,
            inspection,
            full_coverage: bind_full_coverage
                .then(|| super::buffers::upload_full_coverage(&client, shape.area)),
            luma: empty(&client, shape.area),
            energy: empty(&client, shape.area),
            weights: empty(&client, shape.area),
            scores: empty(&client, shape.area),
            image: empty(&client, shape.samples),
            client,
        }
    }

    /// Run all stages on the same stream and wait for the updated result.
    /// # Errors
    /// Returns a device fault or failed launch for any required result buffer.
    async fn process(
        &self,
        shape: ImageShape,
        frame: &TensorHandle,
        coverage: Option<&TensorHandle>,
        kernel_size: u16,
        submission: Submission,
    ) -> Result<(), String> {
        self.context.submit(
            self,
            shape,
            frame,
            coverage,
            usize::from(kernel_size) / 2,
            submission,
        );
        let inspection = self
            .inspection
            .iter()
            .map(|attribution| &attribution.records.handle);
        self.client
            .sync_buffers(
                [&self.image.handle, &self.scores.handle]
                    .into_iter()
                    .chain(inspection),
            )
            .await
            .map_err(|error| error.to_string())
    }
}

/// Measure mean squared luminance Laplacian.
///
/// Use one ordered device sum per row. Return normalized squared contrast in
/// the image's sample units. A flat image yields zero.
///
/// # Errors
/// Returns shape, sample, memory-budget, or runtime readback errors.
pub fn sharpness(
    device: &cubecl::Device,
    width: usize,
    height: usize,
    samples: &[f32],
    max_working_bytes: usize,
) -> Result<f32, String> {
    cubecl::future::block_on(sharpness_async(
        device,
        width,
        height,
        samples,
        max_working_bytes,
    ))
}

/// Measure mean squared luminance Laplacian with asynchronous device readback.
///
/// # Errors
/// Returns shape, sample, budget or device readback errors.
pub async fn sharpness_async(
    device: &cubecl::Device,
    width: usize,
    height: usize,
    samples: &[f32],
    max_working_bytes: usize,
) -> Result<f32, String> {
    let shape = ImageShape::new([width, height])?;
    shape.validate(samples)?;
    crate::validate_working_budget(shape.area, 56, max_working_bytes)?;
    let client = device.client();
    let input = upload(&client, samples);
    let luma = empty(&client, shape.area);
    let energy = empty(&client, shape.area);
    launch_energy(&client, shape, &input, &luma, &energy);
    let rows = empty(&client, shape.height);
    let (groups, dim) = elementwise(&client, shape.height);
    sum_rows::launch(
        &client,
        groups,
        dim,
        energy.into_arg(),
        rows.clone().into_arg(),
        shape.width,
    );
    let values = read_image(&client, rows, shape.height).await?;
    let count = u32::try_from(shape.area).map_err(|error| error.to_string())?;
    let mean = values.iter().copied().map(f64::from).sum::<f64>() / f64::from(count);
    // Each row's finite f32 sum is already bounded. Averaging nonnegative
    // energy per image pixel cannot exceed the largest finite row sum.
    Ok(clamp_mean(mean))
}

/// Narrow the nonnegative image mean to its original sample precision.
#[expect(
    clippy::cast_possible_truncation,
    reason = "The finite f64 mean is bounded by its f32 row sums."
)]
#[expect(
    clippy::as_conversions,
    reason = "Rust has no From<f64> conversion for the bounded f32 mean."
)]
const fn clamp_mean(mean: f64) -> f32 {
    mean as f32
}

/// Populate luma and focus energy using reusable buffers and the same stream.
fn launch_energy(
    client: &Client,
    shape: ImageShape,
    input: &TensorHandle,
    luma: &TensorHandle,
    energy: &TensorHandle,
) {
    let (groups, dim) = elementwise(client, shape.area);
    rgb_luma::launch(
        client,
        groups.clone(),
        dim,
        input.clone().into_arg(),
        luma.clone().into_arg(),
    );
    focus_energy::launch(
        client,
        groups,
        dim,
        luma.clone().into_arg(),
        energy.clone().into_arg(),
        shape.width,
        shape.height,
    );
}

/// Reduce spatial energy horizontally in deterministic sample order.
#[cube(launch, expand_only)]
fn sum_rows(input: &Tensor<f32>, output: &mut Tensor<f32>, width: usize) {
    if ABSOLUTE_POS >= output.len() {
        terminate!();
    }
    let row = ABSOLUTE_POS * width;
    let mut sum = 0.0_f32;
    for column in 0..width {
        sum += input[row + column];
    }
    output[ABSOLUTE_POS] = sum;
}

/// Compute RGB luminance without integer conversion or channel reordering.
#[cube(launch, expand_only)]
fn rgb_luma(image: &Tensor<f32>, output: &mut Tensor<f32>) {
    if ABSOLUTE_POS >= output.len() {
        terminate!();
    }
    let index = ABSOLUTE_POS * 3;
    output[ABSOLUTE_POS] =
        image[index] * 0.299 + image[index + 1] * 0.587 + image[index + 2] * 0.114;
}

/// Compute the squared luminance Laplacian for output sharpness.
#[cube(launch, expand_only)]
fn focus_energy(input: &Tensor<f32>, output: &mut Tensor<f32>, width: usize, height: usize) {
    if ABSOLUTE_POS >= output.len() {
        terminate!();
    }
    let x = ABSOLUTE_POS % width;
    let y = ABSOLUTE_POS / width;
    let center = input[ABSOLUTE_POS];
    let lap_x = (input[y * width + reflect(x, 0, 1, width)] - center)
        + (input[y * width + reflect(x, 2, 1, width)] - center);
    let lap_y = (input[reflect(y, 0, 1, height) * width + x] - center)
        + (input[reflect(y, 2, 1, height) * width + x] - center);
    let total = lap_x + lap_y;
    output[ABSOLUTE_POS] = total * total;
}
