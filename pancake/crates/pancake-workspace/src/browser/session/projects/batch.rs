//! Browser admission and exact result routing for the Batch inspector.

use std::collections::{BTreeMap, BTreeSet};

use pancake::config::DevicePreference;
use pancake::project::Phase;
use serde_json::Value as Json;
use slint_interpreter::ComponentInstance;

use super::super::jobs::{BatchDeliveryItem, BatchDeliverySettled};
use super::{Jobs, Session, Source, persist, record, register_variant, select, source_files, sync};
use crate::presentation::{UiResult, text, value};

/// A worker ticket is dispatched only after its admission is committed to storage.
#[derive(Debug)]
pub(super) struct Ticket {
    /// Durable job identity independent of projects and viewport.
    job: u32,
    /// Browser worker request ID.
    worker: u32,
    /// Profile write that must be acknowledged before launching the worker request.
    awaiting: Option<u32>,
    /// Original browser File identities in frozen order.
    files: Vec<u32>,
}

/// Apply selection, review, or runner controls from the shared inspector.
/// # Errors
/// Returns an invalid job, binding or browser operation error.
pub(super) fn command(
    session: &mut Session,
    window: &ComponentInstance,
    action: &str,
    id: u32,
) -> UiResult {
    match action {
        "batch-choose" => {
            sync(session, window)?;
            session
                .projects
                .desk
                .choose(&session.projects.profile.batch);
        }
        "batch-toggle" => session
            .projects
            .desk
            .toggle(&session.projects.profile.batch, id),
        "batch-back" => session.projects.desk.dismiss(),
        "batch-start" | "batch-stage" => {
            if session.projects.background.is_some() {
                return Ok(());
            }
            sync(session, window)?;
            session
                .projects
                .desk
                .submit(&mut session.projects.profile.batch)?;
            if action == "batch-start" {
                return resume(session, window);
            }
            session.projects.stage_write = Some(next_write(session)?);
            text(window, "batch-save-status", "Saving batch…")?;
            return persist(session, window);
        }
        "batch-resume" => return resume(session, window),
        "batch-review" => return review(session, window, id),
        "batch-export" => return open_delivery(session, window),
        "batch-relink" => {
            let _entry = session.projects.profile.batch.job(id)?;
            session.projects.relink_job = Some(id);
            return session.open(window, "relink-stack", None);
        }
        "batch-retry" => {
            sync(session, window)?;
            session.projects.profile.batch.retry(id)?;
        }
        "batch-remove" => {
            let project = session.projects.profile.batch.job(id)?.project;
            session.projects.profile.batch.remove_job(id)?;
            if session.projects.profile.batch.tab(project).is_err() {
                let _released = session.projects.profile.sources.remove(&project);
                session.release_files()?;
            }
        }
        _ => return Err("Unknown Batch command.".into()),
    }
    session.projects.show(window)?;
    if matches!(action, "batch-retry" | "batch-remove") {
        persist(session, window)?;
    }
    Ok(())
}

/// Stop an active submission or withdraw it before the storage acknowledgement.
/// # Errors
/// Returns an invalid batch state or failed browser dispatch.
pub(super) fn stop(session: &mut Session, window: &ComponentInstance) -> UiResult {
    if let Some(ticket) = &session.projects.background {
        if ticket.awaiting.is_some() {
            pause_for_error(session, window, "This stack will restart when you resume.")?;
            return persist(session, window);
        }
        let worker = ticket.worker;
        super::send(
            &session.host,
            &serde_json::json!({ "type": "cancel", "id": worker }),
        )?;
    }
    session.projects.show(window)
}

/// Start or resume only once the foreground worker is available.
/// # Errors
/// Returns a binding or browser dispatch failure.
fn resume(session: &mut Session, window: &ComponentInstance) -> UiResult {
    if session.projects.background.is_some()
        || session.jobs.active_id().is_some()
        || !value::<bool>(window, "compute-ready")?
    {
        return Ok(());
    }
    text(window, "batch-save-status", "")?;
    session.projects.desk.continuing = true;
    next(session, window)
}

/// Resolve each next bracket from its own catalog independent of the selected tab.
/// # Errors
/// Returns an exhausted identity or a profile storage error.
fn next(session: &mut Session, window: &ComponentInstance) -> UiResult {
    while session.projects.desk.continuing {
        let Some(job) = session.projects.profile.batch.start_next()? else {
            session.projects.desk.continuing = false;
            break;
        };
        let sources = match source_files(session, job.project, &job.recipe) {
            Ok(sources) => sources,
            Err(error) => {
                session.projects.profile.batch.fail(job.id, error, true)?;
                continue;
            }
        };
        session.projects.background = Some(Ticket {
            job: job.id,
            worker: session.jobs.request_id()?,
            awaiting: Some(next_write(session)?),
            files: sources.iter().map(|source| source.id).collect(),
        });
        crate::projects::begin_progress(window)?;
        if let Err(error) = persist(session, window) {
            pause_for_error(session, window, &error.to_string())?;
        }
        return Ok(());
    }
    persist(session, window)
}

