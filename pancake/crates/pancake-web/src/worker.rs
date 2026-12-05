//! Safe Rust types at the browser worker boundary.

use std::fmt::Display;
use std::rc::Rc;
use std::str::FromStr;

use image::{ImageBuffer, Rgb, imageops::FilterType};
use js_sys::{Array, Function, Promise, Uint8Array};
use pancake::config::{BitDepth, DevicePreference, JobSettings};
use pancake::image_io::{ExportFormat, MAX_ENCODED_BYTES, RgbImage, decode_bytes, encode_bytes};
use pancake::job::{
    Generation, JobControl, JobSnapshot, LivePreview, StackResult, run_browser, run_browser_live,
};
use pancake::result_view::{DepthMap, Scene, Wiggle};
use pancake::runtime::{SelectedRuntime, prepare_browser_runtime};
use serde::Deserialize;
use wasm_bindgen::{JsCast, prelude::*};
use wasm_bindgen_futures::{JsFuture, future_to_promise};
use web_sys::File;

/// Longest edge for a source filmstrip tile.
const THUMBNAIL_EDGE: u32 = 160;

/// Read the bundled application's version without attaching a compute device.
#[wasm_bindgen]
#[must_use]
pub fn app_version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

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
        on_preview: Option<Function>,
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
        let generation = Generation::from_counter(1);
        let control = if on_preview.is_some() {
            let notify = on_progress.clone();
            JobControl::observed(
                generation,
                files.len(),
                Rc::new(move |snapshot| {
                    notify_live_status(&notify, snapshot);
                }),
            )
        } else {
            JobControl::new(generation, files.len())
        }
        .map_err(js_error)?;
        let job_control = control.clone();
        let runtime = self.runtime.clone();
        let done = future_to_promise(async move {
            let load = async |index: usize| {
                let file = files
                    .get(index)
                    .ok_or("source frame index is out of range")?;
                read_file(file).await
            };
            let result = if let Some(on_preview) = on_preview {
                run_browser_live(
                    &settings,
                    files.len(),
                    &runtime,
                    &job_control,
                    load,
                    |preview| {
                        notify_live_preview(&on_preview, &preview);
                    },
                )
                .await
            } else {
                run_browser(
                    &settings,
                    files.len(),
                    &runtime,
                    &job_control,
                    load,
                    |snapshot| {
                        notify_progress(&on_progress, snapshot);
                    },
                )
                .await
            }
            .map_err(js_error)?;
            Ok(BrowserImage {
                result,
                manual: None,
            }
            .into())
        });
        Ok(StackTask { control, done })
    }
}

/// The result promise and controls for one active stack.
#[wasm_bindgen]
#[derive(Debug)]
pub struct StackTask {
    /// Acknowledges controls at the next bounded checkpoint.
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

    /// Request a pause and resolve after the active batch drains.
    ///
    /// # Errors
    ///
    /// Returns a lifecycle lock error.
    pub fn pause(&self) -> Result<Promise, JsValue> {
        if !self.control.pause().map_err(js_error)? {
            return Ok(Promise::resolve(&JsValue::FALSE));
        }
        let control = self.control.clone();
        Ok(future_to_promise(async move {
            control
                .pause_acknowledgement()
                .await
                .map(JsValue::from)
                .map_err(js_error)
        }))
    }

    /// Resume a job that has reached the pause boundary.
    ///
    /// # Errors
    ///
    /// Returns a lifecycle lock error.
    pub fn resume(&self) -> Result<bool, JsValue> {
        self.control.resume().map_err(js_error)
    }

    /// Request cancellation of an active job.
    ///
    /// # Errors
    /// Returns a lifecycle lock error.
    pub fn cancel(&self) -> Result<bool, JsValue> {
        self.control.cancel().map_err(js_error)
    }
}

/// Full-precision image retained in worker memory until the workspace resets.
#[wasm_bindgen]
#[derive(Debug)]
pub struct BrowserImage {
    /// Geometry and numerical data from the shared stack engine.
    result: StackResult,
    /// Optional exact post-stack crop used for subsequent preview and export.
    manual: Option<RgbImage>,
}

#[wasm_bindgen]
impl BrowserImage {
    /// Dimensions and crop placement in the original first-frame canvas.
    #[must_use]
    pub fn geometry(&self) -> String {
        let canvas = self.result.canvas();
        let crop = self.bounds();
        let crop_bytes = self
            .result
            .safe_crop()
            .filter(|&bounds| self.manual.is_none() && bounds != crop)
            .map_or(0, |bounds| {
                bounds
                    .width()
                    .saturating_mul(bounds.height())
                    .saturating_mul(size_of::<[f32; 3]>())
            });
        serde_json::json!({
            "width": crop.width(), "height": crop.height(),
            "baseWidth": canvas.width(), "baseHeight": canvas.height(),
            "x": crop.x(), "y": crop.y(), "cropBytes": crop_bytes,
            "depthBytes": self.result.depth().map_or(0, DepthMap::retained_bytes),
        })
        .to_string()
    }

