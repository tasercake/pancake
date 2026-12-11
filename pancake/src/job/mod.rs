//! Shared stack execution, lifecycle, and publication for both frontends.

#[cfg(target_family = "wasm")]
mod browser;
mod cache;
mod capacity;
#[cfg(not(target_family = "wasm"))]
mod events;
#[cfg(not(target_family = "wasm"))]
mod inputs;
mod lifecycle;
mod live;
mod quality;
pub mod region;
mod registration;
#[cfg(not(target_family = "wasm"))]
mod source_identity;
pub(crate) mod stream;
#[cfg(not(target_family = "wasm"))]
mod worker;

use std::fmt::{self, Display};
#[cfg(not(target_family = "wasm"))]
use std::path::PathBuf;

use crate::config::JobSettings;
mod review;
use crate::image_io::RgbImage;
use crate::registration::{Affine, Bounds, Transform};
use crate::runtime::Backend;
#[cfg(not(target_family = "wasm"))]
use crate::{
    config::{DevicePreference, JobConfig},
    image_io::{decode_original, prepare_export},
    runtime::{RuntimeOverride, SelectedRuntime, select_runtime},
};
pub use quality::{FrameQuality, QualityIssue, QualityRegion, QualityReport};
pub use review::{AlignmentPreview, FrameReview, MemoryEstimate, RegistrationStatus, StackReview};

#[cfg(target_family = "wasm")]
pub use browser::{run_browser, run_browser_live, run_browser_replay};
#[cfg(target_family = "wasm")]
pub use capacity::browser_capacity;
pub use lifecycle::{
    Activity, FrameFinding, Generation, JobControl, JobSnapshot, JobState, SnapshotObserver, Stage,
    Stop,
};
pub use live::LivePreview;
#[cfg(not(target_family = "wasm"))]
pub use worker::{StackUpdate, StackWorker};

/// Standard logical working-data cap for one full stack.
///
/// A full stack can hold a registration batch and fusion statistics at once;
/// the smaller primitive budget does not describe those combined resources.
#[cfg(not(target_family = "wasm"))]
const JOB_WORKING_BYTES: usize = 4 * 1024 * 1024 * 1024;

/// Maximum logical budget for a large native bracket with alignment or slabs.
#[cfg(not(target_family = "wasm"))]
const MAX_NATIVE_WORKING_BYTES: usize = 24 * 1024 * 1024 * 1024;

/// Invocation settings shared by synchronous and background execution.
#[cfg(not(target_family = "wasm"))]
#[derive(Clone, Debug)]
pub struct Options {
    /// Total checked logical working-data budget for one request.
    pub working_bytes: usize,
    /// Explicit backend runtime override when qualifying a GPU path.
    pub runtime: Option<RuntimeOverride>,
    /// Physical, qualified wgpu runtime shared with an existing renderer.
    pub prepared_wgpu: Option<SelectedRuntime>,
    /// Estimate relative depth for graphical result inspection.
    pub preview_depth: bool,
    /// Retain frame attribution for supported focus stacks within the budget.
    pub inspect_source: bool,
    /// Optional case-owned JSON Lines diagnostics destination.
    pub events_path: Option<PathBuf>,
}

#[cfg(not(target_family = "wasm"))]
impl Default for Options {
    /// Leave normal device policy enabled and observation disabled.
    fn default() -> Self {
        Self {
            working_bytes: MAX_NATIVE_WORKING_BYTES,
            runtime: None,
            prepared_wgpu: None,
            preview_depth: false,
            inspect_source: false,
            events_path: None,
        }
    }
}

#[cfg(not(target_family = "wasm"))]
impl Options {
    /// Reserve only the standard job capacity when starting the desktop renderer.
    #[must_use]
    pub fn renderer_working_bytes(&self) -> usize {
        self.working_bytes.min(JOB_WORKING_BYTES)
    }

