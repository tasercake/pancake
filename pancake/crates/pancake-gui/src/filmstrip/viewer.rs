//! Decode interactive previews independently of the visible thumbnail band.

use std::collections::VecDeque;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use pancake::preview::AlignmentSample;
use pancake_workspace::alignment_review::{self, Request as ReviewRequest};
use slint::{ComponentHandle as _, Image, Weak};
use slint_interpreter::{ComponentInstance, Value};

use crate::preview::{ImageKey, Preview, PreviewRaster, Recent, effect_image, viewport};
use crate::show_error;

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
        size: [u32; 2],
    ) -> Result<(), Box<dyn Error>> {
        let preview = pancake_workspace::presentation::preview_for_source(window, index)?;
        self.hover(window, -1, &[], size)?;
        window.set_property("source-preview-failed", false.into())?;
        window.set_property("source-preview", preview)?;
        window.set_property("selected-source", index.into())?;
        self.0.submit(Target::Selected, Some((index, path)), size)?;
        Ok(())
    }

    /// Follow the pointer without replacing the committed preview or selection.
    /// # Errors
    /// Returns a workspace binding or preview queue error.
    pub(super) fn hover(
        &self,
        window: &ComponentInstance,
        index: i32,
        paths: &[PathBuf],
        size: [u32; 2],
    ) -> Result<(), Box<dyn Error>> {
        let ordinal = usize::try_from(index).ok();
        let frame = ordinal
            .and_then(|ordinal| paths.get(ordinal))
            .filter(|_| !showing(window, "selected-source", index))
            .map(|path| (index, path.as_path()));
        let index = frame.map_or(-1_i32, |(index, _)| index);
        let previous = i32::try_from(window.get_property("hovered-source")?)
            .map_err(|_| "Invalid hover ordinal.")?;
        if index != previous {
            if frame.is_none() {
                window.set_property("hover-preview", Preview::default().into_source())?;
            }
            window.set_property("hovered-source", index.into())?;
            self.0.submit(Target::Hover, frame, size)?;
            if frame.is_some()
                && let Some(ordinal) = ordinal
            {
                self.warm(paths, ordinal, size, index < previous)?;
            }
        }
        Ok(())
    }

    /// Request an original from a retained result's immutable source list.
    /// # Errors
    /// Returns a preview queue error.
    pub(super) fn inspect(
        &self,
        result: i32,
        frame: Option<(i32, &Path)>,
        size: [u32; 2],
    ) -> Result<(), &'static str> {
        self.0.submit(Target::Inspect(result), frame, size)
    }

    /// Coalesce alignment comparisons independently of normal source views.
    /// # Errors
    /// Returns a preview queue error.
    pub(super) fn compare(&self, request: &ReviewRequest<'_, PathBuf>) -> Result<(), &'static str> {
        self.0
            .state
            .lock()
            .map_err(|_| "The preview queue is unavailable.")?
            .comparison = Some(Comparison {
            id: request.id,
            path: request.file.clone(),
            sample: request.sample,
        });
        self.0.ready.notify_one();
        Ok(())
    }

    /// Requeue both active previews at the new size without changing selection.
    /// # Errors
    /// Returns a workspace binding or preview queue error.
    pub(super) fn resize(
        &self,
        window: &ComponentInstance,
        paths: &[PathBuf],
        size: [u32; 2],
    ) -> Result<(), Box<dyn Error>> {
        let mut anchor = None;
        for (target, name) in [
            (Target::Selected, "selected-source"),
            (Target::Hover, "hovered-source"),
        ] {
            let index = i32::try_from(window.get_property(name)?)
                .map_err(|_| "Invalid preview ordinal.")?;
            let ordinal = usize::try_from(index).ok();
            anchor = ordinal.or(anchor);
            let frame = ordinal
                .and_then(|ordinal| paths.get(ordinal))
                .map(|path| (index, path.as_path()));
            self.0.submit(target, frame, size)?;
        }
        if let Some(index) = anchor {
            self.warm(paths, index, size, false)?;
        }
        Ok(())
    }

    /// Stage the neighboring originals after the clicked and hovered frames.
    /// # Errors
    /// Returns a poisoned synchronization state error.
    pub(super) fn warm(
        &self,
        paths: &[PathBuf],
        index: usize,
        size: [u32; 2],
        backward: bool,
    ) -> Result<(), &'static str> {
        let mut neighbors = pancake_ui::neighboring_sources(index, paths.len());
        if backward {
            neighbors.reverse();
        }
        let neighbors = neighbors
            .into_iter()
            .filter_map(|ordinal| paths.get(ordinal))
            .filter(|_| !size.contains(&0))
            .map(|path| (path.clone(), size))
            .collect();
        self.0.warm(neighbors)
    }

    /// Return the viewer to a result or the empty workspace.
    /// # Errors
    /// Returns a workspace binding or preview queue error.
    pub(super) fn clear(&self, window: &ComponentInstance) -> Result<(), Box<dyn Error>> {
        self.hover(window, -1, &[], [0; 2])?;
        self.0.submit(Target::Selected, None, [0; 2])?;
        self.0.submit(Target::Inspect(-1), None, [0; 2])?;
        self.0.warm(VecDeque::new())?;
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

/// Independent preview intents, with committed selection scheduled first.
#[derive(Clone, Copy, Debug)]
enum Target {
    /// A frame chosen by click or keyboard.
    Selected,
    /// The most recent mouse preview.
    Hover,
    /// Original used by the current retained result, identified by result ordinal.
    Inspect(i32),
}

/// One source and the catalog revision that gave its ordinal meaning.
#[derive(Debug)]
struct Request {
    /// View that requested these pixels.
    target: Target,
    /// Source ordinal in the current workspace.
    index: i32,
    /// Absolute path recorded when the request was submitted.
    path: PathBuf,
    /// Invalidates old results after replacing or reordering the source list.
    revision: u64,
    /// Physical dimensions of the canvas when the request was queued.
    viewport: [u32; 2],
}

/// Pending work is coalesced independently for clicks and hovers.
#[derive(Debug, Default)]
struct Pending {
    /// Newest committed selection, if any.
    selected: Option<Request>,
    /// Newest transient preview, if any.
    hover: Option<Request>,
    /// Latest focus attribution preview, if any.
    inspect: Option<Request>,
    /// Newest comparison request. The workspace validates its serial on delivery.
    comparison: Option<Comparison>,
    /// Up to two neighbors to predecode when there is no interactive request.
    neighbors: VecDeque<(PathBuf, [u32; 2])>,
    /// Drop the cache before reading more sources.
    reset: bool,
    /// The owning workspace was dropped.
    closed: bool,
}

/// Wake the interactive decoder only on changes.
#[derive(Debug, Default)]
struct Mailbox {
    /// Coalesced interactive and neighboring previews.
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
    /// Build a pair from an original and its saved measurements.
    Compare(Comparison),
    /// Prepare a neighboring frame for a later interactive request.
    Warm(PathBuf, [u32; 2]),
}

/// One preview of an exact frame on the frozen registration canvas.
#[derive(Debug)]
struct Comparison {
    /// Workspace request serial.
    id: i32,
    /// Original source to decode on the preview worker.
    path: PathBuf,
    /// Existing map and comparison dimensions.
    sample: AlignmentSample,
}

impl Mailbox {
    /// Replace or discard the request that has yet to be consumed.
    /// # Errors
    /// Returns a poisoned synchronization state error.
    fn submit(
        &self,
        target: Target,
        frame: Option<(i32, &Path)>,
        viewport: [u32; 2],
    ) -> Result<(), &'static str> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "The preview queue is unavailable.")?;
        let request = frame
            .filter(|_| !viewport.contains(&0))
            .map(|(index, path)| Request {
                target,
                index,
                path: path.to_path_buf(),
                revision: self.revision.load(Ordering::Acquire),
                viewport,
            });
        match target {
            Target::Selected => state.selected = request,
            Target::Hover => state.hover = request,
            Target::Inspect(_) => state.inspect = request,
        }
        drop(state);
        if frame.is_some() {
            self.ready.notify_one();
        }
        Ok(())
    }

    /// Replace low-priority work as the viewer moves through the collection.
    /// # Errors
    /// Returns a poisoned synchronization state error.
    fn warm(&self, neighbors: VecDeque<(PathBuf, [u32; 2])>) -> Result<(), &'static str> {
        let has_work = !neighbors.is_empty();
        self.state
            .lock()
            .map_err(|_| "The preview queue is unavailable.")?
            .neighbors = neighbors;
        if has_work {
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
        state.inspect = None;
        state.comparison = None;
        state.neighbors.clear();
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
                !state.closed
                    && !state.reset
                    && state.selected.is_none()
                    && state.hover.is_none()
                    && state.inspect.is_none()
                    && state.comparison.is_none()
                    && state.neighbors.is_empty()
            })
            .ok()?;
        if state.closed {
            None
        } else if std::mem::take(&mut state.reset) {
            Some(Work::Reset)
        } else if let Some(comparison) = state.comparison.take() {
            Some(Work::Compare(comparison))
        } else {
            state
                .selected
                .take()
                .or_else(|| state.inspect.take())
                .or_else(|| state.hover.take())
                .map(Work::Preview)
                .or_else(|| {
                    state
                        .neighbors
                        .pop_front()
                        .map(|(path, size)| Work::Warm(path, size))
                })
        }
    }
}