/// Predict the identity of the immediately following session write.
/// # Errors
/// Returns an exhausted write identity.
fn next_write(session: &Session) -> Result<u32, String> {
    session
        .projects
        .write
        .get()
        .checked_add(1)
        .ok_or_else(|| "Batch storage identity exhausted.".into())
}

/// Publish staged state or dispatch an acknowledged worker ticket.
/// # Errors
/// Returns a missing job or failed browser binding.
pub(in crate::browser::session) fn acknowledge(
    session: &mut Session,
    window: &ComponentInstance,
    write: u32,
) -> UiResult {
    if session.projects.stage_write == Some(write) {
        session.projects.stage_write = None;
        text(window, "batch-save-status", "Saved for later")?;
    }
    if let Some(ticket) = &mut session.projects.background
        && ticket.awaiting == Some(write)
    {
        ticket.awaiting = None;
        let mut settings = session
            .projects
            .profile
            .batch
            .job(ticket.job)?
            .recipe
            .settings;
        settings.device = DevicePreference::Gpu;
        settings.gpu_id = None;
        if let Err(error) = Jobs::dispatch_stack(
            &session.host,
            ticket.worker,
            &ticket.files,
            settings,
            true,
            None,
        ) {
            pause_for_error(session, window, &error.to_string())?;
        }
    }
    Ok(())
}

/// Surface a failed transaction and withdraw any unacknowledged admission.
/// # Errors
/// Returns a stale job or failed inspector binding.
pub(in crate::browser::session) fn write_failed(
    session: &mut Session,
    window: &ComponentInstance,
    write: u32,
    message: &str,
) -> UiResult {
    if session.projects.stage_write == Some(write) {
        session.projects.stage_write = None;
    }
    let message = format!("Could not save Batch. {message}");
    if session
        .projects
        .background
        .as_ref()
        .is_some_and(|ticket| ticket.awaiting == Some(write))
    {
        pause_for_error(session, window, &message)
    } else {
        session.projects.desk.continuing = false;
        text(window, "batch-save-status", &message)?;
        session.projects.show(window)
    }
}

/// Suspend the batch after a lost browser worker or failed start.
/// # Errors
/// Returns a job or workspace state error.
pub(in crate::browser::session) fn pause_for_error(
    session: &mut Session,
    window: &ComponentInstance,
    message: &str,
) -> UiResult {
    if let Some(ticket) = session.projects.background.take() {
        session
            .projects
            .profile
            .batch
            .finish(ticket.job, Phase::Waiting)?;
    }
    session.projects.desk.continuing = false;
    text(window, "batch-save-status", message)?;
    session.projects.show(window)
}

/// Consume only replies belonging to a separately admitted batch worker operation.
/// # Errors
/// Returns invalid worker metadata or a persistence error.
pub(in crate::browser::session) fn receive(
    session: &mut Session,
    window: &ComponentInstance,
    serialized: &str,
) -> UiResult<bool> {
    let Some(ticket) = &session.projects.background else {
        return Ok(false);
    };
    let event: Json = serde_json::from_str(serialized)?;
    if event.get("id").and_then(Json::as_u64) != Some(u64::from(ticket.worker)) {
        return Ok(false);
    }
    let id = ticket.job;
    match event.get("type").and_then(Json::as_str).unwrap_or_default() {
        "job-state" => {
            if let Some(snapshot) = event.get("snapshot") {
                crate::projects::show_progress(window, snapshot)?;
            }
        }
        "result" => {
            session.projects.background = None;
            if let Err(error) = complete(session, window, id, &event) {
                session
                    .projects
                    .profile
                    .batch
                    .fail(id, error.to_string(), false)?;
            }
            next(session, window)?;
        }
        "stack-error" => {
            session.projects.background = None;
            let message = event
                .get("message")
                .and_then(Json::as_str)
                .unwrap_or("This stack failed.");
            let relink = event
                .get("needsRelink")
                .and_then(Json::as_bool)
                .unwrap_or_default();
            session
                .projects
                .profile
                .batch
                .fail(id, message.into(), relink)?;
            next(session, window)?;
        }
        "cancelled" => {
            pause_for_error(session, window, "This stack will restart when you resume.")?;
            persist(session, window)?;
        }
        _ => return Ok(false),
    }
    Ok(true)
}

/// Record the exact finished variant and expose it without replacing the visible preview.
/// # Errors
/// Returns invalid result metadata or an unavailable lossless cache.
fn complete(session: &mut Session, window: &ComponentInstance, id: u32, event: &Json) -> UiResult {
    if event.get("backing").and_then(Json::as_str).is_none() || event.get("review").is_none() {
        return Err("The browser could not retain the full-resolution stack.".into());
    }
    let job = session.projects.profile.batch.job(id)?.clone();
    let ordinal = record(session, job.project, None, job.recipe, event)?;
    if session.projects.profile.batch.active() == Some(job.project) {
        if let Some(entry) = register_variant(session, job.project, ordinal)? {
            session.jobs.append_stored(window, &session.host, entry)?;
        }
    } else if session.projects.inactive.contains_key(&job.project)
        && let Some(entry) = register_variant(session, job.project, ordinal)?
        && let Some(tab) = session.projects.inactive.get_mut(&job.project)
    {
        tab.results.push(entry);
    }
    session.projects.profile.batch.complete(id, ordinal, None)?;
    Ok(())
}

