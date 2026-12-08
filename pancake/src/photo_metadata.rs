//! Small, safe subset of reference photo metadata for derived image delivery.

use std::collections::BTreeMap;
use std::io::{Cursor, Read, Seek, Write};

use serde::{Deserialize, Serialize};
use tiff::decoder::{Decoder, IfdDecoder, Limits};
use tiff::encoder::{DirectoryEncoder, TiffEncoder, TiffKindStandard};
use tiff::tags::{Tag, Type, ValueBuffer};

/// Reference attributes that still describe a merged photo.
const FIELDS: [Tag; 5] = [
    Tag::Make,
    Tag::Model,
    Tag::DateTime,
    Tag::Artist,
    Tag::Copyright,
];
/// Capture timestamp in the EXIF subdirectory.
const CAPTURED: Tag = Tag::Unknown(0x9003);
/// Bound accepted metadata strings independently of the image size.
const FIELD_BYTES: usize = 1024;

/// Safe capture and authorship metadata. Raw edits, private fields, GPS, and source geometry are omitted.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub(super) struct PhotoMetadata {
    /// Only the photo fields explicitly supported for derived images.
    fields: BTreeMap<u16, String>,
    /// Original capture time as recorded in the EXIF capture directory.
    captured: Option<String>,
}

impl PhotoMetadata {
    /// Whether output metadata needs to be written.
    pub(super) fn is_empty(&self) -> bool {
        self.fields.is_empty() && self.captured.is_none()
    }

    /// Extract bounded photo fields from a native or tiled TIFF.
    pub(super) fn from_tiff<R: Read + Seek>(decoder: Decoder<R>) -> Self {
        let mut limits = Limits::default();
        limits.ifd_value_size = 4096;
        limits.decoding_buffer_size = limits.ifd_value_size;
        let mut decoder = decoder.with_limits(limits);
        let mut main = decoder.image_ifd();
        let fields = FIELDS
            .into_iter()
            .filter_map(|tag| text_from_ifd(&mut main, tag).map(|value| (tag.to_u16(), value)))
            .collect();
        let mut main = decoder.image_ifd();
        let subdir = main
            .find_tag(Tag::ExifDirectory)
            .ok()
            .flatten()
            .and_then(|tag| tag.into_ifd_pointer().ok());
        let captured = subdir.and_then(|ptr| {
            let dir = decoder.read_directory(ptr).ok()?;
            text_from_ifd(&mut decoder.read_directory_tags(&dir), CAPTURED)
        });
        Self { fields, captured }
    }

    /// Parse a JPEG or PNG's TIFF-format EXIF header without requiring a TIFF raster.
    pub(super) fn from_exif(exif: &[u8]) -> Self {
        let bytes = exif.strip_prefix(b"Exif\0\0").unwrap_or(exif);
        let little = match bytes.get(..4) {
            Some(b"II*\0") => true,
            Some(b"MM\0*") => false,
            _ => return Self::default(),
        };
        let read_u16 = |offset: usize| -> Option<u16> {
            let word: [u8; 2] = bytes.get(offset..offset.checked_add(2)?)?.try_into().ok()?;
            Some(if little {
                u16::from_le_bytes(word)
            } else {
                u16::from_be_bytes(word)
            })
        };
        let read_u32 = |offset: usize| -> Option<usize> {
            let word: [u8; 4] = bytes.get(offset..offset.checked_add(4)?)?.try_into().ok()?;
            usize::try_from(if little {
                u32::from_le_bytes(word)
            } else {
                u32::from_be_bytes(word)
            })
            .ok()
        };
        let Some(ifd) = read_u32(4) else {
            return Self::default();
        };
        let entries = |ifd| {
            let count = usize::from(read_u16(ifd).unwrap_or_default());
            (0..count.min(4096)).filter_map(move |index| {
                let entry = ifd.checked_add(2)?.checked_add(index.checked_mul(12)?)?;
                Some((
                    read_u16(entry)?,
                    read_u16(entry.checked_add(2)?)?,
                    read_u32(entry.checked_add(4)?)?,
                    entry.checked_add(8)?,
                ))
            })
        };
        let ascii = |ifd, tag: Tag| {
            let (_, _, length, slot) = entries(ifd).find(|&(id, kind, n, _)| {
                id == tag.to_u16() && kind == 2 && (1..=FIELD_BYTES).contains(&n)
            })?;
            let from = if length <= 4 { slot } else { read_u32(slot)? };
            clean(bytes.get(from..from.checked_add(length)?)?)
        };
        let fields = FIELDS
            .into_iter()
            .filter_map(|tag| ascii(ifd, tag).map(|value| (tag.to_u16(), value)))
            .collect();
        let captured = entries(ifd)
            .find(|&(id, kind, count, _)| {
                id == Tag::ExifDirectory.to_u16() && matches!(kind, 4 | 13) && count == 1
            })
            .and_then(|(_, _, _, slot)| ascii(read_u32(slot)?, CAPTURED));
        Self { fields, captured }
    }

