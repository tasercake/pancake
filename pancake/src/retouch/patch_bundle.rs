//! Lossless raster patches and independent masks for external editors.

use std::io::{Cursor, Write};

use serde::Serialize;
use tiff::encoder::{TiffEncoder, colortype::RGB32Float};
use tiff::tags::Tag;

use crate::image_io::RgbImage;

use super::{Document, Encoding, View, rect_values};

/// Layout metadata for a set of already-resolved repair patches in layer order.
#[derive(Serialize)]
struct Bundle {
    /// Schema version of the patch interchange metadata.
    version: u16,
    /// Retained original region in first-frame coordinates.
    crop: [usize; 4],
    /// Current revision rendered into the archive.
    revision: usize,
    /// Encoding of the exported RGB samples.
    encoding: Encoding,
    /// Patches composited from bottom to top.
    layers: Vec<Placement>,
}

/// Placement relative to the automatic stack's reference grid.
#[derive(Serialize)]
struct Placement {
    /// Editable layer label.
    name: String,
    /// Origin and dimensions in first-frame pixel coordinates.
    bounds: [usize; 4],
    /// Whether to display this layer initially.
    visible: bool,
    /// Resolved RGB patch filename.
    patch: String,
    /// Original coverage mask filename.
    mask: String,
}

impl Document {
    /// Stream the resolved layers as floating-point TIFF patches and grayscale PNG masks.
    ///
    /// Every TIFF bakes the underlying visible layers and the current layer's
    /// opacity into its pixels. The PNG retains the original coverage for
    /// editing and supplying the patch's support, including thin feather edges.
    ///
    /// # Errors
    /// Returns malformed layer data, rendering, encoding, or archive errors.
    pub fn write_patch_bundle(&self, target: impl Write) -> Result<(), String> {
        let mut archive = tar::Builder::new(target);
        let mut manifest = Bundle {
            version: 1,
            crop: rect_values(self.crop()),
            revision: self.revision(),
            encoding: self.asset(0)?.encoding,
            layers: Vec::new(),
        };
        for (index, layer) in self.layers().iter().enumerate() {
            let Some(bounds) = layer.mask.occupied_bounds() else {
                continue;
            };
            let number = index.saturating_add(1);
            let patch = format!("{number:04}.tiff");
            let mask = format!("{number:04}.png");
            {
                let rendered = self.render_region(bounds, View::Through(index))?;
                let mut raster = Cursor::new(Vec::new());
                write_tiff(&rendered.image, &mut raster)?;
                append(&mut archive, &patch, &raster.into_inner())?;
            }
            let mut coverage = Vec::new();
            layer.mask.write_region_png(&mut coverage, bounds)?;
            append(&mut archive, &mask, &coverage)?;
            manifest.layers.push(Placement {
                name: layer.name.clone(),
                bounds: rect_values(bounds),
                visible: layer.visible,
                patch,
                mask,
            });
        }
        append(
            &mut archive,
            "manifest.json",
            &serde_json::to_vec_pretty(&manifest).map_err(reason)?,
        )?;
        archive.finish().map_err(reason)
    }
}

/// Write lossless extended-range RGB and its target ICC profile by strip.
///
/// # Errors
/// Returns invalid raster data or a TIFF encoding failure.
fn write_tiff(image: &RgbImage, output: impl Write + std::io::Seek) -> Result<(), String> {
    let mut tiff = TiffEncoder::new(output).map_err(reason)?;
    let mut raster = tiff
        .new_image::<RGB32Float>(
            u32::try_from(image.width()).map_err(reason)?,
            u32::try_from(image.height()).map_err(reason)?,
        )
        .map_err(reason)?;
    if let Some(profile) = image.icc_profile() {
        raster
            .encoder()
            .write_tag(Tag::IccProfile, profile)
            .map_err(reason)?;
    }
    raster.write_data(image.samples()).map_err(reason)
}

/// Write an entry with a deterministic, relative path and ordinary file permissions.
///
/// # Errors
/// Returns a malformed path, excessive file length, or archive write error.
fn append(archive: &mut tar::Builder<impl Write>, path: &str, data: &[u8]) -> Result<(), String> {
    let mut header = tar::Header::new_ustar();
    header.set_mode(0o644);
    header.set_size(u64::try_from(data.len()).map_err(reason)?);
    archive.append_data(&mut header, path, data).map_err(reason)
}

/// Preserve the encoder's diagnostic.
fn reason(error: impl std::fmt::Display) -> String {
    error.to_string()
}
