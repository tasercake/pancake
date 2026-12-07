//! Asynchronous, bounded source previews for the desktop filmstrip.

use std::collections::VecDeque;
use std::error::Error;
use std::fmt;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use pancake::image_io::decode;
use pancake_ui::{follow_start, thumbnail_band as view_band};
use slint::{ComponentHandle as _, Model as _, ModelRc, VecModel, Weak};
use slint_interpreter::{ComponentInstance, Value};

use super::preview::{Preview, PreviewRaster, viewport};
use viewer::SourceViewer;

#[cfg(test)]
mod tests;
mod viewer;

/// Visible thumbnail model and its coalescing decode thread.
pub struct Filmstrip {
    /// Indexed placeholders and current downsampled images on the UI thread.
    model: Rc<VecModel<Value>>,
    /// Exact sources behind the current model's ordinals.
    paths: Vec<PathBuf>,
    /// Decoding is limited to this nearby viewport band.
    visible: Range<usize>,
    /// Prewarmed filmstrip band following the stack, even during inspection.
    working: Range<usize>,
    /// Unpadded count from the current strip viewport.
    visible_count: usize,
    /// Generation invalidation and single in-flight pending selection.
    mailbox: Arc<Mailbox>,
    /// Priority decoder for clicks and hover previews.
    viewer: SourceViewer,
    /// Last nonempty physical extent of the image viewer.
    viewport: [u32; 2],
}

impl Filmstrip {
    /// Attach the indexed model and start one event-driven decode thread.
    /// # Errors
    /// Returns a dynamic view binding or thread startup error.
    pub fn new(window: &ComponentInstance) -> Result<Self, Box<dyn Error>> {
        let model = Rc::new(VecModel::default());
        window.set_property("thumbnails", ModelRc::from(Rc::clone(&model)).into())?;
        let viewer = SourceViewer::new(window)?;
        let mailbox = Arc::new(Mailbox::default());
        let receiver = Arc::clone(&mailbox);
        let weak = window.as_weak();
        let _thread = thread::Builder::new()
            .name("pancake-filmstrip".into())
            .spawn(move || decode_requests(&receiver, &weak))?;
        Ok(Self {
            model,
            paths: Vec::new(),
            visible: 0..0,
            working: 0..0,
            visible_count: 0,
            mailbox,
            viewer,
            viewport: viewport(window)?,
        })
    }

    /// Change the thumbnail ordinals only when actual inputs have changed.
    /// # Errors
    /// Returns a worker coordination error.
    pub fn update_sources(
        &mut self,
        window: &ComponentInstance,
        paths: &[PathBuf],
    ) -> Result<bool, Box<dyn Error>> {
        if paths == self.paths {
            return Ok(false);
        }
        self.reset(window)?;
        self.paths = paths.to_vec();
        self.model
            .set_vec(vec![Preview::default().into_source(); paths.len()]);
        self.request(0, self.visible_count)?;
        Ok(true)
    }

    /// Invalidate in-flight images when the current workspace is replaced.
    /// # Errors
    /// Returns a worker coordination error.
    pub fn reset(&mut self, window: &ComponentInstance) -> Result<(), Box<dyn Error>> {
        self.viewer.reset(window)?;
        self.mailbox.reset()?;
        self.paths.clear();
        self.visible = 0..0;
        self.working = 0..0;
        self.model.set_vec(Vec::new());
        Ok(())
    }

    /// Commit an active frame and keep its filmstrip region ready.
    /// # Errors
    /// Returns a worker coordination error.
    pub fn focus(
        &mut self,
        window: &ComponentInstance,
        index: usize,
    ) -> Result<(), Box<dyn Error>> {
        let path = self.paths.get(index).ok_or("Source no longer exists.")?;
        self.viewer
            .select(window, i32::try_from(index)?, path, self.viewport)?;
        self.viewer.warm(&self.paths, index, self.viewport, false)?;
        if !self.visible.contains(&index) {
            self.request(index, self.visible_count)?;
        }
        Ok(())
    }

    /// Stage the next follow position while keeping the current inspection band.
    /// # Errors
    /// Returns a worker coordination error.
    pub(super) fn track(&mut self, index: Option<usize>) -> Result<(), &'static str> {
        let working = index.map_or(0..0, |frame| {
            let first = follow_start(frame, self.visible_count);
            view_band(first, self.paths.len(), self.visible_count)
        });
        self.schedule(self.visible.clone(), working)
    }

    /// Show or restore a temporary image without changing source membership.
    /// # Errors
    /// Returns a workspace binding or preview queue error.
    pub(super) fn hover(
        &self,
        window: &ComponentInstance,
        index: i32,
    ) -> Result<(), Box<dyn Error>> {
        self.viewer.hover(window, index, &self.paths, self.viewport)
    }

    /// Decode the currently inspected original, coalescing superseded hover requests.
    /// # Errors
    /// Returns a preview queue error.
    pub(super) fn inspect(
        &self,
        result: i32,
        frame: Option<(i32, &Path)>,
    ) -> Result<(), &'static str> {
        self.viewer.inspect(result, frame, self.viewport)
    }

    /// Physical canvas size shared by source and result previews.
    pub(super) const fn viewport(&self) -> [u32; 2] {
        self.viewport
    }

    /// Revalidate active source previews after a layout or display scale change.
    /// # Errors
    /// Returns a workspace binding or preview queue error.
    pub(super) fn resize(&mut self, window: &ComponentInstance) -> Result<bool, Box<dyn Error>> {
        let size = viewport(window)?;
        if size.contains(&0) || size == self.viewport {
            return Ok(false);
        }
        self.viewer.resize(window, &self.paths, size)?;
        self.viewport = size;
        Ok(true)
    }

    /// Leave the source viewer when showing a retained result.
    /// # Errors
    /// Returns a workspace binding or preview queue error.
    pub(super) fn clear_view(&self, window: &ComponentInstance) -> Result<(), Box<dyn Error>> {
        self.viewer.clear(window)
    }

    /// Request the current viewport band, retaining its already decoded images.
    /// # Errors
    /// Returns a worker coordination error.
    pub fn request(&mut self, first: usize, count: usize) -> Result<(), &'static str> {
        self.visible_count = count;
        self.schedule(
            view_band(first, self.paths.len(), count),
            self.working.clone(),
        )
    }

    /// Keep both bands available while coalescing changes to their decode order.
    /// # Errors
    /// Returns a worker coordination error.
    fn schedule(
        &mut self,
        visible: Range<usize>,
        working: Range<usize>,
    ) -> Result<(), &'static str> {
        if visible == self.visible && working == self.working {
            return Ok(());
        }
        let empty = Preview::default().into_source();
        for ordinal in self.visible.clone().chain(self.working.clone()) {
            if !visible.contains(&ordinal) && !working.contains(&ordinal) {
                self.model.set_row_data(ordinal, empty.clone());
            }
        }
        let missing = visible
            .clone()
            .chain(working.clone().filter(|ordinal| !visible.contains(ordinal)))
            .filter(|&ordinal| {
                self.model
                    .row_data(ordinal)
                    .is_none_or(|item| item == empty)
            })
            .filter_map(|ordinal| self.paths.get(ordinal).map(|path| (ordinal, path.clone())))
            .collect();
        self.mailbox
            .submit([visible.clone(), working.clone()], missing)?;
        self.visible = visible;
        self.working = working;
        Ok(())
    }
}