    /// Read application-level runtime and diagnostics environment variables.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic for an unknown or malformed runtime override.
    pub fn from_env() -> Result<Self, String> {
        let runtime = std::env::var_os("PANCAKE_RUNTIME")
            .map(|value| {
                let name = value
                    .to_str()
                    .ok_or("PANCAKE_RUNTIME must be valid UTF-8")?;
                name.parse::<RuntimeOverride>()
                    .map_err(|error| format!("invalid PANCAKE_RUNTIME {name:?}: {error}"))
            })
            .transpose()?;
        Ok(Self {
            runtime,
            events_path: std::env::var_os("CONFORMANCE_EVENTS_PATH").map(PathBuf::from),
            ..Self::default()
        })
    }
}

/// Completed computation and immutable result data, independent of the preview.
#[derive(Debug)]
pub struct StackResult {
    /// Full-precision output in its actual cropped or uncropped canvas.
    image: std::sync::Arc<RgbImage>,
    /// Whether automatic output uses the input RGB transfer function.
    encoded_color: bool,
    /// Optional display-sized focus depth in full canvas coordinates.
    depth: Option<std::sync::Arc<crate::result_view::DepthMap>>,
    /// One packed original index and blend weight per untrimmed canvas pixel.
    source_codes: Option<Vec<u32>>,
    /// Ordered original sources and validated settings for this result.
    #[cfg(not(target_family = "wasm"))]
    config: JobConfig,
    /// Validated settings for an in-memory browser stack.
    #[cfg(target_family = "wasm")]
    settings: JobSettings,
    /// Full first-frame coordinate space.
    canvas: Bounds,
    /// Exact rectangle used for the returned image.
    crop: Bounds,
    /// Maximum valid common crop in the original canvas, when nonempty.
    safe_crop: Option<Bounds>,
    /// Registration transforms keyed by the ordered sources.
    transforms: Vec<registration::SourceMap>,
    /// Runtime that actually completed the numerical stages.
    backend: Backend,
    /// Optional rendered result sharpness.
    sharpness: Option<f32>,
    /// Advisory per-source and spatial observations for this immutable result.
    quality: Option<QualityReport>,
    /// Nonfatal format/observer diagnostics for the caller.
    warnings: Vec<String>,
    /// The requested registered and unregistered review image.
    review_preview: Option<AlignmentPreview>,
    /// Content identity for reopening a named render.
    provenance: Option<crate::project::Provenance>,
}

/// An original's contribution to one pixel in a completed focus stack.
#[derive(Clone, Copy, Debug)]
pub struct SourcePixel {
    /// Zero-based original frame index in the order used to compute the stack.
    pub frame: usize,
    /// Position in the original raster, in pixel-center coordinates before border clamping.
    pub position: [f32; 2],
    /// Largest normalized Parfait blend weight.
    pub weight: f32,
}

/// Split an engine record into the original frame and its retained weight code.
pub(crate) const fn unpack_source_record(record: u32) -> [u16; 2] {
    let [frame_lo, frame_hi, weight_lo, weight_hi] = record.to_le_bytes();
    [
        u16::from_le_bytes([frame_lo, frame_hi]),
        u16::from_le_bytes([weight_lo, weight_hi]),
    ]
}

/// An uncovered pixel has no original index in the packed source plane.
pub(crate) const NO_SOURCE_RECORD: u32 = 65_535;

impl StackResult {
    /// Read the immutable full-precision result.
    #[must_use]
    pub fn image(&self) -> &RgbImage {
        &self.image
    }

    /// Share the automatic result with Retouch without copying the raster.
    #[must_use]
    pub fn shared_image(&self) -> std::sync::Arc<RgbImage> {
        std::sync::Arc::clone(&self.image)
    }

    /// Distinguish integer code-space results from scene-linear stacks.
    #[must_use]
    pub const fn encoded_color(&self) -> bool {
        self.encoded_color
    }

