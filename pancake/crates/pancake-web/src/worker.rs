//! Safe Rust types at the browser worker boundary.

use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use js_sys::{Array, Function, Promise, Uint8Array, Uint32Array};
use pancake::config::{BitDepth, DevicePreference, JobSettings, order_sources};
use pancake::image_io::{
    CameraCodes, ExportFormat, MAX_ENCODED_BYTES, MAX_PREFETCH_JPEG_BYTES, RgbImage, decode_bytes,
    decode_camera_codes,
};
use pancake::job::{
    Generation, JobControl, JobSnapshot, LivePreview, StackResult, run_browser_replay,
};
use pancake::preview::{Quality, Raster, viewport_size};
use pancake::project::RenderReplay;
use pancake::registration::Bounds;
use pancake::result_export::{self, Artifact};
use pancake::result_view::{DepthMap, Scene, Wiggle, scene_colors};
use pancake::runtime::{SelectedRuntime, prepare_browser_runtime};
use serde::{Deserialize, Serialize};
use wasm_bindgen::{JsCast, prelude::*};
use wasm_bindgen_futures::{JsFuture, future_to_promise};

mod backing;
use web_sys::{File, WorkerGlobalScope};
mod retouch;

mod source_header;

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

    /// Check a capture before handing the bracket to the numerical worker.
    ///
    /// An unreadable or unsupported metadata header is deferred to the real
    /// decoder. The working budget never depends on a guessed resolution.
    /// # Errors
    /// Returns invalid stack settings or an unaddressable bracket count.
    #[expect(
        clippy::future_not_send,
        reason = "Header reads stay on their owning browser worker"
    )]
    pub async fn capacity_error(
        &self,
        file: File,
        settings_json: &str,
        count: u32,
        first: bool,
    ) -> Result<Option<String>, JsValue> {
        let name = file.name();
        if file.size() > f64::from(MAX_ENCODED_BYTES) {
            return Ok(Some(format!(
                "{name} exceeds the browser’s {MAX_ENCODED_BYTES}-byte encoded input limit."
            )));
        }
        let Some(size) = source_header::dimensions(&file).await else {
            return Ok(None);
        };
        let settings: JobSettings = serde_json::from_str(settings_json).map_err(js_error)?;
        settings.validate().map_err(js_error)?;
        let count = usize::try_from(count).map_err(js_error)?;
        Ok(pancake::job::browser_capacity(
            size,
            count,
            settings,
            first,
            self.runtime.max_allocation_bytes(),
        )
        .err()
        .map(|reason| format!("{name}. {reason}")))
    }

    /// Start a stack and return its cancellation ticket before awaiting files.
    ///
    /// # Errors
    /// Rejects invalid file handles or settings.
    #[expect(
        clippy::too_many_arguments,
        reason = "Append an optional prefetch callback to the existing worker binding"
    )]
    pub fn start(
        &self,
        files: &Array,
        settings_json: &str,
        on_progress: Function,
        on_preview: Option<Function>,
        observe_state: Option<bool>,
        replay_json: Option<String>,
        prefetch: Option<Function>,
    ) -> Result<StackTask, JsValue> {
        let files = files
            .iter()
            .map(|value| {
                value
                    .dyn_into::<File>()
                    .map_err(|_| js_error("expected a local file"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut settings: JobSettings = serde_json::from_str(settings_json).map_err(js_error)?;
        let replay = replay_json
            .map(|encoded| serde_json::from_str::<RenderReplay>(&encoded))
            .transpose()
            .map_err(js_error)?;
        settings.device = DevicePreference::Gpu;
        settings.gpu_id = None;
        settings.validate().map_err(js_error)?;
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
            let mut fingerprints = vec![None; files.len()];
            let replay = replay.as_ref();
            let load = async |index: usize| {
                let file = files
                    .get(index)
                    .ok_or("source frame index is out of range")?;
                read_stack_file(
                    file,
                    index,
                    &mut fingerprints,
                    replay,
                    prefetch.as_ref().filter(|_| !settings.check_frames),
                )
                .await
            };
            let mut publish_preview = |preview| {
                if let Some(notify) = &on_preview {
                    notify_live_preview(notify, &preview);
                }
            };
            let mut result = run_browser_replay(
                (&settings, replay.map(|replay| &replay.review)),
                files.len(),
                &runtime,
                &job_control,
                load,
                |snapshot| {
                    if !observe {
                        notify_progress(&on_progress, snapshot);
                    }
                },
                on_preview
                    .as_ref()
                    .map(|_| -> &mut dyn FnMut(LivePreview) { &mut publish_preview }),
            )
            .await
            .map_err(|error| js_stack_error(&error))?;
            let sources = fingerprints
                .into_iter()
                .collect::<Option<_>>()
                .ok_or_else(|| js_error("The render is missing a capture identity."))?;
            result
                .record_provenance(sources, replay)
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

    /// Describe saved original and pixel identities for a named render.
    /// # Errors
    /// Returns an error if the report cannot be serialized.
    pub fn provenance(&self) -> Result<String, JsValue> {
        serde_json::to_string(&self.result.provenance()).map_err(js_error)
    }

    /// Describe the exact alignment applied to the submitted bracket.
    ///
    /// # Errors
    /// Returns a serialization failure.
    pub fn frame_review(&self) -> Result<String, JsValue> {
        self.result.frame_review().json().map_err(js_error)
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
        let Some(transform) = self.result.source_mapping(sample.frame) else {
            return "null".into();
        };
        let mut value = serde_json::json!({
            "frame": sample.frame, "position": sample.position, "weight": sample.weight,
            "transform": transform.linear_rows(),
        });
        if let (Some(rows), Some(fields)) = (transform.perspective_rows(), value.as_object_mut()) {
            let _previous =
                fields.insert("projective_transform".to_owned(), serde_json::json!(rows));
        }
        value.to_string()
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

    /// Sample the exact artifact bound to the export sheet.
    /// # Errors
    /// Returns invalid encoding options, missing diagnostics, or a display allocation error.
    pub fn export_preview(&self, recipe: &str) -> Result<BrowserPreview, JsValue> {
        let request: ExportRequest = serde_json::from_str(recipe).map_err(js_error)?;
        let artifact = request.resolve().map_err(js_error)?;
        let raster = result_export::preview(&self.result, artifact).map_err(js_error)?;
        let [width, height] = raster.size;
        Ok(BrowserPreview {
            width,
            height,
            sample_size: [width, height],
            bytes: raster.pixels.into_flattened(),
        })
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

/// Read one bounded browser File and transfer its ownership into the decoder.
///
/// # Errors
/// Returns a browser read, memory, or codec error.
#[expect(
    clippy::future_not_send,
    reason = "The browser File and promise stay in their creating worker"
)]
async fn read_file(file: &File) -> Result<RgbImage, String> {
    decode_bytes(&file.name(), read_encoded_file(file).await?)
}

/// Decode the same bytes recorded for a retained render and reject a changed original.
/// # Errors
/// Returns unreadable file data, a mismatched capture or a decoder failure.
#[expect(
    clippy::future_not_send,
    reason = "The file and read promise stay on one Web Worker"
)]
async fn read_stack_file(
    file: &File,
    index: usize,
    fingerprints: &mut [Option<[u8; 32]>],
    replay: Option<&RenderReplay>,
    prefetch: Option<&Function>,
) -> Result<RgbImage, String> {
    let name = file.name();
    if let Some(load) = prefetch
        && let Some((frame, identity)) = read_prepared_camera(load, index).await
    {
        record_source_identity(index, &name, identity, fingerprints, replay)?;
        return Ok(frame);
    }
    let read_error = |detail: String| pancake::job::input_failure(&name, &detail);
    let encoded = read_encoded_view(file).await.map_err(read_error)?;
    let bytes = copy_encoded_view(&encoded).map_err(read_error)?;
    let identity = browser_fingerprint(&encoded)
        .await
        .unwrap_or_else(|| pancake::retouch::fingerprint(&bytes));
    record_source_identity(index, &name, identity, fingerprints, replay)?;
    decode_bytes(&name, bytes).map_err(|detail| pancake::job::input_failure(&name, &detail))
}

/// Confirm source identity in original order regardless of which worker decoded it.
/// # Errors
/// Returns an unknown or changed input identity.
fn record_source_identity(
    index: usize,
    name: &str,
    identity: [u8; 32],
    fingerprints: &mut [Option<[u8; 32]>],
    replay: Option<&RenderReplay>,
) -> Result<(), String> {
    if let Some(replay) = replay {
        replay.verify_source(index, identity, name)?;
    }
    let previous = fingerprints
        .get_mut(index)
        .ok_or("Missing source identity.")?;
    if previous
        .replace(identity)
        .is_some_and(|before| before != identity)
    {
        return Err(format!("{name} changed during the render."));
    }
    Ok(())
}

/// Read a ready RGB8 transfer or let the regular decoder handle this request.
#[expect(
    clippy::future_not_send,
    reason = "The prepared source buffers are worker-local"
)]
async fn read_prepared_camera(load: &Function, index: usize) -> Option<(RgbImage, [u8; 32])> {
    let index_value = JsValue::from(u32::try_from(index).ok()?);
    let request = load.call1(&JsValue::NULL, &index_value).ok()?;
    let value = JsFuture::from(Promise::resolve(&request)).await.ok()?;
    let parts = value.dyn_into::<Array>().ok()?;
    if parts.length() != 4 || index == 0 {
        return None;
    }
    let dimensions = parts.get(0).dyn_into::<Uint32Array>().ok()?;
    if dimensions.length() != 2 {
        return None;
    }
    let mut size = [0_u32; 2];
    dimensions.copy_to(&mut size);
    let rgb = parts.get(1).dyn_into::<Uint8Array>().ok()?;
    let digest = parts.get(3).dyn_into::<Uint8Array>().ok()?;
    if CameraCodes::rgb_len(size)? != rgb.length() || digest.length() != 32 {
        return None;
    }
    let mut identity = [0_u8; 32];
    digest.copy_to(&mut identity);
    let profile = parts.get(2);
    let profile = if profile.is_null() {
        None
    } else {
        let bytes = profile.dyn_into::<Uint8Array>().ok()?;
        if bytes.length() > 4 * 1024 * 1024 {
            return None;
        }
        Some(bytes.to_vec())
    };
    let frame = CameraCodes {
        size,
        rgb: rgb.to_vec(),
        profile,
    }
    .into_image()
    .ok()?;
    Some((frame, identity))
}

/// Prepare a bounded subsequent JPEG for transfer from a decode worker.
/// # Errors
/// Rejects an unreadable original or a failed JPEG decode.
#[expect(
    clippy::future_not_send,
    reason = "The file and transfer buffers stay in the decode worker"
)]
#[wasm_bindgen]
pub async fn decode_stack_camera(file: File) -> Result<JsValue, JsValue> {
    if file.size() > f64::from(MAX_PREFETCH_JPEG_BYTES) {
        return Ok(JsValue::NULL);
    }
    let view = read_encoded_view(&file).await.map_err(js_error)?;
    let bytes = copy_encoded_view(&view).map_err(js_error)?;
    let identity = browser_fingerprint(&view)
        .await
        .unwrap_or_else(|| pancake::retouch::fingerprint(&bytes));
    let Some(frame) = decode_camera_codes(&file.name(), bytes).map_err(js_error)? else {
        return Ok(JsValue::NULL);
    };
    let parts = Array::new();
    let _ = parts.push(&Uint32Array::from(frame.size.as_slice()));
    let _ = parts.push(&Uint8Array::from(frame.rgb.as_slice()));
    let profile = frame
        .profile
        .as_deref()
        .map_or(JsValue::NULL, |data| Uint8Array::from(data).into());
    let _ = parts.push(&profile);
    let _ = parts.push(&Uint8Array::from(identity.as_slice()));
    Ok(parts.into())
}

