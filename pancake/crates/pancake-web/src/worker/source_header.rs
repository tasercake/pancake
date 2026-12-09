//! Header-only admission for browser-owned capture files.

use std::io::{self, BufReader, Cursor, Read, Seek, SeekFrom};

use js_sys::Uint8Array;
use pancake::image_io::{MAX_ENCODED_BYTES, inspect_raster_dimensions};
use wasm_bindgen_futures::JsFuture;
use web_sys::{File, FileReaderSync};

/// Read JPEG and PNG headers with one asynchronous file request.
const INITIAL_BYTES: u32 = 64 * 1024;

/// Budget for seekable TIFF directory reads, including the buffered reader.
const TIFF_HEADER_BYTES: usize = 128 * 1024;

/// Read supported raster dimensions with no pixel decoding.
#[expect(
    clippy::future_not_send,
    reason = "Metadata reads use the browser worker's File and Blob promises"
)]
pub(super) async fn dimensions(file: &File) -> Option<[usize; 2]> {
    let chunk = file
        .slice_with_f64_and_f64(0.0, f64::from(INITIAL_BYTES))
        .ok()?;
    let buffer = JsFuture::from(chunk.array_buffer()).await.ok()?;
    let prefix = Uint8Array::new(&buffer).to_vec();
    let name = file.name();
    if let Ok(Some(size)) = inspect_raster_dimensions(&name, Cursor::new(&prefix)) {
        return Some(size);
    }
    if matches!(
        prefix.get(..4),
        Some(b"II*\0" | b"MM\0*" | b"II+\0" | b"MM\0+")
    ) {
        // TIFF directory entries can precede or follow their pixel payload.
        let reader = BufReader::new(TiffHeader::new(file)?);
        return inspect_raster_dimensions(&name, reader).ok().flatten();
    }
    None
}

/// Read small sections at directory offsets without materializing the source.
struct TiffHeader<'a> {
    /// Browser file retained by the numerical worker.
    file: &'a File,
    /// Bounded synchronous worker-local blob reads.
    reader: FileReaderSync,
    /// Current byte position within the source.
    position: u32,
    /// Encoded file length, already bounded by the job's admission.
    length: u32,
    /// Total unread metadata budget across repeated seeks.
    remaining: usize,
}

impl<'a> TiffHeader<'a> {
    /// Refuse unsupported blob sizes before converting browser length to an integer.
    fn new(file: &'a File) -> Option<Self> {
        let length = file.size().to_string().parse::<u32>().ok()?;
        if length > MAX_ENCODED_BYTES {
            return None;
        }
        Some(Self {
            file,
            reader: FileReaderSync::new().ok()?,
            position: 0,
            length,
            remaining: TIFF_HEADER_BYTES,
        })
    }
}

impl Read for TiffHeader<'_> {
    /// Copy exactly the requested bounded metadata window.
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if self.position >= self.length || self.remaining == 0 || output.is_empty() {
            return Ok(0);
        }
        let count = u32::try_from(output.len().min(self.remaining)).map_err(io::Error::other)?;
        let end = self.position.saturating_add(count).min(self.length);
        let blob = self
            .file
            .slice_with_f64_and_f64(f64::from(self.position), f64::from(end))
            .map_err(|_| io::Error::other("Could not access TIFF header bytes."))?;
        let bytes = self
            .reader
            .read_as_array_buffer(&blob)
            .map_err(|_| io::Error::other("Could not read TIFF header bytes."))?;
        let bytes = Uint8Array::new(&bytes);
        let count = usize::try_from(bytes.length()).map_err(io::Error::other)?;
        let target = output
            .get_mut(..count)
            .filter(|_| count <= self.remaining)
            .ok_or_else(|| io::Error::other("Browser returned an oversized TIFF header slice."))?;
        bytes.copy_to(target);
        self.position = self.position.saturating_add(bytes.length());
        self.remaining = self.remaining.saturating_sub(count);
        Ok(count)
    }
}

impl Seek for TiffHeader<'_> {
    /// Follow TIFF header addresses without reading intervening source pixels.
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        let position = match position {
            SeekFrom::Start(offset) => i128::from(offset),
            SeekFrom::End(offset) => i128::from(self.length).saturating_add(i128::from(offset)),
            SeekFrom::Current(offset) => {
                i128::from(self.position).saturating_add(i128::from(offset))
            }
        };
        self.position = u32::try_from(position).map_err(io::Error::other)?;
        Ok(u64::from(self.position))
    }
}
