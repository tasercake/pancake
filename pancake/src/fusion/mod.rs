//! Bounded focus stacking, exposure fusion, and RGB resampling on `CubeCL` devices.

/// Multiscale fusion for exposure brackets.
pub mod exposure;

mod buffers;
mod focus;
mod plan;
pub(crate) mod preview;
mod resize;
mod tensor;

pub use focus::sharpness_async;
pub use focus::{ParfaitAccumulator, sharpness};
pub use plan::{AutomaticParameters, automatic_parameters, slab_ranges};
pub use resize::resize;
pub use resize::resize_async;

/// The evidence needed from one pass of the focus accumulator.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FocusTracking {
    /// Run only the image computation.
    Off,
    /// Retain the source map for a direct stack.
    Source,
    /// Record Parfait's unquantized winners and weights for shared originals.
    SlabSources,
    /// Read the blend weight of each incoming rendered slab.
    SlabMerge,
}

impl FocusTracking {
    /// Whether the kernels record a winning input index at each pixel.
    const fn tracks_sources(self) -> bool {
        matches!(self, Self::Source | Self::SlabSources)
    }

    /// Whether the Parfait kernel has a separate plane for the incoming input weight.
    const fn captures_weights(self) -> bool {
        matches!(self, Self::SlabSources | Self::SlabMerge)
    }
}
