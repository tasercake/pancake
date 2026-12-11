//! Non-destructive, reference-space retouching shared by desktop, browser, and CLI.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::Arc;

use num_traits::ToPrimitive as _;
use serde::{Deserialize, Serialize};

use crate::image_io::{RgbImage, SampleEncoding};
use crate::registration::{Affine, Bounds, Resampling, Sampling, Transform};

mod assist;
mod captures;
pub mod delivery;
mod editor;
mod mask;
mod project;
mod render;
mod restack;
mod storage;
use storage::RasterData;

pub use assist::Candidate;
pub use captures::{CaptureCatalog, OriginalCapture, fingerprint};
#[cfg(not(target_family = "wasm"))]
pub use captures::{decode_capture_file, fingerprint_file};
pub use editor::{Editor, Input, Update};
pub use mask::{Brush, Dab, Mask, OPAQUE, Refinement};
pub use project::{LinkedProject, MAX_PROJECT_BYTES, ProjectSource};
pub use render::{Region, View};
pub use restack::Variant;
pub use storage::{DONOR_RESIDENT_LIMIT, PAGE_PIXELS, RasterBacking};

/// Hard resident storage ceiling, including the original render and paged donor caches.
const MAX_ASSET_BYTES: usize = if cfg!(target_family = "wasm") {
    768 * 1024 * 1024
} else {
    1536 * 1024 * 1024
};
/// Total mask samples admitted across the revision graph.
const MAX_HISTORY_BYTES: usize = 128 * 1024 * 1024;
/// Bound the serialized history graph independently of its raster data.
const MAX_REVISIONS: usize = 4096;
/// Bound the catalog independently of raster storage.
const MAX_ASSETS: usize = 4096;

/// Normalize an unregistered capture that differs in size from the first frame.
///
/// Use the automatic stack's resampler before any subpixel repair offsets.
/// Matched frames can be used directly without copying their pixels.
///
/// # Errors
/// Rejects invalid dimensions, insufficient working memory, or compute failure.
pub async fn resize_original(
    device: &cubecl::Device,
    original: RgbImage,
    canvas: Bounds,
    budget: usize,
) -> Result<RgbImage, String> {
    let source = [original.width(), original.height()];
    let destination = [canvas.width(), canvas.height()];
    if source == destination {
        return Ok(original);
    }
    let samples =
        crate::fusion::resize_async(device, source, destination, original.samples(), budget)
            .await?;
    original.resampled(destination, samples)
}

/// Normalize a captured frame on the desktop worker.
///
/// # Errors
/// Returns invalid dimensions, memory admission, or compute errors.
#[cfg(not(target_family = "wasm"))]
pub fn resize_original_native(
    device: &cubecl::Device,
    original: RgbImage,
    canvas: Bounds,
    budget: usize,
) -> Result<RgbImage, String> {
    cubecl::future::block_on(resize_original(device, original, canvas, budget))
}

/// Bound the stack brush's search to likely alternatives near the recorded source.
///
/// Where attribution is unavailable, sample across the capture order to cover
/// near, middle and far focus planes without decoding the entire bracket.
#[must_use]
pub fn stack_brush_candidates(count: usize, original: Option<usize>) -> Vec<usize> {
    let mut frames = Vec::new();
    if count == 0 {
        return frames;
    }
    if let Some(frame) = original.filter(|&frame| frame < count && count > 1) {
        for distance in 1..=2 {
            frames.extend(frame.checked_sub(distance));
            frames.extend(frame.checked_add(distance).filter(|&index| index < count));
        }
    } else {
        frames.extend([0, count / 2, count.saturating_sub(1)]);
        frames.dedup();
    }
    frames
}

/// Obtain likely alternatives from the automatic result and the brush position.
#[must_use]
pub fn stack_brush_frames(
    stack: &crate::job::StackResult,
    [x, y]: [f32; 2],
    count: usize,
) -> Vec<usize> {
    let recorded = x
        .round()
        .to_usize()
        .zip(y.round().to_usize())
        .and_then(|point| stack.source_at(point.into()))
        .map(|sample| sample.frame);
    stack_brush_candidates(count, recorded)
}
/// Stable donor ordinal within a project. Zero is the immutable original stack.
pub type Donor = usize;

