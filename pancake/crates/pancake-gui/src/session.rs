//! Shared-job execution and native source and result presentation.

use std::cell::RefCell;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use pancake::config::{AlignmentMode, BitDepth, DevicePreference, JobConfig, JobSettings, Method};
use pancake::image_io::{RgbImage, decode, export};
use pancake::job::{
    Generation, JobSnapshot, JobState, LivePreview, Options, StackResult, StackWorker, Stage,
};
use pancake::registration::Bounds;
use pancake::result_view::{DepthMap, Wiggle};
use slint::{
    CloseRequestResponse, ComponentHandle, Image, ModelRc, SharedString, Timer, TimerMode, VecModel,
};
use slint_interpreter::{ComponentInstance, Value};

use super::filmstrip::Filmstrip;
use super::filmstrip::selection::{Selection, SelectionMode};
use super::history::RecentFolders;
use super::panel::{self, Picker};
use super::preview::{Cache, ImageKey, Preview, effect_image};
use super::show_error;
use super::sources::{Sources, folder_files};
use super::wiggle::WiggleFrames;
use super::{delivery, desktop_menu, sponsor};

/// Recoverable native application errors.
type UiResult<T = ()> = Result<T, Box<dyn Error>>;

/// Every published view property describes the same workspace state.
type Action = fn(&mut Session, &ComponentInstance, &[Value]) -> UiResult;

/// A user session owns the reusable shared worker and immutable deliveries.
#[derive(Debug)]
struct Session {
    /// Imported paths in canonical processing order.
    sources: Sources,
    /// Real shared CLI/GUI compute engine.
    worker: StackWorker,
    /// Active worker generation until acknowledged or consumed.
    generation: Option<Generation>,
    /// Live presentation can remain pinned after the numerical job finishes.
    live: Option<LiveView>,
    /// Full-precision result ownership independent of any rendered preview.
    results: Vec<Retained>,
    /// Profile-local recently opened directories.
    history: RecentFolders,
    /// Profile-local funding request and completion count.
    sponsor: sponsor::Prompt,
    /// Short display-only cache separate from computation and export data.
    previews: Cache,
    /// Bounded indexed filmstrip, decoded independently of the result viewer.
    filmstrip: Filmstrip,
    /// Source selection shared by the filmstrip and the source list.
    source_selection: Selection,
    /// User transition awaiting an explicit confirmation.
    pending: Option<Transition>,
    /// One native file panel and state captured by its invoking action.
    file_panel: Option<FilePanel>,
    /// Real GTK popup awaiting dismissal or a selected command.
    #[cfg(target_os = "linux")]
    menu: Option<Rc<RefCell<Option<MenuOutcome>>>>,
    /// Position handoff between Winit and native GTK on Linux.
    #[cfg(target_os = "linux")]
    pointer: panel::PointerHandoff,
    /// Active result ordinal when the viewer displays a result.
    selected: Option<usize>,
    /// Sum of retained full-precision RGB and preview depth bytes.
    retained_bytes: usize,
    /// Background renderer for the selected full-resolution result.
    wiggle: WiggleFrames,
    /// Previous render time and phase in turns for the live wiggle.
    orbit: Option<(Instant, f32)>,
}

/// The photographer's choice is independent of the worker lifecycle.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WatchMode {
    /// Present the latest received composite.
    Follow,
    /// Keep the last displayed composite on the matte.
    Hold,
    /// Keep an explicitly selected original or retained result visible.
    Inspect,
}

/// Workspace selection to restore after an aborted stack.
#[derive(Clone, Copy, Debug)]
enum PreviousView {
    /// One of the originals.
    Source(usize),
    /// One of the completed results.
    Result(usize),
    /// The viewer had no selection.
    Empty,
}

/// One replayable live view with at most one pending raster.
#[derive(Debug)]
struct LiveView {
    /// Controls presentation independently of the active job.
    mode: WatchMode,
    /// Original selection, useful before the first blend or after a failure.
    previous: PreviousView,
    /// Most recently delivered display sample.
    latest: Option<LivePreview>,
    /// Caption belonging to the image currently painted.
    shown: Option<String>,
    /// Result ready to show when an inspection ends.
    finished: Option<usize>,
}

impl LiveView {
    /// Update the display geometry using the full canvas with a small raster.
    ///
    /// # Errors
    /// Returns a raster, geometry, or native binding error.
    fn show_latest(&mut self, window: &ComponentInstance) -> UiResult {
        if let Some(preview) = &self.latest {
            let picture = effect_image(preview.size, &preview.pixels)?;
            window.set_property("live-picture", picture.into())?;
            window.set_property("live-width", i32::try_from(preview.canvas.width())?.into())?;
            window.set_property(
                "live-height",
                i32::try_from(preview.canvas.height())?.into(),
            )?;
            let caption = preview.caption();
            window.set_property("live-caption", SharedString::from(caption.as_str()).into())?;
            self.shown = Some(caption);
        }
        Ok(())
    }

    /// Bind the user's viewing choice independently of Pause or Stop.
    ///
    /// # Errors
    /// Returns a native binding error.
    fn set_mode(&mut self, window: &ComponentInstance, mode: WatchMode) -> UiResult {
        self.mode = mode;
        let name = match mode {
            WatchMode::Follow => "follow",
            WatchMode::Hold => "hold",
            WatchMode::Inspect => "inspect",
        };
        window.set_property("live-mode", SharedString::from(name).into())?;
        Ok(())
    }
}

/// Immutable job delivery and optional same-sample crop.
#[derive(Debug)]
struct Retained {
    /// Original complete computation.
    stack: Arc<StackResult>,
    /// Independently retained manual crop, when applied.
    manual: Option<(Bounds, Arc<RgbImage>)>,
    /// Whether this image representation has been written successfully.
    saved: bool,
}

impl Retained {
    /// Current result pixels without transport or display quantization.
    fn image(&self) -> &RgbImage {
        self.manual
            .as_ref()
            .map_or_else(|| self.stack.image(), |(_, image)| image.as_ref())
    }

    /// Current rectangle in the full result canvas.
    fn bounds(&self) -> Bounds {
        self.manual
            .as_ref()
            .map_or_else(|| self.stack.crop(), |(bounds, _)| *bounds)
    }

    /// Only offer a distinct, valid crop that has not already been applied.
    fn can_crop(&self) -> bool {
        self.manual.is_none()
            && self
                .stack
                .safe_crop()
                .is_some_and(|bounds| bounds != self.stack.crop())
    }
}

/// User-reversible workspace transition.
#[derive(Debug)]
enum Transition {
    /// Discard the current workspace and begin from empty.
    New,
    /// Close the application window.
    Close,
    /// Replace the workspace with one actual recent folder.
    Replace(PathBuf),
}

/// Value delivered by the actual native file dialog.
type FileSelection = Result<Vec<PathBuf>, String>;

/// A native picker in flight; a delivered response remains ready until consumed.
#[derive(Debug)]
struct FilePanel {
    /// Business operation originally selected from the Slint workspace.
    request: FileRequest,
    /// A response from GTK's main context or the system's modal panel.
    selected: Rc<RefCell<Option<FileSelection>>>,
}

