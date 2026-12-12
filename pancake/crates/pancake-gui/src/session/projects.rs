//! Native tab activation, project files, and event-driven batch processing.

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

use pancake::{
    config::{DevicePreference, JobConfig, JobSettings},
    job::{Generation, JobState, StackResult, StackUpdate},
    project::{
        Batch, Capture, Geometry, Phase, Project, Recipe, discover_bracket_report_excluding,
        missing_replacements, read_document, write_document,
    },
};
use pancake_workspace::{
    presentation::{self as view, UiResult, value},
    projects as ui,
};
use slint_interpreter::{ComponentInstance, Value};

use super::{
    FileRequest, Picker, Retained, Session, Sources, Transition, clear_image, delivery, device,
    launch_config, retouch, transition,
};

mod cache;
pub(super) use cache::Cached;

/// Initial title for a project that has no imported sources.
const UNTITLED: &str = "Untitled stack";

/// Transient editor and delivery state for a tab away from the viewport.
#[derive(Debug)]
struct Inactive {
    /// Cached render handles and their delivery receipts.
    results: Vec<Retained>,
    /// Original editing controller and undo history.
    retouch: retouch::Jobs,
    /// Missing source links observed when opening this document.
    missing: bool,
    /// Previously viewed result.
    selected: Option<usize>,
}

/// Native persistence and the one active submission.
#[derive(Debug)]
pub(super) struct State {
    /// Shared versioned catalog and queue.
    batch: Batch,
    /// Native local storage for metadata, cached results and retouch journals.
    profile: PathBuf,
    /// Inactive per-tab state, retaining no extra display rasters.
    inactive: BTreeMap<u32, Inactive>,
    /// Shared batch inspector controls.
    desk: ui::BatchView,
    /// Durable job ID and the foreground-independent worker generation.
    background: Option<(u32, Generation)>,
    /// Frozen recipe of the generation currently admitted to the engine.
    work: Option<Recipe>,
    /// Existing variant receiving a verified replacement for its missing local pixels.
    rebuilding: Option<usize>,
    /// Next Retouch document for a retained result, independent of result order.
    next_editor: usize,
    /// Replaced Stack drafts for the open projects.
    restore_history: ui::RestoreHistory,
    /// Unfinished settings across tab switches.
    drafts: ui::SettingsDrafts,
}

impl State {
    /// Restore interrupted jobs as waiting, leaving corrupt metadata available for inspection.
    /// # Errors
    /// Returns an invalid session or unexpected filesystem failure.
    pub(super) fn open(profile: &Path) -> Result<Self, String> {
        let path = profile.join("stack-session.json");
        let batch = if path.exists() {
            Batch::decode(&read_document(&path)?)?
        } else {
            Batch::default()
        };
        Ok(Self {
            batch,
            profile: profile.to_path_buf(),
            inactive: BTreeMap::new(),
            desk: ui::BatchView::default(),
            background: None,
            work: None,
            rebuilding: None,
            next_editor: 0,
            restore_history: ui::RestoreHistory::default(),
            drafts: ui::SettingsDrafts::default(),
        })
    }

    /// Prepare a temporary catalog when the on-disk profile needs recovery.
    pub(super) fn blank(profile: &Path) -> Self {
        Self {
            batch: Batch::default(),
            profile: profile.to_path_buf(),
            inactive: BTreeMap::new(),
            desk: ui::BatchView::default(),
            background: None,
            work: None,
            rebuilding: None,
            next_editor: 0,
            restore_history: ui::RestoreHistory::default(),
            drafts: ui::SettingsDrafts::default(),
        }
    }

    /// Publish changed admissions before telling the UI what can be resumed.
    /// # Errors
    /// Returns filesystem, document or binding failures.
    fn persist(&self, window: &ComponentInstance) -> UiResult {
        self.write_catalog(&self.batch)?;
        ui::show(window, &self.batch, &self.desk)
    }

    /// Atomically write the selected catalog before publishing changed result identities.
    /// # Errors
    /// Returns a filesystem or document validation failure.
    fn write_catalog(&self, batch: &Batch) -> UiResult {
        fs::create_dir_all(&self.profile)?;
        write_document(
            &self.profile.join("stack-session.json"),
            &batch.encode()?,
            true,
        )?;
        Ok(())
    }

    /// Allocate a result's editor identity without reusing the standalone workfile sentinel.
    /// # Errors
    /// Returns exhaustion of the result identity space.
    fn next_editor(&mut self) -> Result<usize, String> {
        let id = self.next_editor;
        self.next_editor = id
            .checked_add(1)
            .ok_or("Result identities are exhausted.")?;
        Ok(id)
    }

    /// Get the selected tab's durable identity.
    /// # Errors
    /// Returns a missing active document.
    pub(super) fn active(&self) -> Result<u32, String> {
        self.batch
            .active()
            .ok_or_else(|| "Open a project with a bracket first.".into())
    }

    /// Check for edits at risk in a tab other than the visible one.
    pub(super) fn inactive_dirty(&self) -> bool {
        self.inactive.values().any(|tab| tab.retouch.dirty())
    }
}

/// Install the restored or first empty tab, without starting its waiting jobs.
/// # Errors
/// Returns an invalid restored document or a failed workspace update.
pub(super) fn initialize(
    session: &mut Session,
    window: &ComponentInstance,
    startup: bool,
) -> UiResult {
    if startup || session.projects.batch.active().is_none() {
        let project = Project::new(source_title(&session.sources), capture(session, window)?);
        let _id = session.projects.batch.open(project)?;
    }
    let id = session.projects.active()?;
    let tab = session.projects.batch.tab(id)?.clone();
    session.retouch = retouch::Jobs::new(window, &journal_directory(&session.projects, id))?;
    session.sources = Sources::from_recipe(&tab.document.recipe);
    session.results = restored_results(&mut session.projects, &tab.document)?;
    session.refresh_lists(window)?;
    set_controls(window, tab.document.recipe.settings)?;
    if let Some(index) = session.results.len().checked_sub(1) {
        session.show_result(window, index)?;
    } else if !session.sources.paths().is_empty() {
        session.show_first_source(window)?;
    }
    open_edit_file(session, window, tab.location.as_deref(), None)?;
    session.projects.persist(window)
}