/// Repair operation evaluated in layer order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Mix donor samples directly.
    #[default]
    Pixels,
    /// Mix a donor only where it lightens the edited image.
    Lighten,
    /// Mix a donor only where it darkens the edited image.
    Darken,
    /// Replace local donor detail while retaining broad tones.
    Detail,
    /// Match donor shading near the repair before blending.
    Seamless,
    /// Sample an offset on an immutable donor or a frozen composite.
    Clone,
    /// Transfer sampled texture into the edited image's local shading.
    Heal,
    /// Transfer the donor's luminance while retaining destination chroma.
    Luminance,
    /// Transfer the donor's chroma while retaining destination luminance.
    Color,
    /// Apply saved exposure and tone adjustments.
    Tone,
    /// Bring back the unedited stack.
    Restore,
}

/// Tone controls expressed in stable integer units.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tone {
    /// Exposure in hundredths of a stop.
    pub exposure: i16,
    /// Contrast adjustment in thousandths.
    pub contrast: i16,
    /// Highlight adjustment in thousandths.
    pub highlights: i16,
    /// Shadow adjustment in thousandths.
    pub shadows: i16,
    /// Red-to-blue warmth in thousandths.
    pub warmth: i16,
    /// Green-to-magenta balance in thousandths.
    pub tint: i16,
    /// Saturation adjustment in thousandths.
    pub saturation: i16,
}

/// Saved rendering parameters for a repair.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    /// Fractional canvas offset in units of 1/256 image pixel.
    pub offset: [i32; 2],
    /// Radius of the texture or shading neighborhood.
    pub radius: u16,
    /// Maximum normalized color distance from the optional anchor.
    pub tolerance: u16,
    /// Optional encoded RGB color used to protect pixels outside the color range.
    pub anchor_color: Option<[u16; 3]>,
    /// Optional source region sampled as a repeating patch.
    pub repeat: Option<[usize; 4]>,
    /// Exposure and color corrections applied to the selected samples.
    pub tone: Tone,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            offset: [0; 2],
            radius: 4,
            tolerance: OPAQUE,
            anchor_color: None,
            repeat: None,
            tone: Tone::default(),
        }
    }
}

impl Settings {
    /// Maximum radius admitted to detail and shading filters.
    const MAX_RADIUS: u16 = 64;

    /// Set the source offset to a canonical subpixel value.
    ///
    /// # Errors
    /// Rejects nonfinite or unrepresentable offsets.
    pub fn set_offset(&mut self, [x, y]: [f32; 2]) -> Result<(), String> {
        self.offset = [mask::coordinate(x)?, mask::coordinate(y)?];
        Ok(())
    }

    /// Reject excessive filter support and invalid repeat bounds.
    ///
    /// # Errors
    /// Rejects bounds or parameters outside their supported ranges.
    fn validate(self) -> Result<(), String> {
        if !(1..=Self::MAX_RADIUS).contains(&self.radius)
            || self.tone.exposure.unsigned_abs() > 1200
            || [
                self.tone.contrast,
                self.tone.highlights,
                self.tone.shadows,
                self.tone.warmth,
                self.tone.tint,
                self.tone.saturation,
            ]
            .into_iter()
            .any(|value| value.unsigned_abs() > 1000)
        {
            return Err("Repair settings exceed their supported range.".into());
        }
        if let Some(bounds) = self.repeat {
            let _bounds = rect_from(bounds)?;
        }
        Ok(())
    }
}

/// Color encoding used by a raster entering or leaving the editor.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Encoding {
    /// Scene-linear or already linear RGB samples.
    Linear,
    /// RGB samples with an embedded profile or the standard sRGB transfer.
    Encoded,
}

impl Encoding {
    /// Interpret float formats as linear and integer formats as encoded.
    #[must_use]
    pub const fn for_image(image: &RgbImage) -> Self {
        match image.sample_encoding() {
            SampleEncoding::Float => Self::Linear,
            SampleEncoding::U8 | SampleEncoding::U16 => Self::Encoded,
        }
    }
}

/// An immutable donor and the map from reference pixels into its upright raster.
#[derive(Clone, Debug)]
struct Asset {
    /// Display name recorded across reopen.
    name: String,
    /// Immutable full-resolution samples.
    data: RasterData,
    /// Sampling from document coordinates.
    map: Transform,
    /// Reconstruction rule stored with the automatic alignment.
    sampling: Resampling,
    /// Encoding used when compositing and exporting.
    encoding: Encoding,
    /// Verified media file that supplies these source pixels when reopening.
    file: Option<ProjectSource>,
}

