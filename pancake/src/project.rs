//! Persistent, re-runnable stack documents and batch submissions.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[cfg(not(target_family = "wasm"))]
use std::time::{SystemTime, UNIX_EPOCH};
#[cfg(target_family = "wasm")]
use web_time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::config::{
    AlignmentReference, JobConfig, JobSettings, MAX_INPUT_COUNT, order_source_paths,
};
use crate::job::{StackResult, StackReview};
use crate::registration::Bounds;

mod batch;
#[cfg(not(target_family = "wasm"))]
mod files;
mod legacy;
mod replay;

pub use batch::{Batch, Entry, PendingDelivery, Phase, Tab};
pub use replay::{ExpectedRender, Provenance, RenderReplay};
/// Prefix reserved for sealed queue output stored beside its final destination.
pub(crate) const QUEUE_STAGE_PREFIX: &str = ".pancake-queue-";
#[cfg(not(target_family = "wasm"))]
pub use files::{
    discard_delivery, discover_bracket_report, discover_bracket_report_excluding,
    discover_brackets, missing_replacements, publish_delivery, read_document, stage_delivery,
    write_document,
};

/// Largest recipe document the app accepts, excluding pixel caches.
pub const MAX_DOCUMENT_BYTES: usize = 32 * 1024 * 1024;
/// Maximum saved revisions in one project.
const MAX_VARIANTS: usize = 128;
/// Distinguish stack recipes from editable Retouch workfiles and unrelated JSON.
const PROJECT_FORMAT: &str = "pancake-stack-project/1";
/// A recognized document from a newer version must never be treated as damaged.
pub const NEWER_PROJECT: &str = "This project uses a newer format. Update Pancake to open it.";

/// Minimal version probe for schemas this decoder cannot deserialize.
#[derive(Deserialize)]
struct ProjectHeader {
    /// Only the version identifier is stable across project schemas.
    format: String,
}

/// Consult the header only when regular validation fails, including unknown fields.
fn project_error(bytes: &[u8], error: String) -> String {
    let newer = bytes.len() <= MAX_DOCUMENT_BYTES
        && serde_json::from_slice::<ProjectHeader>(bytes)
            .ok()
            .and_then(|header| {
                header
                    .format
                    .strip_prefix("pancake-stack-project/")?
                    .parse::<u32>()
                    .ok()
            })
            .is_some_and(|version| version > 1);
    if newer {
        NEWER_PROJECT.to_owned()
    } else {
        error
    }
}

/// One source in the project, including any excluded captures.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Capture {
    /// Original path or a browser-relative link.
    pub path: PathBuf,
    /// Whether to submit this frame when running the recipe.
    pub included: bool,
}

/// Exact source order, membership and numerical parameters for a render.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    /// Display and processing order including reversible exclusions.
    pub frames: Vec<Capture>,
    /// All numerical and export options used when submitting this recipe.
    pub settings: JobSettings,
}

impl Recipe {
    /// Interpret relative browser and portable links from the saved workfile's directory.
    pub fn resolve_sources_from(&mut self, folder: &Path) {
        for capture in &mut self.frames {
            if capture.path.is_relative() {
                capture.path = folder.join(&capture.path);
            }
        }
    }

    /// Start with all supplied sources included in the given order.
    #[must_use]
    pub fn new(paths: impl IntoIterator<Item = PathBuf>, mut settings: JobSettings) -> Self {
        settings.check_frames = false;
        Self {
            frames: paths
                .into_iter()
                .map(|path| Capture {
                    path,
                    included: true,
                })
                .collect(),
            settings,
        }
    }

    /// Files submitted to the numerical stacker in this exact order.
    pub fn included_paths(&self) -> impl Iterator<Item = &Path> {
        self.frames
            .iter()
            .filter(|frame| frame.included)
            .map(|frame| frame.path.as_path())
    }

    /// Ensure this recipe can start an ordinary stack before it is queued.
    /// # Errors
    /// Returns conflicting settings, references, or a bracket with fewer than two included frames.
    pub fn validate_stack(&self) -> Result<(), String> {
        self.validate()?;
        let included = self.included_paths().count();
        if included < 2 {
            return Err(
                "Include at least two frames before adding this stack to the queue.".into(),
            );
        }
        if let AlignmentReference::Frame(ordinal) = self.settings.alignment_reference
            && (ordinal == 0 || usize::try_from(ordinal).map_or(true, |index| index > included))
        {
            return Err("The selected alignment reference is outside the included bracket.".into());
        }
        Ok(())
    }

