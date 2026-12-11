//! Event-driven native ownership of Retouch projects and image I/O.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use std::sync::mpsc::{Receiver, Sender};
use std::thread;

use pancake::config::{AlignmentMode, DevicePreference, Method};
use pancake::job::StackResult;
use pancake::preview::Raster;
use pancake::registration::{Affine, Bounds};
use pancake::retouch::delivery::{self as encoding, Artifact};
use pancake::retouch::{
    CaptureCatalog, Document, Editor, Encoding, Input, OriginalCapture, Update,
    decode_capture_file, fingerprint_file, resize_original_native, stack_brush_candidates,
    stack_brush_frames,
};
use pancake::runtime::select_runtime;
use pancake_workspace::presentation::{UiResult, ordinal, text, value, viewport};
use pancake_workspace::retouch as view;
use slint::ComponentHandle as _;
use slint_interpreter::{ComponentInstance, Value};

use super::{Action, FileRequest, Picker, Session, delivery};
use delivery::Publication;

mod recovery;

/// Bind the native editor to the shared workspace controls.
/// # Errors
/// Returns an invalid Retouch callback binding.
pub(super) fn configure(window: &ComponentInstance, session: &Rc<RefCell<Session>>) -> UiResult {
    let actions: &[(&str, Action)] = &[
        ("retouch-toggle", toggle),
        ("retouch-quality-area", quality_area),
        ("retouch-input", input),
        ("retouch-file", file),
        ("retouch-updated", receive),
    ];
    for &(name, action) in actions {
        super::register(window, session, name, action)?;
    }
    Ok(())
}

/// Identity reserved for a standalone project.
const PROJECT: usize = usize::MAX;

/// Bound concurrent allocations made by a regional resample or fusion.
const COMPUTE_BYTES: usize = 2 * 1024 * 1024 * 1024;

/// Requests for the native editor's backing thread.
#[derive(Debug)]
enum Work {
    /// Prepare a finished result, optionally selecting the area that brought it into Retouch.
    Start(
        Arc<StackResult>,
        Box<pancake::project::Project>,
        Option<Bounds>,
    ),
    /// Edit, view, or navigate one committed document.
    Input(Input),
    /// Use a compatible retained render as the active source.
    Alternate(Arc<StackResult>),
    /// Ordered coalesced pointer samples, rendered only once when caught up.
    Samples(Vec<Input>),
    /// Import or publish an explicitly chosen file.
    File(Operation, PathBuf),
    /// Open an editable project using the permitted originals and profile-local cache.
    Open {
        /// Saved project path.
        path: PathBuf,
        /// Newly selected folder for moved originals.
        originals: Option<PathBuf>,
        /// Directory retaining this profile's automatic results.
        cache: PathBuf,
    },
    /// Match and admit an entire batch of chosen originals.
    RelinkAll(Vec<PathBuf>),
    /// Encode and publish a document through the native delivery sheet.
    Deliver {
        /// Typed file selected in the current sheet.
        artifact: Artifact,
        /// Committed image revision captured by the export draft.
        revision: usize,
        /// Progress and atomic publication owned by the desktop delivery flow.
        publication: Publication,
    },
    /// Render the artifact captured by the open delivery sheet.
    Preview {
        /// Displayed immutable revision.
        revision: usize,
        /// Kind of output for the preview.
        artifact: Artifact,
        /// Sheet request identity and UI owner.
        view: delivery::PreviewRequest,
    },
    /// Restore the last published workspace checkpoint.
    Recover,
    /// Rerender for the current viewport.
    View,
    /// Release the document attached to one deleted result.
    Forget,
}

/// File picker actions reflected on the native and browser workspaces.
#[derive(Clone, Copy, Debug)]
pub(super) enum Operation {
    /// Read a Pancake project.
    Open,
    /// Validate a relocated original at the selected capture ordinal.
    Relink(usize),
    /// Match several relocated originals in one picker action.
    RelinkAll,
    /// Import 8- or 16-bit grayscale PNG coverage.
    MaskIn,
}

/// A tagged command sent to the thread that owns all full-resolution data.
#[derive(Debug)]
struct Request {
    /// Document the photographer was interacting with.
    document: usize,
    /// Coherent viewport requested by the workspace.
    viewport: [u32; 2],
    /// Exact visible region at 1:1 or higher magnification.
    detail: Option<[usize; 4]>,
    /// Action to perform in order.
    work: Work,
}

/// Displayed pixels and their first-frame placement.
#[derive(Debug)]
struct Display {
    /// Visible edit or diagnostic.
    raster: Raster,
    /// Named comparison on the same crop and sampling grid.
    comparison: Option<Comparison>,
    /// Fixed Before raster with the same viewing transform.
    original: Option<Raster>,
    /// Location and dimensions in document pixels.
    bounds: [usize; 4],
    /// Whether this is the exact-resolved viewport rather than the Fit image.
    detail: bool,
}

/// Both comparison resolutions share the same source and registration.
#[derive(Debug)]
struct Comparison {
    /// The donor or stack represented by these pixels.
    label: String,
    /// Comparison sampled on the displayed grid.
    raster: Raster,
    /// Updated overview behind the detail raster when the source changes while zoomed.
    overview: Option<Raster>,
}

/// Distinguish a change in geometry from a change that invalidates both resolutions.
#[derive(Clone, Copy)]
enum ComparisonUpdate {
    /// Reuse the current comparison.
    Keep,
    /// Render the same source for a new viewport.
    Viewport,
    /// Refresh every visible resolution for a new source or registration.
    Source,
}

/// A state transition and optional image ready for the visible window.
#[derive(Debug)]
struct Patch {
    /// Metadata and availability derived from the same revision.
    state: String,
    /// The view raster and crop placement.
    picture: Option<Display>,
    /// Nonfatal crash recovery failure after an actual committed edit.
    recovery_error: Option<String>,
    /// Confirmation from an atomic output publication.
    publication: Option<String>,
    /// Last edit is durable or equal to the original.
    dirty: bool,
    /// Paths held by this edited document.
    original_paths: Arc<[PathBuf]>,
    /// Committed revision displayed alongside its project identity.
    revision: Revision,
    /// Checkpoint of the editable project after a successful open or save.
    saved: [usize; 4],
}

/// Filesystem identity of an opened or confirmed writable project.
#[derive(Debug)]
pub(super) struct WorkfileStamp {
    /// An open identity handle detects rename and replacement on supported platforms.
    identity: same_file::Handle,
    /// Attributes needed to also detect an in-place rewrite.
    modified: std::time::SystemTime,
    /// Size in bytes of the confirmed copy.
    size: u64,
}

impl WorkfileStamp {
    /// Read the same entry immediately before staging or replacing a known file.
    /// # Errors
    /// Returns an unavailable file or filesystem metadata.
    pub(super) fn read(path: &Path) -> std::io::Result<Self> {
        let identity = same_file::Handle::from_path(path)?;
        let metadata = identity.as_file().metadata()?;
        Ok(Self {
            identity,
            modified: metadata.modified()?,
            size: metadata.len(),
        })
    }

