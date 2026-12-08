//! Capture a stable native file identity before a named render reads its originals.

use std::{fs, path::Path, time::SystemTime};

use crate::project::RenderReplay;

use super::{JobControl, JobError, Stage, original_failure};

/// File metadata sampled around the encoded-content digest and rendering pass.
#[derive(Debug, Eq, PartialEq)]
struct Stamp {
    /// Encoded byte count.
    bytes: u64,
    /// Modification time reported by the filesystem.
    modified: SystemTime,
}

impl Stamp {
    /// Check that the source is still a regular, readable file.
    /// # Errors
    /// Returns a missing file, unsupported timestamp or unexpected file type.
    fn read(path: &Path) -> Result<Self, String> {
        let metadata = fs::metadata(path).map_err(|error| error.to_string())?;
        if !metadata.is_file() {
            return Err("Expected a regular source file.".into());
        }
        Ok(Self {
            bytes: metadata.len(),
            modified: metadata.modified().map_err(|error| error.to_string())?,
        })
    }
}

/// Encoded bytes plus the change indicators observed when they were hashed.
#[derive(Debug)]
pub(super) struct SourceIdentity {
    /// Content identifier used across machines.
    fingerprint: [u8; 32],
    /// Local replacement and write witness for this job.
    stamp: Stamp,
}

impl SourceIdentity {
    /// Hash one source and validate any recorded identity before rendering.
    /// # Errors
    /// Returns cancellation, a changed source, or an unreadable file.
    pub(super) fn capture(
        index: usize,
        path: &Path,
        replay: Option<&RenderReplay>,
        control: &JobControl,
    ) -> Result<Self, JobError> {
        control.checkpoint(Stage::Decode)?;
        let stamp = Stamp::read(path).map_err(|detail| original_failure(path, &detail))?;
        let fingerprint = crate::retouch::fingerprint_file(path)
            .map_err(|detail| original_failure(path, &detail))?;
        let identity = Self { fingerprint, stamp };
        let _verified = identity.finish(path)?;
        if let Some(replay) = replay {
            replay.verify_source(
                index,
                fingerprint,
                &path
                    .file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy(),
            )?;
        }
        Ok(identity)
    }

    /// Verify normal edits or replacements during this job before attaching its identity.
    /// # Errors
    /// Returns a changed or unreadable original.
    pub(super) fn finish(&self, path: &Path) -> Result<[u8; 32], JobError> {
        let current = Stamp::read(path).map_err(|detail| original_failure(path, &detail))?;
        if current != self.stamp {
            return Err(original_failure(
                path,
                "The original changed during the render. Retry with a stable source file.",
            )
            .into());
        }
        Ok(self.fingerprint)
    }
}
