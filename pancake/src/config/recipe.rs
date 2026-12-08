//! Portable recipes shared by the workspace and the command line.

use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::result_export::Artifact;

use super::{JobSettings, MAX_INPUT_COUNT};

/// Bound both file reads and serialization of one stack recipe.
pub const MAX_BYTES: usize = 512 * 1024;

/// One requested output relative to the recipe directory.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RecipeOutput {
    /// Relative filename including any subdirectory.
    pub path: String,
    /// Exact encoder and parameters.
    pub artifact: Artifact,
}

/// Processing intent that can be opened beside the original captures.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StackRecipe {
    /// The version of the on-disk recipe contract.
    version: u8,
    /// Original files in processing order.
    pub inputs: Vec<String>,
    /// Resolved processing options.
    pub settings: JobSettings,
    /// Deliverables a headless invocation writes if requested.
    #[serde(default)]
    pub outputs: Vec<RecipeOutput>,
    /// Optional editable workfile created from the exact finished stack.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

impl StackRecipe {
    /// Capture an ordered relative source set and its effective settings.
    ///
    /// # Errors
    /// Returns an invalid source list, setting, or delivery.
    pub fn new(
        inputs: Vec<String>,
        settings: JobSettings,
        outputs: Vec<RecipeOutput>,
    ) -> Result<Self, String> {
        let recipe = Self {
            version: 1,
            inputs,
            settings,
            outputs,
            project: None,
        };
        recipe.validate()?;
        Ok(recipe)
    }

    /// Decode the same versioned file on each host.
    ///
    /// # Errors
    /// Returns malformed, oversized, or unsupported recipe data.
    pub fn read(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_BYTES {
            return Err("Stack recipe exceeds the size limit.".into());
        }
        let recipe: Self = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
        recipe.validate()?;
        Ok(recipe)
    }

    /// Encode a checked recipe with stable names and readable indentation.
    ///
    /// # Errors
    /// Returns an invalid recipe or serialization error.
    pub fn bytes(&self) -> Result<Vec<u8>, String> {
        self.validate()?;
        let mut bytes = serde_json::to_vec_pretty(self).map_err(|error| error.to_string())?;
        if bytes.len() >= MAX_BYTES {
            return Err("Stack recipe exceeds the size limit.".into());
        }
        bytes.push(b'\n');
        Ok(bytes)
    }

    /// Find the recorded inputs among the originals already granted to a workspace.
    /// # Errors
    /// Returns a missing, ambiguous, or reused original.
    pub fn input_order<'a>(
        &self,
        paths: impl Iterator<Item = &'a Path>,
    ) -> Result<Vec<usize>, String> {
        let paths: Vec<_> = paths.collect();
        let mut used = BTreeSet::new();
        self.inputs
            .iter()
            .map(|name| {
                let mut matches = paths
                    .iter()
                    .enumerate()
                    .filter(|(_, path)| path.ends_with(name));
                let (index, _) = matches
                    .next()
                    .ok_or_else(|| format!("Open {name} before loading this stack recipe."))?;
                if matches.next().is_some() || !used.insert(index) {
                    return Err(format!("More than one original matches {name}."));
                }
                Ok(index)
            })
            .collect()
    }

    /// Read a native recipe with a bound before allocating its payload.
    ///
    /// # Errors
    /// Returns an inaccessible file, invalid content or unsupported version.
    #[cfg(not(target_family = "wasm"))]
    pub fn read_file(path: &Path) -> Result<Self, String> {
        use std::io::Read as _;
        let limit =
            u64::try_from(MAX_BYTES.saturating_add(1)).map_err(|error| error.to_string())?;
        let mut bytes = Vec::new();
        let _read = std::fs::File::open(path)
            .and_then(|file| file.take(limit).read_to_end(&mut bytes))
            .map_err(|error| format!("Cannot read {}: {error}", path.display()))?;
        Self::read(&bytes)
    }

    /// Save a portable recipe through the normal staged publication path.
    ///
    /// # Errors
    /// Returns an invalid recipe, source alias, or unavailable destination.
    #[cfg(not(target_family = "wasm"))]
    pub fn write_file(
        &self,
        path: &Path,
        sources: &[std::path::PathBuf],
    ) -> Result<std::path::PathBuf, String> {
        use std::io::Write as _;
        let bytes = self.bytes()?;
        crate::image_io::PreparedExport::stage(path, sources, None, |file| {
            file.write_all(&bytes).map_err(|error| error.to_string())
        })?
        .publish_no_replace()
    }

    /// Enforce the portable name, processing, and artifact contracts together.
    ///
    /// # Errors
    /// Returns a validation diagnostic before any file operation is started.
    fn validate(&self) -> Result<(), String> {
        if self.version != 1 {
            return Err(format!(
                "Unsupported stack recipe version {}.",
                self.version
            ));
        }
        self.settings.validate()?;
        if self.inputs.len() < 2
            || self.inputs.len()
                > usize::try_from(MAX_INPUT_COUNT).map_err(|error| error.to_string())?
        {
            return Err("The recipe must contain between two and 4096 original frames.".into());
        }
        if self.outputs.len() > 4 {
            return Err("A stack recipe can request up to four outputs.".into());
        }
        let mut used = BTreeSet::new();
        for name in self
            .inputs
            .iter()
            .chain(self.outputs.iter().map(|output| &output.path))
            .chain(self.project.iter())
        {
            check_name(name)?;
            if !used.insert(name) {
                return Err(format!("The stack recipe repeats {name}."));
            }
        }
        for output in &self.outputs {
            output.artifact.validate_path(Path::new(&output.path))?;
            if matches!(output.artifact, Artifact::SourceAttribution)
                && !self.settings.method.supports_source_attribution()
            {
                return Err("Source attribution requires Parfait.".into());
            }
        }
        if let Some(path) = &self.project {
            crate::retouch::delivery::Artifact::Project { portable: false }
                .validate_path(Path::new(path))?;
        }
        Ok(())
    }
}

/// Write a host-relative path in the portable slash-delimited form.
///
/// # Errors
/// Returns an absolute, unrepresentable, or out-of-tree path.
pub fn portable_name(path: &Path) -> Result<String, String> {
    let name = path
        .components()
        .map(|part| match part {
            std::path::Component::Normal(name) => {
                name.to_str().ok_or("Recipe paths must be valid UTF-8.")
            }
            _ => Err("Recipe paths must be relative to the recipe folder."),
        })
        .collect::<Result<Vec<_>, _>>()?
        .join("/");
    check_name(&name)?;
    Ok(name)
}

/// Check the same restrictions even when the current host uses a different path syntax.
///
/// # Errors
/// Rejects path traversal, absolute paths and nonportable separators.
fn check_name(name: &str) -> Result<(), String> {
    if name.contains(['\\', ':', '\0'])
        || name.split('/').any(|part| matches!(part, "" | "." | ".."))
    {
        return Err(format!(
            "Choose a file inside the stack recipe folder: {name}"
        ));
    }
    Ok(())
}
