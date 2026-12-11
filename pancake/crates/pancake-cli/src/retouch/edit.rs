//! Inspect and edit the same saved revision graph as the workspace.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::{Args, Subcommand};
use pancake::config::DevicePreference;
use pancake::registration::{Affine, Bounds};
use pancake::retouch::delivery::{self, Artifact};
use pancake::retouch::{Document, Editor, Input, Mask, Mode, ProjectSource, Settings};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::reporting;

/// An explicit, bounded query against one saved project revision.
#[derive(Args, Debug)]
pub(super) struct Inspect {
    /// Editable Pancake workfile.
    project: PathBuf,
    /// Revision number or saved name.
    #[arg(long)]
    revision: Option<String>,
}

impl Inspect {
    /// Inspect saved history and completed repairs.
    ///
    /// # Errors
    /// Returns a missing revision or file error.
    pub(super) fn run(self, originals: Option<&Path>) -> Result<Value, String> {
        let document = super::revision(
            super::open_project(&self.project, originals)?,
            self.revision.as_deref(),
        )?;
        Ok(summary(&document))
    }
}

/// Establish an editable project from a base image and optional aligned donors.
#[derive(Args, Debug)]
pub(super) struct New {
    /// Base stack or original image.
    base: PathBuf,
    /// New editable workfile.
    #[arg(long)]
    output: PathBuf,
    /// Already aligned donor in the same coordinate system. Repeat to add more.
    #[arg(long, value_name = "IMAGE")]
    donor: Vec<PathBuf>,
}

impl New {
    /// Import the immutable base and aligned donors and save the exact revision.
    ///
    /// # Errors
    /// Returns an unreadable image, invalid geometry, or unwritable destination.
    pub(super) fn run(self, receipts: &mut Vec<Value>) -> Result<Value, String> {
        let (image, reference) = linked_image(&self.base)?;
        let bounds = Bounds::new(0, 0, image.width(), image.height())?;
        let mut document = Document::new(Arc::new(image), bounds)?;
        document.link_asset(0, reference)?;
        for path in &self.donor {
            add_donor(&mut document, path)?;
        }
        let protected: Vec<_> = std::iter::once(self.base).chain(self.donor).collect();
        save(&Editor::new(document), &self.output, &protected, receipts)
    }
}

/// One workfile edit with a destination chosen before mutation.
#[derive(Args, Debug)]
pub(super) struct Edit {
    /// Current editable project.
    project: PathBuf,
    /// New workfile containing the changed revision and history.
    #[arg(long)]
    output: PathBuf,
    /// Start from a named or numbered revision.
    #[arg(long)]
    revision: Option<String>,
    /// The edit to apply.
    #[command(subcommand)]
    change: Change,
}

/// Workfile operations with typed inputs and a reproducible result.
#[derive(Debug, Subcommand)]
enum Change {
    /// Open the previous revision.
    Undo,
    /// Reapply the next revision.
    Redo,
    /// Name the current revision.
    Name {
        /// Name to preserve in project history.
        name: String,
    },
    /// Add an already aligned image to the donor list.
    AddDonor {
        /// Donor image in the project coordinate system.
        image: PathBuf,
    },
    /// Relink an original capture by fingerprint and saved registration.
    Relink {
        /// Zero-based capture index from the saved project.
        capture: usize,
        /// The original file, which can be in a different folder.
        image: PathBuf,
    },
    /// Apply a PNG coverage mask as one named repair.
    ApplyMask {
        /// Grayscale mask at the crop dimensions.
        mask: PathBuf,
        /// Donor index from retouch inspect.
        #[arg(long)]
        donor: usize,
        /// Label for the repair.
        #[arg(long, default_value = "Masked repair")]
        name: String,
        /// Repair mode such as pixels, lighten, darken, detail, or restore.
        #[arg(long, value_parser = repair_mode, default_value = "pixels")]
        mode: Mode,
    },
    /// Replay a brush gesture from a JSON file.
    Stroke {
        /// JSON file with tool, points, and optional donor, sample, size and exposure.
        gesture: PathBuf,
    },
    /// Commit an image-sized PNG as the selection.
    Select {
        /// Grayscale selection coverage mask.
        mask: PathBuf,
    },
    /// Clear the current selection.
    Deselect,
}

/// A captured gesture in reference-canvas pixels.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Gesture {
    /// Active brush or selection tool.
    tool: String,
    /// Captured points in the reference canvas.
    points: Vec<[f32; 2]>,
    /// Donor ordinal from the inspected document.
    donor: Option<u16>,
    /// Sample to hold during Clone or Heal.
    sample: Option<[f32; 2]>,
    /// Diameter in image pixels.
    size: Option<u16>,
    /// Tone exposure in hundredths of a stop.
    exposure: Option<i16>,
}

