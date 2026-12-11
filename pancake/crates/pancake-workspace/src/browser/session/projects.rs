//! Browser persistence and tab selection over the shared stack project model.

use pancake::{
    config::{DevicePreference, JobSettings},
    project::{Batch, Capture, Geometry, Project, Recipe, review_brackets},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use slint_interpreter::{ComponentInstance, Value};
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use super::{
    Session, Source,
    jobs::{Jobs, Retained},
    retouch, send,
};
use crate::{
    presentation::{self as view, UiResult, text},
    projects as ui,
};

mod batch;
pub(super) use batch::record_output as record_batch_output;
pub(super) use batch::{
    acknowledge, invalidate_outputs, pause_for_error, receive as receive_batch, write_failed,
};

/// First launch needs an obvious place to import a bracket.
const UNTITLED: &str = "Untitled stack";

/// JSON companion to browser-owned File records stored on this origin.
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    /// Shared recipe catalog with frozen submissions.
    batch: Batch,
    /// Browser file identities that can be restored from `IndexedDB`.
    sources: BTreeMap<u32, Vec<Source>>,
}

/// Window-local controllers switched alongside a project document.
#[derive(Default)]
struct Inactive {
    /// Worker images and their export receipts.
    results: Vec<Retained>,
    /// Editor snapshots and current view.
    retouch: retouch::Retouch,
}

/// Browser-owned project session and pending job ticket.
pub(super) struct State {
    /// Persistent browser session.
    profile: Profile,
    /// Tab-specific delivery and edit state.
    inactive: BTreeMap<u32, Inactive>,
    /// Worker IDs for variants restored or computed in this page.
    images: BTreeMap<(u32, usize), u32>,
    /// Confirmed file handles associated with completed queue jobs on this page.
    batch_receipts: BTreeMap<u32, u32>,
    /// Replaced Stack drafts for the open projects.
    restore_history: ui::RestoreHistory,
    /// Unfinished settings across tab switches.
    drafts: ui::SettingsDrafts,
    /// Portable recipes successfully written during this session.
    saved: BTreeMap<u32, Project>,
    /// The exact recipe awaiting the browser's save response.
    saving: Option<(u32, Project)>,
    /// Shared inspector state.
    desk: ui::BatchView,
    /// Independent background generation and persisted admission handshake.
    background: Option<batch::Ticket>,
    /// A stage-only write whose confirmation should reach the user.
    stage_write: Option<u32>,
    /// Selected submission if a relink picker is in progress.
    relink_job: Option<u32>,
    /// Frozen batch or ordinary stack recipe and exact generation.
    work: Option<SubmittedRender>,
    /// Last session write requested from the host.
    write: Cell<u32>,
}

/// Identifies the exact browser job and its intended saved result.
struct SubmittedRender {
    /// Active worker generation.
    worker: u32,
    /// Frozen source order and settings.
    recipe: Recipe,
    /// Existing variant receiving rebuilt pixels.
    rebuilding: Option<usize>,
}

impl State {
    /// Create a single stack tab before browser storage finishes opening.
    /// # Errors
    /// Returns an invalid initial document.
    pub(super) fn new() -> Result<Self, String> {
        let mut profile = Profile::default();
        let _id = profile
            .batch
            .open(Project::new(UNTITLED, Recipe::default()))?;
        Ok(Self {
            profile,
            inactive: BTreeMap::new(),
            images: BTreeMap::new(),
            batch_receipts: BTreeMap::new(),
            restore_history: ui::RestoreHistory::default(),
            drafts: ui::SettingsDrafts::default(),
            saved: BTreeMap::new(),
            saving: None,
            desk: ui::BatchView::default(),
            background: None,
            stage_write: None,
            relink_job: None,
            work: None,
            write: Cell::new(0),
        })
    }

    /// Render the exact project and queue states.
    /// # Errors
    /// Returns a Slint binding error.
    pub(super) fn show(&self, window: &ComponentInstance) -> UiResult {
        ui::show(window, &self.profile.batch, &self.desk)
    }

    /// Files needed after changing the active project.
    pub(super) fn files(&self) -> impl Iterator<Item = u32> + '_ {
        self.profile
            .sources
            .values()
            .flatten()
            .map(|source| source.id)
            .chain(
                self.inactive
                    .values()
                    .flat_map(|tab| Jobs::project_files(&tab.results)),
            )
    }

    /// Retain confirmed file handles while they still represent a queued output.
    pub(super) fn batch_receipt_ids(&self) -> impl Iterator<Item = u32> + '_ {
        self.batch_receipts.keys().copied()
    }

    /// Active project identity for persist and edit routing.
    /// # Errors
    /// Returns a session with no active document.
    pub(super) fn active(&self) -> Result<u32, String> {
        self.profile
            .batch
            .active()
            .ok_or_else(|| "Open a project with a bracket first.".into())
    }
}

