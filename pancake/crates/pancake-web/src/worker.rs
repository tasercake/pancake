//! Safe Rust types at the browser worker boundary.

use std::fmt::Display;
use std::str::FromStr;

use image::{ImageBuffer, Rgb, imageops::FilterType};
use js_sys::{Array, Function, Promise, Uint8Array};
use pancake::config::{BitDepth, DevicePreference, JobSettings};
use pancake::image_io::{ExportFormat, MAX_ENCODED_BYTES, RgbImage, decode_bytes, encode_bytes};
use pancake::job::{Generation, JobControl, JobSnapshot, StackResult, run_browser};
use pancake::runtime::{SelectedRuntime, prepare_browser_runtime};
use serde::Deserialize;
use wasm_bindgen::{JsCast, prelude::*};
use wasm_bindgen_futures::{JsFuture, future_to_promise};
use web_sys::File;

/// Longest edge for a display preview, independent of export size.
const PREVIEW_EDGE: u32 = 1536;

/// One qualified device owned by a dedicated browser worker.
#[wasm_bindgen]
#[derive(Debug)]
pub struct BrowserStacker {
    /// Device and queue shared by all sequential stack requests in this worker.
    runtime: SelectedRuntime,
}

#[wasm_bindgen]
impl BrowserStacker {
    /// Acquire and qualify a WebGPU device.
    ///
    /// # Errors
    /// Rejects when WebGPU or the production kernel probe is unavailable.
    pub async fn open() -> Result<Self, JsValue> {
        let runtime = prepare_browser_runtime().await.map_err(js_error)?;
        Ok(Self { runtime })
    }

    /// Widest supported single buffer in bytes.
    #[wasm_bindgen(getter)]
    #[must_use]
    pub fn max_buffer_bytes(&self) -> f64 {
        f64::from(u32::try_from(self.runtime.max_allocation_bytes()).unwrap_or(u32::MAX))
    }

    /// Start a stack and return its cancellation ticket before awaiting files.
    ///
    /// # Errors
    /// Rejects invalid file handles or settings.
    pub fn start(
        &self,
        files: &Array,
        settings_json: &str,
        on_progress: Function,
    ) -> Result<StackTask, JsValue> {
        let files = files
            .iter()
            .map(|value| {
                value
                    .dyn_into::<File>()
                    .map_err(|_| js_error("expected a local file"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let settings = WebSettings::parse(settings_json).map_err(js_error)?;
        let control =
            JobControl::new(Generation::from_counter(1), files.len()).map_err(js_error)?;
        let job_control = control.clone();
        let runtime = self.runtime.clone();
        let done = future_to_promise(async move {
            let result = run_browser(
                &settings,
                files.len(),
                &runtime,
                &job_control,
                async |index| {
                    let file = files
                        .get(index)
                        .ok_or("source frame index is out of range")?;
                    read_file(file).await
                },
                |snapshot| notify_progress(&on_progress, snapshot),
            )
            .await
            .map_err(js_error)?;
            Ok(BrowserImage { result }.into())
        });
        Ok(StackTask { control, done })
    }
}

/// The result promise and controls for one active stack.
#[wasm_bindgen]
#[derive(Debug)]
pub struct StackTask {
    /// Acknowledges cancellation at the next bounded checkpoint.
    control: JobControl,
    /// Settles once the full result is safe to retain.
    done: Promise,
}

#[wasm_bindgen]
impl StackTask {
    /// Get the promise for the completed image.
    #[wasm_bindgen(getter)]
    pub fn done(&self) -> Promise {
        self.done.clone()
    }

    /// Request cancellation of an active job.
    ///
    /// # Errors
    /// Returns a lifecycle lock error.
    pub fn cancel(&self) -> Result<bool, JsValue> {
        self.control.cancel().map_err(js_error)
    }
}

/// Full-precision image retained in worker memory until replaced or released.
#[wasm_bindgen]
#[derive(Debug)]
pub struct BrowserImage {
    /// Geometry and numerical data from the shared stack engine.
    result: StackResult,
}

#[wasm_bindgen]
impl BrowserImage {
    /// Number of columns after any requested crop.
    #[wasm_bindgen(getter)]
    #[must_use]
    #[expect(
        clippy::missing_const_for_fn,
        reason = "wasm-bindgen exports non-const functions"
    )]
    pub fn width(&self) -> usize {
        self.result.image().width()
    }

    /// Number of rows after any requested crop.
    #[wasm_bindgen(getter)]
    #[must_use]
    #[expect(
        clippy::missing_const_for_fn,
        reason = "wasm-bindgen exports non-const functions"
    )]
    pub fn height(&self) -> usize {
        self.result.image().height()
    }

