//! Delivery of rendered edits, specialist files, and editable projects.

use std::path::{Path, PathBuf};

use pancake::retouch::delivery::Artifact;
use pancake_workspace::delivery::{self, RetouchDraft};
use pancake_workspace::presentation::{UiResult, ordinal, text};
use slint_interpreter::{ComponentInstance, Value};

use super::{Output, Session, close_sheet, refresh_receipts, show_recipe, show_sheet};

/// The prospective output of one document owned by the Retouch actor.
#[derive(Clone, Copy, Debug)]
pub(super) struct Draft {
    /// Document fixed at the start of the sheet.
    pub(super) document: usize,
    /// Exact committed revision frozen by the sheet.
    pub(super) revision: usize,
    /// Continue an original leave request after the project actually saves.
    pub(super) continue_transition: bool,
    /// An ordinary Save to a previously confirmed path without a sheet.
    pub(super) direct: bool,
    /// Whether to deliver the original fused results after saving editable work.
    export_stacks: bool,
}

/// Open one of the explicit Retouch export or project save entry points.
/// # Errors
/// Returns a missing edited revision, invalid artifact, or workspace binding error.
pub(in crate::session) fn open(
    session: &mut Session,
    window: &ComponentInstance,
    args: &[Value],
) -> UiResult {
    if session.delivery.writing() || session.file_panel.is_some() {
        return Ok(());
    }
    let kind = i32::try_from(ordinal(args.first())?)?;
    if !matches!(kind, 0_i32 | 6_i32 | 7_i32) {
        return Err("Choose an available Retouch output.".into());
    }
    let document =
        super::super::retouch::target(session).ok_or("Open a Retouch document first.")?;
    begin(session, window, document, kind, None)
}

/// Save the latest exact revision to its own confirmed path.
/// # Errors
/// Returns an unavailable revision, invalid path, or publication dispatch error.
pub(in crate::session) fn save_current(
    session: &mut Session,
    window: &ComponentInstance,
) -> UiResult {
    if session.delivery.writing() || session.file_panel.is_some() {
        return Ok(());
    }
    let document =
        super::super::retouch::target(session).ok_or("Open a Retouch document first.")?;
    let revision = session
        .retouch
        .revision(document)
        .ok_or("Wait for Retouch to finish updating.")?;
    let Some((path, stamp)) = revision.workfile.as_ref().zip(revision.stamp.as_ref()) else {
        return begin(session, window, document, 7_i32, None);
    };
    if !stamp.matches(path) {
        begin(session, window, document, 7_i32, None)?;
        return text(
            window,
            "delivery-status",
            "This project file changed outside Pancake. Choose a new destination.",
        );
    }
    let path =
        pancake::result_export::validate_destination(path, &super::protected_sources(session))?;
    let index = revision.index;
    let plan = super::WritePlan {
        output: Output::Retouch(document, index, Artifact::Project),
        path,
        prior: Some(std::sync::Arc::clone(stamp)),
    };
    super::start(session, window, plan, true)?;
    session.delivery.editor = Some(Draft {
        document,
        revision: index,
        direct: true,
        continue_transition: false,
        export_stacks: false,
    });
    text(window, "retouch-status", "Saving project…")?;
    text(window, "stack-status", "Saving Retouch project…")
}

/// Keep the leave request while opening an editable project destination.
/// # Errors
/// Returns an unavailable document or a workspace binding error.
pub(in crate::session) fn before_leave(
    session: &mut Session,
    window: &ComponentInstance,
    export_stacks: bool,
) -> UiResult {
    let document = super::super::retouch::focus_unsaved(session, window)?;
    super::set_prompt(window, "")?;
    begin(session, window, document, 7_i32, Some(export_stacks))
}

/// Preserve a dirty editor when Save project was invoked from the Stack workspace.
/// # Errors
/// Returns an unavailable editor or workspace binding failure.
pub(in crate::session) fn save_dirty(
    session: &mut Session,
    window: &ComponentInstance,
) -> UiResult {
    let document = super::super::retouch::focus_unsaved(session, window)?;
    begin(session, window, document, 7_i32, None)
}