    /// Keep automatic replacement scoped to the copy last seen by the editor.
    pub(super) fn matches(&self, path: &Path) -> bool {
        Self::read(path).is_ok_and(|next| {
            next.identity == self.identity
                && next.modified == self.modified
                && next.size == self.size
        })
    }
}

/// Worker-owned identity of the editable revision shown in the workspace.
#[derive(Debug)]
pub(super) struct Revision {
    /// Chosen project path, if the document came from a named workfile.
    pub(super) workfile: Option<Arc<Path>>,
    /// Proof that this path is a current-format writable copy.
    pub(super) stamp: Option<Arc<WorkfileStamp>>,
    /// Committed head shown in the Retouch editor.
    pub(super) index: usize,
    /// Pixel dimensions of the revision's output crop.
    pub(super) size: [usize; 2],
    /// The captured revision includes a selected area.
    pub(super) has_selection: bool,
}

/// Association between a worker result and the opening gesture that requested it.
#[derive(Debug)]
struct Reply {
    /// Editing target.
    document: usize,
    /// Successful outcomes swap in a newly opened workfile.
    opening: bool,
    /// State to present, or a diagnostic which keeps the previous work active.
    outcome: Result<Patch, String>,
}

/// One thread-owned project with source provenance from a retained result.
#[derive(Debug)]
struct Project {
    /// Finished result that identifies the imported paths and registration.
    base: Option<Arc<StackResult>>,
    /// Shared command controller and edit history.
    editor: Editor,
    /// Original capture index to admitted donor ID.
    linked: BTreeMap<usize, usize>,
    /// Content fingerprints of decoded files, captured before admitting their pixels.
    fingerprints: BTreeMap<usize, [u8; 32]>,
    /// Project directory for locating siblings safely by basename.
    folder: Option<PathBuf>,
    /// Source workfile or most recent editable project save.
    workfile: Option<Arc<Path>>,
    /// Last confirmed current-format file identity.
    stamp: Option<Arc<WorkfileStamp>>,
    /// Paths protected against aliasing by an export destination.
    original_paths: Arc<[PathBuf]>,
    /// Latest logical crash checkpoint.
    journal: Option<recovery::Journal>,
    /// Last saved revision, when there is one.
    saved: [usize; 4],
}

impl Project {
    /// Initialize editor ownership and the saved-state baseline.
    fn new(document: Document, base: Option<Arc<StackResult>>) -> Self {
        let original_paths = base
            .as_ref()
            .map_or_else(Vec::new, |base| base.sources().to_vec());
        Self {
            original_paths: original_paths.into(),
            base,
            saved: document.save_point(),
            editor: Editor::new(document),
            linked: BTreeMap::new(),
            fingerprints: BTreeMap::new(),
            folder: None,
            workfile: None,
            stamp: None,
            journal: None,
        }
    }

