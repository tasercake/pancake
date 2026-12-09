//! Headless Pancake argument parsing and job execution.

pub mod projects;
pub mod proof;
pub mod reporting;
pub mod retouch;

use std::fmt;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use clap::builder::{PossibleValuesParser, TypedValueParser as _};
use clap::{ArgGroup, CommandFactory as _, Parser, Subcommand, ValueEnum};
use pancake::config::{
    AlignmentCorrection, AlignmentMode, AlignmentReference, BitDepth, DevicePreference, JobConfig,
    JobSettings, Method, ReviewPolicy, options,
    recipe::{RecipeOutput, StackRecipe, portable_name},
};
use pancake::image_io::{ExportFormat, PreparedExport};
use pancake::job::{Generation, JobControl, JobError, JobState, Options, run_controlled};
use pancake::result_export::{self, Artifact};
use serde_json::{Value, json};

pub mod delivery;
use delivery::DiagnosticOutput;
use reporting::OutputMode;

/// Stack a series of photos or fuse an exposure bracket.
#[derive(Debug, Parser)]
#[command(
    version,
    name = "pancake-cli",
    subcommand_negates_reqs = true,
    args_conflicts_with_subcommands = true,
    after_help = "To stack two images, run\n  pancake-cli --input near.tif far.tif --output stacked.tif\nFor stack recipes and batch jobs, see pancake-cli project --help.\nFor saved edits, see pancake-cli retouch --help.",
    group(ArgGroup::new("machine_output").args(["json", "events"])),
    group(ArgGroup::new("fused_destination").args(["output", "recipe"]).multiple(true)),
    group(ArgGroup::new("additional_destination")
        .args(["recipe", "depth_output", "wiggle_output", "source_attribution_output", "project_output"])
        .multiple(true)),
    group(ArgGroup::new("diagnostic_outputs")
        .args(["depth_output", "wiggle_output", "source_attribution_output", "project_output"])
        .multiple(true))
)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "Each boolean represents an independent command-line switch"
)]
struct Arguments {
    /// Work with a saved project or print the command reference.
    #[command(subcommand)]
    command: Option<Command>,
    /// Input files or quoted glob patterns. Repeat to add more inputs.
    #[arg(long, required_unless_present = "recipe", num_args = 1.., value_name = "PATH", help_heading = "Sources")]
    input: Vec<PathBuf>,
    /// Run a saved stack recipe with paths relative to its folder.
    #[arg(
        long,
        value_name = "PATH",
        help_heading = "Sources",
        conflicts_with_all = [
            "input", "depth_output", "source_attribution_output", "wiggle_output",
            "method", "align", "alignment_mode", "alignment_reference", "kernel_size",
            "pyramid_levels", "scale_factor", "max_scale_step", "max_precision",
            "slab_size", "slab_overlap", "auto", "auto_crop", "quality", "bit_depth",
            "rotation_scale", "alignment_region", "alignment_correction", "keep_order",
        ]
    )]
    recipe: Option<PathBuf>,
    /// Fused image destination. Its extension selects the format.
    #[arg(
        long,
        required_unless_present_any = ["diagnostic_outputs", "recipe", "dry_run", "check_frames"],
        value_name = "PATH",
        help_heading = "Output"
    )]
    output: Option<PathBuf>,
    /// Permit replacing an existing fused image.
    #[arg(long, requires = "fused_destination", help_heading = "Output")]
    replace_output: bool,
    /// Hold rendered files for review on uncertain alignment or allow warnings.
    #[arg(long, help_heading = "Output", value_parser = PossibleValuesParser::new(options::ids(&ReviewPolicy::CHOICES)).try_map(|id| id.parse::<ReviewPolicy>()))]
    delivery_policy: Option<ReviewPolicy>,
    /// Print a standalone frame report as JSON and exit before fusion.
    #[arg(long, conflicts_with_all = ["output", "diagnostic_outputs"], help_heading = "Sources")]
    check_frames: bool,
    /// Preserve the listed order of literal input paths.
    #[arg(long, help_heading = "Sources")]
    keep_order: bool,
    /// Save relative focus depth as a 16-bit grayscale PNG.
    #[arg(long, value_name = "PATH", help_heading = "Output")]
    depth_output: Option<PathBuf>,
    /// Save retained source frame indices, weights, and registration data as an RGB16 PNG.
    #[arg(long, value_name = "PATH", help_heading = "Output")]
    source_attribution_output: Option<PathBuf>,
    /// Save a looping Wiggle animation as an animated PNG.
    #[arg(long, value_name = "PATH", help_heading = "Output")]
    wiggle_output: Option<PathBuf>,
    /// Save the full result as an editable Retouch project.
    #[arg(long, value_name = "PATH", help_heading = "Output")]
    project_output: Option<PathBuf>,
    /// Wiggle displacement as a percentage of the long edge (0 to 10, default 3).
    #[arg(
        long,
        requires = "wiggle_output",
        value_name = "PERCENT",
        help_heading = "Output"
    )]
    wiggle_magnitude: Option<f32>,
    /// Wiggle speed in turns per second (0.25 to 2, default 1).
    #[arg(
        long,
        requires = "wiggle_output",
        value_name = "TURNS_PER_SECOND",
        help_heading = "Output"
    )]
    wiggle_speed: Option<f32>,
    /// Wiggle pivot as a percentage of the focus depth range (0 to 100, default 50).
    #[arg(
        long,
        requires = "wiggle_output",
        value_name = "PERCENT",
        help_heading = "Output"
    )]
    wiggle_pivot: Option<f32>,
    /// Permit replacing existing diagnostic files.
    #[arg(long, requires = "additional_destination", help_heading = "Output")]
    replace_diagnostics: bool,
    /// Select the processing method.
    #[arg(long, value_name = "METHOD", help_heading = "Stack", help = method_help(), value_parser = PossibleValuesParser::new(options::ids(&Method::CHOICES)).try_map(|id| id.parse::<Method>()))]
    method: Option<Method>,
    /// Align inputs with a translation model unless a model is supplied.
    #[arg(long, help_heading = "Alignment")]
    align: bool,
    /// Select the registration model. Auto checks conflicting references against shared detail.
    #[arg(long, value_name = "MODE", help_heading = "Alignment", value_parser = PossibleValuesParser::new(options::ids(&AlignmentMode::CHOICES)).try_map(|id| id.parse::<AlignmentMode>()))]
    alignment_mode: Option<AlignmentMode>,
    /// Select the registration reference.
    #[arg(
        long = "alignment-ref",
        value_name = "FRAME",
        help_heading = "Alignment",
        help = format!("Reference frame: {} or a one-based frame number.", options::ids(&AlignmentReference::CHOICES).collect::<Vec<_>>().join(", "))
    )]
    alignment_reference: Option<AlignmentReference>,
    /// Restrict alignment to left,top,right,bottom percentages of the first frame.
    #[arg(long, value_name = "PERCENTAGES", help_heading = "Alignment")]
    alignment_region: Option<String>,
    /// Move an included frame right and down by signed pixel offsets.
    #[arg(long, value_name = "FRAME,DX,DY", help_heading = "Alignment")]
    alignment_correction: Option<AlignmentCorrection>,
    /// Focus measurement window size.
    #[arg(long, value_name = "PIXELS", help_heading = "Stack", help = options::KERNEL_SIZE.description())]
    kernel_size: Option<u32>,
    /// Number of pyramid levels for Exposure Fusion.
    #[arg(long, value_name = "LEVELS", help_heading = "Stack", help = options::PYRAMID_LEVELS.description())]
    pyramid_levels: Option<u32>,
    /// Registration downsampling factor.
    #[arg(long, value_name = "FACTOR", help_heading = "Alignment", help = options::SCALE_FACTOR.description())]
    scale_factor: Option<u32>,
    /// Maximum positive fractional scale change between frames.
    #[arg(
        long,
        allow_negative_numbers = true,
        value_name = "FRACTION",
        help_heading = "Alignment"
    )]
    max_scale_step: Option<f32>,
    /// Request high-precision registration.
    #[arg(long, help_heading = "Alignment")]
    max_precision: bool,
    /// Process the requested number of inputs per slab; zero uses the whole stack.
    #[arg(
        long,
        allow_negative_numbers = true,
        value_name = "FRAMES",
        help_heading = "Stack",
        help = options::SLAB_SIZE.description()
    )]
    slab_size: Option<u32>,
    /// Neighboring slabs share this many inputs.
    #[arg(
        long,
        allow_negative_numbers = true,
        value_name = "FRAMES",
        help_heading = "Stack",
        help = options::SLAB_OVERLAP.description()
    )]
    slab_overlap: Option<u32>,
    /// Choose focus and pyramid parameters from the input dimensions.
    #[arg(long, help_heading = "Stack")]
    auto: bool,
    /// Crop to the usable area of the registered stack.
    #[arg(long, help_heading = "Output")]
    auto_crop: bool,
    /// Lossy output quality, from 1 to 100.
    #[arg(
        long,
        requires = "output",
        value_name = "PERCENT",
        help_heading = "Output",
        help = options::QUALITY.description()
    )]
    quality: Option<u8>,
    /// Emit a sharpness report for a completed result.
    #[arg(long, help_heading = "Output")]
    quality_report: bool,
    /// Export 8 or 16 bits per integer color channel where supported.
    #[arg(
        long,
        requires = "output",
        value_name = "BITS",
        help_heading = "Output",
        value_parser = PossibleValuesParser::new(options::ids(&BitDepth::CHOICES)).try_map(|id| id.parse::<BitDepth>())
    )]
    bit_depth: Option<BitDepth>,
    /// Run all numerical work on the CPU.
    #[arg(long, conflicts_with_all = ["gpu", "device"], help_heading = "Compute")]
    cpu: bool,
    /// Run numerical work on a GPU.
    #[arg(long, conflicts_with = "device", help_heading = "Compute")]
    gpu: bool,
    /// Device preference: cpu, gpu, or auto.
    #[arg(long, value_name = "DEVICE", help_heading = "Compute", value_parser = PossibleValuesParser::new(options::ids(&DevicePreference::CHOICES)).try_map(|id| id.parse::<DevicePreference>()))]
    device: Option<DevicePreference>,
    /// Select a specific GPU.
    #[arg(long, value_name = "INDEX", help_heading = "Compute")]
    gpu_id: Option<usize>,
    /// Use the similarity model as the default when aligning.
    #[arg(long, help_heading = "Alignment")]
    rotation_scale: bool,
    /// Resolve inputs, settings and destinations without running the stack.
    #[arg(long, help_heading = "Reporting")]
    dry_run: bool,
    /// Save the checked plan as a portable recipe beside its files.
    #[arg(
        long,
        requires = "dry_run",
        value_name = "PATH",
        help_heading = "Reporting"
    )]
    save_recipe: Option<PathBuf>,
    /// Write a single versioned JSON result on standard output.
    #[arg(long, conflicts_with = "events", help_heading = "Reporting")]
    json: bool,
    /// Stream progress and delivery as versioned JSON Lines.
    #[arg(long, value_name = "FORMAT", help_heading = "Reporting")]
    events: Option<Events>,
    /// Report the dominant source at a reference-canvas pixel for a Parfait stack.
    #[arg(long, num_args = 2, value_names = ["X", "Y"], help_heading = "Reporting")]
    inspect_pixel: Vec<usize>,
    /// Include per-frame alignment and advisory quality evidence in structured results.
    #[arg(long, requires = "machine_output", help_heading = "Reporting")]
    registration_report: bool,
}

