//! Native history bindings and bounded background reads.

mod watch;

use super::{
    Preview, Session, UiResult, import_chosen_folder, ordinal, projects, render_recent, show_error,
};
use crate::{
    history::{RecentFolders, Visit},
    preview::PreviewRaster,
    sources::folder_files,
};
use pancake_workspace::gallery::{self, Entry};
use pancake_workspace::{presentation::text, recovery::Problem};
use slint::{ComponentHandle as _, Weak};
use slint_interpreter::{ComponentInstance, Value};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
    mpsc,
};

/// The coordinator pages SQLite without waiting on removable media. Two
/// decoders share the visible work, independently of the foreground open.
#[derive(Debug)]
pub(super) struct Decoder {
    /// Revision shared with the workers.
    revision: Arc<AtomicUsize>,
    /// One lightweight message per changed viewport.
    requests: mpsc::Sender<(usize, usize, usize)>,
    /// One reversible removal, preserving original sort position.
    pub(super) removed: Option<Visit>,
    /// A cancelled read loses its completion slot immediately.
    pending: Option<Pending>,
    /// Limit outstanding blocking filesystem calls after cancellation.
    readers: Arc<AtomicUsize>,
}

/// One thumbnail request, independent of other locations in the viewport.
struct Task {
    /// Generation of the gallery model.
    generation: usize,
    /// Ordinal in the current visible band.
    index: usize,
    /// Path and thumbnail hints.
    item: Visit,
    /// Whether a last-known preview is already displayed.
    cached: bool,
}

impl Decoder {
    /// Start bounded background workers, released with the session.
    /// # Errors
    /// Returns a thread startup error.
    pub(super) fn new(window: &ComponentInstance, profile: &Path) -> UiResult<Self> {
        let (requests, receiver) = mpsc::channel::<(usize, usize, usize)>();
        let revision = Arc::new(AtomicUsize::new(0));
        let current = Arc::clone(&revision);
        let weak = window.as_weak();
        let queue = Arc::new(Mutex::new(std::collections::VecDeque::<Task>::new()));
        let mut workers = Vec::new();
        let monitor = watch::Monitor::new(weak.clone());
        let profile = profile.to_owned();
        for _ in 0_u8..2 {
            let (wake, ready) = mpsc::sync_channel(1);
            workers.push(wake);
            let queue = Arc::clone(&queue);
            let weak = weak.clone();
            let current = Arc::clone(&current);
            let profile = profile.clone();
            let _worker = std::thread::Builder::new()
                .name("pancake-cover".into())
                .spawn(move || {
                    let Ok(history) = RecentFolders::open(&profile) else {
                        return;
                    };
                    for () in ready {
                        while let Some(task) = queue.lock().ok().and_then(|mut q| q.pop_front()) {
                            if current.load(Ordering::Relaxed) == task.generation {
                                decode(&weak, &current, &history, &task);
                            }
                        }
                    }
                })?;
        }
        let _worker = std::thread::Builder::new()
            .name("pancake-gallery".into())
            .spawn(move || {
                let Ok(history) = RecentFolders::open(&profile) else {
                    return;
                };
                for (generation, start, count) in receiver {
                    if generation != current.load(Ordering::Relaxed) {
                        continue;
                    }
                    let Ok(visits) = history.page(start, count) else {
                        let _posted = weak.upgrade_in_event_loop(|window| notice(&window));
                        continue;
                    };
                    monitor.replace(&visits);
                    publish(&weak, &current, generation, start, &visits, &history);
                    let mut tasks = std::collections::VecDeque::new();
                    for (index, item) in visits.into_iter().enumerate() {
                        if current.load(Ordering::Relaxed) != generation {
                            break;
                        }
                        let cached = history.cached(&item);
                        let shown = cached.is_some();
                        if let Some(raster) = cached {
                            deliver(&weak, &current, generation, index, item.id, raster);
                        }
                        tasks.push_back(Task {
                            generation,
                            index,
                            item,
                            cached: shown,
                        });
                    }
                    if let Ok(mut pending) = queue.lock() {
                        *pending = tasks;
                    }
                    for worker in &workers {
                        let _sent = worker.try_send(());
                    }
                }
            })?;
        Ok(Self {
            revision,
            requests,
            removed: None,
            pending: None,
            readers: Arc::new(AtomicUsize::new(0)),
        })
    }
}

