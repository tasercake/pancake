//! Bind the browser's hosted samples to the shared gallery.

use serde::Deserialize;
use serde_json::json;
use slint::SharedString;
use slint_interpreter::{ComponentInstance, Value};

use super::{Session, Source, projects, send};
use crate::{
    browser::previews::rgba,
    gallery::{self, Entry},
    presentation::{UiResult, text, value},
};

/// Sample picker replies sent by the browser file adapter.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub(super) enum Reply {
    /// The public catalog finished loading.
    List {
        /// Display rows for the hosted stacks.
        entries: Vec<Entry>,
        /// Catalog availability when no entries can be loaded.
        message: String,
    },
    /// A hosted sample cover was decoded for display.
    Cover {
        /// Stable catalog identifier.
        id: String,
        /// Position in the current catalog.
        index: usize,
        /// Display raster width in pixels.
        width: u32,
        /// Display raster height in pixels.
        height: u32,
    },
    /// A selected bracket completed one more download.
    Progress {
        /// Successfully downloaded captures.
        completed: usize,
        /// Number of captures in the selected bracket.
        total: usize,
    },
    /// A selected bracket could not be downloaded.
    Error {
        /// Diagnostic from the browser file adapter.
        message: String,
    },
    /// A whole sample bracket is ready to open as one project.
    Files {
        /// Display name of the prepared bracket.
        title: String,
        /// Downloaded captures in the catalog's order.
        sources: Vec<Source>,
    },
}

/// Publish catalog images and feedback or admit a complete sample as one project.
///
/// # Errors
/// Returns an invalid display raster or missing workspace binding.
pub(super) fn receive(
    session: &mut Session,
    window: &ComponentInstance,
    reply: Reply,
    pixels: &[u8],
) -> UiResult<bool> {
    match reply {
        Reply::List { entries, message } => gallery::samples(window, entries, &message)?,
        Reply::Cover {
            id,
            index,
            width,
            height,
        } => gallery::cover(
            window,
            "sample-options",
            index,
            &id,
            rgba(pixels, width, height)?,
        )?,
        _ if !value::<bool>(window, "sample-downloading")? => return Ok(false),
        Reply::Progress { completed, total } => text(
            window,
            "sample-status",
            &format!("Downloading {completed} of {total} frames…"),
        )?,
        Reply::Error { message } => feedback(window, &message)?,
        Reply::Files { title, sources } => {
            if let Err(error) = projects::open_sample(session, window, title, sources) {
                feedback(window, &error.to_string())?;
                return Ok(false);
            }
            window.set_property("samples-visible", false.into())?;
            feedback(window, "")?;
        }
    }
    Ok(true)
}

/// Open the same gallery from the File menu.
///
/// # Errors
/// Returns a failed browser dispatch or missing workspace binding.
pub(super) fn open(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    if value::<bool>(window, "running")? || value::<bool>(window, "host-busy")? {
        return Ok(());
    }
    session.open(window, "open-samples", None)?;
    window.set_property("samples-visible", true.into())?;
    Ok(())
}

/// Retry the catalog without blocking local imports.
///
/// # Errors
/// Returns a failed browser dispatch or missing workspace binding.
pub(super) fn retry(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    text(window, "sample-catalog-status", "Loading samples…")?;
    window.set_property("sample-catalog-loading", true.into())?;
    send(&session.host, &json!({ "type": "open-samples" }))
}

/// Download only the source frames for the selected entry.
///
/// # Errors
/// Returns a failed browser dispatch or malformed selector.
pub(super) fn load(session: &mut Session, window: &ComponentInstance, args: &[Value]) -> UiResult {
    let modal = value::<bool>(window, "samples-visible")?;
    if value::<bool>(window, "sample-downloading")?
        || (!modal && (value::<bool>(window, "host-busy")? || value::<bool>(window, "running")?))
    {
        return Ok(());
    }
    let [id] = args else {
        return Err("Choose a sample to open.".into());
    };
    let id = SharedString::try_from(id.clone()).map_err(|_| "Choose a sample to open.")?;
    send(
        &session.host,
        &json!({ "type": "load-sample", "id": id.as_str() }),
    )?;
    window.set_property("host-busy", true.into())?;
    window.set_property("sample-downloading", true.into())?;
    text(window, "sample-status", "Opening sample…")
}

/// Cancel the download and dismiss the modal if one is open.
///
/// # Errors
/// Returns a failed browser dispatch or missing workspace binding.
pub(super) fn close(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    send(&session.host, &json!({ "type": "cancel-sample" }))?;
    window.set_property("samples-visible", false.into())?;
    feedback(window, "")
}

/// Release the download and restore the controls when no modal is holding focus.
///
/// # Errors
/// Returns a missing workspace binding.
fn feedback(window: &ComponentInstance, message: &str) -> UiResult {
    window.set_property("sample-downloading", false.into())?;
    if !value::<bool>(window, "samples-visible")? {
        Session::finish_picker(window)?;
    }
    text(window, "sample-status", message)
}
