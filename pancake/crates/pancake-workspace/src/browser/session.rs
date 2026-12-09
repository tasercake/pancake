//! Connect the shared workspace actions to browser file handles and worker messages.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;

use js_sys::Function;
use pancake::config::order_sources;
use pancake::job::SourcePixel;
use pancake::registration::Transform;
use pancake_ui::{Accent, confirmation, neighboring_sources};
use serde::{Deserialize, Serialize};
use serde_json::json;
use slint::{ComponentHandle as _, Image, Model as _, ModelRc, SharedString, VecModel};
use slint_interpreter::{ComponentInstance, Value};

use super::previews::{Picture, Previews, Sample, Target};
use super::send;
use crate::contract;
use crate::live::PreviousView;
use crate::presentation::{self as view, UiResult, ordinal, photo, text, value, viewport};
use crate::selection::Selection;

mod jobs;
mod projects;
mod proof;
mod retouch;
mod samples;
use jobs::{DeliveryOutcome, Jobs, Next};

/// One accepted file. The JS adapter alone owns the browser File and its permission.
#[derive(Clone, Debug, Deserialize, Serialize)]
struct Source {
    /// Host-side file handle key.
    id: u32,
    /// Filename exposed in the shared Slint view.
    name: String,
    /// Relative path used by the shared capture-order algorithm.
    path: PathBuf,
    /// Stable recipe link for two files whose original relative paths coincide.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recipe_path: Option<PathBuf>,
    /// Kept in the catalog but omitted from future stacks.
    #[serde(default)]
    excluded: bool,
}

impl Source {
    /// Refer to the exact capture without changing its natural sort path.
    fn link(&self) -> &std::path::Path {
        self.recipe_path.as_deref().unwrap_or(self.path.as_path())
    }
}

/// Identity shared by a single worker lookup and its reply.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
struct InspectionRequest {
    /// Worker result generation.
    result: u32,
    /// Pixel in the untrimmed first-frame canvas.
    point: [usize; 2],
}

/// Frame attribution returned from the numerical worker.
#[derive(Clone, Copy, Deserialize)]
struct InspectedPixel {
    /// Zero-based position in the result's original source list.
    frame: usize,
    /// Pixel-center position in that original.
    position: [f32; 2],
    /// Normalized Parfait blend weight.
    weight: f32,
    /// Registration from the stack canvas into the original raster.
    transform: [[f32; 3]; 2],
    /// Denominator when alignment applied perspective.
    #[serde(default)]
    projective_transform: Option<[[f32; 3]; 3]>,
}

/// An action that would clear the current workspace.
#[derive(Clone, Copy, Debug)]
enum Transition {
    /// Start an empty workspace.
    New,
    /// Close the visible tab, then return to a different project if specified.
    CloseProject(Option<u32>),
    /// Load an explicit recent folder.
    Recent(usize),
}

/// Host events admitted by an action bound to the shared Slint view.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
enum Event {
    /// A new 1:1 proof or A/B pair transferred by the compute worker.
    #[serde(rename_all = "camelCase")]
    ProofReady {
        /// Proof pane request identity.
        id: i32,
        /// Number of original pixels per output row.
        preview_width: u32,
        /// Number of original rows.
        preview_height: u32,
        /// Whether the payload includes a second matched image.
        pair: bool,
    },
    /// The current regional proof reached another capture boundary.
    ProofProgress {
        /// Proof pane request identity.
        id: i32,
        /// Confirmed original frames already included.
        completed: usize,
        /// Number of original frames in the proof bracket.
        total: usize,
    },
    /// The requested crop or regional stack could not be rendered.
    ProofError {
        /// Proof pane request identity.
        id: i32,
        /// Diagnostic from the exact requested operation.
        message: String,
    },
    /// WebGPU has passed the production runtime qualification.
    Ready,
    /// Release version of the compute package.
    Version {
        /// Version reported by the Wasm compute module.
        version: String,
    },
    /// Device selection or the worker failed.
    Unavailable {
        /// Diagnostic supplied by the adapter.
        message: String,
    },
    /// Cancelled picker or declined replacement.
    FileCancelled,
    /// A dropped selection needs permission to start importing.
    FileOpening,
    /// Picker or browser permission failed.
    FileError {
        /// Diagnostic supplied by the adapter.
        message: String,
    },
    /// Files read from a local picker or drop.
    Files {
        /// File metadata from the browser picker or drop.
        sources: Vec<Source>,
    },
    /// The public sample catalog finished loading.
    SampleList {
        /// Display rows for the hosted stacks.
        entries: Vec<samples::Entry>,
        /// Catalog availability when no entries can be loaded.
        message: String,
    },
    /// A hosted sample cover was decoded for display.
    SampleCover {
        /// Position in the current catalog.
        index: usize,
        /// Display raster width in pixels.
        width: u32,
        /// Display raster height in pixels.
        height: u32,
    },
    /// A selected bracket completed one more download.
    SampleProgress {
        /// Successfully downloaded captures.
        completed: usize,
        /// Number of captures in the selected bracket.
        total: usize,
    },
    /// A selected bracket could not be downloaded.
    SampleError {
        /// Diagnostic from the browser file adapter.
        message: String,
    },
    /// A whole sample bracket is ready to open as one new project.
    SampleFiles {
        /// Display name of the prepared bracket.
        title: String,
        /// Downloaded captures in the catalog's order.
        sources: Vec<Source>,
    },
    /// Recipe read from the user-selected file.
    StackRecipeRead {
        /// Bounded UTF-8 recipe.
        recipe: String,
    },
    /// A recipe operation reached a user-visible disposition.
    StackRecipeStatus {
        /// Confirmed write or download request.
        message: String,
    },
    /// One containing folder selected for multi-bracket import.
    BracketFiles {
        /// Supported originals and their paths relative to the selected root.
        sources: Vec<Source>,
        /// Leaf folders which the picker could enumerate even if empty.
        #[serde(default)]
        leaves: Vec<PathBuf>,
    },
    /// The photographer selected a folder to relink saved originals.
    RelinkFiles {
        /// Accepted matching files supplied by the host.
        sources: Vec<Source>,
    },
    /// A saved project and source catalog were restored from browser storage.
    StackSession {
        /// JSON metadata stored with the File records by the host.
        state: String,
    },
    /// Browser storage committed a stack queue snapshot.
    StackSessionSaved {
        /// Latest host write identity.
        write: u32,
    },
    /// Browser storage rejected a session snapshot.
    StackSessionWriteFailed {
        /// Rejected host transaction.
        write: u32,
        /// Storage or permission error.
        message: String,
    },
    /// A standalone stack recipe was selected.
    StackProjectFile {
        /// Versioned recipe data.
        state: String,
    },
    /// A binary Retouch workfile needs its own document ID.
    OpenEditTab {
        /// Original workfile display name.
        name: String,
    },
    /// A stack project file write or download completed.
    StackProjectSaved {
        /// Confirmed write or download status.
        message: String,
    },
    /// Profile-scoped folder history.
    Recent {
        /// Display titles for the accessible recent handles.
        folders: Vec<String>,
    },
    /// Filmstrip raster from the worker.
    Thumbnail {
        /// Request identity assigned by the current session.
        id: u32,
        /// Original and sampled dimensions for these display pixels.
        #[serde(flatten)]
        sample: Sample,
    },
    /// The browser determined that a thumbnail was unreadable.
    ThumbnailError {
        /// File identity assigned by the host.
        id: u32,
    },
    /// Viewer raster from the worker.
    Preview {
        /// Request identity assigned by the current session.
        id: u32,
        /// Original and sampled dimensions for these display pixels.
        #[serde(flatten)]
        sample: Sample,
    },
    /// The current original could not be inspected.
    PreviewError {
        /// Request identity assigned by the current session.
        id: u32,
        /// Diagnostic supplied by the adapter.
        message: String,
    },
    /// Source lookup from the worker retaining the full-size map.
    InspectedPixel {
        /// Result and coordinate that were looked up.
        #[serde(flatten)]
        request: InspectionRequest,
        /// No sample if the result is no longer available.
        sample: Option<InspectedPixel>,
    },
    /// The persisted number of stacks made this prompt due.
    ShowSponsor,
    /// Failure in a local platform operation outside file selection.
    Error {
        /// Diagnostic supplied by the adapter.
        message: String,
    },
    /// File delivery or continuation reported by the browser adapter.
    Delivery {
        /// Typed export stage and its outcome.
        reply: DeliveryEvent,
    },
    /// The independently typed stack event stream.
    #[serde(other)]
    Job,
}

