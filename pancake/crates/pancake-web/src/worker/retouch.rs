//! Browser bindings for the same Retouch controller used by the desktop worker.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use js_sys::{Array, Function, Promise, Reflect, Uint8Array};

use pancake::config::{AlignmentMode, BitDepth, DevicePreference, JobSettings, Method};
use pancake::image_io::{ExportFormat, MAX_ENCODED_BYTES, RgbImage, decode_bytes};
use pancake::job::{Generation, JobControl, StackResult, run_browser_replay};
use pancake::registration::{Affine, Sampling};
use pancake::retouch::delivery::{self, Artifact};
use pancake::retouch::{
    CaptureCatalog, DONOR_RESIDENT_LIMIT, Document, Editor, Encoding, Input, LinkedProject,
    MAX_PROJECT_BYTES, OriginalCapture, RasterBacking, Update, fingerprint, resize_original,
    stack_brush_frames,
};
use serde::Deserialize;
use wasm_bindgen::{JsCast as _, prelude::*};
use wasm_bindgen_futures::JsFuture;
use web_sys::File;

use super::{BrowserImage, BrowserPreview, BrowserStacker, js_error};

/// Resubmit the exact archived registration and check both its source and output identity.
/// # Errors
/// Returns missing or changed originals, unsupported settings, or a failed WebGPU render.
#[expect(
    clippy::future_not_send,
    reason = "Browser replay owns browser File handles"
)]
async fn rebuild_linked_render(
    stacker: &BrowserStacker,
    render: &pancake::project::Variant,
    files: &[File],
) -> Result<StackResult, JsValue> {
    let replay = render
        .frozen_geometry()
        .and_then(pancake::project::Geometry::replay)
        .map_err(js_error)?;
    let expected = replay
        .expected
        .as_ref()
        .ok_or_else(|| js_error("Missing render identity."))?;
    let paths: Vec<_> = render.recipe.included_paths().collect();
    let settings = JobSettings {
        device: DevicePreference::Gpu,
        gpu_id: None,
        ..render.recipe.settings
    };
    let control = JobControl::new(Generation::from_counter(1), paths.len()).map_err(js_error)?;
    let failed_original = Cell::new(false);
    let mut result = run_browser_replay(
        (&settings, Some(&replay.review)),
        paths.len(),
        &stacker.runtime,
        &control,
        async |index| {
            let path = paths.get(index).ok_or("Missing source path.")?;
            let identity = expected
                .provenance
                .sources
                .get(index)
                .ok_or("Missing original identity.")?;
            let loaded = linked_pixels(files, path, *identity).await;
            if loaded.is_err() {
                failed_original.set(true);
            }
            loaded
        },
        |_| {},
        None,
    )
    .await
    .map_err(|error| {
        if failed_original.get() {
            missing_originals(&error.to_string())
        } else {
            js_error(error)
        }
    })?;
    result
        .record_provenance(expected.provenance.sources.clone(), Some(&replay))
        .map_err(js_error)?;
    Ok(result)
}

/// Verify the selected file by content, using its recorded name only to locate candidates.
/// # Errors
/// Returns a missing, changed, inaccessible or undecodable capture.
#[expect(
    clippy::future_not_send,
    reason = "A worker File is never sent across Rust threads"
)]
async fn linked_pixels(
    files: &[File],
    path: &Path,
    identity: [u8; 32],
) -> Result<RgbImage, String> {
    let path = path.to_string_lossy();
    let name = path
        .rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .ok_or("The saved source has no file name.")?;
    for file in files.iter().filter(|file| file.name() == name) {
        let bytes = super::read_encoded_file(file).await?;
        if fingerprint(&bytes) == identity {
            return decode_bytes(name, bytes);
        }
    }
    Err(format!("Choose the folder containing the original {name}."))
}

/// Signal that the user can fix the failure by granting the original project files.
fn missing_originals(message: &str) -> JsValue {
    let error = js_sys::Error::new(message);
    error.set_name("MissingProjectOriginals");
    error.into()
}

/// Retouch data owned by the dedicated compute worker.
#[wasm_bindgen]
#[derive(Debug)]
pub struct BrowserRetouch {
    /// Shared editor and revision graph.
    editor: Editor,
    /// Stored revision in a project or the original unedited state.
    saved: [usize; 4],
    /// Source IDs resolved once in capture order.
    frames: BTreeMap<usize, usize>,
    /// Capture fingerprints recorded by stacking or donor admission.
    fingerprints: BTreeMap<usize, [u8; 32]>,
    /// Numerical settings of the active result, when retained.
    settings: JobSettings,
}