/// One immutable repair and the pixels it affects in the reference canvas.
#[derive(Clone, Debug)]
pub struct Repair {
    /// History description supplied by the author or the active tool.
    pub name: String,
    /// Immutable source recorded when the edit was committed.
    pub donor: Donor,
    /// Compositing operation.
    pub mode: Mode,
    /// Sampling and blend settings at the time of the edit.
    pub settings: Settings,
    /// Strength retained when importing an older workfile.
    pub strength: u16,
    /// Sparse brush or adjustment coverage.
    pub mask: Arc<Mask>,
}

/// Change relative to a revision's parent.
#[derive(Clone, Debug)]
enum Edit {
    /// Starting image with no authored repairs.
    Base,
    /// Append one repair to the composite.
    Repair(Arc<Repair>),
    /// Change only the active selection.
    Selection,
    /// Change the placement for future repairs from this donor.
    Alignment {
        /// Source in the document asset table.
        donor: Donor,
        /// Reference-space sample shift in 1/256 image pixels.
        offset: [i32; 2],
    },
    /// Import an older revision that could reorder, hide, or replace repairs.
    Imported(Vec<Arc<Repair>>),
}

impl Edit {
    /// Repairs newly referenced by this revision.
    fn repairs(&self) -> &[Arc<Repair>] {
        match self {
            Self::Repair(repair) => std::slice::from_ref(repair),
            Self::Imported(repairs) => repairs,
            Self::Base | Self::Selection | Self::Alignment { .. } => &[],
        }
    }
}

/// One committed edit or selection change.
#[derive(Clone, Debug)]
struct Revision {
    /// Parent revision when branching or undoing.
    parent: Option<usize>,
    /// Human-readable action for history navigation.
    name: String,
    /// Source of the authored changes at this step.
    edit: Edit,
    /// Selection in effect after the action.
    selection: Option<Arc<Mask>>,
}

/// Editable image, source catalog, and branching history.
///
/// Pixels are immutable and shared with the stack result. Committed repairs
/// and selections record sparse coverage in a shared revision graph.
#[derive(Clone, Debug)]
pub struct Document {
    /// Retained base pixels in first-frame coordinates.
    crop: Bounds,
    /// Optional automatic estimate independent of the applied edits.
    depth: Option<Arc<crate::result_view::DepthMap>>,
    /// Optional linked originals and existing project assets.
    captures: Option<Arc<CaptureCatalog>>,
    /// Ordered stack recipe and named original render variants.
    stack_project: Option<Arc<crate::project::Project>>,
    /// Identifies catalog changes independently of the paint history.
    capture_version: usize,
    /// Immutable assets, with the original stack at zero.
    assets: Vec<Asset>,
    /// Logical bytes used by the catalog.
    asset_bytes: usize,
    /// Published edit states.
    revisions: Vec<Revision>,
    /// Most recent committed state.
    current: usize,
    /// Stack of revision indices popped by redo.
    redo: Vec<usize>,
    /// Explicitly kept revisions.
    names: BTreeMap<String, usize>,
}

impl Document {
    /// Open the immutable result and its optional depth as an editable document.
    ///
    /// # Errors
    /// Returns an invalid retained result or depth geometry.
    pub fn from_stack(stack: &crate::job::StackResult) -> Result<Self, String> {
        let encoding = if stack.encoded_color() {
            Encoding::Encoded
        } else {
            Encoding::Linear
        };
        let mut document = Self::with_encoding(stack.shared_image(), stack.crop(), encoding)?;
        document.set_automatic_depth(stack.shared_depth())?;
        Ok(document)
    }

    /// Create a document over the original pixels without copying its raster.
    ///
    /// # Errors
    /// Rejects mismatched canvas geometry.
    pub fn new(image: Arc<RgbImage>, crop: Bounds) -> Result<Self, String> {
        let encoding = Encoding::for_image(&image);
        Self::with_encoding(image, crop, encoding)
    }