/// Public commands alongside the original flag-based stack invocation.
#[derive(Debug, Subcommand)]
enum Command {
    /// Render a 1:1 area of a focus bracket or compare saved render snapshots.
    Proof(proof::ProofArgs),
    /// Inspect, edit or render a Pancake project.
    Retouch(retouch::RetouchArgs),
    /// Manage saved stack projects and batch queues.
    Project(projects::ProjectArgs),
    /// Print the Markdown command reference generated from this executable.
    Reference {
        /// Verify that a checked-in reference matches the generated Markdown.
        #[arg(long, value_name = "PATH")]
        check: Option<PathBuf>,
    },
}

/// Stream encoding accepted by the reporting option.
#[derive(Clone, Copy, Debug, ValueEnum)]
enum Events {
    /// One complete JSON object per line.
    Jsonl,
}

/// Describe the same method that initializes the workspace and the job engine.
fn method_help() -> String {
    let default = Method::default();
    let choices = Method::CHOICES
        .iter()
        .map(|choice| {
            if choice.value == default {
                format!("{} (default)", choice.id)
            } else {
                choice.id.to_owned()
            }
        })
        .collect::<Vec<_>>();
    format!("Combine with {}.", choices.join(", "))
}

/// A single stack with zero or more validated diagnostic deliveries.
#[derive(Debug)]
struct Request {
    /// Numerical job and its optional fused-image destination.
    config: JobConfig,
    /// Additional files derived from the retained numerical result.
    diagnostics: Vec<DiagnosticOutput<Artifact>>,
    /// Editable delivery from the same retained pixels and registration.
    project: Option<DiagnosticOutput<pancake::retouch::delivery::Artifact>>,
    /// Optional diagnostic sample in untrimmed reference coordinates.
    inspect: Option<[usize; 2]>,
    /// Include registration matrices on request.
    registration: bool,
}

