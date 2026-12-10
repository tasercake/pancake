//! The same Slint workspace and presentation bindings for desktop and browser.

use i_slint_core::InternalToken;
use slint_interpreter::{CompilationResult, ComponentDefinition, ComponentInstance};
use std::error::Error;

pub mod alignment_review;

pub mod branding;
pub mod contract;
pub mod delivery;
pub mod live;
pub mod presentation;
pub mod projects;
pub mod proof;
pub mod quality_review;
pub mod retouch;
pub mod selection;
pub mod shortcuts;
pub mod view_policy;

#[cfg(target_family = "wasm")]
mod browser;
#[cfg(target_family = "wasm")]
pub use browser::{BrowserView, sponsor_completion};

/// Load the Slint layout compiled by this package's build script.
/// # Errors
/// Returns a decoding failure or a missing exported window.
pub fn compiled_workspace() -> Result<ComponentDefinition, String> {
    /// Slint's build-time format is tied to the exact interpreter version.
    #[expect(
        clippy::large_include_file,
        reason = "embed the compiled layout for both hosts"
    )]
    const LAYOUT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/workspace.slint.bin"));
    let layout = i_slint_compiler::llr::serialize::from_bytes(LAYOUT)
        .map_err(|error| format!("Could not load the compiled Slint workspace: {error}"))?;
    CompilationResult::from_compilation_unit(layout, [], InternalToken)
        .component("Workspace")
        .ok_or_else(|| "The compiled Slint workspace is missing its window.".into())
}

/// Create the shared view and install the workspace rule callbacks.
/// # Errors
/// Returns invalid layout, renderer, contract, or callback bindings.
pub fn create() -> Result<ComponentInstance, Box<dyn Error>> {
    let view = compiled_workspace()?.create()?;
    contract::load()?.configure(&view)?;
    view_policy::connect(&view)?;
    delivery::connect(&view)?;
    shortcuts::connect(&view)?;
    Ok(view)
}