    /// Create a document with the known encoding of the stack's output.
    ///
    /// # Errors
    /// Rejects invalid bounds or excessive base storage.
    pub fn with_encoding(
        image: Arc<RgbImage>,
        crop: Bounds,
        encoding: Encoding,
    ) -> Result<Self, String> {
        if [image.width(), image.height()] != [crop.width(), crop.height()] {
            return Err("Base image dimensions differ from the retained stack bounds.".into());
        }
        let asset_bytes = size_of_val(image.samples());
        if asset_bytes > MAX_ASSET_BYTES {
            return Err("The automatic render exceeds the Retouch resident storage limit.".into());
        }
        let map =
            Affine::from_matrix([[1.0, 0.0, -real(crop.x())?], [0.0, 1.0, -real(crop.y())?]])?;
        Ok(Self {
            crop,
            depth: None,
            captures: None,
            stack_project: None,
            capture_version: 0,
            asset_bytes,
            assets: vec![Asset {
                name: "Original stack".into(),
                data: RasterData::Resident(image),
                map: map.into(),
                sampling: Resampling::Bilinear,
                encoding,
                file: None,
            }],
            revisions: vec![Revision {
                parent: None,
                name: "Original stack".into(),
                edit: Edit::Base,
                selection: None,
            }],
            current: 0,
            redo: Vec::new(),
            names: BTreeMap::new(),
        })
    }

    /// Bounds retained by the original stack.
    #[must_use]
    pub const fn crop(&self) -> Bounds {
        self.crop
    }

    /// Re-runnable bracket recorded by the workspace that created the editor.
    #[must_use]
    pub fn stack_project(&self) -> Option<&crate::project::Project> {
        self.stack_project.as_deref()
    }

    /// Attach the stack recipe before saving or editing a retained result.
    /// # Errors
    /// Returns an invalid or oversized recipe document.
    pub fn set_stack_project(&mut self, project: crate::project::Project) -> Result<(), String> {
        let _checked = project.encode()?;
        self.stack_project = Some(Arc::new(project));
        Ok(())
    }

    /// Attach the original result's recorded depth, which never changes with edits.
    ///
    /// # Errors
    /// Rejects incompatible depth and image canvas geometry.
    pub fn set_automatic_depth(
        &mut self,
        depth: Option<Arc<crate::result_view::DepthMap>>,
    ) -> Result<(), String> {
        if depth
            .as_ref()
            .is_some_and(|depth| intersection(depth.canvas(), self.crop) != Some(self.crop))
        {
            return Err("Automatic depth is outside the retained image canvas.".into());
        }
        self.depth = depth;
        Ok(())
    }

    /// Registered capture order retained in the workfile.
    #[must_use]
    pub fn capture_catalog(&self) -> Option<&CaptureCatalog> {
        self.captures.as_deref()
    }

    /// Preserve verified source metadata for later relinking and portable saves.
    ///
    /// # Errors
    /// Returns malformed capture placement or missing embedded donors.
    pub fn set_capture_catalog(&mut self, catalog: CaptureCatalog) -> Result<(), String> {
        catalog.validate(self.crop, self.assets.len())?;
        self.captures = Some(Arc::new(catalog));
        self.capture_version = self.capture_version.saturating_add(1);
        Ok(())
    }

    /// Stable identifier for the current history snapshot.
    #[must_use]
    pub const fn revision(&self) -> usize {
        self.current
    }

    /// Identify the current head and the saved history it can reach.
    #[must_use]
    pub fn save_point(&self) -> [usize; 4] {
        [
            self.current,
            self.revisions.len(),
            self.names.len(),
            self.capture_version,
        ]
    }

    /// Return the repairs on the current branch in compositing order.
    #[must_use]
    pub fn repairs(&self) -> Vec<&Repair> {
        self.repair_path().into_iter().map(Arc::as_ref).collect()
    }

    /// Walk the current edit chain back to its base or a compatibility snapshot.
    fn repair_path(&self) -> Vec<&Arc<Repair>> {
        let mut repairs = Vec::new();
        let mut head = Some(self.current);
        while let Some(revision) = head.and_then(|index| self.revisions.get(index)) {
            repairs.extend(revision.edit.repairs().iter().rev());
            if matches!(revision.edit, Edit::Imported(_) | Edit::Base) {
                break;
            }
            head = revision.parent;
        }
        repairs.reverse();
        repairs
    }

