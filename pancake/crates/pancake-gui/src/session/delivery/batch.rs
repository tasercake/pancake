//! Export frozen results from multiple projects with one destination and photo recipe.

use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use pancake::job::StackResult;
use pancake::result_export::{self, Artifact};
use pancake_workspace::delivery::{self, BatchPhoto};
use pancake_workspace::presentation::{UiResult, text};
use slint::ComponentHandle as _;
use slint_interpreter::{ComponentInstance, Value};

use super::{
    CANCELLED, Defaults, PhotoRecipe, Session, collision, fail, keep_both, protected_sources,
};
use crate::session::{projects, publish_desktop_action};

/// Bound metadata and the exact immutable retained pixels of one submission.
#[derive(Clone, Debug)]
pub(in crate::session) struct Item {
    /// Durable project and submission identity.
    pub job: BatchPhoto,
    /// A reference to resident result pixels, when still available.
    pub loaded: Option<Arc<StackResult>>,
    /// Exact lossless backing for the evicted result.
    pub cache: PathBuf,
    /// Original captures protected against publication.
    pub sources: Vec<PathBuf>,
}

/// A shared photo export draft covering the named finished jobs.
#[derive(Debug)]
pub(super) struct Draft {
    /// Results not yet written by this draft.
    remaining: Vec<Item>,
    /// Count written by a previous partial attempt in the same draft.
    completed: usize,
}

/// File publications that committed before a failure or cancellation.
#[derive(Debug)]
struct Outcome {
    /// Exact job with each actually committed path.
    saved: Vec<(BatchPhoto, PathBuf)>,
    /// The first failure preventing further deliveries.
    error: Option<String>,
}

/// Task-owned event delivered to Slint without polling.
#[derive(Debug)]
enum Event {
    /// The next file is being prepared for writing.
    Writing {
        /// One-based position in the current attempt.
        ordinal: usize,
        /// Remaining photos when this attempt started.
        total: usize,
    },
    /// Every file was delivered or the sequence stopped.
    Finished(Outcome),
}

/// Handle of one cancellable background batch publication.
#[derive(Debug)]
pub(super) struct Work {
    /// Shared operation cancellation boundary.
    cancelled: Arc<AtomicBool>,
    /// Latest event from the worker, with receipts carried in its terminal event.
    events: Arc<Mutex<Option<Event>>>,
    /// Encoding options kept for applying confirmed output receipts.
    artifact: Artifact,
}

