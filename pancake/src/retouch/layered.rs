//! Adobe `ImageSourceData` and ordinary RGB16 TIFF publication.

use std::borrow::Cow;
use std::io::{Seek, Write};

use flate2::{Compression, write::ZlibEncoder};
use tiff::encoder::{TiffEncoder, TiffValue, colortype::RGB16};
use tiff::tags::{Tag, Type};

use crate::image_io::RgbImage;
use crate::registration::Bounds;

use super::{Document, OPAQUE, View, axes, mask};

/// Lay out a conservative upper bound before admitting a TIFF layer payload.
const MAX_LAYER_BYTES: usize = 384 * 1024 * 1024;
/// Adobe TIFF image source tag containing native Photoshop layer and mask records.
const IMAGE_SOURCE_DATA: u16 = 37724;

/// One cropped layer record accompanied by its encoded control and color planes.
#[derive(Debug)]
struct Patch {
    /// Origin and extents relative to the exported crop.
    placement: [i32; 4],
    /// Pascal label for compatible readers.
    label: Vec<u8>,
    /// Byte preserving original layer visibility.
    flags: u8,
    /// Alpha, RGB, and optional editable mask data.
    planes: Vec<(i16, Vec<u8>)>,
}

impl Document {
    /// Write an RGB16 TIFF and Photoshop `Lr16` layer records.
    ///
    /// Destination-dependent operations are rendered to raster patches with
    /// editable original masks. The ordinary TIFF image is the exact merged revision.
    ///
    /// # Errors
    /// Rejects unsupported sizes, incomplete project data, or encoder failures.
    pub fn write_layered_tiff(&self, output: impl Write + Seek) -> Result<(), String> {
        let data = layer_data(self)?;
        let image = self.render()?;
        let mut tiff = TiffEncoder::new(output).map_err(reason)?;
        let capture = image.metadata.write_capture(&mut tiff)?;
        let mut writer = tiff
            .new_image::<RGB16>(
                u32::try_from(image.width()).map_err(reason)?,
                u32::try_from(image.height()).map_err(reason)?,
            )
            .map_err(reason)?;
        writer
            .encoder()
            .write_tag(Tag::Unknown(IMAGE_SOURCE_DATA), OpaqueBytes(&data))
            .map_err(reason)?;
        if let Some(profile) = image.icc_profile() {
            writer
                .encoder()
                .write_tag(Tag::IccProfile, profile)
                .map_err(reason)?;
        }
        image.metadata.write(writer.encoder(), capture)?;
        let mut samples = image.samples().iter().copied();
        loop {
            let count = usize::try_from(writer.next_strip_sample_count()).map_err(reason)?;
            if count == 0 {
                break;
            }
            let strip: Vec<_> = samples.by_ref().take(count).map(mask::coverage).collect();
            writer.write_strip(&strip).map_err(reason)?;
        }
        writer.finish().map_err(reason)
    }
}

/// Mark tag payload as UNDEFINED, as required by the TIFF technical note.
struct OpaqueBytes<'a>(&'a [u8]);

impl TiffValue for OpaqueBytes<'_> {
    const BYTE_LEN: u8 = 1;
    const FIELD_TYPE: Type = Type::UNDEFINED;

    /// Length of the byte-oriented Photoshop records.
    fn count(&self) -> usize {
        self.0.len()
    }

    /// Supply raw bytes rather than interpreting them as image samples.
    fn data(&self) -> Cow<'_, [u8]> {
        Cow::Borrowed(self.0)
    }
}

/// Collect clipped layers and put the topmost patch first in the layer record.
///
/// # Errors
/// Returns invalid layer geometry or an oversized TIFF payload.
fn layer_data(document: &Document) -> Result<Vec<u8>, String> {
    let crop = document.crop();
    let mut patches = Vec::new();
    let mut cost = crop.width().saturating_mul(crop.height()).saturating_mul(6);
    for (index, layer) in document.layers().iter().enumerate().rev() {
        let Some(bounds) = layer.mask.occupied_bounds() else {
            continue;
        };
        cost = cost.saturating_add(
            bounds
                .width()
                .saturating_mul(bounds.height())
                .saturating_mul(10),
        );
        if cost > MAX_LAYER_BYTES || patches.len() >= 128 {
            return Err("Layered TIFF exceeds its layer budget. Save the Pancake project or a flattened image.".into());
        }
        let rendered = document.render_region(bounds, View::Through(index))?;
        let selection = {
            let (cols, rows) = axes(bounds);
            rows.flat_map(move |y| cols.clone().map(move |x| layer.mask.at(x, y)))
        };
        let alpha = selection
            .clone()
            .map(|value| if value > 0 { OPAQUE } else { 0 });
        let mut planes = vec![(-1, plane(alpha)?), (-2, plane(selection)?)];
        planes.extend(rgb_planes(&rendered.image)?);
        patches.push(Patch {
            placement: relative(bounds, crop)?,
            label: pascal_name(&layer.name),
            flags: if layer.visible { 0 } else { 2 },
            planes,
        });
    }
    if cost > MAX_LAYER_BYTES {
        return Err("The automatic image exceeds the layered TIFF budget.".into());
    }
    patches.push(Patch {
        placement: relative(crop, crop)?,
        label: pascal_name("Original stack"),
        flags: 0,
        planes: rgb_planes(document.base()?)?,
    });
    let mut body = Vec::new();
    body.extend(i16::try_from(patches.len()).map_err(reason)?.to_ne_bytes());
    for patch in &patches {
        patch.record(&mut body)?;
    }
    for patch in patches {
        for (_, plane) in patch.planes {
            body.extend(plane);
        }
    }
    let mut data = b"Adobe Photoshop Document Data Block\0".to_vec();
    data.extend(fourcc(*b"8BIM"));
    data.extend(fourcc(*b"Lr16"));
    data.extend(u32::try_from(body.len()).map_err(reason)?.to_ne_bytes());
    data.extend(body);
    while !data.len().is_multiple_of(4) {
        data.push(0);
    }
    Ok(data)
}