/// Events owned by the browser delivery adapter and its pending continuation.
#[derive(Deserialize)]
#[serde(tag = "stage", rename_all = "kebab-case")]
enum DeliveryEvent {
    /// Export settings and permission affordances available on this browser.
    Configured {
        /// Persistent photo recipe, if the profile previously confirmed a write.
        preference: String,
        /// Interactive file delivery is available through the system picker.
        #[serde(rename = "canPick")]
        can_pick: bool,
    },
    /// Progress from a file chooser, worker, or pending writable stream.
    Status {
        /// Export request token allocated by the workspace.
        id: u32,
        /// Current stage visible beside this draft.
        message: String,
    },
    /// Linking required captures updated the exact prepared project save point.
    RetouchPrepared {
        /// Document prepared by the worker for the current draft.
        document: u32,
        /// The editor state captured when the request began.
        before: Vec<u32>,
        /// The exact writable project state after linking captures.
        after: Vec<u32>,
    },
    /// The destination or worker settled one export request.
    Finished {
        /// Frozen export request identity.
        id: u32,
        /// The browser knows whether a write closed or was merely requested.
        outcome: DeliveryOutcome,
        /// Actual destination name or an actionable diagnostic.
        detail: String,
        /// Earlier file handles confirmed to be the same entry.
        #[serde(default)]
        replaced: Vec<u32>,
    },
    /// The recent folder is authorized through the gesture that began delivery.
    FolderReady {
        /// Permission request identity.
        id: u32,
    },
    /// The folder selection or permission prompt could not finish.
    FolderError {
        /// Permission request identity.
        id: u32,
        /// Browser picker or permission diagnostic.
        message: String,
    },
}

/// One callback bound to the unchanged Slint workspace controls.
type Action = fn(&mut Session, &ComponentInstance, &[Value]) -> UiResult;

/// The browser's host handles and shared workspace presentation.
pub(super) struct Session {
    /// Dispatch function for browser capabilities and Worker.postMessage.
    host: Function,
    /// Current originals in shared processing order.
    sources: Vec<Source>,
    /// Keep the photographer's explicit order on subsequent imports.
    manual_order: bool,
    /// Indexed thumbnail placeholders and decoded samples.
    thumbnails: Rc<VecModel<Value>>,
    /// Current viewport and the prewarmed band following the stack.
    bands: [Range<usize>; 2],
    /// Source membership and modifier gestures shared with desktop.
    selection: Selection,
    /// Independent selected and hovered viewer requests.
    previews: Previews,
    /// Latest pointer position, superseding unsent worker requests.
    inspect_latest: Option<InspectionRequest>,
    /// At most one lookup message awaiting a reply.
    inspect_pending: Option<InspectionRequest>,
    /// File behind the current inspection preview request.
    inspect_file: Option<u32>,
    /// Transfer of job checkpoints, retained result metadata, and exports.
    jobs: Jobs,
    /// Shared tab and queue state, independent of browser-owned files.
    projects: projects::State,
    /// Browser editing mode with worker-owned documents.
    retouch: retouch::Retouch,
    /// User confirmation before disposing of unsaved results.
    pending: Option<Transition>,
    /// Acknowledged photo deliveries for the pending transition.
    leave_photos_complete: bool,
    /// Recent folder permission request kept across a sequence of writes.
    prepared_recent: Option<u32>,
    /// A browser picker is replacing the entire catalog when it succeeds.
    replacing: bool,
    /// Last committed theme and requested color.
    appearance: (bool, Accent),
}

