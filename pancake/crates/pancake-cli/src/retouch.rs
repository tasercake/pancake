//! Headless validation and rendering of the shared Pancake workfile.

use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use pancake::config::BitDepth;
use pancake::retouch::delivery::{self as retouch_delivery, Artifact};
use pancake::retouch::{Document, Editor};

use crate::delivery;

/// Inspect or render a saved editable Pancake project.
#[derive(Debug, Parser)]
#[command(name = "pancake-cli retouch")]
struct RetouchArgs {
    /// Select project validation or publication.
    #[command(subcommand)]
    command: Command,
}

/// Workfile operations sharing the GUI's renderer.
#[derive(Debug, Subcommand)]
enum Command {
    /// Validate project geometry, history, and asset checksums.
    Validate {
        /// Pancake retouch project.
        project: PathBuf,
    },
    /// Render a stored revision or the current project head.
    Render(Render),
}

/// Files to deliver from a single selected revision.
#[derive(Args, Debug)]
struct Render {
    /// Pancake retouch project.
    project: PathBuf,
    /// Flattened image destination. Its extension selects the format.
    #[arg(
        long,
        required_unless_present = "retouch_diagnostics",
        value_name = "PATH"
    )]
    output: Option<PathBuf>,
    /// Permit replacing an existing flattened image.
    #[arg(long, requires = "output")]
    replace_output: bool,
    /// Revision number or name.
    #[arg(long)]
    revision: Option<String>,
    /// Flattened TIFF or PNG integer-channel precision (default 16).
    #[arg(long, requires = "output")]
    bit_depth: Option<BitDepth>,
    /// Optional deliveries that retain more than the merged raster.
    #[command(flatten)]
    diagnostics: DiagnosticPaths,
    /// Permit replacing existing layered TIFF, patch bundle, or project copy files.
    #[arg(long, requires = "retouch_diagnostics")]
    replace_diagnostics: bool,
}

/// Additional destinations available for a saved revision.
#[derive(Args, Debug)]
#[group(id = "retouch_diagnostics", multiple = true)]
struct DiagnosticPaths {
    /// Save a layered 16-bit TIFF with editable masks for compatible editors.
    #[arg(long = "layered-tiff-output", value_name = "PATH")]
    layered_tiff: Option<PathBuf>,
    /// Save a TAR archive with resolved patches, masks, and placement metadata.
    #[arg(long = "patch-bundle-output", value_name = "PATH")]
    patch_bundle: Option<PathBuf>,
    /// Save an editable Pancake project copy with its named versions.
    #[arg(long = "project-output", value_name = "PATH")]
    project_copy: Option<PathBuf>,
}

/// Parse and execute headless Retouch using the usual output streams.
#[expect(
    clippy::redundant_pub_crate,
    reason = "Only the binary entry point dispatches this internal mode"
)]
pub(super) fn run(program: OsString, arguments: impl Iterator<Item = OsString>) -> ExitCode {
    let arguments = match RetouchArgs::try_parse_from(std::iter::once(program).chain(arguments)) {
        Ok(arguments) => arguments,
        Err(help) if !help.use_stderr() => {
            return super::report(
                &mut io::stdout().lock(),
                format_args!("{help}"),
                ExitCode::SUCCESS,
            );
        }
        Err(error) => {
            return super::report(
                &mut io::stderr().lock(),
                format_args!("{error}"),
                ExitCode::from(2),
            );
        }
    };
    let outcome = execute(
        arguments.command,
        &mut io::stdout().lock(),
        &mut io::stderr().lock(),
    );
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => super::report(
            &mut io::stderr().lock(),
            format_args!("error: {error}\n"),
            ExitCode::FAILURE,
        ),
    }
}

/// Validate project data before touching a destination.
///
/// # Errors
/// Returns malformed project, revision, encoding, or output errors.
fn execute(
    command: Command,
    status: &mut impl Write,
    diagnostics: &mut impl Write,
) -> Result<(), String> {
    match command {
        Command::Validate { project } => report_revision(&open_project(&project)?, status),
        Command::Render(request) => request.deliver(status, diagnostics),
    }
}

/// Read a complete workfile with the shared Retouch decoder.
/// # Errors
/// Returns a file access or project validation error.
fn open_project(project: &Path) -> Result<Document, String> {
    let input = std::fs::File::open(project).map_err(|error| error.to_string())?;
    Document::read_project(input)
}

impl Render {
    /// Publish the requested artifacts from one stored revision.
    /// # Errors
    /// Returns an invalid project, recipe, destination, or publication error.
    fn deliver(self, status: &mut impl Write, diagnostics: &mut impl Write) -> Result<(), String> {
        let sources = std::slice::from_ref(&self.project);
        let replace_output = self.output.as_deref().map_or(Ok(false), |path| {
            delivery::fused_destination(path, sources, self.replace_output)
        })?;
        let files = delivery::preflight(
            self.output.as_deref(),
            sources,
            [
                (self.diagnostics.layered_tiff, Artifact::LayeredTiff),
                (self.diagnostics.patch_bundle, Artifact::PatchBundle),
                (
                    self.diagnostics.project_copy,
                    Artifact::Project { portable: false },
                ),
            ],
            self.replace_diagnostics,
            Artifact::validate_path,
        )?;
        let mut document = open_project(&self.project)?;
        if let Some(revision) = &self.revision {
            let index = document
                .versions()
                .get(revision)
                .copied()
                .or_else(|| revision.parse().ok())
                .ok_or("Unknown retouch revision.")?;
            document.select_revision(index)?;
        }
        if let Some(output) = &self.output {
            let file = pancake::image_io::prepare_export(
                output,
                &document.render()?,
                self.bit_depth.unwrap_or(BitDepth::Sixteen),
                95,
                sources,
            )?;
            if replace_output {
                file.publish()?;
            } else {
                let _written = file.publish_no_replace()?;
            }
        }
        let editor = Editor::new(document);
        let mut diagnostic_writes = Ok(());
        for file in files {
            let path = file.publish(|artifact, path| {
                retouch_delivery::prepare(&editor, artifact, path, sources, |_, _| true)
            })?;
            diagnostic_writes = diagnostic_writes
                .and_then(|()| writeln!(diagnostics, "exported {}", path.display()));
        }
        report_revision(editor.document(), status)
            .and_then(|()| diagnostic_writes.map_err(|error| error.to_string()))
    }
}

/// Preserve the revision summary written by Retouch validation and rendering.
/// # Errors
/// Returns a failure to write to the status stream.
fn report_revision(document: &Document, status: &mut impl Write) -> Result<(), String> {
    writeln!(
        status,
        "revision {} · {} layers",
        document.revision(),
        document.layers().len()
    )
    .map_err(|error| error.to_string())
}
