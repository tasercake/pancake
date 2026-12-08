//! Shared stack settings and validated immutable job requests.

use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

pub mod options;
mod order;
mod paths;
pub mod recipe;

pub use order::{order_source_paths, order_sources};

/// Maximum unique source frames in one stack.
pub(crate) const MAX_INPUT_COUNT: u32 = 4096;

#[cfg(test)]
mod tests;

/// The algorithm that combines an ordered series of input frames.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    /// Coherent focus evidence with whole-pixel RGB composition.
    #[default]
    Parfait,
    /// Exposure fusion of a bracketed sequence.
    ExposureFusion,
}

impl Method {
    /// Whether this algorithm can retain per-pixel original-frame attribution.
    ///
    /// Retention also depends on the job's inspection option and resource budget.
    #[must_use]
    pub const fn supports_source_attribution(self) -> bool {
        matches!(self, Self::Parfait)
    }
}

impl FromStr for Method {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        options::parse(&Self::CHOICES, value).ok_or("expected parfait or exposure_fusion")
    }
}

/// Registration model selected by the user.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AlignmentMode {
    /// Leave frames unregistered.
    #[default]
    Off,
    /// Register translation along both axes.
    Translation,
    /// Register translation and rotation.
    Euclidean,
    /// Register similarity transforms, including uniform scale.
    Similarity,
    /// Register general affine transforms.
    Affine,
    /// Register focus breathing between adjacent frames.
    Breathing,
    /// Register a plane with perspective change when enough features agree.
    Perspective,
    /// Select a supported geometric model from independent evidence.
    Auto,
}

impl FromStr for AlignmentMode {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        options::parse(&Self::CHOICES, value)
            .ok_or("expected off, translation, euclidean, similarity, affine, breathing, perspective, or auto")
    }
}

/// Frame used when estimating registration transforms.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(try_from = "StoredReference", into = "String")]
pub enum AlignmentReference {
    /// Register each frame to the first source.
    #[default]
    First,
    /// Register each frame to the middle source.
    Middle,
    /// Register against the previous frame and compose the results.
    Previous,
    /// Choose a fixed reference with shared detail in the bracket.
    Auto,
    /// Fixed one-based frame number in the submitted bracket.
    Frame(u32),
}

/// Accept the original stack project enum representation and the portable string.
#[derive(Deserialize)]
#[serde(untagged)]
enum StoredReference {
    /// Named or numbered anchor.
    Name(String),
    /// Frame anchor in an earlier stack project.
    Frame {
        /// One-based frame ordinal.
        frame: u32,
    },
}

impl TryFrom<StoredReference> for AlignmentReference {
    type Error = &'static str;

    fn try_from(value: StoredReference) -> Result<Self, Self::Error> {
        match value {
            StoredReference::Name(name) => name.parse(),
            StoredReference::Frame { frame } if frame > 0 => Ok(Self::Frame(frame)),
            StoredReference::Frame { .. } => Err("expected a one-based frame number"),
        }
    }
}

impl From<AlignmentReference> for String {
    fn from(value: AlignmentReference) -> Self {
        value.to_string()
    }
}

impl FromStr for AlignmentReference {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        options::parse(&Self::CHOICES, value)
            .or_else(|| {
                value
                    .parse::<u32>()
                    .ok()
                    .filter(|frame| *frame > 0)
                    .map(Self::Frame)
            })
            .ok_or("expected first, middle, previous, auto, or a one-based frame number")
    }
}

impl std::fmt::Display for AlignmentReference {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Self::Frame(index) = self {
            return index.fmt(formatter);
        }
        Self::CHOICES
            .iter()
            .find(|choice| choice.value == *self)
            .map_or(Err(std::fmt::Error), |choice| {
                formatter.write_str(choice.id)
            })
    }
}

/// Requested backend class, before runtime discovery.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DevicePreference {
    /// Choose a qualified device within the resource budget.
    #[default]
    Auto,
    /// Run without GPU compute.
    Cpu,
    /// Request GPU compute.
    Gpu,
}

impl FromStr for DevicePreference {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        options::parse(&Self::CHOICES, value).ok_or("expected auto, cpu, or gpu")
    }
}

/// Requested integer export precision for formats that support it.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub enum BitDepth {
    /// Eight bits per channel.
    #[default]
    #[serde(rename = "8", alias = "eight")]
    Eight,
    /// Sixteen bits per channel.
    #[serde(rename = "16", alias = "sixteen")]
    Sixteen,
}