/// Continuation for a real file selection before any workspace mutation.
#[derive(Debug)]
enum FileRequest {
    /// Import accepted source images.
    OpenFiles,
    /// Import accepted folder contents.
    OpenFolder,
    /// Publish this specific retained result at the chosen precision.
    Save {
        /// Retained result captured when the panel opened.
        index: usize,
        /// Integer sample precision used by the shared encoder.
        depth: BitDepth,
    },
    /// Publish these three formats to a chosen directory.
    Batch(usize),
    /// Publish the viewport pixels captured before opening the native dialog.
    Viewport(Box<RgbImage>),
}

/// A native popup result associated with the actual selection context.
#[cfg(target_os = "linux")]
#[derive(Debug)]
enum MenuOutcome {
    /// Task selected from the File menu.
    File(Option<desktop_menu::FileAction>),
    /// Task selected for one real source row.
    Source(usize, Option<desktop_menu::SourceAction>),
    /// Native toolkit failed to create the requested popup.
    Failed(String),
}

impl Session {
    /// Render names and available result choices from actual collections.
    ///
    /// # Errors
    ///
    /// Returns a Slint binding error.
    fn refresh_lists(&mut self, window: &ComponentInstance) -> UiResult {
        let names = self
            .sources
            .paths()
            .iter()
            .map(|path| {
                path.file_name().map_or_else(
                    || path.display().to_string().into(),
                    |name| SharedString::from(name.to_string_lossy().as_ref()),
                )
            })
            .collect::<Vec<_>>();
        let results = self
            .results
            .iter()
            .map(|result| SharedString::from(method_label(result.stack.settings().method)))
            .collect::<Vec<_>>();
        if self
            .filmstrip
            .update_sources(window, self.sources.paths())?
        {
            self.source_selection.reset(window, names.len())?;
        }
        window.set_property("frames", ModelRc::new(VecModel::from(names)).into())?;
        window.set_property("results", ModelRc::new(VecModel::from(results)).into())?;
        Ok(())
    }

    /// Commit a source and its selection, with preview pixels delivered independently.
    ///
    /// # Errors
    ///
    /// Returns a missing source, worker coordination, or dynamic binding error.
    fn show_source(
        &mut self,
        window: &ComponentInstance,
        index: usize,
        mode: SelectionMode,
    ) -> UiResult {
        self.filmstrip.focus(window, index)?;
        self.source_selection.activate(window, index, mode)?;
        window.set_property("selected-result-method", SharedString::default().into())?;
        window.set_property("selected-result", (-1_i32).into())?;
        window.set_property("result-can-crop", false.into())?;
        window.set_property("result-cropped", false.into())?;
        window.set_property("compare", false.into())?;
        self.reset_result_view(window, false)?;
        self.selected = None;
        Ok(())
    }

    /// Present an immutable computed result at its true first-frame position.
    ///
    /// # Errors
    ///
    /// Returns missing result, geometry, or dynamic binding errors.
    fn show_result(&mut self, window: &ComponentInstance, index: usize) -> UiResult {
        let result = self.results.get(index).ok_or("Result no longer exists.")?;
        let preview = self
            .previews
            .get(ImageKey::Result(index, result.manual.is_some()), || {
                Preview::new(result.image())
            })?;
        configure_image(window, &preview)?;
        let canvas = result.stack.canvas();
        let crop = result.bounds();
        window.set_property("preview-x", u32::try_from(crop.x())?.into())?;
        window.set_property("preview-y", u32::try_from(crop.y())?.into())?;
        window.set_property("base-width", u32::try_from(canvas.width())?.into())?;
        window.set_property("base-height", u32::try_from(canvas.height())?.into())?;
        window.set_property(
            "selected-result-method",
            SharedString::from(method_id(result.stack.settings().method)).into(),
        )?;
        self.filmstrip.clear_view(window)?;
        window.set_property("selected-result", i32::try_from(index)?.into())?;
        window.set_property("result-can-crop", result.can_crop().into())?;
        window.set_property("result-cropped", (crop != canvas).into())?;
        window.set_property("compare", false.into())?;
        self.reset_result_view(window, result.stack.depth().is_some())?;
        self.selected = Some(index);
        Ok(())
    }

    /// Restore the stacked view and invalidate depth tied to a prior selection.
    ///
    /// # Errors
    ///
    /// Returns a workspace binding error.
    fn reset_result_view(&mut self, window: &ComponentInstance, has_depth: bool) -> UiResult {
        self.wiggle.reset();
        self.orbit = None;
        window.set_property("result-view", 0_i32.into())?;
        window.set_property("has-result-depth", has_depth.into())?;
        Ok(())
    }

    /// Admit a decoded result without evicting older results implicitly.
    ///
    /// # Errors
    ///
    /// Returns a retained-data limit or arithmetic error.
    fn retain(&mut self, result: StackResult) -> UiResult<usize> {
        let bytes = size_of_val(result.image().samples())
            .checked_add(result.depth().map_or(0, DepthMap::retained_bytes))
            .ok_or("Retained result size overflowed.")?;
        let retained = self
            .retained_bytes
            .checked_add(bytes)
            .ok_or("Retained result size overflowed.")?;
        if retained > 2_147_483_648 {
            return Err("Retained result storage exceeds the workspace's 2 GiB limit.".into());
        }
        let index = self.results.len();
        self.results.push(Retained {
            stack: Arc::new(result),
            manual: None,
            saved: false,
        });
        self.retained_bytes = retained;
        Ok(index)
    }

    /// Observe real milestones and consume one matching completed calculation.
    ///
    /// # Errors
    ///
    /// Returns a worker failure or an inability to present its result.
    fn stack_updated(&mut self, window: &ComponentInstance) -> UiResult {
        let Some(update) = self.worker.take_update()? else {
            return Ok(());
        };
        let snapshot = update.snapshot;
        if self.generation != Some(snapshot.generation) {
            return Ok(());
        }
        render_status(window, snapshot)?;
        if snapshot.state == JobState::Idle {
            self.settle(window)?;
            self.restore_live_view(window)?;
        } else if let Some(outcome) = update.result {
            self.settle(window)?;
            let index = match outcome
                .map_err(Box::<dyn Error>::from)
                .and_then(|result| self.retain(result))
            {
                Ok(index) => index,
                Err(error) => {
                    self.restore_live_view(window)?;
                    window
                        .set_property("stack-status", SharedString::from("Stack failed").into())?;
                    return Err(error);
                }
            };
            self.refresh_lists(window)?;
            if let Some(live) = &mut self.live
                && live.mode != WatchMode::Follow
            {
                live.finished = Some(index);
                // The final result is retained. The held pixels can stay on screen.
                live.latest = None;
            } else {
                self.clear_live_view(window)?;
                self.show_result(window, index)?;
            }
            window.set_property("stack-status", SharedString::from("Stack complete").into())?;
            if !cfg!(debug_assertions) && self.sponsor.completed().unwrap_or(false) {
                window.set_property("sponsor-opt-out", false.into())?;
                window.set_property("sponsor-open", true.into())?;
            }
        } else if let Some(live) = &mut self.live {
            if let Some(preview) = update.preview {
                live.latest = Some(preview);
                if live.mode == WatchMode::Follow {
                    live.show_latest(window)?;
                }
            }
            if live.mode == WatchMode::Follow
                && let Some(frame) = snapshot.activity.frame
            {
                self.filmstrip.follow(frame)?;
            }
        }
        Ok(())
    }

