//! Shared-job execution and native source and result presentation.

use std::cell::RefCell;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pancake::config::{DevicePreference, JobConfig, JobSettings};
use pancake::job::{
    Generation, JobError, JobSnapshot, JobState, Options, StackResult, StackWorker,
};
use pancake::preview::viewport_size;
use pancake::result_view::Wiggle;
use pancake_ui::confirmation;
use pancake_workspace::alignment_review::{self, Review, Source as ReviewSource};
use pancake_workspace::live::{Frame, LiveView, Navigation, PreviousView};
use pancake_workspace::presentation::{
    self as view, Geometry, UiResult, clear_image, ordinal, value,
};
use pancake_workspace::selection::Selection;
use slint::{CloseRequestResponse, ComponentHandle, Image, SharedString, Timer, Weak};
use slint_interpreter::{ComponentInstance, Value};

use super::filmstrip::Filmstrip;
use super::history::RecentFolders;
use super::panel::{self, Picker};
use super::preview::{Cache, ImageKey, Preview, covers, effect_image};
use super::show_error;
use super::sources::{Sources, folder_files};
use super::wiggle::WiggleFrames;
use super::{contract, desktop_menu, sponsor};

mod delivery;
mod projects;
mod proof;
mod retouch;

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
    /// Visible ordinals of this generation's included captures.
    processing_indices: Vec<usize>,
    /// Exact report behind the optional alignment comparison.
    review: Option<Review<PathBuf>>,
    /// Exact request retained for a recoverable accelerator startup failure.
    cpu_retry: Option<JobConfig>,
    /// Live presentation can remain pinned after the numerical job finishes.
    live: Option<LiveView>,
    /// Full-precision result ownership independent of any rendered preview.
    results: Vec<Retained>,
    /// Durable tab and queue state, independent of display rasters.
    projects: projects::State,
    /// Transient proof and comparison jobs with immutable results.
    proof: proof::State,
    /// Native Retouch controller and its background pixel owner.
    retouch: retouch::Jobs,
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
    /// Per-result delivery workflow and background publication.
    delivery: delivery::State,
    /// One native file panel and state captured by its invoking action.
    file_panel: Option<FilePanel>,
    /// Real GTK popup awaiting dismissal or a selected command.
    #[cfg(target_os = "linux")]
    menu: Option<Arc<Mutex<Option<MenuOutcome>>>>,
    /// Position handoff between Winit and native GTK on Linux.
    #[cfg(target_os = "linux")]
    pointer: panel::PointerHandoff,
    /// Active result ordinal when the viewer displays a result.
    selected: Option<usize>,
    /// One currently displayed full-resolution result shared with pixel readers.
    resident_result: Option<Arc<StackResult>>,
    /// Background renderer for the selected full-resolution result.
    wiggle: WiggleFrames,
    /// Previous render time and phase in turns for the live wiggle.
    orbit: Option<(Instant, f32)>,
}

/// Immutable stack result and its export state.
#[derive(Debug)]
struct Retained {
    /// Cache handle for the original complete computation.
    stack: projects::Cached,
    /// Saved variant ordinal in the active tab.
    variant: usize,
    /// Last confirmed delivery of each generated artifact.
    receipts: delivery::Receipts,
}

/// User-reversible workspace transition.
#[derive(Debug)]
enum Transition {
    /// Discard the current workspace and begin from empty.
    New,
    /// Close the application window.
    Close,
    /// Close the selected tab, then return to a different project if specified.
    CloseProject(Option<u32>),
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
    selected: Arc<Mutex<Option<FileSelection>>>,
}

/// Continuation for a real file selection before any workspace mutation.
#[derive(Debug)]
enum FileRequest {
    /// Import or publish a file in the Retouch workspace.
    Retouch {
        /// File operation captured when the panel opened.
        operation: retouch::Operation,
        /// Target document at the time of the file command.
        document: Option<usize>,
    },
    /// Import accepted source images.
    OpenFiles,
    /// Import accepted folder contents.
    OpenFolder,
    /// Import a parent folder into separate bracket tabs.
    ImportBrackets,
    /// Write the exact current recipe to this location.
    SaveProject,
    /// Relink sources from a confirmed folder.
    RelinkProject,
    /// Replace missing originals in one frozen batch submission.
    RelinkBatch(u32),
    /// Set the destination of the current export sheet.
    ExportFolder,
    /// Restore the processing settings saved beside the current originals.
    OpenRecipe,
    /// Write a portable stack recipe.
    SaveRecipe,
}

/// A native popup result associated with the actual selection context.
#[cfg(target_os = "linux")]
#[derive(Debug)]
enum MenuOutcome {
    /// Task selected for one real source row.
    Source(usize, Option<desktop_menu::SourceAction>),
    /// Native toolkit failed to create the requested popup.
    Failed(String),
}