/// Apply shared project and queue commands to the current tab.
/// # Errors
/// Returns a busy workspace, stale command, or a file or worker failure.
pub(super) fn command(
    session: &mut Session,
    window: &ComponentInstance,
    args: &[Value],
) -> UiResult {
    let (action, id) = ui::command(args)?;
    if matches!(action.as_str(), "batch-pause" | "batch-stop") {
        session.projects.desk.continuing = false;
        if action == "batch-stop"
            && let Some((_, generation)) = session.projects.background
        {
            let _stopped = session.worker.cancel(generation)?;
        }
        return session.projects.persist(window);
    }
    if !ui::can_switch(window)? || session.file_panel.is_some() {
        return Ok(());
    }
    match action.as_str() {
        "select" => select(session, window, id),
        "new" => open_many(
            session,
            window,
            vec![Project::new(UNTITLED, Recipe::default())],
        )
        .map(|_| ()),
        "close" => request_close(session, window, id),
        "import" => session.open_file_panel(window, Picker::Brackets, FileRequest::ImportBrackets),
        "save" => request_save(session, window),
        "relink" => session.open_file_panel(window, Picker::Folder, FileRequest::RelinkProject),
        "restore-settings" => restore_result(session, window, usize::try_from(id)?),
        "rebuild-result" => rebuild_result(session, window, usize::try_from(id)?),
        "undo-settings" => undo_settings(session, window),
        "delete-result" => delete_result(session, window, usize::try_from(id)?),
        action if action.starts_with("batch-") => batch_command(session, window, action, id),
        _ => Err("Unknown project action.".into()),
    }
}

/// Apply first-use selection, admission and recovery controls.
/// # Errors
/// Returns a missing job, an invalid workspace, or a failed worker request.
fn batch_command(
    session: &mut Session,
    window: &ComponentInstance,
    action: &str,
    id: u32,
) -> UiResult {
    match action {
        "batch-choose" => {
            sync(session, window)?;
            session.projects.desk.choose(&session.projects.batch);
        }
        "batch-toggle" => session.projects.desk.toggle(&session.projects.batch, id),
        "batch-back" => session.projects.desk.dismiss(),
        "batch-start" | "batch-stage" => {
            if session.projects.background.is_some() {
                return Ok(());
            }
            sync(session, window)?;
            session.projects.desk.submit(&mut session.projects.batch)?;
            if action == "batch-start" {
                return resume_batch(session, window);
            }
            session.projects.persist(window)?;
            return view::text(window, "batch-save-status", "Saved for later");
        }
        "batch-resume" => return resume_batch(session, window),
        "batch-review" => return review_job(session, window, id),
        "batch-export" => return delivery::open_batch(session, window),
        "batch-relink" => {
            let _job = session.projects.batch.job(id)?;
            return session.open_file_panel(window, Picker::Folder, FileRequest::RelinkBatch(id));
        }
        "batch-retry" => {
            sync(session, window)?;
            session.projects.batch.retry(id)?;
        }
        "batch-remove" => session.projects.batch.remove_job(id)?,
        _ => return Err("Unknown Batch command.".into()),
    }
    session.projects.persist(window)
}

/// Admit waiting work after the selection is durable.
/// # Errors
/// Returns a failed profile write or unavailable worker.
fn resume_batch(session: &mut Session, window: &ComponentInstance) -> UiResult {
    if session.generation.is_some() || session.projects.background.is_some() {
        return Ok(());
    }
    view::text(window, "batch-save-status", "")?;
    session.projects.persist(window)?;
    session.projects.desk.continuing = true;
    next(session, window)
}

/// Save the currently visible sources and settings when they change or before leaving.
/// # Errors
/// Returns an invalid inspector field or persistence failure.
pub(super) fn sync(session: &mut Session, window: &ComponentInstance) -> UiResult {
    let id = session.projects.active()?;
    let mut base = session.projects.batch.tab(id)?.document.recipe.settings;
    base.device = device(window)?;
    base.gpu_id = None;
    let settings = session.projects.drafts.capture(window, id, base)?;
    let recipe = capture_sources(session, settings);
    let project = session.projects.batch.project_mut(id)?;
    if project.name == UNTITLED && !recipe.frames.is_empty() {
        project.name = source_title(&session.sources);
    }
    project.recipe = recipe;
    session.projects.persist(window)
}

/// Copy the draft before a source edit so that undo recovers the whole bracket.
/// # Errors
/// Returns a missing active project.
pub(super) fn source_edit_before(session: &Session) -> UiResult<Recipe> {
    Ok(session
        .projects
        .batch
        .tab(session.projects.active()?)?
        .document
        .recipe
        .clone())
}

/// Record a source edit independently of changes in the current settings fields.
/// # Errors
/// Returns an invalid project or workspace update.
pub(super) fn commit_source_edit(
    session: &mut Session,
    window: &ComponentInstance,
    mut before: Recipe,
) -> UiResult {
    sync(session, window)?;
    let id = session.projects.active()?;
    let after = &session.projects.batch.tab(id)?.document.recipe;
    before.settings = after.settings;
    session.projects.restore_history.record(id, before, after);
    show_results(session, window)
}

/// Capture exact current settings and visible brackets before a stack starts.
/// # Errors
/// Returns an unusable inspector value.
fn capture(session: &Session, window: &ComponentInstance) -> UiResult<Recipe> {
    Ok(capture_sources(session, settings(session, window)?))
}

/// Bind current source membership to the settings that will be stored.
fn capture_sources(session: &Session, settings: JobSettings) -> Recipe {
    let frames = session
        .sources
        .paths()
        .iter()
        .cloned()
        .zip(session.sources.membership())
        .map(|(path, included)| Capture { path, included })
        .collect();
    Recipe { settings, frames }
}

/// Apply the inspector to the active recipe's settings for a stack or project save.
/// # Errors
/// Returns an unusable inspector value.
pub(super) fn settings(session: &Session, window: &ComponentInstance) -> UiResult<JobSettings> {
    let mut existing = session
        .projects
        .batch
        .active()
        .and_then(|id| session.projects.batch.tab(id).ok())
        .map_or_else(JobSettings::default, |tab| tab.document.recipe.settings);
    existing.device = device(window)?;
    if existing.device == DevicePreference::Cpu {
        existing.gpu_id = None;
    }
    view::settings(window, existing)
}