/// Retouch encoder choices carried unchanged from the delivery sheet.
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum ExportRequest {
    /// One flattened image with an explicit encoder.
    Image {
        /// Canonical suffix of the requested codec.
        suffix: String,
        /// Effective integer bit depth.
        depth: String,
        /// JPEG quality on the percent scale.
        quality: u8,
    },
    /// TIFF containing the edited layers.
    LayeredTiff,
    /// Tar archive containing repaired image areas and masks.
    PatchBundle,
    /// Current temporary selection as PNG.
    SelectionMask,
    /// A repair layer's mask as PNG.
    LayerMask {
        /// Ordinal captured when the sheet opened.
        index: u16,
    },
    /// Editable workfile with verified image references.
    Project,
}

impl ExportRequest {
    /// Resolve the encoder recipe supplied by the shared sheet.
    /// # Errors
    /// Returns an invalid flattened image format or precision.
    fn resolve(self) -> Result<Artifact, String> {
        Ok(match self {
            Self::Image {
                suffix,
                depth,
                quality,
            } => Artifact::Image {
                format: ExportFormat::from_path(Path::new(&format!("image.{suffix}")))?,
                depth: depth.parse::<BitDepth>()?,
                quality,
            },
            Self::LayeredTiff => Artifact::LayeredTiff,
            Self::PatchBundle => Artifact::PatchBundle,
            Self::SelectionMask => Artifact::SelectionMask,
            Self::LayerMask { index } => Artifact::LayerMask { index },
            Self::Project => Artifact::Project,
        })
    }
}

#[wasm_bindgen]
impl BrowserImage {
    /// Suggest likely alternative captures without reading their files.
    #[must_use]
    pub fn brush_frames(&self, x: f32, y: f32, count: usize) -> Vec<usize> {
        stack_brush_frames(&self.result, [x, y], count)
    }

    /// Enter Retouch over this immutable computed stack.
    ///
    /// # Errors
    /// Returns invalid result bounds or image geometry.
    pub fn retouch(&self) -> Result<BrowserRetouch, JsValue> {
        let document = Document::from_stack(&self.result).map_err(js_error)?;
        let mut editor = BrowserRetouch::new(document);
        editor.settings = *self.result.settings();
        if let Some(provenance) = self.result.provenance() {
            editor
                .fingerprints
                .extend(provenance.sources.iter().copied().enumerate());
        }
        Ok(editor)
    }
}

#[wasm_bindgen]
impl BrowserRetouch {
    /// Label the originals in their retained order before decoding donors.
    ///
    /// # Errors
    /// Returns malformed capture labels.
    pub fn set_capture_labels(&mut self, labels: &str) -> Result<(), JsValue> {
        self.editor
            .set_capture_labels(serde_json::from_str(labels).map_err(js_error)?);
        Ok(())
    }

    /// Pin an original already admitted by the browser's source loader.
    ///
    /// # Errors
    /// Returns an unavailable donor.
    pub fn pin(&mut self, donor: usize) -> Result<(), JsValue> {
        self.editor.pin(donor).map_err(js_error)
    }

    /// Keep an original selected for sequential frame browsing.
    /// # Errors
    /// Rejects an unavailable donor.
    pub fn pin_original(&mut self, donor: usize, index: usize) -> Result<(), JsValue> {
        self.editor.pin_original(donor, index).map_err(js_error)
    }