/// Apply tab, batch and project-file commands.
/// # Errors
/// Returns a stale selection or browser storage, binding or worker error.
pub(super) fn command(
    session: &mut Session,
    window: &ComponentInstance,
    args: &[Value],
) -> UiResult {
    let (action, id) = ui::command(args)?;
    if matches!(action.as_str(), "batch-pause" | "batch-stop") {
        session.projects.desk.continuing = false;
        if action == "batch-stop" {
            return batch::stop(session, window);
        }
        return session.projects.show(window);
    }
    if !ui::can_switch(window)? {
        return Ok(());
    }
    match action.as_str() {
        "select" => select(session, window, id),
        "new" => open(
            session,
            window,
            vec![(Project::new(UNTITLED, Recipe::default()), Vec::new())],
        )
        .map(|_| ()),
        "close" => request_close(session, window, id),
        "import" => session.open(window, "open-brackets", None),
        "relink" => {
            session.projects.relink_job = None;
            session.open(window, "relink-stack", None)
        }
        "save" => save(session, window, false),
        "save-desktop" => save(session, window, true),
        "restore-settings" => restore_result(session, window, usize::try_from(id)?),
        "rebuild-result" => rebuild_result(session, window, usize::try_from(id)?),
        "undo-settings" => undo_settings(session, window),
        "delete-result" => delete_result(session, window, usize::try_from(id)?),
        action if action.starts_with("batch-") => batch::command(session, window, action, id),
        _ => Err("Unknown project command.".into()),
    }
}

/// Restore a saved session after the host has loaded its file handles.
/// # Errors
/// Returns an invalid profile or a failed view activation.
pub(super) fn restore(
    session: &mut Session,
    window: &ComponentInstance,
    serialized: &str,
) -> UiResult {
    if serialized.is_empty() || !session.sources.is_empty() {
        return Ok(());
    }
    let mut profile: Profile = serde_json::from_str(serialized)?;
    profile.batch = Batch::decode(&serde_json::to_vec(&profile.batch)?)?;
    if let Some(id) = profile.batch.active() {
        session.projects.profile = profile;
        session.projects.restore_history = ui::RestoreHistory::default();
        activate(session, window, None, id)?;
    }
    persist(session, window)
}

/// Open project metadata saved from either graphical host or the CLI.
/// # Errors
/// Returns an invalid workfile or a failed tab activation.
pub(super) fn open_file(session: &mut Session, window: &ComponentInstance, file: &str) -> UiResult {
    let project = Project::decode(file.as_bytes())?;
    let opened = open(session, window, vec![(project, Vec::new())])?;
    if let Some(&id) = opened.first() {
        let project = session.projects.profile.batch.tab(id)?.document.clone();
        let _previous = session.projects.saved.insert(id, project);
    }
    text(
        window,
        "stack-status",
        "Relink originals to continue this project.",
    )
}

/// Restore the recipe embedded in an editable workfile without replacing its editor.
/// # Errors
/// Returns invalid workfile metadata or a browser write error.
pub(super) fn adopt_edit_recipe(
    session: &mut Session,
    window: &ComponentInstance,
    serialized: &str,
) -> UiResult {
    let id = session.projects.active()?;
    let mut doc = Project::decode(serialized.as_bytes())?;
    for variant in &mut doc.variants {
        variant.backing = None;
    }
    ui::restore(window, doc.recipe.settings)?;
    *session.projects.profile.batch.project_mut(id)? = doc;
    persist(session, window)
}

/// Isolate a binary edit workfile from all other Retouch documents.
/// # Errors
/// Returns an invalid project title or unavailable worker identity.
pub(super) fn open_editor(
    session: &mut Session,
    window: &ComponentInstance,
    filename: &str,
) -> UiResult<u32> {
    let title = Path::new(filename)
        .file_stem()
        .map_or(UNTITLED, |name| name.to_str().unwrap_or(UNTITLED));
    let _opened = open(
        session,
        window,
        vec![(Project::new(title, Recipe::default()), Vec::new())],
    )?;
    let document = session.jobs.request_id()?;
    window.set_property("retouch-busy", true.into())?;
    session.retouch.expect_open(document);
    Ok(document)
}

/// Group real folder imports by the shared containing-directory rule.
/// # Errors
/// Returns an empty batch, too many tabs, or an invalid browser file.
pub(super) fn import(
    session: &mut Session,
    window: &ComponentInstance,
    sources: Vec<Source>,
    leaves: Vec<PathBuf>,
) -> UiResult {
    let index: BTreeMap<_, _> = sources
        .into_iter()
        .map(|source| (source.path.clone(), source))
        .collect();
    let report = review_brackets(index.keys().cloned(), leaves);
    let items = report
        .projects
        .into_iter()
        .map(|project| {
            let sources = project
                .recipe
                .frames
                .iter()
                .filter_map(|frame| index.get(&frame.path).cloned())
                .collect();
            (project, sources)
        })
        .collect::<Vec<_>>();
    let opened = if items.is_empty() {
        Vec::new()
    } else {
        open(session, window, items)?
    };
    session.projects.desk.imported(opened, report.skipped);
    window.set_property("batch-visible", true.into())?;
    session.release_files()?;
    persist(session, window)
}

