//! Preflight and publication of optional command-line diagnostic files.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use pancake::image_io::{ExportFormat, PreparedExport};
use pancake::result_export;

/// One diagnostic file with its resolved location and replacement permission.
#[derive(Debug)]
pub struct DiagnosticOutput<Artifact> {
    /// The physical parent and exact filename supplied by the caller.
    path: PathBuf,
    /// The typed encoder and its settings.
    artifact: Artifact,
    /// The caller authorized replacing this already existing destination.
    replace: bool,
}

impl<Artifact: Copy> DiagnosticOutput<Artifact> {
    /// Return the resolved destination without opening or writing it.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Return the validated encoding recipe for this destination.
    #[must_use]
    pub const fn artifact(&self) -> Artifact {
        self.artifact
    }

    /// Encode one result and return the path only after successful publication.
    /// # Errors
    /// Returns an encoding, file system, or source safety error.
    pub fn publish(
        self,
        prepare: impl FnOnce(Artifact, &Path) -> Result<PreparedExport, String>,
    ) -> Result<PathBuf, String> {
        let file = prepare(self.artifact, &self.path)?;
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
pub fn preflight<Artifact: Copy>(
    fused_path: Option<&Path>,
    sources: &[PathBuf],
    artifacts: impl IntoIterator<Item = (Option<PathBuf>, Artifact)>,
    allowed_replacement: impl Fn(Artifact) -> (bool, &'static str),
    validate_path: impl Fn(Artifact, &Path) -> Result<(), String>,
) -> Result<Vec<DiagnosticOutput<Artifact>>, String> {
    let mut requested = artifacts
        .into_iter()
        .filter_map(|(path, artifact)| path.map(|path| (path, artifact)))
        .peekable();
    if requested.peek().is_none() {
        return Ok(Vec::new());
    }

    let mut destinations = Vec::new();
    if let Some(path) = fused_path {
        let _format = ExportFormat::from_path(path)?;
        destinations.push(result_export::validate_destination(path, sources)?);
    }
    let mut outputs = Vec::new();
    for (path, artifact) in requested {
        validate_path(artifact, &path)?;
        let path = result_export::validate_destination(&path, sources)?;
        distinct(&path, &destinations)?;
        let (allow_replace, flag) = allowed_replacement(artifact);
        let replace = replacement(&path, allow_replace, "Destination", flag)?;
        destinations.push(path.clone());
        outputs.push(DiagnosticOutput {
            path,
            artifact,
            replace,
        });
    }
    Ok(outputs)
}

/// Check the ordinary image destination before decoding sources or a workfile.
/// # Errors
/// Returns a format, file identity, or collision error.
pub fn fused_destination(
    path: &Path,
    sources: &[PathBuf],
    allow_replace: bool,
) -> Result<bool, String> {
    let _format = ExportFormat::from_path(path)?;
    let path = result_export::validate_destination(path, sources)?;
    replacement(&path, allow_replace, "Output", "--replace-output")
}

/// Reject reuse of an earlier output slot even when the path does not exist.
/// # Errors
/// Returns an overlapping destination or file identity inspection error.
pub(super) fn distinct(path: &Path, destinations: &[PathBuf]) -> Result<(), String> {
    if destinations
        .iter()
        .any(|candidate| candidate.as_path() == path)
    {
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
fn replacement(path: &Path, allow_replace: bool, label: &str, flag: &str) -> Result<bool, String> {
    match path.symlink_metadata() {
        Ok(_) if allow_replace => Ok(true),
        Ok(_) => Err(format!(
            "{label} {} already exists. Choose another name or pass {flag}.",
            path.display()
        )),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("Could not inspect {}: {error}", path.display())),
    }
}
