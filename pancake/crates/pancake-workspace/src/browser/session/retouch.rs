//! Browser transport for the same Retouch workspace and project state.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::{Value as Json, json};
use slint_interpreter::{ComponentInstance, Value};

use crate::presentation::{UiResult, ordinal, text, value, viewport};
use crate::retouch as view;

use super::super::previews::rgba;
use super::super::send;
use super::Session;

/// Reserved routing identifier for a portable workfile opened outside a stack.
const PROJECT: u32 = u32::MAX;
/// Exact worker state an export draft can address.
#[derive(Clone, Debug)]
pub(super) struct Snapshot {
    /// Worker-owned identifier of a retained editor.
    pub(super) document: u32,
    /// Displayed revision label used to identify the artifact.
    pub(super) revision: u32,
    /// Workfile name reported from a standalone project import.
    pub(super) project_name: Option<String>,
    /// Worker save-point token containing the revision and branch state.
    pub(super) save_point: Vec<u32>,
    /// Width and height of the uncached output.
    pub(super) dimensions: [usize; 2],
    /// The current selection or layer has a mask to export.
    pub(super) has_selection: bool,
}

/// Workfile copies known to represent the editor's acknowledged save point.
#[derive(Debug, Default)]
struct WorkfileCopies {
    /// Exact state carried by the confirmed or acknowledged backups.
    save_point: Vec<u32>,
    /// Browser-confirmed copies still associated with particular writable handles.
    confirmed: Vec<u32>,
    /// A user acknowledged downloading the same exact project.
    downloaded: bool,
}

/// State between the Slint surface and the editor's compute worker.
#[derive(Debug, Default)]
pub(super) struct Retouch {
    /// Selected worker document key.
    active: Option<u32>,
    /// Standalone workfile available after leaving Retouch.
    standalone: bool,
    /// Last original frame selected as a donor.
    frame: usize,
    /// Unsaved document revisions reported by the worker.
    dirty: BTreeSet<u32>,
    /// Published immutable state of every editor still retained by the worker.
    snapshots: BTreeMap<u32, Snapshot>,
    /// Known workfiles written from each retained editor.
    workfiles: BTreeMap<u32, WorkfileCopies>,
    /// Editors whose only known workfile was replaced.
    unbacked: BTreeSet<u32>,
}

impl Retouch {
    /// Whether selections and exports currently target the editor.
    pub(super) const fn active(&self) -> bool {
        self.active.is_some()
    }

    /// Include edits in the browser's explicit discard confirmation.
    pub(super) fn dirty(&self) -> bool {
        !(self.dirty.is_empty() && self.unbacked.is_empty())
    }

    /// Whether this editor lost its last recorded workfile to replacement.
    pub(super) fn workfile_replaced(&self, document: u32) -> bool {
        self.unbacked.contains(&document)
    }

    /// Freeze the active revision, or the first unsaved project in result order.
    pub(super) fn delivery_snapshot(&self, leaving: bool) -> Option<Snapshot> {
        let document = if leaving {
            self.dirty.union(&self.unbacked).next().copied()
        } else {
            self.active
        }?;
        self.snapshots.get(&document).cloned()
    }

    /// Acknowledge a published project without declaring newer edits saved.
    /// # Errors
    /// Returns a browser host dispatch error.
    pub(super) fn acknowledge_project(
        &mut self,
        host: &js_sys::Function,
        snapshot: &Snapshot,
        receipt: Option<u32>,
    ) -> UiResult {
        send(
            host,
            &json!({
                "type": "retouch-saved", "document": snapshot.document, "savePoint": snapshot.save_point,
            }),
        )?;
        if self
            .snapshots
            .get(&snapshot.document)
            .is_some_and(|latest| latest.save_point == snapshot.save_point)
        {
            let _before = self.dirty.remove(&snapshot.document);
        } else {
            let _newer_edits = self.dirty.insert(snapshot.document);
        }
        let _old_backup = self.unbacked.remove(&snapshot.document);
        let copies = self.workfiles.entry(snapshot.document).or_default();
        if copies.save_point != snapshot.save_point {
            *copies = WorkfileCopies {
                save_point: snapshot.save_point.clone(),
                ..WorkfileCopies::default()
            };
        }
        if let Some(id) = receipt {
            copies.confirmed.push(id);
        } else {
            copies.downloaded = true;
        }
        self.notify_unsaved(host)
    }

