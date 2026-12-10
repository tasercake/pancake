//! Read older standalone settings files through the ordinary project loader.

use std::path::{Path, PathBuf};

use serde::{Deserialize, de::IgnoredAny};

use super::{Project, Recipe, name_valid};
use crate::config::JobSettings;

/// The byte limit enforced when these files were written.
const MAX_SETTINGS_BYTES: usize = 512 * 1024;

/// Former settings file. Output paths have no authority in an opened project.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacySettings {
    /// Version of the old contract.
    version: u8,
    /// Relative originals in explicit processing order.
    inputs: Vec<String>,
    /// Saved numerical choices.
    settings: JobSettings,
    /// Previously requested image outputs.
    #[serde(default, rename = "outputs")]
    _outputs: IgnoredAny,
    /// Previously requested edit-file output.
    #[serde(default, rename = "project")]
    _project: IgnoredAny,
}

/// Migrate supported settings without resolving or writing any file paths.
pub(super) fn import(bytes: &[u8]) -> Option<Project> {
    if bytes.len() > MAX_SETTINGS_BYTES {
        return None;
    }
    let saved: LegacySettings = serde_json::from_slice(bytes).ok()?;
    if saved.version != 1 || !saved.inputs.iter().all(|name| relative_name(name)) {
        return None;
    }
    let recipe = Recipe::new(saved.inputs.into_iter().map(PathBuf::from), saved.settings);
    recipe.validate_stack().ok()?;
    let title = recipe
        .included_paths()
        .next()
        .and_then(Path::file_stem)
        .and_then(std::ffi::OsStr::to_str)
        .filter(|title| name_valid(title).is_ok())
        .unwrap_or("Imported project")
        .to_owned();
    Some(Project::new(title, recipe))
}

/// Preserve the old cross-platform restrictions on relative originals.
fn relative_name(name: &str) -> bool {
    !name.contains(['\\', ':', '\0'])
        && name.split('/').all(|part| !matches!(part, "" | "." | ".."))
}