/// Open a parent folder as one tab per contained bracket.
/// # Errors
/// Returns a traversal, capacity, or workspace error.
pub(super) fn import(session: &mut Session, window: &ComponentInstance, folder: &Path) -> UiResult {
    let published = crate::sources::ExportedFiles::read(session.history.profile());
    let mut report = discover_bracket_report_excluding(folder, |path, metadata| {
        published.contains(path, metadata)
    })?;
    let device = device(window)?;
    for project in &mut report.projects {
        project.recipe.settings.device = device;
    }
    let projects = if report.projects.is_empty() {
        Vec::new()
    } else {
        open_many(session, window, report.projects)?
    };
    session.projects.desk.imported(projects, report.skipped);
    window.set_property("batch-visible", true.into())?;
    session.projects.persist(window)
}

/// Open one folder as an independent bracket, reusing an empty tab.
/// # Errors
/// Returns an unreadable folder entry or unavailable project tab.
pub(super) fn open_folder(
    session: &mut Session,
    window: &ComponentInstance,
    folder: &Path,
    files: &[PathBuf],
) -> UiResult {
    // Folder reads have already validated these canonical paths on a worker.
    let title = folder.file_name().map_or_else(
        || folder.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let recipe = Recipe::new(files.iter().cloned(), JobSettings::default());
    let _opened = open_many(session, window, vec![Project::new(title, recipe)])?;
    Ok(())
}

/// Install a complete downloaded bracket in catalog order.
/// # Errors
/// Returns a tab or recipe error.
pub(super) fn sample(
    session: &mut Session,
    window: &ComponentInstance,
    title: String,
    paths: Vec<PathBuf>,
) -> UiResult {
    let recipe = Recipe::new(paths, JobSettings::default());
    let _opened = open_many(session, window, vec![Project::new(title, recipe)])?;
    Ok(())
}

/// Open a new recipe or an earlier editable Retouch workfile in its own tab.
/// # Errors
/// Returns an invalid file or project-tab error.
pub(super) fn open_file(
    session: &mut Session,
    window: &ComponentInstance,
    path: &Path,
) -> UiResult {
    if select_existing(session, window, path)? {
        return Ok(());
    }
    super::gallery::start(session, window, None, path, true)
}

/// Selecting a live tab must not discard its unsaved changes.
/// # Errors
/// Returns a tab selection failure.
pub(super) fn select_existing(
    session: &mut Session,
    window: &ComponentInstance,
    path: &Path,
) -> UiResult<bool> {
    if let Some(tab) = session
        .projects
        .batch
        .tabs()
        .iter()
        .find(|tab| tab.location.as_deref() == Some(path))
    {
        select(session, window, tab.id)?;
        super::gallery::remember_project(session, window, path);
        return Ok(true);
    }
    Ok(false)
}

/// Validate a workfile before creating any tab or changing history.
/// # Errors
/// Returns an unreadable or invalid document.
pub(super) fn read_project(path: &Path) -> UiResult<(Project, bool)> {
    let standalone_edit = retouch_file(path)?;
    let mut project = if standalone_edit {
        let recipe = pancake::retouch::Document::read_stack_project(fs::File::open(path)?)?;
        recipe.map_or_else(
            || {
                let title = path.file_stem().map_or_else(
                    || UNTITLED.into(),
                    |name| name.to_string_lossy().into_owned(),
                );
                Project::new(title, Recipe::default())
            },
            |project| (*project).clone(),
        )
    } else {
        Project::decode(&read_document(path)?)?
    };
    let linked = path.canonicalize()?;
    let folder = linked
        .parent()
        .ok_or("The saved project has no containing directory.")?;
    project.recipe.resolve_sources_from(folder);
    for variant in &mut project.variants {
        variant.recipe.resolve_sources_from(folder);
    }
    Ok((project, standalone_edit))
}

/// Install the validated recipe without reopening the workfile.
/// # Errors
/// Returns a tab or session persistence failure.
pub(super) fn install_project(
    session: &mut Session,
    window: &ComponentInstance,
    path: &Path,
    project: Project,
    standalone_edit: bool,
) -> UiResult {
    let _opened = open_many(session, window, vec![project])?;
    let id = session.projects.active()?;
    session.projects.batch.locate(id, path.to_path_buf())?;
    session.projects.persist(window)?;
    if standalone_edit {
        open_edit_file(session, window, Some(path), None)?;
    }
    super::gallery::remember_project(session, window, path);
    Ok(())
}

/// Stage a batch import as one catalog mutation.
/// # Errors
/// Returns invalid sources, settings, or exceeded tab capacity.
fn open_many(
    session: &mut Session,
    window: &ComponentInstance,
    projects: Vec<Project>,
) -> UiResult<Vec<u32>> {
    sync(session, window)?;
    let old = session.projects.active()?;
    let current = session.projects.batch.tab(old)?;
    let reuse = session.results.is_empty()
        && session.sources.paths().is_empty()
        && !session.retouch.is_active()
        && current.location.is_none()
        && current.document.variants.is_empty()
        && projects
            .iter()
            .any(|project| !project.recipe.frames.is_empty());
    let mut batch = session.projects.batch.clone();
    let mut opened = Vec::new();
    for project in projects {
        let id = if reuse && opened.is_empty() {
            *batch.project_mut(old)? = project;
            old
        } else {
            batch.open(project)?
        };
        opened.push(id);
    }
    let id = *opened
        .first()
        .ok_or("Choose at least one bracket folder.")?;
    batch.select(id)?;
    session.projects.batch = batch;
    if reuse {
        session.projects.restore_history.discard(old);
    }
    activate(session, window, Some(old), id)?;
    session.projects.persist(window)?;
    Ok(opened)
}

/// Switch views while keeping other projects and queue entries suspended.
/// # Errors
/// Returns a stale identity or failed workspace update.
pub(super) fn select(session: &mut Session, window: &ComponentInstance, id: u32) -> UiResult {
    let old = session.projects.active()?;
    if old == id {
        return Ok(());
    }
    sync(session, window)?;
    session.projects.batch.reopen(id)?;
    activate(session, window, Some(old), id)?;
    session.projects.persist(window)
}

/// Install the selected tab's state on the shared native window.
/// # Errors
/// Returns a worker, cached result, or binding failure.
fn activate(
    session: &mut Session,
    window: &ComponentInstance,
    old: Option<u32>,
    id: u32,
) -> UiResult {
    let tab = session.projects.batch.tab(id)?.clone();
    let inactive = session.projects.inactive.remove(&id);
    let fresh = inactive.is_none();
    let next = if let Some(inactive) = inactive {
        inactive
    } else {
        let results = restored_results(&mut session.projects, &tab.document)?;
        let selected = results.len().checked_sub(1);
        Inactive {
            missing: false,
            results,
            selected,
            retouch: retouch::Jobs::new(window, &journal_directory(&session.projects, id))?,
        }
    };
    if let Some(previous) = old.filter(|previous| *previous != id) {
        let _old_state = session.projects.inactive.insert(
            previous,
            Inactive {
                missing: value(window, "originals-missing")?,
                results: std::mem::take(&mut session.results),
                selected: session.selected,
                retouch: std::mem::replace(&mut session.retouch, next.retouch),
            },
        );
    } else {
        session.retouch = next.retouch;
    }
    session.selected = None;
    window.set_property("originals-missing", next.missing.into())?;
    session.results = next.results;
    session.resident_result = None;
    session.cpu_retry = None;
    clear_work(session);
    window.set_property("retry-cpu-available", false.into())?;
    session.sources = Sources::from_recipe(&tab.document.recipe);
    session.clear_live_view(window)?;
    session.clear_effect();
    session.previews.clear();
    session.filmstrip.reset(window)?;
    session.delivery.clear_documents();
    clear_image(window)?;
    view::text(window, "stack-status", "")?;
    window.set_property("retouch-active", session.retouch.is_active().into())?;
    window.set_property("retouch-standalone", session.retouch.has_workfile().into())?;
    window.set_property("retouch-ready", false.into())?;
    set_controls(window, tab.document.recipe.settings)?;
    session.projects.drafts.restore(window, id)?;
    session.refresh_lists(window)?;
    if session.retouch.is_active() {
        session.retouch.resize(window)?;
    } else if let Some(index) = next.selected {
        session.show_result(window, index)?;
    } else if !session.sources.paths().is_empty() {
        session.show_first_source(window)?;
    }
    if fresh {
        open_edit_file(session, window, tab.location.as_deref(), None)?;
    }
    Ok(())
}

/// Restore per-tab jobs and their exact device setting on the native surface.
/// # Errors
/// Returns an invalid Slint binding.
fn set_controls(window: &ComponentInstance, settings: JobSettings) -> UiResult {
    ui::restore(window, settings)?;
    window.set_property(
        "device-index",
        match settings.device {
            DevicePreference::Auto => 0_i32,
            DevicePreference::Cpu => 1_i32,
            DevicePreference::Gpu => 2_i32,
        }
        .into(),
    )?;
    Ok(())
}

/// Close a background tab in place, or show it when a save decision is needed.
/// # Errors
/// Returns an invalid project or a failed workspace transition.
fn request_close(session: &mut Session, window: &ComponentInstance, id: u32) -> UiResult {
    let current = session.projects.active()?;
    if current == id {
        sync(session, window)?;
        return transition(session, window, Transition::CloseProject(None));
    }
    let batch = &session.projects.batch;
    let tab = batch.tab(id)?;
    let inactive = session.projects.inactive.get(&id);
    let dirty_retouch = inactive.is_some_and(|tab| tab.retouch.dirty());
    let undelivered = inactive.map_or_else(
        || {
            tab.document
                .variants
                .iter()
                .any(|variant| variant.backing.is_some())
        },
        |tab| {
            tab.results
                .iter()
                .any(|result| !result.receipts.has_image())
        },
    );
    if dirty_retouch || (undelivered && !saved(session, id)) {
        select(session, window, id)?;
        return transition(session, window, Transition::CloseProject(Some(current)));
    }
    session.projects.batch.close(id)?;
    session.projects.restore_history.discard(id);
    session.projects.drafts.discard(id);
    let _closed = session.projects.inactive.remove(&id);
    session.projects.persist(window)
}

/// Close the current tab after the shared discard or delivery confirmation.
/// # Errors
/// Returns an active queue entry or a failed workspace update.
pub(super) fn close_tab(
    session: &mut Session,
    window: &ComponentInstance,
    previous: Option<u32>,
) -> UiResult {
    let id = session.projects.active()?;
    session.projects.batch.close(id)?;
    session.projects.restore_history.discard(id);
    session.projects.drafts.discard(id);
    if let Some(previous) = previous {
        session.projects.batch.select(previous)?;
    }
    let next = if let Some(next) = session.projects.batch.active() {
        next
    } else {
        session
            .projects
            .batch
            .open(Project::new(UNTITLED, Recipe::default()))?
    };
    activate(session, window, None, next)?;
    session.projects.persist(window)
}

/// Start a stack from the active project's settings and originals.
/// # Errors
/// Returns an invalid recipe, original, or worker error.
pub(super) fn start(session: &mut Session, window: &ComponentInstance) -> UiResult {
    ui::require_valid_settings(window)?;
    sync(session, window)?;
    let recipe = session
        .projects
        .batch
        .tab(session.projects.active()?)?
        .document
        .recipe
        .clone();
    let config = recipe.job(None)?;
    launch_recipe_config(session, window, recipe, config)
}

/// Stack the highlighted originals using the Stack workspace's source selection.
/// # Errors
/// Returns an invalid bracket, unavailable original, or job dispatch error.
pub(super) fn stack_selected(
    session: &mut Session,
    window: &ComponentInstance,
    _: &[Value],
) -> UiResult {
    ui::require_valid_settings(window)?;
    sync(session, window)?;
    let paths = session
        .source_selection
        .indices()
        .iter()
        .filter_map(|&index| session.sources.paths().get(index).cloned())
        .collect::<Vec<_>>();
    let project = &session
        .projects
        .batch
        .tab(session.projects.active()?)?
        .document;
    let (recipe, replay) = project.selected_stack(&paths)?;
    let config = recipe.job(None)?;
    let config = if let Some(replay) = replay {
        let identities = replay.known_sources().map(<[_]>::to_vec);
        config.with_applied_registration(replay.review, identities)
    } else {
        config
    };
    launch_recipe_config(session, window, recipe, config)
}

/// Restore the pixels of a saved variant without changing the current draft.
/// # Errors
/// Returns a stale variant, unverified geometry, missing original, or worker failure.
fn rebuild_result(session: &mut Session, window: &ComponentInstance, index: usize) -> UiResult {
    if session.results.iter().any(|entry| entry.variant == index) {
        return Ok(());
    }
    let variant = session
        .projects
        .batch
        .tab(session.projects.active()?)?
        .document
        .variants
        .get(index)
        .ok_or("This result is no longer available.")?;
    let recipe = variant.recipe.clone();
    let config = recipe
        .job(None)?
        .with_frozen_geometry(variant.frozen_geometry()?)?;
    launch_recipe_config(session, window, recipe, config)?;
    session.projects.rebuilding = Some(index);
    Ok(())
}

/// Launch the exact validated request and freeze the associated recipe for retention.
/// # Errors
/// Returns a busy worker or launch error.
fn launch_recipe_config(
    session: &mut Session,
    window: &ComponentInstance,
    recipe: Recipe,
    config: JobConfig,
) -> UiResult {
    if session.projects.background.is_some() {
        return Err("Wait for Batch to finish or pause after the current stack.".into());
    }
    let indices = config
        .inputs()
        .iter()
        .map(|path| {
            session
                .sources
                .paths()
                .iter()
                .position(|entry| entry == path)
                .unwrap_or(usize::MAX)
        })
        .collect();
    session.resident_result = None;
    launch_config(session, window, config, indices, false)?;
    session.projects.work = Some(recipe);
    Ok(())
}

/// Whether the worker update belongs to the Batch inspector.
pub(super) fn is_background(session: &Session, generation: Generation) -> bool {
    session
        .projects
        .background
        .is_some_and(|(_, active)| generation == active)
}

/// Apply a background completion or progress notification without changing the viewer.
/// # Errors
/// Returns a worker, result cache or profile error.
pub(super) fn update_batch(
    session: &mut Session,
    window: &ComponentInstance,
    update: StackUpdate,
) -> UiResult {
    let Some((id, _)) = session.projects.background else {
        return Ok(());
    };
    ui::show_progress(window, &update.snapshot.presentation())?;
    if update.snapshot.state == JobState::Idle {
        session.projects.background = None;
        session.projects.desk.continuing = false;
        session.projects.batch.finish(id, Phase::Waiting)?;
    } else if let Some(outcome) = update.result {
        session.projects.background = None;
        let job = session.projects.batch.job(id)?.clone();
        let result = outcome
            .map_err(|error| error.to_string())
            .and_then(|result| {
                retain_batch(session, window, &job, result).map_err(|error| error.to_string())
            });
        match result {
            Ok(index) => session.projects.batch.complete(id, index, None)?,
            Err(error) => {
                let missing = job.recipe.included_paths().any(|path| !path.is_file());
                session.projects.batch.fail(id, error, missing)?;
            }
        }
    } else {
        return Ok(());
    }
    session.projects.persist(window)?;
    next(session, window)
}

/// Run each waiting bracket through the same worker without taking over the active tab.
/// # Errors
/// Returns a catalog or profile error.
fn next(session: &mut Session, window: &ComponentInstance) -> UiResult {
    while session.projects.desk.continuing {
        let Some(job) = session.projects.batch.start_next()? else {
            session.projects.desk.continuing = false;
            break;
        };
        if let Some(path) = job.recipe.included_paths().find(|path| !path.is_file()) {
            session.projects.batch.fail(
                job.id,
                format!("Original unavailable: {}", path.display()),
                true,
            )?;
            session.projects.persist(window)?;
            continue;
        }
        let config = match job.recipe.job(None) {
            Ok(config) => config,
            Err(error) => {
                session.projects.batch.fail(job.id, error, false)?;
                session.projects.persist(window)?;
                continue;
            }
        };
        if let Err(error) = session.projects.persist(window) {
            session.projects.batch.finish(job.id, Phase::Waiting)?;
            session.projects.desk.continuing = false;
            return Err(error);
        }
        match session.worker.start_background(config) {
            Ok(generation) => {
                session.projects.background = Some((job.id, generation));
                return ui::begin_progress(window);
            }
            Err(error) => {
                session.projects.batch.finish(job.id, Phase::Waiting)?;
                session.projects.desk.continuing = false;
                view::text(window, "batch-save-status", &error)?;
            }
        }
    }
    session.projects.persist(window)
}

/// Record finalized pixels in their owning project while leaving the visible image alone.
/// # Errors
/// Returns a failed result or cache publication.
fn retain_batch(
    session: &mut Session,
    window: &ComponentInstance,
    job: &pancake::project::Entry,
    result: StackResult,
) -> UiResult<usize> {
    let result = Arc::new(result);
    let directory = session.projects.profile.join("stack-results");
    let geometry = Geometry::from_stack(&result);
    let (stack, key) = Cached::store(&directory, &result)?;
    let document = session.projects.batch.project_mut(job.project)?;
    document.add_variant(
        document.next_render_name(),
        job.recipe.clone(),
        Some(geometry),
    )?;
    let index = document.variants.len().saturating_sub(1);
    document
        .variants
        .get_mut(index)
        .ok_or("The batch render was not recorded.")?
        .backing = Some(key);
    let retained = Retained {
        name: document
            .variants
            .get(index)
            .ok_or("Missing completed render.")?
            .name
            .clone(),
        stack,
        editor: session.projects.next_editor()?,
        variant: index,
        receipts: delivery::Receipts::default(),
    };
    if session.projects.batch.active() == Some(job.project) {
        session.results.push(retained);
        session.refresh_lists(window)?;
    } else if let Some(tab) = session.projects.inactive.get_mut(&job.project) {
        tab.results.push(retained);
    }
    Ok(index)
}

/// Display the exact render of a completed submission, reopening its tab if necessary.
/// # Errors
/// Returns unavailable result data or an invalid workspace.
fn review_job(session: &mut Session, window: &ComponentInstance, id: u32) -> UiResult {
    let job = session.projects.batch.job(id)?;
    let project = job.project;
    let variant = job
        .result
        .ok_or("This stack has no saved render to review.")?;
    select(session, window, project)?;
    if value::<bool>(window, "retouch-active")? {
        retouch::toggle(session, window, &[])?;
    }
    let ordinal = session
        .results
        .iter()
        .position(|entry| entry.variant == variant)
        .ok_or("This batch render is unavailable on this device.")?;
    session.show_result(window, ordinal)
}

/// Snapshot finished batch backings without activating any project or reading its pixels.
/// # Errors
/// Returns invalid result geometry or an unavailable cached render.
pub(in crate::session) fn batch_output_items(
    session: &Session,
) -> UiResult<Vec<delivery::batch::Item>> {
    let state = &session.projects;
    let directory = state.profile.join("stack-results");
    pancake_workspace::delivery::batch_photos(&state.batch)
        .into_iter()
        .map(|job| {
            let variant = state
                .batch
                .tab(job.project)?
                .document
                .variants
                .get(job.variant)
                .ok_or("This batch render is unavailable.")?;
            let result = Cached::restore(&directory, variant)?
                .ok_or_else(|| format!("{} is unavailable on this device.", job.label))?;
            let (loaded, cache) = result.snapshot();
            Ok(delivery::batch::Item {
                job,
                loaded,
                cache,
                sources: result.sources().to_vec(),
            })
        })
        .collect()
}

/// Snapshot the current project's retained variants using the common bulk writer.
/// # Errors
/// Returns an unavailable project or a render without its source identity.
pub(in crate::session) fn project_output_items(
    session: &Session,
) -> UiResult<Vec<delivery::batch::Item>> {
    let id = session.projects.active()?;
    session
        .results
        .iter()
        .map(|entry| {
            let first = entry
                .stack
                .sources()
                .first()
                .ok_or("The result has no original source.")?;
            let (loaded, cache) = entry.stack.snapshot();
            Ok(delivery::batch::Item {
                job: pancake_workspace::delivery::project_photo(
                    id,
                    entry.variant,
                    &entry.name,
                    first,
                ),
                loaded,
                cache,
                sources: entry.stack.sources().to_vec(),
            })
        })
        .collect()
}

/// Include persisted background delivery receipts in replacement checks.
pub(in crate::session) fn batch_output_paths(
    session: &Session,
) -> impl Iterator<Item = PathBuf> + '_ {
    session
        .projects
        .batch
        .jobs()
        .iter()
        .filter_map(|job| job.output.clone())
}