/// Populate the same delivery sheet from a frozen editor identity.
/// # Errors
/// Returns an unavailable result label or a workspace binding error.
fn begin(
    session: &mut Session,
    window: &ComponentInstance,
    document: usize,
    kind: i32,
    leave: Option<bool>,
) -> UiResult {
    let revision = session
        .retouch
        .revision(document)
        .ok_or("Wait for the edited revision to finish loading.")?;
    let draft = Draft {
        document,
        revision: revision.index,
        continue_transition: leave.is_some(),
        export_stacks: leave.unwrap_or_default(),
        direct: false,
    };
    let result = session
        .results
        .iter()
        .find(|result| result.editor == document);
    let (label, stem, source_folder) = if let Some(result) = result {
        let source = result
            .stack
            .sources()
            .first()
            .ok_or("The result has no original sources.")?;
        (
            result.name.clone(),
            format!("{}-retouched", delivery::render_stem(source, &result.name)),
            source.parent(),
        )
    } else if let Some((workfile, name)) = revision
        .workfile
        .as_deref()
        .and_then(|path| path.file_stem().map(|name| (path, name)))
    {
        (
            name.to_string_lossy().into_owned(),
            delivery::suggest_stem(workfile, "retouched", draft.revision),
            workfile.parent(),
        )
    } else {
        ("Retouch project".into(), "pancake-retouched".into(), None)
    };
    let [width, height] = revision.size;
    let has_selection = revision.has_selection;
    let title = format!("{label} · Revision {}", draft.revision);
    let project = kind == 7_i32;
    let (heading, summary) = if project {
        ("Save project", format!("{title} · {width} × {height}"))
    } else {
        (
            title.as_str(),
            format!("{width} × {height} · Edited revision"),
        )
    };
    session.delivery.folder = session
        .delivery
        .defaults
        .folder
        .clone()
        .filter(|path| path.is_dir())
        .or_else(|| source_folder.filter(|_| project).map(Path::to_path_buf));
    session.delivery.queue = None;
    session.delivery.editor = Some(draft);
    session.delivery.conflict = None;
    show_recipe(session, window)?;
    text(
        window,
        "delivery-scope",
        if project { "project" } else { "retouch" },
    )?;
    text(window, "delivery-title", heading)?;
    text(window, "delivery-summary", &summary)?;
    text(window, "delivery-name", &stem)?;
    text(window, "delivery-queue-label", "")?;
    window.set_property("delivery-kind", kind.into())?;
    window.set_property("delivery-conflict", false.into())?;
    window.set_property("delivery-has-depth", false.into())?;
    window.set_property("delivery-has-attribution", false.into())?;
    window.set_property("delivery-has-selection", has_selection.into())?;
    window.set_property(
        "delivery-has-profile",
        result
            .is_some_and(|result| result.stack.has_profile())
            .into(),
    )?;
    window.set_property("delivery-revealable", false.into())?;
    text(
        window,
        "delivery-preview-target",
        &format!("retouch/{}:{}", draft.document, draft.revision),
    )?;
    show_sheet(session, window)
}

/// Validate and bind the chosen artifact to its original editor document.
/// # Errors
/// Returns an invalid recipe or an unsupported guarded delivery action.
pub(super) fn resolve(
    window: &ComponentInstance,
    args: &[Value],
    draft: Draft,
) -> UiResult<(Output, String)> {
    let RetouchDraft {
        artifact,
        file_name,
    } = delivery::request_retouch(window, args)?;
    if draft.continue_transition && artifact != Artifact::Project {
        return Err("Save the editable Retouch project before continuing.".into());
    }
    Ok((
        Output::Retouch(draft.document, draft.revision, artifact),
        file_name,
    ))
}

/// Commit the receipt and only advance a leave request after an editable project saves.
/// # Errors
/// Returns a missing draft, unavailable continuation, or a workspace binding error.
pub(super) fn complete(
    session: &mut Session,
    window: &ComponentInstance,
    document: usize,
    artifact: Artifact,
    path: PathBuf,
    project_checkpoint: Option<[usize; 4]>,
) -> UiResult {
    let draft = session
        .delivery
        .editor
        .ok_or("The Retouch delivery is unavailable.")?;
    if draft.document != document {
        return Err("A delivery completed for a different Retouch document.".into());
    }
    let receipts = session
        .delivery
        .editor_receipts
        .entry(document)
        .or_default();
    receipts.retain(|(previous, _)| {
        std::mem::discriminant(previous) != std::mem::discriminant(&artifact)
    });
    if let Some(checkpoint) = project_checkpoint {
        session
            .retouch
            .record_project_copy(document, checkpoint, path.clone());
    }
    if draft.direct {
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy();
        let message = format!("Saved {name}");
        text(window, "retouch-status", &message)?;
        text(window, "stack-status", &message)?;
    }
    let project = project_checkpoint.map(|_| path.clone());
    receipts.insert(0, (artifact, path));
    if let Some(path) = project {
        super::super::gallery::remember_project(session, window, &path);
    }
    refresh_receipts(session, window)?;
    window.set_property("delivery-revealable", true.into())?;
    if draft.continue_transition {
        close_sheet(session, window)?;
        if draft.export_stacks {
            super::super::export_before_transition(session, window, &[])?;
        } else if session.retouch.dirty() {
            before_leave(session, window, false)?;
        } else {
            super::super::confirm_transition(session, window, &[])?;
        }
    }
    Ok(())
}

/// Actual latest path for the selected editor's reveal action.
pub(super) fn latest(session: &Session) -> Option<&Path> {
    let document = session.delivery.editor?.document;
    session
        .delivery
        .editor_receipts
        .get(&document)?
        .first()
        .map(|(_, path)| path.as_path())
}