/// Open one chosen directory in its own project, keeping other brackets intact.
/// # Errors
/// Returns an invalid bracket or unavailable project tab.
pub(super) fn open_folder(
    session: &mut Session,
    window: &ComponentInstance,
    mut sources: Vec<Source>,
) -> UiResult {
    pancake::config::order_sources(&mut sources, |source| &source.path);
    let title = sources
        .first()
        .and_then(|source| source.path.parent())
        .and_then(Path::file_name)
        .filter(|name| !name.is_empty())
        .map_or_else(
            || UNTITLED.to_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
    let recipe = Recipe::new(
        sources.iter().map(|source| source.link().to_path_buf()),
        JobSettings::default(),
    );
    let _opened = open(
        session,
        window,
        vec![(Project::new(title, recipe), sources)],
    )?;
    Ok(())
}

/// Open one fully downloaded sample using its published capture order.
///
/// # Errors
/// Returns an invalid bracket, exhausted tab capacity or failed workspace binding.
pub(super) fn open_sample(
    session: &mut Session,
    window: &ComponentInstance,
    title: String,
    sources: Vec<Source>,
) -> UiResult {
    let recipe = Recipe::new(
        sources.iter().map(|source| source.link().to_path_buf()),
        JobSettings::default(),
    );
    recipe.validate_stack()?;
    let _opened = open(
        session,
        window,
        vec![(Project::new(title, recipe), sources)],
    )?;
    Ok(())
}

/// Resolve original links from a deliberately selected folder.
/// # Errors
/// Returns a missing or ambiguous source name or an invalid workspace binding.
pub(super) fn relink(
    session: &mut Session,
    window: &ComponentInstance,
    sources: Vec<Source>,
) -> UiResult {
    if let Some(job) = session.projects.relink_job.take() {
        return batch::relink(session, window, job, sources);
    }
    let id = session.projects.active()?;
    let project = &session.projects.profile.batch.tab(id)?.document;
    let mut by_name = BTreeMap::new();
    for source in sources {
        let previous = by_name.insert(source.name.clone(), source);
        if previous.is_some() {
            return Err("Choose the exact bracket folder. Two files share the same name.".into());
        }
    }
    let mut resolved = Vec::new();
    let mut used = BTreeSet::new();
    for frame in project.recipe.frames.iter().chain(
        project
            .variants
            .iter()
            .flat_map(|variant| &variant.recipe.frames),
    ) {
        if !used.insert(&frame.path) {
            continue;
        }
        let name = frame
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("A source does not have a usable file name.")?;
        let mut file = by_name
            .remove(name)
            .ok_or_else(|| format!("Choose a folder containing {name}."))?;
        file.recipe_path = Some(frame.path.clone());
        file.excluded = !frame.included;
        resolved.push(file);
    }
    let active = project
        .recipe
        .frames
        .iter()
        .filter_map(|frame| {
            resolved
                .iter()
                .find(|file| file.link() == frame.path)
                .cloned()
        })
        .collect();
    let _previous = session.projects.profile.sources.insert(id, resolved);
    session.manual_order = true;
    session.install_sources(window, active)?;
    persist(session, window)
}

/// Persist the visible recipe and its file IDs after explicit edits.
/// # Errors
/// Returns invalid stack fields, profile or host storage errors.
pub(super) fn sync(session: &mut Session, window: &ComponentInstance) -> UiResult {
    let id = session.projects.active()?;
    let queued = session
        .projects
        .profile
        .batch
        .jobs()
        .iter()
        .filter(|entry| entry.project == id)
        .flat_map(|entry| entry.recipe.included_paths().map(Path::to_path_buf))
        .collect::<BTreeSet<_>>();
    let doc = session.projects.profile.batch.project_mut(id)?;
    if session.sources.is_empty() && !doc.recipe.frames.is_empty() {
        return persist(session, window);
    }
    let mut known = BTreeSet::new();
    for source in &mut session.sources {
        if !known.insert(source.link().to_path_buf()) {
            source.recipe_path = Some(PathBuf::from(format!(
                "capture-{}/{}",
                source.id, source.name
            )));
            let _unique = known.insert(source.link().to_path_buf());
        }
    }
    let settings = session
        .projects
        .drafts
        .capture(window, id, doc.recipe.settings)?;
    doc.recipe = Recipe {
        frames: session
            .sources
            .iter()
            .map(|source| Capture {
                path: source.link().to_path_buf(),
                included: !source.excluded,
            })
            .collect(),
        settings,
    };
    if doc.name == UNTITLED
        && let Some(source) = session.sources.first()
    {
        let name = source
            .path
            .parent()
            .and_then(Path::file_name)
            .or_else(|| source.path.file_stem());
        if let Some(name) = name {
            doc.name = name.to_string_lossy().into_owned();
        }
    }
    let files = session.projects.profile.sources.entry(id).or_default();
    files.retain(|source| {
        queued.contains(source.link())
            || session
                .projects
                .restore_history
                .references(id, source.link())
            || doc.variants.iter().any(|variant| {
                variant
                    .recipe
                    .frames
                    .iter()
                    .any(|frame| source.link() == frame.path)
            })
    });
    for source in &session.sources {
        if !files.iter().any(|existing| existing.id == source.id) {
            files.push(source.clone());
        }
    }
    persist(session, window)
}

/// Apply the inspector to the current bracket for a preview, proof, or project save.
/// # Errors
/// Returns a missing project or invalid inspector setting.
pub(super) fn settings(
    session: &Session,
    window: &ComponentInstance,
    device: DevicePreference,
) -> UiResult<JobSettings> {
    let projects = &session.projects;
    let active = projects.profile.batch.tab(projects.active()?)?;
    view::settings(
        window,
        JobSettings {
            device,
            gpu_id: None,
            ..active.document.recipe.settings
        },
    )
}

/// Use the current automatic framing controls independently of blend inputs.
/// # Errors
/// Returns an invalid project or framing binding.
pub(super) fn framing_settings(
    session: &Session,
    window: &ComponentInstance,
) -> UiResult<JobSettings> {
    let projects = &session.projects;
    let active = projects.profile.batch.tab(projects.active()?)?;
    view::framing_settings(
        window,
        JobSettings {
            device: DevicePreference::Gpu,
            gpu_id: None,
            ..active.document.recipe.settings
        },
    )
}

/// Copy the saved draft before a source edit.
/// # Errors
/// Returns a missing active project.
pub(super) fn source_edit_before(session: &Session) -> UiResult<Recipe> {
    let id = session.projects.active()?;
    Ok(session
        .projects
        .profile
        .batch
        .tab(id)?
        .document
        .recipe
        .clone())
}

/// Keep previous source grants alive until the edit can be undone.
/// # Errors
/// Returns a missing active project or recipe.
pub(super) fn remember_source_edit(session: &mut Session, mut before: Recipe) -> UiResult {
    let id = session.projects.active()?;
    let current = &session.projects.profile.batch.tab(id)?.document.recipe;
    let after = Recipe {
        frames: session
            .sources
            .iter()
            .map(|file| Capture {
                path: file.link().to_path_buf(),
                included: !file.excluded,
            })
            .collect(),
        settings: current.settings,
    };
    before.settings = current.settings;
    session.projects.restore_history.record(id, before, &after);
    Ok(())
}

/// Record an explicit removal, including when the user removed the last original.
/// # Errors
/// Returns invalid recipe or storage data.
pub(super) fn removed_sources(session: &mut Session, window: &ComponentInstance) -> UiResult {
    if session.sources.is_empty() {
        let id = session.projects.active()?;
        session
            .projects
            .profile
            .batch
            .project_mut(id)?
            .recipe
            .frames
            .clear();
    }
    sync(session, window)?;
    session.release_files()
}

/// Publish session state and needed files as one browser transaction.
/// # Errors
/// Returns an invalid profile or browser dispatch failure.
fn persist(session: &Session, window: &ComponentInstance) -> UiResult {
    let profile = &session.projects.profile;
    let _validated = profile.batch.encode()?;
    let serialized = serde_json::to_string(profile)?;
    if serialized.len() > pancake::project::MAX_DOCUMENT_BYTES {
        return Err("The stack session exceeds its metadata limit.".into());
    }
    let needed: BTreeSet<_> = session
        .projects
        .files()
        .chain(session.sources.iter().map(|source| source.id))
        .collect();
    let write = session
        .projects
        .write
        .get()
        .checked_add(1)
        .ok_or("Stack session write identity exhausted.")?;
    session.projects.write.set(write);
    send(
        &session.host,
        &json!({ "type": "store-stack-session", "state": serialized, "ids": needed, "write": write }),
    )?;
    send(
        &session.host,
        &json!({ "type": "unsaved-project-tabs", "value": session.projects.inactive.values().any(|tab| tab.retouch.dirty()) }),
    )?;
    let retained = session
        .projects
        .images
        .iter()
        .filter_map(|(&(owner, variant), &worker)| {
            (profile.batch.active() == Some(owner)).then_some(())?;
            Some((variant, session.jobs.index_of(worker)?))
        });
    ui::show_results(
        window,
        &profile.batch,
        retained,
        &session.projects.restore_history,
    )?;
    session.projects.show(window)
}

/// Preserve the active document before installing a different one.
/// # Errors
/// Returns an invalid tab or a storage or workspace error.
pub(super) fn select(session: &mut Session, window: &ComponentInstance, id: u32) -> UiResult {
    let old = session.projects.active()?;
    if old == id {
        return Ok(());
    }
    sync(session, window)?;
    session.projects.profile.batch.reopen(id)?;
    activate(session, window, Some(old), id)?;
    persist(session, window)
}

/// Stage an entire batch before moving the active tab.
/// # Errors
/// Returns exceeded capacity or an invalid bracket.
fn open(
    session: &mut Session,
    window: &ComponentInstance,
    items: Vec<(Project, Vec<Source>)>,
) -> UiResult<Vec<u32>> {
    sync(session, window)?;
    let old = session.projects.active()?;
    let mut batch = session.projects.profile.batch.clone();
    let mut all = session.projects.profile.sources.clone();
    let current = &batch.tab(old)?.document;
    let reuse = session.sources.is_empty()
        && session.jobs.id_at(0).is_none()
        && !session.retouch.active()
        && current.recipe.frames.is_empty()
        && current.variants.is_empty()
        && items
            .iter()
            .any(|(project, _)| !project.recipe.frames.is_empty());
    let mut opened = Vec::new();
    for (project, files) in items {
        let id = if reuse && opened.is_empty() {
            *batch.project_mut(old)? = project;
            old
        } else {
            batch.open(project)?
        };
        let _stored = all.insert(id, files);
        opened.push(id);
    }
    let id = *opened
        .first()
        .ok_or("Choose a folder containing a bracket of two or more photos.")?;
    batch.select(id)?;
    session.projects.profile = Profile {
        batch,
        sources: all,
    };
    if reuse {
        session.projects.restore_history.discard(old);
    }
    activate(session, window, Some(old), id)?;
    persist(session, window)?;
    Ok(opened)
}

/// Install one tab without disposing of other worker-owned images or editor revisions.
/// # Errors
/// Returns an invalid result, binding or browser dispatch error.
fn activate(
    session: &mut Session,
    window: &ComponentInstance,
    old: Option<u32>,
    id: u32,
) -> UiResult {
    let document = session.projects.profile.batch.tab(id)?.document.clone();
    let previous = Inactive {
        results: session.jobs.take_project(),
        retouch: std::mem::take(&mut session.retouch),
    };
    if let Some(old) = old.filter(|old| *old != id) {
        let _old = session.projects.inactive.insert(old, previous);
    }
    let files = session
        .projects
        .profile
        .sources
        .get(&id)
        .map_or(&[][..], Vec::as_slice);
    let sources = document
        .recipe
        .frames
        .iter()
        .filter_map(|frame| {
            let mut file = files.iter().find(|file| file.link() == frame.path)?.clone();
            file.excluded = !frame.included;
            Some(file)
        })
        .collect();
    let next = if let Some(next) = session.projects.inactive.remove(&id) {
        next
    } else {
        let mut next = Inactive::default();
        for index in 0..document.variants.len() {
            if let Some(entry) = register_variant(session, id, index)? {
                next.results.push(entry);
            }
        }
        next
    };
    session.manual_order = true;
    view::clear_image(window)?;
    session.install_sources(window, sources)?;
    ui::restore(window, document.recipe.settings)?;
    session.projects.drafts.restore(window, id)?;
    session
        .jobs
        .install_project(window, &session.host, next.results)?;
    session.retouch = next.retouch;
    window.set_property("retouch-active", session.retouch.active().into())?;
    window.set_property("retouch-standalone", session.retouch.has_workfile().into())?;
    window.set_property("retouch-ready", false.into())?;
    if session.retouch.active() {
        session.retouch.resize(window, &session.host)?;
    }
    session.retouch.notify_unsaved(&session.host)?;
    Ok(())
}

/// Register an on-disk result without changing a displayed preview.
/// # Errors
/// Returns a missing variant or invalid worker registry.
fn register_variant(session: &mut Session, id: u32, index: usize) -> UiResult<Option<Retained>> {
    let variant = session
        .projects
        .profile
        .batch
        .tab(id)?
        .document
        .variants
        .get(index)
        .ok_or("Missing saved stack result.")?;
    let files = session
        .projects
        .profile
        .sources
        .get(&id)
        .map_or(&[][..], Vec::as_slice);
    let originals = variant
        .recipe
        .included_paths()
        .filter_map(|path| files.iter().find(|file| file.link() == path).cloned())
        .collect();
    let stored = session.jobs.stored(&session.host, variant, originals)?;
    if let Some(entry) = &stored
        && let Some(image) = Jobs::project_ids(std::slice::from_ref(entry)).next()
    {
        let _recorded = session.projects.images.insert((id, index), image);
    }
    Ok(stored)
}

/// Close a background tab in place, or show it when a save decision is needed.
/// # Errors
/// Returns an invalid project or a failed workspace transition.
fn request_close(session: &mut Session, window: &ComponentInstance, id: u32) -> UiResult {
    use super::Transition;

    let current = session.projects.active()?;
    if current == id {
        sync(session, window)?;
        return session.request_transition(window, Transition::CloseProject(None));
    }
    let batch = &session.projects.profile.batch;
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
        |tab| tab.results.iter().any(|result| !result.has_fused_copy()),
    );
    if dirty_retouch || (undelivered && !saved(session, id)) {
        select(session, window, id)?;
        return session.request_transition(window, Transition::CloseProject(Some(current)));
    }
    let closed = session.projects.inactive.remove(&id).unwrap_or_default();
    remove(session, id, &closed.results, &closed.retouch)?;
    session.release_files()?;
    persist(session, window)
}