    /// Whether the photographer chose an explicit source for background repair.
    #[must_use]
    #[expect(
        clippy::missing_const_for_fn,
        reason = "wasm_bindgen can only export non-const methods"
    )]
    pub fn has_pinned_source(&self) -> bool {
        self.editor.pinned_source().is_some()
    }

    /// Resolve frame numbers using the shared desktop and browser grammar.
    /// # Errors
    /// Returns an out-of-range capture or malformed list.
    pub fn repair_frames(text: &str, count: usize) -> Result<Vec<usize>, JsValue> {
        pancake::retouch::repair_frame_range(text, count).map_err(js_error)
    }

    /// Use a second result after the owner verifies the same file identities.
    ///
    /// # Errors
    /// Returns incompatible alignment or unavailable donor storage.
    pub fn pin_alternate(
        &mut self,
        base: &BrowserImage,
        other: &BrowserImage,
    ) -> Result<(), JsValue> {
        self.editor
            .pin_alternate(&base.result, &other.result)
            .map_err(js_error)
    }

    /// Load a durable Pancake project from a user-selected handle.
    ///
    /// # Errors
    /// Rejects an oversized, invalid, inaccessible or unsupported workfile.
    #[expect(
        clippy::future_not_send,
        reason = "The browser file and project are worker-local"
    )]
    pub async fn open(file: File) -> Result<Self, JsValue> {
        let bytes = file_bytes(&file, MAX_PROJECT_BYTES).await?;
        Ok(Self::new(Document::open(&bytes).map_err(js_error)?))
    }

    /// Open a project in bounded reads and page large donors from its immutable File.
    /// # Errors
    /// Returns invalid project bytes or an unavailable file reader.
    pub fn open_backed(source: Function, page: &Function) -> Result<Self, JsValue> {
        let document =
            Document::read_project_backed(super::backing::Source(source), |offset, bytes| {
                let value = |number: u64| {
                    u32::try_from(number)
                        .map(JsValue::from)
                        .map_err(|error| error.to_string())
                };
                let handle = page
                    .call2(&JsValue::NULL, &value(offset)?, &value(bytes)?)
                    .map_err(|error| browser_storage_error(&error))?;
                Ok(Box::new(
                    BrowserBacking::new(handle).map_err(|error| browser_storage_error(&error))?,
                ))
            })
            .map_err(js_error)?;
        Ok(Self::new(document))
    }

    /// Rebuild a linked project from user-granted original files and saved registration.
    /// # Errors
    /// Returns a missing original, changed capture, failed reconstruction or invalid edit graph.
    #[expect(
        clippy::future_not_send,
        reason = "The workfile stream, media handles and compute device belong to the worker"
    )]
    pub async fn open_linked(
        stacker: &BrowserStacker,
        source: Function,
        files: &Array,
        cached: Option<BrowserImage>,
    ) -> Result<Self, JsValue> {
        let project = LinkedProject::read(super::backing::Source(source)).map_err(js_error)?;
        let files = files
            .iter()
            .map(|file| {
                file.dyn_into::<File>()
                    .map_err(|_| js_error("Expected an original file."))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let rebuilt = if cached
            .as_ref()
            .is_some_and(|image| project.matches_base(&image.result))
        {
            None
        } else if let Some(render) = project.render() {
            Some(rebuild_linked_render(stacker, render, &files).await?)
        } else {
            None
        };
        let base = rebuilt
            .as_ref()
            .or_else(|| cached.as_ref().map(|image| &image.result));
        let mut originals = BTreeMap::new();
        for (index, source) in project.sources() {
            let mut image = linked_pixels(&files, &source.path, source.fingerprint)
                .await
                .map_err(|message| missing_originals(&message))?;
            if let Some(bounds) = source.bounds().map_err(js_error)?
                && project.source_size(index) != Some([image.width(), image.height()])
            {
                image = resize_original(stacker.runtime.device(), image, bounds, 768 * 1024 * 1024)
                    .await
                    .map_err(js_error)?;
            }
            let _previous = originals.insert(index, Arc::new(image));
        }
        Ok(Self::new(
            project.finish(base, originals).map_err(js_error)?,
        ))
    }

    /// Read the cache key embedded as a hint in a normal editable project.
    /// # Errors
    /// Returns invalid project metadata or an unsafe cache key.
    pub fn linked_cache_hint(source: Function) -> Result<Option<String>, JsValue> {
        LinkedProject::cache_hint(super::backing::Source(source))
            .map_err(js_error)?
            .map(|hint| serde_json::to_string(&hint))
            .transpose()
            .map_err(js_error)
    }

    /// Attach a frozen ordered bracket to the editable workfile.
    /// # Errors
    /// Returns invalid stack-project metadata.
    pub fn set_stack_project(&mut self, serialized: &str) -> Result<(), JsValue> {
        let project = pancake::project::Project::decode(serialized.as_bytes()).map_err(js_error)?;
        self.settings = project.recipe.settings;
        self.editor.set_stack_project(project).map_err(js_error)
    }

    /// Workfile recipe needed to reopen its owning tab.
    /// # Errors
    /// Returns an invalid or oversized project.
    pub fn stack_project(&self) -> Result<Option<String>, JsValue> {
        self.editor
            .document()
            .stack_project()
            .map(|project| String::from_utf8(project.encode().map_err(js_error)?).map_err(js_error))
            .transpose()
    }

    /// Open a completed local recovery manifest and its immutable image chunks.
    ///
    /// # Errors
    /// Returns failure if a manifest, chunk, or checksum is unavailable.
    pub fn recover(header: &[u8], readers: &Array) -> Result<Self, JsValue> {
        let document = Document::read_checkpoint(header, |index| {
            let index = u32::try_from(index).map_err(|error| error.to_string())?;
            let read = readers
                .get(index)
                .dyn_into::<Function>()
                .map_err(|_| "Recovery is missing an image chunk.")?;
            Ok(RecoveryReader { read, offset: 0 })
        })
        .map_err(js_error)?;
        let mut editor = Self::new(document);
        editor.saved = [usize::MAX; 4];
        Ok(editor)
    }

    /// Freeze metadata and asset references while the editor can keep painting.
    #[must_use]
    pub fn checkpoint(&self) -> BrowserCheckpoint {
        BrowserCheckpoint(self.editor.document().clone())
    }

    /// State of the controls projected by the shared Slint presenter.
    #[must_use]
    pub fn state(&self) -> String {
        self.editor.state()
    }

    /// Serialized signature for the source and registration shown in comparison.
    #[must_use]
    pub fn comparison_state(&self) -> String {
        let (donor, pinned, [x, y], gain) = self.editor.comparison_state();
        format!("{donor:?}:{pinned}:{x}:{y}:{gain}")
    }

    /// Bounds of the editing surface in first-frame coordinates.
    #[must_use]
    pub fn bounds(&self) -> Vec<usize> {
        let crop = self.editor.document().crop();
        vec![crop.x(), crop.y(), crop.width(), crop.height()]
    }

    /// Revision to associate with persistence and export responses.
    #[must_use]
    #[expect(
        clippy::missing_const_for_fn,
        reason = "wasm-bindgen exports ordinary methods"
    )]
    pub fn revision(&self) -> usize {
        self.editor.document().revision()
    }

    /// Whether this workfile has unsaved layer changes.
    #[must_use]
    pub fn dirty(&self) -> bool {
        self.saved != self.editor.document().save_point()
    }

    /// Identify the exported history head and all durable branch metadata.
    #[must_use]
    pub fn save_point(&self) -> Vec<usize> {
        self.editor.document().save_point().to_vec()
    }

    /// Acknowledge publication of a previously requested history state.
    ///
    /// # Errors
    /// Returns an invalid save token.
    pub fn saved(&mut self, point: Vec<usize>) -> Result<(), JsValue> {
        self.saved = point
            .try_into()
            .map_err(|_| js_error("Invalid save point."))?;
        Ok(())
    }

    /// Apply a serialized command from the shared workspace.
    ///
    /// # Errors
    /// Returns invalid event data or an unavailable operation.
    pub fn input(&mut self, json: &str) -> Result<bool, JsValue> {
        let input: Input = serde_json::from_str(json).map_err(js_error)?;
        Ok(self.editor.input(&input).map_err(js_error)? == Update::Image)
    }

    /// Load an original with its stored registration for editing.
    ///
    /// # Errors
    /// Returns invalid index, profile, file contents or size.
    #[expect(
        clippy::future_not_send,
        reason = "The source file and editor belong to this worker"
    )]
    pub async fn admit_frame(
        &mut self,
        result: &BrowserImage,
        runtime: &BrowserStacker,
        index: usize,
        file: File,
        storage: Option<Function>,
    ) -> Result<usize, JsValue> {
        if let Some(&id) = self.frames.get(&index) {
            return Ok(id);
        }
        let map = result
            .result
            .source_sampling(index)
            .ok_or_else(|| js_error("Original registration is unavailable."))?;
        let bytes =
            file_bytes(&file, usize::try_from(MAX_ENCODED_BYTES).map_err(js_error)?).await?;
        let digest = fingerprint(&bytes);
        if self
            .expected_fingerprint(index)
            .is_some_and(|previous| previous != digest)
        {
            return Err(js_error("The file differs from the recorded original."));
        }
        let image = decode_bytes(&file.name(), bytes).map_err(js_error)?;
        let (image, map) = if result.result.resizes_source(&image) {
            let resized = resize_original(
                runtime.runtime.device(),
                image,
                result.result.canvas(),
                MAX_PROJECT_BYTES,
            )
            .await
            .map_err(js_error)?;
            (resized, Affine::IDENTITY.into())
        } else {
            (image, map)
        };
        let image = Arc::new(image);
        let id = self.admit(&file.name(), image, map, storage).await?;
        let _prior = self.frames.insert(index, id);
        let _old = self.fingerprints.insert(index, digest);
        Ok(id)
    }

    /// Resolve already-recorded bytes before reading a capture from local storage.
    #[must_use]
    pub fn known_fingerprint(&self, index: usize) -> Vec<u8> {
        self.expected_fingerprint(index)
            .map_or_else(Vec::new, |hash| hash.to_vec())
    }

    /// Return the start of a stroke that needs an original capture.
    /// # Errors
    /// Returns malformed input or an invalid coordinate.
    pub fn stack_brush_start(&self, json: &str) -> Result<Option<Box<[f32]>>, JsValue> {
        let input: Input = serde_json::from_str(json).map_err(js_error)?;
        Ok(self
            .editor
            .stack_brush_start(&input)
            .map_err(js_error)?
            .map(Box::<[f32]>::from))
    }

    /// Choose an automatic source for this stroke.
    ///
    /// # Errors
    /// Returns missing or incompatible registration and pixel data.
    pub fn prepare_brush(&mut self, x: f32, y: f32, sources: &[usize]) -> Result<(), JsValue> {
        self.editor
            .prepare_stack_brush(
                [x, y],
                sources,
                self.settings.method == Method::ExposureFusion,
            )
            .map_err(js_error)
    }

    /// Preview a background repair from a registered original.
    ///
    /// # Errors
    /// Returns an unavailable original or an unsuitable selection.
    pub fn preview_background(&mut self, frame: usize) -> Result<(), JsValue> {
        if let Some(source) = self.editor.pinned_source() {
            return self.editor.preview_background(source).map_err(js_error);
        }
        let source = self
            .frames
            .get(&frame)
            .copied()
            .or_else(|| {
                self.editor
                    .document()
                    .capture_catalog()
                    .and_then(|catalog| catalog.originals.get(frame))
                    .and_then(|capture| capture.embedded)
            })
            .ok_or_else(|| js_error("Relink the last original frame to repair the background."))?;
        self.editor.preview_background(source).map_err(js_error)
    }

    /// Record the encoded source fingerprints and exact reference-space transforms.
    ///
    /// # Errors
    /// Returns an invalid catalog, fingerprint, or capture transform.
    pub fn catalog(
        &mut self,
        result: &BrowserImage,
        names_and_hashes: &str,
    ) -> Result<(), JsValue> {
        let facts: Vec<(String, Option<[u8; 32]>)> =
            serde_json::from_str(names_and_hashes).map_err(js_error)?;
        let canvas = result.result.canvas();
        let originals = facts
            .into_iter()
            .enumerate()
            .map(|(index, (name, fingerprint))| {
                let sample = result
                    .result
                    .source_sampling(index)
                    .ok_or_else(|| js_error("Original registration is unavailable."))?;
                Ok::<OriginalCapture, JsValue>(OriginalCapture {
                    name,
                    fingerprint: self.expected_fingerprint(index).or(fingerprint),
                    transform: sample.transform.linear_rows(),
                    projective_transform: sample.transform.perspective_rows(),
                    sampling: sample.filter,
                    embedded: self.frames.get(&index).copied(),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.editor
            .set_capture_catalog(CaptureCatalog {
                canvas: [canvas.x(), canvas.y(), canvas.width(), canvas.height()],
                resize_unregistered: result.result.settings().alignment == AlignmentMode::Off,
                originals,
            })
            .map_err(js_error)
    }

    /// Count the originals in a saved workfile.
    #[must_use]
    pub fn capture_count(&self) -> usize {
        self.editor
            .document()
            .capture_catalog()
            .map_or(0, |catalog| catalog.originals.len())
    }

    /// Check a relocated original and apply the recorded normalization to its immutable pixels.
    ///
    /// # Errors
    /// Returns a missing original, mismatched content, or decoding or storage failure.
    #[expect(
        clippy::future_not_send,
        reason = "The file and browser scratch handle are worker-local"
    )]
    pub async fn relink(
        &mut self,
        runtime: &BrowserStacker,
        index: usize,
        file: File,
        storage: Option<Function>,
    ) -> Result<(), JsValue> {
        let bytes =
            file_bytes(&file, usize::try_from(MAX_ENCODED_BYTES).map_err(js_error)?).await?;
        self.relink_bytes(runtime, index, file.name(), bytes, storage)
            .await
    }

    /// Match a file selected alongside a batch of other originals.
    /// # Errors
    /// Returns unavailable data or a verified match that fails to decode.
    #[expect(
        clippy::future_not_send,
        reason = "The original and backing stay in the browser worker"
    )]
    pub async fn relink_matching(
        &mut self,
        runtime: &BrowserStacker,
        file: File,
        storage: Option<Function>,
    ) -> Result<bool, JsValue> {
        let bytes =
            file_bytes(&file, usize::try_from(MAX_ENCODED_BYTES).map_err(js_error)?).await?;
        let name = file.name();
        let catalog = self
            .editor
            .document()
            .capture_catalog()
            .ok_or_else(|| js_error("Open a project that records originals."))?;
        let Some(index) = catalog.missing_original(&name, fingerprint(&bytes)) else {
            return Ok(false);
        };
        self.relink_bytes(runtime, index, name, bytes, storage)
            .await?;
        Ok(true)
    }

    /// Publish a batch relink summary from the current capture catalog.
    /// # Errors
    /// Returns a message when the selected files linked none of the missing originals.
    pub fn report_relinked(&mut self, linked: usize) -> Result<(), JsValue> {
        let missing = self
            .editor
            .document()
            .capture_catalog()
            .map_or(0, |catalog| {
                catalog
                    .originals
                    .iter()
                    .filter(|capture| capture.embedded.is_none())
                    .count()
            });
        self.editor
            .report_relinked(linked, missing)
            .map_err(js_error)
    }

    /// Decode one verified capture using the original registration and color metadata.
    /// # Errors
    /// Returns a missing original, changed content, or decoding or storage failure.
    #[expect(
        clippy::future_not_send,
        reason = "The scratch backing and renderer stay in the browser worker"
    )]
    async fn relink_bytes(
        &mut self,
        runtime: &BrowserStacker,
        index: usize,
        name: String,
        bytes: Vec<u8>,
        storage: Option<Function>,
    ) -> Result<(), JsValue> {
        let mut catalog = self
            .editor
            .document()
            .capture_catalog()
            .cloned()
            .ok_or_else(|| js_error("Save the project before relinking its originals."))?;
        let capture = catalog.match_original(index, &bytes).map_err(js_error)?;
        let source = pancake::retouch::ProjectSource {
            path: name.into(),
            fingerprint: capture
                .fingerprint
                .ok_or_else(|| js_error("The original has no recorded identity."))?,
            resize: catalog.resize_unregistered.then_some(catalog.canvas),
        };
        if let Some(donor) = capture.embedded {
            self.editor
                .relink_capture_path(index, &source.path)
                .map_err(js_error)?;
            return self.editor.link_asset(donor, source).map_err(js_error);
        }
        let image = decode_bytes(&capture.name, bytes).map_err(js_error)?;
        let canvas = catalog.canvas_bounds().map_err(js_error)?;
        let (image, transform) = if catalog
            .resizes_original(capture, [image.width(), image.height()])
            .map_err(js_error)?
        {
            (
                resize_original(runtime.runtime.device(), image, canvas, MAX_PROJECT_BYTES)
                    .await
                    .map_err(js_error)?,
                Affine::IDENTITY.into(),
            )
        } else {
            (image, capture.source_sampling().map_err(js_error)?)
        };
        let donor = self
            .admit(&capture.name, Arc::new(image), transform, storage)
            .await?;
        self.editor
            .relink_capture_path(index, &source.path)
            .map_err(js_error)?;
        self.editor.link_asset(donor, source).map_err(js_error)?;
        catalog
            .originals
            .get_mut(index)
            .ok_or_else(|| js_error("Choose a captured frame."))?
            .embedded = Some(donor);
        self.editor.set_capture_catalog(catalog).map_err(js_error)
    }

    /// Import a grayscale selection mask at its validated first-frame placement.
    ///
    /// # Errors
    /// Returns a storage, dimensions, format, or placement error.
    #[expect(
        clippy::future_not_send,
        reason = "The selection file is read by the editing worker"
    )]
    pub async fn import_mask(&mut self, file: File) -> Result<(), JsValue> {
        let bytes = file_bytes(&file, 128 * 1024 * 1024).await?;
        self.editor.import_mask(&bytes).map_err(js_error)
    }

    /// Reuse the browser runtime to fuse selected registered capture IDs.
    ///
    /// # Errors
    /// Returns unavailable sources, invalid settings, or resource errors.
    #[expect(
        clippy::future_not_send,
        reason = "The browser worker owns the variant renderer"
    )]
    pub async fn restack(
        &mut self,
        runtime: &BrowserStacker,
        frames: Vec<u32>,
        method: &str,
        apply: bool,
        cancel: Function,
    ) -> Result<(), JsValue> {
        let method = if method.is_empty() {
            self.settings.method
        } else {
            method.parse().map_err(js_error)?
        };
        let settings = JobSettings {
            method,
            ..self.settings
        };
        let donors = frames
            .into_iter()
            .map(|frame| {
                let frame = usize::try_from(frame).map_err(js_error)?;
                self.frames
                    .get(&frame)
                    .copied()
                    .or_else(|| {
                        self.editor
                            .document()
                            .capture_catalog()
                            .and_then(|catalog| catalog.originals.get(frame))
                            .and_then(|capture| capture.embedded)
                    })
                    .ok_or_else(|| js_error("Relink the selected original before restacking it."))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let _id = self
            .editor
            .restack(&runtime.runtime, &settings, &donors, apply, |_, _| {
                if cancel
                    .call0(&JsValue::UNDEFINED)
                    .ok()
                    .and_then(|value| value.as_bool())
                    == Some(true)
                {
                    Err("Restack cancelled.".into())
                } else {
                    Ok(())
                }
            })
            .await
            .map_err(js_error)?;
        Ok(())
    }

    /// Produce the viewport-size byte raster consumed by Slint.
    ///
    /// # Errors
    /// Returns invalid or unavailable display pixels.
    pub fn preview(
        &self,
        width: u32,
        height: u32,
        detail: &[usize],
        original: bool,
    ) -> Result<BrowserPreview, JsValue> {
        let bounds = if let [x, y, w, h] = detail {
            Some(pancake::registration::Bounds::new(*x, *y, *w, *h).map_err(js_error)?)
        } else {
            None
        };
        let (bounds, raster) = if original {
            self.editor.comparison_preview([width, height], bounds)
        } else {
            self.editor.preview([width, height], bounds)
        }
        .map_err(js_error)?;
        Ok(BrowserPreview {
            bytes: raster.pixels.into_flattened(),
            width: bounds.width(),
            height: bounds.height(),
            sample_size: raster.size,
        })
    }

    /// Encode the exact current revision or selection in the chosen format.
    ///
    /// # Errors
    /// Returns unavailable masks, invalid names or encoding failures.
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
        delivery::encode(&self.editor, artifact, |completed, total| {
            progress
                .call2(&JsValue::UNDEFINED, &completed.into(), &total.into())
                .is_ok()
        })
        .map_err(js_error)
    }
}

