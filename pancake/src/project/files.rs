//! Native adapters for bounded discovery and atomic recipe publication.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use super::{BracketImport, MAX_DOCUMENT_BYTES, Project, Recipe, check_length, review_brackets};

/// Discover images in each containing folder without following directory links.
/// # Errors
/// Returns a filesystem problem or a selection too large to admit.
pub fn discover_brackets(root: &Path) -> Result<Vec<Project>, String> {
    let report = discover_bracket_report(root)?;
    if report.projects.is_empty() {
        return Err(
            "Choose a folder containing at least one bracket of two or more photos.".into(),
        );
    }
    Ok(report.projects)
}

/// Discover an import with explanations for skipped leaf or undersized folders.
/// # Errors
/// Returns a filesystem problem or an over-budget folder selection.
pub fn discover_bracket_report(root: &Path) -> Result<BracketImport, String> {
    discover_bracket_report_excluding(root, |_, _| false)
}

/// Discover brackets while leaving out previously generated files known to the caller.
/// # Errors
/// Returns a filesystem problem or an over-budget folder selection.
pub fn discover_bracket_report_excluding(
    root: &Path,
    skip: impl Fn(&Path, &fs::Metadata) -> bool,
) -> Result<BracketImport, String> {
    #[derive(serde::Deserialize)]
    /// Import policy shared with the graphical workspace.
    struct Sources {
        /// Supported image suffixes.
        source_extensions: Vec<String>,
        /// Maximum number of entries scanned in one selection.
        import_limit: usize,
    }
    let sources: Sources = serde_json::from_str(include_str!("../../workspace.json"))
        .map_err(|error| error.to_string())?;
    let mut paths = Vec::new();
    let mut leaves = Vec::new();
    let mut folders = vec![root.canonicalize().map_err(|error| message(root, &error))?];
    let mut entries = std::iter::repeat_n((), sources.import_limit);
    while let Some(directory) = folders.pop() {
        let mut has_children = false;
        for entry in fs::read_dir(&directory).map_err(|error| message(&directory, &error))? {
            entries
                .next()
                .ok_or("Choose a smaller group of bracket folders.")?;
            let entry = entry.map_err(|error| message(&directory, &error))?;
            if entry.file_name().as_encoded_bytes().starts_with(b".") {
                continue;
            }
            let path = entry.path();
            let kind = entry.file_type().map_err(|error| message(&path, &error))?;
            if kind.is_dir() {
                has_children = true;
                folders.push(path);
            } else if !kind.is_symlink()
                && path
                    .extension()
                    .and_then(std::ffi::OsStr::to_str)
                    .is_some_and(|suffix| {
                        sources
                            .source_extensions
                            .iter()
                            .any(|known| known.eq_ignore_ascii_case(suffix))
                    })
            {
                let metadata = entry.metadata().map_err(|error| message(&path, &error))?;
                if metadata.is_file() && !skip(&path, &metadata) {
                    paths.push(
                        path.canonicalize()
                            .map_err(|error| message(&path, &error))?,
                    );
                }
            }
        }
        if !has_children {
            leaves.push(directory);
        }
    }
    Ok(review_brackets(paths, leaves))
}

/// Match missing included originals by filename in the selected bracket folder.
/// # Errors
/// Returns an unavailable or unsuitable replacement file.
pub fn missing_replacements(
    recipe: &Recipe,
    folder: &Path,
) -> Result<BTreeMap<PathBuf, PathBuf>, String> {
    recipe
        .included_paths()
        .filter(|path| !path.is_file())
        .map(|path| {
            let name = path
                .file_name()
                .ok_or("A source lacks its original name.")?;
            let candidate = folder
                .join(name)
                .canonicalize()
                .map_err(|error| format!("{}: {error}", name.to_string_lossy()))?;
            if !candidate.is_file() {
                return Err(format!("{} is not an image file.", name.to_string_lossy()));
            }
            Ok((path.to_path_buf(), candidate))
        })
        .collect()
}

/// Read a recipe or queue file with an upper bound before deserialization.
/// # Errors
/// Returns an inaccessible or oversized document.
pub fn read_document(path: &Path) -> Result<Vec<u8>, String> {
    let mut buffer = Vec::new();
    let limit = u64::try_from(MAX_DOCUMENT_BYTES)
        .map_err(|error| error.to_string())?
        .saturating_add(1);
    let file = File::open(path).map_err(|error| message(path, &error))?;
    let _bytes = file
        .take(limit)
        .read_to_end(&mut buffer)
        .map_err(|error| message(path, &error))?;
    check_length(buffer.len())?;
    Ok(buffer)
}