impl Session {
    /// Collect results whose fused image still needs a confirmed export.
    fn unsaved_indices(&self) -> Vec<usize> {
        self.results
            .iter()
            .enumerate()
            .filter_map(|(index, result)| (!result.receipts.has_image()).then_some(index))
            .collect()
    }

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
        let contract = contract::load()?;
        let results = self
            .results
            .iter()
            .enumerate()
            .map(|(index, result)| {
                contract
                    .method(result.stack.settings().method)
                    .map(|choice| {
                        SharedString::from(pancake_workspace::delivery::result_label(
                            &choice.label,
                            index,
                        ))
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;
        if self
            .filmstrip
            .update_sources(window, self.sources.paths())?
        {
            view::clear_stack_recipe(window)?;
            self.source_selection.reset(window, names.len())?;
            view::source_membership(window, self.sources.membership())?;
            if self.generation.is_none() && self.cpu_retry.take().is_some() {
                projects::clear_work(self);
            }
            window.set_property("retry-cpu-available", false.into())?;
        }
        view::names(window, "frames", names)?;
        view::names(window, "results", results)?;
        view::names(
            window,
            "frame-identities",
            self.sources
                .identities()
                .map(|id| id.to_string().into())
                .collect(),
        )?;
        view::names(
            window,
            "result-identities",
            self.results
                .iter()
                .map(|result| result.stack.identity().into())
                .collect(),
        )?;
        delivery::refresh_receipts(self, window)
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
        shift: bool,
        toggle: bool,
    ) -> UiResult {
        self.filmstrip.focus(window, index)?;
        self.source_selection
            .activate(window, index, shift, toggle)?;
        self.show_focused_source(window)
    }

    /// Switch to the focused source without changing the selection for the next stack.
    /// # Errors
    /// Returns a viewer binding error.
    fn show_focused_source(&mut self, window: &ComponentInstance) -> UiResult {
        self.clear_effect();
        view::original(window)?;
        self.selected = None;
        Ok(())
    }

    /// Reveal the first capture when a source catalog is installed.
    /// # Errors
    /// Returns a preview request or dynamic binding error.
    fn show_first_source(&mut self, window: &ComponentInstance) -> UiResult {
        self.show_source(window, 0, false, false)?;
        let _revealed = window.invoke("reveal-selected-source", &[])?;
        self.filmstrip.request(window)
    }

    /// Present an immutable computed result at its true first-frame position.
    ///
    /// # Errors
    ///
    /// Returns missing result, geometry, or dynamic binding errors.
    fn show_result(&mut self, window: &ComponentInstance, index: usize) -> UiResult {
        window.set_property("review-open", false.into())?;
        self.show_stacked_preview(window, index)?;
        self.filmstrip.clear_view(window)?;
        self.clear_effect();
        let result = self.results.get(index).ok_or("Result no longer exists.")?;
        let canvas = result.stack.canvas();
        let crop = result.stack.crop();
        let method = &contract::load()?
            .method(result.stack.settings().method)?
            .label;
        let geometry = Geometry {
            width: u32::try_from(crop.width())?,
            height: u32::try_from(crop.height())?,
            base_width: u32::try_from(canvas.width())?,
            base_height: u32::try_from(canvas.height())?,
            x: u32::try_from(crop.x())?,
            y: u32::try_from(crop.y())?,
            depth_bytes: u64::from(result.stack.has_depth()),
            inspection_bytes: u64::try_from(result.stack.source_inspection_bytes())?,
        };
        view::result(window, index, method, geometry)?;
        view::alignment(window, Some(result.stack.frame_review()), |frame| {
            result.stack.sources().get(frame).map(|path| {
                path.file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy()
                    .into_owned()
            })
        })?;
        self.selected = Some(index);
        self.delivery.recent_result = Some(index);
        Ok(())
    }

    /// Refresh the selected stack's pixels while preserving the viewer's zoom.
    /// # Errors
    /// Returns missing result, raster sampling, or dynamic binding errors.
    fn show_stacked_preview(&mut self, window: &ComponentInstance, index: usize) -> UiResult {
        let result = self.results.get(index).ok_or("Result no longer exists.")?;
        let viewport = self.filmstrip.viewport();
        let stack = result.stack.load()?;
        let preview = self.previews.get(ImageKey::Result(index), viewport, || {
            Preview::new(stack.image(), viewport)
        })?;
        self.resident_result = Some(stack);
        configure_image(window, &preview)
    }

    /// Refresh the depth display within the current result crop.
    /// # Errors
    /// Returns a missing depth map, invalid crop, or dynamic binding error.
    fn show_depth_preview(&self, window: &ComponentInstance, index: usize) -> UiResult {
        let result = self.results.get(index).ok_or("Result no longer exists.")?;
        let stack = result.stack.load()?;
        let depth = stack.depth().ok_or("No depth estimate is available.")?;
        let [width, height] = viewport_size(stack.image(), self.filmstrip.viewport())?;
        let size = [usize::try_from(width)?, usize::try_from(height)?];
        let pixels = depth.preview_at(result.stack.crop(), size)?;
        window.set_property("preview", effect_image(size, &pixels)?.into())?;
        Ok(())
    }

    /// Invalidate effects tied to a previous selection.
    fn clear_effect(&mut self) {
        self.wiggle.reset();
        self.orbit = None;
    }

    /// Observe a worker notification and consume one matching completed calculation.
    ///
    /// # Errors
    ///
    /// Returns a worker failure or an inability to present its result.
    fn stack_updated(&mut self, window: &ComponentInstance) -> UiResult {
        let Some(update) = self.worker.take_update()? else {
            return Ok(());
        };
        let snapshot = update.snapshot;
        if projects::is_background(self, snapshot.generation) {
            return projects::update_batch(self, window, update);
        }
        if self.generation != Some(snapshot.generation) {
            return Ok(());
        }
        let elapsed = self.live.as_ref().map_or(Duration::ZERO, LiveView::elapsed);
        let working = snapshot
            .active_frame()
            .and_then(|frame| self.processing_indices.get(frame).copied());
        render_status(window, snapshot, elapsed)?;
        window.set_property(
            "working-frame",
            working
                .and_then(|i| i32::try_from(i).ok())
                .unwrap_or(-1_i32)
                .into(),
        )?;
        let reviewing = value::<bool>(window, "review-running")?;
        if snapshot.state == JobState::Idle {
            self.settle(window)?;
            self.restore_live_view(window)?;
            self.cpu_retry = None;
            projects::clear_work(self);
            if reviewing {
                view::text(window, "stack-status", "Alignment preview cancelled")?;
            }
        } else if let Some(outcome) = update.result {
            self.settle(window)?;
            let result = match outcome {
                Ok(result) => result,
                Err(error) if reviewing => {
                    view::text(window, "stack-status", "Alignment preview failed")?;
                    return Err(Box::new(error));
                }
                Err(error) => return self.stack_failed(window, Box::new(error)),
            };
            self.cpu_retry = None;
            if result.settings().check_frames {
                return self.show_bracket_review(window, &result);
            }
            let review = result.frame_review();
            let index = match projects::retain(self, result) {
                Ok(index) => index,
                Err(error) => {
                    return self.stack_failed(window, error);
                }
            };
            self.refresh_lists(window)?;
            view::frame_review(window, &review, &self.processing_indices)?;
            if !self
                .live
                .as_mut()
                .map_or(Ok(false), |live| live.defer_finished(window, index))?
            {
                self.clear_live_view(window)?;
                self.show_result(window, index)?;
            }
            window.set_property("stack-status", SharedString::from("Stack complete").into())?;
            if !cfg!(debug_assertions) && self.sponsor.completed().unwrap_or(false) {
                window.set_property("sponsor-available", true.into())?;
            }
            projects::publish(self, window)?;
        } else if let Some(live) = &mut self.live
            && let Some(preview) = update.preview
        {
            live.update(
                window,
                Frame {
                    image: effect_image(preview.size, &preview.pixels)?,
                    size: [
                        u32::try_from(preview.canvas.width())?,
                        u32::try_from(preview.canvas.height())?,
                    ],
                    caption: preview.caption(),
                },
            )?;
        }
        Ok(())
    }

    /// Open the completed preview report without retaining a fused result.
    /// # Errors
    /// Returns inconsistent sources, invalid workspace bindings or a preview error.
    fn show_bracket_review(
        &mut self,
        window: &ComponentInstance,
        result: &StackResult,
    ) -> UiResult {
        self.restore_live_view(window)?;
        let preferred = view::review_frame(
            &self.sources.membership(),
            value(window, "selected-source")?,
        )
        .map(usize::try_from)
        .transpose()?
        .unwrap_or_default();
        let sources = result
            .sources()
            .iter()
            .zip(self.processing_indices.iter().copied())
            .map(|(path, visible)| review_source(path, Some(visible)))
            .collect();
        self.review = Some(Review::open(
            window,
            result.frame_review(),
            sources,
            view::review_mode(result.settings().alignment),
            None,
        )?);
        self.compare_frame(window, preferred)?;
        view::text(window, "stack-status", "Alignment preview ready")
    }

    /// Dispatch a comparison for an included source in the current report.
    /// # Errors
    /// Returns an invalid frame or preview worker error.
    fn compare_frame(&self, window: &ComponentInstance, index: usize) -> UiResult {
        if let Some(review) = &self.review
            && value::<bool>(window, "review-open")?
            && let Some(request) = review.select(window, index)?
            && let Err(error) = self.filmstrip.compare(&request)
        {
            alignment_review::deliver(window, request.id, Err(error.into()))?;
        }
        Ok(())
    }

    /// Restore the prior image and offer an explicit CPU retry for GPU setup errors.
    /// # Errors
    /// Returns the job failure if no CPU recovery applies, or a workspace binding error.
    fn stack_failed(&mut self, window: &ComponentInstance, error: Box<dyn Error>) -> UiResult {
        if !matches!(error.downcast_ref::<JobError>(), Some(JobError::Runtime(_))) {
            self.cpu_retry = None;
        }
        self.restore_live_view(window)?;
        window.set_property("stack-status", SharedString::from("Stack failed").into())?;
        if self.cpu_retry.is_none() {
            projects::clear_work(self);
            return Err(error);
        }
        show_error(
            window,
            "Pancake couldn’t start the GPU. You can retry this stack on the CPU.",
        );
        window.set_property(
            "error-details",
            SharedString::from(error.to_string()).into(),
        )?;
        window.set_property("retry-cpu-available", true.into())?;
        Ok(())
    }

    /// Reenable controls only after worker-owned cleanup or result transfer.
    ///
    /// # Errors
    ///
    /// Returns dynamic binding errors.
    fn settle(&mut self, window: &ComponentInstance) -> UiResult {
        self.generation = None;
        view::settle(window)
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
        view::live_mode(window, None)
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
            PreviousView::Source(index) => {
                self.show_source(window, index, false, false)?;
                let _revealed = window.invoke("reveal-selected-source", &[])?;
                Ok(())
            }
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
    fn receive_desktop_action(&mut self, window: &ComponentInstance, _: &[Value]) -> UiResult {
        #[cfg(target_os = "linux")]
        self.finish_menu(window)?;
        self.finish_file_panel(window)?;
        delivery::advance(self, window)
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
            .and_then(|ready| ready.lock().ok()?.take());
        let Some(outcome) = outcome else {
            return Ok(());
        };
        self.menu = None;
        self.pointer.restore_focus(window);
        match outcome {
            MenuOutcome::Failed(error) => Err(error.into()),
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
        picker: Picker,
        request: FileRequest,
    ) -> UiResult {
        if self.file_panel.is_some() {
            return Err("A file dialog is already open.".into());
        }
        let selected = Arc::new(Mutex::new(None));
        let ready = Arc::clone(&selected);
        let owner = window.as_weak();
        Timer::single_shot(Duration::ZERO, move || {
            if let Some(window) = owner.upgrade() {
                let completion = Arc::clone(&ready);
                let receiver = owner.clone();
                if let Err(error) = panel::open(&window, picker, move |paths| {
                    publish_desktop_action(&receiver, &completion, paths);
                }) {
                    publish_desktop_action(&owner, &ready, Err(error));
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
            .and_then(|dialog| dialog.selected.lock().ok()?.take());
        let Some(outcome) = outcome else {
            return Ok(());
        };
        let dialog = self
            .file_panel
            .take()
            .ok_or("File selection lost its request.")?;
        #[cfg(target_os = "linux")]
        self.pointer.restore_focus(window);
        if matches!(dialog.request, FileRequest::ExportFolder) {
            return delivery::folder_result(self, window, outcome);
        }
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
            FileRequest::ImportBrackets => projects::import(self, window, first),
            FileRequest::SaveProject => projects::save(self, window, first),
            FileRequest::RelinkProject => projects::relink(self, window, first),
            FileRequest::RelinkBatch(id) => projects::relink_batch(self, window, id, first),
            FileRequest::ExportFolder => Ok(()),
            FileRequest::OpenRecipe => {
                let recipe = pancake::config::recipe::StackRecipe::read_file(first)?;
                self.sources.apply_recipe(&recipe)?;
                self.refresh_lists(window)?;
                view::source_membership(window, self.sources.membership())?;
                self.show_first_source(window)?;
                view::apply_stack_recipe(window, &recipe)?;
                projects::sync(self, window)
            }
            FileRequest::SaveRecipe => {
                let sources = self.sources.paths();
                let destination = pancake::result_export::validate_destination(first, sources)?;
                let folder = destination
                    .parent()
                    .ok_or("Choose a stack recipe folder.")?;
                let inputs = sources
                    .iter()
                    .zip(self.sources.membership())
                    .filter(|(_, included)| *included)
                    .map(|(source, _)| {
                        let relative = source.strip_prefix(folder).map_err(|_| {
                            format!(
                                "Save the stack recipe in a folder containing {}.",
                                source.display()
                            )
                        })?;
                        pancake::config::recipe::portable_name(relative)
                    })
                    .collect::<Result<_, String>>()?;
                let recipe = view::capture_stack_recipe(window, inputs, settings(window)?.device)?;
                let written = recipe.write_file(&destination, sources)?;
                view::text(
                    window,
                    "stack-recipe-status",
                    &format!("Saved stack recipe to {}.", written.display()),
                )
            }
            FileRequest::Retouch {
                operation: retouch::Operation::Open,
                ..
            } => projects::open_file(self, window, first),
            FileRequest::Retouch {
                operation,
                document,
            } => self.retouch.file(window, operation, document, first),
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
fn render_status(window: &ComponentInstance, snapshot: JobSnapshot, elapsed: Duration) -> UiResult {
    view::job_status(window, &snapshot.presentation(), elapsed)
}

/// Transfer a native command response away from its toolkit's dispatch stack.
fn publish_desktop_action<T>(window: &Weak<ComponentInstance>, ready: &Mutex<Option<T>>, value: T) {
    if let Ok(mut selection) = ready.lock() {
        *selection = Some(value);
        drop(selection);
        let _delivered = window.upgrade_in_event_loop(|window| {
            let _invoked = window.invoke("desktop-action-ready", &[]);
        });
    }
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
) -> UiResult {
    let previews = Cache::for_runtime(options.prepared_wgpu.as_ref());
    options.preview_depth = true;
    options.inspect_source = true;
    let projects = projects::State::open(profile).unwrap_or_else(|error| {
        show_error(
            window,
            &format!("Could not reopen the saved stack session. {error}"),
        );
        projects::State::blank(&profile.join("session-recovery"))
    });
    let mut session = Session {
        sources: Sources::default(),
        proof: proof::State::new(options.clone()),
        worker: stack_worker(window, options)?,
        generation: None,
        processing_indices: Vec::new(),
        review: None,
        cpu_retry: None,
        live: None,
        results: Vec::new(),
        projects,
        retouch: retouch::Jobs::new(window, profile)?,
        history: RecentFolders::open(profile)?,
        sponsor: sponsor::Prompt::active(profile)?,
        previews,
        filmstrip: Filmstrip::new(window)?,
        source_selection: Selection::new(window)?,
        pending: None,
        delivery: delivery::State::new(profile),
        file_panel: None,
        #[cfg(target_os = "linux")]
        menu: None,
        #[cfg(target_os = "linux")]
        pointer: panel::PointerHandoff::install(window),
        selected: None,
        resident_result: None,
        wiggle: WiggleFrames::new(window)?,
        orbit: None,
    };
    render_recent(window, &session.history)?;
    if let Err(error) = session.sources.add(paths) {
        show_error(window, &error);
    }
    projects::initialize(&mut session, window, !paths.is_empty())?;
    if remember_startup && !paths.is_empty() {
        remember_inputs(&mut session, window, paths)?;
    }

    let session = Rc::new(RefCell::new(session));
    register_workspace_actions(window, &session)?;
    delivery::configure(window, &session)?;
    retouch::configure(window, &session)?;
    register_stack_updates(window, &session)?;
    register_filmstrip_events(window, &session)?;
    register_effects(window, &session)?;
    register_window_close(window, &session);
    Ok(())
}

/// Bind on-demand Wiggle rendering and restore the static image on failure.
/// # Errors
/// Returns a missing Slint callback or binding error.
fn register_effects(window: &ComponentInstance, session: &Rc<RefCell<Session>>) -> UiResult {
    let wiggle_session = Rc::clone(session);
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
    Ok(())
}

/// Register the commands declared by the shared workspace.
/// # Errors
/// Returns an invalid workspace binding.
fn register_workspace_actions(
    window: &ComponentInstance,
    session: &Rc<RefCell<Session>>,
) -> UiResult {
    let actions: &[(&str, Action)] = &[
        ("proof-command", proof::command),
        ("select-source", select_source),
        ("project-command", projects::command),
        ("show-alignment-source", show_alignment_source),
        ("select-result", select_result),
        ("select-result-view", select_result_view),
        ("import-files", import_files),
        ("import-folder", import_folder),
        ("open-stack-recipe", |session, window, _| {
            session.open_file_panel(window, Picker::OpenRecipe, FileRequest::OpenRecipe)
        }),
        ("save-stack-recipe", |session, window, _| {
            session.open_file_panel(window, Picker::SaveRecipe, FileRequest::SaveRecipe)
        }),
        ("remove-sources", remove_sources),
        ("remove-selected-sources", remove_selected_sources),
        ("toggle-all-sources", toggle_all_sources),
        ("stack", start),
        ("preview-alignment", preview_alignment),
        ("select-review-frame", select_review_frame),
        ("compare-result-alignment", compare_result_alignment),
        ("preview-alignment-correction", preview_alignment_correction),
        ("apply-alignment-correction", apply_alignment_correction),
        ("retry-result-alignment", retry_result_alignment),
        ("edit-source-order", edit_source_order),
        ("retry-cpu", retry_cpu),
        ("live-view-action", live_view_action),
        ("desktop-action-ready", Session::receive_desktop_action),
        ("pause", pause),
        ("resume", resume),
        ("cancel", cancel),
        ("inspect-pixel", inspect_pixel),
        ("inspect-coordinates", |session, window, args| {
            inspect_pixel(session, window, &view::typed_inspection_point(args)?)
        }),
        ("close-request", close),
        ("preview-sponsor", preview_sponsor),
        ("dismiss-sponsor", dismiss_sponsor),
        ("open-sponsor", open_sponsor),
        ("new-request", new),
        ("cancel-transition", cancel_transition),
        ("confirm-transition", confirm_transition),
        ("export-before-transition", export_before_transition),
        ("open-recent", open_recent),
        ("clear-recent", clear_recent),
        ("source-menu", source_menu),
        ("reveal-source", reveal_source),
    ];
    for &(name, action) in actions {
        register(window, session, name, action)?;
    }
    Ok(())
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
            let result = action(&mut session, &window, arguments);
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
    let viewer_session = Rc::clone(session);
    window.set_callback("resize-preview", move |_| {
        if let Some(window) = weak.upgrade()
            && let Ok(mut active) = viewer_session.try_borrow_mut()
            && let Err(error) = resize_previews(&mut active, &window)
        {
            show_error(&window, &error.to_string());
        }
        Value::Void
    })?;
    let weak = window.as_weak();
    let scroll_session = Rc::clone(session);
    window.set_callback("thumbnail-range", move |_| {
        if let Some(window) = weak.upgrade()
            // Updating the source model can also change the viewport synchronously.
            && let Ok(mut active) = scroll_session.try_borrow_mut()
            && let Err(error) = active.filmstrip.request(&window)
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

/// Refill only the displayed layers that need additional physical samples.
/// # Errors
/// Returns a preview, worker coordination, or dynamic binding error.
fn resize_previews(session: &mut Session, window: &ComponentInstance) -> UiResult {
    if session.retouch.is_active() {
        return session.retouch.resize(window);
    }
    if !session.filmstrip.resize(window)? {
        return Ok(());
    }
    let viewport = session.filmstrip.viewport();
    if let Some(index) = session.selected {
        if !result_preview_covers(window, viewport)? {
            if value::<i32>(window, "result-view")? == 1_i32 {
                session.show_depth_preview(window, index)?;
            } else {
                session.show_stacked_preview(window, index)?;
            }
        }
        if value::<bool>(window, "inspecting-source")? {
            let frame: i32 = value(window, "inspect-frame")?;
            if let Ok(source) = usize::try_from(frame)
                && let Some(path) = session
                    .results
                    .get(index)
                    .and_then(|entry| entry.stack.sources().get(source))
            {
                session
                    .filmstrip
                    .inspect(i32::try_from(index)?, Some((frame, path)))?;
            }
        }
    }
    Ok(())
}

/// Check whether the result preview covers the viewport at its original dimensions.
/// # Errors
/// Returns a mismatched dynamic image or dimension binding.
fn result_preview_covers(window: &ComponentInstance, viewport: [u32; 2]) -> UiResult<bool> {
    let size = value::<Image>(window, "preview")?.size();
    Ok(covers(
        [size.width, size.height],
        [
            value(window, "preview-width")?,
            value(window, "preview-height")?,
        ],
        viewport,
    ))
}

/// Only an actual current source ordinal can change the view.
///
/// # Errors
///
/// Returns invalid input, worker coordination, or view errors.
fn select_source(session: &mut Session, window: &ComponentInstance, args: &[Value]) -> UiResult {
    if session.retouch.is_active() {
        return Ok(());
    }
    let [index, Value::Bool(shift), Value::Bool(toggle)] = args else {
        return Err("Invalid source activation.".into());
    };
    let index = ordinal(Some(index))?;
    if value::<bool>(window, "review-open")? {
        if let Some(index) = session
            .review
            .as_ref()
            .and_then(|review| review.position(index))
        {
            session.compare_frame(window, index)?;
        }
        return Ok(());
    }
    session.show_source(window, index, *shift, *toggle)?;
    if let Some(live) = &mut session.live {
        let path = session
            .sources
            .paths()
            .get(index)
            .ok_or("Source no longer exists.")?;
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy();
        live.inspect_source(window, &name)?;
    }
    Ok(())
}

/// Show the source associated with a warning on the selected stack.
///
/// # Errors
/// Returns a missing frame, missing catalog entry, or preview binding error.
fn show_alignment_source(
    session: &mut Session,
    window: &ComponentInstance,
    args: &[Value],
) -> UiResult {
    let frame = ordinal(args.first())?;
    let result = session
        .selected
        .and_then(|index| session.results.get(index))
        .ok_or("Select the stack whose alignment you want to inspect.")?;
    let path = result
        .stack
        .sources()
        .get(frame)
        .ok_or("The original is no longer available.")?;
    let index = session
        .sources
        .paths()
        .iter()
        .position(|source| source == path)
        .ok_or("Reopen the original to inspect this frame.")?;
    session.filmstrip.focus(window, index)?;
    session.show_focused_source(window)?;
    let _revealed = window.invoke("reveal-selected-source", &[])?;
    Ok(())
}

/// Only an actual retained result ordinal can change the view.
///
/// # Errors
///
/// Returns invalid index or view errors.
fn select_result(session: &mut Session, window: &ComponentInstance, args: &[Value]) -> UiResult {
    if session.retouch.is_active() {
        let index = ordinal(args.first())?;
        let stack = session
            .results
            .get(index)
            .ok_or("Result no longer exists.")?
            .stack
            .load()?;
        session.show_result(window, index)?;
        let recipe = projects::edit_recipe(session, index)?;
        return session.retouch.start(window, index, stack, recipe, None);
    }
    let index = ordinal(args.first())?;
    session.show_result(window, index)?;
    if session.generation.is_none() {
        session.clear_live_view(window)?;
    } else if let Some(live) = &mut session.live {
        live.inspect_result(window)?;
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
    session.show_first_source(window)?;
    show_error(window, "");
    projects::sync(session, window)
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
        session.show_first_source(window)?;
    }
    projects::sync(session, window)
}

/// Capture a validated snapshot of the current native processing controls.
///
/// # Errors
///
/// Returns invalid fields and explicitly unrecognized default device settings.
pub(super) fn settings(window: &ComponentInstance) -> UiResult<JobSettings> {
    let device = match value::<i32>(window, "device-index")? {
        0_i32 => std::env::var("PANCAKE_DEFAULT_DEVICE")
            .ok()
            .map_or(Ok(DevicePreference::Auto), |name| name.parse())?,
        1_i32 => DevicePreference::Cpu,
        2_i32 => DevicePreference::Gpu,
        _ => return Err("Invalid processing device preference.".into()),
    };
    view::settings(window, device)
}

/// Submit the same validated immutable stack performed by the headless CLI.
///
/// # Errors
///
/// Returns stack settings, inputs or worker errors.
fn start(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    projects::start(session, window)
}

/// Run a deliberate alignment preview against the current included bracket.
/// # Errors
/// Returns an invalid order, view binding, or worker request.
fn preview_alignment(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    let mut settings = settings(window)?;
    settings.alignment_correction = None;
    settings.check_frames = true;
    launch(session, window, settings)
}

/// Change the source without altering normal source selection or processing order.
/// # Errors
/// Returns an invalid frame or preview worker error.
fn select_review_frame(
    session: &mut Session,
    window: &ComponentInstance,
    args: &[Value],
) -> UiResult {
    session.compare_frame(window, ordinal(args.first())?)
}

/// Compare the original against its applied map from the selected result.
/// # Errors
/// Returns a stale selection, invalid comparison or worker error.
fn compare_result_alignment(
    session: &mut Session,
    window: &ComponentInstance,
    args: &[Value],
) -> UiResult {
    let result = session
        .selected
        .and_then(|index| session.results.get(index))
        .ok_or("Choose a stack result.")?;
    let sources = result
        .stack
        .sources()
        .iter()
        .map(|path| {
            review_source(
                path,
                session
                    .sources
                    .paths()
                    .iter()
                    .position(|current| current == path),
            )
        })
        .collect();
    let review = result.stack.frame_review().clone();
    session.review = Some(Review::open(
        window,
        review,
        sources,
        "Applied alignment",
        Some(u32::try_from(result.variant)?),
    )?);
    session.compare_frame(window, ordinal(args.first())?)
}

/// Show a pending manual adjustment in the current comparison without committing it.
/// # Errors
/// Returns a stale review, invalid shift, or preview error.
fn preview_alignment_correction(
    session: &mut Session,
    window: &ComponentInstance,
    _: &[Value],
) -> UiResult {
    let review = session
        .review
        .as_ref()
        .ok_or("Open an alignment comparison first.")?;
    if let Some(request) = review.preview_correction(window)?
        && let Err(error) = session.filmstrip.compare(&request)
    {
        alignment_review::deliver(window, request.id, Err(error.into()))?;
    }
    Ok(())
}

/// Apply only an explicitly compared shift to the exact bracket or retained result.
/// # Errors
/// Returns a stale original selection, settings or worker error.
fn apply_alignment_correction(
    session: &mut Session,
    window: &ComponentInstance,
    _: &[Value],
) -> UiResult {
    let review = session
        .review
        .as_ref()
        .ok_or("Open an alignment comparison first.")?;
    let correction = review.confirmed_correction(window)?;
    if let Some(variant) = review.result() {
        let result = session
            .selected
            .and_then(|index| session.results.get(index))
            .ok_or("Select the result used for this comparison.")?;
        if u32::try_from(result.variant)? != variant
            || result.stack.frame_review() != review.report()
            || !review.matches_files(result.stack.sources())
        {
            return Err(
                "Select the result used for this comparison and preview its shift again.".into(),
            );
        }
        let report = review.report().with_alignment_correction(correction)?;
        return projects::retry_alignment(session, window, report);
    }
    let included = session
        .sources
        .paths()
        .iter()
        .zip(session.sources.membership())
        .filter_map(|(path, include)| include.then_some(path));
    if !review.matches_files(included) {
        return Err(
            "The included frames changed. Preview alignment again before applying a shift.".into(),
        );
    }
    view::text(window, "alignment-correction", &correction.to_string())?;
    window.set_property("review-open", false.into())?;
    projects::sync(session, window)
}

/// Keep the filename and the immutable original path together.
fn review_source(path: &Path, visible: Option<usize>) -> ReviewSource<PathBuf> {
    ReviewSource {
        file: path.to_path_buf(),
        name: path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned(),
        visible,
    }
}

/// Rebind order and inclusion together so the same path keeps its membership.
/// # Errors
/// Returns a stale frame or failed display binding.
fn edit_source_order(
    session: &mut Session,
    window: &ComponentInstance,
    args: &[Value],
) -> UiResult {
    let [action, index] = args else {
        return Err("Invalid frame command.".into());
    };
    let action = SharedString::try_from(action.clone()).map_err(|_| "Invalid frame action.")?;
    let index = session.sources.edit(&action, ordinal(Some(index))?)?;
    session.refresh_lists(window)?;
    view::source_membership(window, session.sources.membership())?;
    session.show_source(window, index, false, false)?;
    projects::sync(session, window)
}

/// Retry the failed request with its exact originals and any recorded geometry.
/// # Errors
/// Returns an invalid source, unavailable retry, or worker startup error.
fn retry_cpu(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    if !value::<bool>(window, "retry-cpu-available")? {
        return Ok(());
    }
    let Some(config) = session.cpu_retry.clone() else {
        return Ok(());
    };
    let indices = session.processing_indices.clone();
    launch_config(session, window, config.on_cpu(), indices, true)?;
    projects::record_cpu_retry(session);
    Ok(())
}

/// Start a new render of the selected result's frozen inputs and settings.
/// # Errors
/// Returns a missing result, invalid original, or worker startup error.
fn retry_result_alignment(
    session: &mut Session,
    window: &ComponentInstance,
    _: &[Value],
) -> UiResult {
    projects::retry_result(session, window)
}

/// Launch a validated job and bind its initial progress state.
/// # Errors
/// Returns configuration, worker or workspace binding errors.
fn launch(session: &mut Session, window: &ComponentInstance, settings: JobSettings) -> UiResult {
    let included = session.sources.membership();
    let (indices, paths): (Vec<_>, Vec<_>) = session
        .sources
        .paths()
        .iter()
        .zip(included)
        .enumerate()
        .filter(|(_, (_, keep))| *keep)
        .map(|(index, (path, _))| (index, path.clone()))
        .unzip();
    let config = JobConfig::ordered(&paths, None, settings)?;
    launch_config(session, window, config, indices, false)
}

/// Bind an already frozen recipe to the worker and its live preview.
/// # Errors
/// Returns worker startup or workspace binding errors.
fn launch_config(
    session: &mut Session,
    window: &ComponentInstance,
    config: JobConfig,
    indices: Vec<usize>,
    retry: bool,
) -> UiResult {
    if value::<bool>(window, "batch-busy")? {
        return Err("Wait for Batch to finish or pause after the current stack.".into());
    }
    let settings = *config.settings();
    session.review = None;
    window.set_property("review-open", false.into())?;
    if let Some(finished) = session.live.as_ref().and_then(|live| live.finished) {
        session.clear_live_view(window)?;
        session.show_result(window, finished)?;
    }
    let previous = session.previous_view(window)?;
    let config = config.with_recorded_provenance();
    let cpu_retry = (!settings.check_frames && settings.device != DevicePreference::Cpu)
        .then(|| config.clone());
    let generation = if retry {
        session.worker.retry_on_cpu(config)?
    } else {
        let generation = session.worker.start(config)?;
        projects::clear_work(session);
        generation
    };
    session.generation = Some(generation);
    session.processing_indices = indices;
    session.cpu_retry = cpu_retry;
    window.set_property("retry-cpu-available", false.into())?;
    window.set_property("review-running", settings.check_frames.into())?;
    if !settings.check_frames {
        session.live = Some(LiveView::begin(window, previous, settings)?);
    }
    session.filmstrip.hover(window, -1)?;
    if let Some(snapshot) = session.worker.snapshot()? {
        render_status(window, snapshot, Duration::ZERO)?;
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
    match live.action(window)? {
        Navigation::Stay => Ok(()),
        Navigation::Restore(previous) => session.restore_previous(window, previous),
        Navigation::Finish(index) => {
            session.clear_live_view(window)?;
            session.show_result(window, index)
        }
    }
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

/// Resolve one canvas pixel and decode its original only when the winning frame changes.
/// # Errors
/// Returns an invalid coordinate, source ordinal, or workspace binding.
fn inspect_pixel(session: &mut Session, window: &ComponentInstance, args: &[Value]) -> UiResult {
    let point = view::inspection_point(args)?;
    let Some(index) = session.selected else {
        return view::clear_inspect_sample(window);
    };
    let result = session.results.get(index).ok_or("No result is selected.")?;
    let inspected = if value::<bool>(window, "inspecting-source")?
        && let Some(point) = point
    {
        result.stack.load()?.source_at(point)
    } else {
        None
    };
    let Some(sample) = inspected else {
        session.filmstrip.inspect(i32::try_from(index)?, None)?;
        return view::clear_inspect_sample(window);
    };
    let path = result
        .stack
        .sources()
        .get(sample.frame)
        .ok_or("The source frame is unavailable.")?;
    let name = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy();
    let transform = result
        .stack
        .load()?
        .source_mapping(sample.frame)
        .ok_or("The source transform is unavailable.")?;
    if view::inspect_sample(window, &name, sample, transform)? {
        session.filmstrip.inspect(
            i32::try_from(index)?,
            Some((i32::try_from(sample.frame)?, path)),
        )?;
    }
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
    if !result.stack.has_depth() {
        return Err("No depth estimate is available.".into());
    }
    if mode == 1 {
        session.wiggle.reset();
        session.orbit = None;
        session.show_depth_preview(window, index)?;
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
    if session.wiggle.busy() || session.delivery.writing() {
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
    session.wiggle.request(result.stack.load()?, view)?;
    session.orbit = Some((now, turn));
    Ok(())
}

/// Request a normal close or present a prompt for unsaved work.
///
/// # Errors
///
/// Returns a transition or platform shutdown error.
fn close(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    if !value::<SharedString>(window, "prompt")?.is_empty() {
        return Ok(());
    }
    if session.projects.inactive_dirty() {
        return Err("Save the Retouch edits in the other open tabs before closing Pancake.".into());
    }
    if session.generation.is_none() {
        projects::sync(session, window)?;
    }
    dismiss_sponsor(session, window, &[])?;
    transition(session, window, Transition::Close)
}

/// Open the optional funding prompt only when its in-workspace action is chosen.
/// # Errors
/// Returns a workspace binding error.
fn preview_sponsor(_: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    window.set_property("sponsor-opt-out", false.into())?;
    window.set_property("sponsor-open", true.into())?;
    Ok(())
}

/// Apply the opt-out before dismissing the request by any desktop action.
/// # Errors
/// Returns binding or persistence errors.
fn dismiss_sponsor(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    let shown = value::<bool>(window, "sponsor-open")?;
    session.sponsor.dismiss(window)?;
    if shown {
        window.set_property("sponsor-available", false.into())?;
    }
    Ok(())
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
    let pending = session.pending.take();
    set_prompt(window, "")?;
    if let Some(Transition::CloseProject(Some(previous))) = pending {
        projects::select(session, window, previous)?;
    }
    Ok(())
}

/// Begin exporting every unsaved fused result while preserving the transition.
/// # Errors
/// Returns a workspace binding or missing draft error.
fn export_before_transition(
    session: &mut Session,
    window: &ComponentInstance,
    _: &[Value],
) -> UiResult {
    if session.generation.is_some() || session.pending.is_none() {
        return Ok(());
    }
    if session.retouch.dirty() {
        return delivery::before_leave_retouch(session, window);
    }
    let indices = session.unsaved_indices();
    if indices.is_empty() {
        return confirm_transition(session, window, &[]);
    }
    delivery::begin(session, window, indices, true)?;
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
    if session.generation.is_some() && !matches!(action, Transition::Close) {
        return Err("Wait for the running stack to finish or stop it first.".into());
    }
    if session.delivery.writing() {
        return view::text(
            window,
            "delivery-error",
            "Finish or cancel the current export before continuing.",
        );
    }
    delivery::close_sheet(session, window)?;
    let unsaved = session
        .results
        .iter()
        .filter(|result| !result.receipts.has_image())
        .count();
    let dirty = unsaved > 0 || session.retouch.dirty();
    if confirmation(
        !session.sources.paths().is_empty(),
        dirty,
        matches!(action, Transition::Replace(_)),
    ) {
        let prompt = match action {
            Transition::New => "new",
            Transition::Close => "close",
            Transition::CloseProject(_) => "close-project",
            Transition::Replace(_) => "replace",
        };
        session.pending = Some(action);
        window.set_property("prompt-has-unsaved", dirty.into())?;
        window.set_property("prompt-dirty-retouch", session.retouch.dirty().into())?;
        window.set_property("prompt-unsaved-count", i32::try_from(unsaved)?.into())?;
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
    if let Transition::CloseProject(previous) = action {
        return projects::close_tab(session, window, previous);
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
    session.delivery.clear_documents();
    session.retouch.clear(window)?;
    session.clear_live_view(window)?;
    view::text(window, "stack-status", "")?;
    session.previews.clear();
    session.resident_result = None;
    session.clear_effect();
    clear_image(window)?;
    session.refresh_lists(window)?;
    render_recent(window, &session.history)?;
    if !session.sources.paths().is_empty() {
        session.show_first_source(window)?;
    }
    projects::reset_current(session, window)
}

/// Publish names derived from the committed folder history.
///
/// # Errors
///
/// Returns a dynamic binding error.
fn render_recent(window: &ComponentInstance, history: &RecentFolders) -> UiResult {
    let entries = history.entries();
    let names = entries
        .iter()
        .map(|path| {
            let basename = path.file_name();
            let ambiguous = entries
                .iter()
                .any(|other| other != path && other.file_name() == basename);
            let label = if ambiguous {
                path.as_os_str()
            } else {
                basename.unwrap_or(path.as_os_str())
            };
            SharedString::from(label.to_string_lossy().as_ref())
        })
        .collect::<Vec<_>>();
    view::names(window, "recent-folders", names)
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
fn source_menu(session: &mut Session, window: &ComponentInstance, args: &[Value]) -> UiResult {
    if session.menu.is_some() {
        return Err("A native menu is already open.".into());
    }
    let index = ordinal(args.first())?;
    let selection = Arc::new(Mutex::new(None));
    let ready = Arc::clone(&selection);
    let owner = window.as_weak();
    Timer::single_shot(Duration::ZERO, move || {
        let receiver = owner.clone();
        let output = Arc::clone(&ready);
        if let Err(error) = panel::dispatch(move || {
            let completion = Arc::clone(&output);
            let window = receiver.clone();
            if let Err(error) = desktop_menu::open_source(move |action| {
                publish_desktop_action(&window, &completion, MenuOutcome::Source(index, action));
            }) {
                publish_desktop_action(&receiver, &output, MenuOutcome::Failed(error));
            }
        }) {
            publish_desktop_action(&owner, &ready, MenuOutcome::Failed(error));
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
