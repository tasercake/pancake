//! Ordered native file input with bounded read-ahead.

use std::num::NonZero;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread::{self, Scope, ScopedJoinHandle};

use crate::config::{AlignmentMode, AlignmentReference, JobSettings, Method};
use crate::image_io::{CompactImport, Original, RgbImage, SampleEncoding, decode_original};

use super::{JOB_WORKING_BYTES, JobError, Options};

#[cfg(test)]
mod tests;

/// Allow compact frames when the job can consume matching inputs entirely on the device.
pub(super) fn compact_canvas(
    settings: &JobSettings,
    first: &RgbImage,
    options: &Options,
    physical_gpu: bool,
) -> Option<[usize; 2]> {
    (physical_gpu
        && settings.method == Method::Parfait
        && settings.alignment == AlignmentMode::Off
        && settings.slab_size == 0
        && !options.preview_depth)
        .then_some([first.width(), first.height()])
}

/// Overlap input with fusion for large, sequential Parfait jobs.
pub(super) fn reader_count(
    settings: &JobSettings,
    first: &RgbImage,
    input_count: usize,
    options: &Options,
) -> usize {
    if settings.method != Method::Parfait
        || settings.slab_size != 0
        || (settings.alignment != AlignmentMode::Off
            && settings.alignment_reference == AlignmentReference::Middle)
        || input_count <= 2
        || first.samples().len() < 512 * 1024
        || options.working_bytes < JOB_WORKING_BYTES
    {
        return 0;
    }
    let host_threads = thread::available_parallelism().map_or(1, NonZero::get);
    if host_threads < 2 {
        return 0;
    }
    // Estimate RGB16 scratch and working raster at the first frame's size.
    // Keep this staging within a quarter of the job budget per parallel reader.
    let sample_bytes = size_of::<u16>().saturating_add(size_of::<f32>());
    let buffered_bytes = first.samples().len().saturating_mul(sample_bytes);
    if settings.alignment == AlignmentMode::Off
        && !options.preview_depth
        && first.sample_encoding() == SampleEncoding::U16
        && buffered_bytes <= options.working_bytes / 4
        && host_threads >= 4
    {
        2
    } else {
        1
    }
}

/// Requests and results for one scoped file decode worker.
struct ReadAhead {
    /// Keep at most one request outstanding.
    requests: SyncSender<usize>,
    /// Return the result in request order, including any decode error.
    ready: Receiver<Result<Original, String>>,
    /// Original requested but not yet taken by the job.
    pending: Option<usize>,
}

impl ReadAhead {
    /// Start a bounded optional worker, falling back to synchronous input if it cannot start.
    fn start<'scope, 'env>(
        scope: &'scope Scope<'scope, 'env>,
        paths: &'env [PathBuf],
        compact_canvas: Option<[usize; 2]>,
    ) -> Option<(Self, ScopedJoinHandle<'scope, ()>)> {
        let (requests, indices) = sync_channel(1);
        let (decoded, ready) = sync_channel(1);
        let (recycle, recycled) = sync_channel(1);
        let worker = thread::Builder::new()
            .name("pancake-file-decode".to_owned())
            .spawn_scoped(scope, move || {
                let mut strip_buffer = Vec::new();
                while let Ok(index) = indices.recv() {
                    let compact = compact_canvas.map(|size| {
                        CompactImport::reusing(
                            size,
                            recycled.try_recv().unwrap_or_default(),
                            recycle.clone(),
                        )
                    });
                    if decoded
                        .send(read(paths, index, &mut strip_buffer, compact))
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .ok()?;
        Some((
            Self {
                requests,
                ready,
                pending: None,
            },
            worker,
        ))
    }
}

/// A native job's indexed original files.
pub(super) struct Originals<'a> {
    /// Stable input order supplied by the request.
    paths: &'a [PathBuf],
    /// Canvas that can use packed inputs, when requested by the compute job.
    compact_canvas: Option<[usize; 2]>,
    /// Each reader owns at most one pending source and its reusable decode buffer.
    readers: Vec<ReadAhead>,
}

impl Originals<'_> {
    /// Assign each source to a reader in round-robin order.
    fn reader(&mut self, index: usize) -> Option<&mut ReadAhead> {
        let slot = index.checked_rem(self.readers.len())?;
        self.readers.get_mut(slot)
    }

    /// Queue one source after the preceding request has been consumed.
    fn prefetch(&mut self, index: usize) {
        if index < self.paths.len()
            && let Some(reader) = self.reader(index)
            && reader.pending.is_none()
            && reader.requests.send(index).is_ok()
        {
            reader.pending = Some(index);
        }
    }

    /// Load the requested file and return its decode error in source order.
    /// # Errors
    /// Returns an invalid index, decode error, or unexpected worker shutdown.
    pub(super) fn load(&mut self, index: usize) -> Result<Original, String> {
        let frame = match self.reader(index) {
            Some(reader) if reader.pending == Some(index) => {
                reader.pending = None;
                reader
                    .ready
                    .recv()
                    .map_err(|_| "prefetched file decoder stopped")?
            }
            _ => read(
                self.paths,
                index,
                &mut Vec::new(),
                self.compact_canvas.map(CompactImport::new),
            ),
        }?;
        self.prefetch(index.saturating_add(self.readers.len()));
        Ok(frame)
    }
}

/// Decode a source using the same regular-file validation on either thread.
/// # Errors
/// Returns an invalid source index or a diagnostic tied to the source path.
fn read(
    paths: &[PathBuf],
    index: usize,
    strip_buffer: &mut Vec<u16>,
    compact: Option<CompactImport>,
) -> Result<Original, String> {
    decode_original(
        paths.get(index).ok_or("stack input index out of range")?,
        strip_buffer,
        compact,
    )
}

/// Run with at most one additional original per reader, joining on every exit.
/// # Errors
/// Returns the job error or an unexpected worker failure after successful processing.
pub(super) fn with_loader<T>(
    paths: &[PathBuf],
    readers: usize,
    compact_canvas: Option<[usize; 2]>,
    run: impl FnOnce(&mut Originals<'_>) -> Result<T, JobError>,
) -> Result<T, JobError> {
    thread::scope(|scope| {
        let (readers, handles): (Vec<_>, Vec<_>) = (0..readers)
            .filter_map(|_| ReadAhead::start(scope, paths, compact_canvas))
            .unzip();
        let mut originals = Originals {
            paths,
            compact_canvas,
            readers,
        };
        for index in 1..=originals.readers.len() {
            originals.prefetch(index);
        }
        let outcome = run(&mut originals);
        drop(originals);
        let mut joined = Ok(());
        for handle in handles {
            if handle.join().is_err() {
                joined = Err("input decoder worker failed");
            }
        }
        outcome.and_then(|result| {
            joined?;
            Ok(result)
        })
    })
}