impl Arguments {
    /// Normalize command-line switches and resolve independent destinations.
    ///
    /// # Errors
    /// Returns invalid settings or inaccessible input or output paths.
    fn into_request(mut self) -> Result<Request, String> {
        if let Some(path) = &self.recipe {
            return self.replay_recipe(path);
        }
        let defaults = JobSettings::default();
        let alignment = self.alignment_mode.unwrap_or({
            if self.rotation_scale {
                AlignmentMode::Similarity
            } else if self.align {
                AlignmentMode::Translation
            } else {
                defaults.alignment
            }
        });
        let device = if self.cpu {
            DevicePreference::Cpu
        } else if self.gpu {
            DevicePreference::Gpu
        } else {
            self.device.unwrap_or(defaults.device)
        };
        let settings = JobSettings {
            method: self.method.unwrap_or(defaults.method),
            alignment,
            alignment_reference: self.alignment_reference.unwrap_or(
                if alignment == AlignmentMode::Auto {
                    AlignmentReference::Auto
                } else {
                    defaults.alignment_reference
                },
            ),
            alignment_region: pancake::config::parse_alignment_region(
                self.alignment_region.as_deref().unwrap_or_default(),
            )?,
            alignment_correction: self.alignment_correction,
            alignment_resampling: defaults.alignment_resampling,
            check_frames: self.check_frames,
            review_frame: None,
            kernel_size: self.kernel_size.unwrap_or(defaults.kernel_size),
            pyramid_levels: self.pyramid_levels.unwrap_or(defaults.pyramid_levels),
            scale_factor: self.scale_factor.unwrap_or(defaults.scale_factor),
            max_scale_step: self.max_scale_step.unwrap_or(defaults.max_scale_step),
            max_precision: self.max_precision,
            slab_size: self.slab_size.unwrap_or(defaults.slab_size),
            slab_overlap: self.slab_overlap.unwrap_or(defaults.slab_overlap),
            auto: self.auto,
            auto_crop: self.auto_crop,
            quality: self.quality.unwrap_or(defaults.quality),
            quality_report: self.quality_report,
            bit_depth: self.bit_depth.unwrap_or(defaults.bit_depth),
            device,
            gpu_id: self.gpu_id,
            review_policy: self.delivery_policy.unwrap_or_default(),
        };
        let config = if self.keep_order {
            JobConfig::ordered(&self.input, self.output.take(), settings)?
        } else {
            JobConfig::new(&self.input, self.output.take(), settings)?
        };
        let config = if self.project_output.is_some() {
            config.with_recorded_provenance()
        } else {
            config
        };
        let replace_output = config.output().map_or(Ok(false), |path| {
            delivery::fused_destination(path, config.inputs(), self.replace_output)
        })?;
        let config = config.with_output_replacement(replace_output);
        if self.source_attribution_output.is_some()
            && !config.settings().method.supports_source_attribution()
        {
            return Err("Source attribution requires --method parfait.".into());
        }
        let diagnostics = delivery::preflight(
            config.output(),
            config.inputs(),
            [
                (self.depth_output.take(), Artifact::Depth),
                (
                    self.wiggle_output.take(),
                    Artifact::Wiggle {
                        magnitude: self.wiggle_magnitude.unwrap_or(3.0) / 100.0,
                        speed: self.wiggle_speed.unwrap_or(1.0),
                        pivot: self.wiggle_pivot.unwrap_or(50.0) / 100.0,
                    },
                ),
                (
                    self.source_attribution_output.take(),
                    Artifact::SourceAttribution,
                ),
            ],
            |_| (self.replace_diagnostics, "--replace-diagnostics"),
            Artifact::validate_path,
        )?;
        self.finish_request(config, diagnostics, self.project_output.clone())
    }