    /// Relative depth estimated from the ordered original frames, when requested.
    #[must_use]
    pub fn depth(&self) -> Option<&crate::result_view::DepthMap> {
        self.depth.as_deref()
    }

    /// Give a retouch project the existing estimate without copying its grid.
    #[must_use]
    pub fn shared_depth(&self) -> Option<std::sync::Arc<crate::result_view::DepthMap>> {
        self.depth.clone()
    }

    /// Retained storage for source inspection, or zero when it is unavailable.
    #[must_use]
    pub fn source_inspection_bytes(&self) -> usize {
        self.source_records().map_or(0, size_of_val)
    }

    /// Borrow packed attribution in row-major order on the full first-frame canvas.
    pub(crate) fn source_records(&self) -> Option<&[u32]> {
        self.source_codes.as_deref()
    }

    /// Inspect the winner at a pixel on the untrimmed first-frame canvas.
    ///
    /// Parfait returns the largest contribution and breaks ties by original order.
    #[must_use]
    pub fn source_at(&self, [x, y]: [usize; 2]) -> Option<SourcePixel> {
        let codes = self.source_records()?;
        if x >= self.canvas.width() || y >= self.canvas.height() {
            return None;
        }
        let address = y.checked_mul(self.canvas.width())?.checked_add(x)?;
        let [frame, code] = unpack_source_record(*codes.get(address)?);
        let frame = usize::from(frame);
        let transform = self.source_mapping(frame)?;
        let [column, row] = [x, y].map(|axis| u16::try_from(axis).map(f32::from).ok());
        Some(SourcePixel {
            frame,
            position: transform.point(column?, row?)?,
            weight: f32::from(code) / f32::from(u16::MAX),
        })
    }

    /// Read the ordered originals used in the job.
    #[cfg(not(target_family = "wasm"))]
    #[must_use]
    pub fn sources(&self) -> &[PathBuf] {
        self.config.inputs()
    }

    /// Number of original frames on the retained registration grid.
    #[must_use]
    pub const fn source_count(&self) -> usize {
        self.transforms.len()
    }

    /// Present the exact registration evidence on the retained source order.
    #[must_use]
    pub fn frame_review(&self) -> StackReview {
        StackReview {
            canvas: [self.canvas.width(), self.canvas.height()],
            resources: MemoryEstimate::for_stack(
                [self.canvas.width(), self.canvas.height()],
                self.source_count(),
                *self.settings(),
            )
            .ok(),
            crop: self
                .safe_crop
                .map(|crop| [crop.x(), crop.y(), crop.width(), crop.height()]),
            frames: self
                .transforms
                .iter()
                .map(registration::SourceMap::report)
                .collect(),
            crop_limited: self.safe_crop.is_none() && !self.settings().check_frames,
            quality: self.quality.clone(),
        }
    }

    /// Exact capture and pixel identity carried by a saved result.
    #[must_use]
    pub const fn provenance(&self) -> Option<&crate::project::Provenance> {
        self.provenance.as_ref()
    }

    /// Record the result identity and reject a rebuild that changed its pixels or placement.
    /// # Errors
    /// Returns an incomplete source catalog or a different archived render.
    pub fn record_provenance(
        &mut self,
        sources: Vec<[u8; 32]>,
        replay: Option<&crate::project::RenderReplay>,
    ) -> Result<(), String> {
        if sources.len() != self.source_count() {
            return Err("The render is missing recorded capture identities.".into());
        }
        let provenance = crate::project::Provenance::new(sources, &self.image);
        if replay
            .and_then(|replay| replay.expected.as_ref())
            .is_some_and(|expected| {
                let crop = self.crop();
                expected.crop != [crop.x(), crop.y(), crop.width(), crop.height()]
                    || expected.provenance != provenance
            })
        {
            return Err("The reconstructed pixels or crop differ from the saved render. Open the retained image or start a new render.".into());
        }
        self.provenance = Some(provenance);
        Ok(())
    }