/// Remove a batch receipt when another user-authorized export replaced its underlying file.
/// # Errors
/// Returns a failed catalog update.
pub(in crate::session) fn forget_replaced_batch_outputs(
    session: &mut Session,
    window: &ComponentInstance,
    paths: &std::collections::BTreeSet<PathBuf>,
) -> UiResult {
    if paths.is_empty() {
        return Ok(());
    }
    for path in paths {
        session.projects.batch.invalidate_output(path);
        for tab in session.projects.inactive.values_mut() {
            for result in &mut tab.results {
                let _removed = result.receipts.invalidate(path);
            }
        }
    }
    session.projects.persist(window)
}

/// Attach each delivered file to its job and visible result without switching tabs.
/// # Errors
/// Returns a stale variant or persistence error.
pub(in crate::session) fn record_batch_outputs(
    session: &mut Session,
    window: &ComponentInstance,
    artifact: pancake::result_export::Artifact,
    saved: &[(pancake_workspace::delivery::BatchPhoto, PathBuf)],
) -> UiResult {
    for (job, path) in saved {
        let state = &mut session.projects;
        if let Some(id) = job.job {
            state.batch.record_output(id, job.variant, path.clone())?;
        }
        let results = if state.batch.active() == Some(job.project) {
            Some(&mut session.results)
        } else {
            state
                .inactive
                .get_mut(&job.project)
                .map(|tab| &mut tab.results)
        };
        if let Some(result) = results.and_then(|entries| {
            entries
                .iter_mut()
                .find(|result| result.variant == job.variant)
        }) {
            result.receipts.record(artifact, path.clone());
        }
    }
    delivery::refresh_receipts(session, window)?;
    session.projects.persist(window)
}

