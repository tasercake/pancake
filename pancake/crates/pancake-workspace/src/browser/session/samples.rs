//! Bind the browser's hosted samples to the shared gallery.

use serde::Deserialize;
use serde_json::json;
use slint::{Image, Model as _, ModelRc, SharedString, VecModel};
use slint_interpreter::{ComponentInstance, Struct, Value};

use super::{Session, Source, projects, send};
use crate::{
    browser::previews::rgba,
    presentation::{UiResult, text, value},
};

/// One catalog entry with its display strings prepared by the browser.
#[derive(Deserialize)]
pub(super) struct Entry {
    /// Catalog identifier passed back when the user chooses the entry.
    id: String,
    /// Project tab and card title.
    title: String,
    /// Frame count, resolution and compressed download size.
    detail: String,
}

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
        Reply::List { entries, message } => list(window, entries, &message)?,
        Reply::Cover {
            index,
            width,
            height,
        } => cover(window, index, width, height, pixels)?,
        _ if !value::<bool>(window, "sample-downloading")? => return Ok(false),
        Reply::Progress { completed, total } => text(
            window,
            "sample-status",
            &format!("Downloading {completed} of {total} frames…"),
        )?,
        Reply::Error { message } => feedback(session, window, &message)?,
        Reply::Files { title, sources } => {
            if let Err(error) = projects::open_sample(session, window, title, sources) {
                feedback(session, window, &error.to_string())?;
                return Ok(false);
            }
            window.set_property("samples-visible", false.into())?;
            feedback(session, window, "")?;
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
    feedback(session, window, "")
}

/// Install rows without waiting for any of their independent cover downloads.
///
/// # Errors
/// Returns a missing workspace binding.
fn list(window: &ComponentInstance, entries: Vec<Entry>, message: &str) -> UiResult {
    let rows = entries
        .into_iter()
        .map(|entry| {
            Struct::from_iter([
                ("id".into(), SharedString::from(entry.id).into()),
                ("title".into(), SharedString::from(entry.title).into()),
                ("detail".into(), SharedString::from(entry.detail).into()),
                ("cover".into(), Image::default().into()),
            ])
            .into()
        })
        .collect::<Vec<Value>>();
    window.set_property("sample-options", ModelRc::new(VecModel::from(rows)).into())?;
    text(window, "sample-catalog-status", message)?;
    window.set_property("sample-catalog-loading", false.into())?;
    Ok(())
}

/// Attach completed display pixels to the corresponding picker row.
///
/// # Errors
/// Returns an invalid cover raster or missing workspace binding.
fn cover(
    window: &ComponentInstance,
    index: usize,
    width: u32,
    height: u32,
    pixels: &[u8],
) -> UiResult {
    if let Value::Model(rows) = window.get_property("sample-options")?
        && let Some(Value::Struct(mut row)) = rows.row_data(index)
    {
        row.set_field("cover".into(), rgba(pixels, width, height)?.into());
        rows.set_row_data(index, row.into());
    }
    Ok(())
}

/// Release the download and restore the controls when no modal is holding focus.
///
/// # Errors
/// Returns a missing workspace binding.
fn feedback(session: &mut Session, window: &ComponentInstance, message: &str) -> UiResult {
    window.set_property("sample-downloading", false.into())?;
    if !value::<bool>(window, "samples-visible")? {
        session.finish_picker(window)?;
    }
    text(window, "sample-status", message)
}
