//! Native history bindings and a single coalescing preview decoder.

use super::{
    Preview, Session, UiResult, import_chosen_folder, ordinal, projects, render_recent, show_error,
};
use crate::{
    history::{RecentFolders, Visit},
    preview::PreviewRaster,
    sources::folder_files,
};
use pancake_workspace::gallery::{self, Entry};
use slint::{ComponentHandle as _, Weak};
use slint_interpreter::{ComponentInstance, Value};
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
    mpsc,
};

/// A newer viewport invalidates queued work and any in-flight response.
#[derive(Debug)]
pub(super) struct Decoder {
    /// Revision shared with the worker.
    revision: Arc<AtomicUsize>,
    /// One lightweight message per changed viewport.
    requests: mpsc::Sender<(usize, usize, usize)>,
}

impl Decoder {
    /// Start one background reader, released with the session.
    /// # Errors
    /// Returns a thread startup error.
    pub(super) fn new(window: &ComponentInstance, profile: &Path) -> UiResult<Self> {
        let (requests, receiver) = mpsc::channel::<(usize, usize, usize)>();
        let revision = Arc::new(AtomicUsize::new(0));
        let current = Arc::clone(&revision);
        let weak = window.as_weak();
        let history = RecentFolders::open(profile)?;
        let _worker = std::thread::Builder::new()
            .name("pancake-gallery".into())
            .spawn(move || {
                let mut cache = std::collections::BTreeMap::new();
                for (generation, start, count) in receiver {
                    if generation != current.load(Ordering::Relaxed) {
                        continue;
                    }
                    let visits = match history.page(start, count) {
                        Ok(visits) => visits,
                        Err(error) => {
                            let _shown = weak.upgrade_in_event_loop(move |window| {
                                show_error(&window, &error.to_string());
                            });
                            continue;
                        }
                    };
                    publish(&weak, &current, generation, start, &visits);
                    cache.retain(|(id, result), _| {
                        visits
                            .iter()
                            .any(|visit| visit.id == *id && visit.result == *result)
                    });
                    for (index, visit) in visits.iter().enumerate() {
                        if current.load(Ordering::Relaxed) != generation {
                            break;
                        }
                        let Some(raster) = cache
                            .entry((visit.id, visit.result.clone()))
                            .or_insert_with(|| preview(visit, history.profile()))
                            .clone()
                        else {
                            continue;
                        };
                        deliver(&weak, &current, generation, index, visit.id, raster);
                    }
                }
            })?;
        Ok(Self { revision, requests })
    }
}

/// Try the cached render first, then a real source. Missing media leaves a labeled card.
fn preview(visit: &Visit, profile: &Path) -> Option<PreviewRaster> {
    if let Some(result) = &visit.result
        && let Ok(raster) = PreviewRaster::source(result, [320, 240])
    {
        return Some(raster);
    }
    let source = visit.source.clone().or_else(|| {
        if visit.project {
            return None;
        }
        folder_files(&visit.path, profile)
            .ok()?
            .files
            .into_iter()
            .next()
    })?;
    PreviewRaster::source(&source, [320, 240]).ok()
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
            detail: if visit.project { "Project" } else { "Folder" }.into(),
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
pub(super) fn request(session: &mut Session, _: &ComponentInstance, args: &[Value]) -> UiResult {
    let start = ordinal(args.first())?;
    let end = ordinal(args.get(1))?;
    let decoder = &session.gallery;
    let generation = decoder
        .revision
        .fetch_add(1, Ordering::Relaxed)
        .wrapping_add(1);
    decoder
        .requests
        .send((generation, start, end.saturating_sub(start)))?;
    Ok(())
}

/// Open the exact requested item through the existing project or folder workflow.
/// # Errors
/// Returns missing history or normal project import errors.
pub(super) fn open(session: &mut Session, window: &ComponentInstance, args: &[Value]) -> UiResult {
    let [Value::String(id)] = args else {
        return Err("Choose a recent project.".into());
    };
    let visit = session.history.lookup(id.parse()?)?;
    if visit.project {
        projects::open_file(session, window, &visit.path)
    } else {
        import_chosen_folder(session, window, &visit.path)
    }
}

/// A history failure cannot undo a completed save or block a pending transition.
pub(super) fn remember_project(session: &mut Session, window: &ComponentInstance, path: &Path) {
    let result = session
        .results
        .last()
        .map(|entry| entry.stack.snapshot().1.with_extension("png"));
    let source = session
        .sources
        .paths()
        .first()
        .map(std::path::PathBuf::as_path);
    let saved = session.history.project(path, source, result.as_deref());
    if let Err(error) = saved
        .map_err(Into::into)
        .and_then(|()| render_recent(window, &session.history))
    {
        show_error(
            window,
            &format!("Could not update recent projects. {error}"),
        );
    }
}