/// Relink missing paths for one submission without editing unrelated recipes.
/// # Errors
/// Returns a missing original or invalid replacement folder.
pub(super) fn relink_batch(
    session: &mut Session,
    window: &ComponentInstance,
    id: u32,
    folder: &Path,
) -> UiResult {
    let job = session.projects.batch.job(id)?;
    let replacements = missing_replacements(&job.recipe, folder)?;
    let project = job.project;
    session.projects.batch.relink(project, &replacements)?;
    if session.projects.batch.active() == Some(project) {
        let recipe = &session.projects.batch.tab(project)?.document.recipe;
        session.sources = Sources::from_recipe(recipe);
        session.refresh_lists(window)?;
    }
    view::text(
        window,
        "batch-save-status",
        "Originals linked. Choose Retry to run this stack.",
    )?;
    session.projects.persist(window)
}

/// Publish a full-precision render and associate it with its exact recipe.
/// # Errors
/// Returns unavailable disk storage or invalid project data.
pub(super) fn retain(session: &mut Session, result: StackResult) -> UiResult<usize> {
    let id = session.projects.active()?;
    let recipe = session
        .projects
        .work
        .take()
        .unwrap_or_else(|| Recipe::new(result.sources().to_vec(), *result.settings()));
    let result = Arc::new(result);
    let geometry = Geometry::from_stack(&result);
    let (stack, key) = Cached::store(&session.projects.profile.join("stack-results"), &result)?;
    let editor = session.projects.next_editor()?;
    let document = session.projects.batch.project_mut(id)?;
    let variant = if let Some(variant) = session.projects.rebuilding.take() {
        variant
    } else {
        document.add_variant(document.next_render_name(), recipe, Some(geometry))?;
        document.variants.len().saturating_sub(1)
    };
    let stored = document
        .variants
        .get_mut(variant)
        .ok_or("The saved render was not recorded.")?;
    stored.backing = Some(key);
    let index = session.results.len();
    if let Some(source) = result.sources().first() {
        let sidecar = stack.snapshot().1.with_extension("png");
        let _updated = session.history.rendered(source, &sidecar);
    }
    session.results.push(Retained {
        name: stored.name.clone(),
        stack,
        editor,
        variant,
        receipts: delivery::Receipts::default(),
    });
    session.resident_result = Some(result);
    Ok(index)
}