impl Patch {
    /// Write one layer header with lengths and optional disabled user mask.
    ///
    /// # Errors
    /// Returns a layer record or channel length overflow.
    fn record(&self, output: &mut Vec<u8>) -> Result<(), String> {
        for offset in self.placement {
            output.extend(offset.to_ne_bytes());
        }
        output.extend(
            u16::try_from(self.planes.len())
                .map_err(reason)?
                .to_ne_bytes(),
        );
        for (channel, plane) in &self.planes {
            output.extend(channel.to_ne_bytes());
            output.extend(u32::try_from(plane.len()).map_err(reason)?.to_ne_bytes());
        }
        output.extend(fourcc(*b"8BIM"));
        output.extend(fourcc(*b"norm"));
        output.extend([255, 0, self.flags, 0]);
        let mut extra = Vec::new();
        if self.planes.iter().any(|(channel, _)| *channel == -2) {
            extra.extend(20_u32.to_ne_bytes());
            for offset in self.placement {
                extra.extend(offset.to_ne_bytes());
            }
            // Retain the supplied alpha as an editable user mask. The baked
            // layer already applies its strength so the user mask starts disabled.
            extra.extend([0, 2, 0, 0]);
        } else {
            extra.extend(0_u32.to_ne_bytes());
        }
        extra.extend(0_u32.to_ne_bytes());
        extra.extend(&self.label);
        output.extend(u32::try_from(extra.len()).map_err(reason)?.to_ne_bytes());
        output.extend(extra);
        Ok(())
    }
}

/// Convert layer bounds to top/left/bottom/right relative to the main TIFF.
///
/// # Errors
/// Rejects unrepresentable coordinates.
fn relative(rect: Bounds, crop: Bounds) -> Result<[i32; 4], String> {
    let x = rect.x().saturating_sub(crop.x());
    let y = rect.y().saturating_sub(crop.y());
    Ok([
        i32::try_from(y).map_err(reason)?,
        i32::try_from(x).map_err(reason)?,
        i32::try_from(y.saturating_add(rect.height())).map_err(reason)?,
        i32::try_from(x.saturating_add(rect.width())).map_err(reason)?,
    ])
}

/// Encode three separately compressed color planes.
///
/// # Errors
/// Returns a channel conversion or compression error.
fn rgb_planes(image: &RgbImage) -> Result<Vec<(i16, Vec<u8>)>, String> {
    [0_i16, 1, 2]
        .into_iter()
        .map(|channel| {
            let index = usize::try_from(channel).map_err(reason)?;
            let samples = image
                .samples()
                .as_chunks::<3>()
                .0
                .iter()
                .filter_map(|sample| sample.get(index));
            Ok((channel, plane(samples.copied().map(mask::coverage))?))
        })
        .collect()
}

/// ZIP channel mode with byte-preserving big-endian 16-bit image samples.
///
/// # Errors
/// Returns a ZIP encoding error.
fn plane(values: impl Iterator<Item = u16>) -> Result<Vec<u8>, String> {
    let mut stream = ZlibEncoder::new(2_u16.to_ne_bytes().to_vec(), Compression::fast());
    for value in values {
        stream.write_all(&value.to_be_bytes()).map_err(reason)?;
    }
    stream.finish().map_err(reason)
}

/// Length-prefixed name padded to a multiple of four bytes.
fn pascal_name(name: &str) -> Vec<u8> {
    let ascii: Vec<_> = name
        .chars()
        .map(|character| {
            if character.is_ascii() {
                u8::try_from(u32::from(character)).unwrap_or(b'?')
            } else {
                b'?'
            }
        })
        .take(240)
        .collect();
    let mut name = vec![u8::try_from(ascii.len()).unwrap_or_default()];
    name.extend(ascii);
    name.resize(name.len().next_multiple_of(4), 0);
    name
}

/// TIFF-native byte order for Photoshop `FourCC` values.
const fn fourcc(bytes: [u8; 4]) -> [u8; 4] {
    u32::from_be_bytes(bytes).to_ne_bytes()
}

/// Preserve the encoder's diagnostic at the application boundary.
fn reason(error: impl std::fmt::Display) -> String {
    error.to_string()
}