    /// Resolve literal recipe paths without reordering or expanding them.
    ///
    /// # Errors
    /// Returns an invalid recipe, unavailable original, or unsafe destination.
    fn replay_recipe(&self, path: &std::path::Path) -> Result<Request, String> {
        let recipe = StackRecipe::read_file(path)?;
        let parent = std::fs::canonicalize(path).map_err(|error| error.to_string())?;
        let folder = parent.parent().ok_or("Missing stack recipe directory.")?;
        let files: Vec<_> = recipe.inputs.iter().map(|name| folder.join(name)).collect();
        let mut settings = recipe.settings;
        if self.cpu {
            settings.device = DevicePreference::Cpu;
            settings.gpu_id = None;
        } else if self.gpu {
            settings.device = DevicePreference::Gpu;
        } else if let Some(device) = self.device {
            settings.device = device;
            settings.gpu_id = if device == DevicePreference::Cpu {
                None
            } else {
                settings.gpu_id
            };
        }
        settings.gpu_id = self.gpu_id.or(settings.gpu_id);
        settings.review_policy = self.delivery_policy.unwrap_or(settings.review_policy);
        settings.quality_report |= self.quality_report;
        settings.check_frames |= self.check_frames;
        let config = JobConfig::ordered(&files, None, settings)?;
        let mut outputs: Vec<_> = recipe
            .outputs
            .into_iter()
            .filter(|output| {
                self.output.is_none() || !matches!(output.artifact, Artifact::Image { .. })
            })
            .map(|output| (Some(folder.join(output.path)), output.artifact))
            .collect();
        if let Some(destination) = &self.output {
            outputs.insert(
                0,
                (
                    Some(destination.clone()),
                    image_artifact(destination, settings)?,
                ),
            );
        }
        let project = self
            .project_output
            .clone()
            .or_else(|| recipe.project.map(|path| folder.join(path)));
        if settings.check_frames && (!outputs.is_empty() || project.is_some()) {
            return Err("Frame review cannot publish a stack or project.".into());
        }
        if outputs.is_empty() && project.is_none() && !self.dry_run && !settings.check_frames {
            return Err(
                "The stack recipe has no outputs. Add --output to choose a destination.".into(),
            );
        }
        let diagnostics = delivery::preflight(
            None,
            config.inputs(),
            outputs,
            |artifact| {
                if matches!(artifact, Artifact::Image { .. }) {
                    (self.replace_output, "--replace-output")
                } else {
                    (self.replace_diagnostics, "--replace-diagnostics")
                }
            },
            Artifact::validate_path,
        )?;
        let config = if project.is_some() {
            config.with_recorded_provenance()
        } else {
            config
        };
        self.finish_request(config, diagnostics, project)
    }