impl BrowserRetouch {
    /// Resolve the identity from the finished stack, verified donor or saved workfile.
    fn expected_fingerprint(&self, index: usize) -> Option<[u8; 32]> {
        self.fingerprints.get(&index).copied().or_else(|| {
            self.editor
                .document()
                .capture_catalog()
                .and_then(|catalog| catalog.originals.get(index))
                .and_then(|capture| capture.fingerprint)
        })
    }

    /// Stream a large source into browser-local scratch before admitting it.
    ///
    /// # Errors
    /// Returns unavailable storage, invalid image geometry, or quota errors.
    #[expect(
        clippy::future_not_send,
        reason = "The JavaScript scratch handle remains on its owning worker"
    )]
    async fn admit(
        &mut self,
        name: &str,
        image: Arc<RgbImage>,
        map: Sampling,
        storage: Option<Function>,
    ) -> Result<usize, JsValue> {
        let encoding = Encoding::for_image(&image);
        if let Some(factory) = storage
            && size_of_val(image.samples()) > DONOR_RESIDENT_LIMIT
        {
            let created = factory.call0(&JsValue::UNDEFINED)?;
            let created = JsFuture::from(Promise::resolve(&created)).await?;
            if !created.is_null() && !created.is_undefined() {
                let backing = BrowserBacking::new(created)?;
                backing.write(image.samples())?;
                return self
                    .editor
                    .add_backed(
                        name,
                        map,
                        encoding,
                        [image.width(), image.height()],
                        image.icc_profile().map(<[u8]>::to_vec),
                        Box::new(backing),
                    )
                    .map_err(js_error);
            }
        }
        self.editor
            .admit_source(name, image, map, encoding)
            .map_err(js_error)
    }

    /// Initialize durable status from the document's current revision.
    fn new(document: Document) -> Self {
        let saved = document.save_point();
        let settings = document
            .stack_project()
            .map_or_else(JobSettings::default, |project| project.recipe.settings);
        Self {
            editor: Editor::new(document),
            saved,
            frames: BTreeMap::new(),
            fingerprints: BTreeMap::new(),
            settings,
        }
    }
}