/// Close the selected tab through the existing delivery confirmation.
/// # Errors
/// Returns a running queue entry or browser dispatch or binding errors.
pub(super) fn close(
    session: &mut Session,
    window: &ComponentInstance,
    previous: Option<u32>,
) -> UiResult {
    let id = session.projects.active()?;
    let results = session.jobs.take_project();
    let editor = std::mem::take(&mut session.retouch);
    remove(session, id, &results, &editor)?;
    if let Some(previous) = previous {
        session.projects.profile.batch.select(previous)?;
    }
    let next = if let Some(id) = session.projects.profile.batch.active() {
        id
    } else {
        session
            .projects
            .profile
            .batch
            .open(Project::new(UNTITLED, Recipe::default()))?
    };
    activate(session, window, None, next)?;
    session.release_files()?;
    persist(session, window)
}

/// Release the closed project's worker resources and its catalog references.
/// # Errors
/// Returns a running queue entry error or a failed browser dispatch.
fn remove(
    session: &mut Session,
    id: u32,
    results: &[Retained],
    editor: &retouch::Retouch,
) -> UiResult {
    session.projects.profile.batch.close(id)?;
    session.projects.restore_history.discard(id);
    session.projects.drafts.discard(id);
    let _saved = session.projects.saved.remove(&id);
    if session.projects.profile.batch.tab(id).is_err() {
        let _forgotten = session.projects.profile.sources.remove(&id);
    }
    session.projects.images.retain(|(owner, _), _| *owner != id);
    send(
        &session.host,
        &json!({
            "type": "drop-results", "ids": Jobs::project_ids(results).collect::<Vec<_>>(),
            "documents": editor.document_ids(),
        }),
    )
}

