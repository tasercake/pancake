//! Preflight and publication of optional command-line diagnostic files.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use pancake::config::JobConfig;
use pancake::image_io::ExportFormat;
use pancake::job::StackResult;
use pancake::result_export::{self, Artifact};

/// One diagnostic file with its resolved location and replacement permission.
#[derive(Debug)]
pub(super) struct DiagnosticOutput {
    /// The physical parent and exact filename supplied by the caller.
    path: PathBuf,
    /// The typed encoder and its settings.
    artifact: Artifact,
    /// The caller authorized replacing this already existing destination.
    replace: bool,
}

impl DiagnosticOutput {
    /// Encode one result and return the path only after successful publication.
    /// # Errors
    /// Returns an encoding, file system, or source safety error.
    pub(super) fn publish(self, result: &StackResult) -> Result<PathBuf, String> {
        let file = result_export::prepare(result, self.artifact, &self.path, |_, _| true)?;
        if self.replace {
            file.publish()?;
            Ok(self.path)
        } else {
            file.publish_no_replace()
        }
    }
}

/// Check diagnostic settings, aliases, and names before the numerical job.
/// # Errors
/// Returns a path, format, parameter, or collision error.
pub(super) fn preflight(
    config: &JobConfig,
    artifacts: [(Option<PathBuf>, Artifact); 2],
    allow_replace: bool,
) -> Result<Vec<DiagnosticOutput>, String> {
    let mut requested = artifacts
        .into_iter()
        .filter_map(|(path, artifact)| path.map(|path| (path, artifact)))
        .peekable();
    if requested.peek().is_none() {
        return Ok(Vec::new());
    }

    let mut destinations = Vec::new();
    if let Some(path) = config.output() {
        let _format = ExportFormat::from_path(path)?;
        destinations.push(result_export::validate_destination(path, config.inputs())?);
    }
    let mut outputs = Vec::new();
    for (path, artifact) in requested {
        artifact.validate_path(&path)?;
        let path = result_export::validate_destination(&path, config.inputs())?;
        distinct(&path, &destinations)?;
        let replace = replacement(&path, allow_replace)?;
        destinations.push(path.clone());
        outputs.push(DiagnosticOutput {
            path,
            artifact,
            replace,
        });
    }
    Ok(outputs)
}

/// Reject reuse of an earlier output slot even when the path does not exist.
/// # Errors
/// Returns an overlapping destination or file identity inspection error.
fn distinct(path: &Path, destinations: &[PathBuf]) -> Result<(), String> {
    if destinations.iter().any(|candidate| {
        candidate == path
            || (cfg!(any(windows, target_os = "macos"))
                && candidate.as_os_str().eq_ignore_ascii_case(path.as_os_str()))
    }) {
        return Err(format!(
            "More than one export uses the same destination {}",
            path.display()
        ));
    }
    result_export::validate_destination(path, destinations)
        .map(|_| ())
        .map_err(|error| format!("Choose distinct export destinations. {error}"))
}

/// Treat an existing entry, including a dangling symlink, as a collision.
/// # Errors
/// Returns an existing destination without permission, or a metadata error.
fn replacement(path: &Path, allow_replace: bool) -> Result<bool, String> {
    match path.symlink_metadata() {
        Ok(_) if allow_replace => Ok(true),
        Ok(_) => Err(format!(
            "Diagnostic destination {} already exists. Choose another name or pass --replace-diagnostics.",
            path.display()
        )),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!(
            "Could not inspect diagnostic destination {}: {error}",
            path.display()
        )),
    }
}