    /// Validate independent project delivery and optional diagnostic queries.
    ///
    /// # Errors
    /// Returns overlapping destinations or an unsupported inspection.
    fn finish_request(
        &self,
        config: JobConfig,
        diagnostics: Vec<DiagnosticOutput<Artifact>>,
        project: Option<PathBuf>,
    ) -> Result<Request, String> {
        use pancake::retouch::delivery::Artifact as RetouchArtifact;
        let project = delivery::preflight(
            None,
            config.inputs(),
            [(project, RetouchArtifact::Project { portable: false })],
            |_| (self.replace_diagnostics, "--replace-diagnostics"),
            RetouchArtifact::validate_path,
        )?
        .into_iter()
        .next();
        if let Some(project) = &project {
            let destinations = config
                .output()
                .into_iter()
                .chain(diagnostics.iter().map(DiagnosticOutput::path))
                .map(|path| result_export::validate_destination(path, config.inputs()))
                .collect::<Result<Vec<_>, _>>()?;
            delivery::distinct(project.path(), &destinations)?;
        }
        let inspect = match self.inspect_pixel.as_slice() {
            [] => None,
            &[x, y] if config.settings().method.supports_source_attribution() => Some([x, y]),
            _ => return Err("Pixel inspection requires Parfait and a column and row.".into()),
        };
        Ok(Request {
            config,
            diagnostics,
            project,
            inspect,
            registration: self.registration_report,
        })
    }
}

/// Resolve the effective image encoder, including the fixed precision of JPEG.
///
/// # Errors
/// Returns an unsupported destination format.
fn image_artifact(path: &std::path::Path, settings: JobSettings) -> Result<Artifact, String> {
    let format = ExportFormat::from_path(path)?;
    let depth = if format == ExportFormat::Jpeg {
        BitDepth::Eight
    } else {
        settings.bit_depth
    };
    Ok(Artifact::Image {
        format,
        depth,
        quality: settings.quality,
    })
}

/// Write a status message without unwinding on a disconnected stream.
fn report(stream: &mut impl Write, args: fmt::Arguments<'_>, status: ExitCode) -> ExitCode {
    if stream.write_fmt(args).is_err() {
        return ExitCode::FAILURE;
    }
    status
}

/// Parse public arguments and execute the shared complete stack.
fn main() -> ExitCode {
    let bad_arguments = ExitCode::from(2);
    let mut arguments = match Arguments::try_parse() {
        Ok(arguments) => arguments,
        Err(error) if error.use_stderr() => {
            return report(
                &mut io::stderr().lock(),
                format_args!("{error}"),
                bad_arguments,
            );
        }
        Err(help_or_version) => {
            return report(
                &mut io::stdout().lock(),
                format_args!("{help_or_version}"),
                ExitCode::SUCCESS,
            );
        }
    };
    match arguments.command.take() {
        Some(Command::Proof(command)) => return proof::dispatch(command),
        Some(Command::Retouch(command)) => return retouch::run(command),
        Some(Command::Project(command)) => return projects::dispatch(command),
        Some(Command::Reference { check }) => {
            return reporting::reference(Arguments::command(), check);
        }
        None => {}
    }
    let mode = OutputMode::new(arguments.json, arguments.events.is_some());
    let dry_run = arguments.dry_run;
    let save_recipe = arguments.save_recipe.take();
    let mut stdout = io::stdout();
    let request = match arguments.into_request() {
        Ok(request) => request,
        Err(error) => {
            if mode != OutputMode::Text {
                let _result = reporting::line(
                    &mut stdout,
                    &reporting::failure("invalid_request", &error, &[]),
                );
            }
            return report(
                &mut io::stderr().lock(),
                format_args!("error: {error}\n"),
                bad_arguments,
            );
        }
    };
    if dry_run {
        let mut plan = request.plan();
        if let Some(path) = save_recipe {
            match request.save_recipe(&path) {
                Ok(path) => {
                    if let Some(record) = plan.as_object_mut() {
                        let _previous =
                            record.insert("recipe".into(), json!(path.display().to_string()));
                    }
                }
                Err(error) => {
                    return report(
                        &mut io::stderr().lock(),
                        format_args!("error: {error}\n"),
                        bad_arguments,
                    );
                }
            }
        }
        if let Err(error) = reporting::plan(&mut stdout, mode, &plan) {
            return report(
                &mut io::stderr().lock(),
                format_args!("error: {error}\n"),
                ExitCode::FAILURE,
            );
        }
        return ExitCode::SUCCESS;
    }
    let mut receipts = Vec::new();
    let outcome = execute(
        request,
        &mut stdout,
        &mut io::stderr().lock(),
        mode,
        &mut receipts,
    );
    match outcome {
        Ok(needs_review) => ExitCode::from(if needs_review { 3 } else { 0 }),
        Err(error) => {
            let message = error.message();
            if mode != OutputMode::Text {
                let _result = reporting::line(
                    &mut stdout,
                    &reporting::failure(error.code(), message, &receipts),
                );
            }
            report(
                &mut io::stderr().lock(),
                format_args!("error: {message}\n"),
                error.exit(),
            )
        }
    }
}

