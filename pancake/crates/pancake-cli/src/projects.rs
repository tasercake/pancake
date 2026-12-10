//! Headless stack project and persistent batch entry points.

use std::{
    fs::{self, OpenOptions},
    io::{self, Seek as _, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

use clap::{Args, Subcommand};
use pancake::{
    config::{
        AlignmentCorrection, AlignmentMode, DevicePreference, JobConfig, Method, ReviewPolicy,
    },
    job::{Options, StackResult, run},
    project::{
        Batch, Entry, Phase, Project, Recipe, Variant, discard_delivery, discover_bracket_report,
        missing_replacements, publish_delivery, read_document, stage_delivery, write_document,
    },
};

/// Work with re-runnable stack projects and their persistent queue.
#[derive(Debug, Args)]
#[command(version)]
pub struct ProjectArgs {
    /// Project operation.
    #[command(subcommand)]
    operation: Operation,
}

/// Workfile operations shared with the graphical project catalog.
#[derive(Debug, Subcommand)]
enum Operation {
    /// Save an ordered bracket and processing settings before rendering.
    Create {
        /// Literal files or quoted globs, as in an ordinary stack.
        #[arg(long, num_args = 2.., required = true)]
        input: Vec<PathBuf>,
        /// Destination for the re-runnable .pancake document.
        #[arg(long)]
        output: PathBuf,
        /// Preserve literal input order.
        #[arg(long)]
        keep_order: bool,
        /// Stacking method, using the ordinary option vocabulary.
        #[arg(long)]
        method: Option<Method>,
        /// Align automatically by default or copy the setting from --settings-from.
        #[arg(long, value_name = "MODE", value_parser = super::alignment_mode_parser())]
        alignment_mode: Option<AlignmentMode>,
        /// Override the default or copied crop.
        #[command(flatten)]
        crop: super::CropArgs,
        /// Choose require-review or allow-warnings for rendered delivery.
        #[arg(long)]
        delivery_policy: Option<ReviewPolicy>,
        /// Copy numerical and delivery settings from an existing project.
        #[arg(long)]
        settings_from: Option<PathBuf>,
    },
    /// Create one editable project per folder containing a bracket.
    Import {
        /// Parent folder with one containing folder per bracket.
        folder: PathBuf,
        /// Directory that receives the .pancake files.
        #[arg(long)]
        output_directory: PathBuf,
    },
    /// Print the saved recipe, named variants, and exact registration as JSON.
    Inspect {
        /// A saved .pancake stack project.
        project: PathBuf,
    },
    /// Restore settings or delete a stack result in a new project file.
    Edit {
        /// A saved .pancake stack project.
        project: PathBuf,
        /// Destination for the edited stack project.
        #[arg(long)]
        output: PathBuf,
        /// Edit to apply to one named result.
        #[command(subcommand)]
        action: ResultEdit,
    },
    /// Re-run a saved bracket or one of its named variants.
    Run {
        /// A saved .pancake stack project.
        project: PathBuf,
        /// Destination of the full-resolution fused image.
        #[arg(long)]
        output: PathBuf,
        /// Name of a saved render recipe.
        #[arg(long)]
        variant: Option<String>,
        /// Move one included source in the variant's saved geometry.
        #[arg(long, requires = "variant", value_name = "FRAME,DX,DY")]
        alignment_correction: Option<AlignmentCorrection>,
        /// Choose require-review or allow-warnings for this delivery.
        #[arg(long)]
        delivery_policy: Option<ReviewPolicy>,
        /// Use the CPU on this machine.
        #[arg(long)]
        cpu: bool,
        /// Replace an already existing fused image.
        #[arg(long)]
        replace_output: bool,
    },
    /// Add, inspect, or process a queue across separate invocations.
    Queue {
        /// File that stores durable queue status.
        #[arg(long)]
        file: PathBuf,
        /// Queue operation.
        #[command(subcommand)]
        action: QueueCommand,
    },
}

/// Edits to a completed stack in an editable project.
#[derive(Debug, Subcommand)]
enum ResultEdit {
    /// Restore the exact source order, exclusions, and settings of a saved result.
    RestoreSettings {
        /// Name of the result in the stack project.
        variant: String,
    },
    /// Remove a saved result from the project.
    DeleteResult {
        /// Name of the result in the stack project.
        variant: String,
    },
}

/// Headless batch actions that preserve each independent bracket's outcome.
#[derive(Debug, Subcommand)]
enum QueueCommand {
    /// Add one or more saved projects with settings frozen at submission.
    Add {
        /// Stack workfiles in processing order.
        #[arg(required = true)]
        projects: Vec<PathBuf>,
        /// Start the batch immediately and put the full-resolution TIFFs here.
        #[arg(long)]
        output_directory: Option<PathBuf>,
        /// Use the CPU when starting the batch immediately.
        #[arg(long, requires = "output_directory")]
        cpu: bool,
    },
    /// Print all entries and their statuses as JSON.
    List,
    /// Process waiting entries and write each successful result as a TIFF.
    Run {
        /// Folder that receives the full-resolution results.
        #[arg(long)]
        output_directory: PathBuf,
        /// Use the CPU for all submitted jobs on this machine.
        #[arg(long)]
        cpu: bool,
        /// Finish one stack and leave the remaining submissions waiting.
        #[arg(long)]
        one: bool,
    },
    /// Print the exact rendered file produced by a completed job.
    Result {
        /// Job identity reported by list.
        id: u32,
    },
    /// Publish the exact sealed result held for review.
    Approve {
        /// Job identity reported by list.
        id: u32,
    },
    /// Relink missing originals in this job's frozen recipe.
    Relink {
        /// Job identity reported by list.
        id: u32,
        /// Folder containing the original filenames.
        folder: PathBuf,
    },
    /// Retry one failed bracket with its frozen settings.
    Retry {
        /// Job identity reported by list.
        id: u32,
    },
    /// Remove a submission by identity.
    Remove {
        /// Job identity reported by list.
        id: u32,
    },
}

/// Run a project command with the same headless reporting rules.
pub fn dispatch(request: ProjectArgs) -> ExitCode {
    let outcome = request
        .operation
        .execute(&mut io::stdout().lock(), &mut io::stderr().lock());
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => super::report(
            &mut io::stderr().lock(),
            format_args!("error: {error}\n"),
            ExitCode::FAILURE,
        ),
    }
}

impl Operation {
    /// Run a closed stack-project operation.
    /// # Errors
    /// Returns invalid workfiles, unsafe output, or an execution error.
    fn execute(self, out: &mut impl Write, diagnostics: &mut impl Write) -> Result<(), String> {
        match self {
            Self::Create {
                input,
                output,
                keep_order,
                method,
                alignment_mode,
                crop,
                delivery_policy,
                settings_from,
            } => {
                let copied = settings_from
                    .as_deref()
                    .map(read)
                    .transpose()?
                    .map(|project| project.recipe.settings);
                let mut settings = copied.unwrap_or_default();
                settings.method = method.unwrap_or(settings.method);
                settings.alignment = alignment_mode.unwrap_or(settings.alignment);
                let auto_crop = settings.alignment.default_auto_crop();
                settings.auto_crop = crop.enabled(copied.map_or(auto_crop, |old| old.auto_crop));
                settings.review_policy = delivery_policy.unwrap_or(settings.review_policy);
                let config = if keep_order {
                    JobConfig::ordered(&input, None, settings)?
                } else {
                    JobConfig::new(&input, None, settings)?
                };
                let name = output
                    .file_stem()
                    .and_then(std::ffi::OsStr::to_str)
                    .ok_or("Choose a project file name.")?;
                let project = Project::new(name, Recipe::new(config.inputs().to_vec(), settings));
                write_document(&output, &project.encode()?, false)
            }
            Self::Import {
                folder,
                output_directory,
            } => import(&folder, &output_directory, out),
            Self::Inspect { project } => line(out, &read(&project)?.encode()?),
            Self::Edit {
                project,
                output,
                action,
            } => {
                let mut project = read_resolved(&project)?;
                match action {
                    ResultEdit::RestoreSettings { variant } => {
                        project.restore_settings(project.named_variant(&variant)?.0)?;
                    }
                    ResultEdit::DeleteResult { variant } => {
                        project.remove_result(project.named_variant(&variant)?.0)?;
                    }
                }
                write_document(&output, &project.encode()?, false)
            }
            Self::Run {
                project,
                output,
                variant,
                alignment_correction,
                delivery_policy,
                cpu,
                replace_output,
            } => {
                let project = read_resolved(&project)?;
                let variant = variant
                    .as_deref()
                    .map(|name| project.named_variant(name).map(|(_, variant)| variant))
                    .transpose()?;
                let recipe = variant.map_or(&project.recipe, |variant| &variant.recipe);
                let replace = super::delivery::fused_destination(
                    &output,
                    &recipe
                        .included_paths()
                        .map(Path::to_path_buf)
                        .collect::<Vec<_>>(),
                    replace_output,
                )?;
                let result = render(recipe, variant, cpu, delivery_policy, alignment_correction)?;
                print_warnings(diagnostics, result.warnings())?;
                if result.needs_delivery_review() {
                    return Err("Stack needs review. Choose --delivery-policy allow-warnings to deliver the fallback.".into());
                }
                let artifact = pancake::result_export::Artifact::Image {
                    format: pancake::image_io::ExportFormat::from_path(&output)?,
                    depth: result.settings().bit_depth,
                    quality: result.settings().quality,
                };
                let encoded =
                    pancake::result_export::prepare(&result, artifact, &output, |_, _| true)?;
                if replace {
                    encoded.publish()?;
                } else {
                    let _file = encoded.publish_no_replace()?;
                }
                line(out, output.to_string_lossy().as_bytes())
            }
            Self::Queue { file, action } => action.execute(&file, out, diagnostics),
        }
    }
}

impl QueueCommand {
    /// Load the queue under an exclusive sidecar lock and apply one operation.
    /// # Errors
    /// Returns a concurrent invocation, invalid input, or terminal IO error.
    fn execute(
        self,
        path: &Path,
        out: &mut impl Write,
        diagnostics: &mut impl Write,
    ) -> Result<(), String> {
        let lock_path = path.with_extension("queue-lock");
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(lock_path)
            .map_err(message)?;
        lock.try_lock()
            .map_err(|error| format!("Another process owns this queue. {error}"))?;
        let mut batch = if path.exists() {
            Batch::decode(&read_document(path)?)?
        } else {
            Batch::default()
        };
        match self {
            Self::Add {
                projects,
                output_directory,
                cpu,
            } => {
                for path in projects {
                    let project = read_resolved(&path)?;
                    let id = batch.open(project)?;
                    batch.locate(id, path)?;
                    let _job = batch.enqueue(id)?;
                    batch.close(id)?;
                }
                if let Some(directory) = output_directory {
                    save_queue(path, &batch)?;
                    return run_queue(path, &mut batch, &directory, cpu, false, out, diagnostics);
                }
            }
            Self::List => return line(out, &batch.encode()?),
            Self::Run {
                output_directory,
                cpu,
                one,
            } => {
                return run_queue(
                    path,
                    &mut batch,
                    &output_directory,
                    cpu,
                    one,
                    out,
                    diagnostics,
                );
            }
            Self::Result { id } => {
                let output = batch
                    .job(id)?
                    .output
                    .as_deref()
                    .filter(|path| path.is_file())
                    .ok_or("The job has no saved result at its recorded location.")?;
                return line(out, output.to_string_lossy().as_bytes());
            }
            Self::Approve { id } => {
                let job = batch.job(id)?.clone();
                if job.phase != Phase::NeedsReview {
                    return Err("Choose a result held for review.".into());
                }
                let output = commit_delivery(&mut batch, &job)?;
                save_queue(path, &batch)?;
                return line(out, output.to_string_lossy().as_bytes());
            }
            Self::Relink { id, folder } => {
                let replacements = missing_replacements(&batch.job(id)?.recipe, &folder)?;
                batch.relink_job(id, &replacements)?;
            }
            Self::Retry { id } => batch.retry(id)?,
            Self::Remove { id } => {
                let delivery = batch.job(id)?.delivery.clone();
                batch.remove_job(id)?;
                save_queue(path, &batch)?;
                if let Some(delivery) = delivery
                    && let Err(error) = discard_delivery(&delivery)
                {
                    line(diagnostics, format!("warning: {error}").as_bytes())?;
                }
                return Ok(());
            }
        }
        save_queue(path, &batch)
    }
}

/// Import every valid bracket as its own workfile.
/// # Errors
/// Returns an empty import, naming collision, or write failure.
fn import(folder: &Path, target: &Path, out: &mut impl Write) -> Result<(), String> {
    let report = discover_bracket_report(folder)?;
    for entry in report.skipped {
        line(
            &mut io::stderr().lock(),
            format!("Skipped {}: {}", entry.folder.display(), entry.reason).as_bytes(),
        )?;
    }
    if report.projects.is_empty() {
        return Err(
            "Choose a folder containing at least one bracket of two or more photos.".into(),
        );
    }
    fs::create_dir_all(target).map_err(message)?;
    let mut reserved = std::collections::BTreeSet::new();
    for project in report.projects {
        let stem = safe_stem(&project.name);
        let path = (1_u32..=1_000)
            .map(|index| {
                target.join(if index == 1 {
                    format!("{stem}.pancake")
                } else {
                    format!("{stem}-{index}.pancake")
                })
            })
            .find(|path| !path.exists() && reserved.insert(path.clone()))
            .ok_or("Could not choose a free project file name.")?;
        write_document(&path, &project.encode()?, false)?;
        line(out, path.to_string_lossy().as_bytes())?;
    }
    Ok(())
}

/// Process remaining entries one by one, committing every outcome independently.
/// # Errors
/// Returns an unavailable destination, queue write failure, or a summary of failed brackets.
fn run_queue(
    path: &Path,
    batch: &mut Batch,
    directory: &Path,
    cpu: bool,
    one: bool,
    out: &mut impl Write,
    diagnostics: &mut impl Write,
) -> Result<(), String> {
    fs::create_dir_all(directory).map_err(message)?;
    let directory = directory.canonicalize().map_err(message)?;
    let mut failures = 0_usize;
    let mut reviews = 0_usize;
    while let Some(job) = batch.start_next()? {
        save_queue(path, batch)?;
        let name = &batch.tab(job.project)?.document.name;
        let output = directory.join(format!("{}-{}.tif", safe_stem(name), job.id));
        let outcome = if job.delivery.is_none() {
            prepare_job(batch, &job, &output, cpu).and_then(|(variant, needs_review, warnings)| {
                if needs_review {
                    reviews = reviews.saturating_add(1);
                    batch.hold_for_review(job.id, variant)?;
                }
                Ok((needs_review, warnings))
            })
        } else {
            Ok((false, Vec::new()))
        };
        let outcome = match outcome {
            Ok((held, warnings)) => {
                save_queue(path, batch)?;
                print_warnings(diagnostics, &warnings)?;
                if held {
                    Ok(format!("{} needs review", job.id))
                } else {
                    let prepared = batch.job(job.id)?.clone();
                    commit_delivery(batch, &prepared)
                        .map(|file| format!("{} saved {}", job.id, file.display()))
                }
            }
            Err(error) => Err(error),
        };
        let receipt = match outcome {
            Ok(receipt) => receipt,
            Err(error) => {
                failures = failures.saturating_add(1);
                let missing = batch.job(job.id)?.delivery.is_none()
                    && job.recipe.included_paths().any(|path| !path.is_file());
                let receipt = format!("{} failed {error}", job.id);
                batch.fail(job.id, error, missing)?;
                receipt
            }
        };
        save_queue(path, batch)?;
        line(out, receipt.as_bytes())?;
        if one {
            break;
        }
    }
    if failures > 0 {
        return Err(format!(
            "{failures} stack(s) failed. See the queue for the error and retry by job ID."
        ));
    }
    if reviews > 0 {
        return Err(format!(
            "{reviews} stack(s) need review. See the queue for the held results."
        ));
    }
    Ok(())
}

/// Render and seal a queue-owned result without making its final filename visible.
/// # Errors
/// Returns invalid originals, an unsafe destination, or an incomplete render.
fn prepare_job(
    batch: &mut Batch,
    job: &Entry,
    output: &Path,
    cpu: bool,
) -> Result<(usize, bool, Vec<String>), String> {
    let sources: Vec<_> = job.recipe.included_paths().map(Path::to_path_buf).collect();
    let _new = super::delivery::fused_destination(output, &sources, false)?;
    let result = render(&job.recipe, None, cpu, None, None)?;
    let project = batch.project_mut(job.project)?;
    let mut recipe = job.recipe.clone();
    recipe.settings = *result.settings();
    project.add_variant(
        project.next_render_name(result.settings().method),
        recipe,
        Some(pancake::project::Geometry::from_stack(&result)),
    )?;
    let variant = project.variants.len().saturating_sub(1);
    let pending = stage_delivery(&result, output, variant)?;
    batch.prepare_delivery(job.id, pending)?;
    Ok((
        variant,
        result.needs_delivery_review(),
        result.warnings().to_vec(),
    ))
}

/// Reconcile the exact pending bytes and record the confirmed path.
/// # Errors
/// Returns an unowned or damaged delivery, a collision, or an invalid journal.
fn commit_delivery(batch: &mut Batch, job: &Entry) -> Result<PathBuf, String> {
    let pending = job
        .delivery
        .as_ref()
        .ok_or("The queue job has no sealed result.")?;
    let sources = job
        .recipe
        .included_paths()
        .map(Path::to_path_buf)
        .collect::<Vec<_>>();
    let output = publish_delivery(pending, &sources)?;
    batch.complete(job.id, pending.variant, Some(output.clone()))?;
    Ok(output)
}

/// Preserve the machine-readable receipt stream while reporting shared findings.
/// # Errors
/// Returns a diagnostic write error.
fn print_warnings(diagnostics: &mut impl Write, warnings: &[String]) -> Result<(), String> {
    for warning in warnings {
        writeln!(diagnostics, "warning: {warning}").map_err(message)?;
    }
    Ok(())
}

/// Render an immutable source order without publishing a final file.
/// # Errors
/// Returns an invalid recipe, original, geometry, or compute failure.
fn render(
    recipe: &Recipe,
    variant: Option<&Variant>,
    cpu: bool,
    policy: Option<ReviewPolicy>,
    correction: Option<AlignmentCorrection>,
) -> Result<StackResult, String> {
    let mut recipe = recipe.clone();
    if cpu {
        recipe.settings.device = DevicePreference::Cpu;
        recipe.settings.gpu_id = None;
    }
    recipe.settings.review_policy = policy.unwrap_or(recipe.settings.review_policy);
    if correction.is_some() {
        recipe.settings.alignment_correction = None;
    }
    let config = recipe.job(None)?;
    let config = match (variant, correction) {
        (Some(variant), Some(correction)) => {
            let geometry = variant.frozen_geometry()?;
            let known_sources = geometry
                .provenance
                .as_ref()
                .map(|record| record.sources.clone());
            let applied = geometry.review.with_alignment_correction(correction)?;
            config.with_applied_registration(applied, known_sources)
        }
        (Some(variant), None) => config.with_frozen_geometry(variant.frozen_geometry()?)?,
        (None, Some(_)) => {
            return Err("Choose a saved variant before supplying an alignment correction.".into());
        }
        (None, None) => config,
    };
    run(config, &Options::from_env()?, |_| {}).map_err(message)
}

/// Decode the named workfile.
/// # Errors
/// Returns invalid or inaccessible project data.
fn read(path: &Path) -> Result<Project, String> {
    let mut file = fs::File::open(path).map_err(message)?;
    if pancake::retouch::Document::is_workfile(&mut file).map_err(message)? {
        file.rewind().map_err(message)?;
        return pancake::retouch::Document::read_stack_project(file)?
            .map(|project| (*project).clone())
            .ok_or_else(|| "This older Retouch workfile has no saved stack recipe.".into());
    }
    Project::decode(&read_document(path)?)
}

/// Resolve relative paths without changing the saved stack recipe on disk.
/// # Errors
/// Returns an unreadable workfile or an invalid containing directory.
fn read_resolved(path: &Path) -> Result<Project, String> {
    let mut project = read(path)?;
    let canonical = path.canonicalize().map_err(message)?;
    let folder = canonical
        .parent()
        .ok_or("The project has no containing directory.")?;
    project.recipe.resolve_sources_from(folder);
    for variant in &mut project.variants {
        variant.recipe.resolve_sources_from(folder);
    }
    Ok(project)
}

/// Commit the exact queue journal before running or reporting a result.
/// # Errors
/// Returns inconsistent queue data or an atomic write error.
fn save_queue(path: &Path, batch: &Batch) -> Result<(), String> {
    write_document(path, &batch.encode()?, true)
}

/// Derive a filename from a display title without exposing path separators.
fn safe_stem(name: &str) -> String {
    name.chars()
        .take(96)
        .map(|letter| {
            if letter.is_alphanumeric() || matches!(letter, ' ' | '-' | '_') {
                letter
            } else {
                '-'
            }
        })
        .collect()
}

/// Write one line and preserve broken-pipe failures as ordinary diagnostics.
/// # Errors
/// Returns an output IO error.
fn line(out: &mut impl Write, bytes: &[u8]) -> Result<(), String> {
    out.write_all(bytes)
        .and_then(|()| out.write_all(b"\n"))
        .map_err(message)
}

/// Format one recoverable invocation failure.
fn message(error: impl std::fmt::Display) -> String {
    error.to_string()
}

#[cfg(test)]
mod tests {
    use std::io::{self, Write};

    use pancake::{
        config::{AlignmentMode, BitDepth, JobSettings},
        image_io::{RgbImage, export},
        project::{Batch, Phase, Project, Recipe, read_document},
    };

    use super::run_queue;

    /// Use a broken diagnostic channel to interrupt a warned queue run.
    struct BrokenDiagnostics;

    impl Write for BrokenDiagnostics {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::from(io::ErrorKind::BrokenPipe))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// A diagnostics failure must leave the exact sealed result awaiting approval.
    /// # Errors
    /// Returns a fixture, journal, or unexpected publication error.
    #[test]
    fn broken_diagnostics_preserve_pending_review() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let paths = ["near.png", "far.png"].map(|name| root.path().join(name));
        let image = RgbImage::new(32, 24, [0.4, 0.3, 0.2].repeat(32 * 24))?;
        for path in &paths {
            export(path, &image, BitDepth::Eight, 95, &[])?;
        }
        let recipe = Recipe::new(
            paths,
            JobSettings {
                alignment: AlignmentMode::Auto,
                ..JobSettings::default()
            },
        );
        let mut batch = Batch::default();
        let tab = batch.open(Project::new("Bracket", recipe))?;
        let id = batch.enqueue(tab)?;
        let journal = root.path().join("queue.json");
        let output = root.path().join("output");
        let interrupted = run_queue(
            &journal,
            &mut batch,
            &output,
            true,
            false,
            &mut io::sink(),
            &mut BrokenDiagnostics,
        );
        let restored = Batch::decode(&read_document(&journal)?)?;
        let entry = restored.job(id)?;
        if interrupted.is_ok()
            || entry.phase != Phase::NeedsReview
            || entry
                .delivery
                .as_ref()
                .is_none_or(|file| file.path.exists() || !file.staged.is_file())
        {
            return Err("Interrupted diagnostics discarded the queued review hold.".into());
        }
        Ok(())
    }
}