    /// Return the selection belonging to the current history step.
    #[must_use]
    pub fn selection(&self) -> Option<&Arc<Mask>> {
        self.revisions.get(self.current)?.selection.as_ref()
    }

    /// State the most recent undoable action.
    #[must_use]
    pub fn undo_action(&self) -> Option<&str> {
        let revision = self.revisions.get(self.current)?;
        revision.parent.map(|_| revision.name.as_str())
    }

    /// State the action that would be redone.
    #[must_use]
    pub fn redo_action(&self) -> Option<&str> {
        let index = *self.redo.last()?;
        self.revisions
            .get(index)
            .map(|revision| revision.name.as_str())
    }

    /// Make an area change undoable alongside repairs.
    ///
    /// # Errors
    /// Returns mismatched geometry or an exceeded history budget.
    pub(super) fn set_selection(
        &mut self,
        name: &str,
        selection: Option<Arc<Mask>>,
    ) -> Result<(), String> {
        if let Some(mask) = &selection {
            mask.validate(self.crop)?;
        }
        if selection.is_none() && self.selection().is_none() {
            return Ok(());
        }
        self.commit(name.into(), Edit::Selection, selection)
    }

    /// Offset to use for future strokes with this source at the current revision.
    #[must_use]
    pub fn source_alignment(&self, source: Donor) -> [i32; 2] {
        let mut head = Some(self.current);
        while let Some(revision) = head.and_then(|index| self.revisions.get(index)) {
            if let Edit::Alignment { donor, offset } = revision.edit
                && donor == source
            {
                return offset;
            }
            head = revision.parent;
        }
        [0; 2]
    }

    /// Record one source alignment as part of the chronological edit history.
    /// # Errors
    /// Returns an unavailable donor or a full history.
    fn align_source(&mut self, donor: Donor, offset: [i32; 2]) -> Result<(), String> {
        let _source = self.asset(donor)?;
        if self.source_alignment(donor) == offset {
            return Ok(());
        }
        self.commit(
            "Align source".into(),
            Edit::Alignment { donor, offset },
            self.selection().cloned(),
        )
    }

    /// Return labels for immutable donors in their recorded order.
    pub fn donors(&self) -> impl ExactSizeIterator<Item = &str> {
        self.assets.iter().map(|donor| donor.name.as_str())
    }

    /// Original files and external donor links protected during delivery.
    pub fn source_paths(&self) -> impl Iterator<Item = &std::path::Path> {
        self.assets
            .iter()
            .filter_map(|asset| asset.file.as_ref().map(|file| file.path.as_path()))
            .chain(self.stack_project.iter().flat_map(|project| {
                project
                    .recipe
                    .frames
                    .iter()
                    .chain(
                        project
                            .variants
                            .iter()
                            .flat_map(|variant| &variant.recipe.frames),
                    )
                    .map(|capture| capture.path.as_path())
            }))
    }

    /// Saved versions and their revision numbers.
    #[must_use]
    pub const fn versions(&self) -> &BTreeMap<String, usize> {
        &self.names
    }

    /// Full-resolution automatic result.
    ///
    /// # Errors
    /// Returns an error for an invalid project missing its base asset.
    pub fn base(&self) -> Result<&RgbImage, String> {
        match &self.asset(0)?.data {
            RasterData::Resident(image) => Ok(image.as_ref()),
            RasterData::Paged(_) => Err("The original stack is unavailable.".into()),
        }
    }

    /// Admit a registered frame or external image.
    ///
    /// # Errors
    /// Rejects an invalid label, singular transform, or excessive memory.
    pub fn add_donor(
        &mut self,
        name: &str,
        image: Arc<RgbImage>,
        map: impl Into<Sampling>,
    ) -> Result<Donor, String> {
        let encoding = Encoding::for_image(&image);
        self.add_with_encoding(name, image, map, encoding)
    }

    /// Admit a donor with an associated color encoding.
    ///
    /// # Errors
    /// Rejects invalid metadata or a resource limit.
    pub fn add_with_encoding(
        &mut self,
        name: &str,
        image: Arc<RgbImage>,
        map: impl Into<Sampling>,
        encoding: Encoding,
    ) -> Result<Donor, String> {
        let Sampling { transform, filter } = map.into();
        self.add_asset(Asset {
            name: label(name)?,
            data: storage::store(image)?,
            map: transform,
            sampling: filter,
            encoding,
            file: None,
        })
    }