    /// Keep edits guarded when a later confirmed replacement removes their only known workfile.
    /// # Errors
    /// Returns a browser host dispatch error.
    pub(super) fn replace_project_files(
        &mut self,
        host: &js_sys::Function,
        replaced: &[u32],
    ) -> UiResult {
        if replaced.is_empty() {
            return Ok(());
        }
        for (document, copies) in &mut self.workfiles {
            let had_confirmed = !copies.confirmed.is_empty();
            copies.confirmed.retain(|id| !replaced.contains(id));
            if had_confirmed && copies.confirmed.is_empty() && !copies.downloaded {
                let _new = self.unbacked.insert(*document);
            }
        }
        self.notify_unsaved(host)
    }

    /// Browser handles still associated with a confirmed editable workfile.
    pub(super) fn delivery_receipt_ids(&self) -> impl Iterator<Item = u32> + '_ {
        self.workfiles
            .values()
            .flat_map(|copies| copies.confirmed.iter().copied())
    }

    /// Communicate editable-project status independently of fused deliveries.
    /// # Errors
    /// Returns a browser host dispatch error.
    pub(super) fn notify_unsaved(&self, host: &js_sys::Function) -> UiResult {
        send(
            host,
            &json!({ "type": "unsaved-retouch", "value": self.dirty() }),
        )
    }

    /// Clear an accepted workspace replacement.
    ///
    /// # Errors
    /// Returns a missing Slint binding error.
    pub(super) fn clear(&mut self, window: &ComponentInstance) -> UiResult {
        self.active = None;
        self.dirty.clear();
        self.snapshots.clear();
        self.workfiles.clear();
        self.unbacked.clear();
        self.standalone = false;
        window.set_property("retouch-active", false.into())?;
        window.set_property("retouch-ready", false.into())?;
        Ok(())
    }

    /// Enter a retained result using the generation already owned by the worker.
    ///
    /// # Errors
    /// Returns dispatch or view binding errors.
    pub(super) fn start(
        &mut self,
        window: &ComponentInstance,
        host: &js_sys::Function,
        result: u32,
    ) -> UiResult {
        self.active = Some(result);
        self.standalone = false;
        self.frame = 0;
        window.set_property("retouch-active", true.into())?;
        window.set_property("retouch-ready", false.into())?;
        window.set_property("inspecting-source", false.into())?;
        send(
            host,
            &json!({ "type": "retouch-start", "document": result, "result": result, "viewport": viewport(window)? }),
        )
    }

    /// Request the same capture from the worker's retained input list.
    ///
    /// # Errors
    /// Returns an unavailable edited stack or a dispatch error.
    pub(super) fn frame(
        &mut self,
        window: &ComponentInstance,
        host: &js_sys::Function,
        frame: usize,
    ) -> UiResult {
        self.frame = frame;
        window.set_property("retouch-busy", true.into())?;
        text(
            window,
            "retouch-status",
            &format!("Loading frame {}…", frame.saturating_add(1)),
        )?;
        self.command(
            window,
            host,
            json!({ "type": "retouch-frame", "frame": frame }),
        )
    }

    /// Update the document's view after a real viewport change.
    ///
    /// # Errors
    /// Returns a dispatch error or invalid editing document.
    pub(super) fn resize(&self, window: &ComponentInstance, host: &js_sys::Function) -> UiResult {
        self.command(window, host, json!({ "type": "retouch-view" }))
    }

    /// Send a command and attach its result identity and viewport together.
    ///
    /// # Errors
    /// Returns a missing editor, invalid viewport, or dispatch errors.
    fn command(
        &self,
        window: &ComponentInstance,
        host: &js_sys::Function,
        mut command: Json,
    ) -> UiResult {
        let document = self
            .active
            .ok_or("Finish a stack or open a retouch project.")?;
        let fields = command.as_object_mut().ok_or("Invalid retouch command.")?;
        let _before = fields.insert("document".into(), json!(document));
        let _result = fields.insert("result".into(), json!(document));
        let _viewport = fields.insert("viewport".into(), json!(viewport(window)?));
        let _detail = fields.insert("detail".into(), json!(view::detail(window)?));
        let _compare = fields.insert(
            "compare".into(),
            json!(value::<bool>(window, "retouch-split")?),
        );
        send(host, &command)
    }
}