    /// Reenable controls only after worker-owned cleanup or result transfer.
    ///
    /// # Errors
    ///
    /// Returns dynamic binding errors.
    fn settle(&mut self, window: &ComponentInstance) -> UiResult {
        self.generation = None;
        window.set_property("running", false.into())?;
        window.set_property("can-pause", false.into())?;
        window.set_property("can-resume", false.into())?;
        window.set_property("can-cancel", false.into())?;
        window.set_property("working-frame", (-1_i32).into())?;
        Ok(())
    }

    /// Preserve the last explicitly chosen source or retained result.
    ///
    /// # Errors
    /// Returns an invalid selection binding.
    fn previous_view(&self, window: &ComponentInstance) -> UiResult<PreviousView> {
        if let Some(result) = self.selected {
            return Ok(PreviousView::Result(result));
        }
        let index: i32 = value(window, "selected-source")?;
        Ok(usize::try_from(index).map_or(PreviousView::Empty, PreviousView::Source))
    }

    /// Remove transient pixels when leaving the live viewer.
    ///
    /// # Errors
    /// Returns a native view binding error.
    fn clear_live_view(&mut self, window: &ComponentInstance) -> UiResult {
        self.live = None;
        window.set_property("live-mode", SharedString::default().into())?;
        window.set_property("live-picture", Image::default().into())?;
        window.set_property("live-width", 0_i32.into())?;
        window.set_property("live-height", 0_i32.into())?;
        Ok(())
    }

    /// Restore the prior image after a stop or failure.
    ///
    /// # Errors
    /// Returns a source, result, or native view binding error.
    fn restore_live_view(&mut self, window: &ComponentInstance) -> UiResult {
        if let Some(previous) = self.live.as_ref().map(|live| live.previous) {
            self.clear_live_view(window)?;
            self.restore_previous(window, previous)?;
        }
        Ok(())
    }

    /// Use ordinary source and result rendering for a prior selection.
    ///
    /// # Errors
    /// Returns a source, result, or native view binding error.
    fn restore_previous(&mut self, window: &ComponentInstance, previous: PreviousView) -> UiResult {
        match previous {
            PreviousView::Source(index) => self.show_source(window, index, SelectionMode::Single),
            PreviousView::Result(index) => self.show_result(window, index),
            PreviousView::Empty => {
                self.filmstrip.clear_view(window)?;
                clear_image(window)
            }
        }
    }

    /// Consume any real dialog selection or menu action from the platform.
    ///
    /// # Errors
    ///
    /// Returns the actual command or view failure.
    fn consume_desktop_actions(&mut self, window: &ComponentInstance) -> UiResult {
        #[cfg(target_os = "linux")]
        self.finish_menu(window)?;
        self.finish_file_panel(window)
    }

    /// Consume a single GTK menu dismissal outside the native event dispatch.
    ///
    /// # Errors
    ///
    /// Returns errors from the selected command.
    #[cfg(target_os = "linux")]
    fn finish_menu(&mut self, window: &ComponentInstance) -> UiResult {
        let outcome = self
            .menu
            .as_ref()
            .and_then(|ready| ready.borrow_mut().take());
        let Some(outcome) = outcome else {
            return Ok(());
        };
        self.menu = None;
        self.pointer.restore_focus(window);
        match outcome {
            MenuOutcome::Failed(error) => Err(error.into()),
            MenuOutcome::File(action) => dispatch_file_menu(self, window, action),
            MenuOutcome::Source(index, action) => {
                let arguments = [i32::try_from(index)?.into()];
                match action {
                    Some(desktop_menu::SourceAction::Remove) => {
                        remove_sources(self, window, &arguments)
                    }
                    Some(desktop_menu::SourceAction::Reveal) => {
                        reveal_source(self, window, &arguments)
                    }
                    None => Ok(()),
                }
            }
        }
    }

    /// Open a real native file panel without holding a Slint input dispatch.
    ///
    /// # Errors
    ///
    /// Returns a panel already in use or toolkit initialization error.
    fn open_file_panel(
        &mut self,
        window: &ComponentInstance,
        picker: Picker<'static>,
        request: FileRequest,
    ) -> UiResult {
        if self.file_panel.is_some() {
            return Err("A file dialog is already open.".into());
        }
        let selected = Rc::new(RefCell::new(None));
        let ready = Rc::clone(&selected);
        let owner = window.as_weak();
        Timer::single_shot(Duration::ZERO, move || {
            if let Some(window) = owner.upgrade() {
                let completion = Rc::clone(&ready);
                if let Err(error) = panel::open(&window, picker, move |paths| {
                    *completion.borrow_mut() = Some(paths);
                }) {
                    *ready.borrow_mut() = Some(Err(error));
                }
            }
        });
        self.file_panel = Some(FilePanel { request, selected });
        Ok(())
    }

    /// Consume a native selection exactly once and apply the pending workflow.
    ///
    /// # Errors
    ///
    /// Returns the actual selection, import, or export error.
    fn finish_file_panel(&mut self, window: &ComponentInstance) -> UiResult {
        let outcome = self
            .file_panel
            .as_ref()
            .and_then(|dialog| dialog.selected.borrow_mut().take());
        let Some(outcome) = outcome else {
            return Ok(());
        };
        let dialog = self
            .file_panel
            .take()
            .ok_or("File selection lost its request.")?;
        #[cfg(target_os = "linux")]
        self.pointer.restore_focus(window);
        let paths = outcome?;
        let Some(first) = paths.first() else {
            self.pending = None;
            return Ok(());
        };
        match dialog.request {
            FileRequest::OpenFiles => {
                add_sources(self, window, &paths)?;
                remember_inputs(self, window, &paths)
            }
            FileRequest::OpenFolder => import_chosen_folder(self, window, first),
            FileRequest::Save { index, depth } => publish_result(self, index, depth, first),
            FileRequest::Batch(index) => {
                let result = self
                    .results
                    .get_mut(index)
                    .ok_or("The selected result was removed.")?;
                delivery::batch(
                    first,
                    result.image(),
                    result.stack.sources(),
                    result.stack.settings().quality,
                )?;
                result.saved = true;
                Ok(())
            }
            FileRequest::Viewport(image) => {
                export(first, &image, BitDepth::Eight, 95, self.sources.paths())?;
                Ok(())
            }
        }
    }
}

/// Set pixels before publishing the dimensions that make the canvas visible.
///
/// # Errors
///
/// Returns dynamic image and shape binding errors.
fn configure_image(window: &ComponentInstance, preview: &Preview) -> UiResult {
    window.set_property("preview", preview.picture.clone().into())?;
    window.set_property("preview-width", preview.width.into())?;
    window.set_property("preview-height", preview.height.into())?;
    Ok(())
}

