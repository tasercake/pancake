//! Verified references to the ordered original captures of a saved result.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::registration::{Bounds, Resampling, Sampling, Transform};

use super::{Donor, MAX_ASSETS, check_label, rect_from};

/// Reading a portable asset and reopening its original are separate operations.
///
/// Used donors can be replayed directly from their lossless project assets. The
/// fingerprint of the captured file permits new edits after the source is moved.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OriginalCapture {
    /// Original display name without a filesystem path.
    pub name: String,
    /// SHA-256 of the captured file, if it could be read before saving.
    pub fingerprint: Option<[u8; 32]>,
    /// Reference-to-original map, before any repair-specific offset.
    pub transform: [[f32; 3]; 2],
    /// Additional homogeneous row when the applied geometry used perspective.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projective_transform: Option<[[f32; 3]; 3]>,
    /// Sampler used when the original covered the stack canvas.
    #[serde(default, skip_serializing_if = "Resampling::is_bilinear")]
    pub sampling: Resampling,
    /// Decoded project asset, when already available for painting.
    pub embedded: Option<Donor>,
}

impl OriginalCapture {
    /// Restore linked donor samples with their exact recorded geometry and filter.
    /// # Errors
    /// Returns invalid capture geometry.
    pub fn source_sampling(&self) -> Result<Sampling, String> {
        Ok((
            Transform::restore(self.transform, self.projective_transform)?,
            self.sampling,
        )
            .into())
    }
}

/// Capture order and normalization recipe of a project's automatic result.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureCatalog {
    /// Untrimmed first-frame origin and dimensions.
    pub canvas: [usize; 4],
    /// Alignment was off and unequal inputs were resampled to the first frame.
    pub resize_unregistered: bool,
    /// Bracket entries in capture order, including repetitions.
    pub originals: Vec<OriginalCapture>,
}

impl CaptureCatalog {
    /// Whether this linked capture used a separate unregistered resize.
    /// # Errors
    /// Returns invalid saved geometry.
    pub fn resizes_original(
        &self,
        original: &OriginalCapture,
        size: [usize; 2],
    ) -> Result<bool, String> {
        let canvas = self.canvas_bounds()?;
        let [[a, _, _], [_, d, _]] = original.transform;
        let historical_stretch = original.sampling.is_bilinear() && (a - d).abs() > f32::EPSILON;
        Ok(self.resize_unregistered
            && size != [canvas.width(), canvas.height()]
            && (canvas.matches_aspect(size) || historical_stretch))
    }

    /// Validate a reselected file before decoding it as a registered capture.
    ///
    /// # Errors
    /// Returns an invalid capture ordinal or a fingerprint mismatch.
    pub fn match_original(&self, index: usize, bytes: &[u8]) -> Result<&OriginalCapture, String> {
        self.match_fingerprint(index, fingerprint(bytes))
    }

    /// Locate an unlinked original by content, preferring its recorded filename on a tie.
    #[must_use]
    pub fn missing_original(&self, name: &str, digest: [u8; 32]) -> Option<usize> {
        let eligible = |capture: &OriginalCapture| {
            capture.embedded.is_none() && capture.fingerprint == Some(digest)
        };
        self.originals
            .iter()
            .position(|capture| capture.name == name && eligible(capture))
            .or_else(|| self.originals.iter().position(eligible))
    }

    /// Match an identity computed over a bounded file snapshot.
    /// # Errors
    /// Returns an invalid capture ordinal or a fingerprint mismatch.
    fn match_fingerprint(
        &self,
        index: usize,
        digest: [u8; 32],
    ) -> Result<&OriginalCapture, String> {
        let original = self
            .originals
            .get(index)
            .ok_or("Choose a captured frame.")?;
        let recorded = original.fingerprint.ok_or(
            "This original had no readable file to verify. Import it as an aligned donor.",
        )?;
        if digest != recorded {
            return Err(format!(
                "The selected file differs from original frame {} · {}.",
                index.saturating_add(1),
                original.name
            ));
        }
        Ok(original)
    }