    /// Build a display-sized PNG while retaining the original output.
    ///
    /// # Errors
    /// Returns invalid geometry, resampling or encoding errors.
    pub fn preview(&self) -> Result<Vec<u8>, JsValue> {
        preview_png(self.result.image()).map_err(js_error)
    }

    /// Encode the full-resolution result with the shared export settings.
    ///
    /// # Errors
    /// Returns an unsupported format or an encoding error.
    pub fn export(&self, extension: &str, depth: &str, quality: u8) -> Result<Vec<u8>, JsValue> {
        let format = match extension {
            "tiff" => ExportFormat::Tiff,
            "png" => ExportFormat::Png,
            "jpg" => ExportFormat::Jpeg,
            "exr" => ExportFormat::Exr,
            _ => return Err(js_error("unsupported export format")),
        };
        let depth = depth.parse::<BitDepth>().map_err(js_error)?;
        encode_bytes(self.result.image(), format, depth, quality).map_err(js_error)
    }
}

/// Decode one source and return a bounded display preview.
///
/// # Errors
/// Returns file read, decoding or preview errors.
#[wasm_bindgen]
#[expect(
    clippy::future_not_send,
    reason = "The file and its promise are owned by this browser worker"
)]
pub async fn preview_file(file: File) -> Result<Vec<u8>, JsValue> {
    let frame = read_file(&file).await.map_err(js_error)?;
    preview_png(&frame).map_err(js_error)
}

/// Build worker settings from optional overrides of the native defaults.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct WebSettings {
    /// Stacking method from the shared settings vocabulary.
    method: Option<String>,
    /// Registration model.
    alignment: Option<String>,
    /// Fixed or sequential registration reference.
    alignment_reference: Option<String>,
    /// Select parameters by stack geometry.
    auto: Option<bool>,
    /// Crop to the overlapping area.
    auto_crop: Option<bool>,
    /// Focus window in pixels.
    kernel_size: Option<u32>,
    /// Pyramid depth.
    pyramid_levels: Option<u32>,
    /// Proxy reduction for registration.
    scale_factor: Option<u32>,
    /// Maximum accepted fractional breathing adjustment.
    max_scale_step: Option<f32>,
    /// Use additional registration samples.
    max_precision: Option<bool>,
    /// Frames in each slab or zero for an unsplit stack.
    slab_size: Option<u32>,
    /// Shared frames in adjacent slabs.
    slab_overlap: Option<u32>,
}

impl WebSettings {
    /// Convert a browser request into the same validated settings used natively.
    ///
    /// # Errors
    /// Rejects unknown, malformed, or out-of-range options.
    fn parse(json: &str) -> Result<JobSettings, String> {
        let options: Self = serde_json::from_str(json).map_err(|error| error.to_string())?;
        let defaults = JobSettings::default();
        let settings = JobSettings {
            method: parse_option(options.method, defaults.method)?,
            alignment: parse_option(options.alignment, defaults.alignment)?,
            alignment_reference: parse_option(
                options.alignment_reference,
                defaults.alignment_reference,
            )?,
            auto: options.auto.unwrap_or(defaults.auto),
            auto_crop: options.auto_crop.unwrap_or(defaults.auto_crop),
            kernel_size: options.kernel_size.unwrap_or(defaults.kernel_size),
            pyramid_levels: options.pyramid_levels.unwrap_or(defaults.pyramid_levels),
            scale_factor: options.scale_factor.unwrap_or(defaults.scale_factor),
            max_scale_step: options.max_scale_step.unwrap_or(defaults.max_scale_step),
            max_precision: options.max_precision.unwrap_or(defaults.max_precision),
            slab_size: options.slab_size.unwrap_or(defaults.slab_size),
            slab_overlap: options.slab_overlap.unwrap_or(defaults.slab_overlap),
            device: DevicePreference::Gpu,
            ..defaults
        };
        settings.validate()?;
        Ok(settings)
    }
}