impl Session {
    /// Shared Slint callbacks and the operation each invokes on the browser host.
    const ACTIONS: &'static [(&'static str, Action)] = &[
        ("proof-command", proof::command),
        ("import-files", |s, w, _| s.open(w, "open-files", None)),
        ("import-folder", |s, w, _| s.open(w, "open-folder", None)),
        ("project-command", projects::command),
        ("import-samples", samples::open),
        ("load-sample", samples::load),
        ("close-samples", samples::close),
        ("open-stack-recipe", |session, window, _| {
            session.open(window, "open-stack-recipe", None)
        }),
        ("save-stack-recipe", Self::save_stack_recipe),
        ("new-request", |s, w, _| {
            s.request_transition(w, Transition::New)
        }),
        ("open-recent", |s, w, args| {
            s.request_transition(w, Transition::Recent(ordinal(args.first())?))
        }),
        ("clear-recent", |s, _, _| {
            send(&s.host, &json!({ "type": "clear-recent" }))
        }),
        ("retry-device", Self::retry_device),
        ("open-source-notices", |s, _, _| {
            send(&s.host, &json!({ "type": "open-source-notices" }))
        }),
        ("confirm-transition", |s, w, _| {
            if let Some(action) = s.pending.take() {
                s.forget_prepared_folder(w)?;
                text(w, "prompt", "")?;
                s.transition(w, action)?;
            }
            Ok(())
        }),
        ("cancel-transition", Self::cancel_transition),
        ("export-before-transition", Self::export_before_transition),
        ("thumbnail-range", |s, w, _| s.thumbnails(w)),
        ("resize-preview", Self::resize),
        ("retouch-toggle", retouch::toggle),
        ("retouch-quality-area", retouch::quality_area),
        ("retouch-input", retouch::input),
        ("retouch-file", retouch::file),
        ("select-source", Self::activate_source),
        ("show-alignment-source", Self::show_alignment_source),
        ("hover-source", Self::hover),
        ("source-menu", |_, w, args| {
            w.set_property(
                "context-index",
                i32::try_from(ordinal(args.first())?)?.into(),
            )?;
            Ok(())
        }),
        ("remove-sources", |s, w, args| {
            s.remove(w, &BTreeSet::from([ordinal(args.first())?]))
        }),
        ("remove-selected-sources", |s, w, _| {
            s.remove(w, &s.selection.indices().clone())
        }),
        ("toggle-all-sources", |s, w, _| s.selection.toggle_all(w)),
        ("stack", |s, w, _| projects::start(s, w)),
        ("preview-alignment", |s, w, _| {
            s.jobs.start(w, &s.host, &s.sources, true)
        }),
        ("select-review-frame", |s, w, args| {
            s.jobs.compare_frame(w, &s.host, ordinal(args.first())?)
        }),
        ("compare-result-alignment", |s, w, args| {
            s.jobs
                .compare_result(w, &s.host, &s.sources, ordinal(args.first())?)
        }),
        ("preview-alignment-correction", |s, w, _| {
            s.jobs.preview_correction(w, &s.host)
        }),
        ("apply-alignment-correction", |s, w, _| {
            match s.jobs.confirmed_alignment(w, &s.sources)? {
                jobs::ShiftAction::Next(correction) => {
                    text(w, "alignment-correction", &correction.to_string())?;
                    w.set_property("review-open", false.into())?;
                    projects::sync(s, w)
                }
                jobs::ShiftAction::Render { id, report } => {
                    projects::retry_alignment(s, w, id, *report)
                }
            }
        }),
        ("retry-result-alignment", |s, w, _| {
            projects::retry_result(s, w)
        }),
        ("edit-source-order", Self::edit_source_order),
        ("pause", |s, _, _| s.jobs.control(&s.host, "pause")),
        ("resume", |s, _, _| s.jobs.control(&s.host, "resume")),
        ("cancel", |s, _, _| s.jobs.control(&s.host, "cancel")),
        ("live-view-action", Self::live_action),
        ("select-result", |s, w, args| {
            s.select_result(w, ordinal(args.first())?)
        }),
        ("inspect-pixel", Self::inspect_pixel),
        ("inspect-coordinates", |session, window, args| {
            session.inspect_pixel(window, &view::typed_inspection_point(args)?)
        }),
        ("select-result-view", |s, w, args| {
            s.jobs.select_effect(w, &s.host, ordinal(args.first())?)
        }),
        ("render-wiggle", |s, w, _| s.jobs.effect(w, &s.host)),
        ("delivery-open", Self::open_delivery),
        ("delivery-open-retouch", Self::open_retouch_delivery),
        ("delivery-save", Self::save_delivery),
        ("delivery-dismiss", Self::dismiss_delivery),
        ("delivery-acknowledge", Self::acknowledge_delivery),
        ("save-preferences", Self::save_preferences),
        ("save-accent", Self::save_accent),
        ("preview-sponsor", |_, w, _| {
            w.set_property("sponsor-opt-out", false.into())?;
            w.set_property("sponsor-open", true.into())?;
            Ok(())
        }),
        ("dismiss-sponsor", |s, w, _| s.sponsor(w, false)),
        ("open-sponsor", |s, w, _| s.sponsor(w, true)),
    ];

    /// Attach browser capabilities and connect the standard workspace callbacks.
    /// # Errors
    /// Returns a missing or invalid Slint binding.
    pub(super) fn attach(
        window: &ComponentInstance,
        host: Function,
        theme: &str,
        accent: &str,
    ) -> UiResult<Rc<RefCell<Self>>> {
        let appearance = (theme != "light", Accent::parse(accent).unwrap_or_default());
        view::appearance(window, appearance.0, appearance.1)?;
        window.set_property("browser-host", true.into())?;
        window.set_property("delivery-enabled", true.into())?;
        window.set_property("delivery-retouch-enabled", true.into())?;
        window.set_property("device-index", 2_i32.into())?;
        window.set_property("compute-ready", false.into())?;
        text(
            window,
            "lightroom-status",
            "Lightroom Classic integration is available in the desktop app.",
        )?;
        text(window, "stack-status", "Preparing WebGPU")?;
        let thumbnails = Rc::new(VecModel::default());
        window.set_property("thumbnails", ModelRc::from(Rc::clone(&thumbnails)).into())?;
        let session = Rc::new(RefCell::new(Self {
            host,
            sources: Vec::new(),
            manual_order: false,
            thumbnails,
            bands: [0..0, 0..0],
            selection: Selection::new(window)?,
            previews: Previews::default(),
            inspect_latest: None,
            inspect_pending: None,
            inspect_file: None,
            jobs: Jobs::default(),
            projects: projects::State::new()?,
            retouch: retouch::Retouch::default(),
            pending: None,
            leave_photos_complete: false,
            prepared_recent: None,
            replacing: false,
            appearance,
        }));
        Self::bind(window, &session)?;
        session.borrow().projects.show(window)?;
        Ok(session)
    }

    /// Bind each shared view action to the browser session.
    /// # Errors
    /// Returns a callback missing from the bundled workspace.
    fn bind(window: &ComponentInstance, session: &Rc<RefCell<Self>>) -> UiResult {
        for &(name, action) in Self::ACTIONS {
            let weak = window.as_weak();
            let state = Rc::clone(session);
            window.set_callback(name, move |args| {
                if let Some(window) = weak.upgrade()
                    && let Ok(mut session) = state.try_borrow_mut()
                    && let Err(error) = action(&mut session, &window, args)
                {
                    let _shown = text(&window, "error-message", &error.to_string());
                }
                Value::Void
            })?;
        }
        Ok(())
    }

    /// Deliver browser capabilities and dispatch numerical worker events.
    /// # Errors
    /// Returns an invalid event, missing image, or unavailable workspace binding.
    pub(super) fn receive(
        &mut self,
        window: &ComponentInstance,
        serialized: &str,
        pixels: &[u8],
    ) -> UiResult<bool> {
        match serde_json::from_str(serialized)? {
            Event::ProofReady {
                id,
                preview_width,
                preview_height,
                pair,
            } => {
                crate::proof::show_bytes(
                    window,
                    id,
                    [preview_width, preview_height],
                    pair,
                    pixels,
                )?;
            }
            Event::ProofProgress {
                id,
                completed,
                total,
            } => {
                crate::proof::progress(window, id, completed, total)?;
            }
            Event::ProofError { id, message } => crate::proof::fail(window, id, &message)?,
            Event::Ready => {
                window.set_property("compute-ready", true.into())?;
                window.set_property("retry-device-available", false.into())?;
                text(window, "stack-status", "Idle")?;
                self.resize(window, &[])?;
            }
            Event::Version { version } => text(window, "app-version", &version)?,
            Event::Unavailable { message } => self.device_unavailable(window, &message)?,
            Event::FileCancelled => self.finish_picker(window)?,
            Event::FileOpening => return Self::admit_drop(window),
            Event::FileError { message } => {
                self.finish_picker(window)?;
                text(window, "error-message", &message)?;
            }
            Event::Files { sources } => {
                let replacing = self.replacing;
                self.finish_picker(window)?;
                if sources.is_empty() || value::<bool>(window, "running")? {
                    return Ok(false);
                }
                self.import(window, sources, replacing)?;
                projects::sync(self, window)?;
            }
            Event::SampleList { entries, message } => samples::list(window, entries, &message)?,
            Event::SampleCover {
                index,
                width,
                height,
            } => {
                samples::cover(window, index, width, height, pixels)?;
            }
            Event::SampleProgress { completed, total } => text(
                window,
                "sample-status",
                &format!("Downloading {completed} of {total} frames…"),
            )?,
            Event::SampleError { message } => samples::feedback(window, &message)?,
            Event::SampleFiles { title, sources } => {
                if !value::<bool>(window, "samples-visible")? || value::<bool>(window, "running")? {
                    return Ok(false);
                }
                if let Err(error) = projects::open_sample(self, window, title, sources) {
                    samples::feedback(window, &error.to_string())?;
                    return Ok(false);
                }
                samples::close(self, window, &[])?;
            }
            Event::StackRecipeRead { recipe } => {
                self.finish_picker(window)?;
                self.load_stack_recipe(window, recipe.as_bytes())?;
            }
            Event::StackRecipeStatus { message } => {
                self.finish_picker(window)?;
                text(window, "stack-recipe-status", &message)?;
            }
            event @ (Event::BracketFiles { .. }
            | Event::RelinkFiles { .. }
            | Event::StackSession { .. }
            | Event::StackSessionSaved { .. }
            | Event::StackSessionWriteFailed { .. }
            | Event::StackProjectFile { .. }
            | Event::OpenEditTab { .. }
            | Event::StackProjectSaved { .. }) => {
                self.receive_project_event(window, event)?;
            }
            Event::Recent { folders } => view::names(
                window,
                "recent-folders",
                folders.into_iter().map(SharedString::from).collect(),
            )?,
            Event::Thumbnail { id, sample } => {
                self.receive_thumbnail(id, Some((pixels, sample)))?;
            }
            Event::ThumbnailError { id } => self.receive_thumbnail(id, None)?,
            Event::Preview { id, sample } => {
                let picture = Picture::decode(pixels, sample)?;
                if let Some(target) = self.previews.received(id, picture.clone()) {
                    self.paint(window, target, picture)?;
                }
            }
            Event::PreviewError { id, message } => {
                self.receive_preview_error(window, id, &message)?;
            }
            Event::InspectedPixel { request, sample } => {
                self.receive_inspection(window, request, sample)?;
            }
            Event::ShowSponsor => {
                window.set_property("sponsor-available", true.into())?;
            }
            Event::Error { message } => text(window, "error-message", &message)?,
            Event::Delivery { reply } => self.receive_delivery(window, reply)?,
            Event::Job => self.receive_worker(window, serialized, pixels)?,
        }
        Ok(true)
    }

    /// Mark a failed preview while leaving any newer selection in place.
    /// # Errors
    /// Returns an invalid workspace binding.
    fn receive_preview_error(
        &mut self,
        window: &ComponentInstance,
        id: u32,
        message: &str,
    ) -> UiResult {
        match self.previews.failed(id) {
            Some(Target::Selected) => {
                window.set_property("source-preview-failed", true.into())?;
                text(window, "error-message", message)?;
            }
            Some(Target::Inspect(file))
                if self.inspect_file == Some(file)
                    && value::<bool>(window, "inspecting-source")? =>
            {
                let frame = value(window, "inspect-frame")?;
                window.set_property(
                    "inspect-preview",
                    photo(Image::default(), 0, 0, frame, true),
                )?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Route batch, editor, and foreground worker output.
    /// # Errors
    /// Returns an invalid worker event or failed workspace update.
    fn receive_worker(
        &mut self,
        window: &ComponentInstance,
        serialized: &str,
        pixels: &[u8],
    ) -> UiResult {
        if projects::receive_batch(self, window, serialized)?
            || retouch::receive(self, window, serialized, pixels)?
        {
            return Ok(());
        }
        if let Some(previous) = self.jobs.receive(window, &self.host, serialized, pixels)? {
            self.restore(window, previous)?;
        }
        projects::finished(self, window, serialized)
    }

    /// Accept project file, folder and persistence notifications.
    /// # Errors
    /// Returns a storage, source or workspace error.
    fn receive_project_event(&mut self, window: &ComponentInstance, event: Event) -> UiResult {
        match event {
            Event::BracketFiles { sources, leaves } => {
                self.finish_picker(window)?;
                projects::import(self, window, sources, leaves)
            }
            Event::RelinkFiles { sources } => {
                self.finish_picker(window)?;
                projects::relink(self, window, sources)
            }
            Event::StackSession { state } => projects::restore(self, window, &state),
            Event::StackSessionSaved { write } => projects::acknowledge(self, window, write),
            Event::StackSessionWriteFailed { write, message } => {
                projects::write_failed(self, window, write, &message)
            }
            Event::StackProjectFile { state } => {
                window.set_property("retouch-busy", false.into())?;
                projects::open_file(self, window, &state)
            }
            Event::OpenEditTab { name } => {
                window.set_property("retouch-busy", false.into())?;
                let document = projects::open_editor(self, window, &name)?;
                send(
                    &self.host,
                    &json!({ "type": "open-tab-editor", "document": document, "viewport": viewport(window)? }),
                )
            }
            Event::StackProjectSaved { message } => text(window, "stack-status", &message),
            _ => Ok(()),
        }
    }

    /// Accept a file drop only once the current view can receive its sources.
    /// # Errors
    /// Returns a failed Slint binding.
    fn admit_drop(window: &ComponentInstance) -> UiResult<bool> {
        if value::<bool>(window, "running")?
            || value::<bool>(window, "host-busy")?
            || value::<bool>(window, "delivery-visible")?
            || !value::<SharedString>(window, "prompt")?.is_empty()
        {
            return Ok(false);
        }
        window.set_property("host-busy", true.into())?;
        text(window, "error-message", "")?;
        Ok(true)
    }

    /// Apply a delivery update without changing the current result or stack status.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn receive_delivery(&mut self, window: &ComponentInstance, reply: DeliveryEvent) -> UiResult {
        match reply {
            DeliveryEvent::Configured {
                preference,
                can_pick,
            } => {
                self.jobs
                    .configure_delivery(window, &preference, can_pick)?;
            }
            DeliveryEvent::Status { id, message } => {
                self.jobs.delivery_status(window, id, &message)?;
            }
            DeliveryEvent::RetouchPrepared {
                document,
                before,
                after,
            } => {
                self.jobs.retouch_prepared(document, &before, after);
            }
            DeliveryEvent::Finished {
                id,
                outcome,
                detail,
                replaced,
            } => {
                self.retouch.replace_project_files(&self.host, &replaced)?;
                let next = self
                    .jobs
                    .settle_delivery(window, &self.host, id, outcome, &detail, &replaced)?;
                self.continue_delivery(window, next)?;
                self.retain_delivery_receipts()?;
            }
            DeliveryEvent::FolderReady { id } if self.prepared_recent == Some(id) => {
                window.set_property("host-busy", false.into())?;
                self.start_delivery_before_transition(window)?;
            }
            DeliveryEvent::FolderError { id, message } if self.prepared_recent == Some(id) => {
                self.prepared_recent = None;
                window.set_property("host-busy", false.into())?;
                text(window, "error-message", &message)?;
            }
            DeliveryEvent::FolderReady { .. } | DeliveryEvent::FolderError { .. } => {}
        }
        Ok(())
    }

    /// Restore the last selection and offer WebGPU device setup again.
    /// # Errors
    /// Returns a browser capability or Slint binding failure.
    fn device_unavailable(&mut self, window: &ComponentInstance, message: &str) -> UiResult {
        window.set_property("compute-ready", false.into())?;
        window.set_property("retry-device-available", true.into())?;
        if let Some(previous) = self.jobs.abort(window)? {
            self.restore(window, previous)?;
        }
        text(window, "stack-status", "WebGPU unavailable")?;
        text(window, "error-message", "Pancake couldn’t start WebGPU.")?;
        text(window, "error-details", message)?;
        window.set_property("error-expanded", false.into())?;
        if value::<bool>(window, "batch-busy")? {
            projects::pause_for_error(
                self,
                window,
                "WebGPU is unavailable. Resume Batch when the device is ready.",
            )?;
        }
        Ok(())
    }

    /// Request a fresh browser adapter while leaving the imported originals intact.
    /// # Errors
    /// Returns a browser dispatch or Slint binding failure.
    fn retry_device(&mut self, window: &ComponentInstance, _: &[Value]) -> UiResult {
        send(&self.host, &json!({ "type": "retry-device" }))?;
        window.set_property("retry-device-available", false.into())?;
        text(window, "stack-status", "Preparing WebGPU")?;
        text(window, "error-details", "")?;
        text(window, "error-message", "")
    }

    /// Update a filmstrip cell only if it remains in one of the requested bands.
    /// # Errors
    /// Returns invalid thumbnail pixels or an unsupported source ordinal.
    fn receive_thumbnail(&self, id: u32, raster: Option<(&[u8], Sample)>) -> UiResult {
        if let Some(index) = view::thumbnail_rows(&self.bands)
            .find(|&row| self.sources.get(row).is_some_and(|source| source.id == id))
        {
            let ordinal = i32::try_from(index)?;
            let row = raster.map_or_else(
                || Ok(photo(Image::default(), 0, 0, ordinal, true)),
                |(pixels, sample)| {
                    Picture::decode(pixels, sample).map(|picture| picture.into_value(ordinal))
                },
            )?;
            self.thumbnails.set_row_data(index, row);
        }
        Ok(())
    }

    /// Start a browser picker while the invoking click still grants user activation.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn open(&mut self, window: &ComponentInstance, kind: &str, recent: Option<usize>) -> UiResult {
        if value::<bool>(window, "running")? || value::<bool>(window, "host-busy")? {
            return Ok(());
        }
        text(window, "error-message", "")?;
        send(
            &self.host,
            &json!({
                "type": kind, "recent": recent,
                "recipeLimit": pancake::config::recipe::MAX_BYTES,
            }),
        )?;
        window.set_property("host-busy", true.into())?;
        self.replacing = recent.is_some();
        Ok(())
    }

    /// Re-enable the controls after the browser's file response.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn finish_picker(&mut self, window: &ComponentInstance) -> UiResult {
        self.replacing = false;
        window.set_property("host-busy", false.into())?;
        Ok(())
    }

    /// Capture the browser's current originals and submit a normal file save.
    ///
    /// # Errors
    /// Returns incompatible paths, invalid settings, or a host dispatch error.
    fn save_stack_recipe(&mut self, window: &ComponentInstance, _: &[Value]) -> UiResult {
        let inputs = self
            .sources
            .iter()
            .filter(|file| !file.excluded)
            .map(|file| pancake::config::recipe::portable_name(&file.path))
            .collect::<Result<Vec<_>, _>>()?;
        let recipe =
            view::capture_stack_recipe(window, inputs, pancake::config::DevicePreference::Auto)?;
        let recipe = String::from_utf8(recipe.bytes()?)?;
        send(
            &self.host,
            &json!({ "type": "save-stack-recipe", "recipe": recipe }),
        )?;
        window.set_property("host-busy", true.into())?;
        Ok(())
    }

    /// Restore a portable bracket using file handles the browser already has.
    /// # Errors
    /// Returns an invalid recipe, ungranted original, or failed view binding.
    fn load_stack_recipe(&mut self, window: &ComponentInstance, bytes: &[u8]) -> UiResult {
        let recipe = pancake::config::recipe::StackRecipe::read(bytes)?;
        let order = recipe.input_order(self.sources.iter().map(|file| file.path.as_path()))?;
        let sources = view::ordered_membership(self.sources.len(), order)
            .into_iter()
            .map(|(index, included)| {
                let mut source = self
                    .sources
                    .get(index)
                    .ok_or("The original list changed.")?
                    .clone();
                source.excluded = !included;
                Ok(source)
            })
            .collect::<Result<_, String>>()?;
        self.manual_order = true;
        self.install_sources(window, sources)?;
        view::apply_stack_recipe(window, &recipe)?;
        projects::sync(self, window)
    }

    /// Validate the entire import before publishing capture order or clearing results.
    /// # Errors
    /// Returns an unsupported file, exceeded input limit, or Slint binding error.
    fn import(
        &mut self,
        window: &ComponentInstance,
        sources: Vec<Source>,
        replacing: bool,
    ) -> UiResult {
        let contract = contract::load()?;
        if sources.len() > contract.import_limit {
            return Err("The selection has too many files.".into());
        }
        let mut combined = if replacing {
            Vec::new()
        } else {
            self.sources.clone()
        };
        let mut known: BTreeSet<_> = combined.iter().map(|file| file.id).collect();
        for source in sources {
            if !source
                .path
                .extension()
                .and_then(|suffix| suffix.to_str())
                .is_some_and(|suffix| {
                    contract
                        .source_extensions
                        .iter()
                        .any(|part| part.eq_ignore_ascii_case(suffix))
                })
            {
                return Err(format!("Unsupported image file: {}", source.name).into());
            }
            if known.insert(source.id) {
                combined.push(source);
            }
        }
        if combined.len() > contract.source_limit {
            return Err(format!(
                "A workspace supports at most {} sources.",
                contract.source_limit
            )
            .into());
        }
        if replacing {
            self.clear(window)?;
        }
        self.install_sources(window, combined)
    }

    /// Commit new ordinals to the filmstrip, membership model and active viewer.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn install_sources(
        &mut self,
        window: &ComponentInstance,
        mut sources: Vec<Source>,
    ) -> UiResult {
        if !self.manual_order {
            order_sources(&mut sources, |source| &source.path);
        }
        let dropped: Vec<_> = view::thumbnail_rows(&self.bands)
            .filter_map(|row| self.sources.get(row).map(|file| file.id))
            .collect();
        send(
            &self.host,
            &json!({ "type": "drop-thumbnails", "ids": dropped }),
        )?;
        self.previews.clear();
        view::clear_stack_recipe(window)?;
        text(window, "desktop-handoff-note", "")?;
        self.sources = sources;
        self.bands = [0..0, 0..0];
        window.set_property("selected-source", (-1_i32).into())?;
        self.clear_hover(window)?;
        self.thumbnails
            .set_vec(vec![empty_photo(); self.sources.len()]);
        self.selection.reset(window, self.sources.len())?;
        view::source_membership(
            window,
            self.sources.iter().map(|file| !file.excluded).collect(),
        )?;
        view::names(
            window,
            "frames",
            self.sources
                .iter()
                .map(|source| SharedString::from(source.name.as_str()))
                .collect(),
        )?;
        view::names(
            window,
            "frame-identities",
            self.sources
                .iter()
                .map(|source| source.id.to_string().into())
                .collect(),
        )?;
        self.release_files()?;
        if self.sources.is_empty() {
            view::clear_image(window)?;
        } else {
            self.select_source(window, 0, false, false)?;
            let _revealed = window.invoke("reveal-selected-source", &[])?;
        }
        self.thumbnails(window)
    }

    /// Keep the source handle attached to its order and exclusion state.
    /// # Errors
    /// Returns an invalid command, stale source, or workspace update error.
    fn edit_source_order(&mut self, window: &ComponentInstance, args: &[Value]) -> UiResult {
        let [action, index] = args else {
            return Err("Invalid frame command.".into());
        };
        let action = SharedString::try_from(action.clone()).map_err(|_| "Invalid frame action.")?;
        let index = ordinal(Some(index))?;
        if action == "toggle" {
            let file = self
                .sources
                .get_mut(index)
                .ok_or("The source selection changed.")?;
            file.excluded = !file.excluded;
            view::source_membership(
                window,
                self.sources.iter().map(|file| !file.excluded).collect(),
            )?;
            return projects::sync(self, window);
        }
        let mut sources = self.sources.clone();
        let index = view::move_source(&mut sources, &action, index)?;
        self.manual_order = true;
        self.install_sources(window, sources)?;
        self.select_source(window, index, false, false)?;
        projects::sync(self, window)
    }

    /// Keep file handles needed by the session's catalog or immutable retained results.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn release_files(&self) -> UiResult {
        let ids: BTreeSet<_> = self
            .sources
            .iter()
            .map(|source| source.id)
            .chain(self.jobs.files())
            .chain(self.projects.files())
            .collect();
        send(&self.host, &json!({ "type": "retain-files", "ids": ids }))
    }

    /// Remove confirmed ordinals in one transaction.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn remove(&mut self, window: &ComponentInstance, removed: &BTreeSet<usize>) -> UiResult {
        if value::<bool>(window, "running")?
            || value::<bool>(window, "host-busy")?
            || removed.is_empty()
        {
            return Ok(());
        }
        let retained = self
            .sources
            .iter()
            .enumerate()
            .filter(|(row, _)| !removed.contains(row))
            .map(|(_, file)| file.clone())
            .collect();
        self.install_sources(window, retained)?;
        projects::removed_sources(self, window)
    }

    /// Request both bounded bands, retaining thumbnails useful to either.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn thumbnails(&mut self, window: &ComponentInstance) -> UiResult {
        let next = view::thumbnail_bands(window, self.sources.len())?;
        if next == self.bands {
            return Ok(());
        }
        let mut dropped = Vec::new();
        for row in view::thumbnail_rows(&self.bands)
            .filter(|row| !next.iter().any(|band| band.contains(row)))
        {
            if let Some(file) = self.sources.get(row) {
                dropped.push(file.id);
                self.thumbnails.set_row_data(row, empty_photo());
            }
        }
        if !dropped.is_empty() {
            send(
                &self.host,
                &json!({ "type": "drop-thumbnails", "ids": dropped }),
            )?;
        }
        for row in view::thumbnail_rows(&next)
            .filter(|row| !self.bands.iter().any(|band| band.contains(row)))
        {
            if let Some(source) = self.sources.get(row) {
                send(
                    &self.host,
                    &json!({ "type": "thumbnail", "id": source.id, "file": source.id }),
                )?;
            }
        }
        self.bands = next;
        Ok(())
    }

    /// Keep controller selection independent from Slint's keyboard modifiers.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn activate_source(&mut self, window: &ComponentInstance, args: &[Value]) -> UiResult {
        if self.retouch.active() {
            return Ok(());
        }
        let [index, Value::Bool(range), Value::Bool(toggle)] = args else {
            return Err("Invalid source activation.".into());
        };
        let index = ordinal(Some(index))?;
        self.select_source(window, index, *range, *toggle)?;
        self.jobs.inspect_source(
            window,
            &self
                .sources
                .get(index)
                .ok_or("Source no longer exists.")?
                .name,
        )
    }

    /// Show an original from the selected result's alignment warning.
    /// # Errors
    /// Returns a missing original or a preview operation error.
    fn show_alignment_source(&mut self, window: &ComponentInstance, args: &[Value]) -> UiResult {
        let file = self.jobs.alignment_source(window, ordinal(args.first())?)?;
        let index = self
            .sources
            .iter()
            .position(|source| source.id == file)
            .ok_or("Reopen the original to inspect this frame.")?;
        self.focus_source(window, index)?;
        let _revealed = window.invoke("reveal-selected-source", &[])?;
        Ok(())
    }

    /// Publish the original selection and request its view-sized raster.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn select_source(
        &mut self,
        window: &ComponentInstance,
        index: usize,
        range: bool,
        toggle: bool,
    ) -> UiResult {
        if value::<bool>(window, "review-open")? {
            return self.jobs.compare_visible(window, &self.host, index);
        }
        self.selection.activate(window, index, range, toggle)?;
        self.focus_source(window, index)
    }

    /// Present a source without changing the membership of the next stack.
    /// # Errors
    /// Returns an unavailable source, raster queue or workspace binding error.
    fn focus_source(&mut self, window: &ComponentInstance, index: usize) -> UiResult {
        let file = self
            .sources
            .get(index)
            .ok_or("Source no longer exists.")?
            .id;
        self.jobs.clear_effect(&self.host)?;
        let ordinal = i32::try_from(index)?;
        let picture = view::preview_for_source(window, ordinal)?;
        window.set_property("selected-source", ordinal.into())?;
        window.set_property("source-preview", picture)?;
        window.set_property("source-preview-failed", false.into())?;
        self.clear_hover(window)?;
        view::original(window)?;
        self.preview(window, Target::Selected, file)?;
        self.warm(window, index)
    }

    /// Prewarm a bounded set in shared source order.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn warm(&mut self, window: &ComponentInstance, index: usize) -> UiResult {
        let neighbors = neighboring_sources(index, self.sources.len())
            .into_iter()
            .filter_map(|offset| self.sources.get(offset).map(|source| source.id));
        self.previews.warm(&self.host, neighbors, viewport(window)?)
    }

    /// Clear the prior hover before presenting another frame.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn clear_hover(&mut self, window: &ComponentInstance) -> UiResult {
        self.previews.drop_target(&self.host, Target::Hover)?;
        window.set_property("hovered-source", (-1_i32).into())?;
        window.set_property("hover-preview", empty_photo())?;
        Ok(())
    }

    /// Show only explicit hover callbacks from the shared tile component.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn hover(&mut self, window: &ComponentInstance, args: &[Value]) -> UiResult {
        let Some(index) = ordinal(args.first())
            .ok()
            .filter(|&index| index < self.sources.len())
        else {
            return self.clear_hover(window);
        };
        let ordinal = i32::try_from(index)?;
        if value::<i32>(window, "selected-source")? == ordinal {
            return self.clear_hover(window);
        }
        if value::<i32>(window, "hovered-source")? == ordinal {
            return Ok(());
        }
        let file = self
            .sources
            .get(index)
            .ok_or("Source no longer exists.")?
            .id;
        window.set_property("hovered-source", ordinal.into())?;
        self.preview(window, Target::Hover, file)?;
        self.warm(window, index)
    }

    /// Recheck caches after physical viewport changes using the shared sizing rule.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn resize(&mut self, window: &ComponentInstance, _: &[Value]) -> UiResult {
        if self.retouch.active() {
            return self.retouch.resize(window, &self.host);
        }
        let size = viewport(window)?;
        if size.contains(&0) {
            return Ok(());
        }
        send(
            &self.host,
            &json!({ "type": "preview-viewport", "viewport": size }),
        )?;
        for (property, target) in [
            ("selected-source", Target::Selected),
            ("hovered-source", Target::Hover),
        ] {
            if let Ok(index) = usize::try_from(value::<i32>(window, property)?)
                && let Some(source) = self.sources.get(index)
            {
                self.preview(window, target, source.id)?;
            }
        }
        if value::<bool>(window, "inspecting-source")?
            && let Some(file) = self.inspect_file
        {
            self.preview(window, Target::Inspect(file), file)?;
        }
        self.jobs.resize(window, &self.host)
    }

    /// Use a cache hit immediately and wait for worker notification otherwise.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn preview(&mut self, window: &ComponentInstance, target: Target, file: u32) -> UiResult {
        let size = viewport(window)?;
        if !size.contains(&0)
            && let Some(picture) = self.previews.request(&self.host, target, file, size)?
        {
            self.paint(window, target, picture)?;
        }
        Ok(())
    }

    /// Transfer samples into the same picture bindings as their desktop counterparts.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn paint(&self, window: &ComponentInstance, target: Target, picture: Picture) -> UiResult {
        if !picture.covers(viewport(window)?) {
            return Ok(());
        }
        match target {
            Target::Selected => {
                window.set_property(
                    "source-preview",
                    picture.into_value(value(window, "selected-source")?),
                )?;
                window.set_property("source-preview-failed", false.into())?;
            }
            Target::Hover => window.set_property(
                "hover-preview",
                picture.into_value(value(window, "hovered-source")?),
            )?,
            Target::Inspect(file)
                if self.inspect_file == Some(file)
                    && value::<bool>(window, "inspecting-source")? =>
            {
                view::show_inspect_preview(
                    window,
                    picture.into_value(value(window, "inspect-frame")?),
                )?;
            }
            Target::Inspect(_) => {}
        }
        Ok(())
    }

    /// Coalesce pointer events to one current lookup and one in-flight message.
    /// # Errors
    /// Returns a malformed coordinate, binding error, or browser dispatch failure.
    fn inspect_pixel(&mut self, window: &ComponentInstance, args: &[Value]) -> UiResult {
        self.inspect_latest = self
            .jobs
            .inspection_result(window)?
            .zip(view::inspection_point(args)?)
            .map(|(result, point)| InspectionRequest { result, point });
        if self.inspect_latest.is_none() {
            return self.clear_inspection(window);
        }
        self.dispatch_inspection()
    }

    /// Let the worker read one map entry when the previous reply has settled.
    /// # Errors
    /// Returns a browser dispatch failure.
    fn dispatch_inspection(&mut self) -> UiResult {
        if self.inspect_pending.is_none()
            && let Some(request) = self.inspect_latest
        {
            send(
                &self.host,
                &json!({
                    "type": "inspect-pixel", "result": request.result, "point": request.point,
                }),
            )?;
            self.inspect_pending = Some(request);
        }
        Ok(())
    }

    /// Request the accepted source frame through the bounded preview cache.
    /// # Errors
    /// Returns an invalid original, workspace binding, or browser dispatch failure.
    fn receive_inspection(
        &mut self,
        window: &ComponentInstance,
        request: InspectionRequest,
        sample: Option<InspectedPixel>,
    ) -> UiResult {
        if self.inspect_pending != Some(request) {
            return Ok(());
        }
        self.inspect_pending = None;
        if self.inspect_latest != Some(request) {
            return self.dispatch_inspection();
        }
        if self.jobs.inspection_result(window)? != Some(request.result) {
            return Ok(());
        }
        let Some(InspectedPixel {
            frame,
            position,
            weight,
            transform,
            projective_transform,
        }) = sample
        else {
            return self.clear_inspection(window);
        };
        let original = self
            .jobs
            .inspection_source(request.result, frame)
            .ok_or("The source frame is unavailable.")?;
        let file = original.id;
        if view::inspect_sample(
            window,
            &original.name,
            SourcePixel {
                frame,
                position,
                weight,
            },
            Transform::restore(transform, projective_transform)?,
        )? {
            self.inspect_file = Some(file);
            self.preview(window, Target::Inspect(file), file)?;
        }
        Ok(())
    }

    /// Clear the visible source and revoke any queued raster after leaving the image.
    /// # Errors
    /// Returns a binding or worker dispatch failure.
    fn clear_inspection(&mut self, window: &ComponentInstance) -> UiResult {
        if let Some(file) = self.inspect_file.take() {
            self.previews
                .drop_target(&self.host, Target::Inspect(file))?;
        }
        view::clear_inspect_sample(window)
    }

    /// Restore a retained result and any live inspection caption.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn select_result(&mut self, window: &ComponentInstance, index: usize) -> UiResult {
        self.clear_hover(window)?;
        self.previews.drop_target(&self.host, Target::Selected)?;
        self.jobs.choose_result(window, &self.host, index)?;
        if self.retouch.active()
            && let Some(result) = self.jobs.retained_id(window)?
        {
            let recipe = projects::edit_recipe(self, result);
            self.retouch
                .start(window, &self.host, result, recipe.as_ref(), None)?;
        }
        Ok(())
    }

    /// Move from hold or inspection to the most recently completed frame or result.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn live_action(&mut self, window: &ComponentInstance, _: &[Value]) -> UiResult {
        if let Some(previous) = self.jobs.live_action(window, &self.host)? {
            self.restore(window, previous)?;
        }
        Ok(())
    }

    /// Reuse ordinary source and result rendering when a job is interrupted.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn restore(&mut self, window: &ComponentInstance, previous: PreviousView) -> UiResult {
        match previous {
            PreviousView::Source(index) => {
                self.select_source(window, index, false, false)?;
                let _revealed = window.invoke("reveal-selected-source", &[])?;
                Ok(())
            }
            PreviousView::Result(index) => self.jobs.show_result(window, &self.host, index),
            PreviousView::Empty => view::clear_image(window),
        }
    }

    /// Protect existing work using the desktop confirmation rule.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn request_transition(&mut self, window: &ComponentInstance, action: Transition) -> UiResult {
        if value::<bool>(window, "delivery-visible")? || self.prepared_recent.is_some() {
            return Ok(());
        }
        let replacing = matches!(action, Transition::Recent(_));
        let unsaved = self.jobs.undelivered_count();
        if confirmation(
            !self.sources.is_empty(),
            self.retouch.dirty() || unsaved > 0,
            replacing,
        ) {
            self.pending = Some(action);
            self.leave_photos_complete = false;
            self.show_transition_prompt(window, action)
        } else {
            self.transition(window, action)
        }
    }

    /// Cancel the pending action and return to the prior tab after a background close.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn cancel_transition(&mut self, window: &ComponentInstance, _: &[Value]) -> UiResult {
        let pending = self.pending.take();
        self.forget_prepared_folder(window)?;
        text(window, "prompt", "")?;
        if let Some(Transition::CloseProject(Some(previous))) = pending {
            projects::select(self, window, previous)?;
        }
        Ok(())
    }

    /// Display the affected fused images while keeping editable revisions guarded.
    /// # Errors
    /// Returns a missing Slint transition binding.
    fn show_transition_prompt(&self, window: &ComponentInstance, action: Transition) -> UiResult {
        let unsaved = self.jobs.undelivered_count();
        window.set_property("prompt-has-unsaved", (unsaved > 0).into())?;
        window.set_property("prompt-unsaved-count", i32::try_from(unsaved)?.into())?;
        window.set_property("prompt-dirty-retouch", self.retouch.dirty().into())?;
        text(
            window,
            "prompt",
            match action {
                Transition::Recent(_) => "replace",
                Transition::CloseProject(_) => "close-project",
                Transition::New => "new",
            },
        )
    }

    /// Act on a resolved workspace transition.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn transition(&mut self, window: &ComponentInstance, action: Transition) -> UiResult {
        match action {
            Transition::New => {
                self.clear(window)?;
                self.install_sources(window, Vec::new())
            }
            Transition::CloseProject(previous) => projects::close(self, window, previous),
            Transition::Recent(index) => self.open(window, "open-folder", Some(index)),
        }
    }

    /// Clear retained jobs, caches, and result selections together.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn clear(&mut self, window: &ComponentInstance) -> UiResult {
        self.manual_order = false;
        if self.projects.has_inactive() {
            send(
                &self.host,
                &json!({ "type": "drop-results", "ids": [], "documents": self.retouch.document_ids() }),
            )?;
        }
        self.retouch.clear(window)?;
        self.retouch.notify_unsaved(&self.host)?;
        self.jobs
            .reset(window, &self.host, self.projects.has_inactive())?;
        projects::reset(self, window)?;
        self.previews.clear();
        self.clear_hover(window)?;
        view::clear_image(window)?;
        text(
            window,
            "stack-status",
            if value::<bool>(window, "compute-ready")? {
                "Idle"
            } else {
                "WebGPU unavailable"
            },
        )
    }

    /// Keep the pending action until affected fused images are delivered or acknowledged.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn export_before_transition(&mut self, window: &ComponentInstance, _: &[Value]) -> UiResult {
        if let Some(Transition::Recent(recent)) = self.pending {
            if self.prepared_recent.is_some() {
                return Ok(());
            }
            let id = self.jobs.request_id()?;
            self.prepared_recent = Some(id);
            window.set_property("host-busy", true.into())?;
            let preparation = send(
                &self.host,
                &json!({ "type": "prepare-recent-export", "id": id, "recent": recent }),
            );
            if preparation.is_err() {
                self.forget_prepared_folder(window)?;
            }
            return preparation;
        }
        self.start_delivery_before_transition(window)
    }

    /// Start the leave sequence after any required directory permission.
    /// # Errors
    /// Returns a Slint binding or delivery error.
    fn start_delivery_before_transition(&mut self, window: &ComponentInstance) -> UiResult {
        if self.pending.is_some() {
            if self.retouch.dirty() {
                let project = self
                    .retouch
                    .delivery_snapshot(true)
                    .ok_or("Wait for the Retouch revision before saving the project.")?;
                let workfile_replaced = self.retouch.workfile_replaced(project.document);
                self.jobs
                    .open_retouch_delivery(window, project, 7_i32, true)?;
                if workfile_replaced {
                    text(
                        window,
                        "delivery-status",
                        "A previous Retouch workfile was replaced. Choose another destination.",
                    )?;
                }
            } else if !self.leave_photos_complete && self.jobs.undelivered_count() != 0 {
                self.jobs.open_delivery_before_leave(window)?;
            } else {
                return self.resume_transition(window);
            }
            text(window, "prompt", "")?;
        }
        Ok(())
    }

    /// Open the retained result requested by a toolbar or result-row action.
    /// # Errors
    /// Returns invalid action arguments or a Slint binding failure.
    fn open_delivery(&mut self, window: &ComponentInstance, args: &[Value]) -> UiResult {
        let selector = i32::try_from(
            args.first()
                .cloned()
                .ok_or("No export target was supplied.")?,
        )
        .map_err(|_| "The export target must be an integer.")?;
        self.jobs.open_delivery(window, selector)
    }

    /// Open a separate workfile or edited-output draft for the active revision.
    /// # Errors
    /// Returns an unavailable active editor or invalid sheet binding.
    fn open_retouch_delivery(&mut self, window: &ComponentInstance, args: &[Value]) -> UiResult {
        let kind = i32::try_from(ordinal(args.first())?)?;
        let revision = self
            .retouch
            .delivery_snapshot(false)
            .ok_or("Open a Retouch revision before exporting.")?;
        self.jobs
            .open_retouch_delivery(window, revision, kind, false)
    }

    /// Validate the sheet's draft without disturbing the stack's status or selection.
    /// # Errors
    /// Returns a Slint binding error when reporting a failure.
    fn save_delivery(&mut self, window: &ComponentInstance, args: &[Value]) -> UiResult {
        if let Err(error) = self.jobs.export_delivery(window, &self.host, args) {
            text(window, "delivery-status", "Export failed.")?;
            text(window, "delivery-error", &error.to_string())?;
        }
        Ok(())
    }

    /// Cancel an active export or return to the workspace.
    /// # Errors
    /// Returns a cancellation dispatch or Slint binding error.
    fn dismiss_delivery(&mut self, window: &ComponentInstance, _: &[Value]) -> UiResult {
        if self.jobs.dismiss_delivery(window, &self.host)? {
            self.pending = None;
            self.forget_prepared_folder(window)?;
        }
        Ok(())
    }

    /// Let the photographer intentionally advance after a download request.
    /// # Errors
    /// Returns a pending transition or Slint binding error.
    fn acknowledge_delivery(&mut self, window: &ComponentInstance, _: &[Value]) -> UiResult {
        let next = self.jobs.acknowledge_delivery(window)?;
        self.continue_delivery(window, next)?;
        self.retain_delivery_receipts()
    }

    /// Release browser handles without a retained result or editable-project receipt.
    /// # Errors
    /// Returns a browser host dispatch error.
    fn retain_delivery_receipts(&self) -> UiResult {
        let ids: Vec<_> = self
            .jobs
            .delivery_receipt_ids()
            .chain(self.retouch.delivery_receipt_ids())
            .collect();
        send(
            &self.host,
            &json!({ "type": "retain-delivery-receipts", "ids": ids }),
        )
    }

    /// Apply the next step after the common receipt is recorded.
    /// # Errors
    /// Returns a Slint binding or project acknowledgment failure.
    fn continue_delivery(&mut self, window: &ComponentInstance, next: Next) -> UiResult {
        match next {
            Next::Stay => {}
            Next::Leave => {
                self.leave_photos_complete = true;
                self.resume_transition(window)?;
            }
            Next::Project {
                snapshot,
                receipt,
                continuing,
            } => {
                self.retouch
                    .acknowledge_project(&self.host, &snapshot, receipt)?;
                if continuing {
                    self.start_delivery_before_transition(window)?;
                }
            }
        }
        Ok(())
    }

    /// Resume the actual New or Replace action after finishing the selected sequence.
    /// # Errors
    /// Returns a workspace transition or Slint binding error.
    fn resume_transition(&mut self, window: &ComponentInstance) -> UiResult {
        if self.retouch.dirty() {
            return self.start_delivery_before_transition(window);
        }
        if let Some(action) = self.pending.take() {
            text(window, "prompt", "")?;
            if matches!(action, Transition::Recent(_))
                && let Some(id) = self.prepared_recent.take()
            {
                return self.open(window, "open-prepared-folder", Some(usize::try_from(id)?));
            }
            self.transition(window, action)?;
        }
        Ok(())
    }

    /// Release the directory handle owned by the cancelled transition.
    /// # Errors
    /// Returns a Slint binding or host dispatch error.
    fn forget_prepared_folder(&mut self, window: &ComponentInstance) -> UiResult {
        if let Some(id) = self.prepared_recent.take() {
            window.set_property("host-busy", false.into())?;
            send(
                &self.host,
                &json!({ "type": "forget-prepared-folder", "id": id }),
            )?;
        }
        Ok(())
    }

    /// Keep the committed theme through browser storage failure.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn save_preferences(&mut self, window: &ComponentInstance, args: &[Value]) -> UiResult {
        let [Value::String(theme), _] = args else {
            return Err("Invalid preference selection.".into());
        };
        let dark = theme.as_str() == "Dark";
        let stored = send(
            &self.host,
            &json!({ "type": "store-theme", "value": if dark { "dark" } else { "light" } }),
        );
        if stored.is_ok() {
            self.appearance.0 = dark;
        }
        view::appearance(window, self.appearance.0, self.appearance.1)?;
        stored
    }

    /// Store an accent using the same input and contrast rules as the desktop profile.
    /// # Errors
    /// Returns an invalid color, profile write, or Slint binding error.
    fn save_accent(&mut self, window: &ComponentInstance, args: &[Value]) -> UiResult {
        let [Value::String(accent)] = args else {
            return Err("Invalid accent selection.".into());
        };
        let accent = Accent::parse(accent.as_str())?;
        let stored = send(
            &self.host,
            &json!({ "type": "store-accent", "value": accent.hex() }),
        );
        if stored.is_ok() {
            self.appearance.1 = accent;
        }
        view::appearance(window, self.appearance.0, self.appearance.1)?;
        stored
    }

    /// Save a checked opt-out before dismissing or opening the external page.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn sponsor(&self, window: &ComponentInstance, link: bool) -> UiResult {
        send(
            &self.host,
            &json!({ "type": "sponsor-action", "optOut": value::<bool>(window, "sponsor-opt-out")?, "link": link }),
        )?;
        window.set_property("sponsor-open", false.into())?;
        window.set_property("sponsor-available", false.into())?;
        Ok(())
    }
}

/// A stable, empty Slint photo row while the browser decoder is working.
fn empty_photo() -> Value {
    photo(Image::default(), 0, 0, -1, false)
}
