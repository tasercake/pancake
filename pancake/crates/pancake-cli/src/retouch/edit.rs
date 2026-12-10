//! Inspect and edit the same saved revision graph as the workspace.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::{Args, Subcommand};
use pancake::config::{BitDepth, DevicePreference, JobSettings, Method};
use pancake::image_io::{ExportFormat, PreparedExport, encode_bytes};
use pancake::registration::{Affine, Bounds};
use pancake::retouch::delivery::{self, Artifact};
use pancake::retouch::{Document, Editor, Input, Mask, Mode, ProjectSource, Settings, View};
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
    /// Optional crop in the reference canvas.
    #[arg(long, num_args = 4, value_names = ["X", "Y", "WIDTH", "HEIGHT"], requires = "output")]
    region: Vec<usize>,
    /// Save the requested region as an eight-bit display PNG.
    #[arg(long, value_name = "PNG", requires = "region")]
    output: Option<PathBuf>,
}

impl Inspect {
    /// Inspect saved history and optionally render a region through the shared renderer.
    ///
    /// # Errors
    /// Returns a missing revision, invalid region, or file error.
    pub(super) fn run(
        self,
        originals: Option<&Path>,
        receipts: &mut Vec<Value>,
    ) -> Result<Value, String> {
        let document = super::revision(
            super::open_project(&self.project, originals)?,
            self.revision.as_deref(),
        )?;
        if let Some(path) = self.output {
            let bounds = rectangle(&self.region)?;
            let area = bounds
                .width()
                .checked_mul(bounds.height())
                .ok_or("Preview area overflow.")?;
            if area > 4 * 1024 * 1024 {
                return Err("Choose a preview region of at most 4,194,304 pixels.".into());
            }
            if ExportFormat::from_path(&path)? != ExportFormat::Png {
                return Err("The inspection preview must have a .png suffix.".into());
            }
            let image = document.render_region(bounds, View::Result)?.image;
            let encoded = encode_bytes(&image, ExportFormat::Png, BitDepth::Eight, 95)?;
            let path = PreparedExport::stage(&path, &[self.project], None, |file| {
                file.write_all(&encoded).map_err(|error| error.to_string())
            })?
            .publish_no_replace()?;
            receipts.push(reporting::receipt("region", &path, "png", 8));
        }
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
    /// Apply a PNG coverage mask as one named repair layer.
    ApplyMask {
        /// Grayscale mask at the crop dimensions.
        mask: PathBuf,
        /// Donor index from retouch inspect.
        #[arg(long)]
        donor: usize,
        /// Label for the repair layer.
        #[arg(long, default_value = "Masked repair")]
        name: String,
        /// Repair mode such as pixels, lighten, darken, detail, or restore.
        #[arg(long, value_parser = repair_mode, default_value = "pixels")]
        mode: Mode,
    },
    /// Apply a brush stroke using exact reference-canvas points.
    Stroke(Stroke),
    /// Change a repair by the layer ID reported by inspect.
    Layer {
        /// Stable layer identity in this project.
        id: u32,
        /// New layer name.
        #[arg(long)]
        name: Option<String>,
        /// Include the layer in the rendered result.
        #[arg(long)]
        visible: Option<bool>,
        /// Strength on the integer scale from 0 to 65535.
        #[arg(long)]
        opacity: Option<u16>,
    },
    /// Remove the chosen layer in the new revision.
    RemoveLayer {
        /// Zero-based layer index.
        layer: usize,
    },
    /// Duplicate a repair layer.
    DuplicateLayer {
        /// Zero-based layer index.
        layer: usize,
    },
    /// Reorder a repair layer.
    MoveLayer {
        /// Zero-based source index.
        from: usize,
        /// Zero-based destination index.
        to: usize,
    },
    /// Recombine registered donors over a selected region.
    Rebuild {
        /// Region in reference-canvas pixels.
        #[arg(long, required = true, num_args = 4, value_names = ["X", "Y", "WIDTH", "HEIGHT"])]
        region: Vec<usize>,
        /// Donor indices in capture order. Repeat for more frames.
        #[arg(long, required = true)]
        donor: Vec<usize>,
        /// Fusion method.
        #[arg(long)]
        method: Option<Method>,
        /// Select the native runtime.
        #[arg(long)]
        device: Option<DevicePreference>,
    },
}

/// A brush path in reference-canvas coordinates.
#[derive(Args, Debug)]
struct Stroke {
    /// Space-separated column and row for each point, with commas between points.
    points: String,
    /// Donor index from retouch inspect.
    #[arg(long)]
    donor: Option<u16>,
    /// Brush diameter in image pixels, or in screen pixels with --zoom.
    #[arg(long)]
    brush_size: Option<u16>,
    /// Texture radius in image pixels, or in screen pixels with --zoom.
    #[arg(long)]
    detail_scale: Option<u16>,
    /// Screen pixels per image pixel. For example, use 2 for 200% zoom.
    #[arg(long)]
    zoom: Option<f32>,
    /// Stable layer ID to erase from.
    #[arg(long)]
    layer: Option<u32>,
    /// Use a selected Retouch tool.
    #[arg(long, default_value = "brush", value_parser = ["brush", "clone", "heal", "erase", "restore", "tone"])]
    tool: String,
    /// Pick a sample first for Clone or Heal.
    #[arg(long)]
    sample: Option<String>,
    /// Tone adjustment in hundredths of an exposure stop.
    #[arg(long, allow_negative_numbers = true, value_parser = clap::value_parser!(i16).range(-1200..=1200))]
    exposure: Option<i16>,
}

impl Stroke {
    /// Use the same tool, donor, and gesture controller as the workspace.
    /// # Errors
    /// Returns an invalid tool parameter, sample, or stroke.
    fn apply(self, document: Document) -> Result<Editor, String> {
        let chosen = self
            .layer
            .map(|id| {
                let index = document
                    .layers()
                    .iter()
                    .position(|layer| layer.id() == id)
                    .ok_or("The layer identity is absent from this revision.")?;
                u16::try_from(index).map_err(|_| "The layer index exceeds the editing limit.")
            })
            .transpose()?;
        if (self.tool == "erase") != chosen.is_some() {
            return Err("Supply --layer for Erase.".into());
        }
        if self.exposure.is_some() && self.tool != "tone" {
            return Err("Use --exposure with the Tone tool.".into());
        }
        let mut editor = Editor::new(document);
        let mut input = |action: &str, value: String, number: f32| {
            editor.input(&Input {
                action: action.into(),
                text: value,
                numbers: [number, 0.0, 0.0],
                zoom: self.zoom,
            })
        };
        let requires_sample = matches!(self.tool.as_str(), "clone" | "heal");
        if requires_sample != self.sample.is_some() {
            return Err("Supply --sample for Clone or Heal.".into());
        }
        let _tool = input("workspace-tool", self.tool, 0.0)?;
        if let Some(donor) = self.donor {
            let _pinned = input("pin-donor", String::new(), f32::from(donor))?;
        }
        if let Some(diameter) = self.brush_size {
            let _size = input("brush", "size".into(), f32::from(diameter))?;
        }
        if let Some(radius) = self.detail_scale {
            let _radius = input("brush", "radius".into(), f32::from(radius))?;
        }
        if let Some(layer) = chosen {
            let _selected = input("layer", "select".into(), f32::from(layer))?;
        }
        if let Some(exposure) = self.exposure {
            let _tone = input("tone", "exposure".into(), f32::from(exposure))?;
        }
        if let Some(sample) = self.sample {
            let _sample = input("coordinate-stroke", sample, 0.0)?;
        }
        let _painted = input("coordinate-stroke", self.points, 0.0)?;
        Ok(editor)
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
            Change::Stroke(stroke) => {
                let editor = stroke.apply(document)?;
                return save(&editor, &self.output, &protected, receipts);
            }
            Change::Layer {
                id,
                name,
                visible,
                opacity,
            } => {
                let (index, layer) = document
                    .layers()
                    .iter()
                    .enumerate()
                    .find(|(_, layer)| layer.id() == id)
                    .ok_or("The layer identity is absent from this revision.")?;
                let mut layer = layer.clone();
                layer.name = name.unwrap_or(layer.name);
                layer.visible = visible.unwrap_or(layer.visible);
                layer.opacity = opacity.unwrap_or(layer.opacity);
                document.update_layer(index, layer)?;
            }
            Change::RemoveLayer { layer } => document.remove_layer(layer)?,
            Change::DuplicateLayer { layer } => document.duplicate_layer(layer)?,
            Change::MoveLayer { from, to } => document.move_layer(from, to)?,
            Change::Rebuild {
                region,
                donor,
                method,
                device,
            } => {
                let mut editor = Editor::new(document);
                editor.select_rectangle(rectangle(&region)?)?;
                let settings = JobSettings {
                    method: method.unwrap_or_default(),
                    device: device.unwrap_or_default(),
                    ..JobSettings::default()
                };
                let runtime = pancake::runtime::select_runtime(
                    settings.device,
                    None,
                    pancake::DEFAULT_WORKING_BUDGET_BYTES,
                    None,
                )?;
                let _added =
                    editor.restack_native(&runtime, &settings, &donor, true, |_, _| Ok(()))?;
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

/// Decode one exact rectangle in full-resolution reference pixels.
///
/// # Errors
/// Returns malformed, empty, or out-of-address-range geometry.
fn rectangle(region: &[usize]) -> Result<Bounds, String> {
    let &[x, y, width, height] = region else {
        return Err("Provide X Y WIDTH HEIGHT.".into());
    };
    Bounds::new(x, y, width, height)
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
    let layers: Vec<_> = document
        .layers()
        .iter()
        .enumerate()
        .map(|(index, layer)| {
            json!({
            "index": index, "id": layer.id(), "name": layer.name, "mode": layer.mode, "donor": layer.donor,
                "visible": layer.visible, "opacity": layer.opacity,
            })
        })
        .collect();
    json!({
        "revision": document.revision(), "crop": [crop.x(), crop.y(), crop.width(), crop.height()],
        "undo": document.can_undo(), "redo": document.can_redo(), "versions": document.versions(),
        "donors": document.donors().collect::<Vec<_>>(), "layers": layers,
        "captures": document.capture_catalog().map(|catalog| catalog.originals.iter().map(|capture|
            json!({
                "name": capture.name, "donor": capture.embedded, "transform": capture.transform,
                "projective_transform": capture.projective_transform, "sampling": capture.sampling,
            })
        ).collect::<Vec<_>>()),
    })
}
