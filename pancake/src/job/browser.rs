//! Local execution from browser-owned input bytes.

use crate::config::{DevicePreference, JobSettings, MAX_INPUT_COUNT};
use crate::image_io::{Original, RgbImage};
use crate::runtime::SelectedRuntime;

use super::{
    Activity, JobControl, JobError, JobSnapshot, LivePreview, StackResult, Stage, settle,
    stream::{self, Frames, Updates},
};

/// Keep the stack's checked working set within the Wasm address space.
const WORKING_BYTES: usize = 3 * 1024 * 1024 * 1024;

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
        settings,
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
    execute(settings, count, runtime, control, load, updates).await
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
    settings: &JobSettings,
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
    runtime.check_job_budget(WORKING_BYTES)?;
    control.claim(count)?;
    let outcome = async {
        let mut frames = Frames {
            count,
            load: async |index| {
                let image = load(index).await?;
                let packed = image.samples().len().checked_mul(size_of::<f32>())
                    .and_then(|bytes| u64::try_from(bytes).ok())
                    .ok_or("frame exceeds browser addressing")?;
                if packed > runtime.max_allocation_bytes() {
                    return Err(format!(
                        "A {} × {} frame exceeds this browser's WebGPU buffer limit. Open the bracket on the desktop and use CPU processing to keep its capture resolution.",
                        image.width(), image.height(),
                    ));
                }
                Ok(Original::Rgb(image))
            },
        };
        control.checkpoint_at_async(Stage::Decode, Some(Activity { frame: Some(0), slab: None })).await?;
        let first = (frames.load)(0).await?.into_rgb()?;
        let resources = stream::Resources { bytes: WORKING_BYTES, preview_depth: true, inspect_source: true };
        let product = stream::process(settings, &mut frames, first, runtime, resources, control, updates).await?;
        runtime.synchronize_async().await.map_err(|error| error.to_string())?;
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
            warnings: Vec::new(),
            review_preview: product.review_preview,
        })
    }.await;
    settle(control, outcome)
}
