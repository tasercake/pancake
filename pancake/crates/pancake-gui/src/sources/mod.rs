//! Deterministic imported source collection.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use pancake::config::order_source_paths;

#[cfg(test)]
mod tests;

/// Canonical source paths in processing order.
#[derive(Debug, Default)]
pub struct Sources {
    /// Replaced only after the new selection is validated.
    files: Vec<PathBuf>,
    /// Original identities temporarily omitted from future stacks.
    excluded: BTreeSet<PathBuf>,
    /// Preserve the photographer's explicit order when adding more sources.
    manual_order: bool,
    /// Stable row identities, keyed by the canonical path while a source is present.
    identities: BTreeMap<PathBuf, u64>,
}

impl Sources {
    /// Source order visible in the sidebar and chosen for a stack.
    #[must_use]
    pub fn paths(&self) -> &[PathBuf] {
        &self.files
    }

    /// Return the source identity in the current processing order.
    pub fn identities(&self) -> impl Iterator<Item = u64> + '_ {
        self.files
            .iter()
            .filter_map(|path| self.identities.get(path).copied())
    }

    /// Add a user selection transactionally and collapse filesystem aliases.
    ///
    /// # Errors
    ///
    /// Returns an inaccessible, unsupported or non-file path, or a limit error.
    pub fn add(&mut self, paths: &[PathBuf]) -> Result<(), String> {
        /// Native row identities never get reused in another workspace window.
        static NEXT: AtomicU64 = AtomicU64::new(0);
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
        let added = files
            .iter()
            .filter(|path| !self.identities.contains_key(*path))
            .map(|path| {
                let id = NEXT
                    .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
                    .map_err(|_| "Source identity capacity is exhausted.")?;
                Ok((path.clone(), id))
            })
            .collect::<Result<Vec<_>, String>>()?;
        self.identities.extend(added);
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
        let _id = self.identities.remove(&removed);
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
        let kept: BTreeSet<_> = self.files.iter().collect();
        self.identities.retain(|path, _| kept.contains(path));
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

    /// Apply the recorded bracket while retaining the other imported files.
    /// # Errors
    /// Returns an ungranted or ambiguous original.
    pub fn apply_recipe(
        &mut self,
        recipe: &pancake::config::recipe::StackRecipe,
    ) -> Result<(), String> {
        let order = recipe.input_order(self.files.iter().map(PathBuf::as_path))?;
        let mut files = Vec::with_capacity(self.files.len());
        let mut excluded = BTreeSet::new();
        for (index, included) in
            pancake_workspace::presentation::ordered_membership(self.files.len(), order)
        {
            let path = self
                .files
                .get(index)
                .ok_or("The original list changed.")?
                .clone();
            if !included {
                let _new = excluded.insert(path.clone());
            }
            files.push(path);
        }
        self.files = files;
        self.excluded = excluded;
        self.manual_order = true;
        Ok(())
    }

    /// Toggle a source or change its processing ordinal in place.
    /// # Errors
    /// Returns an invalid command or stale source.
    pub fn edit(&mut self, action: &str, index: usize) -> Result<usize, String> {
        if action == "toggle" {
            let path = self
                .files
                .get(index)
                .ok_or("The source selection changed.")?;
            if !self.excluded.remove(path) {
                let _new = self.excluded.insert(path.clone());
            }
            return Ok(index);
        }
        let adjusted =
            pancake_workspace::presentation::move_source(&mut self.files, action, index)?;
        self.manual_order = true;
        Ok(adjusted)
    }
}

/// List regular supported files in a user's selected folder.
///
/// Nested folders are accepted up to the traversal limit. Skip hidden entries
/// and symlink traversal. Use the same capture order as the stacking job.
///
/// # Errors
///
/// Returns an inaccessible folder or entry, or an exceeded traversal limit.
pub fn folder_files(folder: &Path) -> Result<Vec<PathBuf>, String> {
    let mut pending = vec![folder.to_path_buf()];
    let mut files = BTreeSet::new();
    let contract = crate::contract::load().map_err(ToString::to_string)?;
    let mut budget = std::iter::repeat_n((), contract.import_limit);
    while let Some(path) = pending.pop() {
        for child in fs::read_dir(&path).map_err(|error| describe(&path, &error))? {
            budget
                .next()
                .ok_or("Too many entries in the selected folder.")?;
            let child = child.map_err(|error| describe(&path, &error))?;
            if child.file_name().as_encoded_bytes().starts_with(b".") {
                continue;
            }
            let kind = child
                .file_type()
                .map_err(|error| describe(&child.path(), &error))?;
            let path = child.path();
            if kind.is_dir() {
                pending.push(path);
            } else if !kind.is_symlink()
                && supported(&path, &contract.source_extensions)
                && child
                    .metadata()
                    .map_err(|error| describe(&path, &error))?
                    .is_file()
            {
                let _inserted = files.insert(path);
            }
        }
    }
    let mut files = files.into_iter().collect::<Vec<_>>();
    order_source_paths(&mut files);
    Ok(files)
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
