//! Deterministic imported source collection.

use std::collections::BTreeSet;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

use pancake::config::order_source_paths;
use pancake_ui::move_sources;
use pancake_workspace::presentation::FolderSkips;

mod exports;
#[cfg(test)]
mod tests;

pub use exports::{ExportedFiles, remember_export};

/// Canonical source paths in processing order.
#[derive(Debug, Default)]
pub struct Sources {
    /// Replaced only after the new selection is validated.
    files: Vec<PathBuf>,
    /// Original identities temporarily omitted from future stacks.
    excluded: BTreeSet<PathBuf>,
    /// Preserve the photographer's explicit order when adding more sources.
    manual_order: bool,
}

impl Sources {
    /// Restore the exact catalog even when a linked file has moved or is offline.
    #[must_use]
    pub fn from_recipe(recipe: &pancake::project::Recipe) -> Self {
        Self {
            files: recipe
                .frames
                .iter()
                .map(|frame| frame.path.clone())
                .collect(),
            excluded: recipe
                .frames
                .iter()
                .filter(|frame| !frame.included)
                .map(|frame| frame.path.clone())
                .collect(),
            manual_order: !recipe.frames.is_empty(),
        }
    }

    /// Source order visible in the sidebar and chosen for a stack.
    #[must_use]
    pub fn paths(&self) -> &[PathBuf] {
        &self.files
    }

    /// Return the source identity in the current processing order.
    pub fn identities(&self) -> impl Iterator<Item = u64> + '_ {
        self.files.iter().map(|path| {
            let mut identity = DefaultHasher::new();
            path.hash(&mut identity);
            identity.finish()
        })
    }

    /// Add a user selection transactionally and collapse filesystem aliases.
    ///
    /// # Errors
    ///
    /// Returns an inaccessible, unsupported or non-file path, or a limit error.
    pub fn add(&mut self, paths: &[PathBuf]) -> Result<(), String> {
        let contract = crate::contract::load().map_err(ToString::to_string)?;
        if paths.len() > contract.import_limit {
            return Err("The selection has too many paths.".into());
        }
        let mut files: BTreeSet<_> = self.files.iter().cloned().collect();
        for path in paths {
            if !supported(path, &contract.source_extensions) {
                return Err(format!("Unsupported image file: {}", path.display()));
            }
            let canonical = path
                .canonicalize()
                .map_err(|error| describe(path, &error))?;
            if !canonical
                .metadata()
                .map_err(|error| describe(path, &error))?
                .is_file()
            {
                return Err(format!("Expected a source file: {}", path.display()));
            }
            let _inserted = files.insert(canonical);
            if files.len() > contract.source_limit {
                return Err(format!(
                    "A workspace supports at most {} sources.",
                    contract.source_limit
                ));
            }
        }
        if self.manual_order {
            files.retain(|path| !self.files.contains(path));
            let mut incoming: Vec<_> = files.into_iter().collect();
            order_source_paths(&mut incoming);
            self.files.extend(incoming);
        } else {
            self.files = files.into_iter().collect();
            order_source_paths(&mut self.files);
        }
        Ok(())
    }

    /// Remove one displayed entry by its ordinal.
    ///
    /// # Errors
    ///
    /// Rejects an index no longer present in the current collection.
    pub fn remove(&mut self, index: usize) -> Result<(), String> {
        if index >= self.files.len() {
            return Err("The source selection changed.".into());
        }
        let removed = self.files.remove(index);
        let _excluded = self.excluded.remove(&removed);
        if !self.manual_order {
            order_source_paths(&mut self.files);
        }
        Ok(())
    }

    /// Remove a set of visible ordinals in a single pass.
    ///
    /// # Errors
    ///
    /// Rejects a stale ordinal before changing any source.
    pub fn remove_selected(&mut self, indices: &BTreeSet<usize>) -> Result<(), String> {
        if indices
            .last()
            .is_some_and(|&index| index >= self.files.len())
        {
            return Err("The source selection changed.".into());
        }
        let mut index = 0_usize;
        self.files.retain(|_| {
            let keep = !indices.contains(&index);
            index = index.saturating_add(1);
            keep
        });
        self.excluded.retain(|path| self.files.contains(path));
        if !self.manual_order {
            order_source_paths(&mut self.files);
        }
        Ok(())
    }

    /// Return which visible originals are admitted to the next job.
    #[must_use]
    pub fn membership(&self) -> Vec<bool> {
        self.files
            .iter()
            .map(|path| !self.excluded.contains(path))
            .collect()
    }

    /// Toggle an original's inclusion in the next stack.
    /// # Errors
    /// Returns a stale source.
    pub fn toggle(&mut self, index: usize) -> Result<(), String> {
        let path = self
            .files
            .get(index)
            .ok_or("The source selection changed.")?;
        if !self.excluded.remove(path) {
            let _new = self.excluded.insert(path.clone());
        }
        Ok(())
    }

    /// Include or exclude all selected originals without changing their order.
    /// # Errors
    /// Returns a stale source before changing any inclusion flags.
    pub fn set_included(&mut self, indices: &BTreeSet<usize>, include: bool) -> Result<(), String> {
        if indices
            .last()
            .is_some_and(|&index| index >= self.files.len())
        {
            return Err("The source selection changed.".into());
        }
        for path in indices.iter().filter_map(|&index| self.files.get(index)) {
            if include {
                let _removed = self.excluded.remove(path);
            } else {
                let _inserted = self.excluded.insert(path.clone());
            }
        }
        Ok(())
    }

    /// Change the processing order while preserving the viewed source and selection.
    /// # Errors
    /// Returns an invalid command or stale source.
    pub fn reorder(
        &mut self,
        action: &str,
        index: usize,
        selected: &BTreeSet<usize>,
    ) -> Result<(usize, BTreeSet<usize>), String> {
        let adjusted = move_sources(&mut self.files, action, index, selected)?;
        self.manual_order = true;
        Ok(adjusted)
    }
}