    /// Pair native-size result color with the active crop's depth estimate.
    ///
    /// # Errors
    ///
    /// Returns an unavailable depth estimate, mismatched crop or allocation error.
    pub fn scene(&self) -> Result<BrowserScene, JsValue> {
        let depth = self
            .result
            .depth()
            .ok_or_else(|| js_error("No depth estimate is available."))?;
        let scene = depth.scene(self.image(), self.bounds()).map_err(js_error)?;
        Ok(BrowserScene(scene))
    }

    /// Sample the depth grid at the result viewer's resolution.
    ///
    /// # Errors
    ///
    /// Returns an unavailable depth estimate or mismatched crop.
    pub fn depth_preview(&self, width: u32, height: u32) -> Result<BrowserPreview, JsValue> {
        let depth = self
            .result
            .depth()
            .ok_or_else(|| js_error("No depth estimate is available."))?;
        let [width, height] = viewport_size(self.image(), [width, height]).map_err(js_error)?;
        let [width, height] = [
            usize::try_from(width).map_err(js_error)?,
            usize::try_from(height).map_err(js_error)?,
        ];
        let pixels = depth
            .preview_at(self.bounds(), [width, height])
            .map_err(js_error)?;
        Ok(BrowserPreview {
            width,
            height,
            bytes: pixels.into_flattened(),
        })
    }

    /// Build a display-sized PNG while retaining the original output.
    ///
    /// # Errors
    ///
    /// Returns invalid geometry, resampling or encoding errors.
    pub fn preview(&self, width: u32, height: u32) -> Result<Vec<u8>, JsValue> {
        display_png(self.image(), [width, height]).map_err(js_error)
    }

    /// Retain the exact crop only after its preview can be displayed.
    ///
    /// # Errors
    ///
    /// Returns a crop, preview or encoding error.
    pub fn crop(&mut self, width: u32, height: u32) -> Result<Vec<u8>, JsValue> {
        let image = self
            .result
            .manually_cropped()
            .map_err(js_error)?
            .ok_or_else(|| js_error("This result has no aligned margins to crop."))?;
        let bytes = display_png(&image, [width, height]).map_err(js_error)?;
        self.manual = Some(image);
        Ok(bytes)
    }

    /// Encode the full-resolution result with the shared export settings.
    ///
    /// # Errors
    /// Returns an unsupported format or an encoding error.
    pub fn export(&self, extension: &str, depth: &str) -> Result<Vec<u8>, JsValue> {
        let format = match extension {
            "tiff" => ExportFormat::Tiff,
            "png" => ExportFormat::Png,
            "jpg" => ExportFormat::Jpeg,
            "exr" => ExportFormat::Exr,
            _ => return Err(js_error("unsupported export format")),
        };
        let depth = depth.parse::<BitDepth>().map_err(js_error)?;
        encode_bytes(self.image(), format, depth, self.result.settings().quality).map_err(js_error)
    }
}

/// Display-only color and depth owned by the browser worker.
#[wasm_bindgen]
#[derive(Debug)]
pub struct BrowserScene(Scene);

#[wasm_bindgen]
impl BrowserScene {
    /// Width and height for the transferred display pixels.
    #[must_use]
    pub fn dimensions(&self) -> Vec<usize> {
        self.0.dimensions().to_vec()
    }

    /// Transfer a full-size circular view in display RGBA.
    ///
    /// # Errors
    ///
    /// Returns invalid parameters or a native raster allocation error.
    pub fn wiggle(&self, turn: f32, magnitude: f32, pivot: f32) -> Result<Vec<u8>, JsValue> {
        let view = Wiggle::new(turn, magnitude, pivot).map_err(js_error)?;
        self.0
            .wiggle(view)
            .map(Vec::into_flattened)
            .map_err(js_error)
    }
}

impl BrowserImage {
    /// Locate the active exact crop in the registered canvas.
    fn bounds(&self) -> pancake::registration::Bounds {
        self.result
            .safe_crop()
            .filter(|_| self.manual.is_some())
            .unwrap_or_else(|| self.result.crop())
    }

    /// Read the full-precision image in the active crop revision.
    fn image(&self) -> &RgbImage {
        self.manual.as_ref().unwrap_or_else(|| self.result.image())
    }
}

/// One bounded display raster and the dimensions used to position it.
#[wasm_bindgen]
#[derive(Debug)]
pub struct BrowserPreview {
    /// Encoded source preview or raw grayscale RGBA transferred once.
    bytes: Vec<u8>,
    /// Width of the represented image.
    width: usize,
    /// Height of the represented image.
    height: usize,
}

#[wasm_bindgen]
impl BrowserPreview {
    /// Source dimensions used to place the preview in viewer coordinates.
    #[must_use]
    pub fn dimensions(&self) -> Vec<usize> {
        vec![self.width, self.height]
    }