/// Persist the current manifest without changing the browser's normal save permissions.
/// # Errors
/// Returns an invalid project or browser dispatch error.
pub(super) fn save(session: &mut Session, window: &ComponentInstance, desktop: bool) -> UiResult {
    if !desktop && let Some(dirty) = session.retouch.delivery_snapshot(true) {
        return session
            .jobs
            .open_retouch_delivery(window, dirty, 7_i32, false);
    }
    ui::require_valid_settings(window)?;
    sync(session, window)?;
    let project = &session
        .projects
        .profile
        .batch
        .tab(session.projects.active()?)?
        .document;
    let mut project = project.clone();
    if desktop {
        project.recipe.settings.device = DevicePreference::Cpu;
        project.recipe.settings.gpu_id = None;
        for variant in &mut project.variants {
            variant.backing = None;
        }
    }
    let serialized = String::from_utf8(project.encode()?)?;
    let stem = project.name.replace(['/', '\\', ':'], "-");
    let name = if desktop {
        format!("{stem}-desktop.pancake")
    } else {
        format!("{stem}.pancake")
    };
    let id = session.projects.active()?;
    window.set_property("host-busy", true.into())?;
    if !desktop {
        session.projects.saving = Some((id, project));
    }
    if let Err(error) = send(
        &session.host,
        &json!({ "type": "save-project", "name": name, "state": serialized }),
    ) {
        window.set_property("host-busy", false.into())?;
        session.projects.saving = None;
        return Err(error);
    }
    Ok(())
}

