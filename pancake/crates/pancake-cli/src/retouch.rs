//! Headless validation and rendering of the shared Pancake workfile.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Subcommand};
use pancake::config::BitDepth;
use pancake::image_io::ExportFormat;
use pancake::retouch::delivery::{self as retouch_delivery, Artifact};
use pancake::retouch::{Document, Editor};
use serde_json::{Value, json};

use crate::{delivery, reporting};

mod edit;

/// Inspect or render a saved editable Pancake project.
#[derive(Debug, Args)]
pub struct RetouchArgs {
    /// Write the result and artifact outcomes as JSON.
    #[arg(long, global = true)]
    json: bool,
    /// Locate moved original photos in this folder.
    #[arg(long, global = true, value_name = "FOLDER")]
    originals: Option<PathBuf>,
    /// Select project validation or publication.
    #[command(subcommand)]
    command: Command,
}

/// Workfile operations sharing the GUI's renderer.
#[derive(Debug, Subcommand)]
enum Command {
    /// Make a new editable project from a base and aligned donors.
    New(edit::New),
    /// Inspect project history, layers and a bounded region.
    Inspect(edit::Inspect),
    /// Save an undoable edit to a new project file.
    Edit(edit::Edit),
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
    /// Stable layer ID from retouch inspect, in the selected revision.
    #[arg(long, requires = "layer_mask")]
    layer_mask_id: Option<u32>,
    /// Permit replacing existing specialist deliveries or project copy files.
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
    /// Save one repair's 16-bit grayscale PNG mask with its canvas placement.
    #[arg(
        long = "layer-mask-output",
        value_name = "PATH",
        requires = "layer_mask_id"
    )]
    layer_mask: Option<PathBuf>,
}

/// Parse and execute headless Retouch using the usual output streams.
pub fn run(arguments: RetouchArgs) -> ExitCode {
    let mut receipts = Vec::new();
    let outcome = execute(
        arguments.command,
        arguments.originals.as_deref(),
        &mut io::stderr().lock(),
        &mut receipts,
    );
    let mut output = io::stdout().lock();
    match outcome {
        Ok(summary) if arguments.json => {
            let outcome = json!({ "version": 1, "event": "finished", "status": "completed",
                "project": summary, "artifacts": receipts, });
            reporting::line(&mut output, &outcome).map_or(ExitCode::FAILURE, |()| ExitCode::SUCCESS)
        }
        Ok(summary) => {
            let revision = summary
                .get("revision")
                .and_then(Value::as_u64)
                .unwrap_or_default();
            let layers = summary
                .get("layers")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            super::report(
                &mut output,
                format_args!("revision {revision} · {layers} layers\n"),
                ExitCode::SUCCESS,
            )
        }
        Err(error) => {
            if arguments.json {
                let _written = reporting::line(
                    &mut output,
                    &reporting::failure("operation_failed", &error, &receipts),
                );
            }
            super::report(
                &mut io::stderr().lock(),
                format_args!("error: {error}\n"),
                ExitCode::FAILURE,
            )
        }
    }
}

/// Validate project data before touching a destination.
///
/// # Errors
/// Returns malformed project, revision, encoding, or output errors.
fn execute(
    command: Command,
    originals: Option<&Path>,
    diagnostics: &mut impl Write,
    receipts: &mut Vec<Value>,
) -> Result<Value, String> {
    match command {
        Command::New(request) => request.run(receipts),
        Command::Inspect(request) => request.run(originals, receipts),
        Command::Edit(request) => request.run(originals, receipts),
        Command::Validate { project } => Ok(edit::summary(&open_project(&project, originals)?)),
        Command::Render(request) => request.deliver(originals, diagnostics, receipts),
    }
}

/// Read a complete workfile with the shared Retouch decoder.
/// # Errors
/// Returns a file access or project validation error.
fn open_project(project: &Path, originals: Option<&Path>) -> Result<Document, String> {
    Document::open_path_with_sources(project, originals, None)
}

