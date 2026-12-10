//! Exact retouch output types, safe destination handling, and delivery codecs.

use std::fs;
use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;

use pancake::config::BitDepth;
use pancake::image_io::{ExportFormat, RgbImage};
use pancake::registration::{Affine, Bounds};
use pancake::retouch::delivery::{Artifact, encode, prepare};
use pancake::retouch::{
    CaptureCatalog, Document, Editor, Input, Mask, Mode, OriginalCapture, Settings,
};

/// Shared assertion result for the on-disk encoders and I/O tests.
type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Canonical suffixes, accepted aliases, and bytes agree for each requested output.
/// # Errors
/// Returns a mismatched suffix, media type, or precision validation error.
#[test]
fn validates_exact_retouch_file_contract() -> TestResult {
    for (artifact, name, suffixes, mime) in [
        (photo(), "Edited.PNG", &["png"][..], "image/png"),
        (
            Artifact::LayeredTiff,
            "Layers.TIFF",
            &["tif", "tiff"],
            "image/tiff",
        ),
        (
            Artifact::PatchBundle,
            "Patches.TAR",
            &["tar"],
            "application/x-tar",
        ),
        (Artifact::SelectionMask, "Mask.PNG", &["png"], "image/png"),
        (
            Artifact::LayerMask { index: 0 },
            "Layer.PNG",
            &["png"],
            "image/png",
        ),
        (
            Artifact::Project { portable: false },
            "Revision.PANCAKE",
            &["pancake"],
            "application/octet-stream",
        ),
        (
            Artifact::Project { portable: true },
            "Portable.PANCAKE",
            &["pancake"],
            "application/octet-stream",
        ),
    ] {
        artifact.validate_path(Path::new(name))?;
        require(
            Some(&artifact.suffix()) == suffixes.first()
                && artifact.suffixes() == suffixes
                && artifact.mime() == mime
                && artifact.validate_path(Path::new("Retouch.jpg")).is_err()
                && artifact.validate_path(Path::new("Retouch")).is_err(),
            "Retouch accepted an extension that did not identify the selected artifact.",
        )?;
    }
    for (depth, quality) in [
        (BitDepth::Eight, 0),
        (BitDepth::Eight, 101),
        (BitDepth::Sixteen, 95),
    ] {
        require(
            Artifact::Image {
                format: ExportFormat::Jpeg,
                depth,
                quality,
            }
            .validate_path(Path::new("Edit.JPEG"))
            .is_err(),
            "A JPEG contract accepted invalid quality or precision.",
        )?;
    }
    Artifact::Image {
        format: ExportFormat::Jpeg,
        depth: BitDepth::Eight,
        quality: 92,
    }
    .validate_path(Path::new("Edit.JPEG"))?;
    Ok(())
}

/// Rendered outputs use the edited pixels and preserve layer, crop, and mask data.
/// # Errors
/// Returns invalid output metadata, samples, codec bytes, or an unexpected mask.
#[test]
fn encodes_the_retouched_revision_and_current_mask() -> TestResult {
    let mut editor = Editor::new(document()?);
    require(
        !editor.has_export_mask() && encode(&editor, Artifact::SelectionMask, |_, _| true).is_err(),
        "A mask must be available before it can be exported.",
    )?;
    let _selection = editor.input(&Input {
        action: "layer".into(),
        numbers: [0.0; 3],
        text: "select".into(),
        zoom: None,
    })?;
    let crop = editor.document().crop();
    let mask = encode(&editor, Artifact::LayerMask { index: 0 }, |_, _| true)?;
    require(
        editor.has_export_mask() && Mask::read_png(&mask, crop)?.at(8, 4) == u16::MAX,
        "A selected repair supplies its exact editable mask.",
    )?;
    require(
        encode(&editor, Artifact::SelectionMask, |_, _| true).is_err(),
        "Selection export must never substitute layer coverage.",
    )?;
    let mut selection = Mask::empty(crop);
    selection.set(9, 4, 10_000)?;
    let mut encoded = Vec::new();
    selection.write_png(&mut encoded)?;
    editor.import_mask(&encoded)?;
    let encoded = encode(&editor, Artifact::SelectionMask, |_, _| true)?;
    let mask = Mask::read_png(&encoded, crop)?;
    require(
        mask.at(8, 4) == 0 && mask.at(9, 4) == 10_000,
        "Selection export preserves the temporary selection's 16-bit coverage.",
    )?;
    let layer = encode(&editor, Artifact::LayerMask { index: 0 }, |_, _| true)?;
    let layer = Mask::read_png(&layer, crop)?;
    require(
        layer.at(8, 4) == u16::MAX && layer.at(9, 4) == 0,
        "Layer mask export ignores the current area selection.",
    )?;

    let photo = encode(&editor, photo(), |_, _| true)?;
    let image::DynamicImage::ImageRgb16(photo) = image::load_from_memory(&photo)? else {
        return Err("The edited photo is a 16-bit RGB PNG.".into());
    };
    require(
        photo.dimensions() == (3, 2)
            && photo.get_pixel_checked(1, 0).map(|p| p.0) == Some([32_768; 3]),
        "The flattened export contains the edited pixel at its crop-relative position.",
    )?;
    let layered = encode(&editor, Artifact::LayeredTiff, |_, _| true)?;
    let mut layered = tiff::decoder::Decoder::new(Cursor::new(layered))?;
    let tag = layered.get_tag_u8_vec(tiff::tags::Tag::Unknown(37724))?;
    require(
        tag.starts_with(b"Adobe Photoshop Document Data Block\0"),
        "Layered TIFF preserves the Photoshop layer data.",
    )?;
    let tiff::decoder::DecodingResult::U16(raster) = layered.read_image()? else {
        return Err("The layered composite must be 16-bit TIFF.".into());
    };
    require(
        raster == photo.into_raw(),
        "The TIFF composite matches the edited PNG.",
    )?;

    let bundle = encode(&editor, Artifact::PatchBundle, |_, _| true)?;
    let mut archive = tar::Archive::new(bundle.as_slice());
    let paths = archive
        .entries()?
        .map(|entry| entry?.path().map(std::borrow::Cow::into_owned))
        .collect::<Result<Vec<_>, _>>()?;
    require(
        paths
            == [
                Path::new("0001.tiff"),
                Path::new("0001.png"),
                Path::new("manifest.json"),
            ],
        "The TAR contains the resolved patch, original mask, and placement manifest.",
    )?;
    Ok(())
}