    /// Read synchronized alignment samples without copying their payloads.
    #[must_use]
    pub const fn alignment_preview(&self) -> Option<&AlignmentPreview> {
        self.review_preview.as_ref()
    }

    /// Read the validated settings used by this job.
    #[must_use]
    pub const fn settings(&self) -> &JobSettings {
        #[cfg(not(target_family = "wasm"))]
        return self.config.settings();
        #[cfg(target_family = "wasm")]
        return &self.settings;
    }

    /// Whether the stack normalized this original with its size-matching resampler.
    #[must_use]
    pub fn resizes_source(&self, source: &RgbImage) -> bool {
        self.settings().alignment == crate::config::AlignmentMode::Off
            && [source.width(), source.height()] != [self.canvas.width(), self.canvas.height()]
            && self
                .canvas
                .matches_aspect([source.width(), source.height()])
    }

    /// Access the uncropped first-frame coordinate system.
    #[must_use]
    pub const fn canvas(&self) -> Bounds {
        self.canvas
    }

    /// Exact bounds of the retained image in the first-frame coordinate space.
    #[must_use]
    pub const fn crop(&self) -> Bounds {
        self.crop
    }

    /// Common valid crop for native manual crop controls.
    #[must_use]
    pub const fn safe_crop(&self) -> Option<Bounds> {
        self.safe_crop
    }

    /// Produce the exact valid crop from an immutable completed result.
    ///
    /// Returns no image if a safe crop is unavailable or already represented.
    ///
    /// # Errors
    ///
    /// Returns invalid result geometry, allocation or sample errors.
    pub fn manually_cropped(&self) -> Result<Option<RgbImage>, String> {
        self.safe_crop
            .filter(|&crop| crop != self.crop)
            .map(|crop| stream::copy_crop(&self.image, self.crop, crop))
            .transpose()
    }

    /// Read an exact affine map, when the original used affine geometry.
    #[must_use]
    pub fn source_transform(&self, index: usize) -> Option<Affine> {
        self.source_mapping(index)?.as_affine()
    }

    /// Read the exact affine or perspective map for an indexed original.
    #[must_use]
    pub fn source_mapping(&self, index: usize) -> Option<Transform> {
        self.transforms.get(index).map(|map| map.original)
    }

    /// Recover the map and interpolation rule for a donor or a linked preview.
    #[must_use]
    pub fn source_sampling(&self, index: usize) -> Option<crate::registration::Sampling> {
        Some(
            (
                self.source_mapping(index)?,
                self.settings().alignment_resampling,
            )
                .into(),
        )
    }

    /// Walk the original-source transforms in the same order as attribution indices.
    pub(crate) fn source_transforms(&self) -> impl ExactSizeIterator<Item = Transform> {
        self.transforms.iter().map(|map| map.original)
    }

    /// Actual completed execution class.
    #[must_use]
    pub const fn backend(&self) -> Backend {
        self.backend
    }

    /// Numerical sharpness measured on the completed retained image if enabled.
    #[must_use]
    pub const fn sharpness(&self) -> Option<f32> {
        self.sharpness
    }

    /// Nonfatal diagnostics accumulated after numerical processing.
    #[must_use]
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }
}

/// Recoverable job outcome at either frontend.
#[derive(Debug)]
pub enum JobError {
    /// Cancellation won a safe boundary before result publication.
    Cancelled,
    /// The requested compute device could not be initialized.
    Runtime(String),
    /// An included original could not be read.
    Unreadable {
        /// Zero-based index in the submitted bracket.
        frame: usize,
        /// Decoder or read failure with the original's name.
        message: String,
    },
    /// A complete result could not be produced or published.
    Failed(String),
}

