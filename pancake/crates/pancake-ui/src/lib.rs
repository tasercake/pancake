//! Workspace behavior shared by Slint and the browser's main thread.

mod appearance;
mod selection;
mod viewer;
mod workflow;

#[cfg(test)]
mod tests;

pub use appearance::{Accent, contrast};
pub use selection::{
    SourceSelection, THUMBNAIL_GROUP, follow_start, move_sources, neighboring_sources, source_step,
    thumbnail_band,
};
pub use viewer::{covers_viewport, fit_scale, live_preview_ready};
pub use workflow::{
    Actions, LiveAction, LiveMode, actions, confirmation, elapsed_label, integer, live_action,
    sponsor_next,
};