impl Gesture {
    /// Replay the same gesture accepted from a pointer or keyboard.
    /// # Errors
    /// Returns an invalid tool, sample, stroke, or brush setting.
    fn apply(self, editor: &mut Editor) -> Result<(), String> {
        if !matches!(
            self.tool.as_str(),
            "brush" | "clone" | "heal" | "restore" | "tone" | "rectangle" | "lasso"
        ) {
            return Err("Choose a repair or selection tool.".into());
        }
        let needs_sample = matches!(self.tool.as_str(), "clone" | "heal");
        if needs_sample != self.sample.is_some() {
            return Err("Provide a sample for Clone or Heal.".into());
        }
        if self
            .exposure
            .is_some_and(|exposure| self.tool != "tone" || !(-1200..=1200).contains(&exposure))
        {
            return Err(
                "Tone exposure must be between −1200 and 1200 hundredths of a stop.".into(),
            );
        }
        let _update = editor.input(&Input {
            action: "workspace-tool".into(),
            text: self.tool,
            numbers: [0.0; 3],
            zoom: None,
        })?;
        if let Some(donor) = self.donor {
            editor.pin(usize::from(donor))?;
        }
        for (action, text, value) in [
            ("brush", "size", self.size.map(f32::from)),
            ("tone", "exposure", self.exposure.map(f32::from)),
        ] {
            if let Some(value) = value {
                let _update = editor.input(&Input {
                    action: action.into(),
                    text: text.into(),
                    numbers: [value, 0.0, 0.0],
                    zoom: None,
                })?;
            }
        }
        if let Some([x, y]) = self.sample {
            let _update = editor.input(&Input {
                action: "sample".into(),
                text: String::new(),
                numbers: [x, y, 1.0],
                zoom: None,
            })?;
        }
        editor.replay_gesture(&self.points)
    }
}

impl Edit {
    /// Apply one operation and publish a new project only after the edit succeeds.
    ///
    /// # Errors
    /// Returns an invalid edit, inaccessible donor, or unwritable destination.
    pub(super) fn run(
        self,
        originals: Option<&Path>,
        receipts: &mut Vec<Value>,
    ) -> Result<Value, String> {
        let mut document = super::revision(
            super::open_project(&self.project, originals)?,
            self.revision.as_deref(),
        )?;
        let mut protected = vec![self.project];
        protected.extend(document.source_paths().map(Path::to_path_buf));
        match self.change {
            Change::Undo => {
                if !document.undo() {
                    return Err("The project has no earlier revision.".into());
                }
            }
            Change::Redo => {
                if !document.redo() {
                    return Err("The project has no later revision to redo.".into());
                }
            }
            Change::Name { name } => document.keep(&name)?,
            Change::AddDonor { image } => {
                add_donor(&mut document, &image)?;
                protected.push(image);
            }
            Change::Relink { capture, image } => {
                relink(&mut document, capture, &image)?;
                protected.push(image);
            }
            Change::ApplyMask {
                mask,
                donor,
                name,
                mode,
            } => {
                let bytes = read_image(&mask)?;
                let coverage = Mask::read_png(&bytes, document.crop())?;
                document.apply(&name, donor, mode, Settings::default(), coverage)?;
                protected.push(mask);
            }
            Change::Stroke { gesture } => {
                let encoded = read_gesture(&gesture)?;
                let mut editor = Editor::new(document);
                encoded.apply(&mut editor)?;
                protected.push(gesture);
                return save(&editor, &self.output, &protected, receipts);
            }
            Change::Select { mask } => {
                let mut editor = Editor::new(document);
                editor.import_mask(&read_image(&mask)?)?;
                protected.push(mask);
                return save(&editor, &self.output, &protected, receipts);
            }
            Change::Deselect => {
                let mut editor = Editor::new(document);
                let _update = editor.input(&Input {
                    action: "mask".into(),
                    text: "clear".into(),
                    numbers: [0.0; 3],
                    zoom: None,
                })?;
                return save(&editor, &self.output, &protected, receipts);
            }
        }
        save(&Editor::new(document), &self.output, &protected, receipts)
    }
}

/// Match the serialized project repair vocabulary.
/// # Errors
/// Rejects unrecognized repair modes.
fn repair_mode(value: &str) -> Result<Mode, serde_json::Error> {
    serde_json::from_value(Value::String(value.to_owned()))
}

/// Bound a captured gesture before decoding its JSON.
/// # Errors
/// Returns an unreadable, oversized, or invalid gesture file.
fn read_gesture(path: &Path) -> Result<Gesture, String> {
    const LIMIT: u64 = 128 * 1024;
    let mut bytes = Vec::new();
    let _read = std::fs::File::open(path)
        .and_then(|file| file.take(LIMIT + 1).read_to_end(&mut bytes))
        .map_err(|error| error.to_string())?;
    if u64::try_from(bytes.len()).map_or(true, |size| size > LIMIT) {
        return Err("The gesture file exceeds 128 KiB.".into());
    }
    serde_json::from_slice(&bytes).map_err(|error| error.to_string())
}