impl Display for JobError {
    /// Return the cancellation acknowledgement or underlying job diagnostic.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => formatter.write_str("stack cancelled"),
            Self::Failed(message) | Self::Runtime(message) | Self::Unreadable { message, .. } => {
                formatter.write_str(message)
            }
        }
    }
}

impl std::error::Error for JobError {}

impl From<String> for JobError {
    /// Retain a recoverable I/O or compute diagnostic.
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

impl From<&str> for JobError {
    /// Retain a static validation diagnostic.
    fn from(message: &str) -> Self {
        Self::Failed(message.to_owned())
    }
}

/// Describe a failed original and the recovery available in the bracket editor.
#[must_use]
pub fn input_failure(name: &str, detail: &str) -> String {
    format!("Could not read {name}. Relink or exclude this frame and retry. {detail}")
}

/// Use the filename first so the error stays useful inside compact queue rows.
#[cfg(not(target_family = "wasm"))]
fn original_failure(path: &std::path::Path, detail: &str) -> String {
    input_failure(
        &path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy(),
        detail,
    )
}

impl From<Stop> for JobError {
    /// Distinguish a user stop from an illegal lifecycle transition.
    fn from(reason: Stop) -> Self {
        match reason {
            Stop::Cancelled => Self::Cancelled,
            Stop::Closed | Stop::InvalidState => Self::Failed(reason.to_string()),
        }
    }
}

/// Run one complete stack in the calling thread.
///
/// The callback runs after each new frame is successfully accumulated.
///
/// # Errors
///
/// Returns a source, runtime, numerical or export error.
#[cfg(not(target_family = "wasm"))]
pub fn run(
    config: JobConfig,
    options: &Options,
    progress: impl FnMut(JobSnapshot),
) -> Result<StackResult, JobError> {
    let control = JobControl::new(Generation::from_counter(1), config.inputs().len())?;
    run_controlled(config, options, &control, progress)
}

/// Run one complete stack using an externally owned control ticket.
///
/// Each checkpoint observes controls before admitting new bounded work. No
/// failure or cancelled job emits successful completion or publishes a staged
/// export. Retained results are transferred to the caller only after completion.
///
/// # Errors
///
/// Returns cancellation or a validation, source, runtime or output error.
#[cfg(not(target_family = "wasm"))]
pub fn run_controlled(
    config: JobConfig,
    options: &Options,
    control: &JobControl,
    progress: impl FnMut(JobSnapshot),
) -> Result<StackResult, JobError> {
    run_observed(config, options, control, progress, None)
}

/// Run one native job with an optional bounded display subscriber.
///
/// # Errors
/// Returns an invalid controller, failed job, or cancellation.
#[cfg(not(target_family = "wasm"))]
fn run_observed(
    config: JobConfig,
    options: &Options,
    control: &JobControl,
    progress: impl FnMut(JobSnapshot),
    preview: Option<&mut dyn FnMut(LivePreview)>,
) -> Result<StackResult, JobError> {
    control.claim(config.inputs().len())?;
    settle(
        control,
        execute(config, options, control, progress, preview),
    )
}

/// Deliver the final lifecycle notification before returning the outcome.
///
/// # Errors
/// Returns a lifecycle or execution error.
fn settle<T>(control: &JobControl, outcome: Result<T, JobError>) -> Result<T, JobError> {
    match &outcome {
        Ok(_) => control.finish(true)?,
        Err(JobError::Cancelled) => control.settle_cancelled()?,
        Err(_) => control.finish(false)?,
    }
    outcome
}

/// Process originals in order before staging and committing any result output.
///
/// # Errors
///
/// Returns cancellation or a decode, compute, configuration, or output error.
#[cfg(not(target_family = "wasm"))]
fn execute(
    config: JobConfig,
    options: &Options,
    control: &JobControl,
    progress: impl FnMut(JobSnapshot),
    preview: Option<&mut dyn FnMut(LivePreview)>,
) -> Result<StackResult, JobError> {
    control.checkpoint_position(
        Stage::Decode,
        Some(Activity {
            frame: Some(0),
            slab: None,
        }),
    )?;
    let identities = config
        .records_provenance()
        .then(|| {
            config
                .inputs()
                .iter()
                .enumerate()
                .map(|(index, path)| {
                    let identity = source_identity::SourceIdentity::capture(
                        index,
                        path,
                        config.replay(),
                        control,
                    )?;
                    control.record_identified_sources(
                        index.saturating_add(1),
                        config.inputs().len(),
                    )?;
                    Ok(identity)
                })
                .collect::<Result<Vec<_>, JobError>>()
        })
        .transpose()?;
    let initial = config
        .inputs()
        .first()
        .ok_or("stack requires a first input")?;
    let mut initial_strip = Vec::new();
    let first = decode_original(initial, &mut initial_strip)
        .and_then(crate::image_io::Original::into_rgb)
        .map_err(|detail| JobError::Unreadable {
            frame: 0,
            message: original_failure(initial, &detail),
        })?;
    control.record_canvas()?;
    let strip_input = !initial_strip.is_empty();
    drop(initial_strip);
    control.checkpoint_position(Stage::Prepare, Some(Activity::default()))?;
    let settings = config.settings();
    let dimensions = replay_dimensions(&config, &first);
    let working_bytes =
        capacity::native_budget(dimensions, config.inputs().len(), *settings, options)?;
    let runtime =
        choose_runtime(settings, options, working_bytes, dimensions).map_err(|message| {
            if settings.device == DevicePreference::Cpu {
                JobError::Failed(message)
            } else {
                JobError::Runtime(message)
            }
        })?;
    let compact = inputs::compact_canvas(
        settings,
        &first,
        options,
        strip_input && runtime.physical_gpu() && config.replay().is_none(),
    );
    let readers = inputs::reader_count(
        settings,
        &first,
        config.inputs().len(),
        options,
        working_bytes,
        compact.is_some(),
    );
    let product = inputs::with_loader(config.inputs(), readers, compact, |sources| {
        let mut frames = stream::Frames {
            count: config.inputs().len(),
            load: async |index| {
                sources.load(index).map_err(|detail| {
                    config
                        .inputs()
                        .get(index)
                        .map_or_else(|| detail.clone(), |path| original_failure(path, &detail))
                })
            },
        };
        cubecl::future::block_on(stream::process(
            (settings, config.replay().map(|replay| &replay.review)),
            &mut frames,
            first,
            &runtime,
            stream::Resources {
                bytes: working_bytes,
                preview_depth: options.preview_depth,
                inspect_source: options.inspect_source,
            },
            control,
            stream::Updates::new(progress, preview),
        ))
    })?;
    finish_native(config, product, &runtime, options, control, identities)
}

/// Use the first original's dimensions or the frozen registration canvas.
#[cfg(not(target_family = "wasm"))]
fn replay_dimensions(config: &JobConfig, first: &RgbImage) -> [usize; 2] {
    config.replay().map_or_else(
        || [first.width(), first.height()],
        |replay| replay.review.canvas,
    )
}

/// Verify the final result and commit requested rendered delivery.
/// # Errors
/// Returns a changed original, mismatched replay, cancellation, or publication failure.
#[cfg(not(target_family = "wasm"))]
fn finish_native(
    config: JobConfig,
    product: stream::Product,
    runtime: &SelectedRuntime,
    options: &Options,
    control: &JobControl,
    identities: Option<Vec<source_identity::SourceIdentity>>,
) -> Result<StackResult, JobError> {
    runtime.synchronize().map_err(|error| error.to_string())?;

    let mut result = StackResult {
        image: std::sync::Arc::new(product.image),
        encoded_color: product.encoded_color,
        depth: product.depth.map(std::sync::Arc::new),
        source_codes: product.source_codes,
        config,
        canvas: product.canvas,
        crop: product.crop,
        safe_crop: product.safe_crop,
        transforms: product.transforms,
        backend: runtime.backend(),
        sharpness: product.sharpness,
        quality: product.quality,
        warnings: Vec::new(),
        review_preview: product.review_preview,
        provenance: None,
    };
    if let Some(identities) = identities {
        let sources = identities
            .iter()
            .zip(result.sources())
            .map(|(identity, path)| identity.finish(path))
            .collect::<Result<_, _>>()?;
        let replay = result.config.take_replay();
        result.record_provenance(sources, replay.as_deref())?;
    }
    let review = result.frame_review();
    result.warnings = publish(&result, runtime, options, control)?;
    let alignment_warnings = review.named_warnings(|index| {
        result.sources().get(index).map(|path| {
            path.file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
                .into_owned()
        })
    });
    result.warnings.extend(alignment_warnings);
    Ok(result)
}

/// Commit the numerical job and atomically publish any requested image.
/// # Errors
/// Returns cancellation, encoding, or publication failures.
#[cfg(not(target_family = "wasm"))]
fn publish(
    result: &StackResult,
    runtime: &SelectedRuntime,
    options: &Options,
    control: &JobControl,
) -> Result<Vec<String>, JobError> {
    let config = &result.config;
    let settings = *config.settings();
    let staged = if let Some(path) = config.output() {
        control.checkpoint(Stage::Encode)?;
        Some(prepare_export(
            path,
            result.image(),
            settings.bit_depth,
            settings.quality,
            config.inputs(),
        )?)
    } else {
        None
    };
    control.commit()?;
    let mut warnings = Vec::new();
    if let Some(file) = staged {
        if let Some(warning) = file.warning() {
            warnings.push(warning.to_owned());
        }
        if config.replaces_output() {
            file.publish()?;
        } else {
            let _written = file.publish_no_replace()?;
        }
    }
    if !settings.check_frames
        && let Some(path) = &options.events_path
        && let Err(error) = events::completion(path, config, runtime, &result.transforms)
    {
        warnings.push(error);
    }

    Ok(warnings)
}

/// Preserve explicit CPU selection and reuse a compatible renderer's runtime.
///
/// # Errors
///
/// Returns a runtime setup or selection error.
#[cfg(not(target_family = "wasm"))]
fn choose_runtime(
    settings: &JobSettings,
    options: &Options,
    working_bytes: usize,
    dimensions: [usize; 2],
) -> Result<SelectedRuntime, String> {
    let packed = u64::try_from(
        dimensions[0]
            .saturating_mul(dimensions[1])
            .saturating_mul(size_of::<[f32; 3]>()),
    )
    .map_err(|error| error.to_string())?;
    if settings.device != DevicePreference::Cpu
        && settings.gpu_id.is_none()
        && options
            .runtime
            .is_none_or(|value| value == RuntimeOverride::Wgpu)
        && let Some(prepared) = &options.prepared_wgpu
        && prepared.physical_gpu()
        && prepared.wgpu_setup().is_some()
        && packed <= prepared.max_allocation_bytes()
        && prepared.check_job_budget(working_bytes).is_ok()
    {
        return Ok(prepared.clone());
    }
    let runtime = select_runtime(
        settings.device,
        settings.gpu_id,
        working_bytes,
        options.runtime,
    )?;
    if packed <= runtime.max_allocation_bytes() {
        return Ok(runtime);
    }
    if settings.device == DevicePreference::Auto
        && settings.gpu_id.is_none()
        && options.runtime.is_none()
    {
        return select_runtime(DevicePreference::Cpu, None, working_bytes, None);
    }
    let [width, height] = dimensions;
    Err(format!(
        "A {width} × {height} capture needs a {packed}-byte buffer. This device supports {} bytes per buffer. Choose CPU to keep full resolution.",
        runtime.max_allocation_bytes()
    ))
}