    /// Verify and decode a file without loading a large encoded TIFF into memory.
    ///
    /// Embedded donors are verified without allocating another raster.
    /// # Errors
    /// Returns an invalid capture link, unreadable image, or changed source.
    #[cfg(not(target_family = "wasm"))]
    pub fn open_original(
        &self,
        index: usize,
        path: &std::path::Path,
    ) -> Result<(&OriginalCapture, Option<crate::image_io::RgbImage>), String> {
        let candidate = self
            .originals
            .get(index)
            .ok_or("Choose a captured frame.")?;
        if candidate.embedded.is_some() {
            let original = self.match_fingerprint(index, fingerprint_file(path)?)?;
            return Ok((original, None));
        }
        let (image, _) = decode_capture_file(path, &candidate.name, |digest| {
            self.match_fingerprint(index, digest).map(|_| ())
        })?;
        Ok((candidate, Some(image)))
    }

    /// Recreate the shared registration geometry from its checked descriptor.
    ///
    /// # Errors
    /// Returns an invalid coordinate extent.
    pub fn canvas_bounds(&self) -> Result<Bounds, String> {
        rect_from(self.canvas)
    }

    /// Reject incompatible catalogs before opening referenced image assets.
    ///
    /// # Errors
    /// Returns invalid canvas placement, a donor reference, or capture metadata.
    pub(super) fn validate(&self, crop: Bounds, assets: usize) -> Result<(), String> {
        let canvas = self.canvas_bounds()?;
        if super::intersection(crop, canvas) != Some(crop)
            || self.originals.is_empty()
            || self.originals.len() >= MAX_ASSETS
        {
            return Err("Invalid original capture geometry or count.".into());
        }
        for original in &self.originals {
            check_label(&original.name)?;
            if original.name.contains(['/', '\\']) || matches!(original.name.as_str(), "." | "..") {
                return Err("Invalid path in the original capture catalog.".into());
            }
            if original.embedded.is_some_and(|id| id == 0 || id >= assets) {
                return Err("The original capture references a missing donor.".into());
            }
            let _inverse = original
                .source_sampling()?
                .transform
                .validate_canvas(canvas)?
                .inverse()?;
        }
        Ok(())
    }
}

