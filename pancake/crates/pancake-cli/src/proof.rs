//! Headless access to the same regional proof and absolute-coordinate A/B crops.

use std::fs::File;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Subcommand};
use pancake::config::{
    AlignmentMode, AlignmentReference, BitDepth, DevicePreference, JobConfig, JobSettings, options,
    recipe::StackRecipe,
};
use pancake::image_io::{ExportFormat, PreparedExport, RgbImage, prepare_export};
use pancake::job::region::{ProofRegion, render_files};
use pancake::job::{Generation, JobControl, JobError, Options};
use pancake::retouch::Document;

/// Generate an original-resolution proof from captures or from saved renders.
#[derive(Args, Debug)]
pub struct ProofArgs {
    /// Select the originals or the two saved snapshots.
    #[command(subcommand)]
    command: Command,
}

/// Proof operations independent of output delivery for whole stacks.
#[derive(Subcommand, Debug)]
enum Command {
    /// Render a selected area with unslabbed Parfait.
    Render(Render),
    /// Compare the automatic renders sealed in two Retouch snapshots.
    Compare(Compare),
}

/// Original files or saved settings for one regional proof.
#[derive(Args, Debug)]
struct Render {
    /// Files or quoted globs in the source bracket.
    #[arg(long, required_unless_present = "recipe", num_args = 1.., value_name = "PATH")]
    input: Vec<PathBuf>,
    /// Read an ordered stack recipe and use its processing settings.
    #[arg(long, conflicts_with_all = ["input", "keep_order", "kernel_size", "alignment_mode", "alignment_reference"], value_name = "PATH")]
    recipe: Option<PathBuf>,
    /// Use the literal order of explicitly listed inputs.
    #[arg(long)]
    keep_order: bool,
    /// Run the proof on the CPU.
    #[arg(long)]
    cpu: bool,
    /// Align automatically (default) or leave frames unregistered.
    #[arg(long, value_name = "MODE", value_parser = super::alignment_mode_parser())]
    alignment_mode: Option<AlignmentMode>,
    /// Choose the first, middle, previous, automatic (default), or numbered reference.
    #[arg(long = "alignment-ref", value_name = "FRAME")]
    alignment_reference: Option<AlignmentReference>,
    /// Select the same focus stencil as a full Parfait stack.
    #[arg(long, value_name = "PIXELS", help = options::KERNEL_SIZE.description())]
    kernel_size: Option<u32>,
    /// Absolute rectangle in the untrimmed canvas at original pixel scale.
    #[arg(long, value_name = "COLUMN,ROW,WIDTH,HEIGHT")]
    region: ProofRegion,
    /// Write the proof as a 16-bit TIFF, 16-bit PNG, or floating-point EXR.
    #[arg(long, value_name = "PATH")]
    output: PathBuf,
}

/// Compare the same window inside two saved automatic renders.
#[derive(Args, Debug)]
struct Compare {
    /// Retouch snapshot containing render A.
    #[arg(long, value_name = "PATH")]
    a: PathBuf,
    /// Retouch snapshot containing render B.
    #[arg(long, value_name = "PATH")]
    b: PathBuf,
    /// Absolute rectangle contained in both saved crops.
    #[arg(long, value_name = "COLUMN,ROW,WIDTH,HEIGHT")]
    region: ProofRegion,
    /// Save A's pixels as TIFF, PNG, or EXR.
    #[arg(long, value_name = "PATH")]
    output_a: PathBuf,
    /// Save B's pixels as TIFF, PNG, or EXR.
    #[arg(long, value_name = "PATH")]
    output_b: PathBuf,
}

/// Run the operation and report acknowledged cancellation separately.
pub fn dispatch(arguments: ProofArgs) -> ExitCode {
    let outcome = match arguments.command {
        Command::Render(request) => request.render(),
        Command::Compare(request) => request.compare().map_err(JobError::from),
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(JobError::Cancelled) => ExitCode::from(130),
        Err(error) => super::report(
            &mut io::stderr().lock(),
            format_args!("error: {error}\n"),
            ExitCode::FAILURE,
        ),
    }
}

