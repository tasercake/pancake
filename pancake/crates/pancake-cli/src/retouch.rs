//! Headless validation and rendering of the shared Pancake workfile.

use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use pancake::config::BitDepth;
use pancake::retouch::Document;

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
    Render {
        /// Pancake retouch project.
        project: PathBuf,
        /// Export file path, including the desired format extension.
        #[arg(long)]
        output: PathBuf,
        /// Revision number or name.
        #[arg(long)]
        revision: Option<String>,
        /// Integer-channel precision.
        #[arg(long, default_value = "16")]
        bit_depth: BitDepth,
    },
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
    match execute(&arguments.command, &mut io::stdout().lock()) {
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
fn execute(command: &Command, status: &mut impl Write) -> Result<(), String> {
    let project = match command {
        Command::Validate { project } | Command::Render { project, .. } => project,
    };
    let input = std::fs::File::open(project).map_err(|error| error.to_string())?;
    let mut document = Document::read_project(input)?;
    if let Command::Render {
        output,
        revision,
        bit_depth,
        ..
    } = command
    {
        if let Some(revision) = revision {
            let index = document
                .versions()
                .get(revision)
                .copied()
                .or_else(|| revision.parse().ok())
                .ok_or("Unknown retouch revision.")?;
            document.select_revision(index)?;
        }
        let raster = document.render()?;
        pancake::image_io::export(
            output,
            &raster,
            *bit_depth,
            95,
            std::slice::from_ref(project),
        )?;
    }
    writeln!(
        status,
        "revision {} · {} layers",
        document.revision(),
        document.layers().len()
    )
    .map_err(|error| error.to_string())
}