/// Identify the exact encoded capture, including its orientation and profile.
#[must_use]
pub fn fingerprint(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// Hash a captured file without allocating its full encoded stream.
///
/// # Errors
/// Returns file access or read errors.
#[cfg(not(target_family = "wasm"))]
pub fn fingerprint_file(path: &std::path::Path) -> Result<[u8; 32], String> {
    if !std::fs::metadata(path)
        .map_err(|error| error.to_string())?
        .is_file()
    {
        return Err("Expected a regular capture file.".into());
    }
    let mut input = std::fs::File::open(path).map_err(|error| error.to_string())?;
    let mut fingerprint = Sha256::new();
    let _read = std::io::copy(&mut input, &mut fingerprint).map_err(|error| error.to_string())?;
    Ok(fingerprint.finalize().into())
}

/// Limit large native capture snapshots independently of the raster dimensions.
#[cfg(not(target_family = "wasm"))]
const MAX_NATIVE_CAPTURE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Verify the bytes used by the decoder and preserve the exact capture fingerprint.
///
/// Small originals retain the in-memory path. Larger ones use a bounded
/// temporary file so the same measured bytes are decoded even if the source
/// is replaced concurrently.
/// # Errors
/// Returns a size, integrity, I/O, or codec failure.
#[cfg(not(target_family = "wasm"))]
pub fn decode_capture_file(
    path: &std::path::Path,
    name: &str,
    verify: impl FnOnce([u8; 32]) -> Result<(), String>,
) -> Result<(crate::image_io::RgbImage, [u8; 32]), String> {
    decode_capture_with_limit(
        crate::image_io::open_regular(path)?,
        name,
        u64::from(crate::image_io::MAX_ENCODED_BYTES),
        verify,
    )
}

/// Choose the snapshot representation before copying any original bytes.
/// # Errors
/// Returns an inaccessible or oversized capture, integrity failure, or invalid image.
#[cfg(not(target_family = "wasm"))]
fn decode_capture_with_limit(
    input: std::fs::File,
    name: &str,
    memory_bytes: u64,
    verify: impl FnOnce([u8; 32]) -> Result<(), String>,
) -> Result<(crate::image_io::RgbImage, [u8; 32]), String> {
    use std::io::{Read as _, Seek as _, Write as _};

    let length = input.metadata().map_err(|error| error.to_string())?.len();
    if length > MAX_NATIVE_CAPTURE_BYTES {
        return Err("The original exceeds the native capture size limit.".into());
    }
    if length <= memory_bytes {
        let mut bytes = Vec::new();
        let read = input
            .take(memory_bytes.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|error| error.to_string())?;
        if u64::try_from(read).map_err(|error| error.to_string())? > memory_bytes {
            return Err(
                "The original grew while it was being opened. Retry with a stable file.".into(),
            );
        }
        let digest = fingerprint(&bytes);
        verify(digest)?;
        return crate::image_io::decode_bytes(name, bytes).map(|image| (image, digest));
    }
    let mut input = input.take(MAX_NATIVE_CAPTURE_BYTES + 1);
    let mut output = tempfile::tempfile().map_err(|error| error.to_string())?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 8192];
    loop {
        let count = input.read(&mut buffer).map_err(|error| error.to_string())?;
        if count == 0 {
            break;
        }
        if input.limit() == 0 {
            return Err("The original exceeds the native capture size limit.".into());
        }
        let block = buffer.get(..count).ok_or("Invalid capture block length.")?;
        hash.update(block);
        output.write_all(block).map_err(|error| error.to_string())?;
    }
    let digest = hash.finalize().into();
    verify(digest)?;
    output.rewind().map_err(|error| error.to_string())?;
    crate::image_io::decode_snapshot(output, name).map(|image| (image, digest))
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use std::io::{Seek as _, Write as _};

    use super::{decode_capture_with_limit, fingerprint};
    use crate::image_io::decode_bytes;

    /// Disk-backed original admission preserves the digest and sample values.
    /// # Errors
    /// Returns a failed fixture, snapshot, or comparison.
    #[test]
    fn spooled_capture_verifies_the_bytes_it_decodes() -> Result<(), Box<dyn std::error::Error>> {
        let original = include_bytes!("../../../assets/quickstart/focus-far.png");
        let mut file = tempfile::tempfile()?;
        file.write_all(original)?;
        file.rewind()?;
        let name = "sample.png";
        let expected = fingerprint(original);
        let (decoded, digest) = decode_capture_with_limit(file, name, 64, |observed| {
            if observed != expected {
                return Err("The verified snapshot fingerprint changed.".into());
            }
            Ok(())
        })?;
        let comparison = decode_bytes(name, original.to_vec())?;
        if digest != expected || decoded.samples() != comparison.samples() {
            return Err("Seekable native decoding changed the original samples.".into());
        }
        Ok(())
    }

    /// Integrity is checked before a spooled capture can reach the image decoder.
    /// # Errors
    /// Returns an incorrectly admitted capture or an I/O error.
    #[test]
    fn a_spooled_capture_can_be_refused_before_codec_use() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut file = tempfile::tempfile()?;
        file.write_all(b"invalid photo bytes")?;
        file.rewind()?;
        let rejected =
            decode_capture_with_limit(file, "corrupt.png", 4, |_| Err("Changed capture.".into()));
        if !matches!(rejected, Err(message) if message == "Changed capture.") {
            return Err("The native relink opened an unmatched capture.".into());
        }
        Ok(())
    }
}