/// Display the last worker-confirmed state and its permitted actions.
///
/// # Errors
///
/// Returns dynamic status/button binding errors.
fn render_status(window: &ComponentInstance, snapshot: JobSnapshot) -> UiResult {
    let state = snapshot.state;
    let message = if matches!(state, JobState::Completed | JobState::Failed) {
        "Finalizing stack…".to_owned()
    } else {
        snapshot.progress_label()
    };
    let active = snapshot
        .activity
        .frame
        .map(i32::try_from)
        .transpose()?
        .unwrap_or(-1_i32);
    let group = snapshot
        .activity
        .slab
        .map_or_else(String::new, |[number, total]| {
            format!(" · Group {number} of {total}")
        });
    let count = format!(
        "{} of {} blended{group}",
        snapshot.completed, snapshot.total
    );
    let observed = serde_json::json!({
        "generation": format!("{:?}", snapshot.generation),
        "state": format!("{state:?}"),
        "stage": format!("{:?}", snapshot.stage),
        "completed": snapshot.completed,
        "total": snapshot.total,
        "pause_acknowledged": snapshot.pause_acknowledged.is_some(),
        "cancel_acknowledged": snapshot.cancel_acknowledged.is_some(),
    });
    window.set_property("stack-status", SharedString::from(message).into())?;
    window.set_property("blend-count", SharedString::from(count).into())?;
    window.set_property("frames-blended", i32::try_from(snapshot.completed)?.into())?;
    window.set_property("frames-total", i32::try_from(snapshot.total)?.into())?;
    window.set_property("working-frame", active.into())?;
    window.set_property(
        "stack-details",
        SharedString::from(observed.to_string()).into(),
    )?;
    let controllable = !snapshot.stop_requested && snapshot.stage != Stage::Publish;
    window.set_property(
        "can-pause",
        (state == JobState::Running && controllable).into(),
    )?;
    window.set_property(
        "can-resume",
        (state == JobState::Paused && controllable).into(),
    )?;
    window.set_property(
        "can-cancel",
        (controllable
            && matches!(
                state,
                JobState::Running | JobState::Pausing | JobState::Paused
            ))
        .into(),
    )?;
    Ok(())
}

/// Register native UI actions and import the paths delivered to the executable.
/// Skip folder history for temporary Lightroom renders.
///
/// # Errors
///
/// Returns dynamic binding or shared-worker startup errors.
pub fn configure(
    window: &ComponentInstance,
    paths: &[PathBuf],
    profile: &Path,
    mut options: Options,
    remember_startup: bool,
) -> UiResult<Timer> {
    let previews = Cache::for_runtime(options.prepared_wgpu.as_ref());
    options.preview_depth = true;
    let mut session = Session {
        sources: Sources::default(),
        worker: stack_worker(window, options)?,
        generation: None,
        live: None,
        results: Vec::new(),
        history: RecentFolders::open(profile)?,
        sponsor: sponsor::Prompt::new(profile, sponsor::PROMPT_ID),
        previews,
        filmstrip: Filmstrip::new(window)?,
        source_selection: Selection::new(window)?,
        pending: None,
        file_panel: None,
        #[cfg(target_os = "linux")]
        menu: None,
        #[cfg(target_os = "linux")]
        pointer: panel::PointerHandoff::install(window),
        selected: None,
        retained_bytes: 0,
        wiggle: WiggleFrames::new(window)?,
        orbit: None,
    };
    render_recent(window, &session.history)?;
    if let Err(error) = session.sources.add(paths) {
        show_error(window, &error);
    }
    session.refresh_lists(window)?;
    if !session.sources.paths().is_empty() {
        if let Err(error) = session.show_source(window, 0, SelectionMode::Single) {
            show_error(window, &error.to_string());
        } else if remember_startup {
            remember_inputs(&mut session, window, paths)?;
        }
    }

    let session = Rc::new(RefCell::new(session));
    let actions: &[(&str, Action)] = &[
        ("select-source", select_source),
        ("select-result", select_result),
        ("select-result-view", select_result_view),
        ("import-files", import_files),
        ("import-folder", import_folder),
        ("remove-sources", remove_sources),
        ("remove-selected-sources", remove_selected_sources),
        ("toggle-all-sources", toggle_all_sources),
        ("stack", start),
        ("live-view-action", live_view_action),
        ("pause", pause),
        ("resume", resume),
        ("cancel", cancel),
        ("export-save", save),
        ("export-batch", save_batch),
        ("export-viewport", save_viewport),
        ("crop-result", crop_result),
        ("compare-preview", compare_preview),
        ("close-request", close),
        ("dismiss-sponsor", dismiss_sponsor),
        ("open-sponsor", open_sponsor),
        ("new-request", new),
        ("cancel-transition", cancel_transition),
        ("confirm-transition", confirm_transition),
        ("file-menu", file_menu),
        ("open-recent", open_recent),
        ("clear-recent", clear_recent),
        ("source-menu", source_menu),
        ("reveal-source", reveal_source),
    ];
    for &(name, action) in actions {
        register(window, &session, name, action)?;
    }
    register_stack_updates(window, &session)?;
    register_filmstrip_events(window, &session)?;
    let wiggle_session = Rc::clone(&session);
    let wiggle_window = window.as_weak();
    window.set_callback("render-wiggle", move |_| {
        if let Some(window) = wiggle_window.upgrade()
            && let Ok(mut active) = wiggle_session.try_borrow_mut()
            && let Err(error) = render_wiggle(&mut active, &window)
        {
            if let Some(index) = active.selected {
                let _restored = active.show_result(&window, index);
            }
            show_error(&window, &error.to_string());
        }
        Value::Void
    })?;
    register_window_close(window, &session);
    let timer = Timer::default();
    let weak = window.as_weak();
    timer.start(TimerMode::Repeated, Duration::from_millis(16), move || {
        panel::service_events();
        if let Some(window) = weak.upgrade()
            && let Err(error) = session.borrow_mut().consume_desktop_actions(&window)
        {
            show_error(&window, &error.to_string());
        }
    });
    Ok(timer)
}

/// Wake the Slint owner only when the worker has fresh state or pixels.
///
/// # Errors
/// Returns a thread startup error.
fn stack_worker(window: &ComponentInstance, options: Options) -> Result<StackWorker, String> {
    let weak = window.as_weak();
    StackWorker::with_updates(options, move || {
        drop(weak.upgrade_in_event_loop(|window| {
            if let Err(error) = window.invoke("stack-updated", &[]) {
                show_error(&window, &error.to_string());
            }
        }));
    })
}

/// Keep stack delivery independent of native menu and panel outcomes.
///
/// # Errors
/// Returns an invalid callback binding.
fn register_stack_updates(window: &ComponentInstance, session: &Rc<RefCell<Session>>) -> UiResult {
    let weak = window.as_weak();
    let session = Rc::clone(session);
    window.set_callback("stack-updated", move |_| {
        if let Some(window) = weak.upgrade()
            && let Err(error) = session.borrow_mut().stack_updated(&window)
        {
            show_error(&window, &error.to_string());
        }
        Value::Void
    })?;
    Ok(())
}

/// Route system window closes through the same dismissal and unsaved-work checks.
fn register_window_close(window: &ComponentInstance, session: &Rc<RefCell<Session>>) {
    let session = Rc::clone(session);
    let weak = window.as_weak();
    window.window().on_close_requested(move || {
        if let Some(window) = weak.upgrade()
            && let Err(error) = close(&mut session.borrow_mut(), &window, &[])
        {
            show_error(&window, &error.to_string());
        }
        CloseRequestResponse::KeepWindowShown
    });
}

