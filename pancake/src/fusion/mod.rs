//! Bounded focus fusion and RGB resampling on interchangeable `CubeCL` devices.

/// Shared multiscale focus and exposure methods.
pub mod advanced;

mod buffers;
mod focus;
pub(crate) mod preview;
mod resize;
mod tensor;

pub use focus::sharpness_async;
pub use focus::{FocusAccumulator, FocusMethod, sharpness};
pub use resize::resize;
pub use resize::resize_async;

/// The evidence needed from one pass of the focus accumulator.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FocusTracking {
    /// Run only the image computation.
    Off,
    /// Retain the ordinary source map for a direct stack or a Depth map slab.
    Source,
    /// Record Parfait's unquantized winners and weights for shared originals.
    SlabSources,
    /// Read the focus score or blend weight of each incoming rendered slab.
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