/// Parse a supplied named setting or use the shared default.
///
/// # Errors
/// Returns the settings module's validation message.
fn parse_option<T: FromStr<Err = &'static str>>(
    value: Option<String>,
    default: T,
) -> Result<T, String> {
    value.map_or(Ok(default), |value| value.parse().map_err(str::to_owned))
}

/// Read one bounded browser File and transfer its ownership into the decoder.
///
/// # Errors
/// Returns a browser read, memory, or codec error.
#[expect(
    clippy::future_not_send,
    reason = "The browser File and promise stay in their creating worker"
)]
async fn read_file(file: &File) -> Result<RgbImage, String> {
    let name = file.name();
    if file.size() > f64::from(MAX_ENCODED_BYTES) {
        return Err(format!("{name} exceeds the encoded image size limit"));
    }
    let buffer = JsFuture::from(file.array_buffer())
        .await
        .map_err(|_| format!("could not read {name}"))?;
    let encoded = Uint8Array::new(&buffer);
    let length = usize::try_from(encoded.length()).map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(length)
        .map_err(|error| error.to_string())?;
    bytes.resize(length, 0);
    encoded.copy_to(&mut bytes);
    decode_bytes(&name, bytes)
}

/// Encode a bounded preview, preserving any embedded color profile.
///
/// # Errors
/// Returns invalid image geometry or an encoding error.
fn preview_png(frame: &RgbImage) -> Result<Vec<u8>, String> {
    let width = u32::try_from(frame.width()).map_err(|error| error.to_string())?;
    let height = u32::try_from(frame.height()).map_err(|error| error.to_string())?;
    let longest = width.max(height);
    if longest <= PREVIEW_EDGE {
        return encode_bytes(frame, ExportFormat::Png, BitDepth::Eight, 95);
    }
    let fitted = |side: u32| {
        side.saturating_mul(PREVIEW_EDGE)
            .checked_div(longest)
            .unwrap_or(1)
            .max(1)
    };
    let pixels = ImageBuffer::<Rgb<f32>, _>::from_raw(width, height, frame.samples())
        .ok_or("invalid source preview geometry")?;
    let reduced =
        image::imageops::resize(&pixels, fitted(width), fitted(height), FilterType::Triangle);
    let preview_width = usize::try_from(reduced.width()).map_err(|error| error.to_string())?;
    let preview_height = usize::try_from(reduced.height()).map_err(|error| error.to_string())?;
    let mut preview = RgbImage::new(preview_width, preview_height, reduced.into_raw())?;
    preview.set_icc_profile(frame.icc_profile().map(<[u8]>::to_vec));
    encode_bytes(&preview, ExportFormat::Png, BitDepth::Eight, 95)
}

/// Publish completed frame counts without blocking the compute job.
fn notify_progress(callback: &Function, snapshot: JobSnapshot) {
    if let (Ok(done), Ok(total)) = (
        u32::try_from(snapshot.completed),
        u32::try_from(snapshot.total),
    ) {
        drop(callback.call2(&JsValue::NULL, &JsValue::from(done), &JsValue::from(total)));
    }
}

/// Convert a recoverable Rust diagnostic into a JavaScript error.
fn js_error(error: impl Display) -> JsValue {
    js_sys::Error::new(&error.to_string()).into()
}