/// Send actual native actions into the active workspace.
///
/// # Errors
///
/// Returns an invalid callback name or signature.
fn register(
    window: &ComponentInstance,
    session: &Rc<RefCell<Session>>,
    name: &str,
    action: Action,
) -> UiResult {
    let weak = window.as_weak();
    let session = Rc::clone(session);
    window.set_callback(name, move |arguments| {
        if let Some(window) = weak.upgrade() {
            let mut session = session.borrow_mut();
            let result = session
                .consume_desktop_actions(&window)
                .and_then(|()| action(&mut session, &window, arguments));
            if let Err(error) = result {
                show_error(&window, &error.to_string());
            }
        }
        Value::Void
    })?;
    Ok(())
}

/// Translate viewport and pointer changes into background requests.
/// # Errors
/// Returns an invalid callback name or signature.
fn register_filmstrip_events(
    window: &ComponentInstance,
    session: &Rc<RefCell<Session>>,
) -> UiResult {
    let weak = window.as_weak();
    let scroll_session = Rc::clone(session);
    window.set_callback("thumbnail-range", move |args| {
        if let Some(window) = weak.upgrade()
            // Updating the source model can also change the viewport synchronously.
            && let Ok(mut active) = scroll_session.try_borrow_mut()
            && let Err(error) = request_thumbnail_band(&mut active, args)
        {
            show_error(&window, &error.to_string());
        }
        Value::Void
    })?;
    let weak = window.as_weak();
    let session = Rc::clone(session);
    window.set_callback("hover-source", move |args| {
        if let [Value::Number(index)] = args
            && let Some(window) = weak.upgrade()
            && let Ok(active) = session.try_borrow()
            && active.live.is_none()
            && let Err(error) = i32::try_from(Value::Number(*index))
                .map_err(|_| "Invalid hover position.".into())
                .and_then(|index| active.filmstrip.hover(&window, index))
        {
            show_error(&window, &error.to_string());
        }
        Value::Void
    })?;
    Ok(())
}

/// Resolve viewport coordinates supplied by the filmstrip component.
/// # Errors
/// Returns an invalid coordinate or worker synchronization error.
fn request_thumbnail_band(session: &mut Session, args: &[Value]) -> UiResult {
    let start = ordinal(args.first())?;
    let count = ordinal(args.get(1))?;
    session.filmstrip.request(start, count)?;
    Ok(())
}

/// Only an actual current source ordinal can change the view.
///
/// # Errors
///
/// Returns invalid input, worker coordination, or view errors.
fn select_source(session: &mut Session, window: &ComponentInstance, args: &[Value]) -> UiResult {
    let [index, Value::Bool(shift), Value::Bool(toggle)] = args else {
        return Err("Invalid source activation.".into());
    };
    let mode = match (shift, toggle) {
        (true, _) => SelectionMode::Range { additive: *toggle },
        (false, true) => SelectionMode::Toggle,
        (false, false) => SelectionMode::Single,
    };
    let index = ordinal(Some(index))?;
    session.show_source(window, index, mode)?;
    if let Some(live) = &mut session.live {
        live.set_mode(window, WatchMode::Inspect)?;
        let path = session
            .sources
            .paths()
            .get(index)
            .ok_or("Source no longer exists.")?;
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy();
        window.set_property(
            "live-caption",
            SharedString::from(format!("Pinned · {name}")).into(),
        )?;
    }
    Ok(())
}

/// Only an actual retained result ordinal can change the view.
///
/// # Errors
///
/// Returns invalid index or view errors.
fn select_result(session: &mut Session, window: &ComponentInstance, args: &[Value]) -> UiResult {
    let index = ordinal(args.first())?;
    session.show_result(window, index)?;
    if session.generation.is_none() {
        session.clear_live_view(window)?;
    } else if let Some(live) = &mut session.live {
        live.set_mode(window, WatchMode::Inspect)?;
        window.set_property(
            "live-caption",
            SharedString::from("Viewing retained result").into(),
        )?;
    }
    Ok(())
}

/// Import paths selected with the native image picker.
///
/// # Errors
///
/// Returns native panel, source validation, or decode errors.
fn import_files(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    session.open_file_panel(window, Picker::Files, FileRequest::OpenFiles)
}

/// Open a native directory picker for source imports.
///
/// # Errors
///
/// Returns native chooser errors.
fn import_folder(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    session.open_file_panel(window, Picker::Folder, FileRequest::OpenFolder)
}

/// Import the supported files after the user confirms a real directory.
///
/// # Errors
///
/// Returns a folder walk, source import, or history error.
fn import_chosen_folder(
    session: &mut Session,
    window: &ComponentInstance,
    folder: &Path,
) -> UiResult {
    let files = folder_files(folder)?;
    if !files.is_empty() {
        add_sources(session, window, &files)?;
        session.history.remember(folder)?;
        render_recent(window, &session.history)?;
    }
    Ok(())
}

/// Apply a real source addition, then make the accepted set visible.
///
/// # Errors
///
/// Returns path validation, decoding, or display-binding errors.
fn add_sources(session: &mut Session, window: &ComponentInstance, files: &[PathBuf]) -> UiResult {
    if files.is_empty() {
        return Ok(());
    }
    session.sources.add(files)?;
    session.refresh_lists(window)?;
    session.show_source(window, 0, SelectionMode::Single)?;
    show_error(window, "");
    Ok(())
}

/// Remove the specific source targeted by its context command.
///
/// # Errors
///
/// Returns display-binding errors.
fn remove_sources(session: &mut Session, window: &ComponentInstance, args: &[Value]) -> UiResult {
    session.sources.remove(ordinal(args.first())?)?;
    after_source_removal(session, window)
}

/// Remove exactly the frames in the shared selection.
/// # Errors
/// Returns a stale selection or preview binding error.
fn remove_selected_sources(
    session: &mut Session,
    window: &ComponentInstance,
    _: &[Value],
) -> UiResult {
    let indices = session.source_selection.indices();
    if indices.is_empty() {
        return Ok(());
    }
    session.sources.remove_selected(indices)?;
    after_source_removal(session, window)
}

/// Toggle all sources without changing the viewed frame.
/// # Errors
/// Returns a selection count or workspace binding error.
fn toggle_all_sources(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    session.source_selection.toggle_all(window)
}

/// Rebind shifted ordinals and show the first remaining source, if any.
/// # Errors
/// Returns a decoder coordination or workspace binding error.
fn after_source_removal(session: &mut Session, window: &ComponentInstance) -> UiResult {
    session.refresh_lists(window)?;
    if session.sources.paths().is_empty() {
        session.selected = None;
        clear_image(window)?;
    } else {
        session.show_source(window, 0, SelectionMode::Single)?;
    }
    Ok(())
}