    /// Build a job using the exact included source order.
    /// # Errors
    /// Returns an invalid recipe, source path, or output.
    pub fn job(&self, output: Option<PathBuf>) -> Result<JobConfig, String> {
        self.validate_stack()?;
        let paths = self
            .included_paths()
            .map(Path::to_path_buf)
            .collect::<Vec<_>>();
        JobConfig::ordered(&paths, output, self.settings).map(JobConfig::with_recorded_provenance)
    }

    /// Admit a draft, including brackets that have yet to receive their first frame.
    /// # Errors
    /// Returns invalid settings or duplicate and unusable references.
    fn validate(&self) -> Result<(), String> {
        self.settings.validate()?;
        if self.settings.check_frames {
            return Err("A project recipe must describe a render.".into());
        }
        if self.frames.len() > usize::try_from(MAX_INPUT_COUNT).unwrap_or_default() {
            return Err("The project contains too many original frames.".into());
        }
        let mut seen = BTreeSet::new();
        for capture in &self.frames {
            if capture.path.file_name().is_none()
                || capture.path.as_os_str().len() > 4096
                || !seen.insert(&capture.path)
            {
                return Err("The project contains an invalid or repeated original path.".into());
            }
        }
        Ok(())
    }
}

/// Canvas and registration saved with a completed render.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Geometry {
    /// Rectangle actually delivered by fusion, before any viewer scaling.
    pub crop: [usize; 4],
    /// Reference canvas, usable crop, and exact source transforms in processing order.
    pub review: StackReview,
    /// Backing bytes for the optional focus-depth grid.
    #[serde(default)]
    pub depth_bytes: usize,
    /// Backing bytes for optional per-pixel frame attribution.
    #[serde(default)]
    pub attribution_bytes: usize,
    /// Whether the rendered color contains an embedded ICC profile.
    #[serde(default)]
    pub embedded_profile: bool,
    /// Exact content of the originals and fused pixels, when captured by this build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<Provenance>,
}

impl Geometry {
    /// Extract the frozen geometry from the result owned by the job engine.
    #[must_use]
    pub fn from_stack(stack: &StackResult) -> Self {
        let crop = stack.crop();
        Self {
            crop: [crop.x(), crop.y(), crop.width(), crop.height()],
            review: stack.frame_review(),
            depth_bytes: stack
                .depth()
                .map_or(0, crate::result_view::DepthMap::retained_bytes),
            attribution_bytes: stack.source_inspection_bytes(),
            embedded_profile: stack.image().icc_profile().is_some(),
            provenance: stack.provenance().cloned(),
        }
    }

    /// Check persisted transforms and their placement.
    /// # Errors
    /// Returns an inconsistent registration grid or invalid affine map.
    pub(crate) fn validate(&self, frame_count: usize) -> Result<(), String> {
        let [width, height] = self.review.canvas;
        let canvas = Bounds::new(0, 0, width, height)?;
        for [x, y, w, h] in std::iter::once(self.crop).chain(self.review.crop) {
            let _crop = Bounds::new(x, y, w, h)?;
            if x.saturating_add(w) > width || y.saturating_add(h) > height {
                return Err("The saved crop is outside the canvas.".into());
            }
        }
        if self.review.frames.len() != frame_count
            || self
                .provenance
                .as_ref()
                .is_some_and(|record| record.sources.len() != frame_count)
        {
            return Err("The project render has the wrong number of registered originals.".into());
        }
        for frame in &self.review.frames {
            let _inverse = frame.source_mapping()?.validate_canvas(canvas)?.inverse()?;
        }
        Ok(())
    }
}

/// A named render recipe and, once completed, its exact alignment.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Variant {
    /// Unique name within the project.
    pub name: String,
    /// Saved settings and capture membership, independent of later edits.
    pub recipe: Recipe,
    /// Placement and source geometry of the saved calculation.
    pub geometry: Option<Geometry>,
    /// Optional opaque lossless render backing in the local workspace profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backing: Option<String>,
}