    /// Attach a bounded storage source in the same canvas space as resident donors.
    ///
    /// # Errors
    /// Rejects invalid geometry, profile, donor identity, or memory limits.
    pub fn add_backed(
        &mut self,
        name: &str,
        map: impl Into<Sampling>,
        encoding: Encoding,
        size: [usize; 2],
        profile: Option<Vec<u8>>,
        backing: Box<dyn RasterBacking>,
    ) -> Result<Donor, String> {
        let Sampling { transform, filter } = map.into();
        self.add_asset(Asset {
            name: label(name)?,
            map: transform,
            sampling: filter,
            encoding,
            data: RasterData::paged(size, profile, backing)?,
            file: None,
        })
    }

    /// Bind admitted source pixels to a verified media file for future project saves.
    /// # Errors
    /// Returns a missing asset, invalid path, or exhausted catalog version.
    pub fn link_asset(&mut self, index: Donor, file: ProjectSource) -> Result<(), String> {
        file.validate()?;
        let asset = self
            .assets
            .get_mut(index)
            .ok_or("Unknown project source.")?;
        if asset.file.as_ref() != Some(&file) {
            self.capture_version = self
                .capture_version
                .checked_add(1)
                .ok_or("The project reached its source history limit.")?;
            asset.file = Some(file);
        }
        Ok(())
    }

    /// Repoint verified render references to the newly located copy of an original.
    /// # Errors
    /// Returns an invalid source path, conflicting links, or exhausted catalog version.
    pub fn relink_capture_path(
        &mut self,
        index: usize,
        path: &std::path::Path,
    ) -> Result<(), String> {
        let Some(project) = self.stack_project.as_deref() else {
            return Ok(());
        };
        let previous = project
            .recipe
            .included_paths()
            .nth(index)
            .ok_or("Unknown project capture.")?;
        if previous == path {
            return Ok(());
        }
        let mut updated = project.clone();
        for capture in updated.recipe.frames.iter_mut().chain(
            updated
                .variants
                .iter_mut()
                .flat_map(|variant| &mut variant.recipe.frames),
        ) {
            if capture.path == previous {
                capture.path = path.to_path_buf();
            }
        }
        let next = self
            .capture_version
            .checked_add(1)
            .ok_or("The project reached its source history limit.")?;
        self.set_stack_project(updated)?;
        self.capture_version = next;
        Ok(())
    }

    /// Keep the currently rendered composite for clone and heal sampling.
    ///
    /// # Errors
    /// Returns a rendering or donor admission error.
    pub fn freeze(&mut self, name: &str) -> Result<Donor, String> {
        let image = Arc::new(self.render()?);
        let base = self.asset(0)?;
        self.add_with_encoding(name, image, base.map, base.encoding)
    }

    /// Apply one completed brush gesture.
    ///
    /// # Errors
    /// Returns invalid stroke, donor, or history data.
    pub fn paint(
        &mut self,
        name: &str,
        donor: Donor,
        mode: Mode,
        brush: Brush,
        points: &[Dab],
    ) -> Result<(), String> {
        let mask = brush.rasterize(self.crop, points)?;
        self.apply(name, donor, mode, Settings::default(), mask)
    }

    /// Commit a repair with explicitly prepared coverage.
    ///
    /// # Errors
    /// Rejects an invalid source, mask placement, or history limit.
    pub fn apply(
        &mut self,
        name: &str,
        donor: Donor,
        mode: Mode,
        settings: Settings,
        mask: Mask,
    ) -> Result<(), String> {
        if mask.is_empty() {
            return Ok(());
        }
        let repair = Repair {
            name: label(name)?,
            donor,
            mode,
            settings,
            strength: OPAQUE,
            mask: Arc::new(mask),
        };
        self.validate_repair(&repair)?;
        self.commit(
            repair.name.clone(),
            Edit::Repair(Arc::new(repair)),
            self.selection().cloned(),
        )
    }

    /// Name the current reproducible snapshot.
    ///
    /// # Errors
    /// Rejects invalid or duplicate names.
    pub fn keep(&mut self, name: &str) -> Result<(), String> {
        let name = label(name)?;
        if self.names.contains_key(&name) || self.names.len() >= MAX_REVISIONS {
            return Err("This version name already exists or the project is full.".into());
        }
        let _previous = self.names.insert(name, self.current);
        Ok(())
    }