impl FromStr for BitDepth {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        options::parse(&Self::CHOICES, value).ok_or("expected 8 or 16")
    }
}

/// Editable stack settings. Validate once before submitting a processing job.
///
/// Image and working-memory limits are applied separately when dimensions and
/// backend resources become known.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "Each boolean is an independent option shared by the two frontends"
)]
pub struct JobSettings {
    /// Resolve the ordered inputs with this stacking algorithm.
    pub method: Method,
    /// Geometric model used for registration.
    pub alignment: AlignmentMode,
    /// Reference frame selection.
    pub alignment_reference: AlignmentReference,
    /// Left, top, right and bottom of the alignment region in percent of the canvas.
    pub alignment_region: Option<[u8; 4]>,
    /// Source reconstruction rule saved with the recipe.
    #[serde(default)]
    pub alignment_resampling: crate::registration::Resampling,
    /// Complete a bracket and alignment review without running fusion or publishing an image.
    pub check_frames: bool,
    /// Optional zero-based frame to show in the before and after review.
    pub review_frame: Option<u32>,
    /// Focus measurement window diameter in pixels.
    pub kernel_size: u32,
    /// Number of pyramid levels requested for exposure fusion.
    pub pyramid_levels: u32,
    /// Registration downsampling factor.
    pub scale_factor: u32,
    /// Maximum positive fractional scale change between frames.
    pub max_scale_step: f32,
    /// Request high-precision registration.
    pub max_precision: bool,
    /// Frames per slab, or zero for whole-stack processing.
    pub slab_size: u32,
    /// Shared frames in consecutive slabs.
    pub slab_overlap: u32,
    /// Select focus and pyramid settings using input dimensions.
    pub auto: bool,
    /// Crop to the registered stack's usable area.
    pub auto_crop: bool,
    /// Lossy output quality, as a percentage.
    pub quality: u8,
    /// Report output sharpness after completion.
    pub quality_report: bool,
    /// Integer export quantization.
    pub bit_depth: BitDepth,
    /// Backend preference for numerical processing.
    pub device: DevicePreference,
    /// Optional identifier of a particular GPU.
    pub gpu_id: Option<usize>,
}

impl Default for JobSettings {
    fn default() -> Self {
        Self {
            method: Method::default(),
            alignment: AlignmentMode::default(),
            alignment_reference: AlignmentReference::default(),
            alignment_region: None,
            alignment_resampling: crate::registration::Resampling::Cubic,
            check_frames: false,
            review_frame: None,
            kernel_size: options::KERNEL_SIZE.default,
            pyramid_levels: options::PYRAMID_LEVELS.default,
            scale_factor: options::SCALE_FACTOR.default,
            max_scale_step: 0.05,
            max_precision: false,
            slab_size: options::SLAB_SIZE.default,
            slab_overlap: options::SLAB_OVERLAP.default,
            auto: false,
            auto_crop: false,
            quality: options::DEFAULT_QUALITY,
            quality_report: false,
            bit_depth: BitDepth::default(),
            device: DevicePreference::default(),
            gpu_id: None,
        }
    }
}

impl JobSettings {
    /// Verify processing and export settings before opening any files.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic naming the invalid option and its current value.
    pub fn validate(&self) -> Result<(), String> {
        if let Some([left, top, right, bottom]) = self.alignment_region
            && (left >= right || top >= bottom || right > 100 || bottom > 100)
        {
            return Err("Alignment region must be left,top,right,bottom in 0–100 percent with positive area.".into());
        }
        for (option, value) in [
            (options::KERNEL_SIZE, self.kernel_size),
            (options::PYRAMID_LEVELS, self.pyramid_levels),
            (options::SCALE_FACTOR, self.scale_factor),
            (options::SLAB_SIZE, self.slab_size),
            (options::SLAB_OVERLAP, self.slab_overlap),
            (options::QUALITY, u32::from(self.quality)),
        ] {
            if !option.accepts(value) {
                return Err(format!(
                    "--{}: {} Got {value}.",
                    option.id.replace('_', "-"),
                    option.description()
                ));
            }
        }
        // Both comparisons reject NaN as well as signed and unsigned infinities.
        if !(self.max_scale_step > 0.0 && self.max_scale_step < 1.0) {
            return Err(format!(
                "--max-scale-step must be greater than 0 and less than 1; got {}",
                self.max_scale_step
            ));
        }
        if self.slab_overlap > 0 && self.slab_overlap >= self.slab_size {
            return Err(format!(
                "--slab-overlap {} must be smaller than --slab-size {}",
                self.slab_overlap, self.slab_size
            ));
        }
        if self.device == DevicePreference::Cpu && self.gpu_id.is_some() {
            return Err("--gpu-id conflicts with CPU device selection".into());
        }
        Ok(())
    }
}

