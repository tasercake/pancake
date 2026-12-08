//! Native crash recovery with immutable image chunks and an atomic manifest.

use std::fs::{self, File};
use std::path::{Path, PathBuf};

use pancake::retouch::Document;

/// Manifest published only after the files it references are durable.
const HEADER: &str = "checkpoint.pck";

/// One independent workspace's retained crash checkpoint.
#[derive(Debug)]
pub(super) struct Journal {
    /// Recovery location under the app profile.
    directory: PathBuf,
    /// Number of durable image chunks.
    assets: usize,
}

impl Journal {
    /// Create an independent workspace recovery directory.
    ///
    /// # Errors
    /// Returns profile directory or storage errors.
    pub(super) fn new(root: &Path) -> Result<Self, String> {
        fs::create_dir_all(root).map_err(reason)?;
        let directory = tempfile::Builder::new()
            .prefix("workspace-")
            .tempdir_in(root)
            .map_err(reason)?
            .keep();
        Ok(Self {
            directory,
            assets: 0,
        })
    }

    /// Write new asset chunks and publish the history only after they are complete.
    ///
    /// # Errors
    /// Returns chunk encoding, flush, or publication errors.
    pub(super) fn write(&mut self, document: &Document) -> Result<(), String> {
        for index in self.assets..document.asset_count() {
            write_atomic(&self.directory, &format!("asset-{index}.pck"), |out| {
                document.write_asset(index, out)
            })?;
            self.assets = index.saturating_add(1);
        }
        write_atomic(&self.directory, HEADER, |out| {
            document.write_checkpoint(out)
        })
    }
}

/// Read the most recent committed recovery manifest in the application profile.
///
/// # Errors
/// Returns an unavailable or damaged recovery file.
pub(super) fn open(root: &Path) -> Result<Document, String> {
    let directories = fs::read_dir(root).map_err(reason)?;
    let path = directories
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("workspace-")
        })
        .map(|entry| entry.path().join(HEADER))
        .filter_map(|header| Some((header.metadata().ok()?.modified().ok()?, header)))
        .max_by_key(|(modified, _)| *modified)
        .map(|(_, header)| header)
        .ok_or("No retouch recovery is available.")?;
    let directory = path.parent().ok_or("Recovery has no backing directory.")?;
    let header = File::open(&path).map_err(reason)?;
    Document::read_checkpoint(header, |index| {
        File::open(directory.join(format!("asset-{index}.pck"))).map_err(reason)
    })
}

/// Stage and atomically publish a single checkpoint record.
///
/// # Errors
/// Returns encoding or filesystem errors.
fn write_atomic(
    directory: &Path,
    name: &str,
    write: impl FnOnce(&mut File) -> Result<(), String>,
) -> Result<(), String> {
    let mut temporary = tempfile::NamedTempFile::new_in(directory).map_err(reason)?;
    write(temporary.as_file_mut())?;
    temporary.as_file().sync_all().map_err(reason)?;
    drop(temporary.persist(directory.join(name)).map_err(reason)?);
    Ok(())
}

/// Keep the filesystem diagnostic for the editor's status.
fn reason(error: impl std::fmt::Display) -> String {
    error.to_string()
}