/// Editing or publication results coming only from the relevant worker.
#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
enum Reply {
    /// Complete state and (when changed) the new displayed raster.
    #[serde(rename = "retouch-state", rename_all = "camelCase")]
    State {
        /// Document associated with the whole state.
        document: u32,
        /// Shared Rust controller data.
        state: Json,
        /// Dirty flag at this acknowledged revision.
        dirty: bool,
        /// Exact history identifier for export labeling.
        revision: u32,
        /// Original filename of a standalone workfile.
        #[serde(default, rename = "projectName")]
        project_name: Option<String>,
        /// Full save point echoed by successful project exports.
        #[serde(rename = "savePoint")]
        save_point: Vec<u32>,
        /// Availability of a temporary selection or selected layer mask.
        #[serde(rename = "hasSelection")]
        has_selection: bool,
        /// Full crop even while a viewport-detail raster is displayed.
        #[serde(default, rename = "outputBounds")]
        output_bounds: Option<[usize; 4]>,
        /// Whether this state successfully opened a new standalone workfile.
        #[serde(default)]
        opening: bool,
        /// Image bounds relative to the original canvas.
        bounds: [usize; 4],
        /// Whether the raster represents the zoomed-in viewport.
        #[serde(default)]
        detailed: bool,
        /// Display resolution, present when actual bytes were sent.
        preview_width: Option<u32>,
        /// Display resolution, present when actual bytes were sent.
        preview_height: Option<u32>,
    },
    /// Automatic stack pixels for the comparison pane.
    #[serde(rename = "retouch-comparison", rename_all = "camelCase")]
    Comparison {
        /// Document being compared.
        document: u32,
        /// Whether these are exact viewport pixels.
        detailed: bool,
        /// Presented raster width.
        preview_width: u32,
        /// Presented raster height.
        preview_height: u32,
    },
    /// Invalid asset, edit, or platform file error.
    #[serde(rename = "retouch-error")]
    Error {
        /// Document associated with the message.
        document: u32,
        /// Diagnostic to display on the inspector.
        message: String,
    },
    /// Successful or cancelled publication.
    #[serde(rename = "retouch-status")]
    Status {
        /// Document associated with the message.
        document: u32,
        /// Status to display on the inspector.
        message: String,
    },
}

/// Route a Retouch-specific event and ignore geometry from a previous editor.
///
/// # Errors
/// Returns an invalid preview, window update, or host error.
pub(super) fn receive(
    session: &mut Session,
    window: &ComponentInstance,
    serialized: &str,
    pixels: &[u8],
) -> UiResult<bool> {
    let Ok(reply) = serde_json::from_str::<Reply>(serialized) else {
        return Ok(false);
    };
    match reply {
        Reply::State {
            document,
            state,
            dirty,
            revision,
            project_name,
            save_point,
            has_selection,
            output_bounds,
            opening,
            bounds,
            detailed,
            preview_width,
            preview_height,
        } => {
            let [_, _, width, height] = output_bounds.unwrap_or(bounds);
            let _previous = session.retouch.snapshots.insert(
                document,
                Snapshot {
                    document,
                    revision,
                    project_name,
                    save_point,
                    dimensions: [width, height],
                    has_selection,
                },
            );
            if dirty {
                let _new = session.retouch.dirty.insert(document);
            } else {
                let _before = session.retouch.dirty.remove(&document);
            }
            if opening {
                session.retouch.standalone = true;
                if session.retouch.workfiles.remove(&document).is_some() {
                    session.retain_delivery_receipts()?;
                }
                let _prior_guard = session.retouch.unbacked.remove(&document);
            }
            if opening && value::<bool>(window, "retouch-active")? {
                session.retouch.active = Some(document);
                window.set_property("retouch-ready", false.into())?;
            }
            if session.retouch.active == Some(document) {
                window.set_property("retouch-busy", false.into())?;
                view::state(window, &state.to_string())?;
                if let (Some(width), Some(height)) = (preview_width, preview_height) {
                    view::picture(window, rgba(pixels, width, height)?, bounds, detailed)?;
                }
            }
            session.retouch.notify_unsaved(&session.host)?;
        }
        Reply::Comparison {
            document,
            detailed,
            preview_width,
            preview_height,
        } => {
            if session.retouch.active == Some(document) {
                view::comparison(
                    window,
                    rgba(pixels, preview_width, preview_height)?,
                    detailed,
                )?;
            }
        }
        Reply::Error { document, message } | Reply::Status { document, message } => {
            if session.retouch.active == Some(document)
                || (document == PROJECT && value::<bool>(window, "retouch-active")?)
            {
                window.set_property("retouch-busy", false.into())?;
                text(window, "retouch-status", &message)?;
            }
        }
    }
    Ok(true)
}

