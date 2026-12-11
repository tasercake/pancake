//! Browser transport for the same Retouch workspace and project state.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::{Value as Json, json};
use slint::{ModelRc, VecModel};
use slint_interpreter::{ComponentInstance, Value};

use crate::presentation::{UiResult, ordinal, text, value, viewport};
use crate::retouch as view;

use super::super::previews::rgba;
use super::super::send;
use super::Session;

/// Reserved routing identifier for opening a workfile outside a stack.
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
    /// The current selection has a mask to export.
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
    standalone: Option<u32>,
    /// Standalone workfile being decoded for this tab.
    opening: Option<u32>,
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

    /// Whether this tab can return to the workfile it previously opened.
    pub(super) const fn has_workfile(&self) -> bool {
        self.standalone.is_some()
    }

    /// Include edits in the browser's explicit discard confirmation.
    pub(super) fn dirty(&self) -> bool {
        !(self.dirty.is_empty() && self.unbacked.is_empty())
    }

    /// Route completion and errors to the tab that owns the file dialog.
    pub(super) const fn expect_open(&mut self, document: u32) {
        self.opening = Some(document);
    }

    /// Worker editor handles that belong to this tab.
    pub(super) fn document_ids(&self) -> Vec<u32> {
        self.snapshots.keys().copied().chain(self.opening).collect()
    }

    /// Forget the editor belonging to one deleted stack result.
    pub(super) fn forget(&mut self, document: u32) {
        let _dirty = self.dirty.remove(&document);
        let _snapshot = self.snapshots.remove(&document);
        let _workfile = self.workfiles.remove(&document);
        let _unbacked = self.unbacked.remove(&document);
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

    /// Freeze the active edit or the edited result still selected in Stack.
    pub(super) fn target(&self, selected: Option<u32>) -> Option<Snapshot> {
        let id = self.active.or(self.standalone).or(selected)?;
        let snapshot = self.snapshots.get(&id)?;
        (self.active == Some(id)
            || self.standalone == Some(id)
            || snapshot.revision > 0
            || self.workfiles.contains_key(&id)
            || self.dirty.contains(&id))
        .then(|| snapshot.clone())
    }

    /// Preserve the revision and dirty badge when moving between workspaces.
    /// # Errors
    /// Returns an invalid workspace binding.
    pub(super) fn present_target(
        &self,
        window: &ComponentInstance,
        selected: Option<u32>,
    ) -> UiResult {
        let target = self.target(selected);
        window.set_property("retouch-target", target.is_some().into())?;
        window.set_property(
            "retouch-dirty",
            target
                .is_some_and(|snapshot| {
                    self.dirty.contains(&snapshot.document)
                        || self.unbacked.contains(&snapshot.document)
                })
                .into(),
        )?;
        Ok(())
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

    /// Enter a retained result using the generation already owned by the worker.
    ///
    /// # Errors
    /// Returns dispatch or view binding errors.
    pub(super) fn start(
        &mut self,
        window: &ComponentInstance,
        host: &js_sys::Function,
        result: u32,
        project: Option<&pancake::project::Project>,
        area: Option<[usize; 4]>,
    ) -> UiResult {
        self.active = Some(result);
        self.standalone = None;
        window.set_property("retouch-standalone", false.into())?;
        window.set_property("retouch-active", true.into())?;
        window.set_property("retouch-ready", false.into())?;
        window.set_property("inspecting-source", false.into())?;
        text(window, "retouch-status", "Opening Retouch…")?;
        send(
            host,
            &json!({ "type": "retouch-start", "document": result, "result": result, "viewport": viewport(window)?, "project": project, "area": area }),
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
        /// Saved bracket when opening a workfile created from an ordinary stack.
        #[serde(default, rename = "stackProject")]
        stack_project: Option<String>,
        /// Full save point echoed by successful project exports.
        #[serde(rename = "savePoint")]
        save_point: Vec<u32>,
        /// Availability of a temporary selection.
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
    /// Pixels for the fixed Before view or the pinned source.
    #[serde(rename = "retouch-comparison", rename_all = "camelCase")]
    Comparison {
        /// Document being compared.
        document: u32,
        /// Source whose pixels are enclosed in this event.
        label: Option<String>,
        /// The raster belongs to the immutable before view.
        #[serde(default)]
        original: bool,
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
    /// A linked project can be reconstructed after the user grants its originals.
    #[serde(rename = "retouch-needs-originals")]
    NeedsOriginals {
        /// Pending editor associated with this picker.
        document: u32,
        /// Explanation that identifies the required photo.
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
    let failure = matches!(&reply, Reply::Error { .. });
    match reply {
        Reply::State {
            document,
            state,
            dirty,
            revision,
            project_name,
            stack_project,
            save_point,
            has_selection,
            output_bounds,
            opening,
            bounds,
            detailed,
            preview_width,
            preview_height,
        } => {
            if !opening
                && session.retouch.standalone != Some(document)
                && !session.jobs.has_result(document)
            {
                return Ok(true);
            }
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
                opened_workfile(session, window, document, stack_project.as_deref())?;
            }
            if session.retouch.active == Some(document) {
                window.set_property("retouch-busy", false.into())?;
                view::state(window, &state.to_string())?;
                if let (Some(width), Some(height)) = (preview_width, preview_height) {
                    view::picture(window, rgba(pixels, width, height)?, bounds, detailed)?;
                }
            }
            session
                .retouch
                .present_target(window, session.jobs.retained_id(window)?)?;
            if session.retouch.active == Some(document) {
                capture_rows(session, window, document)?;
                session.jobs.retouch_thumbnails(window, &session.host)?;
            }
            session.retouch.notify_unsaved(&session.host)?;
        }
        Reply::Comparison {
            document,
            label,
            original,
            detailed,
            preview_width,
            preview_height,
        } => {
            if session.retouch.active == Some(document) {
                let raster = rgba(pixels, preview_width, preview_height)?;
                if original {
                    view::original(window, raster, detailed)?;
                } else {
                    view::comparison(
                        window,
                        raster,
                        detailed,
                        label.as_deref().unwrap_or("Original stack"),
                    )?;
                }
            }
        }
        Reply::NeedsOriginals { document, message } => {
            if session.retouch.opening == Some(document) {
                window.set_property("retouch-busy", false.into())?;
                window.set_property("project-sources-needed", true.into())?;
                text(window, "error-message", &message)?;
            }
        }
        Reply::Error { document, message } | Reply::Status { document, message } => {
            present_file_feedback(&session.retouch, window, document, &message, failure)?;
        }
    }
    Ok(true)
}

/// Update the visible open or edit without routing another tab's diagnostic into it.
/// # Errors
/// Returns failed Retouch status or window property bindings.
fn present_file_feedback(
    retouch: &Retouch,
    window: &ComponentInstance,
    document: u32,
    message: &str,
    failure: bool,
) -> UiResult {
    if retouch.active == Some(document)
        || ((document == PROJECT || retouch.opening == Some(document))
            && value::<bool>(window, "retouch-busy")?)
    {
        window.set_property("retouch-busy", false.into())?;
        let label = if failure && !value::<bool>(window, "retouch-active")? {
            "error-message"
        } else {
            "retouch-status"
        };
        text(window, label, message)?;
    }
    Ok(())
}

/// Adopt a successfully opened workfile and replace stale delivery receipts.
/// # Errors
/// Returns an invalid workspace binding or recorded stack recipe.
fn opened_workfile(
    session: &mut Session,
    window: &ComponentInstance,
    document: u32,
    stack_project: Option<&str>,
) -> UiResult {
    session.retouch.standalone = Some(document);
    session.retouch.opening = None;
    window.set_property("project-sources-needed", false.into())?;
    text(window, "error-message", "")?;
    if session.retouch.workfiles.remove(&document).is_some() {
        session.retain_delivery_receipts()?;
    }
    let _prior_guard = session.retouch.unbacked.remove(&document);
    session.retouch.active = Some(document);
    window.set_property("retouch-standalone", true.into())?;
    window.set_property("retouch-ready", false.into())?;
    window.set_property("retouch-active", true.into())?;
    if let Some(recipe) = stack_project {
        super::projects::adopt_edit_recipe(session, window, recipe)?;
    }
    Ok(())
}

/// Match a partial stack's capture order to the browser's full source catalog.
/// # Errors
/// Returns an invalid thumbnail row model.
fn capture_rows(session: &Session, window: &ComponentInstance, document: u32) -> UiResult {
    let rows = session
        .jobs
        .originals_of(document)
        .into_iter()
        .flatten()
        .map(|id| {
            session
                .sources
                .iter()
                .position(|source| source.id == id)
                .and_then(|index| i32::try_from(index).ok())
                .unwrap_or(-1_i32)
        })
        .collect::<Vec<_>>();
    window.set_property(
        "retouch-capture-rows",
        ModelRc::new(VecModel::from(rows)).into(),
    )?;
    Ok(())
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
    } else if let Some(document) = session.retouch.standalone {
        session.retouch.active = Some(document);
        window.set_property("retouch-active", true.into())?;
        session.retouch.resize(window, &session.host)?;
    } else if let Some(result) = session.jobs.retained_id(window)? {
        let recipe = super::projects::edit_recipe(session, result);
        session
            .retouch
            .start(window, &session.host, result, recipe.as_ref(), None)?;
    }
    session
        .retouch
        .present_target(window, session.jobs.retained_id(window)?)
}

/// Start Retouch with the selected result's quality finding already selected.
/// # Errors
/// Returns a stale selection, unavailable report, or dispatch error.
pub(super) fn quality_area(
    session: &mut Session,
    window: &ComponentInstance,
    args: &[Value],
) -> UiResult {
    let index = ordinal(args.first())?;
    let region = ordinal(args.get(1))?;
    let (result, area) = session.jobs.quality_area(window, index, region)?;
    let recipe = super::projects::edit_recipe(session, result);
    session
        .retouch
        .start(window, &session.host, result, recipe.as_ref(), Some(area))
}

/// Route browser-local brush, view, and stack-subset operations.
///
/// # Errors
/// Returns invalid tool or viewport state, or a dispatch error.
pub(super) fn input(session: &mut Session, window: &ComponentInstance, args: &[Value]) -> UiResult {
    let input = view::input(args)?;
    if session.retouch.active.is_none() {
        return Ok(());
    }
    match input.action.as_str() {
        "alternate" => {
            let index = ordinal(Some(&Value::from(input.numbers[0])))?;
            let alternate = session
                .jobs
                .id_at(index)
                .ok_or("Choose a retained result.")?;
            session.retouch.command(
                window,
                &session.host,
                json!({ "type": "retouch-alternate", "alternate": alternate }),
            )?;
            window.set_property("retouch-active-result", i32::try_from(index)?.into())?;
            Ok(())
        }
        "capture" | "accept-suggestion" => {
            session.retouch.command(
                window,
                &session.host,
                json!({ "type": "retouch-input", "input": input }),
            )?;
            window.set_property("retouch-active-result", (-1_i32).into())?;
            Ok(())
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
        "save-now" | "download-project" => {
            let snapshot = session
                .retouch
                .target(session.jobs.retained_id(window)?)
                .ok_or("Wait for the Retouch project to finish loading.")?;
            session.jobs.save_current_retouch(
                window,
                &session.host,
                snapshot,
                operation == "download-project",
            )
        }
        "linked-originals" => {
            let document = session
                .retouch
                .opening
                .ok_or("Open the project to relink its originals.")?;
            window.set_property("retouch-busy", true.into())?;
            send(
                &session.host,
                &json!({
                    "type": "relink-edit-project", "document": document, "viewport": viewport(window)?,
                }),
            )
        }
        "recover" | "open" => {
            if operation == "recover"
                && (session.retouch.dirty.contains(&PROJECT)
                    || session.retouch.unbacked.contains(&PROJECT))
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
                    "viewport": viewport(window)?
                }),
            )
        }
        "import-mask" | "relink-all" => session.retouch.command(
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
