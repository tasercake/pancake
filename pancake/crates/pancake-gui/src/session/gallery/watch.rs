//! Non-recursive filesystem notifications scoped to the current gallery viewport.

use notify::{Event, EventKind, RecursiveMode, Watcher as _};
use slint::Weak;
use slint_interpreter::ComponentInstance;
use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

/// Watched paths are replaced, never accumulated while the user scrolls.
type Paths = BTreeSet<PathBuf>;

/// A single queued wakeup and the latest requested set of paths.
pub(super) struct Monitor {
    /// Do not block the history thread on slow volume registration.
    wake: mpsc::SyncSender<()>,
    /// Coalesce successive viewports before touching the operating system.
    latest: Arc<Mutex<Paths>>,
}

impl Monitor {
    /// A failed subscription does not prevent reopening or explicit refresh.
    pub(super) fn new(window: Weak<ComponentInstance>) -> Self {
        let (wake, receiver) = mpsc::sync_channel(1);
        let latest = Arc::new(Mutex::new(Paths::new()));
        let requested = Arc::clone(&latest);
        let _worker = std::thread::Builder::new()
            .name("pancake-locations".into())
            .spawn(move || {
                let checked = Arc::clone(&requested);
                let queued = Arc::new(AtomicBool::new(false));
                let Ok(mut watcher) =
                    notify::recommended_watcher(move |event: notify::Result<Event>| {
                        let Ok(event) = event else { return };
                        if !matches!(
                            event.kind,
                            EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(_)
                        ) || !checked
                            .lock()
                            .is_ok_and(|paths| event.paths.iter().any(|p| paths.contains(p)))
                            || queued.swap(true, Ordering::Relaxed)
                        {
                            return;
                        }
                        let sent = Arc::clone(&queued);
                        let _posted = window.upgrade_in_event_loop(move |window| {
                            sent.store(false, Ordering::Relaxed);
                            let _refreshed = window.invoke("refresh-recents", &[]);
                        });
                    })
                else {
                    return;
                };
                let mut watching = Paths::new();
                for () in receiver {
                    let Ok(paths) = requested.lock().map(|paths| paths.clone()) else {
                        break;
                    };
                    let parents: Paths = paths
                        .iter()
                        .filter_map(|path| path.parent().map(PathBuf::from))
                        .collect();
                    for path in watching.difference(&parents) {
                        let _removed = watcher.unwatch(path);
                    }
                    watching.retain(|p| parents.contains(p));
                    for path in parents {
                        if !watching.contains(&path)
                            && watcher.watch(&path, RecursiveMode::NonRecursive).is_ok()
                        {
                            let _new = watching.insert(path);
                        }
                    }
                }
            });
        Self { wake, latest }
    }

    /// Watch the named entries and their representative sources only.
    pub(super) fn replace(&self, visits: &[super::Visit]) {
        if let Ok(mut latest) = self.latest.lock() {
            *latest = visits
                .iter()
                .flat_map(|item| std::iter::once(item.path.clone()).chain(item.source.clone()))
                .collect();
            let _queued = self.wake.try_send(());
        }
    }
}