/// Read a browser file within the same encoded budget used by native callers.
///
/// # Errors
/// Rejects oversized files or a failed browser read.
#[expect(
    clippy::future_not_send,
    reason = "The browser file promise belongs to the calling worker"
)]
async fn file_bytes(file: &File, limit: usize) -> Result<Vec<u8>, JsValue> {
    let limit = f64::from(u32::try_from(limit).map_err(js_error)?);
    if file.size() > limit {
        return Err(js_error("Retouch input exceeds the encoded size budget."));
    }
    let buffer = JsFuture::from(file.array_buffer()).await?;
    Ok(Uint8Array::new(&buffer).to_vec())
}

thread_local! {
    /// JavaScript storage handles only live on the worker that opened them.
    static BACKINGS: RefCell<BTreeMap<u32, JsValue>> = const { RefCell::new(BTreeMap::new()) };
    /// Worker-local identity for each OPFS scratch file.
    static NEXT_BACKING: Cell<u32> = const { Cell::new(0) };
}

/// Send-safe locator for a storage handle in this browser worker's event loop.
#[derive(Debug)]
struct BrowserBacking(u32);

impl BrowserBacking {
    /// Remember the callback object without sharing browser values across threads.
    ///
    /// # Errors
    /// Rejects worker ID exhaustion.
    fn new(handle: JsValue) -> Result<Self, JsValue> {
        let id = NEXT_BACKING.with(|next| {
            let id = next
                .get()
                .checked_add(1)
                .ok_or_else(|| js_error("Too many Retouch storage handles."))?;
            next.set(id);
            Ok::<u32, JsValue>(id)
        })?;
        BACKINGS.with_borrow_mut(|handles| {
            let _previous = handles.insert(id, handle);
        });
        Ok(Self(id))
    }