/// Copy a saved result's recipe to the active stack controls.
/// # Errors
/// Returns a stale result, persistence error, or failed workspace update.
fn restore_result(session: &mut Session, window: &ComponentInstance, variant: usize) -> UiResult {
    let id = session.projects.active()?;
    let mut batch = session.projects.batch.clone();
    let document = batch.project_mut(id)?;
    let previous = capture(session, window).unwrap_or_else(|_| document.recipe.clone());
    document.restore_settings(variant)?;
    let recipe = document.recipe.clone();
    session.projects.write_catalog(&batch)?;
    session.projects.batch = batch;
    session
        .projects
        .restore_history
        .record(id, previous, &recipe);
    let viewing = session
        .results
        .iter()
        .position(|result| result.variant == variant)
        .or(session.selected);
    apply_recipe(session, window, &recipe, viewing)?;
    view::text(window, "stack-status", "Settings restored")
}

/// Restore the draft displaced by the last restore in the active project.
/// # Errors
/// Returns a persistence error or a failed workspace update.
fn undo_settings(session: &mut Session, window: &ComponentInstance) -> UiResult {
    let id = session.projects.active()?;
    let Some(recipe) = session.projects.restore_history.previous(id).cloned() else {
        return Ok(());
    };
    let mut batch = session.projects.batch.clone();
    batch.project_mut(id)?.recipe.clone_from(&recipe);
    session.projects.write_catalog(&batch)?;
    session.projects.batch = batch;
    session.projects.restore_history.undo(id);
    let viewing = session.selected;
    apply_recipe(session, window, &recipe, viewing)?;
    view::text(window, "stack-status", "Settings restore undone")
}

