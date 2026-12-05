//! Ordered file input and one in-flight native decode.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread::{self, Scope, ScopedJoinHandle};

use crate::image_io::{RgbImage, decode_with_strip_buffer};

use super::JobError;

#[cfg(test)]
mod tests;

/// Requests and results for one scoped file decode worker.
struct ReadAhead {
    /// Keep at most one request outstanding.
    requests: SyncSender<usize>,
    /// Return the result in request order, including any decode error.
    ready: Receiver<Result<RgbImage, String>>,
}

impl ReadAhead {
    /// Start a bounded optional worker, falling back to synchronous input if it cannot start.
    fn start<'scope, 'env>(
        scope: &'scope Scope<'scope, 'env>,
        paths: &'env [PathBuf],
    ) -> Option<(Self, ScopedJoinHandle<'scope, ()>)> {
        let (requests, indices) = sync_channel(1);
        let (decoded, ready) = sync_channel(1);
        let worker = thread::Builder::new()
            .name("pancake-file-decode".to_owned())
            .spawn_scoped(scope, move || {
                let mut strip_buffer = Vec::new();
                while let Ok(index) = indices.recv() {
                    if decoded.send(read(paths, index, &mut strip_buffer)).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some((Self { requests, ready }, worker))
    }
}

/// A native job's indexed original files.
pub(super) struct Originals<'a> {
    /// Stable input order supplied by the request.
    paths: &'a [PathBuf],
    /// Optional background decode separate from the owning compute stream.
    worker: Option<ReadAhead>,
    /// Original requested but not yet taken by the job.
    pending: Option<usize>,
}

impl Originals<'_> {
    /// Queue one source after the preceding request has been consumed.
    fn prefetch(&mut self, index: usize) {
        if self.pending.is_none()
            && index < self.paths.len()
            && self
                .worker
                .as_ref()
                .is_some_and(|worker| worker.requests.send(index).is_ok())
        {
            self.pending = Some(index);
        }
    }

    /// Load the requested file and return its decode error in source order.
    /// # Errors
    /// Returns an invalid index, decode error, or unexpected worker shutdown.
    pub(super) fn load(&mut self, index: usize) -> Result<RgbImage, String> {
        let frame = match &self.worker {
            Some(worker) if self.pending == Some(index) => {
                self.pending = None;
                worker
                    .ready
                    .recv()
                    .map_err(|_| "prefetched file decoder stopped")?
            }
            _ => read(self.paths, index, &mut Vec::new()),
        }?;
        self.prefetch(index.saturating_add(1));
        Ok(frame)
    }
}

/// Decode a source using the same regular-file validation on either thread.
/// # Errors
/// Returns an invalid source index or a diagnostic tied to the source path.
fn read(paths: &[PathBuf], index: usize, strip_buffer: &mut Vec<u16>) -> Result<RgbImage, String> {
    decode_with_strip_buffer(
        paths.get(index).ok_or("stack input index out of range")?,
        strip_buffer,
    )
}

/// Run with at most one additional decoded or decoding file, joining on every exit.
/// # Errors
/// Returns the job error or an unexpected worker failure after successful processing.
pub(super) fn with_loader<T>(
    paths: &[PathBuf],
    read_ahead: bool,
    run: impl FnOnce(&mut Originals<'_>) -> Result<T, JobError>,
) -> Result<T, JobError> {
    thread::scope(|scope| {
        let (worker, handle) = read_ahead
            .then(|| ReadAhead::start(scope, paths))
            .flatten()
            .unzip();
        let mut originals = Originals {
            paths,
            worker,
            pending: None,
        };
        originals.prefetch(1);
        let outcome = run(&mut originals);
        drop(originals);
        let joined = handle.map_or(Ok(()), |worker| {
            worker.join().map_err(|_| "input decoder worker failed")
        });
        outcome.and_then(|result| {
            joined?;
            Ok(result)
        })
    })
}
