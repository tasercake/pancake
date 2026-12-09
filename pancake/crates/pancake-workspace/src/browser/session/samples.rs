//! Browser sample picker bindings for the shared workspace.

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
    /// Project tab and picker title.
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

/// Display picker feedback or admit a complete sample as one project.
///
/// # Errors
/// Returns an invalid display raster or missing workspace binding.
pub(super) fn receive(
    session: &mut Session,
    window: &ComponentInstance,
    reply: Reply,
    pixels: &[u8],
) -> UiResult<bool> {
    if !value::<bool>(window, "samples-visible")? {
        return Ok(false);
    }
    match reply {
        Reply::List { entries, message } => list(window, entries, &message)?,
        Reply::Cover {
            index,
            width,
            height,
        } => cover(window, index, width, height, pixels)?,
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
            close(session, window, &[])?;
        }
    }
    Ok(true)
}

/// Fetch the catalog and show the bundled fallback immediately.
///
/// # Errors
/// Returns a failed browser dispatch or missing workspace binding.
pub(super) fn open(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    if value::<bool>(window, "running")? || value::<bool>(window, "host-busy")? {
        return Ok(());
    }
    list(window, Vec::new(), "Loading samples…")?;
    session.open(window, "open-samples", None)?;
    window.set_property("samples-visible", true.into())?;
    Ok(())
}

/// Download only the source frames for the selected entry.
///
/// # Errors
/// Returns a failed browser dispatch or malformed selector.
pub(super) fn load(session: &mut Session, window: &ComponentInstance, args: &[Value]) -> UiResult {
    if !value::<bool>(window, "samples-visible")? || value::<bool>(window, "sample-downloading")? {
        return Ok(());
    }
    let [id] = args else {
        return Err("Choose a sample to open.".into());
    };
    let id = SharedString::try_from(id.clone()).map_err(|_| "Choose a sample to open.")?;
    window.set_property("sample-downloading", true.into())?;
    text(window, "sample-status", "Opening sample…")?;
    send(
        &session.host,
        &json!({ "type": "load-sample", "id": id.as_str() }),
    )
}

/// Release pending fetches and return focus to the File menu.
///
/// # Errors
/// Returns a failed browser dispatch or missing workspace binding.
pub(super) fn close(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    send(&session.host, &json!({ "type": "close-samples" }))?;
    session.finish_picker(window)?;
    window.set_property("samples-visible", false.into())?;
    feedback(window, "")?;
    list(window, Vec::new(), "")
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
    if !value::<bool>(window, "sample-downloading")? {
        text(window, "sample-status", message)?;
    }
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

/// Re-enable the picker and show an error or clear the previous download state.
///
/// # Errors
/// Returns a missing workspace binding.
fn feedback(window: &ComponentInstance, message: &str) -> UiResult {
    window.set_property("sample-downloading", false.into())?;
    text(window, "sample-status", message)
}