/// Show a restored draft with a cached result, a source preview, or an empty viewer.
/// # Errors
/// Returns a failed workspace or preview update.
fn apply_recipe(
    session: &mut Session,
    window: &ComponentInstance,
    recipe: &Recipe,
    viewing: Option<usize>,
) -> UiResult {
    session.sources = Sources::from_recipe(recipe);
    session.filmstrip.reset(window)?;
    session.previews.clear();
    session.cpu_retry = None;
    clear_work(session);
    window.set_property("retry-cpu-available", false.into())?;
    session.refresh_lists(window)?;
    view::source_membership(window, session.sources.membership())?;
    set_controls(window, recipe.settings)?;
    session.clear_live_view(window)?;
    if let Some(index) = viewing {
        session.show_result(window, index)
    } else if session.sources.paths().is_empty() {
        clear_image(window)
    } else {
        session.show_first_source(window)
    }
}

/// Delete the selected render record, retaining the identities of surviving editors.
/// # Errors
/// Returns a stale result, persistence error, or failed workspace update.
fn delete_result(session: &mut Session, window: &ComponentInstance, variant: usize) -> UiResult {
    let index = session
        .results
        .iter()
        .position(|result| result.variant == variant);
    let mut batch = session.projects.batch.clone();
    batch.remove_result(session.projects.active()?, variant)?;
    session.projects.write_catalog(&batch)?;
    session.projects.batch = batch;
    let removed = index.map(|index| (index, session.results.remove(index).editor));
    for result in &mut session.results {
        if result.variant > variant {
            result.variant = result.variant.saturating_sub(1);
        }
    }
    let forgotten = removed.map_or(Ok(()), |(index, editor)| {
        remove_result_view(session, window, index, editor)
    });
    session.refresh_lists(window)?;
    ui::show(window, &session.projects.batch, &session.projects.desk)?;
    view::text(window, "stack-status", "Result deleted")?;
    forgotten
}

/// Release a removed result's editor and rebind the visible selection.
/// # Errors
/// Returns a failed editor notification or workspace update.
fn remove_result_view(
    session: &mut Session,
    window: &ComponentInstance,
    index: usize,
    editor: usize,
) -> UiResult {
    session.delivery.recent_result = session
        .delivery
        .recent_result
        .and_then(|recent| ui::result_after_delete(recent, index));
    session.delivery.forget_editor(editor);
    let forgotten = session.retouch.forget(editor);
    session.previews.clear();
    session.resident_result = None;
    session.clear_effect();
    session.clear_live_view(window)?;
    if let Some(selected) = session.selected.take() {
        if let Some(next) = ui::selection_after_delete(selected, index, session.results.len()) {
            session.show_result(window, next)?;
        } else if session.sources.paths().is_empty() {
            clear_image(window)?;
        } else {
            session.show_first_source(window)?;
        }
    }
    forgotten
}

/// Rebuild compact rows for locally available full-resolution data.
/// # Errors
/// Returns invalid persisted render geometry.
fn restored_results(state: &mut State, project: &Project) -> UiResult<Vec<Retained>> {
    let mut results = Vec::new();
    for (index, variant) in project.variants.iter().enumerate() {
        if let Some(stack) = Cached::restore(&state.profile.join("stack-results"), variant)? {
            results.push(Retained {
                name: variant.name.clone(),
                stack,
                editor: state.next_editor()?,
                variant: index,
                receipts: delivery::Receipts::default(),
            });
        }
    }
    Ok(results)
}

/// Check the saved workfile against the live draft and its retained render records.
pub(super) fn saved(session: &Session, id: u32) -> bool {
    let Ok(tab) = session.projects.batch.tab(id) else {
        return false;
    };
    let Some(path) = &tab.location else {
        return false;
    };
    let Some(folder) = path.parent() else {
        return false;
    };
    let Ok(mut document) = read_document(path).and_then(|bytes| Project::decode(&bytes)) else {
        return false;
    };
    document.recipe.resolve_sources_from(folder);
    for variant in &mut document.variants {
        variant.recipe.resolve_sources_from(folder);
    }
    document == tab.document
}

/// Save an existing recipe to its known destination or ask where to write it.
/// # Errors
/// Returns an invalid recipe or file picker failure.
pub(super) fn request_save(session: &mut Session, window: &ComponentInstance) -> UiResult {
    if session.retouch.dirty() {
        return delivery::save_dirty_retouch(session, window);
    }
    ui::require_valid_settings(window)?;
    sync(session, window)?;
    let tab = session.projects.batch.tab(session.projects.active()?)?;
    let location = tab.location.clone();
    if let Some(path) = location.as_deref()
        && path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("pancake"))
        && path.is_file()
        && !retouch_file(path)?
    {
        return save(session, window, path);
    }
    let title = tab.document.name.replace(['/', '\\', ':'], "-");
    session.open_file_panel(
        window,
        Picker::SaveProject(format!("{title}.pancake")),
        FileRequest::SaveProject,
    )
}

/// Atomically publish a selected stack recipe, protecting existing originals and unrelated files.
/// # Errors
/// Returns an invalid destination, path collision, or write failure.
pub(super) fn save(session: &mut Session, window: &ComponentInstance, path: &Path) -> UiResult {
    let path = if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pancake"))
    {
        path.to_path_buf()
    } else {
        path.with_extension("pancake")
    };
    let tab = session.projects.batch.tab(session.projects.active()?)?;
    let originals = tab
        .document
        .recipe
        .frames
        .iter()
        .map(|frame| frame.path.clone())
        .collect::<Vec<_>>();
    let physical = pancake::result_export::validate_destination(&path, &originals)?;
    let replace = tab.location.as_ref() == Some(&physical) && !retouch_file(&physical)?;
    if let Err(error) = write_document(&physical, &tab.document.encode()?, replace) {
        // A later save in another tab cannot authorize a previously failed close.
        session.pending = None;
        return pancake_workspace::recovery::save_failed(window, &error, false);
    }
    session.projects.batch.locate(tab.id, physical.clone())?;
    super::gallery::remember_project(session, window, &physical);
    session.projects.persist(window)?;
    view::text(window, "stack-status", "Project saved · originals linked")?;
    if session.pending.is_some() {
        super::confirm_transition(session, window, &[])?;
    }
    Ok(())
}

