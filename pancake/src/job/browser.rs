//! Local execution from browser-owned input bytes.

use crate::config::{DevicePreference, JobSettings, MAX_INPUT_COUNT};
use crate::image_io::{Original, RgbImage};
use crate::runtime::SelectedRuntime;

use super::{
    Activity, JobControl, JobError, JobSnapshot, LivePreview, StackResult, Stage,
    capacity::{BROWSER_WORKING_BYTES, browser_capacity},
    settle,
    stream::{self, Frames, Updates},
};

/// Run one in-memory stack on the worker's qualified WebGPU device.
///
/// The loader decodes one original by index and may reopen it for overlapping
/// slabs or a middle reference. Report progress only after completed device
/// work. Browser callers can pause, resume or stop at the same safe boundaries.
///
/// # Errors
///
/// Returns invalid settings, cancellation, file, memory, or compute errors.
#[expect(
    clippy::future_not_send,
    reason = "Each browser job and its input decoder live on a single Web Worker"
)]
pub async fn run_browser(
    settings: &JobSettings,
    count: usize,
    runtime: &SelectedRuntime,
    control: &JobControl,
    load: impl AsyncFnMut(usize) -> Result<RgbImage, String>,
    progress: impl FnMut(JobSnapshot),
) -> Result<StackResult, JobError> {
    execute(
        (settings, None),
        count,
        runtime,
        control,
        load,
        Updates::new(progress, None),
    )
    .await
}

/// Run the browser job with a bounded live composite subscriber.
///
/// # Errors
///
/// Returns invalid settings, cancellation, file, memory, or compute errors.
#[expect(
    clippy::future_not_send,
    reason = "The browser owns the preview callback on its worker"
)]
pub async fn run_browser_live(
    settings: &JobSettings,
    count: usize,
    runtime: &SelectedRuntime,
    control: &JobControl,
    load: impl AsyncFnMut(usize) -> Result<RgbImage, String>,
    mut preview: impl FnMut(LivePreview),
) -> Result<StackResult, JobError> {
    let updates = Updates::new(|_| {}, Some(&mut preview));
    execute((settings, None), count, runtime, control, load, updates).await
}

/// Use the already verified registration maps of a render or correction.
///
/// # Errors
/// Returns invalid geometry, cancellation, decode, memory, or compute errors.
#[expect(
    clippy::future_not_send,
    reason = "Browser sources and callbacks are owned by the worker"
)]
pub async fn run_browser_replay(
    request: (&JobSettings, Option<&super::StackReview>),
    count: usize,
    runtime: &SelectedRuntime,
    control: &JobControl,
    load: impl AsyncFnMut(usize) -> Result<RgbImage, String>,
    progress: impl FnMut(JobSnapshot),
    preview: Option<&mut dyn FnMut(LivePreview)>,
) -> Result<StackResult, JobError> {
    execute(
        request,
        count,
        runtime,
        control,
        load,
        Updates::new(progress, preview),
    )
    .await
}

/// Execute on the owning Web Worker with the chosen output callbacks.
///
/// # Errors
/// Returns a validation, job control, decoding, or runtime error.
#[expect(
    clippy::future_not_send,
    reason = "The browser input and updates are worker-local"
)]
async fn execute(
    (settings, replay): (&JobSettings, Option<&super::StackReview>),
    count: usize,
    runtime: &SelectedRuntime,
    control: &JobControl,
    mut load: impl AsyncFnMut(usize) -> Result<RgbImage, String>,
    updates: Updates<'_, impl FnMut(JobSnapshot)>,
) -> Result<StackResult, JobError> {
    settings.validate()?;
    if settings.device == DevicePreference::Cpu || settings.gpu_id.is_some() {
        return Err("browser stacks use the browser's WebGPU adapter".into());
    }
    if !u32::try_from(count).is_ok_and(|length| (2..=MAX_INPUT_COUNT).contains(&length)) {
        return Err(format!("select between 2 and {MAX_INPUT_COUNT} input frames").into());
    }
    runtime.check_job_budget(BROWSER_WORKING_BYTES)?;
    control.claim(count)?;
    let outcome = async {
        let mut frames = Frames {
            count,
            load: async |index| {
                let image = load(index).await?;
                browser_capacity(
                    [image.width(), image.height()],
                    count,
                    *settings,
                    index == 0,
                    runtime.max_allocation_bytes(),
                )?;
                Ok(Original::Rgb(image))
            },
        };
        control
            .checkpoint_at_async(
                Stage::Decode,
                Some(Activity {
                    frame: Some(0),
                    slab: None,
                }),
            )
            .await?;
        let first = (frames.load)(0)
            .await
            .and_then(Original::into_rgb)
            .map_err(|message| JobError::Unreadable { frame: 0, message })?;
        validate_replay_canvas(replay, count, settings, runtime)?;
        control.record_canvas()?;
        let resources = stream::Resources {
            bytes: BROWSER_WORKING_BYTES,
            preview_depth: true,
            inspect_source: true,
        };
        // Some WebKit versions only dispatch uncaptured errors as events. Read
        // the error scopes before accepting the pixels or committing a result.
        let device = &runtime
            .wgpu_setup()
            .ok_or("The browser stack requires a WebGPU device.")?
            .device;
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
        let processed = stream::process(
            (settings, replay),
            &mut frames,
            first,
            runtime,
            resources,
            control,
            updates,
        )
        .await;
        let internal = internal.pop();
        let validation = validation.pop();
        let (internal, validation) = (internal.await, validation.await);
        let product = processed?;
        if let Some(error) = validation.or(internal) {
            return Err(JobError::Runtime(format!(
                "WebGPU rejected the stack. {error}"
            )));
        }
        runtime
            .synchronize_async()
            .await
            .map_err(|error| error.to_string())?;
        control.checkpoint_async(Stage::Finalize).await?;
        control.commit()?;
        Ok(StackResult {
            image: std::sync::Arc::new(product.image),
            encoded_color: product.encoded_color,
            depth: product.depth.map(std::sync::Arc::new),
            source_codes: product.source_codes,
            settings: *settings,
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
        })
    }
    .await;
    settle(control, outcome)
}

/// Account for the saved canvas even when the first selected capture is smaller.
/// # Errors
/// Returns a reference canvas that exceeds the browser adapter's limits.
fn validate_replay_canvas(
    replay: Option<&super::StackReview>,
    count: usize,
    settings: &JobSettings,
    runtime: &SelectedRuntime,
) -> Result<(), JobError> {
    if let Some(review) = replay {
        browser_capacity(
            review.canvas,
            count,
            *settings,
            true,
            runtime.max_allocation_bytes(),
        )?;
    }
    Ok(())
}