/// Execute the requested job and report actual completed progress and quality.
///
/// # Errors
///
/// Returns configuration, processing, export or status output errors.
fn execute(
    request: Request,
    output: &mut impl Write,
    diagnostics: &mut impl Write,
    mode: OutputMode,
    receipts: &mut Vec<Value>,
) -> Result<bool, ExecutionError> {
    let Request {
        config,
        diagnostics: outputs,
        project,
        inspect,
        registration,
    } = request;
    let mut options = Options::from_env()?;
    options.preview_depth = project.is_some()
        || outputs.iter().any(|delivery| {
            matches!(
                delivery.artifact(),
                Artifact::Depth | Artifact::Wiggle { .. }
            )
        });
    options.inspect_source = registration
        || inspect.is_some()
        || outputs
            .iter()
            .any(|delivery| matches!(delivery.artifact(), Artifact::SourceAttribution));
    let mut progress = Ok(());
    let check_frames = config.settings().check_frames;
    let cancelled = Arc::new(AtomicBool::new(false));
    let stream_failed = Arc::new(AtomicBool::new(false));
    let has_additional_outputs = !outputs.is_empty() || project.is_some();
    let control = execution_control(
        config.inputs().len(),
        mode,
        has_additional_outputs,
        &cancelled,
        &stream_failed,
    )?;
    let destination = config.output().map(std::path::Path::to_path_buf);
    let result = run_controlled(config, &options, &control, |snapshot| {
        if mode == OutputMode::Text && !check_frames && progress.is_ok() {
            progress = reporting::progress(output, mode, snapshot);
        }
    })
    .map_err(|error| match error {
        JobError::Cancelled => ExecutionError::Cancelled,
        other => ExecutionError::Failed(other.to_string()),
    })?;
    if check_frames {
        let review = result.frame_review();
        reporting::frame_review(output, mode, &review)?;
        return Ok(false);
    }
    let progress_and_quality = progress.and_then(|()| {
        if mode != OutputMode::Text {
            return Ok(());
        }
        result.sharpness().map_or(Ok(()), |sharpness| {
            writeln!(output, "sharpness {sharpness:.9}")
        })
    });
    let mut observe = |receipt: &Value, encoding| {
        if mode == OutputMode::Events
            && !stream_failed.load(Ordering::Relaxed)
            && reporting::artifact_progress(output, receipt, encoding).is_err()
        {
            stream_failed.store(true, Ordering::Relaxed);
        }
    };
    let warnings = progress_and_quality.as_ref().map_or(Ok(()), |()| {
        result
            .warnings()
            .iter()
            .try_for_each(|message| writeln!(diagnostics, "warning: {message}"))
    });
    let diagnostic_writes = deliver_stack(
        &result,
        StackDeliveries {
            image: destination,
            outputs,
            project,
        },
        &cancelled,
        diagnostics,
        receipts,
        &mut observe,
    )?;
    progress_and_quality
        .and(warnings)
        .and(diagnostic_writes)
        .map_err(|error| error.to_string())?;
    if stream_failed.load(Ordering::Relaxed) {
        return Err("Could not write the stack event stream.".to_owned().into());
    }
    report_stack_outcome(
        &result,
        output,
        diagnostics,
        mode,
        receipts,
        inspect,
        registration,
    )
}

/// Record the final CLI result after all requested deliveries have been attempted.
/// # Errors
/// Returns a stream error.
fn report_stack_outcome(
    result: &pancake::job::StackResult,
    output: &mut impl Write,
    diagnostics: &mut impl Write,
    mode: OutputMode,
    receipts: &[Value],
    inspect: Option<[usize; 2]>,
    registration: bool,
) -> Result<bool, ExecutionError> {
    if mode != OutputMode::Text {
        reporting::line(
            output,
            &reporting::completion(result, receipts, inspect, registration),
        )
        .map_err(|error| error.to_string())?;
    } else if let Some(point) = inspect {
        reporting::line(output, &reporting::point(result, point))
            .map_err(|error| error.to_string())?;
    }
    let needs_review = result.needs_delivery_review();
    if needs_review {
        writeln!(
            diagnostics,
            "Stack needs review. Check the alignment and common crop, or use --delivery-policy allow-warnings to deliver this fallback."
        )
        .map_err(|error| error.to_string())?;
    }
    Ok(needs_review)
}

