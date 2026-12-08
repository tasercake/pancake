//! Bounded conversion of path arguments to a deterministic stack input list.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use super::{MAX_INPUT_COUNT, order_source_paths};

/// Maximum number of explicit paths and scanned directory entries in a job.
const MAX_INPUT_ENTRIES: usize = 16_384;

/// Resolve literal paths before considering glob metacharacters.
///
/// Canonicalization collapses path aliases while preserving differently named
/// files that happen to share contents or hard-link storage.
///
/// # Errors
/// Returns inaccessible paths, malformed patterns, or exceeded input limits.
pub(super) fn resolve(arguments: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let mut files = BTreeSet::new();
    let mut entries = std::iter::repeat_n((), MAX_INPUT_ENTRIES);
    for argument in arguments {
        consume_entry(&mut entries)?;
        match argument.canonicalize() {
            Ok(file) => insert(&mut files, file)?,
            Err(error) if needs_expansion(argument, &error) => {
                expand(argument, &mut files, &mut entries)?;
            }
            Err(error) => return Err(path_error(argument, &error)),
        }
    }
    if files.len() < 2 {
        return Err(format!(
            "at least two distinct input files are required (found {})",
            files.len()
        ));
    }
    let mut files = files.into_iter().collect::<Vec<_>>();
    order_source_paths(&mut files);
    Ok(files)
}

/// Recognize a missing literal or a wildcard filename rejected by Win32.
fn needs_expansion(argument: &Path, error: &std::io::Error) -> bool {
    /// Win32 reports this error before looking for a path containing * or ?.
    const ERROR_INVALID_NAME: i32 = 123;
    error.kind() == ErrorKind::NotFound
        || (cfg!(windows)
            && error.raw_os_error() == Some(ERROR_INVALID_NAME)
            && argument
                .components()
                .any(|part| part.as_os_str().to_str().is_some_and(is_pattern)))
}

/// Resolve literal paths without overriding the caller's capture order.
/// # Errors
/// Returns an inaccessible, repeated, or unsupported input path.
pub(super) fn ordered(arguments: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    if !u32::try_from(arguments.len()).is_ok_and(|count| (2..=MAX_INPUT_COUNT).contains(&count)) {
        return Err(format!(
            "select between 2 and {MAX_INPUT_COUNT} input frames"
        ));
    }
    let mut seen = BTreeSet::new();
    arguments
        .iter()
        .map(|argument| {
            let file = argument.canonicalize().map_err(|error| {
                format!(
                    "{} Relink or exclude this frame and retry.",
                    path_error(argument, &error)
                )
            })?;
            let count = seen.len();
            insert(&mut seen, file.clone())?;
            if seen.len() == count {
                return Err(format!(
                    "input {} appears more than once",
                    argument.display()
                ));
            }
            Ok(file)
        })
        .collect()
}

/// Consume a unit of budget before doing any work on the entry.
///
/// # Errors
/// Returns an error when the scan budget is exhausted.
fn consume_entry(entries: &mut std::iter::RepeatN<()>) -> Result<(), String> {
    entries
        .next()
        .ok_or_else(|| "too many input path entries".into())
}

/// Identify metacharacters supported in a path component.
fn is_pattern(text: &str) -> bool {
    text.contains(['*', '?', '['])
}

/// Resolve a missing literal as a shell-style wildcard when applicable.
///
/// Expand each component separately. A wildcard selects entries within one
/// directory level; there is no unbounded recursive descent.
///
/// # Errors
/// Returns unresolvable or invalid patterns, invalid files, or exceeded limits.
fn expand(
    argument: &Path,
    files: &mut BTreeSet<PathBuf>,
    entries: &mut std::iter::RepeatN<()>,
) -> Result<(), String> {
    let pattern = argument
        .to_str()
        .filter(|pattern| is_pattern(pattern))
        .ok_or_else(|| format!("input {} does not exist", argument.display()))?;
    let mut candidates = vec![PathBuf::new()];
    for component in argument.components() {
        let text = component.as_os_str();
        if let Some(segment) = text.to_str().filter(|segment| is_pattern(segment)) {
            let matcher = glob::Pattern::new(segment)
                .map_err(|error| format!("invalid input pattern {pattern}: {error}"))?;
            candidates = expand_component(&candidates, &matcher, entries)?;
        } else {
            for candidate in &mut candidates {
                candidate.push(text);
            }
        }
    }
    let mut matched = false;
    for candidate in candidates {
        match candidate.canonicalize() {
            Ok(path) => insert(files, path)?,
            Err(error) if missing_component(&error) && !candidate.is_symlink() => {
                continue;
            }
            Err(error) => return Err(path_error(&candidate, &error)),
        }
        matched = true;
    }
    if !matched {
        return Err(format!("input pattern {pattern} matched no files"));
    }
    Ok(())
}

/// Scan one component without collecting an entire directory listing.
///
/// # Errors
/// Returns unexpected directory access errors or an exhausted scan budget.
fn expand_component(
    paths: &[PathBuf],
    matcher: &glob::Pattern,
    entries: &mut std::iter::RepeatN<()>,
) -> Result<Vec<PathBuf>, String> {
    let mut next_paths = Vec::new();
    for prefix in paths {
        let directory = if prefix.as_os_str().is_empty() {
            Path::new(".")
        } else {
            prefix.as_path()
        };
        let (listing, failure) = match fs::read_dir(directory) {
            Ok(listing) => (Some(listing), None),
            Err(error) if missing_component(&error) => continue,
            Err(error) => (None, Some(Err(error))),
        };
        // Apply the same path diagnostic to failures opening or reading the directory.
        let children = listing
            .into_iter()
            .flatten()
            .map(|entry| entry.map(|entry| (entry.file_name(), entry.path())));
        let mut listing = failure.into_iter().chain(children);
        scan_entries(&mut listing, directory, matcher, entries, &mut next_paths)?;
    }
    Ok(next_paths)
}

/// Inspect each streaming directory entry once and preserve directory read errors.
///
/// # Errors
/// Returns entry read or scan budget errors.
pub(super) fn scan_entries(
    listing: &mut dyn Iterator<Item = std::io::Result<(OsString, PathBuf)>>,
    directory: &Path,
    matcher: &glob::Pattern,
    entries: &mut std::iter::RepeatN<()>,
    next_paths: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let options = glob::MatchOptions {
        require_literal_leading_dot: true,
        ..glob::MatchOptions::new()
    };
    for entry in listing {
        consume_entry(entries)?;
        let (name, path) = match entry {
            Ok(entry) => entry,
            Err(error) => return Err(path_error(directory, &error)),
        };
        if matcher.matches_path_with(Path::new(&name), options) {
            next_paths.push(path);
        }
    }
    Ok(())
}

/// Missing components simply remove that wildcard prefix from consideration.
fn missing_component(error: &std::io::Error) -> bool {
    matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
}

/// Store one canonical regular file and enforce the retained-file limit.
///
/// # Errors
/// Returns non-file paths or input count errors.
fn insert(files: &mut BTreeSet<PathBuf>, file: PathBuf) -> Result<(), String> {
    if !file.is_file() {
        return Err(format!(
            "input {} is not an accessible file",
            file.display()
        ));
    }
    let _added = files.insert(file);
    if u32::try_from(files.len()).unwrap_or(u32::MAX) > MAX_INPUT_COUNT {
        return Err(format!(
            "stack exceeds {MAX_INPUT_COUNT} distinct input files"
        ));
    }
    Ok(())
}

/// Report which path was inaccessible.
fn path_error(path: &Path, error: &std::io::Error) -> String {
    format!("cannot access input {}: {error}", path.display())
}
