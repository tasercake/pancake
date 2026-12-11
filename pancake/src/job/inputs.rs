//! Ordered native file input with bounded read-ahead.

use std::num::NonZero;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::{self, Scope, ScopedJoinHandle};

use crate::config::{AlignmentMode, AlignmentReference, JobSettings, Method};
use crate::image_io::{
    CompactImport, Original, RgbImage, SampleEncoding, decode_original, try_decode_compact,
};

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
    working_bytes: usize,
    compact: bool,
) -> usize {
    if settings.method != Method::Parfait
        || settings.slab_size != 0
        || (settings.alignment != AlignmentMode::Off
            && settings.alignment_reference == AlignmentReference::Middle)
        || input_count <= 2
        || first.samples().len() < 512 * 1024
        || working_bytes != JOB_WORKING_BYTES
    {
        return 0;
    }
    let host_threads = thread::available_parallelism().map_or(1, NonZero::get);
    if compact {
        return compact_reader_count(
            first.samples().len(),
            input_count,
            options.renderer_working_bytes(),
            host_threads,
        );
    }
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
        && buffered_bytes <= options.renderer_working_bytes() / 4
        && host_threads >= 4
    {
        2
    } else {
        1
    }
}

/// Spend at most half of the job budget on compact staging and reserve an upload spare.
fn compact_reader_count(
    samples: usize,
    input_count: usize,
    bytes: usize,
    host_threads: usize,
) -> usize {
    let frame_bytes = samples.div_ceil(2).saturating_mul(size_of::<u32>());
    let slots = (bytes / 2).checked_div(frame_bytes).unwrap_or_default();
    slots
        .saturating_sub(1)
        .min(input_count.saturating_sub(1))
        .min(host_threads.saturating_sub(1))
        .min(8)
}

/// A fixed set of reusable decode allocations shared by all compact readers.
struct CompactPool {
    /// Available allocations, initially empty vectors that reserve space on first use.
    ready: Mutex<Receiver<Vec<u32>>>,
    /// Reclaim an allocation when the last upload reference is released.
    recycle: SyncSender<Vec<u32>>,
}

impl CompactPool {
    /// Give each reader one live frame and allow the owning job one upload in flight.
    fn new(slots: usize) -> Self {
        let (recycle, ready) = sync_channel(slots);
        for _ in 0..slots {
            let _reserved = recycle.try_send(Vec::new());
        }
        Self {
            ready: Mutex::new(ready),
            recycle,
        }
    }

    /// Claim one buffer on a decode request. Defer the read if no buffer is available.
    fn take(&self, size: [usize; 2]) -> Option<CompactImport> {
        let words = self.ready.lock().ok()?.try_recv().ok()?;
        Some(CompactImport::reusing(size, words, self.recycle.clone()))
    }
}

/// Compact decode mode and its shared staging budget.
#[derive(Clone)]
struct CompactReader {
    /// Only packed sources on this canvas are prefetched by the compact readers.
    size: [usize; 2],
    /// Allocations can return from the owning compute stream to any reader.
    pool: Arc<CompactPool>,
}

impl CompactReader {
    /// Prefetch a source when it fits the compact queue.
    /// # Errors
    /// Returns a named source or codec error.
    fn read(&self, path: &std::path::Path) -> Result<Option<Original>, String> {
        self.pool
            .take(self.size)
            .map_or_else(|| Ok(None), |staging| try_decode_compact(path, staging))
    }
}

/// Requests and results for one scoped file decode worker.
struct ReadAhead {
    /// Keep at most one request outstanding.
    requests: SyncSender<usize>,
    /// Return a decoded source, a deferred original, or an error in request order.
    ready: Receiver<Result<Option<Original>, String>>,
    /// Original requested but not yet taken by the job.
    pending: Option<usize>,
}

impl ReadAhead {
    /// Start a bounded optional worker, falling back to synchronous input if it cannot start.
    fn start<'scope, 'env>(
        scope: &'scope Scope<'scope, 'env>,
        paths: &'env [PathBuf],
        compact: Option<CompactReader>,
    ) -> Option<(Self, ScopedJoinHandle<'scope, ()>)> {
        let (requests, indices) = sync_channel(1);
        let (decoded, ready) = sync_channel(1);
        let worker = thread::Builder::new()
            .name("pancake-file-decode".to_owned())
            .spawn_scoped(scope, move || {
                let mut strip_buffer = Vec::new();
                while let Ok(index) = indices.recv() {
                    let result = paths
                        .get(index)
                        .map(PathBuf::as_path)
                        .ok_or_else(|| "stack input index out of range".to_owned())
                        .and_then(|path| {
                            compact.as_ref().map_or_else(
                                || decode_original(path, &mut strip_buffer).map(Some),
                                |reader| reader.read(path),
                            )
                        });
                    if decoded.send(result).is_err() {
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
    /// Compact staging used when inputs are read synchronously.
    compact: Option<CompactReader>,
    /// Each reader owns at most one pending source and its reusable decode buffer.
    readers: Vec<ReadAhead>,
    /// Integer fallback scratch for inputs deferred to the owning thread.
    fallback_buffer: Vec<u16>,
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
            _ => match (&self.compact, self.paths.get(index)) {
                (Some(reader), Some(path)) => reader.read(path),
                _ => Ok(None),
            },
        }?;
        let frame = if let Some(frame) = frame {
            frame
        } else {
            let path = self
                .paths
                .get(index)
                .ok_or("stack input index out of range")?;
            decode_original(path, &mut self.fallback_buffer)?
        };
        // A cached anchor can satisfy an earlier request outside this loader.
        // Release its worker result before scheduling the next sequential source.
        if let Some(reader) = self.reader(index)
            && reader.pending.is_some_and(|queued| queued < index)
        {
            let _skipped = reader
                .ready
                .recv()
                .map_err(|_| "prefetched file decoder stopped")?;
            reader.pending = None;
        }
        self.prefetch(index.saturating_add(self.readers.len()));
        Ok(frame)
    }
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
        let compact = compact_canvas.map(|size| CompactReader {
            size,
            pool: Arc::new(CompactPool::new(readers.saturating_add(1))),
        });
        let (readers, handles): (Vec<_>, Vec<_>) = (0..readers)
            .filter_map(|_| ReadAhead::start(scope, paths, compact.clone()))
            .unzip();
        let mut originals = Originals {
            paths,
            compact,
            readers,
            fallback_buffer: Vec::new(),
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