/// Capture a validated snapshot of the current native processing controls.
///
/// # Errors
///
/// Returns invalid fields and explicitly unrecognized default device settings.
pub(super) fn settings(window: &ComponentInstance) -> UiResult<JobSettings> {
    let methods = [
        Method::Laplacian,
        Method::Hybrid,
        Method::WeightedAverage,
        Method::DepthMap,
        Method::ExposureFusion,
        Method::Parfait,
    ];
    let alignments = [
        AlignmentMode::Off,
        AlignmentMode::Translation,
        AlignmentMode::Euclidean,
        AlignmentMode::Similarity,
        AlignmentMode::Affine,
        AlignmentMode::Breathing,
    ];
    let method = *methods
        .get(ordinal(Some(&window.get_property("method-index")?))?)
        .ok_or("Invalid stacking method.")?;
    let alignment = *alignments
        .get(ordinal(Some(&window.get_property("alignment-index")?))?)
        .ok_or("Invalid alignment mode.")?;
    let device = match value::<i32>(window, "device-index")? {
        0_i32 => std::env::var("PANCAKE_DEFAULT_DEVICE")
            .ok()
            .map_or(Ok(DevicePreference::Auto), |name| name.parse())?,
        1_i32 => DevicePreference::Cpu,
        2_i32 => DevicePreference::Auto,
        _ => return Err("Invalid processing device preference.".into()),
    };
    Ok(JobSettings {
        method,
        alignment,
        kernel_size: value::<SharedString>(window, "kernel-size")?.parse()?,
        pyramid_levels: value::<SharedString>(window, "pyramid-levels")?.parse()?,
        scale_factor: value::<SharedString>(window, "scale-factor")?.parse()?,
        auto_crop: value(window, "crop-enabled")?,
        device,
        ..JobSettings::default()
    })
}

/// Read and validate one typed public view property.
///
/// # Errors
///
/// Returns undeclared-property and mismatched-value errors.
fn value<T: TryFrom<Value>>(window: &ComponentInstance, key: &str) -> UiResult<T> {
    T::try_from(window.get_property(key)?).map_err(|_| format!("Invalid value for {key}.").into())
}

/// Confirm a toolkit integer communicated through a dynamic callback.
///
/// # Errors
///
/// Returns missing, mistyped or negative index diagnostics.
fn ordinal(argument: Option<&Value>) -> UiResult<usize> {
    let argument = argument.cloned().ok_or("Missing selection index.")?;
    let ordinal = i32::try_from(argument).map_err(|_| "Selection must be an integer.")?;
    Ok(usize::try_from(ordinal)?)
}

/// Submit the same validated immutable stack performed by the headless CLI.
///
/// # Errors
///
/// Returns stack settings, inputs or worker errors.
fn start(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    let config = JobConfig::new(session.sources.paths(), None, settings(window)?)?;
    if let Some(finished) = session.live.as_ref().and_then(|live| live.finished) {
        session.clear_live_view(window)?;
        session.show_result(window, finished)?;
    }
    let previous = session.previous_view(window)?;
    session.generation = Some(session.worker.start(config)?);
    let mut live = LiveView {
        mode: WatchMode::Follow,
        previous,
        latest: None,
        shown: None,
        finished: None,
    };
    live.set_mode(window, WatchMode::Follow)?;
    session.live = Some(live);
    session.filmstrip.hover(window, -1)?;
    window.set_property("compare", false.into())?;
    window.set_property(
        "live-caption",
        SharedString::from("Waiting for first preview").into(),
    )?;
    if let Some(snapshot) = session.worker.snapshot()? {
        render_status(window, snapshot)?;
    }
    show_error(window, "");
    window.set_property("running", true.into())?;
    Ok(())
}

/// Freeze the displayed image or catch up to the latest available result.
///
/// # Errors
/// Returns a source, result, or native view binding error.
fn live_view_action(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    let Some(live) = &mut session.live else {
        return Ok(());
    };
    if let Some(result) = live.finished {
        session.clear_live_view(window)?;
        return session.show_result(window, result);
    }
    if live.mode == WatchMode::Follow {
        if let Some(shown) = live.shown.clone() {
            live.set_mode(window, WatchMode::Hold)?;
            window.set_property(
                "live-caption",
                SharedString::from(format!("Held · {shown}")).into(),
            )?;
        }
    } else {
        live.set_mode(window, WatchMode::Follow)?;
        if live.latest.is_some() {
            live.show_latest(window)?;
        } else {
            window.set_property(
                "live-caption",
                SharedString::from("Waiting for first preview").into(),
            )?;
            let previous = live.previous;
            session.restore_previous(window, previous)?;
        }
    }
    Ok(())
}

/// Request a pause on the real generation without predicting acknowledgement.
///
/// # Errors
///
/// Returns control synchronization errors.
fn pause(session: &mut Session, _: &ComponentInstance, _: &[Value]) -> UiResult {
    if let Some(generation) = session.generation {
        let _accepted = session.worker.pause(generation)?;
    }
    Ok(())
}

/// Resume only the currently retained worker generation.
///
/// # Errors
///
/// Returns control synchronization errors.
fn resume(session: &mut Session, _: &ComponentInstance, _: &[Value]) -> UiResult {
    if let Some(generation) = session.generation {
        let _accepted = session.worker.resume(generation)?;
    }
    Ok(())
}

/// Request cancellation and leave status to real worker observation.
///
/// # Errors
///
/// Returns control synchronization errors.
fn cancel(session: &mut Session, _: &ComponentInstance, _: &[Value]) -> UiResult {
    if let Some(generation) = session.generation {
        let _accepted = session.worker.cancel(generation)?;
    }
    Ok(())
}

/// Encode full-precision pixels using the shared atomic exporter.
///
/// # Errors
///
/// Returns invalid format or a native panel and publication error.
fn save(session: &mut Session, window: &ComponentInstance, args: &[Value]) -> UiResult {
    let formats = ["pancake.png", "pancake.jpg", "pancake.tif", "pancake.exr"];
    let name = formats
        .get(ordinal(args.first())?)
        .copied()
        .ok_or("Invalid export format.")?;
    let depth = if ordinal(args.get(1))? == 0 {
        BitDepth::Eight
    } else {
        BitDepth::Sixteen
    };
    let index = session.selected.ok_or("No computed result is selected.")?;
    session.open_file_panel(
        window,
        Picker::Save(name),
        FileRequest::Save { index, depth },
    )
}

/// Complete a former export request after a path is actually confirmed.
///
/// # Errors
///
/// Returns a missing retained result, encode, or publication error.
fn publish_result(
    session: &mut Session,
    index: usize,
    depth: BitDepth,
    destination: &Path,
) -> UiResult {
    let result = session
        .results
        .get_mut(index)
        .ok_or("The selected result was removed.")?;
    export(
        destination,
        result.image(),
        depth,
        result.stack.settings().quality,
        result.stack.sources(),
    )?;
    result.saved = true;
    if matches!(session.pending, Some(Transition::Close))
        && session.results.iter().all(|result| result.saved)
    {
        slint::quit_event_loop()?;
    }
    session.pending = None;
    Ok(())
}

/// Request a destination for all batch integer formats.
///
/// # Errors
///
/// Returns native chooser or result selection errors.
fn save_batch(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    let index = session.selected.ok_or("No computed result is selected.")?;
    session.open_file_panel(window, Picker::Folder, FileRequest::Batch(index))
}

/// Capture the live viewport before a native panel covers the canvas.
///
/// # Errors
///
/// Returns native selection or renderer snapshot errors.
fn save_viewport(session: &mut Session, window: &ComponentInstance, args: &[Value]) -> UiResult {
    window.set_property("capturing-view", true.into())?;
    let visible = delivery::viewport(window, args);
    window.set_property("capturing-view", false.into())?;
    let visible = Box::new(visible?);
    session.open_file_panel(
        window,
        Picker::Save("Viewport.png"),
        FileRequest::Viewport(visible),
    )
}