    /// Stream the decoded f32 source to an OPFS file in small byte chunks.
    ///
    /// # Errors
    /// Returns an unavailable write adapter or quota failure.
    fn write(&self, samples: &[f32]) -> Result<(), JsValue> {
        let mut bytes = Vec::with_capacity(32_768);
        for chunk in samples.chunks(8192) {
            bytes.clear();
            bytes.extend(chunk.iter().flat_map(|sample| sample.to_le_bytes()));
            let _written = self.call(
                "append",
                &Uint8Array::from(bytes.as_slice()),
                &JsValue::UNDEFINED,
            )?;
        }
        Ok(())
    }

    /// Invoke a same-worker scratch operation that never fetches remote data.
    ///
    /// # Errors
    /// Returns an expired storage handle or a platform file failure.
    fn call(&self, name: &str, first: &JsValue, second: &JsValue) -> Result<JsValue, JsValue> {
        BACKINGS.with_borrow(|handles| {
            let handle = handles
                .get(&self.0)
                .ok_or_else(|| js_error("Donor storage has been released."))?;
            let callback =
                Reflect::get(handle, &JsValue::from_str(name))?.dyn_into::<Function>()?;
            callback.call2(handle, first, second)
        })
    }
}

impl RasterBacking for BrowserBacking {
    /// Read one verified range without allocating the source frame again.
    fn read(&self, first: usize, pixels: &mut [[f32; 3]]) -> Result<(), String> {
        let offset = first
            .checked_mul(12)
            .and_then(|value| u32::try_from(value).ok())
            .ok_or("Donor offset exceeds browser storage.")?;
        let count = pixels
            .len()
            .checked_mul(12)
            .and_then(|value| u32::try_from(value).ok())
            .ok_or("Donor read length exceeds browser storage.")?;
        let data = self
            .call("read", &offset.into(), &count.into())
            .map_err(|error| browser_storage_error(&error))?;
        let bytes = Uint8Array::new(&data).to_vec();
        if bytes.len() != usize::try_from(count).map_err(|error| error.to_string())? {
            return Err("Donor scratch storage returned an incomplete page.".into());
        }
        for (pixel, &[a, b, c, d, e, f, g, h, i, j, k, l]) in
            pixels.iter_mut().zip(bytes.as_chunks::<12>().0)
        {
            *pixel = [
                f32::from_le_bytes([a, b, c, d]),
                f32::from_le_bytes([e, f, g, h]),
                f32::from_le_bytes([i, j, k, l]),
            ];
        }
        Ok(())
    }
}

