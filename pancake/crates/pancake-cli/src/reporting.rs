//! Conventional terminal output, versioned JSON, and generated command help.

use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use pancake::config::BitDepth;
use pancake::image_io::ExportFormat;
use pancake::job::{JobSnapshot, StackResult, StackReview};
use pancake::result_export::Artifact;
use serde_json::{Value, json};

/// Public output format selected independently from the stack settings.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OutputMode {
    /// Existing terminal progress and diagnostics.
    Text,
    /// A single final object.
    Json,
    /// A sequence of progress and outcome records.
    Events,
}

impl OutputMode {
    /// Resolve mutually exclusive parser options.
    #[must_use]
    pub const fn new(json: bool, events: bool) -> Self {
        if json {
            Self::Json
        } else if events {
            Self::Events
        } else {
            Self::Text
        }
    }
}

/// Write and flush a complete record to a pipe or terminal.
///
/// # Errors
/// Returns a serialization or stream error.
pub fn line(stream: &mut impl Write, record: &Value) -> io::Result<()> {
    serde_json::to_writer(&mut *stream, record).map_err(io::Error::other)?;
    stream.write_all(b"\n")?;
    stream.flush()
}

/// Print a dry run in the selected format.
///
/// # Errors
/// Returns a stream error.
pub fn plan(stream: &mut impl Write, mode: OutputMode, record: &Value) -> io::Result<()> {
    if mode == OutputMode::Text {
        serde_json::to_writer_pretty(&mut *stream, record).map_err(io::Error::other)?;
        stream.write_all(b"\n")
    } else {
        line(stream, record)
    }
}

/// Report a stack observation in the selected format.
///
/// # Errors
/// Returns a stream error.
pub fn progress(
    stream: &mut impl Write,
    mode: OutputMode,
    snapshot: JobSnapshot,
) -> io::Result<()> {
    match mode {
        OutputMode::Text => writeln!(stream, "progress {}/{}", snapshot.completed, snapshot.total),
        OutputMode::Json => Ok(()),
        OutputMode::Events => line(
            stream,
            &json!({
                "version": 1, "event": "progress", "completed": snapshot.completed,
                "total": snapshot.total, "stage": snapshot.stage,
                "state": snapshot.state,
            }),
        ),
    }
}

/// Describe actual encoder work or the committed artifact.
/// # Errors
/// Returns a stream error.
pub fn artifact_progress(
    stream: &mut impl Write,
    receipt: &Value,
    encoding: Option<[u32; 2]>,
) -> io::Result<()> {
    let mut event = json!({
        "version": 1_u8, "event": "artifact_progress", "artifact": receipt.get("artifact"),
        "path": receipt.get("path"), "state": if encoding.is_some() { "encoding" } else { "saved" },
    });
    if let (Some([completed, total]), Some(fields)) = (encoding, event.as_object_mut()) {
        let _previous = fields.insert("completed".into(), completed.into());
        let _previous = fields.insert("total".into(), total.into());
    }
    line(stream, &event)
}

/// Return actual channel precision, including formats with fixed encoding.
#[must_use]
pub const fn precision(format: ExportFormat, depth: BitDepth) -> u8 {
    match (format, depth) {
        (ExportFormat::Exr, _) => 32,
        (ExportFormat::Jpeg, _) | (_, BitDepth::Eight) => 8,
        (_, BitDepth::Sixteen) => 16,
    }
}

/// Describe frame review without rendering or publishing an image.
/// # Errors
/// Returns a serialization or stream error.
pub fn frame_review(
    stream: &mut impl Write,
    mode: OutputMode,
    review: &StackReview,
) -> Result<(), String> {
    if mode == OutputMode::Text {
        writeln!(stream, "{}", review.json()?).map_err(|error| error.to_string())
    } else {
        line(stream, &json!({
            "version": 1, "event": "finished", "status": "completed", "review": review, "artifacts": [],
        })).map_err(|error| error.to_string())
    }
}

/// Describe a file after publication.
#[must_use]
pub fn receipt(kind: &str, path: &Path, format: &str, depth: u8) -> Value {
    json!({
        "status": "saved", "artifact": kind, "path": path.display().to_string(),
        "format": format, "bit_depth": depth,
    })
}

/// Describe one saved stack diagnostic.
#[must_use]
pub fn diagnostic_receipt(artifact: Artifact, path: &Path) -> Value {
    let (kind, format, depth) = match artifact {
        Artifact::Image { format, depth, .. } => {
            ("image", format.suffix(), precision(format, depth))
        }
        Artifact::Depth => ("relative_depth", "png", 16),
        Artifact::SourceAttribution => ("source_attribution", "png", 16),
        Artifact::Wiggle { .. } => ("wiggle", "apng", 8),
    };
    receipt(kind, path, format, depth)
}