/// Read the selected portion of a bracket as four inclusive edge percentages.
/// # Errors
/// Returns a malformed or reversed area.
pub fn parse_alignment_region(input: &str) -> Result<Option<[u8; 4]>, String> {
    if input.trim().is_empty() {
        return Ok(None);
    }
    let edges = input
        .split(',')
        .map(|edge| edge.trim().parse::<u8>())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "Enter alignment bounds as left, top, right, bottom percentages.")?;
    let [left, top, right, bottom] =
        <[u8; 4]>::try_from(edges).map_err(|_| "Enter four alignment bounds.")?;
    if left >= right || top >= bottom || right > 100 || bottom > 100 {
        return Err("The alignment bounds must describe a nonempty area from 0 to 100.".into());
    }
    Ok(Some([left, top, right, bottom]))
}

/// Immutable request with validated settings and ordered unique input paths.
#[derive(Debug)]
pub struct JobConfig {
    /// Canonical paths in processing order.
    inputs: Vec<PathBuf>,
    /// Optional destination for an immediate export.
    output: Option<PathBuf>,
    /// Whether atomic publication may replace an existing file.
    replace_output: bool,
    /// Validated processing and export settings.
    settings: JobSettings,
}

impl JobConfig {
    /// Reopen completed-result metadata even when the originals are offline.
    ///
    /// Only the cache reader uses this to restore an immutable result. Requests
    /// submitted to the engine still resolve and validate their input paths.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) const fn restored(inputs: Vec<PathBuf>, settings: JobSettings) -> Self {
        Self {
            inputs,
            output: None,
            replace_output: false,
            settings,
        }
    }

    /// Validate options and resolve literal paths and glob inputs.
    ///
    /// A missing output destination requests an in-memory result.
    ///
    /// # Errors
    ///
    /// Returns invalid settings, unresolved paths, input count violations or
    /// an error when the output destination addresses an input file.
    pub fn new(
        input_patterns: &[PathBuf],
        output: Option<PathBuf>,
        settings: JobSettings,
    ) -> Result<Self, String> {
        settings.validate()?;
        let inputs = paths::resolve(input_patterns)?;
        Self::from_inputs(inputs, output, settings)
    }

    /// Validate a user-ordered list of literal input paths.
    ///
    /// # Errors
    /// Returns an invalid source, repeated path, or incompatible output or setting.
    pub fn ordered(
        paths: &[PathBuf],
        output: Option<PathBuf>,
        settings: JobSettings,
    ) -> Result<Self, String> {
        settings.validate()?;
        Self::from_inputs(paths::ordered(paths)?, output, settings)
    }

    /// Apply the shared validation for an already resolved bracket.
    /// # Errors
    /// Returns an output alias or a request to deliver a frame review.
    fn from_inputs(
        inputs: Vec<PathBuf>,
        output: Option<PathBuf>,
        settings: JobSettings,
    ) -> Result<Self, String> {
        if settings.check_frames && output.is_some() {
            return Err("Frame review cannot publish a fused image.".into());
        }
        if let Some(destination) = &output
            && let Ok(destination) = destination.canonicalize()
            && inputs.contains(&destination)
        {
            return Err(format!("output {} is also an input", destination.display()));
        }
        Ok(Self {
            inputs,
            output,
            replace_output: true,
            settings,
        })
    }

    /// Set the replacement policy for an immediate export.
    #[must_use]
    pub const fn with_output_replacement(mut self, replace_output: bool) -> Self {
        self.replace_output = replace_output;
        self
    }

    /// Whether publication may replace an existing output.
    #[must_use]
    pub const fn replaces_output(&self) -> bool {
        self.replace_output
    }

    /// Canonical paths of the unique inputs in processing order.
    #[must_use]
    pub fn inputs(&self) -> &[PathBuf] {
        &self.inputs
    }

    /// The export destination, if supplied.
    #[must_use]
    pub fn output(&self) -> Option<&Path> {
        self.output.as_deref()
    }

    /// The validated stack settings.
    #[must_use]
    pub const fn settings(&self) -> &JobSettings {
        &self.settings
    }
}
