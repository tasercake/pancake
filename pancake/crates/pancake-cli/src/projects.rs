//! Headless stack project and persistent batch entry points.

use std::{
    fs::{self, OpenOptions},
    io::{self, Read as _, Seek as _, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

use clap::{Parser, Subcommand};
use pancake::{
    config::{AlignmentMode, DevicePreference, JobConfig, JobSettings, Method},
    job::{Options, StackResult, run},
    project::{Batch, Phase, Project, Recipe, discover_brackets, read_document, write_document},
};

/// Work with re-runnable stack projects and their persistent queue.
#[derive(Debug, Parser)]
#[command(name = "pancake-cli project", version)]
struct Arguments {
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
        /// Registration model, using the ordinary option vocabulary.
        #[arg(long)]
        alignment_mode: Option<AlignmentMode>,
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

/// Headless batch actions that preserve each independent bracket's outcome.
#[derive(Debug, Subcommand)]
enum QueueCommand {
    /// Add one or more saved projects with settings frozen at submission.
    Add {
        /// Stack workfiles in processing order.
        #[arg(required = true)]
        projects: Vec<PathBuf>,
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
    },
    /// Retry one failed bracket with its frozen settings.
    Retry {
        /// Project identity reported by list.
        id: u32,
    },
    /// Remove a submission by identity.
    Remove {
        /// Project identity reported by list.
        id: u32,
    },
}

/// Parse a project command with the same headless reporting rules.
#[expect(
    clippy::redundant_pub_crate,
    reason = "Only the CLI parent dispatches the project command"
)]
pub(super) fn main() -> ExitCode {
    let args = std::iter::once(std::ffi::OsString::from("pancake-cli project"))
        .chain(std::env::args_os().skip(2));
    let request = match Arguments::try_parse_from(args) {
        Ok(request) => request,
        Err(error) => {
            let status = u8::try_from(error.exit_code()).map_or(ExitCode::FAILURE, ExitCode::from);
            return if error.print().is_ok() {
                status
            } else {
                ExitCode::FAILURE
            };
        }
    };
    match request.operation.execute(&mut io::stdout().lock()) {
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
    fn execute(self, out: &mut impl Write) -> Result<(), String> {
        match self {
            Self::Create {
                input,
                output,
                keep_order,
                method,
                alignment_mode,
                settings_from,
            } => {
                let mut settings = settings_from
                    .as_deref()
                    .map(read)
                    .transpose()?
                    .map_or_else(JobSettings::default, |project| project.recipe.settings);
                settings.method = method.unwrap_or(settings.method);
                settings.alignment = alignment_mode.unwrap_or(settings.alignment);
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
            Self::Run {
                project,
                output,
                variant,
                cpu,
                replace_output,
            } => {
                let project = read(&project)?;
                let recipe = variant.map_or(Ok(&project.recipe), |name| {
                    project
                        .variants
                        .iter()
                        .find(|variant| variant.name == name)
                        .map(|variant| &variant.recipe)
                        .ok_or_else(|| format!("Saved render {name} was not found."))
                })?;
                let _result = render(recipe, &output, cpu, replace_output)?;
                line(out, output.to_string_lossy().as_bytes())
            }
            Self::Queue { file, action } => action.execute(&file, out),
        }
    }
}

impl QueueCommand {
    /// Load the queue under an exclusive sidecar lock and apply one operation.
    /// # Errors
    /// Returns a concurrent invocation, invalid input, or terminal IO error.
    fn execute(self, path: &Path, out: &mut impl Write) -> Result<(), String> {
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
            Self::Add { projects } => {
                for path in projects {
                    let project = read(&path)?;
                    let id = batch.open(project)?;
                    batch.locate(id, path)?;
                    batch.enqueue(id)?;
                }
            }
            Self::List => return line(out, &batch.encode()?),
            Self::Run {
                output_directory,
                cpu,
            } => return run_queue(path, &mut batch, &output_directory, cpu, out),
            Self::Retry { id } => batch.retry(id)?,
            Self::Remove { id } => batch.close(id)?,
        }
        save_queue(path, &batch)
    }
}

/// Import every valid bracket as its own workfile.
/// # Errors
/// Returns an empty import, naming collision, or write failure.
fn import(folder: &Path, target: &Path, out: &mut impl Write) -> Result<(), String> {
    let projects = discover_brackets(folder)?;
    fs::create_dir_all(target).map_err(message)?;
    let mut reserved = std::collections::BTreeSet::new();
    for project in projects {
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
    out: &mut impl Write,
) -> Result<(), String> {
    fs::create_dir_all(directory).map_err(message)?;
    let mut failures = 0_usize;
    while let Some(job) = batch.start_next()? {
        save_queue(path, batch)?;
        let name = &batch.tab(job.project)?.document.name;
        let filename = format!("{}-{}.tif", safe_stem(name), job.project);
        let output = directory.join(filename);
        let phase = match render(&job.recipe, &output, cpu, false) {
            Ok(result) => {
                let project = batch.project_mut(job.project)?;
                let mut recipe = job.recipe;
                recipe.settings = *result.settings();
                project.add_variant(
                    project.next_render_name(result.settings().method),
                    recipe,
                    Some(pancake::project::Geometry::from_stack(&result)),
                )?;
                Phase::Complete
            }
            Err(error) => {
                failures = failures.saturating_add(1);
                Phase::Failed(error)
            }
        };
        let receipt = match &phase {
            Phase::Complete => format!("{} saved {}", job.project, output.display()),
            Phase::Failed(error) => format!("{} failed {error}", job.project),
            Phase::Waiting | Phase::Running => {
                return Err("Queue did not produce a terminal result.".into());
            }
        };
        batch.finish(job.project, phase)?;
        save_queue(path, batch)?;
        line(out, receipt.as_bytes())?;
    }
    if failures > 0 {
        return Err(format!(
            "{failures} stack(s) failed. See the queue for the error and retry by project ID."
        ));
    }
    Ok(())
}

/// Submit a frozen recipe with the normal CLI's no-clobber delivery.
/// # Errors
/// Returns an invalid source, runtime, or failed publication.
fn render(recipe: &Recipe, path: &Path, cpu: bool, replace: bool) -> Result<StackResult, String> {
    let mut recipe = recipe.clone();
    if cpu {
        recipe.settings.device = DevicePreference::Cpu;
        recipe.settings.gpu_id = None;
    }
    let config = recipe.job(Some(path.to_path_buf()))?;
    let replace = super::delivery::fused_destination(path, config.inputs(), replace)?;
    run(
        config.with_output_replacement(replace),
        &Options::from_env()?,
        |_| {},
    )
    .map_err(message)
}

/// Decode the named workfile.
/// # Errors
/// Returns invalid or inaccessible project data.
fn read(path: &Path) -> Result<Project, String> {
    let mut file = fs::File::open(path).map_err(message)?;
    let mut header = [0_u8; 8];
    let read = file.read(&mut header).map_err(message)?;
    if read == header.len() && header == *b"PCAKE\0\x01\n" {
        file.rewind().map_err(message)?;
        return pancake::retouch::Document::read_stack_project(file)?
            .map(|project| (*project).clone())
            .ok_or_else(|| "This older Retouch workfile has no saved stack recipe.".into());
    }
    Project::decode(&read_document(path)?)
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