/// Read a bounded encoded File into an owned Rust byte buffer.
///
/// # Errors
/// Returns unavailable file bytes or insufficient decoder memory.
#[expect(
    clippy::future_not_send,
    reason = "The file and read promise stay on one Web Worker"
)]
async fn read_encoded_file(file: &File) -> Result<Vec<u8>, String> {
    copy_encoded_view(&read_encoded_view(file).await?)
}

/// Obtain one bounded browser-owned file buffer for decoding or verification.
/// # Errors
/// Returns an unreadable source or a source larger than the encoded input limit.
#[expect(
    clippy::future_not_send,
    reason = "The browser-owned buffer stays in its worker"
)]
async fn read_encoded_view(file: &File) -> Result<Uint8Array, String> {
    let name = file.name();
    if file.size() > f64::from(MAX_ENCODED_BYTES) {
        return Err(format!("{name} exceeds the encoded image size limit"));
    }
    let buffer = JsFuture::from(file.array_buffer())
        .await
        .map_err(|_| format!("could not read {name}"))?;
    Ok(Uint8Array::new(&buffer))
}

/// Copy encoded source bytes into the decoder's memory.
/// # Errors
/// Returns an unaddressable or unavailable decoder allocation.
fn copy_encoded_view(encoded: &Uint8Array) -> Result<Vec<u8>, String> {
    let length = usize::try_from(encoded.length()).map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(length)
        .map_err(|error| error.to_string())?;
    bytes.resize(length, 0);
    encoded.copy_to(&mut bytes);
    Ok(bytes)
}