/// Tell the leave prompt when the current recipe is already saved.
pub(super) fn saved(session: &Session, id: u32) -> bool {
    session
        .projects
        .saved
        .get(&id)
        .zip(session.projects.profile.batch.tab(id).ok())
        .is_some_and(|(saved, tab)| saved == &tab.document)
}

/// Accept only a confirmed write for the exact portable recipe.
/// # Errors
/// Returns a workspace binding or project transition error.
pub(super) fn finish_save(
    session: &mut Session,
    window: &ComponentInstance,
    message: &str,
    confirmed: bool,
) -> UiResult {
    window.set_property("host-busy", false.into())?;
    if let Some((id, document)) = session.projects.saving.take()
        && confirmed
    {
        let _previous = session.projects.saved.insert(id, document);
        if session.pending.is_some() {
            return session.resume_transition(window);
        }
    }
    if session.pending.is_some() {
        session.show_transition_prompt(window)?;
    }
    text(window, "stack-status", message)
}

/// Start ordinary processing with the same immutable recipe that the queue uses.
/// # Errors
/// Returns invalid or missing originals or worker startup failure.
pub(super) fn start(session: &mut Session, window: &ComponentInstance) -> UiResult {
    ui::require_valid_settings(window)?;
    sync(session, window)?;
    let id = session.projects.active()?;
    let recipe = session
        .projects
        .profile
        .batch
        .tab(id)?
        .document
        .recipe
        .clone();
    start_recipe(session, window, id, recipe, None)
}

/// Launch a partial stack without editing the active project's ordered bracket.
/// # Errors
/// Returns invalid settings, an unavailable original, or a dispatch failure.
pub(super) fn stack_selected(session: &mut Session, window: &ComponentInstance) -> UiResult {
    ui::require_valid_settings(window)?;
    sync(session, window)?;
    let paths = session
        .selection
        .indices()
        .iter()
        .filter_map(|&index| {
            session
                .sources
                .get(index)
                .map(|source| source.link().to_path_buf())
        })
        .collect::<Vec<_>>();
    let id = session.projects.active()?;
    let project = &session.projects.profile.batch.tab(id)?.document;
    let (recipe, replay) = project.selected_stack(&paths)?;
    start_recipe(session, window, id, recipe, replay.as_ref())
}

/// Freeze the exact selected recipe and optional saved geometry before dispatch.
/// # Errors
/// Returns an invalid recipe or a job dispatch error.
fn start_recipe(
    session: &mut Session,
    window: &ComponentInstance,
    id: u32,
    mut recipe: Recipe,
    replay: Option<&pancake::project::RenderReplay>,
) -> UiResult {
    recipe.validate_stack()?;
    let sources = source_files(session, id, &recipe)?;
    recipe.settings.device = DevicePreference::Gpu;
    recipe.settings.gpu_id = None;
    session
        .jobs
        .start(window, &session.host, &sources, recipe.settings, replay)?;
    let worker = session
        .jobs
        .active_id()
        .ok_or("The browser worker could not start this stack.")?;
    session.projects.work = Some(SubmittedRender {
        worker,
        recipe,
        rebuilding: None,
    });
    Ok(())
}