/// Review the exact submission result even after its tab was closed.
/// # Errors
/// Returns an unavailable render or browser operation failure.
fn review(session: &mut Session, window: &ComponentInstance, id: u32) -> UiResult {
    let job = session.projects.profile.batch.job(id)?;
    let project = job.project;
    let ordinal = job
        .result
        .ok_or("This job has no retained render to review.")?;
    select(session, window, project)?;
    if value::<bool>(window, "retouch-active")? {
        super::retouch::toggle(session, window, &[])?;
    }
    let worker = session
        .projects
        .images
        .get(&(project, ordinal))
        .copied()
        .ok_or("The full-resolution render is unavailable on this device.")?;
    let result = (0..)
        .map_while(|index| session.jobs.id_at(index).map(|id| (index, id)))
        .find_map(|(index, id)| (id == worker).then_some(index))
        .ok_or("The selected batch render is unavailable.")?;
    session.select_result(window, result)
}

/// Freeze the queue's result identities without changing the active project.
/// # Errors
/// Returns a missing retained result or invalid workspace binding.
fn open_delivery(session: &mut Session, window: &ComponentInstance) -> UiResult {
    let photos = crate::delivery::batch_photos(&session.projects.profile.batch);
    let mut jobs = Vec::with_capacity(photos.len());
    for photo in photos {
        let key = (photo.project, photo.variant);
        if !session.projects.images.contains_key(&key) {
            let _registered = register_variant(session, photo.project, photo.variant)?;
        }
        let result = session
            .projects
            .images
            .get(&key)
            .copied()
            .ok_or_else(|| format!("{} is unavailable on this device.", photo.label))?;
        jobs.push(BatchDeliveryItem { photo, result });
    }
    session.jobs.open_batch_delivery(window, jobs)
}

/// Persist a confirmed file on its exact queue job.
/// # Errors
/// Returns a removed result or an unavailable catalog.
pub(in crate::browser::session) fn record_output(
    session: &mut Session,
    window: &ComponentInstance,
    settled: &BatchDeliverySettled,
) -> UiResult {
    let photo = &settled.item.photo;
    if let (Some(job), Some((receipt, name))) = (photo.job, &settled.confirmed) {
        session
            .projects
            .profile
            .batch
            .record_output(job, photo.variant, name.into())?;
        let _previous = session.projects.batch_receipts.insert(*receipt, job);
        persist(session, window)?;
    }
    Ok(())
}

/// Clear queue receipts only for handles the host confirms were replaced.
/// # Errors
/// Returns an unavailable catalog or workspace binding failure.
pub(in crate::browser::session) fn invalidate_outputs(
    session: &mut Session,
    window: &ComponentInstance,
    replaced: &[u32],
) -> UiResult {
    let mut changed = false;
    for receipt in replaced {
        if let Some(job) = session.projects.batch_receipts.remove(receipt) {
            changed |= session.projects.profile.batch.invalidate_job_output(job);
        }
    }
    if changed {
        persist(session, window)?;
    }
    Ok(())
}

/// Link replacement Files to one frozen job even if its tab is closed.
/// # Errors
/// Returns a missing or ambiguous original or a storage error.
pub(super) fn relink(
    session: &mut Session,
    window: &ComponentInstance,
    id: u32,
    sources: Vec<Source>,
) -> UiResult {
    let job = session.projects.profile.batch.job(id)?;
    let owner = job.project;
    let mut by_name = BTreeMap::new();
    for source in sources {
        if by_name.insert(source.name.clone(), source).is_some() {
            return Err("Choose one bracket folder. Two originals have the same filename.".into());
        }
    }
    let mut replacements = Vec::new();
    let mut paths = BTreeSet::new();
    for path in job.recipe.included_paths() {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("An original has no usable filename.")?;
        let mut source = by_name
            .remove(name)
            .ok_or_else(|| format!("Choose a folder containing {name}."))?;
        source.recipe_path = Some(path.to_path_buf());
        let _added = paths.insert(path.to_path_buf());
        replacements.push(source);
    }
    session
        .projects
        .profile
        .batch
        .relink_job(id, &BTreeMap::new())?;
    let known = session.projects.profile.sources.entry(owner).or_default();
    known.retain(|source| !paths.contains(source.link()));
    known.extend(replacements);
    if session.projects.profile.batch.active() == Some(owner) {
        for source in &mut session.sources {
            if let Some(replacement) = known.iter().find(|entry| entry.link() == source.link()) {
                source.id = replacement.id;
            }
        }
    }
    text(
        window,
        "batch-save-status",
        "Originals linked. Choose Retry to run this stack.",
    )?;
    persist(session, window)?;
    session.release_files()
}