    /// Build only the capture subdirectory of a derived image, if needed.
    /// # Errors
    /// Returns a TIFF metadata encoding or write error.
    pub(super) fn write_capture(
        &self,
        encoder: &mut TiffEncoder<impl Write + Seek>,
    ) -> Result<Option<u32>, String> {
        let Some(value) = self.captured.as_deref().filter(|value| valid(value)) else {
            return Ok(None);
        };
        let mut directory = encoder.extra_directory().map_err(reason)?;
        directory.write_tag(CAPTURED, value).map_err(reason)?;
        let offset = directory.finish_with_offsets().map_err(reason)?;
        Ok(Some(offset.offset))
    }

    /// Write only whitelisted tags to the output's own main directory.
    /// # Errors
    /// Returns a TIFF metadata encoding or write error.
    pub(super) fn write(
        &self,
        directory: &mut DirectoryEncoder<'_, impl Write + Seek, TiffKindStandard>,
        capture: Option<u32>,
    ) -> Result<(), String> {
        for tag in FIELDS {
            if let Some(value) = self.fields.get(&tag.to_u16()).filter(|value| valid(value)) {
                directory.write_tag(tag, value.as_str()).map_err(reason)?;
            }
        }
        if let Some(offset) = capture {
            directory
                .write_tag(Tag::ExifDirectory, offset)
                .map_err(reason)?;
        }
        Ok(())
    }

    /// Build the small EXIF packet for PNG and JPEG with a fresh offset table.
    /// # Errors
    /// Returns a TIFF metadata encoding or write error.
    pub(super) fn exif(&self) -> Result<Option<Vec<u8>>, String> {
        if self.is_empty() {
            return Ok(None);
        }
        let mut bytes = Cursor::new(Vec::new());
        let mut encoder = TiffEncoder::new(&mut bytes).map_err(reason)?;
        let capture = self.write_capture(&mut encoder)?;
        let mut directory = encoder.image_directory().map_err(reason)?;
        self.write(&mut directory, capture)?;
        directory.finish().map_err(reason)?;
        Ok(Some(bytes.into_inner()))
    }
}

/// Read an ASCII field through the codec's bounded value reader.
fn text_from_ifd(directory: &mut IfdDecoder<'_>, tag: Tag) -> Option<String> {
    let mut buffer = ValueBuffer::empty(Type::ASCII);
    let _found = directory.find_tag_buf(tag, &mut buffer).ok().flatten()?;
    (buffer.data_type() == Type::ASCII)
        .then(|| clean(buffer.as_bytes()))
        .flatten()
}

/// Normalize NUL-terminated ASCII without retaining raw binary values.
fn clean(bytes: &[u8]) -> Option<String> {
    let value = std::str::from_utf8(bytes).ok()?.trim_end_matches('\0');
    valid(value).then(|| value.to_owned())
}

/// Validate tag payloads at both decoder and writer boundaries.
fn valid(value: &str) -> bool {
    (1..=FIELD_BYTES).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte == b' ' || byte.is_ascii_graphic())
}

/// Keep codec diagnostics intact in the job's recoverable error type.
fn reason(error: impl std::fmt::Display) -> String {
    error.to_string()
}