impl Work {
    /// Ask the worker to discard the staged file and stop between results.
    pub(super) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

/// Open the shared export sheet without changing tabs or loading all retained pixels.
/// # Errors
/// Returns an absent result, unavailable cached render or sheet binding failure.
pub(in crate::session) fn open(session: &mut Session, window: &ComponentInstance) -> UiResult {
    open_items(session, window, false)
}

/// Export the current project's fused results using the same destination and settings.
/// # Errors
/// Returns an unavailable render or workspace binding error.
pub(super) fn open_project(session: &mut Session, window: &ComponentInstance) -> UiResult {
    open_items(session, window, true)
}

/// Bind the bulk sheet to either the queue or the current project.
/// # Errors
/// Returns an unavailable render, destination, or workspace binding.
fn open_items(session: &mut Session, window: &ComponentInstance, current: bool) -> UiResult {
    if session.delivery.writing() || session.file_panel.is_some() {
        return Ok(());
    }
    let items = if current {
        projects::project_output_items(session)?
    } else {
        projects::batch_output_items(session)?
    };
    if items.is_empty() {
        return Err("There are no finished stacks available to export.".into());
    }
    session.delivery.queue = None;
    session.delivery.editor = None;
    session.delivery.conflict = None;
    session.delivery.folder = session
        .delivery
        .defaults
        .folder
        .clone()
        .filter(|path| path.is_dir());
    session.delivery.batch = Some(Draft {
        remaining: items,
        completed: 0,
    });
    super::show_recipe(session, window)?;
    text(window, "delivery-scope", "batch")?;
    text(
        window,
        "delivery-title",
        if current {
            "Export all results"
        } else {
            "Export finished stacks"
        },
    )?;
    text(
        window,
        "delivery-summary",
        "Export the fused images together. Existing files are kept.",
    )?;
    text(window, "delivery-name", "")?;
    window.set_property("delivery-kind", 0_i32.into())?;
    window.set_property("delivery-conflict", false.into())?;
    window.set_property("delivery-has-profile", false.into())?;
    window.set_property("delivery-revealable", false.into())?;
    present(session, window)?;
    super::show_sheet(session, window)
}

/// Keep the list and count current after a partial delivery.
/// # Errors
/// Returns an absent draft or dynamic binding error.
fn present(session: &Session, window: &ComponentInstance) -> UiResult {
    let draft = session
        .delivery
        .batch
        .as_ref()
        .ok_or("Open a batch export first.")?;
    let total = draft.remaining.len().saturating_add(draft.completed);
    delivery::batch_names(
        window,
        draft.remaining.iter().map(|item| item.job.stem.clone()),
    )?;
    text(
        window,
        "delivery-queue-label",
        &format!("{} of {total} remaining", draft.remaining.len()),
    )
}

/// Confirm one encoder and directory and submit remaining entries on a single worker.
/// # Errors
/// Returns invalid settings, no writable target, or an unavailable thread.
pub(super) fn start(session: &mut Session, window: &ComponentInstance, args: &[Value]) -> UiResult {
    let artifact = delivery::batch_artifact(window, args)?;
    let path = session
        .delivery
        .folder
        .clone()
        .ok_or("Choose a destination folder.")?;
    let draft = session
        .delivery
        .batch
        .as_ref()
        .ok_or("Open a batch export first.")?;
    let items = draft.remaining.clone();
    if items.is_empty() {
        return Ok(());
    }
    let owner = window.as_weak();
    let cancelled = Arc::new(AtomicBool::new(false));
    let abort = Arc::clone(&cancelled);
    let events = Arc::new(Mutex::new(None));
    let ready = Arc::clone(&events);
    let mut protected = protected_sources(session);
    protected.extend(items.iter().flat_map(|item| item.sources.iter().cloned()));
    let profile = session.delivery.profile.clone();
    let _spawned = std::thread::Builder::new()
        .name("pancake-batch-export".into())
        .spawn(move || {
            let mut outcome = Outcome {
                saved: Vec::with_capacity(items.len()),
                error: None,
            };
            let total = items.len();
            for (index, item) in items.into_iter().enumerate() {
                publish_desktop_action(
                    &owner,
                    &ready,
                    Event::Writing {
                        ordinal: index.saturating_add(1),
                        total,
                    },
                );
                match publish(&item, artifact, &path, &protected, &abort) {
                    Ok(path) => {
                        let _recorded = crate::sources::remember_export(&profile, &path);
                        outcome.saved.push((item.job, path));
                    }
                    Err(error) => {
                        outcome.error = Some(if error == CANCELLED {
                            error
                        } else {
                            format!("{}: {error}", item.job.label)
                        });
                        break;
                    }
                }
            }
            publish_desktop_action(&owner, &ready, Event::Finished(outcome));
        })?;
    session.delivery.batch_work = Some(Work {
        cancelled,
        events,
        artifact,
    });
    window.set_property("delivery-busy", true.into())?;
    text(window, "delivery-error", "")?;
    text(window, "delivery-status", "Preparing batch export…")
}

/// Keep an occupied name intact and atomically refuse a newly occupied entry.
/// # Errors
/// Returns a missing image, collision, cancellation, or encoder failure.
fn publish(
    item: &Item,
    artifact: Artifact,
    folder: &Path,
    protected: &[PathBuf],
    cancelled: &AtomicBool,
) -> Result<PathBuf, String> {
    let cancelled_now = || cancelled.load(Ordering::Acquire);
    if cancelled_now() {
        return Err(CANCELLED.into());
    }
    let mut path = folder.join(format!("{}.{}", item.job.stem, artifact.suffix()));
    if collision(&path).map_err(|error| error.to_string())? {
        path = keep_both(&path).map_err(|error| error.to_string())?;
    }
    let path = result_export::validate_destination(&path, protected)?;
    let loaded = if let Some(stack) = &item.loaded {
        Arc::clone(stack)
    } else {
        let file = File::open(&item.cache).map_err(|error| error.to_string())?;
        Arc::new(StackResult::read_cache(BufReader::new(file))?)
    };
    let encoder = result_export::prepare(&loaded, artifact, &path, |_, _| !cancelled_now())?;
    if cancelled_now() {
        return Err(CANCELLED.into());
    }
    let _published = encoder.publish_no_replace()?;
    Ok(path)
}

/// Apply the actual progress and record only physically published files.
/// # Errors
/// Returns an unavailable batch job, catalog or Slint binding error.
pub(super) fn advance(session: &mut Session, window: &ComponentInstance) -> UiResult {
    let event = session
        .delivery
        .batch_work
        .as_ref()
        .and_then(|work| work.events.lock().ok()?.take());
    match event {
        Some(Event::Writing { ordinal, total }) => {
            if session
                .delivery
                .batch_work
                .as_ref()
                .is_some_and(|work| work.cancelled.load(Ordering::Acquire))
            {
                return Ok(());
            }
            text(
                window,
                "delivery-status",
                &format!("Exporting {ordinal} of {total}…"),
            )
        }
        Some(Event::Finished(outcome)) => {
            let work = session
                .delivery
                .batch_work
                .take()
                .ok_or("The batch export is unavailable.")?;
            finish(session, window, work.artifact, outcome)
        }
        None => Ok(()),
    }
}

/// Retain receipts from partial runs and leave uncommitted items ready for another attempt.
/// # Errors
/// Returns a missing draft, invalid job or export preferences error.
fn finish(
    session: &mut Session,
    window: &ComponentInstance,
    artifact: Artifact,
    outcome: Outcome,
) -> UiResult {
    window.set_property("delivery-busy", false.into())?;
    let draft = session
        .delivery
        .batch
        .as_mut()
        .ok_or("The batch export has closed.")?;
    drop(draft.remaining.drain(..outcome.saved.len()));
    draft.completed = draft.completed.saturating_add(outcome.saved.len());
    let completed = draft.completed;
    if let Some((_, last)) = outcome.saved.last() {
        projects::record_batch_outputs(session, window, artifact, &outcome.saved)?;
        session.delivery.defaults = Defaults {
            folder: last.parent().map(Path::to_path_buf),
            photo: PhotoRecipe::from_artifact(artifact),
        };
        if let Err(error) = session.delivery.defaults.store(&session.delivery.profile) {
            text(
                window,
                "delivery-error",
                &format!("Could not remember export preferences: {error}"),
            )?;
        }
    }
    present(session, window)?;
    if let Some(error) = outcome.error {
        if error == CANCELLED {
            return text(
                window,
                "delivery-status",
                &format!("Saved {completed} files. Export cancelled."),
            );
        }
        return fail(window, &format!("Saved {completed} files. {error}"));
    }
    window.set_property("delivery-destination-ready", false.into())?;
    text(
        window,
        "delivery-status",
        &format!("Saved {completed} files."),
    )
}

#[cfg(test)]
mod tests {
    //! Batch publication tests that use the same immutable result and writer as desktop delivery.

    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use pancake::config::{AlignmentMode, BitDepth, DevicePreference, JobConfig, JobSettings};
    use pancake::image_io::{ExportFormat, SampleEncoding, decode};
    use pancake::job::{Options, run};
    use pancake::result_export::Artifact;
    use pancake_workspace::delivery::BatchPhoto;