impl Variant {
    /// Project a verified registration onto an ordered subset of the original captures.
    fn subset_replay(&self, recipe: &Recipe) -> Option<RenderReplay> {
        let geometry = self.frozen_geometry().ok()?;
        let identities = &geometry.provenance.as_ref()?.sources;
        let available = self.recipe.included_paths().collect::<Vec<_>>();
        let positions = recipe
            .included_paths()
            .map(|path| available.iter().position(|entry| *entry == path))
            .collect::<Option<Vec<_>>>()?;
        let frames = positions
            .iter()
            .map(|&index| {
                let mut frame = geometry.review.frames.get(index)?.clone();
                frame.reference = frame
                    .reference
                    .and_then(|reference| positions.iter().position(|&row| row == reference));
                frame.error.is_none().then_some(frame)
            })
            .collect::<Option<Vec<_>>>()?;
        let sources = positions
            .iter()
            .map(|&index| identities.get(index).copied())
            .collect::<Option<Vec<_>>>()?;
        let review = StackReview {
            canvas: geometry.review.canvas,
            crop: None,
            frames,
            crop_limited: false,
            resources: None,
            quality: None,
        };
        Some(RenderReplay::corrected(review, Some(sources)))
    }

    /// Obtain the exact geometry and content required for a verified rebuild.
    /// # Errors
    /// Returns an older variant that can only be opened from its saved pixels.
    pub fn frozen_geometry(&self) -> Result<&Geometry, String> {
        self.geometry.as_ref().filter(|geometry| geometry.provenance.is_some()).ok_or_else(|| {
            "This saved render has no verified source identity. Open its retained pixels or start a new render.".into()
        })
    }
}

impl Geometry {
    /// Construct the immutable replay request shared by native and browser workers.
    /// # Errors
    /// Returns an older saved render with no recorded source and pixel identity.
    pub fn replay(&self) -> Result<RenderReplay, String> {
        let provenance = self
            .provenance
            .clone()
            .ok_or("The saved render has no verified source identity.")?;
        Ok(RenderReplay::saved(
            self.review.clone(),
            ExpectedRender {
                crop: self.crop,
                provenance,
            },
        ))
    }
}

/// One focus bracket, its editable settings, and recorded render variants.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    /// Versioned identifier for the stack project format.
    format: String,
    /// Project tab and file display name.
    pub name: String,
    /// Recipe currently being edited.
    pub recipe: Recipe,
    /// Immutable render recipes in completion order.
    pub variants: Vec<Variant>,
}

impl Project {
    /// Build a temporary recipe from selected originals in their project order.
    /// Reuse a verified render's canvas and registration when it covers the selection.
    ///
    /// # Errors
    /// Returns unknown or fewer than two distinct selected originals, or invalid settings.
    pub fn selected_stack(
        &self,
        paths: &[PathBuf],
    ) -> Result<(Recipe, Option<RenderReplay>), String> {
        let selected = paths.iter().collect::<BTreeSet<_>>();
        if selected.len() < 2
            || selected.len() != paths.len()
            || selected
                .iter()
                .any(|path| !self.recipe.frames.iter().any(|frame| &frame.path == *path))
        {
            return Err("Select at least two distinct originals from this project.".into());
        }
        let mut recipe = self.recipe.clone();
        // The reference selector is an ordinal in the full included bracket.
        let reference = match recipe.settings.alignment_reference {
            AlignmentReference::Frame(ordinal) => usize::try_from(ordinal)
                .ok()
                .and_then(|index| index.checked_sub(1))
                .and_then(|index| recipe.included_paths().nth(index))
                .map(Path::to_path_buf),
            _ => None,
        };
        for frame in &mut recipe.frames {
            frame.included = selected.contains(&frame.path);
        }
        if matches!(
            recipe.settings.alignment_reference,
            AlignmentReference::Frame(_)
        ) {
            recipe.settings.alignment_reference = reference
                .as_ref()
                .and_then(|path| recipe.included_paths().position(|entry| entry == path))
                .and_then(|index| u32::try_from(index.checked_add(1)?).ok())
                .map_or(AlignmentReference::Middle, AlignmentReference::Frame);
        }
        recipe.validate_stack()?;
        let replay = self
            .variants
            .iter()
            .rev()
            .find_map(|variant| variant.subset_replay(&recipe));
        Ok((recipe, replay))
    }

