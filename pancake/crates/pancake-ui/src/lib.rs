//! Workspace behavior shared by Slint and the browser's main thread.

mod appearance;
mod selection;
mod viewer;
mod workflow;

#[cfg(test)]
mod tests;

pub use appearance::{Accent, contrast};
#[cfg(target_family = "wasm")]
pub use appearance::{accent, accent_colors};
#[cfg(target_family = "wasm")]
pub use selection::thumbnail_band_web;
pub use selection::{
    SourceSelection, THUMBNAIL_GROUP, follow_start, neighboring_sources, source_step,
    thumbnail_band,
};
pub use viewer::{covers_viewport, fit_scale, live_preview_ready};
pub use workflow::{
    Actions, LiveAction, LiveMode, actions, confirmation, elapsed_label, integer, live_action,
    sponsor_next,
};

#[cfg(target_family = "wasm")]
pub use workflow::live_action_web;
