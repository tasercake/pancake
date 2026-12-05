//! Local execution from browser-owned input bytes.

use crate::config::{DevicePreference, JobSettings, MAX_INPUT_COUNT};
use crate::image_io::RgbImage;
use crate::runtime::SelectedRuntime;

use super::{
    JobControl, JobError, JobSnapshot, StackResult, Stage, settle,
    stream::{self, Frames},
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
    mut load: impl AsyncFnMut(usize) -> Result<RgbImage, String>,
    progress: impl FnMut(JobSnapshot),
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
                        "a {} × {} frame exceeds this adapter's WebGPU buffer limit. Resize the inputs and try again",
                        image.width(), image.height(),
                    ));
                }
                Ok(image)
            },
        };
        control.checkpoint_async(Stage::Decode).await?;
        let first = (frames.load)(0).await?;
        let resources = stream::Resources { bytes: WORKING_BYTES, preview_depth: true };
        let product = stream::process(settings, &mut frames, first, runtime, resources, control, progress).await?;
        runtime.synchronize_async().await.map_err(|error| error.to_string())?;
        control.checkpoint_async(Stage::Fuse).await?;
        control.commit()?;
        Ok(StackResult {
            image: product.image,
            depth: product.depth,
            settings: *settings,
            canvas: product.canvas,
            crop: product.crop,
            safe_crop: product.safe_crop,
            transforms: product.transforms,
            backend: runtime.backend(),
            sharpness: product.sharpness,
            warnings: Vec::new(),
        })
    }.await;
    settle(control, outcome)
}