    /// Create a draft with no completed variants.
    #[must_use]
    pub fn new(name: impl Into<String>, recipe: Recipe) -> Self {
        Self {
            format: PROJECT_FORMAT.into(),
            name: name.into(),
            recipe,
            variants: Vec::new(),
        }
    }

    /// Find an immutable render by its unique name within this project.
    /// # Errors
    /// Returns an unknown render name.
    pub fn named_variant(&self, name: &str) -> Result<(usize, &Variant), String> {
        self.variants
            .iter()
            .enumerate()
            .find(|(_, variant)| variant.name == name)
            .ok_or_else(|| format!("Saved render {name} was not found."))
    }

    /// Apply a completed render's frame order, exclusions, and processing settings to the draft.
    /// # Errors
    /// Returns an unknown render ordinal.
    pub fn restore_settings(&mut self, index: usize) -> Result<(), String> {
        let variant = self
            .variants
            .get(index)
            .ok_or("The stack result was removed.")?;
        self.recipe.clone_from(&variant.recipe);
        Ok(())
    }

    /// Delete the named render record selected by ordinal.
    /// # Errors
    /// Returns an unknown render ordinal.
    pub fn remove_result(&mut self, index: usize) -> Result<(), String> {
        if self.variants.get(index).is_none() {
            return Err("The stack result was removed.".into());
        }
        let _removed = self.variants.remove(index);
        Ok(())
    }

    /// Record a render without changing the current stack settings.
    /// # Errors
    /// Returns an invalid recipe, variant limit, or name collision.
    pub fn add_variant(
        &mut self,
        name: String,
        recipe: Recipe,
        geometry: Option<Geometry>,
    ) -> Result<(), String> {
        name_valid(&name)?;
        recipe.validate_stack()?;
        if let Some(geometry) = &geometry {
            geometry.validate(recipe.included_paths().count())?;
        }
        if self.variants.len() >= MAX_VARIANTS
            || self.variants.iter().any(|variant| variant.name == name)
        {
            return Err("Choose a unique render name or remove an older variant.".into());
        }
        self.variants.push(Variant {
            name,
            recipe,
            geometry,
            backing: None,
        });
        Ok(())
    }

    /// Name a new result by its completion time in UTC.
    #[must_use]
    pub fn next_render_name(&self) -> String {
        let elapsed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let stamp = render_timestamp(elapsed.as_secs(), elapsed.subsec_millis());
        if self.variants.iter().all(|variant| variant.name != stamp) {
            return stamp;
        }
        (2..=MAX_VARIANTS)
            .map(|index| format!("{stamp} ({index})"))
            .find(|name| self.variants.iter().all(|variant| variant.name != *name))
            .unwrap_or(stamp)
    }

    /// Produce the standalone, versioned recipe document.
    /// # Errors
    /// Returns an invalid project or exceeded metadata budget.
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        self.validate()?;
        encode(self)
    }

    /// Read a project draft or saved set of renders.
    /// # Errors
    /// Returns an invalid, unsupported or oversized workfile.
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        let project: Self = decode(bytes)
            .or_else(|error| legacy::import(bytes).ok_or(error))
            .map_err(|error| project_error(bytes, error))?;
        project
            .validate()
            .map_err(|error| project_error(bytes, error))?;
        Ok(project)
    }

    /// Verify every immutable recipe and unique variant name.
    /// # Errors
    /// Returns malformed project or render data.
    fn validate(&self) -> Result<(), String> {
        if self.format != PROJECT_FORMAT || self.variants.len() > MAX_VARIANTS {
            return Err("Unsupported stack project format or too many variants.".into());
        }
        name_valid(&self.name)?;
        self.recipe.validate()?;
        let mut names = BTreeSet::new();
        for variant in &self.variants {
            name_valid(&variant.name)?;
            variant.recipe.validate_stack()?;
            if let Some(geometry) = &variant.geometry {
                geometry.validate(variant.recipe.included_paths().count())?;
            }
            if !names.insert(&variant.name) {
                return Err("The stack project has two renders with the same name.".into());
            }
            if variant.backing.as_ref().is_some_and(|key| {
                key.is_empty()
                    || key.len() > 120
                    || !key
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            }) {
                return Err("The project contains an invalid result backing identifier.".into());
            }
        }
        Ok(())
    }
}

