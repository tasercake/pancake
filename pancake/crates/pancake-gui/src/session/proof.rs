//! Native proof bridge with I/O and regional fusion off the UI thread.

use std::fs::File;
use std::io::BufReader;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use pancake::config::JobConfig;
use pancake::image_io::RgbImage;
use pancake::job::region::{ProofRegion, render_files};
use pancake::job::{Generation, JobControl, Options, StackResult};
use pancake::preview::{Quality, Raster};
use pancake_workspace::presentation::{UiResult, text};
use pancake_workspace::proof::{self, Action};
use slint::ComponentHandle as _;
use slint_interpreter::{ComponentInstance, Value};

use super::{Session, projects};

/// One immutable proof operation independent of the current viewer result.
#[derive(Debug)]
pub(super) struct State {
    /// Native runtime and work budget shared with ordinary stack jobs.
    options: Options,
    /// Worker ticket whose resources have not necessarily been released yet.
    pending: Option<Pending>,
}

/// Checkpoint control plus a completion witness for render and compare.
#[derive(Debug)]
struct Pending {
    /// The regional renderer supports bounded cancellation.
    control: Option<JobControl>,
    /// Comparison and rendering both release their working data before this flag.
    done: Arc<AtomicBool>,
}

impl State {
    /// Capture the same runtime selection used by the regular stack worker.
    pub(super) const fn new(options: Options) -> Self {
        Self {
            options,
            pending: None,
        }
    }

    /// Invalidate the pending rendering at its next safe checkpoint.
    /// # Errors
    /// Returns a poisoned job controller error.
    fn cancel(&self) -> UiResult {
        if let Some(control) = self
            .pending
            .as_ref()
            .and_then(|pending| pending.control.as_ref())
        {
            let _acknowledged = control.cancel()?;
        }
        Ok(())
    }

    /// Reserve one background execution and submit its immutable display result.
    /// # Errors
    /// Returns a thread startup or workspace initialization failure.
    fn start(
        &mut self,
        window: &ComponentInstance,
        id: i32,
        control: Option<JobControl>,
        work: impl FnOnce() -> Result<(Raster, Option<Raster>), String> + Send + 'static,
    ) -> UiResult {
        let owner = window.as_weak();
        let done = Arc::new(AtomicBool::new(false));
        let finished = Arc::clone(&done);
        let _spawned = std::thread::Builder::new()
            .name("pancake-proof".into())
            .spawn(move || {
                let result = work();
                finished.store(true, Ordering::Release);
                let _displayed = owner.upgrade_in_event_loop(move |window| {
                    let outcome = match result {
                        Ok((left, right)) => {
                            proof::show_rasters(&window, id, &left, right.as_ref())
                        }
                        Err(message) => proof::fail(&window, id, &message),
                    };
                    if let Err(error) = outcome {
                        let _shown = proof::fail(&window, id, &error.to_string());
                    }
                });
            })?;
        self.pending = Some(Pending { control, done });
        Ok(())
    }
}

/// Handle the shared proof pane while keeping its errors inside that pane.
/// # Errors
/// Returns an invalid Slint binding or disconnected worker.
pub(super) fn command(
    session: &mut Session,
    window: &ComponentInstance,
    args: &[Value],
) -> UiResult {
    if let Err(error) = execute(session, window, proof::action(args)) {
        window.set_property("proof-busy", false.into())?;
        text(window, "proof-status", &error.to_string())?;
    }
    Ok(())
}

/// Capture the active source selection or the exact retained result handles.
/// # Errors
/// Returns invalid inputs, incompatible canvases, or a busy worker.
fn execute(
    session: &mut Session,
    window: &ComponentInstance,
    action: UiResult<Action>,
) -> UiResult {
    let action = action?;
    if matches!(action, Action::Close) {
        let _ticket = proof::close(window)?;
        return session.proof.cancel();
    }
    if session.generation.is_some()
        || session
            .proof
            .pending
            .as_ref()
            .is_some_and(|pending| !pending.done.load(Ordering::Acquire))
    {
        return Err("Wait for the current render to finish before starting a proof.".into());
    }
    match action {
        Action::Render(region) => {
            let paths = session
                .sources
                .paths()
                .iter()
                .zip(session.sources.membership())
                .filter(|(_, included)| *included)
                .map(|(path, _)| path.clone())
                .collect::<Vec<_>>();
            let config = JobConfig::ordered(&paths, None, projects::settings(session, window)?)?;
            let options = session.proof.options.clone();
            let id = proof::begin(window, "Preparing regional proof…")?;
            let owner = window.as_weak();
            let control = JobControl::observed(
                Generation::from_counter(u64::try_from(id)?),
                config.inputs().len(),
                Arc::new(move |snapshot| {
                    let _published = owner.upgrade_in_event_loop(move |window| {
                        let _shown =
                            proof::progress(&window, id, snapshot.completed, snapshot.total);
                    });
                }),
            )?;
            let worker = control.clone();
            session.proof.start(window, id, Some(control), move || {
                let image = render_files(&config, &options, &worker, region).map_err(message)?;
                Ok((raster(&image)?, None))
            })
        }
        Action::Compare {
            rows: [a, b],
            region,
        } => {
            let [a, b] = [usize::try_from(a)?, usize::try_from(b)?];
            let a = &session
                .results
                .get(a)
                .ok_or("Saved render A is unavailable.")?
                .stack;
            let b = &session
                .results
                .get(b)
                .ok_or("Saved render B is unavailable.")?
                .stack;
            if a.canvas() != b.canvas() || a.sources().first() != b.sources().first() {
                return Err("Choose renders based on the same first capture and canvas.".into());
            }
            let region = region.map_or_else(|| ProofRegion::centered(a.crop(), b.crop()), Ok)?;
            region.check_within(a.crop())?;
            region.check_within(b.crop())?;
            let a = a.proof_source();
            let b = b.proof_source();
            let id = proof::begin(window, "Reading exact render pixels…")?;
            session.proof.start(window, id, None, move || {
                Ok((
                    rendered_region(a, region)?,
                    Some(rendered_region(b, region)?),
                ))
            })
        }
        Action::Close => Ok(()),
    }
}

/// Read one archived render at a time and retain only its bounded comparison samples.
/// # Errors
/// Returns unavailable, invalid, or out-of-crop saved data.
fn rendered_region(
    (resident, backing): (Option<Arc<StackResult>>, PathBuf),
    region: ProofRegion,
) -> Result<Raster, String> {
    if let Some(stack) = resident {
        return raster(&region.copy_pixels(stack.image(), stack.crop())?);
    }
    let stack = StackResult::read_cache(BufReader::new(File::open(backing).map_err(message)?))?;
    raster(&region.copy_pixels(stack.image(), stack.crop())?)
}

/// Display every source-resolution sample in the chosen proof rectangle.
/// # Errors
/// Returns an invalid display shape or color transform.
fn raster(image: &RgbImage) -> Result<Raster, String> {
    let [width, height] = [image.width(), image.height()];
    Raster::sample(
        image,
        Quality::Viewport([
            u32::try_from(width).map_err(message)?,
            u32::try_from(height).map_err(message)?,
        ]),
    )
}

/// Preserve diagnostics across the native proof worker boundary.
fn message(error: impl std::fmt::Display) -> String {
    error.to_string()
}
