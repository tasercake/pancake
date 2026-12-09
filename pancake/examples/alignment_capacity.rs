//! Measure the native worker's live preview and checkpoint behavior on a large bracket.

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use pancake::config::{
    AlignmentMode, AlignmentReference, DevicePreference, JobConfig, JobSettings,
};
use pancake::job::{JobError, JobState, Options, StackWorker};
use pancake::runtime::{Backend, RuntimeOverride};

/// Timeout for an individual worker delivery while processing the fixture.
const TIMEOUT: Duration = Duration::from_secs(180);

/// Measure one stack through pause and resume, then cancel a second after its first preview.
/// # Errors
/// Returns a source, runtime, publication, or lifecycle error.
fn main() -> Result<(), String> {
    let mut arguments = std::env::args_os().skip(1);
    let (device, backend, runtime) = match arguments.next().as_deref().and_then(|arg| arg.to_str())
    {
        Some("cpu") => (DevicePreference::Cpu, Backend::Cpu, None),
        Some("gpu") => (
            DevicePreference::Gpu,
            Backend::Gpu,
            Some(RuntimeOverride::Wgpu),
        ),
        _ => return Err("Pass cpu or gpu, then the ordered qualification frames.".into()),
    };
    let paths: Vec<PathBuf> = arguments.map(PathBuf::from).collect();
    let settings = JobSettings {
        alignment: AlignmentMode::Auto,
        alignment_reference: AlignmentReference::Auto,
        device,
        ..JobSettings::default()
    };
    let (signal, updates) = mpsc::channel();
    let mut worker = StackWorker::with_updates(
        Options {
            runtime,
            ..Options::default()
        },
        move || {
            let _closed = signal.send(());
        },
    )?;

    let start = Instant::now();
    let generation = worker.start(JobConfig::ordered(&paths, None, settings)?)?;
    let mut first_preview = None;
    let mut pause = None;
    let mut paused_in = None;
    let outcome = loop {
        updates
            .recv_timeout(TIMEOUT)
            .map_err(|error| error.to_string())?;
        let Some(update) = worker.take_update()? else {
            continue;
        };
        if update.snapshot.generation != generation {
            continue;
        }
        if let Some(result) = update.result {
            break result.map_err(|error| error.to_string())?;
        }
        if update.preview.is_some() && first_preview.is_none() {
            first_preview = Some(start.elapsed());
        }
        if first_preview.is_some() && pause.is_none() && update.snapshot.can_pause() {
            let now = Instant::now();
            if !worker.pause(generation)? {
                return Err("The active worker rejected Pause.".into());
            }
            pause = Some(now);
        }
        if let Some(requested) = pause
            && update.snapshot.state == JobState::Paused
            && paused_in.is_none()
        {
            paused_in = Some(requested.elapsed());
            if !worker.resume(generation)? {
                return Err("The paused worker rejected Resume.".into());
            }
        }
    };
    let elapsed = start.elapsed();
    let gallery = outcome.frame_review();
    let warnings = gallery
        .frames
        .iter()
        .filter(|frame| frame.fallback_issue().is_some())
        .count();
    if outcome.backend() != backend || outcome.source_count() != paths.len() || warnings == 0 {
        return Err("The expected runtime or original-placement warning was lost.".into());
    }
    let first_preview = first_preview.ok_or("The worker did not publish a live preview.")?;
    let paused_in = paused_in.ok_or("The worker did not acknowledge Pause.")?;
    drop(outcome);

    let cancelled_in = cancel_after_preview(
        &mut worker,
        &updates,
        JobConfig::ordered(&paths, None, settings)?,
    )?;
    writeln!(
        std::io::stdout().lock(),
        "{}",
        serde_json::json!({
            "frames": paths.len(),
            "size": gallery.canvas,
            "crop": gallery.crop,
            "backend": format!("{backend:?}"),
            "original_placement_warnings": warnings,
            "first_preview_s": first_preview.as_secs_f64(),
            "finished_s": elapsed.as_secs_f64(),
            "pause_ack_s": paused_in.as_secs_f64(),
            "cancel_ack_s": cancelled_in.as_secs_f64(),
        })
    )
    .map_err(|error| error.to_string())
}

/// Time acknowledged stop after the first live preview from a new generation.
/// # Errors
/// Returns a worker, notification, or control error.
fn cancel_after_preview(
    worker: &mut StackWorker,
    updates: &mpsc::Receiver<()>,
    config: JobConfig,
) -> Result<Duration, String> {
    let generation = worker.start(config)?;
    let mut cancelled: Option<Instant> = None;
    loop {
        updates
            .recv_timeout(TIMEOUT)
            .map_err(|error| error.to_string())?;
        let Some(update) = worker.take_update()? else {
            continue;
        };
        if update.snapshot.generation != generation {
            continue;
        }
        if let Some(result) = update.result {
            if let (Err(JobError::Cancelled), Some(begin)) = (result, cancelled) {
                return Ok(begin.elapsed());
            }
            return Err(
                "The cancellation trial unexpectedly transferred a result or error.".into(),
            );
        }
        if let Some(begin) = cancelled
            && update.snapshot.state == JobState::Idle
            && update.snapshot.cancel_acknowledged.is_some()
        {
            return Ok(begin.elapsed());
        }
        if update.preview.is_some() && cancelled.is_none() && update.snapshot.can_cancel() {
            let now = Instant::now();
            if !worker.cancel(generation)? {
                return Err("The active worker rejected Stop.".into());
            }
            cancelled = Some(now);
        }
    }
}