/// Why a recognized folder could not become a stack.
#[derive(Debug, PartialEq, Eq)]
pub struct SkippedBracket {
    /// The actual folder that was considered for import.
    pub folder: PathBuf,
    /// A human-readable import diagnostic.
    pub reason: String,
}

/// Projects and explanations from one explicit folder selection.
#[derive(Debug, Default)]
pub struct BracketImport {
    /// Brackets in deterministic containing-directory order.
    pub projects: Vec<Project>,
    /// Folders with too few or too many supported originals.
    pub skipped: Vec<SkippedBracket>,
}

/// Group by the containing folder and return all usable brackets.
/// Paths are ordered by the shared capture-order algorithm within each folder.
#[must_use]
pub fn group_brackets(paths: impl IntoIterator<Item = PathBuf>) -> Vec<Project> {
    review_brackets(paths, []).projects
}

/// Use listed leaf folders to explain empty imports when the file picker exposes them.
#[must_use]
pub fn review_brackets(
    paths: impl IntoIterator<Item = PathBuf>,
    leaves: impl IntoIterator<Item = PathBuf>,
) -> BracketImport {
    let mut groups: BTreeMap<PathBuf, BTreeSet<PathBuf>> = leaves
        .into_iter()
        .map(|folder| (folder, BTreeSet::new()))
        .collect();
    for path in paths {
        if let Some(parent) = path.parent() {
            let _inserted = groups.entry(parent.to_path_buf()).or_default().insert(path);
        }
    }
    let mut report = BracketImport::default();
    for (folder, frames) in groups {
        let name = folder
            .file_name()
            .map_or_else(|| "Stack".into(), |name| name.to_string_lossy());
        let mut paths: Vec<_> = frames.into_iter().collect();
        order_source_paths(&mut paths);
        let recipe = Recipe::new(paths, JobSettings::default());
        if recipe.validate_stack().is_ok() {
            report.projects.push(Project::new(name, recipe));
        } else {
            let reason = match recipe.frames.len() {
                0 => "No supported source images.".into(),
                1 => "Only one source image. A stack needs at least two.".into(),
                count => format!("{count} source images exceed the stack limit."),
            };
            report.skipped.push(SkippedBracket { folder, reason });
        }
    }
    report
}

/// Check identifiers before presenting or persisting them.
/// # Errors
/// Returns a blank or overlong name or embedded control character.
fn name_valid(name: &str) -> Result<(), String> {
    if name.trim().is_empty() || name.len() > 256 || name.chars().any(char::is_control) {
        return Err("Give the project or render a name of up to 256 bytes.".into());
    }
    Ok(())
}

/// Apply the shared size limit to serialized metadata.
/// # Errors
/// Returns JSON serialization failure or over-budget data.
fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>, String> {
    let bytes = serde_json::to_vec(value).map_err(|error| error.to_string())?;
    check_length(bytes.len())?;
    Ok(bytes)
}

/// Apply the shared size limit before deserializing a project.
/// # Errors
/// Returns invalid JSON or over-budget data.
fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    check_length(bytes.len())?;
    serde_json::from_slice(bytes)
        .map_err(|error| format!("Could not read the stack document: {error}"))
}

/// Deny oversized metadata before passing it to a parser or store.
/// # Errors
/// Returns a metadata budget violation.
fn check_length(bytes: usize) -> Result<(), String> {
    if bytes > MAX_DOCUMENT_BYTES {
        return Err("The stack document exceeds its metadata limit.".into());
    }
    Ok(())
}

/// Render a bounded UTC Unix timestamp using the Gregorian calendar.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "The year-9999 clamp and fixed positive divisors bound every calendar intermediate"
)]
fn render_timestamp(seconds: u64, millis: u32) -> String {
    let seconds = seconds.min(253_402_300_799);
    let days = seconds / 86_400 + 719_468;
    // Gregorian 400-year eras beginning in March, with February at the end.
    let era = days / 146_097;
    let day_of_era = days % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let march_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * march_month + 2) / 5 + 1;
    let month = (march_month + 2) % 12 + 1;
    let year = year + u64::from(month <= 2);
    let hour = seconds / 3_600 % 24;
    let minute = seconds / 60 % 60;
    let second = seconds % 60;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}.{millis:03} UTC")
}