/// Rebuild a missing result from that variant's own file grants and frozen geometry.
/// # Errors
/// Returns a stale variant, changed or ungranted original, or unavailable worker.
fn rebuild_result(session: &mut Session, window: &ComponentInstance, index: usize) -> UiResult {
    let id = session.projects.active()?;
    if session
        .projects
        .images
        .get(&(id, index))
        .is_some_and(|worker| session.jobs.index_of(*worker).is_some())
    {
        return Ok(());
    }
    let variant = session
        .projects
        .profile
        .batch
        .tab(id)?
        .document
        .variants
        .get(index)
        .ok_or("This result is no longer available.")?;
    let replay = variant.frozen_geometry()?.replay()?;
    let recipe = variant.recipe.clone();
    let sources = source_files(session, id, &recipe)?;
    session.jobs.start(
        window,
        &session.host,
        &sources,
        recipe.settings,
        Some(&replay),
    )?;
    let worker = session
        .jobs
        .active_id()
        .ok_or("The browser worker could not rebuild this result.")?;
    session.projects.work = Some(SubmittedRender {
        worker,
        recipe,
        rebuilding: Some(index),
    });
    Ok(())
}

/// Supply a retained render's frozen bracket when first entering Retouch.
#[must_use]
pub(super) fn edit_recipe(session: &Session, worker: u32) -> Option<Project> {
    let id = session.projects.active().ok()?;
    let variant = result_variant(&session.projects, id, worker)?;
    let mut doc = session
        .projects
        .profile
        .batch
        .tab(id)
        .ok()?
        .document
        .clone();
    doc.restore_settings(variant).ok()?;
    Some(doc)
}

/// Resolve a live worker result to its immutable render in the owning project.
fn result_variant(state: &State, project: u32, worker: u32) -> Option<usize> {
    state.images.iter().find_map(|(&(owner, variant), &image)| {
        (owner == project && image == worker).then_some(variant)
    })
}

/// Apply the saved recipe and retain the previous draft for undo.
/// # Errors
/// Returns a stale result or a failed workspace update.
fn restore_result(session: &mut Session, window: &ComponentInstance, variant: usize) -> UiResult {
    let id = session.projects.active()?;
    let viewing = session
        .projects
        .images
        .get(&(id, variant))
        .and_then(|worker| session.jobs.index_of(*worker))
        .or(session
            .jobs
            .retained_id(window)?
            .and_then(|worker| session.jobs.index_of(worker)));
    let document = session.projects.profile.batch.project_mut(id)?;
    let mut previous = document.recipe.clone();
    if let Ok(settings) = view::settings(window, previous.settings) {
        previous.settings = settings;
    }
    document.restore_settings(variant)?;
    let recipe = document.recipe.clone();
    session
        .projects
        .restore_history
        .record(id, previous, &recipe);
    let originals_granted = apply_recipe(session, window, id, &recipe, viewing)?;
    persist(session, window)?;
    let status = if originals_granted {
        "Settings restored"
    } else {
        "Settings restored. Relink the stack sources to stack again."
    };
    text(window, "stack-status", status)
}

/// Restore the draft displaced by the last restore in the active project.
/// # Errors
/// Returns a failed workspace or persistence update.
fn undo_settings(session: &mut Session, window: &ComponentInstance) -> UiResult {
    let id = session.projects.active()?;
    let Some(recipe) = session.projects.restore_history.previous(id).cloned() else {
        return Ok(());
    };
    let viewing = session
        .jobs
        .retained_id(window)?
        .and_then(|worker| session.jobs.index_of(worker));
    session
        .projects
        .profile
        .batch
        .project_mut(id)?
        .recipe
        .clone_from(&recipe);
    let _originals_granted = apply_recipe(session, window, id, &recipe, viewing)?;
    session.projects.restore_history.undo(id);
    persist(session, window)?;
    text(window, "stack-status", "Settings restore undone")
}

/// Install the draft and resolve its complete source list when the browser has the files.
/// # Errors
/// Returns a failed inspector, source list, or viewer update.
fn apply_recipe(
    session: &mut Session,
    window: &ComponentInstance,
    id: u32,
    recipe: &Recipe,
    viewing: Option<usize>,
) -> UiResult<bool> {
    let files = session
        .projects
        .profile
        .sources
        .get(&id)
        .map_or(&[][..], Vec::as_slice);
    let sources = recipe
        .frames
        .iter()
        .map(|frame| {
            let mut source = files
                .iter()
                .find(|source| source.link() == frame.path)?
                .clone();
            source.excluded = !frame.included;
            Some(source)
        })
        .collect::<Option<Vec<_>>>();
    let originals_granted = sources.is_some();
    session.manual_order = true;
    session.install_sources(window, sources.unwrap_or_default())?;
    ui::restore(window, recipe.settings)?;
    if let Some(index) = viewing {
        session.select_result(window, index)?;
    }
    Ok(originals_granted)
}