/// Publish flushed metadata atomically alongside the destination.
/// # Errors
/// Returns a collision, size limit or filesystem problem.
pub fn write_document(path: &Path, contents: &[u8], replace: bool) -> Result<(), String> {
    check_length(contents.len())?;
    let parent = path
        .parent()
        .filter(|directory| !directory.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let mut staged =
        tempfile::NamedTempFile::new_in(parent).map_err(|error| message(path, &error))?;
    staged
        .write_all(contents)
        .and_then(|()| staged.as_file().sync_all())
        .map_err(|error| message(path, &error))?;
    let _published = if replace {
        staged.persist(path)
    } else {
        staged.persist_noclobber(path)
    }
    .map_err(|error| message(path, &error.error))?;
    Ok(())
}

/// Include the exact failing location in file errors.
fn message(path: &Path, error: &std::io::Error) -> String {
    format!("{}: {error}", path.display())
}

/// Encode a complete TIFF beside its destination and preserve it across process exits.
/// # Errors
/// Returns an unsafe destination, encoder, staging, or checksum error.
pub fn stage_delivery(
    stack: &crate::job::StackResult,
    path: &Path,
    variant: usize,
) -> Result<super::PendingDelivery, String> {
    let settings = stack.settings();
    let artifact = crate::result_export::Artifact::Image {
        format: crate::image_io::ExportFormat::Tiff,
        depth: settings.bit_depth,
        quality: settings.quality,
    };
    let encoded = crate::result_export::prepare(stack, artifact, path, |_, _| true)?;
    let path = encoded.destination().to_path_buf();
    let staged = encoded.keep_for_queue()?;
    match crate::retouch::fingerprint_file(&staged) {
        Ok(fingerprint) => Ok(super::PendingDelivery {
            path,
            staged,
            fingerprint,
            variant,
        }),
        Err(error) => {
            let _removed = fs::remove_file(staged);
            Err(error)
        }
    }
}

/// Publish the frozen queue output or verify an earlier successful publication.
/// # Errors
/// Returns a source alias, an unrelated collision, or damaged or unavailable staging.
pub fn publish_delivery(
    delivery: &super::PendingDelivery,
    sources: &[PathBuf],
) -> Result<PathBuf, String> {
    let path = crate::result_export::validate_destination(&delivery.path, sources)?;
    if path != delivery.path || !delivery.has_safe_paths() {
        return Err("The sealed queue file is outside its recorded destination.".into());
    }
    match path.symlink_metadata() {
        Ok(metadata) => {
            if !metadata.is_file()
                || crate::retouch::fingerprint_file(&path)? != delivery.fingerprint
            {
                return Err(format!("An unrelated file occupies {}.", path.display()));
            }
            // A platform may retain both names when a process stops during publication.
            if delivery
                .staged
                .symlink_metadata()
                .is_ok_and(|entry| entry.is_file())
                && crate::retouch::fingerprint_file(&delivery.staged)? == delivery.fingerprint
            {
                fs::remove_file(&delivery.staged)
                    .map_err(|error| message(&delivery.staged, &error))?;
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let metadata = delivery
                .staged
                .symlink_metadata()
                .map_err(|error| message(&delivery.staged, &error))?;
            if !metadata.is_file()
                || crate::retouch::fingerprint_file(&delivery.staged)? != delivery.fingerprint
            {
                return Err("The sealed queue file differs from its recorded checksum.".into());
            }
            let sealed = tempfile::TempPath::try_from_path(&delivery.staged)
                .map_err(|error| message(&delivery.staged, &error))?;
            if let Err(error) = sealed.persist_noclobber(&path) {
                let failure = message(&path, &error.error);
                let _staged = error
                    .path
                    .keep()
                    .map_err(|error| message(&delivery.staged, &error.error))?;
                return Err(failure);
            }
        }
        Err(error) => return Err(message(&path, &error)),
    }
    Ok(path)
}

/// Remove the unpublished bytes belonging to a removed queue entry.
/// # Errors
/// Returns an unexpected file, wrong checksum, or removal failure.
pub fn discard_delivery(delivery: &super::PendingDelivery) -> Result<(), String> {
    let staged = &delivery.staged;
    if !delivery.has_safe_paths() {
        return Err("The sealed queue file is outside its recorded destination.".into());
    }
    match staged.symlink_metadata() {
        Ok(metadata) => {
            if !metadata.is_file()
                || crate::retouch::fingerprint_file(staged)? != delivery.fingerprint
            {
                return Err(format!(
                    "The queue left unrelated bytes at {}.",
                    staged.display()
                ));
            }
            fs::remove_file(staged).map_err(|error| message(staged, &error))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(message(staged, &error)),
    }
}
