//! Typed export and project publication for a committed retouch revision.

use std::ffi::OsStr;
use std::io::{Seek, Write};
use std::path::Path;
#[cfg(not(target_family = "wasm"))]
use std::path::PathBuf;

use crate::config::BitDepth;
use crate::image_io::ExportFormat;
#[cfg(not(target_family = "wasm"))]
use crate::image_io::PreparedExport;
use crate::result_export::{self, EncodedBytes, MAX_ENCODED_BYTES};

use super::{Editor, MAX_PROJECT_BYTES};

/// The exact retouch artifact chosen before selecting a destination.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Artifact {
    /// The visible edited revision flattened into a standard image.
    Image {
        /// Photo encoder selected in the export sheet.
        format: ExportFormat,
        /// Integer channel depth for TIFF and PNG. `OpenEXR` writes 32-bit floats.
        depth: BitDepth,
        /// JPEG quality percentage.
        quality: u8,
    },
    /// An RGB16 composite and editable Photoshop layer and mask records.
    LayeredTiff,
    /// A TAR of float TIFF patches, grayscale PNG masks, and placement metadata.
    PatchBundle,
    /// The current selection as a 16-bit grayscale mask.
    SelectionMask,
    /// A named repair's mask from the exact revision captured by the caller.
    LayerMask {
        /// Ordinal of the layer within the addressed revision.
        index: u16,
    },
    /// The editable revision graph and the project's lossless assets.
    Project {
        /// Require all cataloged originals to have embedded donor assets.
        portable: bool,
    },
}

impl Artifact {
    /// Preferred suffix, accepted suffixes, and MIME type identify the same bytes.
    const fn file_type(self) -> (&'static str, &'static [&'static str], &'static str) {
        match self {
            Self::Image { format, .. } => format.file_type(),
            Self::LayeredTiff => ExportFormat::Tiff.file_type(),
            Self::PatchBundle => ("tar", &["tar"], "application/x-tar"),
            Self::SelectionMask | Self::LayerMask { .. } => ExportFormat::Png.file_type(),
            Self::Project { .. } => ("pancake", &["pancake"], "application/octet-stream"),
        }
    }

    /// Preferred suffix without its leading period.
    #[must_use]
    pub const fn suffix(self) -> &'static str {
        self.file_type().0
    }

    /// Set of suffixes that correctly identify this artifact, preferred first.
    #[must_use]
    pub const fn suffixes(self) -> &'static [&'static str] {
        self.file_type().1
    }

    /// Browser media type for the chosen encoder.
    #[must_use]
    pub const fn mime(self) -> &'static str {
        self.file_type().2
    }

    /// Validate the requested format options independently of a destination.
    /// # Errors
    /// Returns invalid precision or quality for a photo.
    pub fn validate(self) -> Result<(), String> {
        if let Self::Image {
            format,
            depth,
            quality,
        } = self
        {
            result_export::Artifact::Image {
                format,
                depth,
                quality,
            }
            .validate()?;
        }
        Ok(())
    }

    /// Require that the file name identify the chosen encoder.
    /// # Errors
    /// Returns invalid encoder settings or an absent or incompatible suffix.
    pub fn validate_path(self, path: &Path) -> Result<(), String> {
        self.validate()?;
        let extension = path.extension().and_then(OsStr::to_str).unwrap_or_default();
        if self
            .suffixes()
            .iter()
            .any(|suffix| extension.eq_ignore_ascii_case(suffix))
        {
            Ok(())
        } else {
            Err(format!(
                "The file name {} must end in .{} for this export.",
                path.display(),
                self.suffix()
            ))
        }
    }

    /// Apply the shared browser export cap while preserving the workfile format limit.
    const fn encoded_limit(self) -> usize {
        if matches!(self, Self::Project { .. }) {
            MAX_PROJECT_BYTES
        } else {
            MAX_ENCODED_BYTES
        }
    }
}

/// Encode a Retouch artifact into bounded bytes for delivery by the host.
///
/// Progress reports encoding boundaries and returning false cancels the operation.
/// Link all original captures before requesting a portable project.
/// # Errors
/// Returns invalid format options, unavailable data, a resource limit,
/// cancellation, or an encoder failure.
pub fn encode(
    editor: &Editor,
    artifact: Artifact,
    progress: impl FnMut(u32, u32) -> bool,
) -> Result<Vec<u8>, String> {
    artifact.validate()?;
    let mut output = EncodedBytes::new(artifact.encoded_limit());
    encode_into(&mut output, editor, artifact, progress)?;
    Ok(output.into_inner())
}

/// Stage an artifact beside its destination without modifying an existing file.
///
/// The caller chooses no-clobber or explicit replacement at publication time.
/// Link all original captures before requesting a portable project.
/// # Errors
/// Returns a mismatched name, invalid destination, protected alias, invalid
/// artifact, missing original or mask, cancellation, or encoding error.
#[cfg(not(target_family = "wasm"))]
pub fn prepare(
    editor: &Editor,
    artifact: Artifact,
    path: &Path,
    sources: &[PathBuf],
    progress: impl FnMut(u32, u32) -> bool,
) -> Result<PreparedExport, String> {
    artifact.validate_path(path)?;
    PreparedExport::stage(path, sources, None, |output| {
        encode_into(output, editor, artifact, progress)
    })
}

/// Write one complete immutable revision through the chosen Retouch codec.
/// # Errors
/// Returns cancellation, incomplete portable capture links, or a codec failure.
fn encode_into(
    output: &mut (impl Write + Seek),
    editor: &Editor,
    artifact: Artifact,
    mut progress: impl FnMut(u32, u32) -> bool,
) -> Result<(), String> {
    checkpoint(&mut progress, 0)?;
    let document = editor.document();
    match artifact {
        Artifact::Image {
            format,
            depth,
            quality,
        } => {
            let image = document.render()?;
            format.encode(output, &image, depth, quality)?;
        }
        Artifact::LayeredTiff => document.write_layered_tiff(output)?,
        Artifact::PatchBundle => document.write_patch_bundle(output)?,
        Artifact::SelectionMask => editor.export_selection(output)?,
        Artifact::LayerMask { index } => document
            .layers()
            .get(usize::from(index))
            .ok_or("This revision has no matching layer mask.")?
            .mask
            .write_png(output)?,
        Artifact::Project { portable } => {
            if portable
                && document.capture_catalog().is_some_and(|catalog| {
                    catalog
                        .originals
                        .iter()
                        .any(|capture| capture.embedded.is_none())
                })
            {
                return Err(
                    "Relink all original captures before saving a portable project.".into(),
                );
            }
            document.write_project(output)?;
        }
    }
    checkpoint(&mut progress, 1)
}

/// Abort before starting or releasing encoded output to a publisher.
/// # Errors
/// Returns cancellation if the caller declines to continue.
fn checkpoint(progress: &mut impl FnMut(u32, u32) -> bool, completed: u32) -> Result<(), String> {
    if progress(completed, 1) {
        Ok(())
    } else {
        Err("Export cancelled.".into())
    }
}