/// Probe only the target to classify availability. Never infer it from its cover.
/// # Errors
/// Returns a typed access problem and the original cause.
fn access(path: &Path, project: bool) -> Result<(), (Problem, String)> {
    let metadata = path.metadata().map_err(|e| {
        let mut problem = Problem::from_io(&e);
        if problem == Problem::Missing
            && path.starts_with("/Volumes")
            && path
                .ancestors()
                .find(|p| p.parent() == Some(Path::new("/Volumes")))
                .is_some_and(|p| !p.exists())
        {
            problem = Problem::Offline;
        }
        if cfg!(target_os = "macos")
            && problem == Problem::Missing
            && let Some(name) = path.file_name().and_then(|name| name.to_str())
            && path.with_file_name(format!(".{name}.icloud")).is_file()
        {
            problem = Problem::Cloud;
        }
        (problem, e.to_string())
    })?;
    if project && !metadata.is_file() || !project && !metadata.is_dir() {
        return Err((
            Problem::Missing,
            "The item at this location has a different type.".into(),
        ));
    }
    if project {
        std::fs::File::open(path).map(|_| ())
    } else {
        std::fs::read_dir(path).map(|_| ())
    }
    .map_err(|e| (Problem::from_io(&e), e.to_string()))
}

/// Keep cached pixels on failure. Only the latest viewport can publish a change.
fn decode(
    weak: &Weak<ComponentInstance>,
    revision: &Arc<AtomicUsize>,
    history: &RecentFolders,
    task: &Task,
) {
    let item = &task.item;
    let generation = task.generation;
    let key = item.id.to_string();
    let error = access(&item.path, item.project).err();
    let picture = if !task.cached || (error.is_none() && !history.fresh(item)) {
        preview(item, history.profile())
    } else {
        None
    };
    if revision.load(Ordering::Relaxed) != generation {
        return;
    }
    let available = picture.is_some() || task.cached;
    if let Some(raster) = picture {
        let _cached = history.cache(item.id, &raster);
        deliver(weak, revision, generation, task.index, item.id, raster);
    }
    let current = Arc::clone(revision);
    let _posted = weak.upgrade_in_event_loop(move |window| {
        if current.load(Ordering::Relaxed) != generation {
            return;
        }
        let (label, message, details) = match error {
            Some((problem, details)) => (problem.label(), problem.message(), details),
            None if !available => ("Preview unavailable", "", String::new()),
            None => ("", "", String::new()),
        };
        let _updated = gallery::state(&window, &key, label, message, &details);
    });
}

/// Try the cached render first, then a real source. Missing media leaves a labeled card.
fn preview(visit: &Visit, profile: &Path) -> Option<PreviewRaster> {
    if let Some(result) = &visit.result
        && let Ok(raster) = PreviewRaster::source(result, [320, 240])
    {
        return Some(raster);
    }
    if let Some(path) = &visit.source
        && let Ok(raster) = PreviewRaster::source(path, [320, 240])
    {
        return Some(raster);
    }
    if visit.project {
        return None;
    }
    crate::sources::cover_candidates(&visit.path, profile)
        .ok()?
        .into_iter()
        .filter(|path| Some(path) != visit.source.as_ref())
        .take(3)
        .find_map(|path| PreviewRaster::source(&path, [320, 240]).ok())
}

/// Transfer only current rasters onto the Slint thread.
fn deliver(
    weak: &Weak<ComponentInstance>,
    revision: &Arc<AtomicUsize>,
    generation: usize,
    index: usize,
    id: i64,
    raster: PreviewRaster,
) {
    let current = Arc::clone(revision);
    let _posted = weak.upgrade_in_event_loop(move |window| {
        if current.load(Ordering::Relaxed) == generation {
            let Preview { picture, .. } = raster.into_preview();
            let _painted =
                gallery::cover(&window, "recent-options", index, &id.to_string(), picture);
        }
    });
}

/// Publish titles in one event without waiting for any of the originals.
fn publish(
    weak: &Weak<ComponentInstance>,
    revision: &Arc<AtomicUsize>,
    generation: usize,
    start: usize,
    visits: &[Visit],
    history: &RecentFolders,
) {
    let entries = visits
        .iter()
        .map(|visit| Entry {
            id: visit.id.to_string(),
            title: visit
                .path
                .file_name()
                .unwrap_or(visit.path.as_os_str())
                .to_string_lossy()
                .into_owned(),
            detail: history.caption(visit).unwrap_or_default(),
            project: visit.project,
            location: crate::desktop_menu::shell_path(&visit.path)
                .to_string_lossy()
                .into_owned(),
        })
        .collect();
    let current = Arc::clone(revision);
    let _posted = weak.upgrade_in_event_loop(move |window| {
        if current.load(Ordering::Relaxed) == generation
            && let Err(error) = gallery::recents(&window, start, entries)
        {
            show_error(&window, &error.to_string());
        }
    });
}