    /// Use a history snapshot as the current edit state.
    ///
    /// # Errors
    /// Rejects unknown revisions.
    pub fn select_revision(&mut self, index: usize) -> Result<(), String> {
        if index >= self.revisions.len() {
            return Err("This project does not have that revision.".into());
        }
        self.current = index;
        self.redo.clear();
        Ok(())
    }

    /// Check whether the current state has a parent.
    #[must_use]
    pub fn can_undo(&self) -> bool {
        self.revisions
            .get(self.current)
            .is_some_and(|revision| revision.parent.is_some())
    }

    /// Check whether the last undone state can be reapplied.
    #[must_use]
    pub const fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Return to the current revision's parent.
    pub fn undo(&mut self) -> bool {
        let Some(parent) = self
            .revisions
            .get(self.current)
            .and_then(|revision| revision.parent)
        else {
            return false;
        };
        self.redo.push(self.current);
        self.current = parent;
        true
    }

    /// Restore the most recently undone revision.
    pub fn redo(&mut self) -> bool {
        let Some(index) = self.redo.pop() else {
            return false;
        };
        self.current = index;
        true
    }

    /// Borrow shared immutable assets for a live draft and keep history out of it.
    fn draft(&self) -> Self {
        Self {
            crop: self.crop,
            depth: self.depth.clone(),
            captures: self.captures.clone(),
            stack_project: self.stack_project.clone(),
            capture_version: self.capture_version,
            assets: self.assets.clone(),
            asset_bytes: self.asset_bytes,
            revisions: vec![Revision {
                parent: None,
                name: "Preview".into(),
                edit: Edit::Imported(self.repair_path().into_iter().cloned().collect()),
                selection: self.selection().cloned(),
            }],
            current: 0,
            redo: Vec::new(),
            names: BTreeMap::new(),
        }
    }

    /// Publish a single authored change after validating its storage budget.
    ///
    /// # Errors
    /// Rejects an exceeded history limit.
    fn commit(
        &mut self,
        name: String,
        edit: Edit,
        selection: Option<Arc<Mask>>,
    ) -> Result<(), String> {
        if self.revisions.len() >= MAX_REVISIONS {
            return Err("The retouch project reached its history limit.".into());
        }
        let revision = Revision {
            parent: Some(self.current),
            name,
            edit,
            selection,
        };
        validate_history(self.revisions.iter().chain(std::iter::once(&revision)))?;
        self.current = self.revisions.len();
        self.revisions.push(revision);
        self.redo.clear();
        Ok(())
    }

    /// Validate a repair's immutable source, settings and placement.
    ///
    /// # Errors
    /// Rejects an invalid description, donor, settings, or mask placement.
    fn validate_repair(&self, repair: &Repair) -> Result<(), String> {
        check_label(&repair.name)?;
        let _asset = self.asset(repair.donor)?;
        repair.settings.validate()?;
        repair.mask.validate(self.crop)
    }

    /// Checked lookup that also validates malformed project references.
    ///
    /// # Errors
    /// Returns an unavailable asset reference.
    fn asset(&self, index: Donor) -> Result<&Asset, String> {
        self.assets
            .get(index)
            .ok_or_else(|| "The retouch donor is unavailable.".into())
    }

    /// Validate and publish one immutable asset.
    ///
    /// # Errors
    /// Rejects singular geometry or an exceeded donor memory limit.
    fn add_asset(&mut self, asset: Asset) -> Result<Donor, String> {
        let _inverse = asset.map.validate_canvas(self.crop)?.inverse()?;
        let bytes = self
            .asset_bytes
            .checked_add(asset.data.resident_bytes())
            .ok_or("Retouch donor storage exceeds address space.")?;
        if self.assets.len() >= MAX_ASSETS || bytes > MAX_ASSET_BYTES {
            return Err("The retouch donor exceeds the workspace's resident storage limit.".into());
        }
        let index = self.assets.len();
        self.assets.push(asset);
        self.asset_bytes = bytes;
        Ok(index)
    }
}