    /// Transfer the bounded preview without retaining an extra Wasm copy.
    pub fn take_bytes(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.bytes)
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
pub async fn preview_file(
    file: File,
    thumbnail: bool,
    width: u32,
    height: u32,
) -> Result<BrowserPreview, JsValue> {
    let frame = read_file(&file).await.map_err(js_error)?;
    let bytes = if thumbnail {
        let [width, height] = image_size(&frame).map_err(js_error)?;
        let longest = width.max(height);
        let edge = longest.min(THUMBNAIL_EDGE);
        let fitted = [width, height].map(|side| {
            side.saturating_mul(edge)
                .checked_div(longest)
                .unwrap_or(1)
                .max(1)
        });
        preview_png(&frame, fitted)
    } else {
        display_png(&frame, [width, height])
    };
    Ok(BrowserPreview {
        bytes: bytes.map_err(js_error)?,
        width: frame.width(),
        height: frame.height(),
    })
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

/// Encode a photographic preview large enough to cover both physical viewport axes.
///
/// # Errors
/// Returns invalid image geometry or an encoding error.
fn display_png(frame: &RgbImage, viewport: [u32; 2]) -> Result<Vec<u8>, String> {
    preview_png(frame, viewport_size(frame, viewport)?)
}

/// Convert nonempty decoded image dimensions to the resampler's representation.
///
/// # Errors
/// Returns an unrepresentable dimension.
fn image_size(frame: &RgbImage) -> Result<[u32; 2], String> {
    let width = u32::try_from(frame.width()).map_err(|error| error.to_string())?;
    let height = u32::try_from(frame.height()).map_err(|error| error.to_string())?;
    Ok([width, height])
}

/// Preserve the aspect ratio while covering the viewport, capped at native size.
///
/// # Errors
/// Returns an unrepresentable dimension.
fn viewport_size(
    frame: &RgbImage,
    [view_width, view_height]: [u32; 2],
) -> Result<[u32; 2], String> {
    let [width, height] = image_size(frame)?;
    let min_width = view_width.clamp(1, width);
    let min_height = view_height.clamp(1, height);
    let aspect = |axis: u32, required: u32, other: u32| {
        u32::try_from(
            u64::from(axis)
                .saturating_mul(u64::from(required))
                .div_ceil(u64::from(other)),
        )
        .map_err(|error| error.to_string())
    };
    Ok([
        min_width.max(aspect(width, min_height, height)?),
        min_height.max(aspect(height, min_width, width)?),
    ])
}

/// Encode a bounded preview, preserving any embedded color profile.
///
/// # Errors
/// Returns invalid image geometry or an encoding error.
fn preview_png(
    frame: &RgbImage,
    [output_width, output_height]: [u32; 2],
) -> Result<Vec<u8>, String> {
    let [width, height] = image_size(frame)?;
    if (width, height) == (output_width, output_height) {
        return encode_bytes(frame, ExportFormat::Png, BitDepth::Eight, 95);
    }
    let pixels = ImageBuffer::<Rgb<f32>, _>::from_raw(width, height, frame.samples())
        .ok_or("invalid source preview geometry")?;
    let reduced =
        image::imageops::resize(&pixels, output_width, output_height, FilterType::Triangle);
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
        drop(callback.call3(
            &JsValue::NULL,
            &JsValue::from(done),
            &JsValue::from(total),
            &JsValue::from_str(&format!("{:?}", snapshot.stage)),
        ));
    }
}

/// Publish shared phase, acknowledgement and original coordinates.
fn notify_live_status(callback: &Function, snapshot: JobSnapshot) {
    let status = serde_json::json!({
        "completed": snapshot.completed,
        "total": snapshot.total,
        "state": format!("{:?}", snapshot.state),
        "stage": format!("{:?}", snapshot.stage),
        "frame": snapshot.activity.frame,
        "slab": snapshot.activity.slab,
        "stopRequested": snapshot.stop_requested,
        "label": snapshot.progress_label(),
    });
    drop(callback.call1(&JsValue::NULL, &JsValue::from_str(&status.to_string())));
}

/// Return bounded display pixels with full-canvas coordinates for the viewer.
fn notify_live_preview(callback: &Function, preview: &LivePreview) {
    let [width, height] = preview.size;
    let canvas = preview.canvas;
    let info = serde_json::json!({
        "completed": preview.snapshot.completed,
        "previewWidth": width,
        "previewHeight": height,
        "caption": preview.caption(),
        "geometry": {
            "width": canvas.width(), "height": canvas.height(),
            "baseWidth": canvas.width(), "baseHeight": canvas.height(),
            "x": canvas.x(), "y": canvas.y(),
        },
    });
    let bytes = Uint8Array::from(preview.pixels.as_flattened());
    drop(callback.call2(
        &JsValue::NULL,
        &JsValue::from_str(&info.to_string()),
        &bytes,
    ));
}

/// Convert a recoverable Rust diagnostic into a JavaScript error.
fn js_error(error: impl Display) -> JsValue {
    js_sys::Error::new(&error.to_string()).into()
}