/// Relink missing or moved originals by basename in a photographer-chosen directory.
/// # Errors
/// Returns an unmatched, missing or ambiguous capture.
pub(super) fn relink(session: &mut Session, window: &ComponentInstance, folder: &Path) -> UiResult {
    let workfile = (!session.retouch.is_active())
        .then(|| active_workfile(session).map(Path::to_path_buf))
        .flatten();
    sync(session, window)?;
    let id = session.projects.active()?;
    let mut project = session.projects.batch.tab(id)?.document.clone();
    let mut replacements = BTreeMap::new();
    for capture in project.recipe.frames.iter_mut().chain(
        project
            .variants
            .iter_mut()
            .flat_map(|variant| &mut variant.recipe.frames),
    ) {
        if !capture.path.is_file() {
            let path = linked_file(folder, &capture.path)?;
            let _old = replacements.insert(capture.path.clone(), path.clone());
            capture.path = path;
        }
    }
    let _valid = project.encode()?;
    session.projects.batch.relink(id, &replacements)?;
    window.set_property("originals-missing", false.into())?;
    session.sources = Sources::from_recipe(&project.recipe);
    *session.projects.batch.project_mut(id)? = project;
    session.refresh_lists(window)?;
    if !session.sources.paths().is_empty() {
        session.show_first_source(window)?;
    }
    session.projects.persist(window)?;
    open_edit_file(session, window, workfile.as_deref(), Some(folder))
}

/// An editable file belonging to the selected tab, when it has been saved.
pub(super) fn active_workfile(session: &Session) -> Option<&Path> {
    let tab = session
        .projects
        .batch
        .tab(session.projects.active().ok()?)
        .ok()?;
    let path = tab.location.as_deref()?;
    retouch_file(path).ok().filter(|edit| *edit).map(|_| path)
}

/// Resolve an original by its filename in a deliberately selected folder.
/// # Errors
/// Returns a missing or non-file replacement.
fn linked_file(folder: &Path, path: &Path) -> Result<PathBuf, String> {
    let name = path
        .file_name()
        .ok_or("A source lacks its original name.")?;
    let candidate = folder
        .join(name)
        .canonicalize()
        .map_err(|error| format!("{}: {error}", name.to_string_lossy()))?;
    if !candidate.is_file() {
        return Err(format!("{} is not an image file.", name.to_string_lossy()));
    }
    Ok(candidate)
}

/// Publish the active project's saved rows and matched local results.
/// # Errors
/// Returns a failed result list binding.
pub(super) fn show_results(session: &Session, window: &ComponentInstance) -> UiResult {
    retouch_thumbnails(session, window)?;
    ui::show_results(
        window,
        &session.projects.batch,
        session
            .results
            .iter()
            .enumerate()
            .map(|(index, entry)| (entry.variant, index)),
        &session.projects.restore_history,
    )
}

/// Bind bounded result thumbnails by the same stable row order as the stack list.
/// # Errors
/// Returns a failure to update the visible workspace model.
pub(super) fn retouch_thumbnails(session: &Session, window: &ComponentInstance) -> UiResult {
    let images = session
        .results
        .iter()
        .map(|entry| entry.stack.thumbnail())
        .collect::<Vec<_>>();
    window.set_property(
        "retouch-result-thumbnails",
        slint::ModelRc::new(slint::VecModel::from(images)).into(),
    )?;
    Ok(())
}

/// Publish an ordinary completed stack when no persistent queue owns it.
/// # Errors
/// Returns a profile or view update error.
pub(super) fn publish(session: &Session, window: &ComponentInstance) -> UiResult {
    session.projects.persist(window)
}

/// Release the recipe of a finished or replaced request.
pub(super) fn clear_work(session: &mut Session) {
    session.projects.work = None;
    session.projects.rebuilding = None;
}

/// Record the device used for a new CPU render without editing the active bracket.
pub(super) const fn record_cpu_retry(session: &mut Session) {
    if let Some(recipe) = &mut session.projects.work {
        recipe.settings.device = DevicePreference::Cpu;
        recipe.settings.gpu_id = None;
    }
}

/// Copy the edited result's exact recipe and related render variants into the editor.
/// # Errors
/// Returns a missing result or its saved bracket.
pub(super) fn edit_recipe(session: &Session, index: usize) -> UiResult<Box<Project>> {
    let stored = session
        .results
        .get(index)
        .ok_or("Choose a retained result.")?;
    let mut document = session
        .projects
        .batch
        .tab(session.projects.active()?)?
        .document
        .clone();
    document.restore_settings(stored.variant)?;
    Ok(Box::new(document))
}

/// Name ordinary imports with their containing folder when one is available.
fn source_title(sources: &Sources) -> String {
    sources
        .paths()
        .first()
        .and_then(|path| path.parent().and_then(Path::file_name))
        .map_or_else(
            || UNTITLED.into(),
            |name| name.to_string_lossy().into_owned(),
        )
}

/// Keep recovery journals scoped to their tab rather than replacing a sibling's journal.
fn journal_directory(state: &State, id: u32) -> PathBuf {
    state.profile.join("stack-tabs").join(id.to_string())
}

/// Distinguish a binary edit workfile from a JSON stack recipe with one bounded read.
/// # Errors
/// Returns a file open or read error.
fn retouch_file(path: &Path) -> io::Result<bool> {
    pancake::retouch::Document::is_workfile(fs::File::open(path)?)
}

/// Reopen a previously saved editable tab only when it was selected.
/// # Errors
/// Returns a workfile or worker error.
fn open_edit_file(
    session: &Session,
    window: &ComponentInstance,
    path: Option<&Path>,
    originals: Option<&Path>,
) -> UiResult {
    if let Some(path) = path
        && retouch_file(path).unwrap_or(false)
    {
        session.retouch.open(
            window,
            path,
            originals,
            session.projects.profile.join("stack-results"),
        )?;
    }
    Ok(())
}