/// Enqueue only bounds. Even a jump to the final row never scans the index on the UI thread.
/// # Errors
/// Returns invalid bounds or a stopped worker.
pub(super) fn request(
    session: &mut Session,
    window: &ComponentInstance,
    args: &[Value],
) -> UiResult {
    let start = ordinal(args.first())?;
    let end = ordinal(args.get(1))?;
    let decoder = &session.gallery;
    let generation = decoder
        .revision
        .fetch_add(1, Ordering::Relaxed)
        .wrapping_add(1);
    if decoder
        .requests
        .send((generation, start, end.saturating_sub(start)))
        .is_err()
    {
        notice(window);
    }
    Ok(())
}

/// An open attempt owns its reply slot. Cancellation drops the slot from the UI.
#[derive(Debug)]
struct Pending {
    /// Original shortcut, if any.
    id: Option<i64>,
    /// User-selected location.
    path: PathBuf,
    /// Worker reply delivered by the desktop event channel.
    ready: Arc<Mutex<Option<ReadResult>>>,
}

/// Validated input waiting to be installed.
#[derive(Debug)]
enum Input {
    /// Accessible originals and an import summary.
    Folder(crate::sources::FolderImport),
    /// Validated workfile with its original links checked off the UI thread.
    Project {
        /// Readable project recipe.
        document: Box<pancake::project::Project>,
        /// Includes a Retouch document.
        edit: bool,
        /// One or more links need attention.
        missing: bool,
    },
}

/// Send only plain data across the thread boundary.
type ReadResult = Result<Input, (Problem, String)>;

/// Validate the file or directory off the UI thread.
/// # Errors
/// Returns an actionable category and the original diagnostic.
fn read(path: &Path, profile: &Path, project: bool) -> ReadResult {
    access(path, project)?;
    if project {
        return projects::read_project(path)
            .map(|(item, edit)| Input::Project {
                missing: item.recipe.frames.iter().any(|frame| !frame.path.is_file()),
                document: Box::new(item),
                edit,
            })
            .map_err(|error| {
                let details = error.to_string();
                let problem = if details == Problem::Version.message() {
                    Problem::Version
                } else {
                    Problem::Invalid
                };
                (problem, details)
            });
    }
    let mut imported =
        folder_files(path, profile).map_err(|error| (Problem::Unavailable, error))?;
    let mut sources = crate::sources::Sources::default();
    sources
        .add(&imported.files)
        .map_err(|error| (Problem::Unavailable, error))?;
    imported.files = sources.paths().to_vec();
    Ok(Input::Folder(imported))
}

/// Start a cancellable read. Late completions have no authority over another tab.
/// # Errors
/// Returns a worker startup error.
pub(super) fn start(
    session: &mut Session,
    window: &ComponentInstance,
    id: Option<i64>,
    path: &Path,
    project: bool,
) -> UiResult {
    if session.gallery.pending.is_some() {
        return Ok(());
    }
    let readers = Arc::clone(&session.gallery.readers);
    if readers.load(Ordering::Relaxed) >= 2 {
        return Err("Waiting for storage to respond. Try again after reconnecting.".into());
    }
    let weak = window.as_weak();
    let ready = Arc::new(Mutex::new(None));
    let reply = Arc::clone(&ready);
    let profile = session.history.profile().to_owned();
    let source = path.to_owned();
    let _before = readers.fetch_add(1, Ordering::Relaxed);
    let _worker = std::thread::Builder::new()
        .name("pancake-open".into())
        .spawn(move || {
            let result = read(&source, &profile, project);
            let _after = readers.fetch_sub(1, Ordering::Relaxed);
            super::publish_desktop_action(&weak, &reply, result);
        })
        .inspect_err(|_| {
            let _after = session.gallery.readers.fetch_sub(1, Ordering::Relaxed);
        })?;
    session.gallery.pending = Some(Pending {
        id,
        path: path.to_owned(),
        ready,
    });
    window.set_property("host-busy", true.into())?;
    text(window, "error-message", "")?;
    text(window, "opening-recent", &title(path))
}