/// Files selected by one folder import with its skipped-entry summary.
#[derive(Debug)]
pub(super) struct FolderImport {
    /// Regular supported files in capture order, excluding known exports.
    pub(super) files: Vec<PathBuf>,
    /// Counts for the workspace's import feedback.
    pub(super) skipped: FolderSkips,
}

/// List originals directly inside the chosen folder.
///
/// Leave neighboring brackets to the explicit bracket-folder import.
///
/// # Errors
///
/// Returns an inaccessible folder or entry, or an exceeded traversal limit.
pub(super) fn folder_files(folder: &Path, profile: &Path) -> Result<FolderImport, String> {
    scan_folder(folder, profile, None)
}

/// Try three alternatives even when the first known source is among them.
/// # Errors
/// Returns an inaccessible folder or traversal error.
pub(super) fn cover_candidates(folder: &Path, profile: &Path) -> Result<Vec<PathBuf>, String> {
    Ok(scan_folder(folder, profile, Some(4))?.files)
}

/// Share source and export eligibility, stopping early for gallery work.
/// # Errors
/// Returns an inaccessible folder or traversal error.
fn scan_folder(
    folder: &Path,
    profile: &Path,
    limit: Option<usize>,
) -> Result<FolderImport, String> {
    let folder = folder
        .canonicalize()
        .map_err(|error| describe(folder, &error))?;
    let mut files = Vec::new();
    let mut skipped = FolderSkips::default();
    let known_exports = ExportedFiles::read(profile);
    let contract = crate::contract::load().map_err(ToString::to_string)?;
    let mut budget = std::iter::repeat_n((), contract.import_limit);
    for child in fs::read_dir(&folder).map_err(|error| describe(&folder, &error))? {
        budget
            .next()
            .ok_or("Too many entries in the selected folder.")?;
        let child = match child {
            Ok(child) => child,
            Err(error) => return Err(describe(&folder, &error)),
        };
        if child.file_name().as_encoded_bytes().starts_with(b".") {
            continue;
        }
        let path = child.path();
        let unavailable = |skipped: &mut FolderSkips| {
            skipped.unreadable = skipped.unreadable.saturating_add(1);
            if skipped.failed.len() < 3 {
                skipped
                    .failed
                    .push(child.file_name().to_string_lossy().into_owned());
            }
        };
        let Ok(kind) = child.file_type() else {
            unavailable(&mut skipped);
            continue;
        };
        if kind.is_dir() {
            skipped.subfolders = skipped.subfolders.saturating_add(1);
        } else if !kind.is_symlink() && supported(&path, &contract.source_extensions) {
            let Ok(metadata) = child.metadata() else {
                unavailable(&mut skipped);
                continue;
            };
            if metadata.is_file() && fs::File::open(&path).is_err() {
                unavailable(&mut skipped);
                continue;
            }
            if metadata.is_file() {
                if known_exports.contains(&path, &metadata) {
                    skipped.exports = skipped.exports.saturating_add(1);
                } else {
                    files.push(path);
                    if limit == Some(files.len()) {
                        break;
                    }
                }
            }
        }
    }
    order_source_paths(&mut files);
    Ok(FolderImport { files, skipped })
}

/// Recognize app-supported source suffixes in a directory import.
fn supported(path: &Path, suffixes: &[String]) -> bool {
    path.extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|suffix| {
            suffixes
                .iter()
                .any(|known| known.eq_ignore_ascii_case(suffix))
        })
}

/// Add the implicated path to an I/O error without lossy path matching.
fn describe(path: &Path, error: &std::io::Error) -> String {
    format!("Could not read {}: {error}", path.display())
}
