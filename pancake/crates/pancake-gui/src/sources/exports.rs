//! Keep generated files out of automatic imports without changing explicit file picks.

use std::collections::BTreeMap;
use std::fs::{self, File, Metadata};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

/// Store the most recent output identities in a bounded profile file.
const RECORDS: usize = 2_048;
/// Reject oversized data before parsing, even with very long file paths.
const MAX_BYTES: u64 = 16 * 1024 * 1024;
/// Independent of result previews and their lifetimes.
const INDEX: &str = "exported-files.json";

/// The platform reports the same physical path, length, and timestamp on a later scan.
#[derive(Debug, Deserialize, Serialize)]
struct Published {
    /// Canonical absolute output path.
    path: PathBuf,
    /// Number of bytes committed by the encoder.
    bytes: u64,
    /// Timestamp of this specific write.
    modified: SystemTime,
}

/// Index a completed delivery, after the destination has been committed.
/// # Errors
/// Returns an inaccessible path or a profile-write failure.
pub fn remember_export(profile: &Path, path: &Path) -> io::Result<()> {
    let path = path.canonicalize()?;
    let metadata = path.metadata()?;
    let published = Published {
        path,
        bytes: metadata.len(),
        modified: metadata.modified()?,
    };
    fs::create_dir_all(profile)?;
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(profile.join("exported-files.lock"))?;
    lock.lock()?;
    let mut entries = load(profile);
    entries.retain(|entry| entry.path != published.path);
    entries.truncate(RECORDS - 1);
    entries.insert(0, published);
    let bytes = serde_json::to_vec(&entries)?;
    if u64::try_from(bytes.len()).is_ok_and(|count| count > MAX_BYTES) {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "Export history is too large.",
        ));
    }
    let mut staged = tempfile::NamedTempFile::new_in(profile)?;
    staged.write_all(&bytes)?;
    staged.as_file().sync_all()?;
    let _published = staged.persist(profile.join(INDEX))?;
    Ok(())
}

/// Reopen the profile after other sessions have had a chance to publish files.
fn load(profile: &Path) -> Vec<Published> {
    File::open(profile.join(INDEX))
        .ok()
        .and_then(|file| serde_json::from_reader::<_, Vec<Published>>(file.take(MAX_BYTES)).ok())
        .filter(|entries| entries.len() <= RECORDS)
        .unwrap_or_default()
}

/// Exact recent native output identities for one automatic file scan.
#[derive(Debug)]
pub struct ExportedFiles(BTreeMap<PathBuf, (u64, SystemTime)>);

impl ExportedFiles {
    /// Load the newest successful publication for each known destination.
    #[must_use]
    pub fn read(profile: &Path) -> Self {
        Self(
            load(profile)
                .into_iter()
                .rev()
                .map(|entry| (entry.path, (entry.bytes, entry.modified)))
                .collect(),
        )
    }

    /// Exclude only the file we wrote, including when a name is used again for an original.
    #[must_use]
    pub fn contains(&self, path: &Path, metadata: &Metadata) -> bool {
        self.0.get(path).is_some_and(|&(bytes, modified)| {
            bytes == metadata.len() && metadata.modified().is_ok_and(|value| value == modified)
        })
    }
}
