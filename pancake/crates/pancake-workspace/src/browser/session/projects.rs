//! Browser persistence and tab selection over the shared stack project model.

use pancake::{
    config::DevicePreference,
    project::{Batch, Capture, Geometry, Phase, Project, Recipe, group_brackets},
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
    /// Whether the next waiting item should start on completion.
    continuing: bool,
    /// Frozen batch or ordinary stack recipe and exact generation.
    work: Option<(u32, Recipe, Option<usize>)>,
    /// Last session write requested from the host.
    write: Cell<u32>,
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
            continuing: false,
            work: None,
            write: Cell::new(0),
        })
    }

    /// Render the exact project and queue states.
    /// # Errors
    /// Returns a Slint binding error.
    pub(super) fn show(&self, window: &ComponentInstance) -> UiResult {
        ui::show(window, &self.profile.batch, self.continuing)
    }

    /// Whether closing this tab removes an unfinished stack from the queue.
    pub(super) fn active_is_queued(&self) -> bool {
        self.profile
            .batch
            .active()
            .is_some_and(|id| ui::is_queued(&self.profile.batch, id))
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

    /// Whether a separate tab has numerical or edit data in the worker.
    pub(super) fn has_inactive(&self) -> bool {
        !self.inactive.is_empty()
    }

    /// Active project identity for persist and edit routing.
    /// # Errors
    /// Returns a session with no active document.
    fn active(&self) -> Result<u32, String> {
        self.profile
            .batch
            .active()
            .ok_or_else(|| "Open a stack project first.".into())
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
    match action.as_str() {
        "pause-queue" => {
            session.projects.continuing = false;
            persist(session, window)
        }
        "remove" => {
            session.projects.profile.batch.remove_job(id)?;
            persist(session, window)
        }
        _ if !ui::can_switch(window)? => Ok(()),
        "select" => select(session, window, id),
        "new" => open(
            session,
            window,
            vec![(Project::new(UNTITLED, Recipe::default()), Vec::new())],
        ),
        "close" => request_close(session, window, id),
        "import" => session.open(window, "open-brackets", None),
        "relink" => session.open(window, "relink-stack", None),
        "save" => save(session, window),
        "variant" => variant(session, window, usize::try_from(id)?),
        "queue" | "queue-all" => enqueue(session, window, action == "queue-all"),
        "retry" => {
            session.projects.profile.batch.retry(id)?;
            persist(session, window)
        }
        "run-queue" => {
            sync(session, window)?;
            session.projects.continuing = true;
            next(session, window)
        }
        _ => Err("Unknown stack project command.".into()),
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
        activate(session, window, None, id)?;
    }
    persist(session, window)
}

/// Open one standalone recipe saved from either graphical host or the CLI.
/// # Errors
/// Returns an invalid workfile or a failed tab activation.
pub(super) fn open_file(session: &mut Session, window: &ComponentInstance, file: &str) -> UiResult {
    let project = Project::decode(file.as_bytes())?;
    open(session, window, vec![(project, Vec::new())])?;
    text(
        window,
        "stack-status",
        "Relink the originals to rerun this saved stack",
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
    open(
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
) -> UiResult {
    let index: BTreeMap<_, _> = sources
        .into_iter()
        .map(|source| (source.path.clone(), source))
        .collect();
    let projects = group_brackets(index.keys().cloned())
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
    let count = projects.len();
    open(session, window, projects)?;
    text(
        window,
        "stack-status",
        &format!("Opened {count} bracket projects"),
    )
}

/// Resolve original links from a deliberately selected folder.
/// # Errors
/// Returns a missing or ambiguous source name or an invalid workspace binding.
pub(super) fn relink(
    session: &mut Session,
    window: &ComponentInstance,
    sources: Vec<Source>,
) -> UiResult {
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
    let settings = ui::capture(window, doc.recipe.settings)?;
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
    text(window, "queue-save-status", "Saving queue…")?;
    send(
        &session.host,
        &json!({ "type": "store-stack-session", "state": serialized, "ids": needed, "write": write }),
    )?;
    send(
        &session.host,
        &json!({ "type": "unsaved-project-tabs", "value": session.projects.inactive.values().any(|tab| tab.retouch.dirty()) }),
    )?;
    session.projects.show(window)
}

/// Confirm that the latest queue snapshot and its source files were committed.
/// # Errors
/// Returns a failed accessibility binding.
pub(super) fn acknowledge(session: &Session, window: &ComponentInstance, write: u32) -> UiResult {
    if session.projects.write.get() == write {
        text(window, "queue-save-status", "Saved on this device")?;
    }
    Ok(())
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
    session.projects.profile.batch.select(id)?;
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
) -> UiResult {
    sync(session, window)?;
    let old = session.projects.active()?;
    let mut batch = session.projects.profile.batch.clone();
    let mut all = session.projects.profile.sources.clone();
    let reuse = session.sources.is_empty()
        && session.jobs.id_at(0).is_none()
        && !session.retouch.active()
        && batch.tab(old)?.document.recipe.frames.is_empty()
        && items
            .iter()
            .any(|(project, _)| !project.recipe.frames.is_empty());
    let mut first = None;
    for (project, files) in items {
        let id = if reuse && first.is_none() {
            *batch.project_mut(old)? = project;
            old
        } else {
            batch.open(project)?
        };
        let _stored = all.insert(id, files);
        let _first = first.get_or_insert(id);
    }
    let id = first.ok_or("Choose a folder containing a bracket of two or more photos.")?;
    batch.select(id)?;
    session.projects.profile = Profile {
        batch,
        sources: all,
    };
    activate(session, window, Some(old), id)?;
    persist(session, window)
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
        for (index, variant) in document.variants.iter().enumerate() {
            let originals = variant
                .recipe
                .included_paths()
                .filter_map(|path| files.iter().find(|file| file.link() == path).cloned())
                .collect();
            if let Some(entry) = session.jobs.stored(&session.host, variant, originals)? {
                if let Some(image) = Jobs::project_ids(std::slice::from_ref(&entry)).next() {
                    let _associated = session.projects.images.insert((id, index), image);
                }
                next.results.push(entry);
            }
        }
        next
    };
    session.manual_order = true;
    view::clear_image(window)?;
    session.install_sources(window, sources)?;
    ui::restore(window, document.recipe.settings)?;
    session
        .jobs
        .install_project(window, &session.host, next.results)?;
    session.retouch = next.retouch;
    window.set_property("retouch-active", session.retouch.active().into())?;
    window.set_property("retouch-ready", false.into())?;
    if session.retouch.active() {
        session.retouch.resize(window, &session.host)?;
    }
    session.retouch.notify_unsaved(&session.host)?;
    Ok(())
}

/// Close a background tab in place, or show it when a save decision is needed.
/// # Errors
/// Returns an invalid project or a failed workspace transition.
fn request_close(session: &mut Session, window: &ComponentInstance, id: u32) -> UiResult {
    use super::Transition;

    let current = session.projects.active()?;
    if current == id {
        return session.request_transition(window, Transition::CloseProject(None));
    }
    let batch = &session.projects.profile.batch;
    let tab = batch.tab(id)?;
    let needs_review = session.projects.inactive.get(&id).map_or_else(
        || {
            tab.document
                .variants
                .iter()
                .any(|variant| variant.backing.is_some())
        },
        |inactive| {
            inactive.retouch.dirty()
                || inactive
                    .results
                    .iter()
                    .any(|result| !result.has_fused_copy())
        },
    );
    if needs_review || ui::is_queued(batch, id) {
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
    let _forgotten = session.projects.profile.sources.remove(&id);
    session.projects.images.retain(|(owner, _), _| *owner != id);
    send(
        &session.host,
        &json!({
            "type": "drop-results", "ids": Jobs::project_ids(results).collect::<Vec<_>>(),
            "documents": editor.document_ids(),
        }),
    )
}

/// Clear the contents of the active legacy workspace after confirmation.
/// # Errors
/// Returns an active queue job or a profile update failure.
pub(super) fn reset(session: &mut Session, window: &ComponentInstance) -> UiResult {
    let id = session.projects.active()?;
    session.projects.profile.batch.remove_job(id)?;
    *session.projects.profile.batch.project_mut(id)? = Project::new(UNTITLED, Recipe::default());
    let _old = session.projects.profile.sources.remove(&id);
    session.projects.images.retain(|(owner, _), _| *owner != id);
    persist(session, window)
}

/// Persist the current manifest without changing the browser's normal save permissions.
/// # Errors
/// Returns an invalid project or browser dispatch error.
fn save(session: &mut Session, window: &ComponentInstance) -> UiResult {
    sync(session, window)?;
    let project = &session
        .projects
        .profile
        .batch
        .tab(session.projects.active()?)?
        .document;
    let serialized = String::from_utf8(project.encode()?)?;
    let name = format!("{}.pancake", project.name.replace(['/', '\\', ':'], "-"));
    send(
        &session.host,
        &json!({ "type": "save-stack-project", "name": name, "state": serialized }),
    )
}

/// Submit a bracket snapshot, which can survive a reload before the run starts.
/// # Errors
/// Returns an invalid bracket or a browser persistence error.
fn enqueue(session: &mut Session, window: &ComponentInstance, all: bool) -> UiResult {
    sync(session, window)?;
    let active = session.projects.active()?;
    let batch = &mut session.projects.profile.batch;
    let ids = if all {
        batch
            .tabs()
            .iter()
            .filter(|tab| tab.document.recipe.validate_stack().is_ok())
            .filter(|tab| {
                !batch.jobs().iter().any(|job| {
                    job.project == tab.id && matches!(job.phase, Phase::Waiting | Phase::Running)
                })
            })
            .map(|tab| tab.id)
            .collect()
    } else {
        vec![active]
    };
    for id in ids {
        batch.enqueue(id)?;
    }
    window.set_property("queue-visible", true.into())?;
    persist(session, window)
}

/// Start ordinary processing with the same immutable recipe that the queue uses.
/// # Errors
/// Returns invalid or missing originals or worker startup failure.
pub(super) fn start(session: &mut Session, window: &ComponentInstance) -> UiResult {
    sync(session, window)?;
    let recipe = session
        .projects
        .profile
        .batch
        .tab(session.projects.active()?)?
        .document
        .recipe
        .clone();
    launch(session, window, recipe, None)
}

/// Supply a retained render's frozen bracket when first entering Retouch.
#[must_use]
pub(super) fn edit_recipe(session: &Session, worker: u32) -> Option<Project> {
    let id = session.projects.active().ok()?;
    let (_, variant) = session
        .projects
        .images
        .iter()
        .find_map(|(&(owner, variant), &image)| {
            (owner == id && worker == image).then_some((owner, variant))
        })?;
    let mut doc = session
        .projects
        .profile
        .batch
        .tab(id)
        .ok()?
        .document
        .clone();
    doc.recipe = doc.variants.get(variant)?.recipe.clone();
    Some(doc)
}

/// Reopen a named render, or re-run it if the current origin lacks its backing.
/// # Errors
/// Returns an invalid variant or unavailable originals.
fn variant(session: &mut Session, window: &ComponentInstance, variant: usize) -> UiResult {
    let id = session.projects.active()?;
    if let Some(&image) = session.projects.images.get(&(id, variant))
        && let Some(index) = (0..)
            .map_while(|index| session.jobs.id_at(index).map(|id| (index, id)))
            .find_map(|(index, id)| (id == image).then_some(index))
    {
        return session.select_result(window, index);
    }
    let recipe = session
        .projects
        .profile
        .batch
        .tab(id)?
        .document
        .variants
        .get(variant)
        .ok_or("Choose a saved render.")?
        .recipe
        .clone();
    launch(session, window, recipe, Some(variant))
}

/// Resolve each frozen source against this origin's saved File identities.
/// # Errors
/// Returns missing source permission or an invalid generation.
fn launch(
    session: &mut Session,
    window: &ComponentInstance,
    mut recipe: Recipe,
    variant: Option<usize>,
) -> UiResult {
    recipe.validate_stack()?;
    let id = session.projects.active()?;
    let files = session
        .projects
        .profile
        .sources
        .get(&id)
        .map_or(&[][..], Vec::as_slice);
    let sources = recipe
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
        .collect::<Result<Vec<_>, _>>()?;
    recipe.settings.device = DevicePreference::Gpu;
    recipe.settings.gpu_id = None;
    session.jobs.start_with(
        window,
        &session.host,
        &sources,
        false,
        Some(recipe.settings),
    )?;
    let worker = session
        .jobs
        .active_id()
        .ok_or("The browser worker could not start this stack.")?;
    session.projects.work = Some((worker, recipe, variant));
    Ok(())
}

/// Advance from terminal worker events only.
/// # Errors
/// Returns a storage or tab transition error.
fn next(session: &mut Session, window: &ComponentInstance) -> UiResult {
    while session.projects.continuing {
        let Some(entry) = session.projects.profile.batch.start_next()? else {
            session.projects.continuing = false;
            break;
        };
        select(session, window, entry.project)?;
        persist(session, window)?;
        match launch(session, window, entry.recipe, None) {
            Ok(()) => return Ok(()),
            Err(error) => session
                .projects
                .profile
                .batch
                .finish(entry.project, Phase::Failed(error.to_string()))?,
        }
    }
    persist(session, window)
}

/// Consume only terminal events for the recipe admitted to the worker.
/// # Errors
/// Returns malformed geometry, stale work, or browser persistence failure.
pub(super) fn finished(
    session: &mut Session,
    window: &ComponentInstance,
    serialized: &str,
) -> UiResult {
    let Some((worker, _, _)) = session.projects.work.as_ref() else {
        return Ok(());
    };
    let event: Json = serde_json::from_str(serialized)?;
    let kind = event.get("type").and_then(Json::as_str).unwrap_or_default();
    if event.get("id").and_then(Json::as_u64) != Some(u64::from(*worker))
        || !matches!(kind, "result" | "cancelled" | "stack-error")
    {
        return Ok(());
    }
    let (worker, recipe, rerun) = session
        .projects
        .work
        .take()
        .ok_or("The stack recipe was lost.")?;
    let id = session.projects.active()?;
    let phase = if kind == "result" {
        record(session, id, worker, recipe, rerun, &event)?;
        Phase::Complete
    } else if kind == "cancelled" {
        session.projects.continuing = false;
        Phase::Waiting
    } else {
        Phase::Failed(
            event
                .get("message")
                .and_then(Json::as_str)
                .unwrap_or("The stack failed.")
                .into(),
        )
    };
    if session
        .projects
        .profile
        .batch
        .jobs()
        .iter()
        .any(|entry| entry.project == id && entry.phase == Phase::Running)
    {
        session.projects.profile.batch.finish(id, phase)?;
        return next(session, window);
    }
    persist(session, window)
}

/// Record the exact submitted recipe and confirmed result geometry.
/// # Errors
/// Returns invalid or oversized worker metadata.
fn record(
    session: &mut Session,
    id: u32,
    worker: u32,
    recipe: Recipe,
    rerun: Option<usize>,
    event: &Json,
) -> UiResult {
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
                embedded_profile: event
                    .get("embeddedProfile")
                    .and_then(Json::as_bool)
                    .unwrap_or_default(),
            })
        })
        .transpose()?;
    let doc = session.projects.profile.batch.project_mut(id)?;
    let ordinal = if let Some(index) = rerun {
        let variant = doc
            .variants
            .get_mut(index)
            .ok_or("Saved render was removed.")?;
        variant.geometry = geometry;
        index
    } else {
        doc.add_variant(
            doc.next_render_name(recipe.settings.method),
            recipe,
            geometry,
        )?;
        doc.variants.len().saturating_sub(1)
    };
    doc.variants
        .get_mut(ordinal)
        .ok_or("Could not record the finished stack.")?
        .backing = event
        .get("backing")
        .and_then(Json::as_str)
        .map(str::to_owned);
    let _recorded = session.projects.images.insert((id, ordinal), worker);
    Ok(())
}