impl Drop for BrowserBacking {
    /// Release and remove the temporary OPFS file when its last owner disappears.
    fn drop(&mut self) {
        let _closed = self.call("dispose", &JsValue::UNDEFINED, &JsValue::UNDEFINED);
        BACKINGS.with_borrow_mut(|handles| {
            let _removed = handles.remove(&self.0);
        });
    }
}

/// Keep storage diagnostics actionable at the user-controlled frame boundary.
fn browser_storage_error(value: &JsValue) -> String {
    Reflect::get(value, &JsValue::from_str("message"))
        .ok()
        .and_then(|message| message.as_string())
        .unwrap_or_else(|| "Browser storage could not read this donor.".into())
}

/// Immutable snapshot for browser-local transactional recovery.
#[wasm_bindgen]
#[derive(Debug)]
pub struct BrowserCheckpoint(Document);

#[wasm_bindgen]
impl BrowserCheckpoint {
    /// Number of durable assets the manifest references.
    #[must_use]
    #[expect(
        clippy::missing_const_for_fn,
        reason = "wasm-bindgen exports ordinary methods"
    )]
    pub fn asset_count(&self) -> usize {
        self.0.asset_count()
    }

    /// Project manifest small enough to publish in one database transaction.
    ///
    /// # Errors
    /// Returns serialization or history size errors.
    pub fn header(&self) -> Result<Vec<u8>, JsValue> {
        let mut header = Vec::new();
        self.0.write_checkpoint(&mut header).map_err(js_error)?;
        Ok(header)
    }

    /// Send one immutable donor to an OPFS writer in bounded chunks.
    ///
    /// # Errors
    /// Returns a failed scratch write or unavailable image chunk.
    pub fn write_asset(&self, index: usize, append: Function) -> Result<(), JsValue> {
        let mut output = std::io::BufWriter::new(RecoveryWriter(append));
        self.0.write_asset(index, &mut output).map_err(js_error)?;
        std::io::Write::flush(&mut output).map_err(js_error)
    }
}

