//! Headless Pancake argument parsing and job execution.

mod projects;
mod retouch;

use std::fmt;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{ArgGroup, Parser};
use pancake::config::{
    AlignmentMode, AlignmentReference, BitDepth, DevicePreference, JobConfig, JobSettings, Method,
};
use pancake::job::{Options, run};
use pancake::result_export::{self, Artifact};

pub mod delivery;
use delivery::DiagnosticOutput;

/// Stack a series of photos or fuse an exposure bracket.
#[derive(Debug, Parser)]
#[command(
    version,
    name = "pancake-cli",
    after_help = "To stack two images, run\n  pancake-cli --input near.tif far.tif --output stacked.tif\nFor stack recipes and batch jobs, see pancake-cli project --help.\nFor saved edits, see pancake-cli retouch --help.",
    group(ArgGroup::new("diagnostic_outputs")
        .args(["depth_output", "wiggle_output", "source_attribution_output"])
        .multiple(true))
)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "Each boolean represents an independent command-line switch"
)]
struct Arguments {
    /// Input files or quoted glob patterns. Repeat to add more inputs.
    #[arg(long, required = true, num_args = 1.., value_name = "PATH", help_heading = "Sources")]
    input: Vec<PathBuf>,
    /// Fused image destination. Its extension selects the format.
    #[arg(
        long,
        required_unless_present_any = ["diagnostic_outputs", "check_frames"],
        value_name = "PATH",
        help_heading = "Output"
    )]
    output: Option<PathBuf>,
    /// Permit replacing an existing fused image.
    #[arg(long, requires = "output", help_heading = "Output")]
    replace_output: bool,
    /// Check the bracket and print per-frame evidence as JSON without fusing.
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
    #[arg(long, requires = "diagnostic_outputs", help_heading = "Output")]
    replace_diagnostics: bool,
    /// Combine with parfait (default) or `exposure_fusion`.
    #[arg(long, value_name = "METHOD", help_heading = "Stack")]
    method: Option<Method>,
    /// Align inputs with a translation model unless a model is supplied.
    #[arg(long, help_heading = "Alignment")]
    align: bool,
    /// Select off, translation, euclidean, similarity, affine, or breathing.
    #[arg(long, value_name = "MODE", help_heading = "Alignment")]
    alignment_mode: Option<AlignmentMode>,
    /// Reference frame: first, middle, previous, or a one-based frame number.
    #[arg(
        long = "alignment-ref",
        value_name = "FRAME",
        help_heading = "Alignment"
    )]
    alignment_reference: Option<AlignmentReference>,
    /// Restrict alignment to left,top,right,bottom percentages of the first frame.
    #[arg(long, value_name = "PERCENTAGES", help_heading = "Alignment")]
    alignment_region: Option<String>,
    /// Focus measurement window size.
    #[arg(long, value_name = "PIXELS", help_heading = "Stack")]
    kernel_size: Option<u32>,
    /// Number of pyramid levels for Exposure Fusion.
    #[arg(long, value_name = "LEVELS", help_heading = "Stack")]
    pyramid_levels: Option<u32>,
    /// Registration downsampling factor.
    #[arg(long, value_name = "FACTOR", help_heading = "Alignment")]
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
        help_heading = "Stack"
    )]
    slab_size: Option<u32>,
    /// Neighboring slabs share this many inputs.
    #[arg(
        long,
        allow_negative_numbers = true,
        value_name = "FRAMES",
        help_heading = "Stack"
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
        help_heading = "Output"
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
        help_heading = "Output"
    )]
    bit_depth: Option<BitDepth>,
    /// Run all numerical work on the CPU.
    #[arg(long, conflicts_with_all = ["gpu", "device"], help_heading = "Compute")]
    cpu: bool,
    /// Run numerical work on a GPU.
    #[arg(long, conflicts_with = "device", help_heading = "Compute")]
    gpu: bool,
    /// Device preference: cpu, gpu, or auto.
    #[arg(long, value_name = "DEVICE", help_heading = "Compute")]
    device: Option<DevicePreference>,
    /// Select a specific GPU.
    #[arg(long, value_name = "INDEX", help_heading = "Compute")]
    gpu_id: Option<usize>,
    /// Use the similarity model as the default when aligning.
    #[arg(long, help_heading = "Alignment")]
    rotation_scale: bool,
}

/// A single stack with zero or more validated diagnostic deliveries.
#[derive(Debug)]
struct Request {
    /// Numerical job and its optional fused-image destination.
    config: JobConfig,
    /// Additional files derived from the retained numerical result.
    diagnostics: Vec<DiagnosticOutput<Artifact>>,
}