/// Portable saves require embedded originals and preserve editable revisions.
/// # Errors
/// Returns invalid link metadata, a lost revision, or a missing portability guard.
#[test]
fn portable_projects_require_linked_assets() -> TestResult {
    let mut document = document()?;
    document.set_capture_catalog(captures(None))?;
    let mut editor = Editor::new(document);
    let linked = Artifact::Project { portable: false };
    let portable = Artifact::Project { portable: true };
    let ordinary = Document::open(&encode(&editor, linked, |_, _| true)?)?;
    require(
        ordinary.versions().contains_key("Approved")
            && ordinary.render()?.samples() == editor.document().render()?.samples()
            && encode(&editor, portable, |_, _| true).is_err(),
        "A linked project retains its full graph and rejects missing portable originals.",
    )?;
    editor.set_capture_catalog(captures(Some(1)))?;
    let portable = Document::open(&encode(&editor, portable, |_, _| true)?)?;
    let original = portable
        .capture_catalog()
        .and_then(|catalog| catalog.originals.first());
    require(
        original.and_then(|original| original.embedded) == Some(1),
        "The portable file keeps the admitted original donor.",
    )?;
    Ok(())
}

/// Native output is staged, rolls back on cancellation, and refuses replacement by default.
/// # Errors
/// Returns a path, codec, or publication failure or unexpected modification.
#[test]
fn stages_only_matching_names_and_protects_native_destinations() -> TestResult {
    let scratch = tempfile::tempdir()?;
    let path = scratch.path().join("edited.png");
    let original = scratch.path().join("original.png");
    fs::write(&path, b"previous")?;
    fs::write(&original, b"source")?;
    let sources = [original.clone()];
    let editor = Editor::new(document()?);
    let wrong = scratch.path().join("edited.jpg");
    let alias = scratch.path().join("alias.png");
    fs::hard_link(&original, &alias)?;
    require(
        prepare(&editor, photo(), &wrong, &sources, |_, _| true).is_err()
            && !wrong.exists()
            && prepare(&editor, photo(), &alias, &sources, |_, _| true).is_err(),
        "Mismatches and existing source aliases must stop before encoded output is installed.",
    )?;
    let mut observed = Vec::new();
    let cancellation = prepare(&editor, photo(), &path, &sources, |done, total| {
        observed.push((done, total));
        done == 0
    });
    require(
        cancellation.is_err() && observed == [(0, 1), (1, 1)] && fs::read(&path)? == b"previous",
        "A cancellation at the last checkpoint keeps the previous destination intact.",
    )?;
    let staged = prepare(&editor, photo(), &path, &sources, |_, _| true)?;
    require(
        staged.publish_no_replace().is_err() && fs::read(&path)? == b"previous",
        "No-clobber publication must independently reject an existing file.",
    )?;
    prepare(&editor, photo(), &path, &sources, |_, _| true)?.publish()?;
    require(
        fs::read(&path)? == encode(&editor, photo(), |_, _| true)?
            && fs::read(&original)? == b"source",
        "Explicit replacement commits the complete matching bytes and preserves the source.",
    )?;
    Ok(())
}

/// Common photo recipe for tests.
const fn photo() -> Artifact {
    Artifact::Image {
        format: ExportFormat::Png,
        depth: BitDepth::Sixteen,
        quality: 95,
    }
}

/// An edited reference crop with one named mask and a distinguishable donor.
/// # Errors
/// Returns malformed raster, placement or edit data.
fn document() -> Result<Document, String> {
    let crop = Bounds::new(7, 4, 3, 2)?;
    let mut document = Document::new(Arc::new(RgbImage::new(3, 2, vec![0.25; 18])?), crop)?;
    let source = document.add_donor(
        "Capture",
        Arc::new(RgbImage::new(3, 2, vec![0.5; 18])?),
        Affine::from_matrix([[1.0, 0.0, -7.0], [0.0, 1.0, -4.0]])?,
    )?;
    let mask = Mask::rectangle(crop, Bounds::new(8, 4, 1, 1)?)?;
    document.apply("Repair", source, Mode::Pixels, Settings::default(), mask)?;
    document.keep("Approved")?;
    Ok(document)
}

/// The reference-frame catalog before or after original pixels have been admitted.
fn captures(embedded: Option<usize>) -> CaptureCatalog {
    CaptureCatalog {
        canvas: [0, 0, 10, 6],
        resize_unregistered: false,
        originals: vec![OriginalCapture {
            name: "capture.png".into(),
            fingerprint: Some([42; 32]),
            transform: [[1.0, 0.0, -7.0], [0.0, 1.0, -4.0]],
            projective_transform: None,
            sampling: pancake::registration::Resampling::Bilinear,
            embedded,
        }],
    }
}

/// Turn an observed mismatch into a recoverable test error.
/// # Errors
/// Returns the supplied error when the condition is false.
fn require(condition: bool, message: &str) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(message.into())
    }
}