/// Cache display rasters by the current file stamp, so modified sources reload.
/// # Errors
/// Returns a metadata, decode, or raster sampling error.
fn load(
    path: &Path,
    size: [u32; 2],
    cache: &mut Recent<PreviewRaster>,
) -> Result<PreviewRaster, String> {
    let key = ImageKey::source(path)?;
    if let Some(raster) = cache.get(&key, |raster| raster.covers(size)) {
        return Ok(raster);
    }
    let raster = PreviewRaster::source(path, size)?;
    cache.remember(key, raster.clone(), raster.pixels());
    Ok(raster)
}

/// Post finished rasters to the UI thread without waiting for a frame or timer.
fn decode_requests(mailbox: &Arc<Mailbox>, window: &Weak<ComponentInstance>) {
    let mut cache = Recent::default();
    while let Some(work) = mailbox.receive() {
        let request = match work {
            Work::Preview(request) => request,
            Work::Reset => {
                cache.clear();
                continue;
            }
            Work::Warm(path, size) => {
                let _warmed = load(&path, size, &mut cache);
                continue;
            }
            Work::Compare(comparison) => {
                if !publish_comparison(window, &comparison) {
                    return;
                }
                continue;
            }
        };
        let preview = load(&request.path, request.viewport, &mut cache);
        if request.revision != mailbox.revision.load(Ordering::Acquire) {
            continue;
        }
        let delivery = Arc::clone(mailbox);
        if window
            .upgrade_in_event_loop(move |window| {
                if request.revision == delivery.revision.load(Ordering::Acquire)
                    && let Err(error) = publish(&window, &request, preview)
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

/// Decode off the UI thread and convert only an accepted result to Slint images.
fn publish_comparison(window: &Weak<ComponentInstance>, request: &Comparison) -> bool {
    let id = request.id;
    let pair =
        pancake::image_io::decode(&request.path).and_then(|image| request.sample.render(&image));
    window
        .upgrade_in_event_loop(move |window| {
            if alignment_review::accepts(&window, id).is_ok_and(|current| current) {
                let pictures = pair.and_then(|[before, aligned]| {
                    Ok([
                        effect_image(before.size, &before.pixels)?,
                        effect_image(aligned.size, &aligned.pixels)?,
                    ])
                });
                if let Err(error) = alignment_review::deliver(&window, id, pictures) {
                    show_error(&window, &error.to_string());
                }
            }
        })
        .is_ok()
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
    request: &Request,
    preview: Result<PreviewRaster, String>,
) -> Result<(), Box<dyn Error>> {
    let index = request.index;
    if let Target::Inspect(result) = request.target {
        if window.get_property("inspecting-source")? == true.into()
            && showing(window, "selected-result", result)
            && showing(window, "inspect-frame", index)
        {
            match preview {
                Ok(raster) if raster.covers(viewport(window)?) => {
                    pancake_workspace::presentation::show_inspect_preview(
                        window,
                        raster.into_preview().with_index(index),
                    )?;
                }
                Ok(_) => {}
                Err(_) => window.set_property(
                    "inspect-preview",
                    pancake_workspace::presentation::photo(Image::default(), 0, 0, index, true),
                )?,
            }
        }
        return Ok(());
    }
    let (property, raster) = if showing(window, "selected-source", index) {
        window.set_property("source-preview-failed", preview.is_err().into())?;
        ("source-preview", preview?)
    } else if showing(window, "hovered-source", index)
        && let Ok(raster) = preview
    {
        ("hover-preview", raster)
    } else {
        return Ok(());
    };
    if raster.covers(viewport(window)?) {
        window.set_property(property, raster.into_preview().with_index(index))?;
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
    let size = [1200, 1000];
    mailbox.warm(VecDeque::from([(PathBuf::from("neighbor.png"), size)]))?;
    mailbox.submit(Target::Hover, Some((1_i32, Path::new("first.png"))), size)?;
    mailbox.submit(Target::Hover, Some((2_i32, Path::new("latest.png"))), size)?;
    mailbox.submit(
        Target::Selected,
        Some((0_i32, Path::new("clicked.png"))),
        size,
    )?;
    let Some(Work::Preview(clicked)) = mailbox.receive() else {
        return Err("Click was not queued.");
    };
    let Some(Work::Preview(hovered)) = mailbox.receive() else {
        return Err("Latest hover was not queued.");
    };
    if clicked.index != 0_i32 || hovered.index != 2_i32 {
        return Err("Hover traffic delayed a click or retained a superseded frame.");
    }
    if !matches!(mailbox.receive(), Some(Work::Warm(path, extent)) if path == Path::new("neighbor.png") && extent == size)
    {
        return Err("The neighboring preview must follow the interactive requests.");
    }
    mailbox.warm(VecDeque::from([(PathBuf::from("old-neighbor.png"), size)]))?;
    mailbox.submit(Target::Hover, Some((3_i32, Path::new("old.png"))), size)?;
    mailbox.reset()?;
    mailbox.submit(
        Target::Selected,
        Some((0_i32, Path::new("replacement.png"))),
        size,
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
    if !mailbox
        .state
        .lock()
        .map_err(|_| "The preview queue is unavailable.")?
        .neighbors
        .is_empty()
    {
        return Err("A replaced catalog retained a neighboring preview request.");
    }
    Ok(())
}