/// Keep the same immutable stack and registered capture catalog as the editor.
///
/// # Errors
/// Returns an invalid result or capture registration.
pub fn stack_project(stack: &pancake::job::StackResult) -> Result<Editor, String> {
    let mut document = Document::from_stack(stack)?;
    let recipe = pancake::project::Recipe::new(stack.sources().iter().cloned(), *stack.settings());
    let mut project = pancake::project::Project::new("Stack", recipe.clone());
    project.add_variant(
        project.next_render_name(stack.settings().method),
        recipe,
        Some(pancake::project::Geometry::from_stack(stack)),
    )?;
    document.set_stack_project(project)?;
    let canvas = stack.canvas();
    let originals = stack
        .sources()
        .iter()
        .enumerate()
        .map(|(index, path)| {
            let name = path
                .file_name()
                .ok_or("Original capture has no filename.")?;
            let sample = stack
                .source_sampling(index)
                .ok_or("Original registration is unavailable.")?;
            Ok::<_, String>(pancake::retouch::OriginalCapture {
                name: name.to_string_lossy().into_owned(),
                transform: sample.transform.linear_rows(),
                projective_transform: sample.transform.perspective_rows(),
                sampling: sample.filter,
                fingerprint: stack
                    .provenance()
                    .and_then(|record| record.sources.get(index).copied())
                    .or_else(|| pancake::retouch::fingerprint_file(path).ok()),
                embedded: None,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    document.set_capture_catalog(pancake::retouch::CaptureCatalog {
        canvas: [canvas.x(), canvas.y(), canvas.width(), canvas.height()],
        originals,
        resize_unregistered: stack.settings().alignment == pancake::config::AlignmentMode::Off,
    })?;
    Ok(Editor::new(document))
}

/// Resolve a saved revision name or its numerical ordinal.
///
/// # Errors
/// Returns an unknown or invalid revision.
fn revision(mut document: Document, revision: Option<&str>) -> Result<Document, String> {
    if let Some(revision) = revision {
        let index = document
            .versions()
            .get(revision)
            .copied()
            .or_else(|| revision.parse().ok())
            .ok_or("Unknown retouch revision.")?;
        document.select_revision(index)?;
    }
    Ok(document)
}

impl Render {
    /// Publish the requested artifacts from one stored revision.
    /// # Errors
    /// Returns an invalid project, recipe, destination, or publication error.
    fn deliver(
        self,
        originals: Option<&Path>,
        diagnostics: &mut impl Write,
        receipts: &mut Vec<Value>,
    ) -> Result<Value, String> {
        let editor = Editor::new(revision(
            open_project(&self.project, originals)?,
            self.revision.as_deref(),
        )?);
        let sources: Vec<_> = std::iter::once(self.project.clone())
            .chain(editor.document().source_paths().map(Path::to_path_buf))
            .collect();
        let layer_mask = self
            .diagnostics
            .layer_mask
            .map(|path| {
                let id = self
                    .layer_mask_id
                    .ok_or("Choose a layer with --layer-mask-id.")?;
                let index = editor
                    .document()
                    .layers()
                    .iter()
                    .position(|layer| layer.id() == id)
                    .and_then(|index| u16::try_from(index).ok())
                    .ok_or("This revision has no matching layer ID.")?;
                Ok::<_, String>((Some(path), Artifact::LayerMask { index }))
            })
            .transpose()?;
        let image = self
            .output
            .map(|path| {
                let format = ExportFormat::from_path(&path)?;
                let depth = if format == ExportFormat::Jpeg {
                    BitDepth::Eight
                } else {
                    self.bit_depth.unwrap_or(BitDepth::Sixteen)
                };
                Ok::<_, String>((
                    Some(path),
                    Artifact::Image {
                        format,
                        depth,
                        quality: pancake::config::options::DEFAULT_QUALITY,
                    },
                ))
            })
            .transpose()?;
        let files = delivery::preflight(
            None,
            &sources,
            image.into_iter().chain(layer_mask).chain([
                (self.diagnostics.layered_tiff, Artifact::LayeredTiff),
                (self.diagnostics.patch_bundle, Artifact::PatchBundle),
                (self.diagnostics.project_copy, Artifact::Project),
            ]),
            |artifact| match artifact {
                Artifact::Image { .. } => (self.replace_output, "--replace-output"),
                _ => (self.replace_diagnostics, "--replace-diagnostics"),
            },
            Artifact::validate_path,
        )?;
        let first = receipts.len();
        receipts.extend(
            files
                .iter()
                .map(|file| retouch_receipt(file.artifact(), file.path())),
        );
        let mut diagnostic_writes = Ok(());
        for (file, receipt) in files.into_iter().zip(receipts.iter_mut().skip(first)) {
            let artifact = file.artifact();
            let publication = file.publish(|artifact, path| {
                retouch_delivery::prepare(&editor, artifact, path, &sources, |_, _| true)
            });
            let path = reporting::delivered(receipt, publication, false)?;
            if !matches!(artifact, Artifact::Image { .. }) {
                diagnostic_writes = diagnostic_writes
                    .and_then(|()| writeln!(diagnostics, "exported {}", path.display()));
            }
        }
        diagnostic_writes.map_err(|error| error.to_string())?;
        Ok(edit::summary(editor.document()))
    }
}

/// Describe the selected revision's artifact before any write starts.
fn retouch_receipt(artifact: Artifact, path: &Path) -> Value {
    let (name, depth) = match artifact {
        Artifact::LayeredTiff => ("layered_tiff", Some(16)),
        Artifact::PatchBundle => ("patch_bundle", None),
        Artifact::Project => ("project", None),
        Artifact::SelectionMask => ("selection_mask", Some(16)),
        Artifact::LayerMask { .. } => ("layer_mask", Some(16)),
        Artifact::Image { format, depth, .. } => {
            ("image", Some(reporting::precision(format, depth)))
        }
    };
    json!({ "status": "not_attempted", "artifact": name, "path": path.display().to_string(),
        "format": artifact.suffix(), "bit_depth": depth })
}