    use super::{CANCELLED, Item, publish};

    /// A completed submission keeps an occupied destination and cancels before the next file.
    /// # Errors
    /// Returns unavailable test originals, an unexpected file write or a wrong output precision.
    #[test]
    fn grouped_publication_keeps_an_existing_file_and_honors_cancel()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../assets/quickstart");
        let sources = vec![
            fixture.join("focus-far.png"),
            fixture.join("focus-near.png"),
        ];
        let config = JobConfig::ordered(
            &sources,
            None,
            JobSettings {
                alignment: AlignmentMode::Off,
                device: DevicePreference::Cpu,
                ..JobSettings::default()
            },
        )?;
        let result = run(config, &Options::default(), |_| {})?;
        let item = Item {
            job: BatchPhoto {
                job: Some(2),
                project: 1,
                variant: 0,
                label: "Fern · Job 2".into(),
                stem: "fern-job-02".into(),
            },
            loaded: Some(Arc::new(result)),
            cache: PathBuf::new(),
            sources,
        };
        let tmp = tempfile::tempdir()?;
        let existing = tmp.path().join("fern-job-02.tif");
        std::fs::write(&existing, b"previous export")?;
        let artifact = Artifact::Image {
            format: ExportFormat::Tiff,
            depth: BitDepth::Sixteen,
            quality: 95,
        };
        let cancelled = AtomicBool::new(false);
        let path = publish(&item, artifact, tmp.path(), &item.sources, &cancelled)?;
        if path != tmp.path().join("fern-job-02 (2).tif")
            || std::fs::read(existing)? != b"previous export"
            || decode(&path)?.sample_encoding() != SampleEncoding::U16
        {
            return Err("Batch publication replaced a file or changed output precision.".into());
        }
        cancelled.store(true, Ordering::Release);
        if !matches!(publish(&item, artifact, tmp.path(), &item.sources, &cancelled), Err(error) if error == CANCELLED)
            || tmp.path().join("fern-job-02 (3).tif").exists()
        {
            return Err("A cancelled batch advanced to another output.".into());
        }
        Ok(())
    }
}
