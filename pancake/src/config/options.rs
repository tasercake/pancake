//! Shared names, defaults, and ranges for stack options.

use super::{
    AlignmentMode, AlignmentReference, BitDepth, DevicePreference, MAX_INPUT_COUNT, Method,
};

/// A named setting value used by the engine, workspace, and command line.
#[derive(Clone, Copy, Debug)]
pub struct Choice<T> {
    /// Serialized identifier and command-line value.
    pub id: &'static str,
    /// Name shown beside the option in documentation and controls.
    pub label: &'static str,
    /// Engine representation.
    pub value: T,
}

/// Return identifiers without creating separate lists for command parsers.
pub fn ids<T>(options: &[Choice<T>]) -> impl Iterator<Item = &'static str> + '_ {
    options.iter().map(|option| option.id)
}

/// Construct a metadata entry for an enumeration.
const fn choice<T>(id: &'static str, label: &'static str, value: T) -> Choice<T> {
    Choice { id, label, value }
}

impl Method {
    /// Selectable stack methods in workspace order.
    pub const CHOICES: [Choice<Self>; 2] = [
        choice("parfait", "Parfait", Self::Parfait),
        choice("exposure_fusion", "Exposure fusion", Self::ExposureFusion),
    ];
}

impl AlignmentMode {
    /// Registration models in workspace order.
    pub const CHOICES: [Choice<Self>; 8] = [
        choice("off", "Off", Self::Off),
        choice("translation", "Translation", Self::Translation),
        choice("euclidean", "Euclidean", Self::Euclidean),
        choice("similarity", "Similarity", Self::Similarity),
        choice("affine", "Affine", Self::Affine),
        choice("breathing", "Breathing", Self::Breathing),
        choice("perspective", "Perspective", Self::Perspective),
        choice("auto", "Auto", Self::Auto),
    ];
}

impl AlignmentReference {
    /// Available registration anchors.
    pub const CHOICES: [Choice<Self>; 4] = [
        choice("first", "First", Self::First),
        choice("middle", "Middle", Self::Middle),
        choice("previous", "Previous", Self::Previous),
        choice("auto", "Auto", Self::Auto),
    ];
}

impl DevicePreference {
    /// Runtime selection policies.
    pub const CHOICES: [Choice<Self>; 3] = [
        choice("auto", "Automatic", Self::Auto),
        choice("cpu", "CPU", Self::Cpu),
        choice("gpu", "GPU", Self::Gpu),
    ];
}

impl super::ReviewPolicy {
    /// Delivery policies shared by the graphical workspace and CLI.
    pub const CHOICES: [Choice<Self>; 2] = [
        choice("require-review", "Require review", Self::RequireReview),
        choice("allow-warnings", "Allow warnings", Self::AllowWarnings),
    ];
}

impl BitDepth {
    /// Supported integer precisions.
    pub const CHOICES: [Choice<Self>; 2] = [
        choice("8", "8-bit", Self::Eight),
        choice("16", "16-bit", Self::Sixteen),
    ];
}

/// Find a named value without imposing display order on the enum itself.
pub(super) fn parse<T: Copy>(options: &[Choice<T>], value: &str) -> Option<T> {
    options
        .iter()
        .find(|option| option.id == value)
        .map(|option| option.value)
}

/// Information used to validate an integer option and describe it to a user.
#[derive(Clone, Copy, Debug)]
pub struct IntegerOption {
    /// Persistent name of the setting.
    pub id: &'static str,
    /// Label used in the workspace.
    pub label: &'static str,
    /// Description and units.
    pub help: &'static str,
    /// Value used by a new job.
    pub default: u32,
    /// Smallest active value.
    pub minimum: u32,
    /// Largest active value.
    pub maximum: u32,
    /// Value suggested when an initially disabled option is enabled in the workspace.
    pub enabled_default: Option<u32>,
    /// Method that displays this option in the inspector, when applicable.
    pub inspector: Option<Method>,
}

impl IntegerOption {
    /// Validate an explicitly active input.
    #[must_use]
    pub const fn accepts_active(self, value: u32) -> bool {
        value >= self.minimum && value <= self.maximum
    }

    /// Validate the job value, including the disabled value when supported.
    #[must_use]
    pub const fn accepts(self, value: u32) -> bool {
        self.accepts_active(value) || (self.enabled_default.is_some() && value == self.default)
    }

    /// Render help using the same numeric limits as validation.
    #[must_use]
    pub fn description(self) -> String {
        let disabled = self.enabled_default.map_or_else(String::new, |value| {
            format!(
                " {} disables the option. Suggested when enabled: {value}.",
                self.default
            )
        });
        format!(
            "{} Range: {}–{}. Default: {}.{disabled}",
            self.help, self.minimum, self.maximum, self.default
        )
    }
}

/// Spatial support for Parfait's focus measure.
pub const KERNEL_SIZE: IntegerOption = IntegerOption {
    id: "kernel_size",
    label: "Kernel size",
    help: "Focus measurement window diameter in pixels.",
    default: 3,
    minimum: 1,
    maximum: 63,
    enabled_default: None,
    inspector: Some(Method::Parfait),
};

/// Exposure fusion pyramid depth.
pub const PYRAMID_LEVELS: IntegerOption = IntegerOption {
    id: "pyramid_levels",
    label: "Pyramid levels",
    help: "Number of exposure fusion pyramid levels.",
    default: 4,
    minimum: 1,
    maximum: u32::BITS,
    enabled_default: None,
    inspector: Some(Method::ExposureFusion),
};

/// Registration downsampling.
pub const SCALE_FACTOR: IntegerOption = IntegerOption {
    id: "scale_factor",
    label: "Registration scale",
    help: "Registration downsampling factor.",
    default: 6,
    minimum: 1,
    maximum: 128,
    enabled_default: None,
    inspector: None,
};

/// Optional Parfait slab size.
pub const SLAB_SIZE: IntegerOption = IntegerOption {
    id: "slab_size",
    label: "Frames per slab",
    help: "Number of input frames in one Parfait slab.",
    default: 0,
    minimum: 2,
    maximum: MAX_INPUT_COUNT,
    enabled_default: Some(40),
    inspector: Some(Method::Parfait),
};

/// Overlap between adjoining Parfait slabs.
pub const SLAB_OVERLAP: IntegerOption = IntegerOption {
    id: "slab_overlap",
    label: "Overlap (frames)",
    help: "Shared frames in adjacent Parfait slabs.",
    default: 0,
    minimum: 0,
    maximum: MAX_INPUT_COUNT.saturating_sub(1),
    enabled_default: None,
    inspector: Some(Method::Parfait),
};

/// JPEG encoder quality.
pub const QUALITY: IntegerOption = IntegerOption {
    id: "quality",
    label: "JPEG quality",
    help: "JPEG quality as a percentage.",
    default: u32::from_le_bytes([DEFAULT_QUALITY, 0, 0, 0]),
    minimum: 1,
    maximum: 100,
    enabled_default: None,
    inspector: None,
};

/// Default quality in the encoder's integer representation.
pub const DEFAULT_QUALITY: u8 = 95;

/// Integer fields currently presented in the shared stack inspector.
pub const INSPECTOR_INTEGERS: [IntegerOption; 4] =
    [KERNEL_SIZE, PYRAMID_LEVELS, SLAB_SIZE, SLAB_OVERLAP];