/// Bound visible repair references and unique sparse masks across the graph.
///
/// # Errors
/// Returns an error for excessive mask or history storage.
fn validate_history<'a>(revisions: impl Iterator<Item = &'a Revision>) -> Result<(), String> {
    let history_masks = revisions.flat_map(|revision| {
        revision
            .edit
            .repairs()
            .iter()
            .map(|repair| &repair.mask)
            .chain(revision.selection.iter())
    });
    let mut masks = BTreeSet::new();
    let mut bytes = 0_usize;
    for (index, mask) in history_masks.enumerate() {
        if index > 262_144 {
            return Err("The project contains too many repair references.".into());
        }
        if masks.insert(Arc::as_ptr(mask)) {
            bytes = bytes.saturating_add(mask.bytes());
            if bytes > MAX_HISTORY_BYTES {
                return Err("The retouch project reached its mask history storage limit.".into());
            }
        }
    }
    Ok(())
}

/// Make a stable, nonempty display name without controls.
///
/// # Errors
/// Rejects an empty, overlong, or control-bearing name.
fn label(name: &str) -> Result<String, String> {
    let name = name.trim();
    check_label(name)?;
    Ok(name.into())
}

/// Reject unreasonably long or unprintable names.
///
/// # Errors
/// Rejects invalid names.
fn check_label(name: &str) -> Result<(), String> {
    if name.trim().is_empty() || name.len() > 240 || name.chars().any(char::is_control) {
        return Err("Enter a repair name between 1 and 240 bytes.".into());
    }
    Ok(())
}

/// Return canvas origin and size in a single manifest record.
fn rect_values(bounds: Bounds) -> [usize; 4] {
    [bounds.x(), bounds.y(), bounds.width(), bounds.height()]
}

/// Validate manifest coordinates using the shared registration bounds.
///
/// # Errors
/// Rejects zero area or coordinate overflow.
fn rect_from([x, y, w, h]: [usize; 4]) -> Result<Bounds, String> {
    Bounds::new(x, y, w, h)
}

/// Half-open axes of a checked rectangle.
fn axes(bounds: Bounds) -> (Range<usize>, Range<usize>) {
    (
        bounds.x()..bounds.x().saturating_add(bounds.width()),
        bounds.y()..bounds.y().saturating_add(bounds.height()),
    )
}

/// Intersection in image coordinates, or no overlap.
fn intersection(a: Bounds, b: Bounds) -> Option<Bounds> {
    let (ax, ay) = axes(a);
    let (bx, by) = axes(b);
    let x = ax.start.max(bx.start);
    let y = ay.start.max(by.start);
    Bounds::new(
        x,
        y,
        ax.end.min(bx.end).saturating_sub(x),
        ay.end.min(by.end).saturating_sub(y),
    )
    .ok()
}

/// Clip a span of edit coordinates to the raster.
///
/// # Errors
/// Rejects nonfinite or unaddressable coordinates.
fn domain(lo: f32, hi: f32, start: usize, len: usize) -> Result<Range<usize>, String> {
    let lo = lo
        .ceil()
        .max(0.0)
        .to_usize()
        .ok_or("Invalid selection origin.")?;
    let hi = hi
        .floor()
        .max(0.0)
        .to_usize()
        .ok_or("Invalid selection limit.")?;
    Ok(lo.max(start)..hi.saturating_add(1).min(start.saturating_add(len)))
}

/// Convert a checked reference coordinate to float.
///
/// # Errors
/// Rejects coordinates beyond registration limits.
fn real(value: usize) -> Result<f32, String> {
    u16::try_from(value)
        .map(f32::from)
        .map_err(|_| "Retouch coordinate is out of range.".into())
}

/// Serialize geometry through the checked registration constructor.
mod rect_serde {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use crate::registration::Bounds;

    /// Write origin and size as one record.
    ///
    /// # Errors
    /// Returns an underlying serialization error.
    #[cfg_attr(
        not(target_family = "wasm"),
        expect(
            clippy::trivially_copy_pass_by_ref,
            reason = "Serde requires the field serializer to borrow its value"
        )
    )]
    pub(super) fn serialize<S: Serializer>(
        bounds: &Bounds,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        super::rect_values(*bounds).serialize(serializer)
    }

    /// Reject invalid or overflowing coordinates.
    ///
    /// # Errors
    /// Rejects invalid serialized coordinates.
    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Bounds, D::Error> {
        super::rect_from(<[usize; 4]>::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}
