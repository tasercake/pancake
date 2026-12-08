//! Safe Rust types at the browser worker boundary.

use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::str::FromStr;

use js_sys::{Array, Function, Promise, Uint8Array};
use pancake::config::{BitDepth, DevicePreference, JobSettings, order_sources};
use pancake::image_io::{ExportFormat, MAX_ENCODED_BYTES, RgbImage, decode_bytes};
use pancake::job::{
    Generation, JobControl, JobSnapshot, LivePreview, StackResult, run_browser, run_browser_live,
};
use pancake::preview::{Quality, Raster, viewport_size};
use pancake::registration::Bounds;
use pancake::result_export::{self, Artifact};
use pancake::result_view::{DepthMap, Scene, Wiggle, scene_colors};
use pancake::runtime::{SelectedRuntime, prepare_browser_runtime};
use serde::{Deserialize, Serialize};
use wasm_bindgen::{JsCast, prelude::*};
use wasm_bindgen_futures::{JsFuture, future_to_promise};

mod backing;
use web_sys::File;
mod retouch;

/// Read the bundled application's version without attaching a compute device.
#[wasm_bindgen]
#[must_use]
pub fn app_version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

/// Map imported relative paths to the native workspace's capture order.
/// # Errors
/// Rejects a missing source path or an unrepresentable index.
#[wasm_bindgen]
pub fn source_order(paths: &Array) -> Result<Vec<u32>, JsValue> {
    let mut entries = paths
        .iter()
        .enumerate()
        .map(|(index, path)| {
            let index = u32::try_from(index).map_err(js_error)?;
            let path = path
                .as_string()
                .ok_or_else(|| js_error("Expected a source path."))?;
            Ok((index, PathBuf::from(path)))
        })
        .collect::<Result<Vec<_>, JsValue>>()?;
    order_sources(&mut entries, |entry| entry.1.as_path());
    Ok(entries.into_iter().map(|(index, _)| index).collect())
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
        observe_state: Option<bool>,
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
        let observe = on_preview.is_some() || observe_state.unwrap_or(false);
        let control = if observe {
            let notify = on_progress.clone();
            JobControl::observed(
                generation,
                files.len(),
                Rc::new(move |snapshot| {
                    notify_update(&notify, snapshot);
                }),
            )
        } else {
            JobControl::new(generation, files.len())
        }
        .map_err(js_error)?;
        if observe {
            notify_update(&on_progress, control.snapshot().map_err(js_error)?);
        }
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
                        if !observe {
                            notify_progress(&on_progress, snapshot);
                        }
                    },
                )
                .await
            }
            .map_err(js_error)?;
            let source_labels = if result.source_inspection_bytes() == 0 {
                Vec::new()
            } else {
                files.iter().map(File::name).collect()
            };
            Ok(BrowserImage {
                result,
                source_labels,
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

    /// Request a pause. Its acknowledgement arrives on the job event channel.
    ///
    /// # Errors
    ///
    /// Returns a lifecycle lock error.
    pub fn pause(&self) -> Result<bool, JsValue> {
        self.control.pause().map_err(js_error)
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
    /// Browser-provided basenames in the order used by retained attribution.
    source_labels: Vec<String>,
}

/// The selected artifact settings transferred from the workspace to its worker.
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum ExportRequest {
    /// Encode the full-precision fused pixels.
    Image {
        /// Canonical suffix of the selected encoder.
        suffix: String,
        /// Requested integer precision.
        depth: String,
        /// JPEG quality in percent.
        quality: u8,
    },
    /// Encode the retained relative depth in result crop coordinates.
    Depth,
    /// Encode the retained source attribution and original-name metadata.
    SourceAttribution,
    /// Encode one complete orbit of the retained scene.
    Wiggle {
        /// Parallax range as a fraction of the image's long edge.
        magnitude: f32,
        /// Orbit speed from the workspace controls.
        speed: f32,
        /// Relative depth at the anchor plane.
        pivot: f32,
    },
}

impl ExportRequest {
    /// Resolve the copied wire settings to the canonical encoder settings.
    /// # Errors
    /// Returns an unrecognized fused image format.
    fn resolve(self) -> Result<Artifact, String> {
        match self {
            Self::Image {
                suffix,
                depth,
                quality,
            } => Ok(Artifact::Image {
                format: ExportFormat::from_path(Path::new(&format!("image.{suffix}")))?,
                depth: depth.parse::<BitDepth>()?,
                quality,
            }),
            Self::Depth => Ok(Artifact::Depth),
            Self::SourceAttribution => Ok(Artifact::SourceAttribution),
            Self::Wiggle {
                magnitude,
                speed,
                pivot,
            } => Ok(Artifact::Wiggle {
                magnitude,
                speed,
                pivot,
            }),
        }
    }
}

#[wasm_bindgen]
impl BrowserImage {
    /// Stream a sealed result to browser-owned storage in bounded blocks.
    /// # Errors
    /// Returns an unavailable writer or invalid result metadata.
    pub fn write_cache(&self, sink: Function) -> Result<(), JsValue> {
        self.result
            .write_cache(backing::Sink(sink))
            .map_err(js_error)
    }

    /// Restore an exact result from a local backing reader.
    /// # Errors
    /// Returns an incomplete read, checksum failure or invalid capture labels.
    pub fn read_cache(source: Function, names: Vec<String>) -> Result<Self, JsValue> {
        let result = StackResult::read_cache(backing::Source(source)).map_err(js_error)?;
        if result.source_count() != names.len() {
            return Err(js_error("Stored result is missing its original labels."));
        }
        Ok(Self {
            result,
            source_labels: names,
        })
    }

    /// Describe the exact alignment applied to the submitted bracket.
    ///
    /// # Errors
    /// Returns a serialization failure.
    pub fn frame_review(&self) -> Result<String, JsValue> {
        self.result.frame_review().json().map_err(js_error)
    }

    /// Packing metadata for the two before and after review rasters.
    #[must_use]
    pub fn alignment_preview_size(&self) -> Option<Vec<usize>> {
        self.result.alignment_preview().map(|pair| {
            let [width, height] = pair.before.size;
            vec![pair.frame, width, height]
        })
    }

    /// Consecutive RGBA rasters, both sampled on the same registration grid.
    #[must_use]
    pub fn alignment_preview_pixels(&self) -> Vec<u8> {
        self.result
            .alignment_preview()
            .map_or_else(Vec::new, |pair| {
                pair.before
                    .pixels
                    .iter()
                    .chain(&pair.aligned.pixels)
                    .flatten()
                    .copied()
                    .collect()
            })
    }

    /// Whether a compatible image encoder has a common profile to embed.
    #[must_use]
    pub fn has_embedded_profile(&self) -> bool {
        self.result.image().icc_profile().is_some()
    }

    /// Dimensions and crop placement in the original first-frame canvas.
    #[must_use]
    pub fn geometry(&self) -> String {
        let canvas = self.result.canvas();
        let crop = self.result.crop();
        serde_json::json!({
            "width": crop.width(), "height": crop.height(),
            "baseWidth": canvas.width(), "baseHeight": canvas.height(),
            "x": crop.x(), "y": crop.y(),
            "depthBytes": self.result.depth().map_or(0, DepthMap::retained_bytes),
            "inspectionBytes": self.result.source_inspection_bytes(),
        })
        .to_string()
    }

    /// Read one retained attribution without transferring a full-resolution map.
    #[must_use]
    pub fn source_at(&self, x: usize, y: usize) -> String {
        let Some(sample) = self.result.source_at([x, y]) else {
            return "null".into();
        };
        let Some(transform) = self.result.source_transform(sample.frame) else {
            return "null".into();
        };
        serde_json::json!({
            "frame": sample.frame, "position": sample.position, "weight": sample.weight,
            "transform": transform.matrix(),
        })
        .to_string()
    }

    /// Prepare transferable color and depth for the separate animation worker.
    ///
    /// # Errors
    ///
    /// Returns an unavailable depth estimate or a raster allocation error.
    pub fn wiggle_source(&self) -> Result<WiggleSource, JsValue> {
        let depth = self
            .result
            .depth()
            .ok_or_else(|| js_error("No depth estimate is available."))?;
        let (grid, samples) = depth.grid();
        let canvas = self.result.canvas();
        let crop = self.result.crop();
        let geometry = WiggleGeometry {
            canvas: [canvas.width(), canvas.height()],
            crop: [crop.x(), crop.y(), crop.width(), crop.height()],
            grid,
        };
        Ok(WiggleSource {
            geometry: serde_json::to_string(&geometry).map_err(js_error)?,
            colors: scene_colors(self.result.image())
                .map_err(js_error)?
                .into_flattened(),
            samples: samples.to_vec(),
        })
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
        let [width, height] =
            viewport_size(self.result.image(), [width, height]).map_err(js_error)?;
        let [width, height] = [
            usize::try_from(width).map_err(js_error)?,
            usize::try_from(height).map_err(js_error)?,
        ];
        let pixels = depth
            .preview_at(self.result.crop(), [width, height])
            .map_err(js_error)?;
        Ok(BrowserPreview {
            width,
            height,
            sample_size: [width, height],
            bytes: pixels.into_flattened(),
        })
    }

    /// Build a display-sized PNG while retaining the original output.
    ///
    /// # Errors
    ///
    /// Returns invalid geometry, resampling or encoding errors.
    pub fn preview(&self, width: u32, height: u32) -> Result<Vec<u8>, JsValue> {
        display_png(self.result.image(), [width, height]).map_err(js_error)
    }

    /// Sample the stack for Slint without encoding and decoding a temporary PNG.
    /// # Errors
    /// Returns an invalid geometry or raster sampling error.
    pub fn preview_raster(&self, width: u32, height: u32) -> Result<BrowserPreview, JsValue> {
        browser_preview(self.result.image(), display_quality([width, height]), true)
            .map_err(js_error)
    }

    /// Encode the selected artifact and verify the picker name against its encoder.
    ///
    /// # Errors
    /// Returns an unsupported artifact, invalid destination or encoding error.
    pub fn export(
        &self,
        recipe: &str,
        destination: &str,
        progress: &Function,
    ) -> Result<Vec<u8>, JsValue> {
        let request: ExportRequest = serde_json::from_str(recipe).map_err(js_error)?;
        let artifact = request.resolve().map_err(js_error)?;
        artifact
            .validate_path(Path::new(destination))
            .map_err(js_error)?;
        result_export::encode_with_source_labels(
            &self.result,
            artifact,
            &self.source_labels,
            |completed, total| {
                progress
                    .call2(&JsValue::UNDEFINED, &completed.into(), &total.into())
                    .is_ok()
            },
        )
        .map_err(js_error)
    }
}

/// Shape of a full-size color plane and its first-frame depth coordinates.
#[derive(Debug, Deserialize, Serialize)]
struct WiggleGeometry {
    /// Original width and height before the crop.
    canvas: [usize; 2],
    /// Crop origin and size.
    crop: [usize; 4],
    /// Dimensions of the bounded depth map.
    grid: [usize; 2],
}

/// Send one result representation from the stack worker to the animation worker.
#[wasm_bindgen]
#[derive(Debug)]
pub struct WiggleSource {
    /// Serialized crop, canvas and grid geometry.
    geometry: String,
    /// Full-size display RGBA bytes.
    colors: Vec<u8>,
    /// Compact depth map in the first-frame canvas.
    samples: Vec<f32>,
}

#[wasm_bindgen]
impl WiggleSource {
    /// Describe the retained crop and depth map.
    #[must_use]
    pub fn geometry(&self) -> String {
        self.geometry.clone()
    }

    /// Release the color bytes for transfer.
    pub fn take_colors(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.colors)
    }

    /// Release the compact depth samples for transfer.
    pub fn take_samples(&mut self) -> Vec<f32> {
        std::mem::take(&mut self.samples)
    }
}

/// Display-only color and depth owned by the animation worker.
#[wasm_bindgen]
#[derive(Debug)]
pub struct BrowserScene(Scene);

#[wasm_bindgen]
impl BrowserScene {
    /// Rebuild the shared scene after a transfer from the stack worker.
    /// # Errors
    /// Returns invalid color shape, depth samples or crop geometry.
    pub fn from_transfer(
        geometry: &str,
        colors: &[u8],
        samples: Vec<f32>,
    ) -> Result<Self, JsValue> {
        let geometry: WiggleGeometry = serde_json::from_str(geometry).map_err(js_error)?;
        let [width, height] = geometry.canvas;
        let [x, y, crop_width, crop_height] = geometry.crop;
        let canvas = Bounds::new(0, 0, width, height).map_err(js_error)?;
        let crop = Bounds::new(x, y, crop_width, crop_height).map_err(js_error)?;
        let (pixels, remainder) = colors.as_chunks::<4>();
        if !remainder.is_empty() || crop_width.checked_mul(crop_height) != Some(pixels.len()) {
            return Err(js_error("Wiggle pixels do not match the retained crop."));
        }
        let depth = DepthMap::from_grid(canvas, geometry.grid, samples).map_err(js_error)?;
        let mut raster = Vec::new();
        raster.try_reserve_exact(pixels.len()).map_err(js_error)?;
        raster.extend_from_slice(pixels);
        depth
            .scene_from_colors(crop, raster)
            .map(Self)
            .map_err(js_error)
    }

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
    /// Actual dimensions of the sampled display raster.
    sample_size: [usize; 2],
}

#[wasm_bindgen]
impl BrowserPreview {
    /// Source dimensions used to place the preview in viewer coordinates.
    #[must_use]
    pub fn dimensions(&self) -> Vec<usize> {
        vec![self.width, self.height]
    }

    /// Physical dimensions of the transferred display pixels.
    #[must_use]
    pub fn raster_dimensions(&self) -> Vec<usize> {
        self.sample_size.to_vec()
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
    rgba: Option<bool>,
) -> Result<BrowserPreview, JsValue> {
    let frame = read_file(&file).await.map_err(js_error)?;
    let quality = if thumbnail {
        Quality::Thumbnail
    } else {
        display_quality([width, height])
    };
    browser_preview(&frame, quality, rgba.unwrap_or(false)).map_err(js_error)
}

/// Sample the same display raster for both the Slint transport and encoded preview callers.
/// # Errors
/// Returns an invalid or oversized raster, or a PNG encoding failure.
fn browser_preview(
    frame: &RgbImage,
    quality: Quality,
    raw: bool,
) -> Result<BrowserPreview, String> {
    let raster = Raster::sample(frame, quality)?;
    let sample_size = raster.size;
    let bytes = if raw {
        raster.pixels.into_flattened()
    } else {
        raster.png()?
    };
    Ok(BrowserPreview {
        bytes,
        width: frame.width(),
        height: frame.height(),
        sample_size,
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
    /// Optional percent bounds for the registration estimator.
    alignment_region: Option<[u8; 4]>,
    /// Run frame review without fusion.
    check_frames: bool,
    /// Source whose alignment should be displayed.
    review_frame: Option<u32>,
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
            alignment_region: options.alignment_region,
            check_frames: options.check_frames,
            review_frame: options.review_frame,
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

/// Use the default shared grid when a standalone caller has no viewport.
fn display_quality(viewport: [u32; 2]) -> Quality {
    if viewport.contains(&0) {
        Quality::Viewer
    } else {
        Quality::Viewport(viewport)
    }
}

/// Encode a viewport-sized display raster using the shared preview code.
/// # Errors
/// Returns a sampling, allocation, or PNG encoding error.
fn display_png(frame: &RgbImage, viewport: [u32; 2]) -> Result<Vec<u8>, String> {
    Raster::sample(frame, display_quality(viewport))?.png()
}

/// Publish the same confirmed state and action availability as the native workspace.
fn notify_update(callback: &Function, snapshot: JobSnapshot) {
    drop(callback.call1(
        &JsValue::NULL,
        &JsValue::from_str(&snapshot.presentation().to_string()),
    ));
}

/// Notify direct stack callers of completed frames and the admitted stage.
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
