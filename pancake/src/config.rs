//! Shared stack settings and validated immutable job requests.

use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

mod order;
mod paths;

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
        match value {
            "parfait" => Ok(Self::Parfait),
            "exposure_fusion" => Ok(Self::ExposureFusion),
            _ => Err("expected parfait or exposure_fusion"),
        }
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
}

impl FromStr for AlignmentMode {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "off" => Ok(Self::Off),
            "translation" => Ok(Self::Translation),
            "euclidean" => Ok(Self::Euclidean),
            "similarity" => Ok(Self::Similarity),
            "affine" => Ok(Self::Affine),
            "breathing" => Ok(Self::Breathing),
            _ => Err("expected off, translation, euclidean, similarity, affine, or breathing"),
        }
    }
}

/// Frame used when estimating registration transforms.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AlignmentReference {
    /// Register each frame to the first source.
    #[default]
    First,
    /// Register each frame to the middle source.
    Middle,
    /// Register against the previous frame and compose the results.
    Previous,
    /// Fixed one-based frame number in the submitted bracket.
    Frame(u32),
}

impl FromStr for AlignmentReference {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "first" => Ok(Self::First),
            "middle" => Ok(Self::Middle),
            "previous" => Ok(Self::Previous),
            _ => value
                .parse::<u32>()
                .ok()
                .filter(|frame| *frame > 0)
                .map(Self::Frame)
                .ok_or("expected first, middle, previous, or a one-based frame number"),
        }
    }
}

impl std::fmt::Display for AlignmentReference {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::First => formatter.write_str("first"),
            Self::Middle => formatter.write_str("middle"),
            Self::Previous => formatter.write_str("previous"),
            Self::Frame(index) => index.fmt(formatter),
        }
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
        match value {
            "auto" => Ok(Self::Auto),
            "cpu" => Ok(Self::Cpu),
            "gpu" => Ok(Self::Gpu),
            _ => Err("expected auto, cpu, or gpu"),
        }
    }
}

/// Requested integer export precision for formats that support it.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BitDepth {
    /// Eight bits per channel.
    #[default]
    Eight,
    /// Sixteen bits per channel.
    Sixteen,
}

impl FromStr for BitDepth {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "8" => Ok(Self::Eight),
            "16" => Ok(Self::Sixteen),
            _ => Err("expected 8 or 16"),
        }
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
            check_frames: false,
            review_frame: None,
            kernel_size: 3,
            pyramid_levels: 4,
            scale_factor: 6,
            max_scale_step: 0.05,
            max_precision: false,
            slab_size: 0,
            slab_overlap: 0,
            auto: false,
            auto_crop: false,
            quality: 95,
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
        for (flag, value, max) in [
            ("--kernel-size", self.kernel_size, 63),
            ("--pyramid-levels", self.pyramid_levels, u32::BITS),
            ("--scale-factor", self.scale_factor, 128),
            ("--quality", u32::from(self.quality), 100),
        ] {
            if !(1..=max).contains(&value) {
                return Err(format!("{flag} must be between 1 and {max}; got {value}"));
            }
        }
        // Both comparisons reject NaN as well as signed and unsigned infinities.
        if !(self.max_scale_step > 0.0 && self.max_scale_step < 1.0) {
            return Err(format!(
                "--max-scale-step must be greater than 0 and less than 1; got {}",
                self.max_scale_step
            ));
        }
        if self.slab_size == 1 || self.slab_size > MAX_INPUT_COUNT {
            return Err(format!(
                "--slab-size must be 0 or between 2 and {}; got {}",
                MAX_INPUT_COUNT, self.slab_size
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
