//! Background preparation of the selected export artifact's display raster.

use std::fs::File;
use std::io::BufReader;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};

use pancake::job::StackResult;
use pancake::preview::Raster;
use pancake::result_export::{self, Artifact};
use pancake_workspace::{
    delivery,
    presentation::{UiResult, text, value},
};
use slint::{ComponentHandle as _, Image};
use slint_interpreter::{ComponentInstance, Value};

use super::{Queue, Session};
use crate::preview::effect_image;

/// Thread-safe reply route for an edited revision's export preview.
pub(in crate::session) struct PreviewRequest {
    /// Frozen preview serial.
    serial: i32,
    /// Window that requested the preview.
    owner: slint::Weak<ComponentInstance>,
}

impl std::fmt::Debug for PreviewRequest {
    /// Describe the request without exposing the window handle.
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        output
            .debug_struct("PreviewRequest")
            .field("serial", &self.serial)
            .finish_non_exhaustive()
    }
}

impl PreviewRequest {
    /// Deliver a completed raster via Slint's event loop.
    pub(in crate::session) fn publish(self, raster: Result<Raster, String>) {
        let _posted = self.owner.upgrade_in_event_loop(move |window| {
            if let Err(error) = present(&window, self.serial, raster) {
                let _shown = text(&window, "delivery-preview-status", &error.to_string());
            }
        });
    }
}

/// One immutable artifact and viewport request, independent of active viewer state.
#[derive(Debug)]
pub(super) struct Request {
    /// UI version that may accept the painted pixels.
    serial: i32,
    /// Shared result if its exact retained pixels are loaded.
    loaded: Option<Arc<StackResult>>,
    /// Lossless backing path for the same immutable result.
    path: PathBuf,
    /// Artifact shown in the sheet.
    artifact: Artifact,
}

/// Schedule the current frozen draft on one serial preview worker.
/// # Errors
/// Returns a stale export target, unsupported output or disconnected worker.
pub(super) fn request(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    if let Some(draft) = session.delivery.editor
        && value::<bool>(window, "delivery-visible")?
        && value::<slint::SharedString>(window, "delivery-scope")? == "retouch"
    {
        let artifact = delivery::retouch_preview_artifact(window)?;
        let serial = value(window, "delivery-preview-serial")?;
        window.set_property("delivery-preview-image", Image::default().into())?;
        text(window, "delivery-preview-status", "Preparing preview…")?;
        return session.retouch.preview(
            draft.document,
            draft.revision,
            artifact,
            PreviewRequest {
                serial,
                owner: window.as_weak(),
            },
        );
    }
    let Some(index) = session.delivery.queue.as_ref().and_then(Queue::current) else {
        return Ok(());
    };
    if !value::<bool>(window, "delivery-visible")? {
        return Ok(());
    }
    let entry = session
        .results
        .get(index)
        .ok_or("The export result is unavailable.")?;
    let (loaded, path) = entry.stack.proof_source();
    let serial = value(window, "delivery-preview-serial")?;
    let artifact = delivery::preview_artifact(window)?;
    if session.delivery.preview.is_none() {
        session.delivery.preview = Some(worker(window)?);
    }
    let sender = session
        .delivery
        .preview
        .as_ref()
        .ok_or("The export preview worker is unavailable.")?;
    window.set_property("delivery-preview-image", Image::default().into())?;
    text(window, "delivery-preview-status", "Preparing preview…")?;
    sender.send(Request {
        serial,
        loaded,
        path,
        artifact,
    })?;
    Ok(())
}

/// Receive actual requests and coalesce edits during an in-flight read.
/// # Errors
/// Returns an unavailable native thread.
fn worker(window: &ComponentInstance) -> UiResult<mpsc::Sender<Request>> {
    let (sender, receiver) = mpsc::channel::<Request>();
    let owner = window.as_weak();
    let _spawned = std::thread::Builder::new()
        .name("pancake-export-preview".into())
        .spawn(move || {
            while let Ok(initial) = receiver.recv() {
                let request = receiver.try_iter().last().unwrap_or(initial);
                let serial = request.serial;
                let raster = request.render();
                let _posted = owner.upgrade_in_event_loop(move |window| {
                    if let Err(error) = present(&window, serial, raster) {
                        let _shown = text(&window, "delivery-preview-status", &error.to_string());
                    }
                });
            }
        })?;
    Ok(sender)
}

impl Request {
    /// Open and sample the chosen backing without holding the UI event thread.
    /// # Errors
    /// Returns damaged backing, invalid selected diagnostics or exhausted memory.
    fn render(self) -> Result<Raster, String> {
        if let Some(stack) = self.loaded {
            return result_export::preview(&stack, self.artifact);
        }
        let file = File::open(&self.path).map_err(|error| error.to_string())?;
        let stack = StackResult::read_cache(BufReader::new(file))?;
        result_export::preview(&stack, self.artifact)
    }
}

/// Paint only the revision requested by the still-open sheet.
/// # Errors
/// Returns an invalid preview binding or a damaged display raster.
fn present(window: &ComponentInstance, serial: i32, raster: Result<Raster, String>) -> UiResult {
    if !value::<bool>(window, "delivery-visible")?
        || serial != value::<i32>(window, "delivery-preview-serial")?
    {
        return Ok(());
    }
    match raster {
        Ok(raster) => {
            window.set_property(
                "delivery-preview-image",
                effect_image(raster.size, &raster.pixels)?.into(),
            )?;
            text(window, "delivery-preview-status", "")
        }
        Err(error) => text(window, "delivery-preview-status", &error),
    }
}