/// Toggle without changing the active committed revision.
///
/// # Errors
/// Returns an unavailable editor or a window or host error.
pub(super) fn toggle(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    if value::<bool>(window, "retouch-active")? {
        if session.retouch.active.is_some() {
            session.retouch.command(
                window,
                &session.host,
                json!({
                    "type": "retouch-input",
                    "input": { "action": "cancel", "text": "", "numbers": [0.0_f32, 0.0_f32, 0.0_f32] }
                }),
            )?;
        }
        session.retouch.active = None;
        window.set_property("retouch-active", false.into())?;
        window.set_property("retouch-busy", false.into())?;
    } else if session.retouch.standalone {
        session.retouch.active = Some(PROJECT);
        window.set_property("retouch-active", true.into())?;
        session.retouch.resize(window, &session.host)?;
    } else if let Some(result) = session.jobs.retained_id(window)? {
        session.retouch.start(window, &session.host, result)?;
    } else {
        window.set_property("retouch-active", true.into())?;
        window.set_property("retouch-ready", false.into())?;
        text(
            window,
            "retouch-status",
            "Finish a stack or open a project.",
        )?;
    }
    Ok(())
}

/// Route browser-local brush, view, and stack-subset operations.
///
/// # Errors
/// Returns invalid tool or viewport state, or a dispatch error.
pub(super) fn input(session: &mut Session, window: &ComponentInstance, args: &[Value]) -> UiResult {
    let input = view::input(args)?;
    let Some(document) = session.retouch.active else {
        return Ok(());
    };
    match input.action.as_str() {
        "frame-step" => {
            let requested = if input.numbers[0] < 0.0 {
                session.retouch.frame.saturating_sub(1)
            } else {
                session.retouch.frame.saturating_add(1)
            };
            if session
                .jobs
                .inspection_source(document, requested)
                .is_some()
            {
                session.retouch.frame(window, &session.host, requested)?;
            }
            Ok(())
        }
        "cancel-restack" => {
            session
                .retouch
                .command(window, &session.host, json!({ "type": "retouch-cancel" }))
        }
        "alternate" => {
            let index = ordinal(Some(&Value::from(input.numbers[0])))?;
            let id = session
                .jobs
                .retained_id_at(index)
                .ok_or("Choose a retained result.")?;
            session.retouch.command(
                window,
                &session.host,
                json!({ "type": "retouch-alternate", "alternate": id }),
            )
        }
        "restack" => {
            window.set_property("retouch-busy", true.into())?;
            text(
                window,
                "retouch-status",
                "Fusing selected registered frames…",
            )?;
            let index = ordinal(Some(&Value::from(input.numbers[0])))?;
            let method = crate::contract::load()?
                .methods
                .get(index)
                .ok_or("Invalid restack method.")?
                .id
                .clone();
            session.retouch.command(window, &session.host, json!({
                "type": "retouch-restack", "frames": input.text, "method": method, "apply": input.numbers[1] > 0.0
            }))
        }
        _ => session.retouch.command(
            window,
            &session.host,
            json!({ "type": "retouch-input", "input": input }),
        ),
    }
}

/// Open a browser file dialog while the user gesture is still active.
///
/// # Errors
/// Returns an unsupported action or a window or host error.
pub(super) fn file(session: &mut Session, window: &ComponentInstance, args: &[Value]) -> UiResult {
    let operation = args
        .first()
        .and_then(|arg| slint::SharedString::try_from(arg.clone()).ok())
        .ok_or("Invalid file action.")?;
    match operation.as_str() {
        "recover" | "open" => {
            if session.retouch.dirty.contains(&PROJECT)
                || session.retouch.unbacked.contains(&PROJECT)
            {
                return Err("Save the open Retouch project before replacing it.".into());
            }
            let (kind, status) = if operation == "open" {
                ("retouch-picker", "Choose a Pancake project…")
            } else {
                ("retouch-recover", "Opening recovery…")
            };
            window.set_property("retouch-busy", true.into())?;
            text(window, "retouch-status", status)?;
            send(
                &session.host,
                &json!({
                    "type": kind, "operation": operation.as_str(), "document": PROJECT,
                    "viewport": viewport(window)?, "compare": value::<bool>(window, "retouch-split")?
                }),
            )
        }
        "donor" | "import-mask" => session.retouch.command(
            window,
            &session.host,
            json!({ "type": "retouch-picker", "operation": operation.as_str() }),
        ),
        "relink" => {
            let frame = usize::try_from(value::<i32>(window, "retouch-capture")?)?;
            session.retouch.command(
                window,
                &session.host,
                json!({ "type": "retouch-picker", "operation": "relink", "frame": frame }),
            )
        }
        _ => Err("Unsupported Retouch file action.".into()),
    }
}
