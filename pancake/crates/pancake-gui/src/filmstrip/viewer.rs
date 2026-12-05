//! Decode interactive previews independently of the visible thumbnail band.

use std::collections::VecDeque;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use pancake::image_io::decode;
use slint::{ComponentHandle as _, Weak};
use slint_interpreter::{ComponentInstance, Value};

use crate::preview::{ImageKey, Preview, PreviewRaster};
use crate::show_error;

/// Keep only four viewer-size rasters (at most 64 MiB) ready for revisits.
const CACHE_SIZE: usize = 4;

/// Viewer selections and transient mouse previews share a priority decoder.
#[derive(Debug)]
pub(super) struct SourceViewer(Arc<Mailbox>);

impl SourceViewer {
    /// Start the event-driven decoder before accepting input.
    /// # Errors
    /// Returns a thread startup error.
    pub(super) fn new(window: &ComponentInstance) -> Result<Self, Box<dyn Error>> {
        let mailbox = Arc::new(Mailbox::default());
        let receiver = Arc::clone(&mailbox);
        let weak = window.as_weak();
        let _thread = thread::Builder::new()
            .name("pancake-source-preview".into())
            .spawn(move || decode_requests(&receiver, &weak))?;
        Ok(Self(mailbox))
    }

    /// Commit a frame, reusing its hover raster if it has already arrived.
    /// # Errors
    /// Returns a workspace binding or preview queue error.
    pub(super) fn select(
        &self,
        window: &ComponentInstance,
        index: i32,
        path: &Path,
    ) -> Result<(), Box<dyn Error>> {
        let preview = if showing(window, "hovered-source", index) {
            window.get_property("hover-preview")?
        } else if showing(window, "selected-source", index) {
            window.get_property("source-preview")?
        } else {
            Preview::default().into_source()
        };
        self.hover(window, None)?;
        window.set_property("source-preview", preview)?;
        window.set_property("selected-source", index.into())?;
        self.0.submit(Target::Selected, Some((index, path)))?;
        Ok(())
    }

    /// Follow the pointer without replacing the committed preview or selection.
    /// # Errors
    /// Returns a workspace binding or preview queue error.
    pub(super) fn hover(
        &self,
        window: &ComponentInstance,
        frame: Option<(i32, &Path)>,
    ) -> Result<(), Box<dyn Error>> {
        let frame = frame.filter(|(index, _)| !showing(window, "selected-source", *index));
        let index = frame.map_or(-1_i32, |(index, _)| index);
        if !showing(window, "hovered-source", index) {
            window.set_property("hover-preview", Preview::default().into_source())?;
            window.set_property("hovered-source", index.into())?;
            self.0.submit(Target::Hover, frame)?;
        }
        Ok(())
    }

    /// Return the viewer to a result or the empty workspace.
    /// # Errors
    /// Returns a workspace binding or preview queue error.
    pub(super) fn clear(&self, window: &ComponentInstance) -> Result<(), Box<dyn Error>> {
        self.hover(window, None)?;
        self.0.submit(Target::Selected, None)?;
        window.set_property("selected-source", (-1_i32).into())?;
        window.set_property("source-preview", Preview::default().into_source())?;
        Ok(())
    }

    /// Invalidate reused ordinals and release the previous collection's cached rasters.
    /// # Errors
    /// Returns a workspace binding or preview queue error.
    pub(super) fn reset(&self, window: &ComponentInstance) -> Result<(), Box<dyn Error>> {
        self.0.reset()?;
        self.clear(window)
    }
}

impl Drop for SourceViewer {
    fn drop(&mut self) {
        if let Ok(mut state) = self.0.state.lock() {
            state.closed = true;
            self.0.ready.notify_one();
        }
    }
}

/// The two independent intents, with committed selection scheduled first.
#[derive(Clone, Copy, Debug)]
enum Target {
    /// A frame chosen by click or keyboard.
    Selected,
    /// The most recent mouse preview.
    Hover,
}

/// One source and the catalog revision that gave its ordinal meaning.
#[derive(Debug)]
struct Request {
    /// Source ordinal in the current workspace.
    index: i32,
    /// Absolute path recorded when the request was submitted.
    path: PathBuf,
    /// Invalidates old results after replacing or reordering the source list.
    revision: u64,
}

/// Pending work is coalesced independently for clicks and hovers.
#[derive(Debug, Default)]
struct Pending {
    /// Newest committed selection, if any.
    selected: Option<Request>,
    /// Newest transient preview, if any.
    hover: Option<Request>,
    /// Drop the cache before reading more sources.
    reset: bool,
    /// The owning workspace was dropped.
    closed: bool,
}

/// Wake the interactive decoder only on changes.
#[derive(Debug, Default)]
struct Mailbox {
    /// At most two pending preview requests in addition to the active decode.
    state: Mutex<Pending>,
    /// Signals new input, catalog replacement, or closure.
    ready: Condvar,
    /// Only this source catalog can receive decoded pixels.
    revision: AtomicU64,
}

/// The next action scheduled on the preview worker.
enum Work {
    /// Release rasters from the old catalog.
    Reset,
    /// Decode or reuse a requested preview.
    Preview(Request),
}