/// JavaScript sink for a single image chunk.
#[derive(Debug)]
struct RecoveryWriter(Function);

impl std::io::Write for RecoveryWriter {
    /// Deliver a complete checked byte buffer, with the offset tracked by the host.
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        let bytes = Uint8Array::from(buffer);
        let _result = self
            .0
            .call1(&JsValue::UNDEFINED, &bytes)
            .map_err(|error| std::io::Error::other(browser_storage_error(&error)))?;
        Ok(buffer.len())
    }

    /// The host syncs and closes its file once the Rust encoder returns.
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Reader limited to one JavaScript recovery chunk.
#[derive(Debug)]
struct RecoveryReader {
    /// Seekable slice API supplied by the dedicated browser worker.
    read: Function,
    /// Count of bytes already returned to the project parser.
    offset: u32,
}

impl std::io::Read for RecoveryReader {
    /// Read a bounded subrange, surfacing a short read during project validation.
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let request = u32::try_from(buffer.len()).map_err(std::io::Error::other)?;
        let read = self
            .read
            .call2(&JsValue::UNDEFINED, &self.offset.into(), &request.into())
            .map_err(|error| std::io::Error::other(browser_storage_error(&error)))?;
        let bytes = Uint8Array::new(&read);
        let length = usize::try_from(bytes.length()).map_err(std::io::Error::other)?;
        let target = buffer
            .get_mut(..length)
            .ok_or_else(|| std::io::Error::other("Invalid recovery read length."))?;
        bytes.copy_to(target);
        self.offset = self
            .offset
            .checked_add(bytes.length())
            .ok_or_else(|| std::io::Error::other("Recovery offset overflow."))?;
        Ok(length)
    }
}