/// Summarize the numerical result and all successful deliveries.
#[must_use]
pub fn completion(
    result: &StackResult,
    receipts: &[Value],
    inspect: Option<[usize; 2]>,
    registration: bool,
) -> Value {
    let crop = result.crop();
    let needs_review = result.needs_delivery_review();
    let inputs: Vec<_> = result
        .sources()
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    json!({
        "version": 1, "event": "finished",
        "status": if needs_review { "needs_review" } else { "completed" },
        "backend": result.backend().as_str(),
        "inputs": inputs, "settings": result.settings(), "warnings": result.warnings(),
        "crop": [crop.x(), crop.y(), crop.width(), crop.height()],
        "sharpness": result.sharpness(), "artifacts": receipts,
        "inspection": inspect.map(|sample| point(result, sample)),
        "registration": (registration || result.settings().quality_report || needs_review)
            .then(|| result.frame_review()),
    })
}

/// Use the same reference-space geometry and attribution as the source inspector.
#[must_use]
pub fn point(result: &StackResult, point: [usize; 2]) -> Value {
    let source = result.source_at(point).map(|sample| {
        json!({
            "frame": sample.frame,
            "path": result.sources().get(sample.frame).map(|path| path.display().to_string()),
            "original_position": sample.position,
            "weight": sample.weight,
        })
    });
    json!({ "point": point, "source": source })
}

/// Confirm the location of the editable project copy.
#[must_use]
pub fn project_receipt(path: &Path) -> Value {
    json!({ "status": "saved", "artifact": "project", "path": path.display().to_string(), "format": "pancake" })
}

/// Keep the requested destination visible even when an earlier write stops delivery.
#[must_use]
pub fn pending(mut receipt: Value) -> Value {
    if let Some(fields) = receipt.as_object_mut() {
        let _previous = fields.insert("status".into(), "not_attempted".into());
    }
    receipt
}

/// Record the published location or the failure of an attempted artifact.
/// # Errors
/// Returns the original publication error after recording the outcome.
pub fn delivered(
    receipt: &mut Value,
    result: Result<PathBuf, String>,
    cancelled: bool,
) -> Result<PathBuf, String> {
    if let Some(fields) = receipt.as_object_mut() {
        match &result {
            Ok(path) => {
                let _previous = fields.insert("status".into(), "saved".into());
                let _requested = fields.insert("path".into(), json!(path.display().to_string()));
            }
            Err(error) => {
                let status = if cancelled { "cancelled" } else { "failed" };
                let _previous = fields.insert("status".into(), status.into());
                let _detail = fields.insert("error".into(), json!({ "message": error }));
            }
        }
    }
    result
}

/// Keep the known artifact outcomes when an operation fails.
#[must_use]
pub fn failure(code: &str, message: &str, receipts: &[Value]) -> Value {
    let status = if code == "cancelled" {
        "cancelled"
    } else {
        "failed"
    };
    json!({
        "version": 1, "event": "finished", "status": status,
        "error": { "code": code, "message": message }, "artifacts": receipts,
    })
}

/// Generate or verify the reference using the same argument tree as the parser.
pub fn reference(mut command: clap::Command, check: Option<PathBuf>) -> ExitCode {
    let mut reference =
        "# Pancake Stacker command reference\n\n<!-- Generated by pancake-cli reference. -->\n"
            .to_owned();
    command.build();
    let result = section(&mut reference, &mut command, "pancake-cli")
        .map_err(io::Error::other)
        .and_then(|()| {
            check.map_or_else(
                || io::stdout().lock().write_all(reference.as_bytes()),
                |path| compare_reference(&path, &reference),
            )
        });
    result.map_or_else(
        |error| {
            super::report(
                &mut io::stderr().lock(),
                format_args!("error: {error}\n"),
                ExitCode::FAILURE,
            )
        },
        |()| ExitCode::SUCCESS,
    )
}

/// Append the help for a command and its documented descendants.
///
/// # Errors
/// Returns a formatting error if the generated reference cannot be written.
fn section(
    reference: &mut String,
    command: &mut clap::Command,
    invocation: &str,
) -> std::fmt::Result {
    writeln!(reference, "\n## `{invocation}`\n\n```text")?;
    for line in command.render_long_help().to_string().lines() {
        writeln!(reference, "{}", line.trim_end())?;
    }
    writeln!(reference, "```")?;
    for child in command
        .get_subcommands_mut()
        .filter(|child| child.get_name() != "help")
    {
        let name = format!("{invocation} {}", child.get_name());
        section(reference, child, &name)?;
    }
    Ok(())
}

/// Compare generated documentation with platform newline normalization.
///
/// # Errors
/// Returns an inaccessible file or stale command reference.
fn compare_reference(path: &Path, reference: &str) -> io::Result<()> {
    if std::fs::read_to_string(path)?.replace("\r\n", "\n") == reference {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "{} is stale. Regenerate it with pancake-cli reference.",
            path.display(),
        )))
    }
}