impl fmt::Debug for Filmstrip {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Filmstrip")
            .field("paths", &self.paths)
            .field("visible", &self.visible)
            .finish_non_exhaustive()
    }
}

impl Drop for Filmstrip {
    fn drop(&mut self) {
        self.mailbox.close();
    }
}

/// One decode bound to its input catalog and ordinal.
#[derive(Debug)]
struct Request {
    /// Only the same catalog may receive this sample.
    revision: u64,
    /// Index in that catalog.
    ordinal: usize,
    /// Original file to decode.
    path: PathBuf,
}

/// Publication queue for the visible and upcoming filmstrip bands.
#[derive(Debug, Default)]
struct Mailbox {
    /// Pending work and closure state shared by both threads.
    state: Mutex<MailboxState>,
    /// Wake the worker when a new request or closure arrives.
    ready: Condvar,
}

/// Synchronized current catalog, desired bands, and pending decodes.
#[derive(Debug, Default)]
struct MailboxState {
    /// Only catalog replacement invalidates the meaning of an ordinal.
    revision: u64,
    /// Visible inspection band and the prewarmed working band.
    bands: [Range<usize>; 2],
    /// Most recent set of missing images, in decode order.
    frames: VecDeque<(usize, PathBuf)>,
    /// A destroyed workspace no longer accepts decodes.
    closed: bool,
}

impl Mailbox {
    /// Check whether a delivery still belongs to one of the requested bands.
    fn accepts(&self, revision: u64, ordinal: usize) -> bool {
        self.state.lock().is_ok_and(|state| {
            !state.closed
                && state.revision == revision
                && state.bands.iter().any(|band| band.contains(&ordinal))
        })
    }

    /// Revise the requested bands without aborting useful in-flight work.
    /// # Errors
    /// Returns a poisoned synchronization state error.
    fn submit(
        &self,
        bands: [Range<usize>; 2],
        missing: Vec<(usize, PathBuf)>,
    ) -> Result<(), &'static str> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "The filmstrip queue is unavailable.")?;
        state.bands = bands;
        state.frames = missing.into();
        let available = !state.frames.is_empty();
        drop(state);
        if available {
            self.ready.notify_one();
        }
        Ok(())
    }

    /// Invalidate the old catalog and discard its queued paths.
    /// # Errors
    /// Returns a poisoned synchronization state error.
    fn reset(&self) -> Result<(), &'static str> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "The filmstrip queue is unavailable.")?;
        state.revision = state.revision.wrapping_add(1);
        state.bands = [0..0, 0..0];
        state.frames.clear();
        drop(state);
        Ok(())
    }

    /// Block until the native app requests work or closes.
    fn receive(&self) -> Option<Request> {
        let state = self.state.lock().ok()?;
        let mut state = self
            .ready
            .wait_while(state, |state| !state.closed && state.frames.is_empty())
            .ok()?;
        let (ordinal, path) = state.frames.pop_front()?;
        Some(Request {
            revision: state.revision,
            ordinal,
            path,
        })
    }

    /// Invalidate undelivered samples and wake the decoder for shutdown.
    fn close(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.frames.clear();
            state.closed = true;
            self.ready.notify_one();
        }
    }
}

/// Decode real source rasters one at a time and push each accepted thumbnail.
fn decode_requests(mailbox: &Arc<Mailbox>, weak: &Weak<ComponentInstance>) {
    while let Some(Request {
        revision,
        ordinal,
        path,
    }) = mailbox.receive()
    {
        let thumbnail = decode(&path).and_then(|frame| PreviewRaster::thumbnail(&frame));
        let delivery = Arc::clone(mailbox);
        if weak
            .upgrade_in_event_loop(move |window| {
                if delivery.accepts(revision, ordinal)
                    && let Ok(Value::Model(model)) = window.get_property("thumbnails")
                {
                    let photo = thumbnail.map_or_else(
                        |_| Preview::default().into_source_state(-1, true),
                        |raster| raster.into_preview().into_source(),
                    );
                    model.set_row_data(ordinal, photo);
                }
            })
            .is_err()
        {
            return;
        }
    }
}