    /// Enter a retained result without copying its original pixels or depth.
    ///
    /// # Errors
    /// Returns incompatible result placement or dimensions.
    fn from_stack(
        base: Arc<StackResult>,
        recipe: pancake::project::Project,
    ) -> Result<Self, String> {
        let mut document = Document::from_stack(&base)?;
        document.set_stack_project(recipe)?;
        let names = base
            .sources()
            .iter()
            .map(|path| {
                path.file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        let mut project = Self::new(document, Some(base));
        project.editor.set_capture_labels(names);
        Ok(project)
    }

    /// Load and verify a standalone project without disturbing the current editor.
    ///
    /// # Errors
    /// Returns unreadable or invalid workfile data.
    fn open(path: &Path, originals: Option<&Path>, cache: &Path) -> Result<Self, String> {
        let stamp = WorkfileStamp::read(path).ok();
        let current = std::fs::File::open(path)
            .and_then(Document::uses_repair_history)
            .unwrap_or(false);
        let document = Document::open_path_with_sources(path, originals, Some(cache))?;
        let mut project = Self::new(document, None);
        project.workfile = Some(path.into());
        project.stamp = stamp
            .filter(|stamp| current && stamp.matches(path))
            .map(Arc::new);
        if let Some(folder) = path.parent() {
            project.folder = Some(folder.to_path_buf());
            let document = project.editor.document();
            let mut sources: Vec<_> = document.stack_project().map_or_else(
                || {
                    document
                        .capture_catalog()
                        .into_iter()
                        .flat_map(|catalog| &catalog.originals)
                        .map(|capture| folder.join(&capture.name))
                        .collect()
                },
                |project| {
                    project
                        .recipe
                        .included_paths()
                        .map(|path| folder.join(path))
                        .collect()
                },
            );
            sources.extend(document.source_paths().map(Path::to_path_buf));
            project.original_paths = sources.into();
        }
        Ok(project)
    }

    /// Resolve a registered original, admitting its samples only when needed.
    ///
    /// # Errors
    /// Returns an unavailable source, failed decode or donor admission error.
    fn frame(&mut self, index: usize) -> Result<usize, String> {
        if let Some(&id) = self.linked.get(&index) {
            return Ok(id);
        }
        let Some(stack) = &self.base else {
            let original = self
                .editor
                .document()
                .capture_catalog()
                .and_then(|catalog| catalog.originals.get(index))
                .ok_or("Choose an original capture.")?;
            if let Some(id) = original.embedded {
                return Ok(id);
            }
            let path = self
                .original_paths
                .get(index)
                .cloned()
                .or_else(|| {
                    self.folder
                        .as_ref()
                        .map(|folder| folder.join(&original.name))
                })
                .filter(|path| path.is_file())
                .ok_or("Relink this original before using it as a donor.")?;
            self.relink(index, &path)?;
            return self
                .linked
                .get(&index)
                .copied()
                .ok_or_else(|| "The original donor is unavailable.".into());
        };
        let path = stack
            .sources()
            .get(index)
            .ok_or("Original frame is unavailable.")?;
        let map = stack
            .source_sampling(index)
            .ok_or("Original registration is unavailable.")?;
        let expected = self.expected_fingerprint(stack, index);
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy();
        let (image, digest) = decode_capture_file(path, &name, |digest| {
            if expected.is_some_and(|previous| previous != digest) {
                return Err("This file differs from the recorded original. Use Relink original to choose a matching file.".into());
            }
            Ok(())
        })?;
        let (image, map) = if stack.resizes_source(&image) {
            let runtime = select_runtime(DevicePreference::Cpu, None, COMPUTE_BYTES, None)?;
            let resized =
                resize_original_native(runtime.device(), image, stack.canvas(), COMPUTE_BYTES)?;
            (resized, Affine::IDENTITY.into())
        } else {
            (image, map)
        };
        let image = Arc::new(image);
        let source = self.editor.admit_source(
            &name,
            Arc::clone(&image),
            map,
            Encoding::for_image(&image),
        )?;
        let _prior = self.linked.insert(index, source);
        let _old = self.fingerprints.insert(index, digest);
        Ok(source)
    }

    /// Resolve the identity from the finished stack, saved workfile or verified donor.
    fn expected_fingerprint(&self, stack: &StackResult, index: usize) -> Option<[u8; 32]> {
        stack
            .provenance()
            .and_then(|provenance| provenance.sources.get(index).copied())
            .or_else(|| {
                self.editor
                    .document()
                    .capture_catalog()
                    .and_then(|catalog| catalog.originals.get(index))
                    .and_then(|capture| capture.fingerprint)
            })
            .or_else(|| self.fingerprints.get(&index).copied())
    }

    /// Collect original links without copying the source rasters into the workfile.
    ///
    /// # Errors
    /// Returns failed registration or invalid capture data.
    fn save_captures(&mut self) -> Result<(), String> {
        let Some(stack) = self.base.clone() else {
            return Ok(());
        };
        let canvas = stack.canvas();
        let originals = stack
            .sources()
            .iter()
            .enumerate()
            .map(|(index, path)| {
                let name = path
                    .file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy()
                    .into_owned();
                let sample = stack
                    .source_sampling(index)
                    .ok_or("Original registration is unavailable.")?;
                let fingerprint = self
                    .expected_fingerprint(&stack, index)
                    .or_else(|| fingerprint_file(path).ok());
                Ok::<_, String>(OriginalCapture {
                    name,
                    fingerprint,
                    transform: sample.transform.linear_rows(),
                    projective_transform: sample.transform.perspective_rows(),
                    sampling: sample.filter,
                    embedded: self.linked.get(&index).copied(),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.editor.set_capture_catalog(CaptureCatalog {
            canvas: [canvas.x(), canvas.y(), canvas.width(), canvas.height()],
            resize_unregistered: stack.settings().alignment == AlignmentMode::Off,
            originals,
        })
    }

    /// Verify and decode a relocated original using the saved registration recipe.
    ///
    /// # Errors
    /// Returns a changed, inaccessible, incompatible, or oversized original.
    fn relink(&mut self, index: usize, path: &Path) -> Result<(), String> {
        let mut catalog = self
            .editor
            .document()
            .capture_catalog()
            .cloned()
            .ok_or("Save the project before relinking its originals.")?;
        let (capture, image) = catalog.open_original(index, path)?;
        let path = path.canonicalize().map_err(|error| error.to_string())?;
        let fingerprint = capture
            .fingerprint
            .ok_or("The original has no recorded identity.")?;
        let resize = catalog.resize_unregistered.then_some(catalog.canvas);
        let existing = capture.embedded;
        if let Some(image) = image {
            let canvas = catalog.canvas_bounds()?;
            let (image, transform) =
                if catalog.resizes_original(capture, [image.width(), image.height()])? {
                    let runtime = select_runtime(DevicePreference::Cpu, None, COMPUTE_BYTES, None)?;
                    (
                        resize_original_native(runtime.device(), image, canvas, COMPUTE_BYTES)?,
                        Affine::IDENTITY.into(),
                    )
                } else {
                    (image, capture.source_sampling()?)
                };
            let encoding = Encoding::for_image(&image);
            let id =
                self.editor
                    .admit_source(&capture.name, Arc::new(image), transform, encoding)?;
            self.editor.link_asset(
                id,
                pancake::retouch::ProjectSource {
                    path: path.clone(),
                    fingerprint,
                    resize,
                },
            )?;
            catalog
                .originals
                .get_mut(index)
                .ok_or("Choose an original frame.")?
                .embedded = Some(id);
            let _prior = self.linked.insert(index, id);
            self.editor.set_capture_catalog(catalog)?;
        } else if let Some(id) = existing {
            self.editor.link_asset(
                id,
                pancake::retouch::ProjectSource {
                    path: path.clone(),
                    fingerprint,
                    resize,
                },
            )?;
        }
        self.editor.relink_capture_path(index, &path)?;
        if let Some(original) = Arc::make_mut(&mut self.original_paths).get_mut(index) {
            *original = path;
        } else {
            self.protect_original(&path);
        }
        Ok(())
    }

    /// Process one authenticated workspace action.
    ///
    /// # Errors
    /// Returns a rejected editing command, unavailable asset or failed file operation.
    fn command(&mut self, work: Work) -> Result<bool, String> {
        match work {
            Work::Input(input) => self.edit(&input),
            Work::Alternate(other) => {
                if let Some(base) = self.base.as_ref() {
                    self.editor.pin_alternate(base, &other)?;
                } else {
                    self.editor.pin_workfile_alternate(&other)?;
                }
                Ok(true)
            }
            Work::Samples(samples) => {
                let mut render = false;
                for input in samples {
                    render |= self.editor.input(&input)? == Update::Image;
                }
                Ok(render)
            }
            Work::File(kind, path) => self.file(kind, &path),
            Work::RelinkAll(paths) => {
                self.relink_all(&paths)?;
                Ok(false)
            }
            Work::View => Ok(true),
            Work::Start(..)
            | Work::Forget
            | Work::Recover
            | Work::Open { .. }
            | Work::Deliver { .. }
            | Work::Preview { .. } => Err("Invalid editor command order.".into()),
        }
    }

    /// Verify the chosen revision, stage its exact artifact, and remember a durable project save.
    /// # Errors
    /// Returns cancellation, revision, capture, encoding, or publication errors.
    fn deliver(
        &mut self,
        artifact: Artifact,
        revision: usize,
        delivery: &Publication,
    ) -> Result<PathBuf, String> {
        delivery.check_cancelled()?;
        if self.editor.document().revision() != revision {
            return Err("The Retouch revision changed. Reopen the export sheet.".into());
        }
        if artifact == Artifact::Project {
            self.save_captures()?;
        }
        let path = delivery.stage(|path, progress| {
            encoding::prepare(&self.editor, artifact, path, &self.original_paths, progress)
        })?;
        if artifact == Artifact::Project {
            self.saved = self.editor.document().save_point();
            self.workfile = Some(path.as_path().into());
            self.stamp = WorkfileStamp::read(&path).ok().map(Arc::new);
        }
        Ok(path)
    }

    /// Protect a newly linked original or imported donor from publication.
    fn protect_original(&mut self, path: &Path) {
        if self.original_paths.iter().all(|original| original != path) {
            let mut paths = self.original_paths.to_vec();
            paths.push(path.to_path_buf());
            self.original_paths = paths.into();
        }
    }

    /// Resolve capture pixels at the brush position before a stroke starts.
    ///
    /// # Errors
    /// Returns unavailable registration, missing files, or rejected edit commands.
    fn edit(&mut self, input: &Input) -> Result<bool, String> {
        if input.action == "capture" {
            let index =
                ordinal(Some(&Value::from(input.numbers[0]))).map_err(|error| error.to_string())?;
            let donor = self.frame(index)?;
            self.editor.pin_original(donor, index)?;
            return Ok(true);
        }
        if let Some(point) = self.editor.stack_brush_start(input)? {
            self.prepare_brush(point)?;
        }
        Ok(self.editor.input(input)? == Update::Image)
    }

    /// Limit the first click to likely alternative frames and reuse decoded originals.
    ///
    /// # Errors
    /// Returns invalid pixels or no original that can cover the brush point.
    fn prepare_brush(&mut self, point: [f32; 2]) -> Result<(), String> {
        let exposure = self
            .base
            .as_ref()
            .is_some_and(|base| base.settings().method == Method::ExposureFusion);
        let count = self.capture_count();
        let candidates = self.base.as_ref().map_or_else(
            || stack_brush_candidates(count, None),
            |base| stack_brush_frames(base, point, count),
        );
        let sources: Vec<_> = candidates
            .into_iter()
            .filter_map(|index| self.frame(index).ok())
            .collect();
        self.editor.prepare_stack_brush(point, &sources, exposure)
    }

    /// Count the retained originals for either an open stack or a reopened project.
    fn capture_count(&self) -> usize {
        self.base.as_ref().map_or_else(
            || {
                self.editor
                    .document()
                    .capture_catalog()
                    .map_or(0, |catalog| catalog.originals.len())
            },
            |base| base.sources().len(),
        )
    }

    /// Relink as many selected files as can be verified against the recorded bracket.
    /// # Errors
    /// Returns an unavailable capture catalog or failure to link any new original.
    fn relink_all(&mut self, paths: &[PathBuf]) -> Result<(), String> {
        if self.editor.document().capture_catalog().is_none() {
            self.save_captures()?;
        }
        let mut linked = 0_usize;
        for path in paths {
            let Ok(digest) = fingerprint_file(path) else {
                continue;
            };
            let name = path
                .file_name()
                .and_then(std::ffi::OsStr::to_str)
                .unwrap_or_default();
            if let Some(index) = self
                .editor
                .document()
                .capture_catalog()
                .and_then(|catalog| catalog.missing_original(name, digest))
                && self.relink(index, path).is_ok()
            {
                linked = linked.saturating_add(1);
            }
        }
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
        self.editor.report_relinked(linked, missing)
    }

    /// Read or publish the selected document through the shared image and project encoders.
    ///
    /// # Errors
    /// Returns invalid inputs, original capture aliases or I/O failures.
    fn file(&mut self, operation: Operation, path: &Path) -> Result<bool, String> {
        match operation {
            Operation::Open => Err("Open the workfile as a separate project.".into()),
            Operation::RelinkAll => Err("Choose the original files together.".into()),
            Operation::Relink(index) => {
                self.relink(index, path)?;
                Ok(true)
            }
            Operation::MaskIn => {
                let bytes = bounded_read(path, 128 * 1024 * 1024)?;
                self.editor.import_mask(&bytes)?;
                Ok(true)
            }
        }
    }
}

/// Known workfiles that contain exactly the same editable checkpoint.
#[derive(Debug)]
struct ProjectCopies {
    /// Saved head, history, named versions and capture catalog version.
    checkpoint: [usize; 4],
    /// Confirmed paths hosting the saved state.
    files: BTreeSet<PathBuf>,
}

impl ProjectCopies {
    /// Report when replacement removes the final known copy of the checkpoint.
    fn lose(&mut self, displaced: &BTreeSet<PathBuf>) -> bool {
        let held_copy = !self.files.is_empty();
        self.files.retain(|path| !displaced.contains(path));
        held_copy && self.files.is_empty()
    }
}

/// Native editor bridge. The Slint event thread owns only command routing and thumbnails.
#[derive(Debug)]
pub(super) struct Jobs {
    /// Calls into the pixel and file owner.
    send: Sender<Request>,
    /// Completed actions released after their wake-up callback.
    patches: Receiver<Reply>,
    /// Active document identity, or closed editor.
    active: Option<usize>,
    /// Standalone workfile available after leaving Retouch.
    standalone: bool,
    /// Active assisted operation cancellation, when applicable.
    /// Opened documents whose latest work has not been saved.
    dirty: BTreeSet<usize>,
    /// Originals protected while any document that refers to them is retained.
    original_paths: BTreeMap<usize, Arc<[PathBuf]>>,
    /// Committed identities retained even after a document leaves the viewport.
    revisions: BTreeMap<usize, Revision>,
    /// Verified saved project paths keyed by their original editor document.
    project_copies: BTreeMap<usize, ProjectCopies>,
    /// The edited checkpoint remains in memory, but its last workfile was replaced.
    lost_workfiles: BTreeSet<usize>,
}

impl Jobs {
    /// Start a worker whose notifications run through Slint's existing event loop.
    ///
    /// # Errors
    /// Returns an error if the retouch worker cannot start.
    pub(super) fn new(window: &ComponentInstance, profile: &Path) -> Result<Self, String> {
        let (send, input) = std::sync::mpsc::channel();
        let (output, patches) = std::sync::mpsc::channel();
        let weak = window.as_weak();
        let directory = profile.join("retouch-recovery");
        let _owner = thread::Builder::new()
            .name("pancake-retouch".into())
            .spawn(move || {
                run(&input, &directory, |patch| {
                    output.send(patch).map_err(|error| error.to_string())?;
                    weak.upgrade_in_event_loop(|window| {
                        let _result = window.invoke("retouch-updated", &[]);
                    })
                    .map_err(|error| error.to_string())
                });
            })
            .map_err(|error| error.to_string())?;
        Ok(Self {
            send,
            patches,
            active: None,
            standalone: false,
            dirty: BTreeSet::new(),
            original_paths: BTreeMap::new(),
            revisions: BTreeMap::new(),
            project_copies: BTreeMap::new(),
            lost_workfiles: BTreeSet::new(),
        })
    }

    /// Whether to route the filmstrip and export through Retouch.
    pub(super) const fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// Current editor identifier, for capturing modal file commands.
    pub(super) const fn document(&self) -> Option<usize> {
        self.active
    }

    /// Include unfinished retouching in the workspace's discard confirmation.
    pub(super) fn dirty(&self) -> bool {
        !self.dirty.is_empty() || !self.lost_workfiles.is_empty()
    }

    /// A document needs saving if its edits or its most recent workfile are at risk.
    fn needs_save(&self, document: usize) -> bool {
        self.dirty.contains(&document) || self.lost_workfiles.contains(&document)
    }

    /// Whether this tab can return to its independently opened workfile.
    pub(super) const fn has_workfile(&self) -> bool {
        self.standalone
    }

    /// Clear the explicit Retouch mode, retaining its current revision state.
    ///
    /// # Errors
    /// Returns a window or worker communication error.
    pub(super) fn close(&mut self, window: &ComponentInstance) -> UiResult {
        if self.active.is_some() {
            self.request(
                window,
                Work::Input(Input {
                    action: "cancel".into(),
                    text: String::new(),
                    numbers: [0.0; 3],
                    zoom: None,
                }),
            )?;
        }
        self.active = None;
        window.set_property("retouch-active", false.into())?;
        window.set_property("retouch-busy", false.into())?;
        window.set_property("retouch-dirty", false.into())?;
        Ok(())
    }

    /// Dispose of the removed result's editor without renumbering surviving edits.
    /// # Errors
    /// Returns a closed editor worker channel.
    pub(super) fn forget(&mut self, document: usize) -> UiResult {
        let _dirty = self.dirty.remove(&document);
        let _paths = self.original_paths.remove(&document);
        let _revision = self.revisions.remove(&document);
        let _copies = self.project_copies.remove(&document);
        let _lost = self.lost_workfiles.remove(&document);
        self.send.send(Request {
            document,
            viewport: [1, 1],
            detail: None,
            work: Work::Forget,
        })?;
        Ok(())
    }

    /// Begin working on a specific retained automatic stack.
    ///
    /// # Errors
    /// Returns invalid viewport state or worker communication errors.
    pub(super) fn start(
        &mut self,
        window: &ComponentInstance,
        document: usize,
        stack: Arc<StackResult>,
        recipe: Box<pancake::project::Project>,
        area: Option<Bounds>,
    ) -> UiResult {
        self.active = Some(document);
        self.standalone = false;
        window.set_property("retouch-standalone", false.into())?;
        window.set_property("retouch-dirty", self.needs_save(document).into())?;
        window.set_property("retouch-active", true.into())?;
        window.set_property("retouch-active-result", (-1_i32).into())?;
        window.set_property("retouch-ready", false.into())?;
        window.set_property("inspecting-source", false.into())?;
        text(window, "retouch-status", "Opening Retouch…")?;
        self.request(window, Work::Start(stack, recipe, area))
    }

    /// Request a display refresh only in response to changing viewport state.
    ///
    /// # Errors
    /// Returns invalid viewport state or worker communication errors.
    pub(super) fn resize(&self, window: &ComponentInstance) -> UiResult {
        if self.is_active() {
            self.request(window, Work::View)?;
        }
        Ok(())
    }

    /// Send a confirmed path to the file and pixel owner.
    ///
    /// # Errors
    /// Returns an unavailable editor or failure to send the file command.
    pub(super) fn file(
        &self,
        window: &ComponentInstance,
        operation: Operation,
        document: Option<usize>,
        path: &Path,
    ) -> UiResult {
        let document = document.ok_or("Open a retouch document first.")?;
        self.send.send(Request {
            document,
            viewport: viewport(window)?,
            detail: view::detail(window)?,
            work: Work::File(operation, path.to_path_buf()),
        })?;
        Ok(())
    }

    /// Open or retry an editable tab only after an explicit file or originals selection.
    /// # Errors
    /// Returns an unsaved revision, invalid viewport, or worker dispatch error.
    pub(super) fn open(
        &self,
        window: &ComponentInstance,
        path: &Path,
        originals: Option<&Path>,
        cache: PathBuf,
    ) -> UiResult {
        if self.needs_save(PROJECT) {
            return Err("Save the open Retouch project before replacing it.".into());
        }
        window.set_property("retouch-busy", true.into())?;
        text(window, "retouch-status", "Opening project…")?;
        self.send.send(Request {
            document: PROJECT,
            viewport: viewport(window)?,
            detail: None,
            work: Work::Open {
                path: path.to_path_buf(),
                originals: originals.map(Path::to_path_buf),
                cache,
            },
        })?;
        Ok(())
    }

    /// Dispatch a verified picker selection to the editor that opened it.
    /// # Errors
    /// Returns a missing editor or failed worker dispatch.
    pub(super) fn relink_all(
        &self,
        window: &ComponentInstance,
        document: Option<usize>,
        paths: Vec<PathBuf>,
    ) -> UiResult {
        let document = document.ok_or("Open a Retouch project first.")?;
        self.send.send(Request {
            document,
            viewport: viewport(window)?,
            detail: view::detail(window)?,
            work: Work::RelinkAll(paths),
        })?;
        window.set_property("retouch-busy", true.into())?;
        text(window, "retouch-status", "Checking selected originals…")
    }

    /// Send a fixed document's delivery request to its editor worker.
    /// # Errors
    /// Returns invalid viewport state or a closed worker channel.
    pub(super) fn deliver(
        &self,
        window: &ComponentInstance,
        document: usize,
        revision: usize,
        artifact: Artifact,
        publication: Publication,
    ) -> UiResult {
        self.send.send(Request {
            document,
            viewport: viewport(window)?,
            detail: view::detail(window)?,
            work: Work::Deliver {
                artifact,
                revision,
                publication,
            },
        })?;
        Ok(())
    }

    /// Read the identity tied to a worker-confirmed committed revision.
    pub(super) fn revision(&self, document: usize) -> Option<&Revision> {
        self.revisions.get(&document)
    }

    /// Sources belonging to all currently retained Retouch documents.
    pub(super) fn original_paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.original_paths.values().flat_map(|paths| paths.iter())
    }

    /// Keep all known exact copies of the latest confirmed editable checkpoint.
    pub(super) fn record_project_copy(
        &mut self,
        document: usize,
        checkpoint: [usize; 4],
        path: PathBuf,
    ) {
        let copies = self
            .project_copies
            .entry(document)
            .or_insert_with(|| ProjectCopies {
                checkpoint,
                files: BTreeSet::new(),
            });
        if copies.checkpoint != checkpoint {
            copies.checkpoint = checkpoint;
            copies.files.clear();
        }
        let _added = copies.files.insert(path);
        let _stored = self.dirty.remove(&document);
        let _recovered = self.lost_workfiles.remove(&document);
    }

    /// All currently known copies should participate in replacement detection.
    pub(super) fn project_paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.project_copies
            .values()
            .flat_map(|copies| &copies.files)
    }

    /// Protect a retained project if another write replaces its last known copy.
    pub(super) fn invalidate_project_copies(&mut self, displaced: &BTreeSet<PathBuf>) {
        if displaced.is_empty() {
            return;
        }
        for (document, copies) in &mut self.project_copies {
            if copies.lose(displaced) {
                let _lost = self.lost_workfiles.insert(*document);
            }
        }
    }

    /// Preview an exact document even when the workspace is showing Stack.
    ///
    /// # Errors
    /// Returns a disconnected editor worker.
    pub(super) fn preview(
        &self,
        document: usize,
        revision: usize,
        artifact: Artifact,
        view: delivery::PreviewRequest,
    ) -> UiResult {
        self.send.send(Request {
            document,
            viewport: [1, 1],
            detail: None,
            work: Work::Preview {
                revision,
                artifact,
                view,
            },
        })?;
        Ok(())
    }

    /// Send exactly one command for the current document.
    ///
    /// # Errors
    /// Returns an unavailable editor, invalid viewport or send error.
    fn request(&self, window: &ComponentInstance, work: Work) -> UiResult {
        let document = self.active.ok_or("Finish a stack or open a project.")?;
        self.send.send(Request {
            document,
            viewport: viewport(window)?,
            detail: view::detail(window)?,
            work,
        })?;
        Ok(())
    }
}

/// Keep worker events sequential and deliver stable project snapshots.
fn run(
    input: &Receiver<Request>,
    directory: &Path,
    mut send: impl FnMut(Reply) -> Result<(), String>,
) {
    let mut projects = BTreeMap::new();
    let mut pending = None;
    while let Some(mut request) = pending.take().or_else(|| input.recv().ok()) {
        if matches!(request.work, Work::Forget) {
            let _deleted = projects.remove(&request.document);
            continue;
        }
        if matches!(&request.work, Work::Input(event) if event.action == "move") {
            let Work::Input(first) = request.work else {
                return;
            };
            let mut samples = vec![first];
            while samples.len() < 128 {
                let Ok(next) = input.try_recv() else { break };
                let same_view = next.document == request.document
                    && next.viewport == request.viewport
                    && next.detail == request.detail;
                match next.work {
                    Work::Input(point) if same_view && point.action == "move" => {
                        samples.push(point);
                    }
                    other => {
                        pending = Some(Request {
                            work: other,
                            ..next
                        });
                        break;
                    }
                }
            }
            request.work = Work::Samples(samples);
        }
        if let Work::Preview {
            revision,
            artifact,
            view,
        } = request.work
        {
            view.publish(export_preview(
                projects.get(&request.document),
                revision,
                artifact,
            ));
            continue;
        }
        let document = request.document;
        let opening = matches!(request.work, Work::Open { .. } | Work::Recover);
        let outcome = apply(&mut projects, request, directory);
        if send(Reply {
            document,
            opening,
            outcome,
        })
        .is_err()
        {
            return;
        }
    }
}

/// Construct or update the addressed project, then prepare display pixels.
///
/// # Errors
/// Returns invalid project data, edit commands or rendering failures.
fn apply(
    projects: &mut BTreeMap<usize, Project>,
    request: Request,
    directory: &Path,
) -> Result<Patch, String> {
    let mut compare = match &request.work {
        Work::Start(..) | Work::Open { .. } | Work::Recover => ComparisonUpdate::Source,
        Work::View => ComparisonUpdate::Viewport,
        _ => ComparisonUpdate::Keep,
    };
    let mut render = true;
    let mut recovery_error = None;
    let mut publication = None;
    match request.work {
        Work::Start(base, recipe, area) => {
            let project = match projects.entry(request.document) {
                std::collections::btree_map::Entry::Vacant(slot) => {
                    slot.insert(Project::from_stack(base, *recipe)?)
                }
                std::collections::btree_map::Entry::Occupied(slot) => slot.into_mut(),
            };
            if let Some(area) = area {
                project.editor.select_rectangle(area)?;
            }
        }
        Work::Open {
            path,
            originals,
            cache,
        } => {
            let _prior = projects.insert(
                request.document,
                Project::open(&path, originals.as_deref(), &cache)?,
            );
        }
        Work::Recover => {
            let document = recovery::open(directory)?;
            let mut project = Project::new(document, None);
            project.saved = [usize::MAX; 4];
            let _prior = projects.insert(request.document, project);
        }
        Work::Deliver {
            artifact,
            revision,
            publication: delivery,
        } => {
            publication = publish_revision(
                projects.get_mut(&request.document),
                artifact,
                revision,
                delivery,
            );
            render = false;
        }
        command => {
            let project = projects
                .get_mut(&request.document)
                .ok_or("Open a retouch project first.")?;
            let before = project.editor.document().save_point();
            let previous_source = project.editor.comparison_state();
            render = project.command(command)?;
            if project.editor.comparison_state() != previous_source {
                compare = ComparisonUpdate::Source;
            }
            let after = project.editor.document().save_point();
            if after != before && after != project.saved {
                recovery_error = journal(project, directory).err();
            }
        }
    }
    let project = projects
        .get(&request.document)
        .ok_or("The editor is unavailable.")?;
    let picture = render
        .then(|| render_display(&project.editor, request.viewport, request.detail, compare))
        .transpose()?;
    let document = project.editor.document();
    let crop = document.crop();
    Ok(Patch {
        state: project.editor.state(),
        picture,
        dirty: document.save_point() != project.saved,
        revision: Revision {
            workfile: project.workfile.clone(),
            stamp: project.stamp.clone(),
            index: document.revision(),
            size: [crop.width(), crop.height()],
            has_selection: document.selection().is_some(),
        },
        original_paths: Arc::clone(&project.original_paths),
        saved: project.saved,
        recovery_error,
        publication,
    })
}

/// Render a preview only while the requested revision is still active.
/// # Errors
/// Returns a stale revision, unavailable output, or rendering failure.
fn export_preview(
    project: Option<&Project>,
    revision: usize,
    artifact: Artifact,
) -> Result<Raster, String> {
    let project = project
        .filter(|project| project.editor.document().revision() == revision)
        .ok_or("The edited revision has changed.")?;
    encoding::preview(&project.editor, artifact, [720, 600])
}

/// Deliver the frozen revision and report the destination only after publication.
fn publish_revision(
    project: Option<&mut Project>,
    artifact: Artifact,
    revision: usize,
    delivery: Publication,
) -> Option<String> {
    let mut checkpoint = None;
    let outcome = project
        .ok_or_else(|| "Open a Retouch document first.".to_owned())
        .and_then(|project| {
            let path = project.deliver(artifact, revision, &delivery)?;
            if artifact == Artifact::Project {
                checkpoint = Some(project.saved);
            }
            Ok(path)
        });
    let message = outcome
        .as_ref()
        .ok()
        .and_then(|path| path.file_name())
        .map(|name| {
            format!(
                "Published revision {revision} · Saved {}",
                name.to_string_lossy()
            )
        });
    delivery.finish(outcome, checkpoint);
    message
}

/// Render both panes on the same sampling grid when the viewport changes.
///
/// # Errors
/// Returns invalid preview geometry or a failed color conversion.
fn render_display(
    editor: &Editor,
    viewport: [u32; 2],
    detail: Option<[usize; 4]>,
    compare: ComparisonUpdate,
) -> Result<Display, String> {
    let detail = detail.and_then(|[x, y, w, h]| Bounds::new(x, y, w, h).ok());
    let (bounds, raster) = editor.preview(viewport, detail)?;
    let original = (!matches!(compare, ComparisonUpdate::Keep))
        .then(|| {
            editor
                .original_preview(viewport, detail)
                .map(|(_, raster)| raster)
        })
        .transpose()?;
    let comparison = if matches!(compare, ComparisonUpdate::Keep) {
        None
    } else {
        let (_, raster) = editor.comparison_preview(viewport, detail)?;
        let overview = if detail.is_some() && matches!(compare, ComparisonUpdate::Source) {
            Some(editor.comparison_preview(viewport, None)?.1)
        } else {
            None
        };
        Some(Comparison {
            label: editor.comparison_label(),
            raster,
            overview,
        })
    };
    Ok(Display {
        raster,
        comparison,
        original,
        bounds: [bounds.x(), bounds.y(), bounds.width(), bounds.height()],
        detail: detail.is_some(),
    })
}

/// Save the committed revision without disturbing the visible editor or original assets.
///
/// # Errors
/// Returns profile or recovery storage errors.
fn journal(project: &mut Project, directory: &Path) -> Result<(), String> {
    if project.journal.is_none() {
        project.journal = Some(recovery::Journal::new(directory)?);
    }
    project
        .journal
        .as_mut()
        .ok_or("Recovery is unavailable.")?
        .write(project.editor.document())
}

/// Present notifications that arrived from the current document.
///
/// # Errors
/// Returns a window update or preview transfer error.
pub(super) fn receive(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    while let Ok(Reply {
        document: key,
        opening,
        outcome,
    }) = session.retouch.patches.try_recv()
    {
        if key != PROJECT && !session.results.iter().any(|result| result.editor == key) {
            continue;
        }
        match outcome {
            Ok(patch) => {
                if opening {
                    let _previous_copies = session.retouch.project_copies.remove(&key);
                    let _previous_loss = session.retouch.lost_workfiles.remove(&key);
                    if let Some(path) = &patch.revision.workfile {
                        session
                            .retouch
                            .record_project_copy(key, patch.saved, path.to_path_buf());
                    }
                }
                let _previous_revision = session.retouch.revisions.insert(key, patch.revision);
                let _previous_paths = session
                    .retouch
                    .original_paths
                    .insert(key, patch.original_paths);
                if patch.dirty {
                    let _new = session.retouch.dirty.insert(key);
                } else {
                    let _previous = session.retouch.dirty.remove(&key);
                }
                if opening {
                    session.retouch.standalone = true;
                    session.delivery.forget_editor(key);
                    window.set_property("project-sources-needed", false.into())?;
                    text(window, "error-message", "")?;
                    session.retouch.active = Some(key);
                    window.set_property("retouch-standalone", true.into())?;
                    window.set_property("retouch-detail", slint::Image::default().into())?;
                    window.set_property("retouch-ready", false.into())?;
                    window.set_property("retouch-active", true.into())?;
                }
                if session.retouch.active == Some(key) {
                    window.set_property("retouch-dirty", session.retouch.needs_save(key).into())?;
                    window.set_property("retouch-busy", false.into())?;
                    view::state(window, &patch.state)?;
                    if let Some(publication) = patch.publication {
                        text(window, "retouch-status", &publication)?;
                    }
                    if let Some(error) = patch.recovery_error {
                        text(
                            window,
                            "retouch-status",
                            &format!("Could not write recovery. {error}"),
                        )?;
                    }
                    if let Some(display) = patch.picture {
                        use super::super::preview::effect_image;
                        let image = effect_image(display.raster.size, &display.raster.pixels)?;
                        view::picture(window, image, display.bounds, display.detail)?;
                        if let Some(original) = display.original {
                            view::original(
                                window,
                                effect_image(original.size, &original.pixels)?,
                                display.detail,
                            )?;
                        }
                        if let Some(Comparison {
                            label,
                            raster,
                            overview,
                        }) = display.comparison
                        {
                            if let Some(overview) = overview {
                                let image = effect_image(overview.size, &overview.pixels)?;
                                view::comparison(window, image, false, &label)?;
                            }
                            let image = effect_image(raster.size, &raster.pixels)?;
                            view::comparison(window, image, display.detail, &label)?;
                        }
                    }
                }
                present_target(session, window)?;
            }
            Err(error) if opening || session.retouch.active == Some(key) => {
                window.set_property("retouch-busy", false.into())?;
                if value::<bool>(window, "retouch-active")? {
                    text(window, "retouch-status", &error)?;
                } else {
                    if opening && super::projects::active_workfile(session).is_some() {
                        window.set_property("project-sources-needed", true.into())?;
                    }
                    text(window, "error-message", &error)?;
                }
            }
            Err(_) => {}
        }
    }
    Ok(())
}

/// Identify the edit attached to the selected result or independently opened project.
pub(super) fn target(session: &Session) -> Option<usize> {
    session.retouch.document().or_else(|| {
        if session.retouch.standalone {
            return Some(PROJECT);
        }
        let document = session
            .selected
            .and_then(|index| session.results.get(index))?
            .editor;
        session
            .retouch
            .revision(document)
            .filter(|revision| {
                revision.index > 0
                    || revision.workfile.is_some()
                    || session.retouch.needs_save(document)
            })
            .map(|_| document)
    })
}

/// Publish edited output identity independently of the active editing mode.
///
/// # Errors
/// Returns an unavailable window property.
pub(super) fn present_target(session: &Session, window: &ComponentInstance) -> UiResult {
    let document = target(session);
    window.set_property("retouch-target", document.is_some().into())?;
    window.set_property(
        "retouch-dirty",
        document
            .is_some_and(|key| session.retouch.needs_save(key))
            .into(),
    )?;
    Ok(())
}

/// Map capture ordinals from the retained result to the active thumbnail catalog.
///
/// # Errors
/// Returns a failed visible model binding.
fn capture_rows(session: &Session, window: &ComponentInstance, stack: &StackResult) -> UiResult {
    let rows = stack
        .sources()
        .iter()
        .map(|path| {
            session
                .sources
                .paths()
                .iter()
                .position(|source| path == source)
                .and_then(|index| i32::try_from(index).ok())
                .unwrap_or(-1_i32)
        })
        .collect::<Vec<_>>();
    window.set_property(
        "retouch-capture-rows",
        slint::ModelRc::new(slint::VecModel::from(rows)).into(),
    )?;
    super::projects::retouch_thumbnails(session, window)
}

/// Close an existing editor or start from the visible stack.
///
/// # Errors
/// Returns invalid window state or a worker communication error.
pub(super) fn toggle(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    if value::<bool>(window, "retouch-active")? {
        session.retouch.close(window)?;
        return present_target(session, window);
    }
    if session.retouch.standalone {
        session.retouch.active = Some(PROJECT);
        window.set_property("retouch-active", true.into())?;
        return session.retouch.request(window, Work::View);
    }
    if let Some((index, result)) = session
        .selected
        .and_then(|index| session.results.get(index).map(|result| (index, result)))
    {
        let recipe = super::projects::edit_recipe(session, index)?;
        let stack = result.stack.load()?;
        capture_rows(session, window, &stack)?;
        session
            .retouch
            .start(window, result.editor, stack, recipe, None)
    } else {
        Ok(())
    }
}

/// Enter Retouch on the exact selected result with an advisory area selected.
/// # Errors
/// Returns a stale result, invalid rectangle, or Retouch worker error.
fn quality_area(session: &mut Session, window: &ComponentInstance, args: &[Value]) -> UiResult {
    let index = ordinal(args.first())?;
    let region = ordinal(args.get(1))?;
    if session.selected != Some(index) {
        return Err("The quality report is for a different result.".into());
    }
    let result = session
        .results
        .get(index)
        .ok_or("Choose a retained result.")?;
    let stack = &result.stack;
    let [x, y, width, height] =
        pancake_workspace::quality_review::area(Some(stack.frame_review()), region)?;
    let area = Bounds::new(x, y, width, height)?;
    let recipe = super::projects::edit_recipe(session, index)?;
    let stack = stack.load()?;
    capture_rows(session, window, &stack)?;
    session
        .retouch
        .start(window, result.editor, stack, recipe, Some(area))
}

/// Make the actual dirty project available for the original leave request.
/// # Errors
/// Returns an unavailable edited project or a worker dispatch error.
pub(super) fn focus_unsaved(session: &mut Session, window: &ComponentInstance) -> UiResult<usize> {
    let document = session
        .retouch
        .active
        .filter(|index| session.retouch.needs_save(*index))
        .or_else(|| {
            session
                .retouch
                .dirty
                .union(&session.retouch.lost_workfiles)
                .next()
                .copied()
        })
        .ok_or("There is no dirty Retouch document.")?;
    if session.retouch.active == Some(document) {
        return Ok(document);
    }
    if document == PROJECT {
        session.retouch.active = Some(document);
        session.retouch.standalone = true;
        window.set_property("retouch-active", true.into())?;
        window.set_property("retouch-ready", false.into())?;
        session.retouch.request(window, Work::View)?;
    } else {
        let index = session
            .results
            .iter()
            .position(|result| result.editor == document)
            .ok_or("Edited result is unavailable.")?;
        let stack = session
            .results
            .get(index)
            .ok_or("Edited result is unavailable.")?
            .stack
            .load()?;
        session.show_result(window, index)?;
        let recipe = super::projects::edit_recipe(session, index)?;
        session
            .retouch
            .start(window, document, stack, recipe, None)?;
    }
    Ok(document)
}

/// Translate workspace gestures and frame navigation into document commands.
///
/// # Errors
/// Returns an invalid command, unavailable stack or worker error.
pub(super) fn input(session: &mut Session, window: &ComponentInstance, args: &[Value]) -> UiResult {
    if session.delivery.editing_locked() {
        return Ok(());
    }
    let input = view::input(args)?;
    match input.action.as_str() {
        "alternate" => {
            let index = ordinal(Some(&Value::from(input.numbers[0])))?;
            let other = session
                .results
                .get(index)
                .ok_or("Choose a retained result.")?;
            if session.retouch.active == Some(other.editor) {
                return Err("Choose a different retained result.".into());
            }
            session
                .retouch
                .request(window, Work::Alternate(other.stack.load()?))?;
            window.set_property("retouch-active-result", i32::try_from(index)?.into())?;
            Ok(())
        }
        "capture" | "accept-suggestion" => {
            session.retouch.request(window, Work::Input(input))?;
            window.set_property("retouch-active-result", (-1_i32).into())?;
            Ok(())
        }
        _ => session.retouch.request(window, Work::Input(input)),
    }
}

/// Open the host dialog appropriate to the explicit file action.
///
/// # Errors
/// Returns an unsupported file action, unavailable project or window error.
pub(super) fn file(session: &mut Session, window: &ComponentInstance, args: &[Value]) -> UiResult {
    let name = args
        .first()
        .and_then(|arg| slint::SharedString::try_from(arg.clone()).ok())
        .ok_or("Invalid file action.")?;
    if name == "recover" {
        if session.retouch.needs_save(PROJECT) {
            return Err("Save the open project before recovering another workspace.".into());
        }
        window.set_property("retouch-busy", true.into())?;
        text(window, "retouch-status", "Opening recovery…")?;
        session.retouch.send.send(Request {
            document: PROJECT,
            viewport: viewport(window)?,
            detail: None,
            work: Work::Recover,
        })?;
        return Ok(());
    }
    let (op, picker) = match name.as_str() {
        "linked-originals" => {
            return session.open_file_panel(window, Picker::Folder, FileRequest::RelinkProject);
        }
        "open" => (Operation::Open, Picker::Files),
        "save-now" => return delivery::save_current_retouch(session, window),
        "save" => return delivery::open_retouch(session, window, &[7_i32.into()]),
        "relink" => {
            let index = usize::try_from(value::<i32>(window, "retouch-capture")?)?;
            (Operation::Relink(index), Picker::Files)
        }
        "relink-all" => (Operation::RelinkAll, Picker::Files),
        "import-mask" => (Operation::MaskIn, Picker::Files),
        "export-mask" | "export-selection-mask" => {
            return delivery::open_retouch(session, window, &[6_i32.into()]);
        }
        _ => return Err("Unsupported retouch file action.".into()),
    };
    session.open_file_panel(
        window,
        picker,
        FileRequest::Retouch {
            operation: op,
            document: session.retouch.document(),
        },
    )
}

/// Read an external mask within its encoded size budget.
///
/// # Errors
/// Returns a read failure or encoded input exceeding the limit.
fn bounded_read(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    use std::io::Read as _;
    let input = std::fs::File::open(path).map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    let _bytes = input
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if u64::try_from(bytes.len()).map_or(true, |length| length > limit) {
        return Err("Retouch input exceeds the encoded size budget.".into());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use pancake::config::{AlignmentMode, BitDepth, DevicePreference, JobConfig, JobSettings};
    use pancake::image_io::{RgbImage, export};
    use pancake::job::{Options, run};
    use pancake::retouch::{Document, fingerprint_file};

    use super::{BTreeSet, PathBuf, Project, ProjectCopies};

    /// A changed file cannot become a donor or replace the recorded capture identity.
    /// # Errors
    /// Returns an image, stack, project, or source identity error.
    #[test]
    fn retouch_keeps_completed_capture_identity() -> Result<(), String> {
        let folder = tempfile::tempdir().map_err(|error| error.to_string())?;
        let near = folder.path().join("near.png");
        let far = folder.path().join("far.png");
        let dark = RgbImage::new(16, 16, vec![0.0; 768])?;
        let bright = RgbImage::new(16, 16, vec![1.0; 768])?;
        export(&near, &dark, BitDepth::Eight, 95, &[])?;
        export(&far, &bright, BitDepth::Eight, 95, &[])?;
        let identity = fingerprint_file(&near)?;
        let config = JobConfig::ordered(
            &[near.clone(), far],
            None,
            JobSettings {
                alignment: AlignmentMode::Off,
                device: DevicePreference::Cpu,
                ..JobSettings::default()
            },
        )?
        .with_recorded_provenance();
        let stack = run(config, &Options::default(), |_| {}).map_err(|error| error.to_string())?;
        let mut project = Project::new(Document::from_stack(&stack)?, Some(Arc::new(stack)));

        export(&near, &bright, BitDepth::Eight, 95, &[])?;
        if !matches!(project.frame(0), Err(detail) if detail.contains("differs from the recorded"))
        {
            return Err("Retouch admitted a capture whose bytes changed after stacking.".into());
        }
        project.save_captures()?;
        let saved = project
            .editor
            .document()
            .capture_catalog()
            .and_then(|catalog| catalog.originals.first())
            .and_then(|capture| capture.fingerprint);
        if saved != Some(identity) {
            return Err("The new workfile recorded a replacement for the original capture.".into());
        }
        export(&near, &dark, BitDepth::Eight, 95, &[])?;
        let _donor = project.frame(0)?;
        Ok(())
    }

    /// Replacing a project raises the leave guard when its last exact copy disappears.
    /// # Errors
    /// Returns an early, missing or repeated loss notification.
    #[test]
    fn replacement_tracks_loss_of_the_last_project_copy() -> Result<(), &'static str> {
        let first = PathBuf::from("saved.pancake");
        let second = PathBuf::from("saved-copy.pancake");
        let mut copies = ProjectCopies {
            checkpoint: [1, 2, 0, 1],
            files: BTreeSet::from([first.clone(), second.clone()]),
        };
        if copies.lose(&BTreeSet::from([first])) {
            return Err("A second copy still preserves the editable checkpoint.");
        }
        let replaced = BTreeSet::from([second]);
        if !copies.lose(&replaced) || copies.lose(&replaced) {
            return Err("Losing the last file must be reported exactly once.");
        }
        Ok(())
    }
}