impl Mailbox {
    /// Replace or discard the request that has yet to be consumed.
    /// # Errors
    /// Returns a poisoned synchronization state error.
    fn submit(&self, target: Target, frame: Option<(i32, &Path)>) -> Result<(), &'static str> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "The preview queue is unavailable.")?;
        let request = frame.map(|(index, path)| Request {
            index,
            path: path.to_path_buf(),
            revision: self.revision.load(Ordering::Acquire),
        });
        match target {
            Target::Selected => state.selected = request,
            Target::Hover => state.hover = request,
        }
        drop(state);
        if frame.is_some() {
            self.ready.notify_one();
        }
        Ok(())
    }

    /// Invalidate pending deliveries even if a decode cannot yet be interrupted.
    /// # Errors
    /// Returns a poisoned synchronization state error.
    fn reset(&self) -> Result<(), &'static str> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "The preview queue is unavailable.")?;
        let _previous = self.revision.fetch_add(1, Ordering::AcqRel);
        state.selected = None;
        state.hover = None;
        state.reset = true;
        drop(state);
        self.ready.notify_one();
        Ok(())
    }

    /// Sleep until the next scheduled preview or catalog change.
    fn receive(&self) -> Option<Work> {
        let state = self.state.lock().ok()?;
        let mut state = self
            .ready
            .wait_while(state, |state| {
                !state.closed && !state.reset && state.selected.is_none() && state.hover.is_none()
            })
            .ok()?;
        if state.closed {
            None
        } else if std::mem::take(&mut state.reset) {
            Some(Work::Reset)
        } else {
            state
                .selected
                .take()
                .or_else(|| state.hover.take())
                .map(Work::Preview)
        }
    }
}

/// Cache display rasters by the current file stamp, so modified sources reload.
/// # Errors
/// Returns a metadata, decode, or raster sampling error.
fn load(
    path: &Path,
    cache: &mut VecDeque<(ImageKey, PreviewRaster)>,
) -> Result<PreviewRaster, String> {
    let key = ImageKey::source(path)?;
    if let Some(position) = cache.iter().position(|(identity, _)| *identity == key)
        && let Some(entry) = cache.remove(position)
    {
        let raster = entry.1.clone();
        cache.push_back(entry);
        return Ok(raster);
    }
    let raster = PreviewRaster::viewer(&decode(path)?)?;
    if cache.len() == CACHE_SIZE {
        let _evicted = cache.pop_front();
    }
    cache.push_back((key, raster.clone()));
    Ok(raster)
}

/// Post finished rasters to the UI thread without waiting for a frame or timer.
fn decode_requests(mailbox: &Arc<Mailbox>, window: &Weak<ComponentInstance>) {
    let mut cache = VecDeque::new();
    while let Some(work) = mailbox.receive() {
        let Work::Preview(request) = work else {
            cache.clear();
            continue;
        };
        let preview = load(&request.path, &mut cache);
        if request.revision != mailbox.revision.load(Ordering::Acquire) {
            continue;
        }
        let delivery = Arc::clone(mailbox);
        if window
            .upgrade_in_event_loop(move |window| {
                if request.revision == delivery.revision.load(Ordering::Acquire)
                    && let Err(error) = publish(&window, request.index, preview)
                {
                    show_error(&window, &error.to_string());
                }
            })
            .is_err()
        {
            return;
        }
    }
}

/// Check that a queued preview still belongs to what the user is viewing.
fn showing(window: &ComponentInstance, property: &str, index: i32) -> bool {
    window
        .get_property(property)
        .is_ok_and(|value| value == Value::from(index))
}

/// Upgrade the active frame, including a hover that was committed during decode.
/// # Errors
/// Returns the committed frame's decode error or a workspace binding error.
fn publish(
    window: &ComponentInstance,
    index: i32,
    preview: Result<PreviewRaster, String>,
) -> Result<(), Box<dyn Error>> {
    if showing(window, "selected-source", index) {
        window.set_property("source-preview", preview?.into_preview().into_source())?;
    } else if showing(window, "hovered-source", index)
        && let Ok(preview) = preview
    {
        window.set_property("hover-preview", preview.into_preview().into_source())?;
    }
    Ok(())
}

/// Clicks take priority over the latest hover and catalog changes revoke both work slots.
/// # Errors
/// Returns a synchronization error or a stale delivery contract violation.
#[cfg(test)]
#[test]
fn preview_requests_prioritize_clicks_and_invalidate_old_ordinals() -> Result<(), &'static str> {
    let mailbox = Mailbox::default();
    mailbox.submit(Target::Hover, Some((1_i32, Path::new("first.png"))))?;
    mailbox.submit(Target::Hover, Some((2_i32, Path::new("latest.png"))))?;
    mailbox.submit(Target::Selected, Some((0_i32, Path::new("clicked.png"))))?;
    let Some(Work::Preview(clicked)) = mailbox.receive() else {
        return Err("Click was not queued.");
    };
    let Some(Work::Preview(hovered)) = mailbox.receive() else {
        return Err("Latest hover was not queued.");
    };
    if clicked.index != 0_i32 || hovered.index != 2_i32 {
        return Err("Hover traffic delayed a click or retained a superseded frame.");
    }
    mailbox.submit(Target::Hover, Some((3_i32, Path::new("old.png"))))?;
    mailbox.reset()?;
    mailbox.submit(
        Target::Selected,
        Some((0_i32, Path::new("replacement.png"))),
    )?;
    if !matches!(mailbox.receive(), Some(Work::Reset)) {
        return Err("Cache reset must precede a new catalog's preview.");
    }
    let Some(Work::Preview(replacement)) = mailbox.receive() else {
        return Err("Replacement was not queued.");
    };
    if replacement.revision == clicked.revision || replacement.path != Path::new("replacement.png")
    {
        return Err("A reused ordinal still belongs to the previous source catalog.");
    }
    Ok(())
}