impl Arguments {
    /// Normalize command-line switches and resolve independent destinations.
    ///
    /// # Errors
    /// Returns invalid settings or inaccessible input or output paths.
    fn into_request(self) -> Result<Request, String> {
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
            alignment_reference: self
                .alignment_reference
                .unwrap_or(defaults.alignment_reference),
            alignment_region: pancake::config::parse_alignment_region(
                self.alignment_region.as_deref().unwrap_or_default(),
            )?,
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
        };
        let config = if self.keep_order {
            JobConfig::ordered(&self.input, self.output, settings)?
        } else {
            JobConfig::new(&self.input, self.output, settings)?
        };
        let replace_output = config.output().map_or(Ok(false), |path| {
            delivery::fused_destination(path, config.inputs(), self.replace_output)
        })?;
        if self.source_attribution_output.is_some()
            && !config.settings().method.supports_source_attribution()
        {
            return Err("Source attribution requires --method parfait.".into());
        }
        let diagnostics = delivery::preflight(
            config.output(),
            config.inputs(),
            [
                (self.depth_output, Artifact::Depth),
                (
                    self.wiggle_output,
                    Artifact::Wiggle {
                        magnitude: self.wiggle_magnitude.unwrap_or(3.0) / 100.0,
                        speed: self.wiggle_speed.unwrap_or(1.0),
                        pivot: self.wiggle_pivot.unwrap_or(50.0) / 100.0,
                    },
                ),
                (self.source_attribution_output, Artifact::SourceAttribution),
            ],
            self.replace_diagnostics,
            Artifact::validate_path,
        )?;
        Ok(Request {
            config: config.with_output_replacement(replace_output),
            diagnostics,
        })
    }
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
    if std::env::args_os()
        .nth(1)
        .is_some_and(|argument| argument == "project")
    {
        return projects::main();
    }
    let mut argv = std::env::args_os();
    if let Some(program) = argv.next()
        && argv.next().is_some_and(|argument| argument == "retouch")
    {
        return retouch::run(program, argv);
    }
    let bad_arguments = ExitCode::from(2);
    let arguments = match Arguments::try_parse() {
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
    let request = match arguments.into_request() {
        Ok(request) => request,
        Err(error) => {
            return report(
                &mut io::stderr().lock(),
                format_args!("error: {error}\n"),
                bad_arguments,
            );
        }
    };
    let outcome = execute(request, &mut io::stdout().lock(), &mut io::stderr().lock());
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => report(
            &mut io::stderr().lock(),
            format_args!("error: {error}\n"),
            ExitCode::FAILURE,
        ),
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
) -> Result<(), String> {
    let Request {
        config,
        diagnostics: outputs,
    } = request;
    let mut options = Options::from_env()?;
    options.preview_depth = outputs.iter().any(|delivery| {
        matches!(
            delivery.artifact(),
            Artifact::Depth | Artifact::Wiggle { .. }
        )
    });
    options.inspect_source = outputs
        .iter()
        .any(|delivery| matches!(delivery.artifact(), Artifact::SourceAttribution));
    let mut progress = Ok(());
    let check_frames = config.settings().check_frames;
    let result = run(config, &options, |snapshot| {
        if !check_frames && progress.is_ok() {
            progress = writeln!(output, "progress {}/{}", snapshot.completed, snapshot.total);
        }
    })
    .map_err(|error| error.to_string())?;
    if check_frames {
        return writeln!(output, "{}", result.frame_review().json()?)
            .map_err(|error| error.to_string());
    }
    let progress_and_quality = progress.and_then(|()| {
        result.sharpness().map_or(Ok(()), |sharpness| {
            writeln!(output, "sharpness {sharpness:.9}")
        })
    });
    let mut diagnostic_writes = if progress_and_quality.is_ok() {
        result
            .warnings()
            .iter()
            .try_for_each(|message| writeln!(diagnostics, "warning: {message}"))
    } else {
        Ok(())
    };
    // Publish requested files even if a reporting pipe closed during the stack.
    for delivery in outputs {
        let path = delivery.publish(|artifact, path| {
            result_export::prepare(&result, artifact, path, |_, _| true)
        })?;
        diagnostic_writes =
            diagnostic_writes.and_then(|()| writeln!(diagnostics, "exported {}", path.display()));
    }
    progress_and_quality
        .and(diagnostic_writes)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests;