/// Consume only the current read. Failed and cancelled replacements keep the old shortcut.
/// # Errors
/// Returns a binding or tab activation error.
pub(super) fn finish(session: &mut Session, window: &ComponentInstance) -> UiResult {
    let ready = session
        .gallery
        .pending
        .as_ref()
        .and_then(|op| op.ready.lock().ok()?.take());
    let Some(result) = ready else { return Ok(()) };
    let Some(pending) = session.gallery.pending.take() else {
        return Ok(());
    };
    window.set_property("host-busy", false.into())?;
    text(window, "opening-recent", "")?;
    let path = &pending.path;
    if let Ok(Input::Folder(imported)) = &result
        && imported.files.is_empty()
    {
        let skips = &imported.skipped;
        let Some(id) = pending.id else {
            return pancake_workspace::recovery::empty_folder(window, skips);
        };
        let issue = if skips.unreadable > 0 {
            Problem::Unavailable
        } else if skips.subfolders > 0 {
            Problem::Subfolders
        } else if skips.exports > 0 {
            Problem::Exports
        } else {
            Problem::Empty
        };
        return gallery::failed(window, &id.to_string(), issue, &skips.message(true));
    }
    match result {
        Err((problem, details)) => {
            if let Some(id) = pending.id {
                return gallery::failed(window, &id.to_string(), problem, &details);
            }
            text(window, "error-message", problem.message())?;
            return text(
                window,
                "error-details",
                &format!("{}\n{details}", path.display()),
            );
        }
        Ok(Input::Folder(imported)) => import_chosen_folder(session, window, path, &imported)?,
        Ok(Input::Project {
            document,
            edit,
            missing,
        }) => {
            if !projects::select_existing(session, window, path)? {
                projects::install_project(session, window, path, *document, edit)?;
                window.set_property("originals-missing", missing.into())?;
            }
        }
    }
    if let Some(id) = pending.id
        && session.history.replaced(id, path)
    {
        let _old = session.history.remove(id)?;
        render_recent(window, &session.history)?;
    }
    Ok(())
}

/// Use a new target only if the selected workfile or folder opens successfully.
/// # Errors
/// Returns an expired identity or invalid request.
pub(super) fn locate(
    session: &mut Session,
    window: &ComponentInstance,
    id: i64,
    path: &Path,
) -> UiResult {
    let item = session.history.lookup(id)?;
    start(session, window, Some(id), path, item.project)
}

/// Open the exact requested item through its existing workflow.
/// # Errors
/// Returns missing history or normal project import errors.
pub(super) fn open(session: &mut Session, window: &ComponentInstance, args: &[Value]) -> UiResult {
    let [Value::String(id)] = args else {
        return Err("Choose a recent project.".into());
    };
    let visit = session.history.lookup(id.parse()?)?;
    if visit.project && projects::select_existing(session, window, &visit.path)? {
        return Ok(());
    }
    start(session, window, Some(visit.id), &visit.path, visit.project)
}

/// Handle menu and keyboard actions by stable identifier.
/// # Errors
/// Returns an invalid selector, picker error, or history failure.
pub(super) fn command(
    session: &mut Session,
    window: &ComponentInstance,
    args: &[Value],
) -> UiResult {
    let [Value::String(action), Value::String(key)] = args else {
        return Err("Choose an item.".into());
    };
    match action.as_str() {
        "cancel" => {
            if session.gallery.pending.take().is_some() {
                window.set_property("host-busy", false.into())?;
                text(window, "opening-recent", "")?;
            }
            return Ok(());
        }
        "undo" => {
            if let Some(item) = &session.gallery.removed {
                session.history.undo(item)?;
            }
            session.gallery.removed = None;
            text(window, "recent-removed", "")?;
        }
        "remove" => {
            let removed = session.history.remove(key.parse()?)?;
            text(window, "recent-removed", &title(&removed.path))?;
            session.gallery.removed = Some(removed);
        }
        "locate" => {
            let item = session.history.lookup(key.parse()?)?;
            let picker = if item.project {
                super::Picker::Project
            } else {
                super::Picker::Folder
            };
            return session.open_file_panel(window, picker, super::FileRequest::Locate(item.id));
        }
        "reveal" => {
            let item = session.history.lookup(key.parse()?)?;
            if let Err(error) = crate::desktop_menu::reveal(&item.path) {
                return gallery::failed(window, key, Problem::Unavailable, &error);
            }
            return Ok(());
        }
        "refresh" => {
            session.history.invalidate(key.parse()?)?;
        }
        _ => return Err("Unknown recent item action.".into()),
    }
    render_recent(window, &session.history)
}

/// Retain a readable name even for a volume root.
fn title(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

/// History failures should not invalidate an open document or completed save.
pub(super) fn notice(window: &ComponentInstance) {
    let _shown = text(
        window,
        "history-notice",
        "Recent history couldn’t be updated. Check storage and permissions.",
    );
}

/// A history failure cannot undo a completed save or block a pending transition.
pub(super) fn remember_project(session: &mut Session, window: &ComponentInstance, path: &Path) {
    let result = session
        .results
        .last()
        .map(|entry| entry.stack.snapshot().1.with_extension("png"));
    let source = session.sources.paths().first().map(PathBuf::as_path);
    let saved = session.history.project(path, source, result.as_deref());
    if saved.is_err() || render_recent(window, &session.history).is_err() {
        notice(window);
    }
}
