//! The same Slint workspace and presentation bindings for desktop and browser.

use std::error::Error;
use std::path::PathBuf;

use slint_interpreter::{Compiler, ComponentDefinition, ComponentInstance};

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

/// Repository-owned declarative presentation.
const WINDOW: &str = include_str!("workspace.slint");

/// Compile the bundled workspace and resolve its exported component.
/// # Errors
/// Returns diagnostics for invalid embedded metadata or Slint source.
#[expect(
    clippy::future_not_send,
    reason = "Slint constructs the component on its UI event thread"
)]
pub async fn compile() -> Result<ComponentDefinition, String> {
    let mut compiler = Compiler::default();
    compiler.set_style("fluent".into());
    compiler.set_edition((1, 19));
    let source = contract::load()
        .map_err(ToString::to_string)?
        .slint(WINDOW)
        .map_err(|error| error.to_string())?;
    let built = compiler
        .build_from_source(source, PathBuf::from("builtin:/pancake/workspace.slint"))
        .await;
    built.component("Workspace").ok_or_else(|| {
        built
            .diagnostics()
            .map(|diagnostic| diagnostic.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    })
}

/// Create the shared view and install the workspace rule callbacks.
/// # Errors
/// Returns a compiler, renderer, or callback binding error.
#[expect(
    clippy::future_not_send,
    reason = "A Slint window belongs to its UI event thread"
)]
pub async fn create() -> Result<ComponentInstance, Box<dyn Error>> {
    let view = compile().await?.create()?;
    view_policy::connect(&view)?;
    delivery::connect(&view)?;
    shortcuts::connect(&view)?;
    Ok(view)
}
