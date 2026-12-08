//! Browser worker bindings for Pancake's local stacking engine.

#[cfg(target_family = "wasm")]
mod worker;

#[cfg(target_family = "wasm")]
pub use worker::{app_version, preview_alignment_file, preview_file, source_order};