/// Connect progress and cancellation to the operation's immutable ticket.
/// # Errors
/// Returns an invalid controller or an unavailable interrupt handler.
fn execution_control(
    count: usize,
    mode: OutputMode,
    has_additional_outputs: bool,
    cancelled: &Arc<AtomicBool>,
    stream_failed: &Arc<AtomicBool>,
) -> Result<JobControl, ExecutionError> {
    let failed = Arc::clone(stream_failed);
    let control = JobControl::observed(
        Generation::from_counter(1),
        count,
        Arc::new(move |snapshot| {
            if mode == OutputMode::Events
                && !(has_additional_outputs && snapshot.state == JobState::Completed)
                && !failed.load(Ordering::Relaxed)
                && reporting::progress(&mut io::stdout().lock(), mode, snapshot).is_err()
            {
                failed.store(true, Ordering::Relaxed);
            }
        }),
    )?;
    let requested = Arc::clone(cancelled);
    let interrupt = control.clone();
    ctrlc::set_handler(move || {
        requested.store(true, Ordering::Release);
        let _acknowledged = interrupt.cancel();
    })
    .map_err(|error| error.to_string())?;
    Ok(control)
}

/// Record an immediate image request as pending when the result requires review.
/// # Errors
/// Returns an unrecognized output extension.
fn image_receipt(
    result: &pancake::job::StackResult,
    path: PathBuf,
    needs_review: bool,
) -> Result<Value, String> {
    let format = ExportFormat::from_path(&path)?;
    let depth = reporting::precision(format, result.settings().bit_depth);
    if needs_review {
        Ok(reporting::pending(reporting::receipt(
            "image",
            &path,
            format.suffix(),
            depth,
        )))
    } else {
        let path = path.canonicalize().unwrap_or(path);
        Ok(reporting::receipt("image", &path, format.suffix(), depth))
    }
}

/// Destinations for a single stack request, in publication order.
struct StackDeliveries {
    /// Primary image handled by the numerical job.
    image: Option<PathBuf>,
    /// Additional rendered files handled by the shared result encoders.
    outputs: Vec<DiagnosticOutput<Artifact>>,
    /// Optional editable project.
    project: Option<DiagnosticOutput<pancake::retouch::delivery::Artifact>>,
}

/// Publish the exact result through the same encoders used by the workspace.
/// # Errors
/// Returns a failed or cancelled delivery. Already committed receipts are retained.
fn deliver_stack(
    result: &pancake::job::StackResult,
    deliveries: StackDeliveries,
    cancelled: &AtomicBool,
    diagnostics: &mut impl Write,
    receipts: &mut Vec<Value>,
    observe: &mut impl FnMut(&Value, Option<[u32; 2]>),
) -> Result<io::Result<()>, ExecutionError> {
    let mut diagnostic_writes = Ok(());
    let StackDeliveries {
        image,
        mut outputs,
        project,
    } = deliveries;
    let needs_review = result.needs_delivery_review();
    if let Some(path) = image {
        let receipt = image_receipt(result, path, needs_review)?;
        if !needs_review {
            observe(&receipt, None);
        }
        receipts.push(receipt);
    }
    let first_diagnostic = receipts.len();
    receipts.extend(outputs.iter().map(|output| {
        reporting::pending(reporting::diagnostic_receipt(
            output.artifact(),
            output.path(),
        ))
    }));
    receipts.extend(
        project
            .iter()
            .map(|project| reporting::pending(reporting::project_receipt(project.path()))),
    );
    if needs_review {
        outputs.clear();
    }
    // Publish requested files even if a reporting pipe closed during the stack.
    for (delivery, receipt) in outputs
        .into_iter()
        .zip(receipts.iter_mut().skip(first_diagnostic))
    {
        let path = publish_tracked(
            delivery,
            receipt,
            cancelled,
            observe,
            |artifact, path, steps| result_export::prepare(result, artifact, path, steps),
        )?;
        diagnostic_writes =
            diagnostic_writes.and_then(|()| writeln!(diagnostics, "exported {}", path.display()));
    }
    if let (Some(project), Some(receipt)) = (project, receipts.last_mut()) {
        let path = publish_tracked(
            project,
            receipt,
            cancelled,
            observe,
            |artifact, path, steps| {
                let editor = retouch::stack_project(result)?;
                pancake::retouch::delivery::prepare(
                    &editor,
                    artifact,
                    path,
                    result.sources(),
                    steps,
                )
            },
        )?;
        diagnostic_writes =
            diagnostic_writes.and_then(|()| writeln!(diagnostics, "exported {}", path.display()));
    }
    Ok(diagnostic_writes)
}