impl Render {
    /// Create the normal ordered admission without a whole-stack output.
    /// # Errors
    /// Returns an unresolvable original, recipe or processing option.
    fn config(&self) -> Result<JobConfig, String> {
        let defaults = JobSettings::default();
        let build = self
            .recipe
            .as_ref()
            .map(|path| {
                let recipe = StackRecipe::read_file(path)?;
                let folder = path.parent().unwrap_or_else(|| Path::new("."));
                let input = recipe.inputs.iter().map(|name| folder.join(name)).collect();
                Ok::<_, String>((input, recipe.settings))
            })
            .transpose()?;
        let (inputs, mut settings) = build.unwrap_or_else(|| {
            (
                self.input.clone(),
                JobSettings {
                    alignment: self.alignment_mode.unwrap_or(defaults.alignment),
                    alignment_reference: self
                        .alignment_reference
                        .unwrap_or(defaults.alignment_reference),
                    kernel_size: self.kernel_size.unwrap_or(defaults.kernel_size),
                    ..defaults
                },
            )
        });
        if self.cpu {
            settings.device = DevicePreference::Cpu;
            settings.gpu_id = None;
        }
        if self.keep_order || self.recipe.is_some() {
            JobConfig::ordered(&inputs, None, settings)
        } else {
            JobConfig::new(&inputs, None, settings)
        }
    }

    /// Render to the existing lossless image encoders.
    /// # Errors
    /// Returns cancellation, a source path collision or a processing or encoding error.
    fn render(&self) -> Result<(), JobError> {
        let config = self.config()?;
        let _format = format(&self.output)?;
        let _destination =
            super::delivery::fused_destination(&self.output, config.inputs(), false)?;
        let control = JobControl::new(Generation::from_counter(1), config.inputs().len())?;
        let interrupt = control.clone();
        ctrlc::set_handler(move || {
            let _cancelled = interrupt.cancel();
        })
        .map_err(message)?;
        let image = render_files(&config, &Options::from_env()?, &control, self.region)?;
        write(stage(&self.output, &image, config.inputs())?)?;
        Ok(())
    }
}

impl Compare {
    /// Read the two sealed originals, then publish separate exact crops.
    /// # Errors
    /// Returns a snapshot, geometry, conflicting path, encoding or publication error.
    fn compare(&self) -> Result<(), String> {
        let paths = [self.a.clone(), self.b.clone()];
        let left = load_snapshot(&self.a, self.region)?;
        let right = load_snapshot(&self.b, self.region)?;
        let a = stage(&self.output_a, &left, &paths)?;
        let b = stage(&self.output_b, &right, &paths)?;
        if a.destination() == b.destination() {
            return Err("Use separate destinations for the two comparison images.".into());
        }
        let _a = super::delivery::fused_destination(a.destination(), &paths, false)?;
        let _b = super::delivery::fused_destination(b.destination(), &paths, false)?;
        write(a)?;
        write(b)
    }
}

/// Open one sealed automatic render and retain only the requested pixels.
/// # Errors
/// Returns an inaccessible or malformed snapshot or out-of-crop coordinates.
fn load_snapshot(path: &Path, region: ProofRegion) -> Result<RgbImage, String> {
    let snapshot = Document::read_project(File::open(path).map_err(message)?)?;
    region.copy_pixels(snapshot.base()?, snapshot.crop())
}

/// Admit only image formats that preserve proof precision and color.
/// # Errors
/// Returns an unsupported extension or a lossy output request.
fn format(path: &Path) -> Result<ExportFormat, String> {
    let format = ExportFormat::from_path(path)?;
    if format == ExportFormat::Jpeg {
        return Err("Use TIFF, PNG, or EXR for proof output.".into());
    }
    Ok(format)
}

/// Use standard publication with lossless proof precision.
/// # Errors
/// Returns an unsupported format, output alias, or staged encoding failure.
fn stage(path: &Path, image: &RgbImage, sources: &[PathBuf]) -> Result<PreparedExport, String> {
    let _format = format(path)?;
    prepare_export(
        path,
        image,
        BitDepth::Sixteen,
        options::DEFAULT_QUALITY,
        sources,
    )
}

/// Publish without clobbering existing files and report only an actual write.
/// # Errors
/// Returns a publication collision or receipt write failure.
fn write(prepared: PreparedExport) -> Result<(), String> {
    let path = prepared.publish_no_replace()?;
    writeln!(io::stdout().lock(), "{}", path.display()).map_err(message)
}

/// Keep readable diagnostics from composed file and process operations.
fn message(error: impl std::fmt::Display) -> String {
    error.to_string()
}