/// Use the browser's native SHA-256 implementation on the same encoded source view.
#[expect(
    clippy::future_not_send,
    reason = "Web Crypto runs in the worker that owns the encoded buffer"
)]
async fn browser_fingerprint(encoded: &Uint8Array) -> Option<[u8; 32]> {
    let scope = js_sys::global().dyn_into::<WorkerGlobalScope>().ok()?;
    let subtle = scope.crypto().ok()?.subtle();
    let request = subtle
        .digest_with_str_and_js_u8_array("SHA-256", encoded)
        .ok()?;
    let output = JsFuture::from(request).await.ok()?;
    let view = Uint8Array::new(&output);
    if view.length() != 32 {
        return None;
    }
    let mut digest = [0_u8; 32];
    view.copy_to(&mut digest);
    Some(digest)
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

/// Carry the failing input ordinal alongside the user-facing diagnostic.
fn js_stack_error(error: &pancake::job::JobError) -> JsValue {
    let thrown = js_error(error);
    if let pancake::job::JobError::Unreadable { frame, .. } = error
        && let Ok(frame) = u32::try_from(*frame)
    {
        let _stored =
            js_sys::Reflect::set(&thrown, &JsValue::from_str("frame"), &JsValue::from(frame));
    }
    thrown
}

/// Convert a recoverable Rust diagnostic into a JavaScript error.
fn js_error(error: impl Display) -> JsValue {
    js_sys::Error::new(&error.to_string()).into()
}