/// Delete the result from its project and release its worker image and editor.
/// # Errors
/// Returns a stale result, pending delivery, or a failed workspace update.
fn delete_result(session: &mut Session, window: &ComponentInstance, variant: usize) -> UiResult {
    let id = session.projects.active()?;
    let worker = session.projects.images.get(&(id, variant)).copied();
    session.projects.profile.batch.remove_result(id, variant)?;
    session.projects.images = std::mem::take(&mut session.projects.images)
        .into_iter()
        .filter_map(|((owner, ordinal), image)| {
            let next = if owner == id {
                ui::result_after_delete(ordinal, variant)?
            } else {
                ordinal
            };
            Some(((owner, next), image))
        })
        .collect();
    if let Some(worker) = worker {
        session.retouch.forget(worker);
        session.retouch.notify_unsaved(&session.host)?;
        let viewing_result = session.jobs.retained_id(window)?.is_some();
        if let Some(index) = session.jobs.index_of(worker) {
            session.jobs.remove_result(window, &session.host, index)?;
        }
        send(
            &session.host,
            &json!({ "type": "drop-results", "ids": [worker] }),
        )?;
        if viewing_result && session.jobs.id_at(0).is_none() && !session.sources.is_empty() {
            session.select_source(window, 0, false, false)?;
        }
    }
    persist(session, window)?;
    session.release_files()?;
    text(window, "stack-status", "Result deleted")
}

/// Match each frozen source to the file permissions of its owning project.
/// # Errors
/// Returns a missing original file.
fn source_files(session: &Session, id: u32, recipe: &Recipe) -> Result<Vec<Source>, String> {
    let files = session
        .projects
        .profile
        .sources
        .get(&id)
        .map_or(&[][..], Vec::as_slice);
    recipe
        .included_paths()
        .map(|path| {
            let mut source = files
                .iter()
                .find(|source| source.link() == path)
                .cloned()
                .ok_or_else(|| format!("Relink {} before stacking.", path.display()))?;
            source.excluded = false;
            Ok::<_, String>(source)
        })
        .collect()
}

/// Consume only terminal events for the recipe admitted to the worker.
/// # Errors
/// Returns malformed geometry, stale work, or browser persistence failure.
pub(super) fn finished(
    session: &mut Session,
    window: &ComponentInstance,
    serialized: &str,
) -> UiResult {
    let Some(work) = session.projects.work.as_ref() else {
        return Ok(());
    };
    let event: Json = serde_json::from_str(serialized)?;
    let kind = event.get("type").and_then(Json::as_str).unwrap_or_default();
    if event.get("id").and_then(Json::as_u64) != Some(u64::from(work.worker))
        || !matches!(kind, "result" | "cancelled" | "stack-error")
    {
        return Ok(());
    }
    let work = session
        .projects
        .work
        .take()
        .ok_or("The bracket settings could not be recovered.")?;
    let id = session.projects.active()?;
    if kind == "result" {
        if let Some(index) = work.rebuilding {
            let variant = session
                .projects
                .profile
                .batch
                .project_mut(id)?
                .variants
                .get_mut(index)
                .ok_or("This result is no longer available.")?;
            variant.backing = event
                .get("backing")
                .and_then(Json::as_str)
                .map(str::to_owned);
            session.jobs.set_name(work.worker, &variant.name);
            let _previous = session.projects.images.insert((id, index), work.worker);
        } else {
            let _recorded = record(session, id, Some(work.worker), work.recipe, &event)?;
        }
        session.jobs.publish_results(window, &session.host)?;
        persist(session, window)?;
    }
    Ok(())
}

/// Record the exact submitted recipe and confirmed result geometry.
/// # Errors
/// Returns invalid or oversized worker metadata.
fn record(
    session: &mut Session,
    id: u32,
    worker: Option<u32>,
    recipe: Recipe,
    event: &Json,
) -> UiResult<usize> {
    let geometry: view::Geometry = serde_json::from_value(
        event
            .get("geometry")
            .cloned()
            .ok_or("Missing result geometry.")?,
    )?;
    let geometry = event
        .get("review")
        .map(|review| {
            Ok::<_, Box<dyn std::error::Error>>(Geometry {
                crop: [geometry.x, geometry.y, geometry.width, geometry.height]
                    .map(|number| usize::try_from(number).unwrap_or_default()),
                review: serde_json::from_value(review.clone())?,
                depth_bytes: usize::try_from(geometry.depth_bytes)?,
                attribution_bytes: usize::try_from(geometry.inspection_bytes)?,
                provenance: event
                    .get("provenance")
                    .filter(|value| !value.is_null())
                    .map(|value| serde_json::from_value(value.clone()))
                    .transpose()?,
                embedded_profile: event
                    .get("embeddedProfile")
                    .and_then(Json::as_bool)
                    .unwrap_or_default(),
            })
        })
        .transpose()?;
    let doc = session.projects.profile.batch.project_mut(id)?;
    doc.add_variant(doc.next_render_name(), recipe, geometry)?;
    let ordinal = doc.variants.len().saturating_sub(1);
    doc.variants
        .get_mut(ordinal)
        .ok_or("Could not record the finished stack.")?
        .backing = event
        .get("backing")
        .and_then(Json::as_str)
        .map(str::to_owned);
    if let Some(worker) = worker {
        let name = &doc
            .variants
            .get(ordinal)
            .ok_or("Missing completed render.")?
            .name;
        session.jobs.set_name(worker, name);
        let _recorded = session.projects.images.insert((id, ordinal), worker);
    }
    Ok(ordinal)
}