/// Admit an aligned donor through the existing project asset validation.
///
/// # Errors
/// Returns an unreadable donor or invalid metadata.
fn add_donor(document: &mut Document, path: &Path) -> Result<(), String> {
    let name = path
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .ok_or("The donor needs a filename.")?;
    let (image, reference) = linked_image(path)?;
    let donor = document.add_donor(name, Arc::new(image), Affine::IDENTITY)?;
    document.link_asset(donor, reference)
}

/// Decode the source and record the identity of the exact bytes used by the decoder.
/// # Errors
/// Returns an inaccessible or invalid original.
fn linked_image(path: &Path) -> Result<(pancake::image_io::RgbImage, ProjectSource), String> {
    let path = path.canonicalize().map_err(|error| error.to_string())?;
    let name = path
        .file_name()
        .ok_or("The source needs a filename.")?
        .to_string_lossy();
    let (image, fingerprint) = pancake::retouch::decode_capture_file(&path, &name, |_| Ok(()))?;
    Ok((
        image,
        ProjectSource {
            path,
            fingerprint,
            resize: None,
        },
    ))
}

/// Check the exact original before using its stored alignment transform.
///
/// # Errors
/// Returns an invalid capture link, inaccessible image, or unsupported geometry.
fn relink(document: &mut Document, index: usize, path: &Path) -> Result<(), String> {
    let mut catalog = document
        .capture_catalog()
        .cloned()
        .ok_or("The project has no capture catalog.")?;
    let (original, image) = catalog.open_original(index, path)?;
    let source = ProjectSource {
        path: path.canonicalize().map_err(|error| error.to_string())?,
        fingerprint: original
            .fingerprint
            .ok_or("The original has no recorded identity.")?,
        resize: catalog.resize_unregistered.then_some(catalog.canvas),
    };
    document.relink_capture_path(index, &source.path)?;
    let Some(mut image) = image else {
        let donor = original
            .embedded
            .ok_or("The original donor is unavailable.")?;
        return document.link_asset(donor, source);
    };
    let mut transform = original.source_sampling()?;
    let canvas = catalog.canvas_bounds()?;
    if catalog.resizes_original(original, [image.width(), image.height()])? {
        let budget = pancake::DEFAULT_WORKING_BUDGET_BYTES;
        let runtime = pancake::runtime::select_runtime(DevicePreference::Cpu, None, budget, None)?;
        image = pancake::retouch::resize_original_native(runtime.device(), image, canvas, budget)?;
        transform = Affine::IDENTITY.into();
    }
    let donor = document.add_donor(&original.name, Arc::new(image), transform)?;
    document.link_asset(donor, source)?;
    catalog
        .originals
        .get_mut(index)
        .ok_or("Original index is unavailable.")?
        .embedded = Some(donor);
    document.set_capture_catalog(catalog)
}

/// Bound the encoded mask before handing it to its codec.
///
/// # Errors
/// Returns a read error or an image beyond the encoded size budget.
fn read_image(path: &Path) -> Result<Vec<u8>, String> {
    let limit = u64::try_from(pancake::result_export::MAX_ENCODED_BYTES)
        .map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    let _read = std::fs::File::open(path)
        .and_then(|file| file.take(limit.saturating_add(1)).read_to_end(&mut bytes))
        .map_err(|error| error.to_string())?;
    if bytes.len() > pancake::result_export::MAX_ENCODED_BYTES {
        return Err("The file exceeds the encoded size limit.".into());
    }
    Ok(bytes)
}

/// Publish an editable project and its receipt through the shared delivery workflow.
///
/// # Errors
/// Returns an unsafe path, unavailable project, or failed delivery.
fn save(
    editor: &Editor,
    path: &Path,
    protected: &[PathBuf],
    receipts: &mut Vec<Value>,
) -> Result<Value, String> {
    let path = delivery::prepare(editor, Artifact::Project, path, protected, |_, _| true)?
        .publish_no_replace()?;
    receipts.push(reporting::project_receipt(&path));
    Ok(summary(editor.document()))
}

/// Relevant project state for a caller selecting a donor or revision.
pub(super) fn summary(document: &Document) -> Value {
    let crop = document.crop();
    let repairs: Vec<_> = document
        .repairs()
        .iter()
        .enumerate()
        .map(|(index, repair)| {
            json!({
            "index": index, "name": repair.name, "mode": repair.mode, "donor": repair.donor,
                "strength": repair.strength,
            })
        })
        .collect();
    json!({
        "revision": document.revision(), "crop": [crop.x(), crop.y(), crop.width(), crop.height()],
        "undo": document.can_undo(), "redo": document.can_redo(), "versions": document.versions(),
        "donors": document.donors().collect::<Vec<_>>(), "repairs": repairs,
        "undo_action": document.undo_action(), "redo_action": document.redo_action(),
        "selection": document.selection().is_some(),
        "captures": document.capture_catalog().map(|catalog| catalog.originals.iter().map(|capture|
            json!({
                "name": capture.name, "donor": capture.embedded, "transform": capture.transform,
                "projective_transform": capture.projective_transform, "sampling": capture.sampling,
            })
        ).collect::<Vec<_>>()),
    })
}