/// Retain an exact cropped subset without discarding the original result.
///
/// # Errors
///
/// Returns shared crop, retention limit, or display errors.
fn crop_result(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    let index = session.selected.ok_or("No computed result is selected.")?;
    let result = session
        .results
        .get_mut(index)
        .ok_or("The selected result was removed.")?;
    if result.can_crop()
        && let (Some(bounds), Some(image)) =
            (result.stack.safe_crop(), result.stack.manually_cropped()?)
    {
        let retained = session
            .retained_bytes
            .checked_add(size_of_val(image.samples()))
            .ok_or("Retained crop size overflowed.")?;
        if retained > 2_147_483_648 {
            return Err("The cropped result would exceed the workspace's 2 GiB limit.".into());
        }
        result.manual = Some((bounds, Arc::new(image)));
        result.saved = false;
        session.retained_bytes = retained;
        session.show_result(window, index)?;
    }
    Ok(())
}

/// Load the real comparison source and only then turn on split presentation.
///
/// # Errors
///
/// Returns unavailable sources, preview generation, or dynamic binding errors.
fn compare_preview(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    let index = session.selected.ok_or("No result is selected.")?;
    let result = session.results.get(index).ok_or("No result is selected.")?;
    let source = result
        .stack
        .sources()
        .first()
        .ok_or("No comparison source is available.")?;
    let comparison = session
        .previews
        .get(ImageKey::source(source)?, || Preview::new(&decode(source)?))?;
    if value::<i32>(window, "result-view")? != 0_i32 {
        session.show_result(window, index)?;
    }
    window.set_property("comparison-preview", comparison.picture.into())?;
    window.set_property("compare", true.into())?;
    Ok(())
}

/// Display a diagnostic layer from the selected result's current crop.
///
/// # Errors
///
/// Returns an unavailable result, invalid mode, or display conversion error.
fn select_result_view(
    session: &mut Session,
    window: &ComponentInstance,
    args: &[Value],
) -> UiResult {
    let mode = ordinal(args.first())?;
    let index = session.selected.ok_or("No result is selected.")?;
    if mode == 0 {
        return session.show_result(window, index);
    }
    if mode > 2 {
        return Err("Unknown result view.".into());
    }
    let mode_value = i32::try_from(mode)?;
    if value::<i32>(window, "result-view")? == mode_value {
        return Ok(());
    }
    let result = session
        .results
        .get(index)
        .ok_or("Result no longer exists.")?;
    let depth = result
        .stack
        .depth()
        .ok_or("No depth estimate is available.")?;
    if mode == 1 {
        session.wiggle.reset();
        session.orbit = None;
        let (size, pixels) = depth.preview(result.bounds())?;
        window.set_property("preview", effect_image(size, &pixels)?.into())?;
    } else {
        session.show_result(window, index)?;
        render_wiggle(session, window)?;
    }
    window.set_property("result-view", mode_value.into())?;
    Ok(())
}

/// Request the next frame on Slint's presentation cadence.
///
/// # Errors
///
/// Returns an invalid control value or a disconnected worker error.
fn render_wiggle(session: &mut Session, window: &ComponentInstance) -> UiResult {
    if session.wiggle.busy() {
        return Ok(());
    }
    let Some(result) = session
        .selected
        .and_then(|index| session.results.get(index))
    else {
        return Ok(());
    };
    let speed: f32 = value(window, "wiggle-speed")?;
    let magnitude: f32 = value(window, "wiggle-magnitude")?;
    let pivot: f32 = value(window, "wiggle-pivot")?;
    let now = Instant::now();
    let turn = session.orbit.map_or(0.0, |(previous, turn)| {
        let elapsed = now
            .saturating_duration_since(previous)
            .as_secs_f32()
            .min(0.2);
        elapsed.mul_add(speed, turn).fract()
    });
    let view = Wiggle::new(turn, magnitude / 100.0, pivot / 100.0)?;
    session
        .wiggle
        .request(Arc::clone(&result.stack), result.manual.clone(), view)?;
    session.orbit = Some((now, turn));
    Ok(())
}

/// Request a normal close or present a prompt for unsaved work.
///
/// # Errors
///
/// Returns a transition or platform shutdown error.
fn close(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    dismiss_sponsor(session, window, &[])?;
    transition(session, window, Transition::Close)
}

/// Apply the opt-out before dismissing the request by any desktop action.
/// # Errors
/// Returns binding or persistence errors.
fn dismiss_sponsor(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    session.sponsor.dismiss(window)
}

/// Dismiss the request and open GitHub Sponsors after an explicit click.
/// # Errors
/// Returns dismissal or browser launch errors.
fn open_sponsor(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    dismiss_sponsor(session, window, &[])?;
    sponsor::open_page()?;
    Ok(())
}

/// Request an empty workspace through the same confirmation boundary.
///
/// # Errors
///
/// Returns native binding or workspace transition errors.
fn new(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    transition(session, window, Transition::New)
}

/// Undo a pending prompt without changing the current workspace.
///
/// # Errors
///
/// Returns dynamic binding errors.
fn cancel_transition(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    session.pending = None;
    set_prompt(window, "")
}

/// Commit a transition explicitly acknowledged by the user.
///
/// # Errors
///
/// Returns actual workspace cleanup, import or shutdown errors.
fn confirm_transition(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    if let Some(action) = session.pending.take() {
        set_prompt(window, "")?;
        apply_transition(session, window, action)?;
    }
    Ok(())
}

/// Ask before changing unsaved work or replacing an existing source set.
///
/// # Errors
///
/// Returns active-job, view state or transition errors.
fn transition(session: &mut Session, window: &ComponentInstance, action: Transition) -> UiResult {
    if session.generation.is_some() {
        if matches!(action, Transition::Close) {
            return slint::quit_event_loop().map_err(Into::into);
        }
        return Err("Wait for the running stack to finish or stop it first.".into());
    }
    let unsaved = session.results.iter().any(|result| !result.saved);
    let prompt = match action {
        Transition::New if unsaved => Some("new"),
        Transition::Close if unsaved => Some("close"),
        Transition::Replace(_) if unsaved || !session.sources.paths().is_empty() => Some("replace"),
        _ => None,
    };
    if let Some(prompt) = prompt {
        session.pending = Some(action);
        set_prompt(window, prompt)
    } else {
        apply_transition(session, window, action)
    }
}

/// Expose the actual prompt after a user-initiated transition.
///
/// # Errors
///
/// Returns a dynamic view binding error.
fn set_prompt(window: &ComponentInstance, prompt: &str) -> UiResult {
    window.set_property("prompt", SharedString::from(prompt).into())?;
    Ok(())
}

/// Apply an accepted workspace transition and clear only replaced workspace state.
///
/// # Errors
///
/// Returns native view, directory enumeration or shutdown errors.
fn apply_transition(
    session: &mut Session,
    window: &ComponentInstance,
    action: Transition,
) -> UiResult {
    if matches!(action, Transition::Close) {
        slint::quit_event_loop()?;
        return Ok(());
    }
    let mut new_sources = Sources::default();
    if let Transition::Replace(folder) = action {
        let files = folder_files(&folder)?;
        if files.is_empty() {
            return Err("The recent folder has no supported images.".into());
        }
        new_sources.add(&files)?;
        session.history.remember(&folder)?;
    }
    session.filmstrip.reset(window)?;
    session.source_selection.reset(window, 0)?;
    session.sources = new_sources;
    session.selected = None;
    session.results.clear();
    session.clear_live_view(window)?;
    session.previews.clear();
    session.retained_bytes = 0;
    session.reset_result_view(window, false)?;
    clear_image(window)?;
    session.refresh_lists(window)?;
    render_recent(window, &session.history)?;
    if !session.sources.paths().is_empty() {
        session.show_source(window, 0, SelectionMode::Single)?;
    }
    Ok(())
}