/// Forward real encode milestones and confirm publication only after the staged file commits.
/// # Errors
/// Returns a cancelled operation or an encoding or publication failure.
fn publish_tracked<A: Copy>(
    delivery: DiagnosticOutput<A>,
    receipt: &mut Value,
    cancelled: &AtomicBool,
    observe: &mut impl FnMut(&Value, Option<[u32; 2]>),
    prepare: impl FnOnce(
        A,
        &std::path::Path,
        &mut dyn FnMut(u32, u32) -> bool,
    ) -> Result<PreparedExport, String>,
) -> Result<PathBuf, ExecutionError> {
    let publication = delivery.publish(|artifact, path| {
        if cancelled.load(Ordering::Acquire) {
            return Err("Stack cancelled.".into());
        }
        let mut last_percent = None;
        let staged = prepare(artifact, path, &mut |done, total| {
            let percent = done
                .saturating_mul(100)
                .checked_div(total)
                .unwrap_or_default();
            if last_percent != Some(percent) {
                observe(receipt, Some([done, total]));
                last_percent = Some(percent);
            }
            !cancelled.load(Ordering::Acquire)
        })?;
        if cancelled.load(Ordering::Acquire) {
            return Err("Stack cancelled.".into());
        }
        Ok(staged)
    });
    let path = reporting::delivered(receipt, publication, cancelled.load(Ordering::Acquire))
        .map_err(|error| delivery_error(cancelled, error))?;
    observe(receipt, None);
    Ok(path)
}

/// Record interruption separately from encoder or filesystem errors.
fn delivery_error(cancelled: &AtomicBool, error: String) -> ExecutionError {
    if cancelled.load(Ordering::Acquire) {
        ExecutionError::Cancelled
    } else {
        ExecutionError::Failed(error)
    }
}

/// Terminal outcomes that have different exit status and recovery semantics.
#[derive(Debug)]
enum ExecutionError {
    /// A user stopped the worker before it could complete the requested action.
    Cancelled,
    /// A processing, delivery, or reporting error.
    Failed(String),
}

impl ExecutionError {
    /// Stable machine-readable outcome code.
    const fn code(&self) -> &'static str {
        match self {
            Self::Cancelled => "cancelled",
            Self::Failed(_) => "operation_failed",
        }
    }

    /// Diagnostic suitable for either output format.
    fn message(&self) -> &str {
        match self {
            Self::Cancelled => "Stack cancelled.",
            Self::Failed(message) => message,
        }
    }

    /// Conventional process status for an interrupted stack.
    fn exit(&self) -> ExitCode {
        match self {
            Self::Cancelled => ExitCode::from(130),
            Self::Failed(_) => ExitCode::FAILURE,
        }
    }
}

impl From<String> for ExecutionError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

impl Request {
    /// Describe resolved settings and destinations using the same input as execution.
    fn plan(&self) -> Value {
        let files: Vec<_> = self
            .config
            .inputs()
            .iter()
            .map(|path| path.display().to_string())
            .collect();
        let outputs: Vec<_> = self
            .config
            .output()
            .into_iter()
            .chain(self.diagnostics.iter().map(DiagnosticOutput::path))
            .chain(self.project.iter().map(DiagnosticOutput::path))
            .map(|path| path.display().to_string())
            .collect();
        json!({
            "version": 1, "event": "plan", "status": "planned", "inputs": files,
            "settings": self.config.settings(), "outputs": outputs,
        })
    }

    /// Save the validated source order and exact encoder choices for replay.
    ///
    /// # Errors
    /// Returns a file outside the recipe directory, invalid plan, or write failure.
    fn save_recipe(&self, destination: &std::path::Path) -> Result<PathBuf, String> {
        let destination = result_export::validate_destination(destination, self.config.inputs())?;
        let folder = destination
            .parent()
            .ok_or("Missing stack recipe directory.")?;
        let relative = |path: &std::path::Path| {
            let name = path.strip_prefix(folder).map_err(|_| {
                format!("Save the recipe in a folder containing {}.", path.display())
            })?;
            portable_name(name)
        };
        let inputs = self
            .config
            .inputs()
            .iter()
            .map(|path| relative(path))
            .collect::<Result<_, _>>()?;
        let mut outputs = Vec::new();
        if let Some(path) = self.config.output() {
            let path = result_export::validate_destination(path, self.config.inputs())?;
            outputs.push(RecipeOutput {
                artifact: image_artifact(&path, *self.config.settings())?,
                path: relative(&path)?,
            });
        }
        for output in &self.diagnostics {
            outputs.push(RecipeOutput {
                path: relative(output.path())?,
                artifact: output.artifact(),
            });
        }
        let mut recipe = StackRecipe::new(inputs, *self.config.settings(), outputs)?;
        recipe.project = self
            .project
            .as_ref()
            .map(|project| relative(project.path()))
            .transpose()?;
        recipe.write_file(&destination, self.config.inputs())
    }
}

#[cfg(test)]
mod tests;