/// Reset presentation to the actual empty source/selection state.
///
/// # Errors
///
/// Returns dynamic view binding errors.
fn clear_image(window: &ComponentInstance) -> UiResult {
    window.set_property("preview", Image::default().into())?;
    window.set_property("comparison-preview", Image::default().into())?;
    window.set_property("preview-width", 0_i32.into())?;
    window.set_property("preview-height", 0_i32.into())?;
    window.set_property("selected-source", (-1_i32).into())?;
    window.set_property("selected-result", (-1_i32).into())?;
    window.set_property("result-can-crop", false.into())?;
    window.set_property("result-cropped", false.into())?;
    window.set_property("compare", false.into())?;
    Ok(())
}

/// Stable semantic method identifier for the currently shown result.
const fn method_id(method: Method) -> &'static str {
    match method {
        Method::Laplacian => "laplacian",
        Method::Hybrid => "hybrid",
        Method::Parfait => "parfait",
        Method::WeightedAverage => "weighted_average",
        Method::DepthMap => "depth_map",
        Method::ExposureFusion => "exposure_fusion",
    }
}

/// Localized display label for a method in the retained result gallery.
const fn method_label(method: Method) -> &'static str {
    match method {
        Method::Laplacian => "Laplacian",
        Method::Hybrid => "Hybrid",
        Method::Parfait => "Parfait",
        Method::WeightedAverage => "Weighted average",
        Method::DepthMap => "Depth map",
        Method::ExposureFusion => "Exposure fusion",
    }
}

/// Publish names derived from the committed folder history.
///
/// # Errors
///
/// Returns a dynamic binding error.
fn render_recent(window: &ComponentInstance, history: &RecentFolders) -> UiResult {
    let names = history
        .entries()
        .iter()
        .map(|path| {
            SharedString::from(
                path.file_name()
                    .map_or_else(|| path.as_os_str(), |name| name)
                    .to_string_lossy()
                    .as_ref(),
            )
        })
        .collect::<Vec<_>>();
    window.set_property("recent-folders", ModelRc::new(VecModel::from(names)).into())?;
    Ok(())
}

/// Add real imported directories to this profile's recent history.
///
/// # Errors
///
/// Returns native state, file access or history persistence errors.
fn remember_inputs(
    session: &mut Session,
    window: &ComponentInstance,
    paths: &[PathBuf],
) -> UiResult {
    let current: std::collections::BTreeSet<_> = paths
        .iter()
        .filter_map(|path| path.canonicalize().ok())
        .filter_map(|path| path.parent().map(Path::to_path_buf))
        .collect();
    for folder in current {
        session.history.remember(&folder)?;
    }
    render_recent(window, &session.history)
}

/// Open the Linux native File menu with actual recent entries.
///
/// # Errors
///
/// Returns native menu, transition, or import errors.
#[cfg(target_os = "linux")]
fn file_menu(session: &mut Session, _: &ComponentInstance, _: &[Value]) -> UiResult {
    if session.menu.is_some() {
        return Err("A native menu is already open.".into());
    }
    let selection = Rc::new(RefCell::new(None));
    let ready = Rc::clone(&selection);
    let recent = session.history.entries().to_vec();
    Timer::single_shot(Duration::ZERO, move || {
        let completion = Rc::clone(&ready);
        if let Err(error) = desktop_menu::open_file(&recent, move |action| {
            *completion.borrow_mut() = Some(MenuOutcome::File(action));
        }) {
            *ready.borrow_mut() = Some(MenuOutcome::Failed(error));
        }
    });
    session.menu = Some(selection);
    Ok(())
}

/// Execute the confirmed desktop File command.
///
/// # Errors
///
/// Returns transition or import preparation errors.
#[cfg(target_os = "linux")]
fn dispatch_file_menu(
    session: &mut Session,
    window: &ComponentInstance,
    choice: Option<desktop_menu::FileAction>,
) -> UiResult {
    use desktop_menu::FileAction;
    match choice {
        Some(FileAction::OpenFiles) => import_files(session, window, &[]),
        Some(FileAction::OpenFolder) => import_folder(session, window, &[]),
        Some(FileAction::OpenRecent(path)) => {
            transition(session, window, Transition::Replace(path))
        }
        Some(FileAction::ClearRecent) => clear_recent(session, window, &[]),
        Some(FileAction::Close) => close(session, window, &[]),
        None => Ok(()),
    }
}

/// Open the in-window menu when a native `MenuBar` is unavailable.
///
/// # Errors
///
/// Returns a dynamic view binding error.
#[cfg(not(target_os = "linux"))]
fn file_menu(_: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    window.set_property("file-open", true.into())?;
    Ok(())
}

/// Read the selected real recent directory before requesting replacement.
///
/// # Errors
///
/// Returns invalid index or replacement errors.
fn open_recent(session: &mut Session, window: &ComponentInstance, args: &[Value]) -> UiResult {
    let path = session
        .history
        .entries()
        .get(ordinal(args.first())?)
        .cloned()
        .ok_or("The recent folder was removed.")?;
    transition(session, window, Transition::Replace(path))
}

/// Reset only the active profile's real folder history.
///
/// # Errors
///
/// Returns persistence or view errors.
fn clear_recent(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    session.history.clear()?;
    render_recent(window, &session.history)
}

/// Use the desktop context menu for an actual source row.
///
/// # Errors
///
/// Returns GTK, file operation or selection errors.
#[cfg(target_os = "linux")]
fn source_menu(session: &mut Session, _: &ComponentInstance, args: &[Value]) -> UiResult {
    if session.menu.is_some() {
        return Err("A native menu is already open.".into());
    }
    let index = ordinal(args.first())?;
    let selection = Rc::new(RefCell::new(None));
    let ready = Rc::clone(&selection);
    Timer::single_shot(Duration::ZERO, move || {
        let completion = Rc::clone(&ready);
        if let Err(error) = desktop_menu::open_source(move |action| {
            *completion.borrow_mut() = Some(MenuOutcome::Source(index, action));
        }) {
            *ready.borrow_mut() = Some(MenuOutcome::Failed(error));
        }
    });
    session.menu = Some(selection);
    Ok(())
}

/// Present the selected row's native context actions.
///
/// # Errors
///
/// Returns dynamic view or index-format errors.
#[cfg(not(target_os = "linux"))]
fn source_menu(_: &mut Session, window: &ComponentInstance, args: &[Value]) -> UiResult {
    window.set_property(
        "context-index",
        i32::try_from(ordinal(args.first())?)?.into(),
    )?;
    Ok(())
}

/// Reveal the actual source by handing it to the platform file manager.
///
/// # Errors
///
/// Returns stale selection or native file manager errors.
fn reveal_source(session: &mut Session, _: &ComponentInstance, args: &[Value]) -> UiResult {
    let path = session
        .sources
        .paths()
        .get(ordinal(args.first())?)
        .ok_or("Source no longer exists.")?;
    desktop_menu::reveal(path)?;
    Ok(())
}
