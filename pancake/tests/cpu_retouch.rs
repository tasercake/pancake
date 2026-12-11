//! Retouch contracts through the shared native and browser engine.

use std::sync::Arc;

use pancake::image_io::RgbImage;
use pancake::registration::{Affine, Bounds, Resampling, Transform};
use pancake::retouch::{Brush, Dab, Document, Encoding, Mode};

/// Selecting and clearing an area occupy their own steps in document history.
///
/// # Errors
/// Returns a failed edit, an incorrect history target, or lost saved coverage.
#[test]
fn selection_undo_and_redo_round_trip_with_the_project() -> Result<(), String> {
    use pancake::retouch::{Editor, Input};

    let crop = Bounds::new(0, 0, 16, 16)?;
    let base = Arc::new(RgbImage::new(16, 16, vec![0.0; 768])?);
    let mut editor = Editor::new(Document::new(base, crop)?);
    let send = |editor: &mut Editor, action: &str, text: &str| {
        editor.input(&Input {
            action: action.into(),
            text: text.into(),
            numbers: [0.0; 3],
            zoom: None,
        })
    };
    editor.select_rectangle(Bounds::new(2, 3, 6, 7)?)?;
    let _cleared = send(&mut editor, "mask", "clear")?;
    let _undone = send(&mut editor, "history", "undo")?;
    let mut selection = Vec::new();
    editor.export_selection(&mut selection)?;
    let expected = pancake::retouch::Mask::read_png(&selection, crop)?;
    if expected.at(2, 3) != u16::MAX || expected.at(1, 3) != 0 {
        return Err("Undo must restore the selected area and its exact boundary.".into());
    }
    let mut reopened = Editor::new(Document::open(&editor.document().save()?)?);
    let mut after = Vec::new();
    reopened.export_selection(&mut after)?;
    if after != selection {
        return Err("Saving the document must preserve the selected area.".into());
    }
    let _redone = send(&mut editor, "history", "redo")?;
    if editor.export_selection(Vec::new()).is_ok() {
        return Err("Redo must clear the selection again.".into());
    }
    let _undone = send(&mut reopened, "history", "undo")?;
    if reopened.export_selection(Vec::new()).is_ok() {
        return Err("The restored document must be able to undo the selection.".into());
    }
    Ok(())
}

/// Retains the exact donor projection and interpolation recipe across reopening.
/// # Errors
/// Returns a geometry, storage or reconstruction error.
#[test]
fn saved_perspective_donor_uses_its_recorded_sampler() -> Result<(), String> {
    let crop = Bounds::new(0, 0, 7, 5)?;
    let base = Arc::new(RgbImage::new(7, 5, vec![0.0; 105])?);
    let mut project = Document::with_encoding(base, crop, Encoding::Linear)?;
    let donor = (0_u8..5)
        .flat_map(|_| (0_u8..7).flat_map(|x| [f32::from(x).powi(2); 3]))
        .collect();
    let original = Arc::new(RgbImage::new(7, 5, donor)?);
    let map = Transform::projective([[1.0, 0.0, 0.5], [0.0, 1.0, 0.0], [0.004, 0.0, 1.0]])?;
    let id = project.add_donor("Perspective", original, (map, Resampling::Cubic))?;
    let old = project
        .donor_sample(id, [2.0, 2.0])?
        .ok_or("The projected pixel has no support.")?;
    let expected = (2.5_f32 / 1.008_f32).powi(2);
    if (old[0] - expected).abs() > 0.000_05 {
        return Err(format!(
            "Stored perspective donor lost the cubic reconstruction: {old:?}."
        ));
    }
    let decoded = Document::read_project(std::io::Cursor::new(project.save()?))?;
    if decoded.donor_sample(id, [2.0, 2.0])? != Some(old) {
        return Err("Reopening changed the donor's applied map or sampler.".into());
    }
    Ok(())
}

/// Deterministic donor data from a large paged capture.
#[derive(Debug)]
struct FullResolutionBacking;

impl pancake::retouch::RasterBacking for FullResolutionBacking {
    /// Sample values are independent of the size of the backing page.
    fn read(&self, first: usize, pixels: &mut [[f32; 3]]) -> Result<(), String> {
        for (offset, pixel) in pixels.iter_mut().enumerate() {
            let index = first.saturating_add(offset);
            *pixel = if index.is_multiple_of(2) {
                [0.75; 3]
            } else {
                [0.5; 3]
            };
        }
        Ok(())
    }
}

/// A native Retouch donor can contribute from the far edge of a 102 MP capture.
///
/// # Errors
/// Returns a geometry, storage, or rendering mismatch.
#[test]
fn native_retouch_samples_paged_medium_format_donor() -> Result<(), String> {
    let base = Arc::new(RgbImage::new(2, 2, vec![0.0; 12])?);
    let bounds = Bounds::new(11_646, 8_734, 2, 2)?;
    let mut document = Document::new(base, bounds)?;
    let donor = document.add_backed(
        "Medium-format capture",
        Affine::IDENTITY,
        Encoding::Linear,
        [11_648, 8_736],
        None,
        Box::new(FullResolutionBacking),
    )?;
    document.paint(
        "Far edge",
        donor,
        Mode::Pixels,
        Brush::hard(1),
        &[Dab::at(11_646.0, 8_734.0, 1.0)?],
    )?;
    if document.render()?.samples().get(..3) != Some(&[0.75; 3]) {
        return Err("Retouch did not sample the full-resolution donor at the far edge.".into());
    }
    Ok(())
}

/// A pinned donor stays beside the edited image and supplies the next stroke.
/// # Errors
/// Returns a failed editor command or a mismatched paint result.
#[test]
fn pinned_donor_supplies_the_stroke() -> Result<(), String> {
    use pancake::retouch::{Editor, Input};
    let bounds = Bounds::new(0, 0, 4, 4)?;
    let base = Arc::new(RgbImage::new(4, 4, vec![0.0; 48])?);
    let mut document = Document::new(base, bounds)?;
    let donor = Arc::new(RgbImage::new(4, 4, vec![1.0; 48])?);
    let _donor = document.add_donor("Foreground subset", donor, Affine::IDENTITY)?;
    let mut editor = Editor::new(document);
    let send = |editor: &mut Editor, action: &str, x, y, value| {
        editor.input(&Input {
            action: action.into(),
            text: String::new(),
            numbers: [x, y, value],
            zoom: None,
        })
    };
    let _update = send(&mut editor, "pin-donor", 1.0, 0.0, 0.0)?;
    if editor.uses_stack_brush()
        || editor.preview([4, 4], None)?.1.pixels.first() != Some(&[0, 0, 0, 255])
        || editor.comparison_preview([4, 4], None)?.1.pixels.first() != Some(&[255; 4])
    {
        return Err("The edit and its pinned donor must be visible simultaneously.".into());
    }
    let _update = send(&mut editor, "down", 2.0, 2.0, 1.0)?;
    let _update = send(&mut editor, "up", 2.0, 2.0, 1.0)?;
    if editor.document().layers().first().map(|layer| layer.donor) != Some(1) {
        return Err("The explicit donor was replaced by automatic selection.".into());
    }
    Ok(())
}

/// Pointer and typed strokes use the footprint and detail radius for their starting zoom.
/// # Errors
/// Returns an invalid command or a mismatched repair mask or radius.
#[test]
fn retouch_strokes_use_screen_sizes_at_the_starting_zoom() -> Result<(), String> {
    use pancake::retouch::{Editor, Input};
    use serde_json::json;

    let bounds = Bounds::new(0, 0, 64, 64)?;
    let base = Arc::new(RgbImage::new(64, 64, vec![0.0; 12_288])?);
    let mut editor = Editor::new(Document::new(base, bounds)?);
    let send =
        |editor: &mut Editor, action: &str, text: &str, numbers: [f32; 3], zoom: Option<f32>| {
            let input: Input = serde_json::from_value(json!({
                "action": action, "text": text, "numbers": numbers, "zoom": zoom,
            }))
            .map_err(|error| error.to_string())?;
            editor.input(&input)
        };
    let _mode = send(&mut editor, "mode", "detail", [0.0; 3], None)?;
    let _size = send(&mut editor, "brush", "size", [12.0, 0.0, 0.0], None)?;
    let _radius = send(&mut editor, "brush", "radius", [6.0, 0.0, 0.0], None)?;
    let _hardness = send(&mut editor, "brush", "hardness", [100.0, 0.0, 0.0], None)?;
    let _start = send(&mut editor, "down", "", [32.0, 32.0, 1.0], Some(0.5))?;
    let _finish = send(&mut editor, "up", "", [32.0, 32.0, 1.0], Some(2.0))?;
    let _typed = send(
        &mut editor,
        "coordinate-stroke",
        "32 32",
        [0.0; 3],
        Some(2.0),
    )?;

    let project = Document::open(&editor.document().save()?)?;
    let [wide, narrow] = project.layers() else {
        return Err("Both strokes must be stored in the project.".into());
    };
    if wide.settings.radius != 12
        || narrow.settings.radius != 3
        || wide.mask.at(43, 32) != u16::MAX
        || wide.mask.at(45, 32) != 0
        || narrow.mask.at(35, 32) != u16::MAX
        || narrow.mask.at(36, 32) != 0
    {
        return Err("The saved masks and detail radii must use the zoom at stroke start.".into());
    }
    Ok(())
}

/// A matching-sample donor paints only the covered area and survives exact replay.
///
/// # Errors
/// Returns an error when the rendered edit differs from the expected result.
#[test]
fn exact_stroke_history_and_project() -> Result<(), String> {
    let base = Arc::new(RgbImage::new(8, 8, vec![0.125; 192])?);
    let crop = Bounds::new(3, 5, 8, 8)?;
    let mut document = Document::new(base, crop)?;
    let donor = Arc::new(RgbImage::new(8, 8, vec![0.75; 192])?);
    let map = Affine::from_matrix([[1.0, 0.0, -3.0], [0.0, 1.0, -5.0]])?;
    let source = document.add_donor("Frame 1", donor, map)?;
    let point = Dab::at(6.0, 8.0, 1.0)?;
    document.paint("Bristle", source, Mode::Pixels, Brush::hard(1), &[point])?;
    let edited = document.render()?;
    let center = edited.samples().get(81..84).ok_or("Missing edited pixel")?;
    if center != [0.75; 3] {
        return Err("Full coverage copies the donor sample".into());
    }
    if edited.samples().first() != Some(&0.125) {
        return Err("The corner is untouched".into());
    }
    if !document.undo() {
        return Err("The finished stroke is one undo step".into());
    }
    if document.render()?.samples() != [0.125; 192] {
        return Err("Undo restores exact pixels".into());
    }
    if !document.redo() {
        return Err("The edit can be redone".into());
    }
    let bytes = document.save()?;
    let restored = Document::open(&bytes)?;
    if restored.render()?.samples() != edited.samples() {
        return Err("Project replay is exact".into());
    }
    if Document::open(bytes.get(..12).ok_or("Missing header")?).is_ok() {
        return Err("Truncated project is rejected".into());
    }
    Ok(())
}

/// Invalid source footprints cannot copy clamped border pixels into the stack.
///
/// # Errors
/// Returns an error when the rendered edit differs from the expected result.
#[test]
fn donor_coverage_is_geometric() -> Result<(), String> {
    let base = Arc::new(RgbImage::new(2, 2, vec![0.25; 12])?);
    let mut document = Document::new(base, Bounds::new(0, 0, 2, 2)?)?;
    let black = Arc::new(RgbImage::new(2, 2, vec![0.0; 12])?);
    let map = Affine::from_matrix([[1.0, 0.0, -1.0], [0.0, 1.0, 0.0]])?;
    let donor = document.add_donor("Black source", black, map)?;
    document.paint(
        "Edge",
        donor,
        Mode::Pixels,
        Brush::hard(8),
        &[Dab::at(0.0, 0.0, 1.0)?],
    )?;
    if document.render()?.samples()
        != [
            0.25, 0.25, 0.25, 0.0, 0.0, 0.0, 0.25, 0.25, 0.25, 0.0, 0.0, 0.0,
        ]
    {
        return Err(
            "Black is a valid captured sample only where the donor covers the destination".into(),
        );
    }
    Ok(())
}

/// A selection keeps reference coordinates and values in external PNG interchange.
///
/// # Errors
/// Returns an error when the rendered edit differs from the expected result.
#[test]
fn mask_and_named_versions() -> Result<(), String> {
    use pancake::retouch::{Mask, Settings};

    let crop = Bounds::new(7, 4, 4, 4)?;
    let image = Arc::new(RgbImage::new(4, 4, vec![0.25; 48])?);
    let mut document = Document::new(image, crop)?;
    let mut mask = Mask::empty(crop);
    mask.set(8, 5, 10_000)?;
    let mut png = Vec::new();
    mask.write_png(&mut png)?;
    let mask = Mask::read_png(&png, crop)?;
    if mask.at(8, 5) != 10_000 {
        return Err("Mask coverage survives roundtrip".into());
    }
    if mask.at(0, 0) != 0 {
        return Err("Mask alpha remains in the retained crop".into());
    }
    let settings = Settings {
        tone: pancake::retouch::Tone {
            exposure: 100,
            ..Default::default()
        },
        ..Default::default()
    };
    document.apply("Raise exposure", 0, Mode::Tone, settings, mask)?;
    document.keep("Raised exposure")?;
    if !document.undo() {
        return Err("Named versions do not hide the prior snapshot".into());
    }
    document.apply(
        "Another pass",
        0,
        Mode::Restore,
        Settings::default(),
        Mask::full(crop),
    )?;
    let revision = *document
        .versions()
        .get("Raised exposure")
        .ok_or("Missing named version")?;
    document.select_revision(revision)?;
    if document.layers().len() != 1 {
        return Err("Named branch remains reachable".into());
    }
    if document.layers().first().map(|layer| layer.name.as_str()) != Some("Raise exposure") {
        return Err("Branch restores the selected repair".into());
    }
    Ok(())
}

/// A layered TIFF exposes the same 16-bit composite to ordinary TIFF readers.
///
/// # Errors
/// Returns an error when the rendered edit differs from the expected result.
#[test]
fn layered_export_keeps_merged_pixels() -> Result<(), Box<dyn std::error::Error>> {
    use pancake::retouch::{Mask, Settings};

    let crop = Bounds::new(0, 0, 3, 2)?;
    let mut document = Document::new(Arc::new(RgbImage::new(3, 2, vec![0.0; 18])?), crop)?;
    let donor = document.add_donor(
        "Detail",
        Arc::new(RgbImage::new(3, 2, vec![0.5; 18])?),
        Affine::IDENTITY,
    )?;
    let mask = Mask::rectangle(crop, Bounds::new(1, 0, 1, 1)?)?;
    document.apply("Repair", donor, Mode::Pixels, Settings::default(), mask)?;
    let mut output = std::io::Cursor::new(Vec::new());
    document.write_layered_tiff(&mut output)?;
    let mut decoder = tiff::decoder::Decoder::new(std::io::Cursor::new(output.into_inner()))?;
    let tag = decoder.get_tag_u8_vec(tiff::tags::Tag::Unknown(37724))?;
    if !tag.starts_with(b"Adobe Photoshop Document Data Block\0") {
        return Err("The TIFF carries Photoshop image-source data".into());
    }
    let tiff::decoder::DecodingResult::U16(samples) = decoder.read_image()? else {
        return Err("The merged TIFF image must be 16-bit.".into());
    };
    if samples.get(3..6) != Some(&[32_768, 32_768, 32_768][..]) {
        return Err("The merged raster contains the retouched pixel".into());
    }
    if samples.first() != Some(&0) {
        return Err("Untouched pixels retain black".into());
    }
    Ok(())
}

/// A live stroke has pixels before release and creates no revision on cancellation.
///
/// # Errors
/// Returns an error when the rendered edit differs from the expected result.
#[test]
fn live_brush_cancel_restores_committed_view() -> Result<(), String> {
    use pancake::retouch::{Editor, Encoding, Input};

    let image = Arc::new(RgbImage::new(8, 8, vec![0.125; 192])?);
    let crop = Bounds::new(0, 0, 8, 8)?;
    let mut editor = Editor::new(Document::new(image, crop)?);
    let donor = Arc::new(RgbImage::new(8, 8, vec![0.75; 192])?);
    let _id = editor.add_donor("Near focus", donor, Affine::IDENTITY, Encoding::Linear)?;
    let request = |action: &str, text: &str| Input {
        action: action.into(),
        text: text.into(),
        numbers: [4.0, 4.0, 1.0],
        zoom: None,
    };
    let _view = editor.input(&request("view", "edited"))?;
    let before = editor.preview([8, 8], None)?.1.pixels;
    let _draft = editor.input(&request("down", ""))?;
    let staged = editor.preview([8, 8], None)?.1.pixels;
    if before == staged {
        return Err("The camera frame is visible in the live draft".into());
    }
    if editor.document().revision() != 0 {
        return Err("A draft does not publish a revision".into());
    }
    let _cancelled = editor.input(&request("cancel", ""))?;
    if editor.preview([8, 8], None)?.1.pixels != before {
        return Err("Cancel removes the draft pixels".into());
    }
    if editor.document().revision() != 0 {
        return Err("Cancelling a stroke does not add history".into());
    }
    Ok(())
}

/// A recovery head validates chunks and reproduces the published image.
///
/// # Errors
/// Returns invalid fixture data or a recovery parity failure.
#[test]
fn checkpoint_requires_matching_assets() -> Result<(), String> {
    let crop = Bounds::new(0, 0, 8, 8)?;
    let image = Arc::new(RgbImage::new(8, 8, vec![0.25; 192])?);
    let mut document = Document::new(image, crop)?;
    let donor = document.add_donor(
        "Original B",
        Arc::new(RgbImage::new(8, 8, vec![0.875; 192])?),
        Affine::IDENTITY,
    )?;
    document.paint(
        "Repair",
        donor,
        Mode::Pixels,
        Brush::hard(3),
        &[Dab::at(4.0, 4.0, 1.0)?],
    )?;
    let mut header = Vec::new();
    document.write_checkpoint(&mut header)?;
    let mut chunks = Vec::new();
    for id in 0..document.asset_count() {
        let mut bytes = Vec::new();
        document.write_asset(id, &mut bytes)?;
        chunks.push(bytes);
    }
    let recovered = Document::read_checkpoint(header.as_slice(), |index| {
        chunks
            .get(index)
            .map(Vec::as_slice)
            .ok_or_else(|| "Missing recovery chunk".into())
    })?;
    if recovered.render()?.samples() != document.render()?.samples() {
        return Err("Recovery changed the edited raster.".into());
    }
    let result = Document::read_checkpoint(header.as_slice(), |index| {
        if index == donor {
            Ok(&[][..])
        } else {
            chunks
                .get(index)
                .map(Vec::as_slice)
                .ok_or_else(|| "Missing recovery chunk".into())
        }
    });
    if result.is_ok() {
        return Err("Recovery accepted an incomplete donor chunk.".into());
    }
    Ok(())
}

/// Detail rendering samples surrounding pixels consistently in cropped viewports.
///
/// # Errors
/// Returns invalid fixture data or a tile boundary mismatch.
#[test]
fn detail_tiles_match_the_flattened_result() -> Result<(), String> {
    let crop = Bounds::new(2, 3, 8, 12)?;
    let image = Arc::new(RgbImage::new(8, 12, vec![0.25; 288])?);
    let mut document = Document::new(image, crop)?;
    let samples = (0_u16..288)
        .map(|sample| f32::from(sample % 23) / 23.0)
        .collect();
    let donor = document.add_donor(
        "Detail",
        Arc::new(RgbImage::new(8, 12, samples)?),
        Affine::from_matrix([[1.0, 0.0, -2.0], [0.0, 1.0, -3.0]])?,
    )?;
    document.paint(
        "Bristle",
        donor,
        Mode::Detail,
        Brush::hard(8),
        &[Dab::at(6.0, 9.0, 1.0)?],
    )?;
    let result = document.render()?;
    let band = document.render_region(Bounds::new(2, 8, 8, 3)?, pancake::retouch::View::Result)?;
    if result.samples().get(120..192) != Some(band.image.samples()) {
        return Err("Retouching at a viewport edge changed detail transfer.".into());
    }
    Ok(())
}

/// Restore samples the automatic stack at the destination even after cloning.
///
/// # Errors
/// Returns an invalid fixture or an unexpected restored pixel.
#[test]
fn restore_uses_the_original_destination() -> Result<(), String> {
    use pancake::retouch::{Mask, Settings};

    let crop = Bounds::new(2, 3, 3, 1)?;
    let base = RgbImage::new(
        3,
        1,
        vec![0.125, 0.125, 0.125, 0.25, 0.25, 0.25, 0.5, 0.5, 0.5],
    )?;
    let mut document = Document::new(Arc::new(base), crop)?;
    let mask = Mask::rectangle(crop, Bounds::new(3, 3, 1, 1)?)?;
    document.apply(
        "Brighten",
        0,
        Mode::Tone,
        Settings {
            tone: pancake::retouch::Tone {
                exposure: 100,
                ..Default::default()
            },
            ..Default::default()
        },
        mask.clone(),
    )?;
    let mut settings = Settings::default();
    settings.set_offset([1.0, 0.0])?;
    document.apply("Restore", 0, Mode::Restore, settings, mask)?;
    if document.render()?.samples().get(3..6) != Some(&[0.25; 3][..]) {
        return Err("Restore must use the automatic sample at the destination.".into());
    }
    Ok(())
}

/// Alignment-off donors use the stack's box filter when the capture is larger.
///
/// # Errors
/// Returns failed normalization or an unexpected source sample.
#[test]
fn donor_resize_uses_the_stack_kernel() -> Result<(), String> {
    let image = RgbImage::new(
        4,
        1,
        vec![
            0.0, 0.0, 0.0, 0.25, 0.25, 0.25, 0.5, 0.5, 0.5, 1.0, 1.0, 1.0,
        ],
    )?;
    let device = cubecl::Device::Cpu(cubecl::cpu::CpuDevice);
    let resized = cubecl::future::block_on(pancake::retouch::resize_original(
        &device,
        image,
        Bounds::new(0, 0, 2, 1)?,
        1024 * 1024,
    ))?;
    if resized.samples() != [0.125, 0.125, 0.125, 0.75, 0.75, 0.75] {
        return Err("The retouch donor must use normalized capture samples.".into());
    }
    Ok(())
}

/// A patch bundle carries floating-point pixels and an independently editable mask.
///
/// # Errors
/// Returns invalid fixture data or missing, misaligned or quantized bundle data.
#[test]
fn patch_bundle_keeps_mask_and_extended_samples() -> Result<(), Box<dyn std::error::Error>> {
    use std::io::Read as _;

    let crop = Bounds::new(8, 3, 2, 2)?;
    let base = Arc::new(RgbImage::new(2, 2, vec![0.5; 12])?);
    let mut document = Document::new(base, crop)?;
    let donor = document.add_donor(
        "Extended sample",
        Arc::new(RgbImage::new(
            2,
            2,
            vec![
                1.25, -0.25, 0.5, 1.25, -0.25, 0.5, 1.25, -0.25, 0.5, 1.25, -0.25, 0.5,
            ],
        )?),
        Affine::from_matrix([[1.0, 0.0, -8.0], [0.0, 1.0, -3.0]])?,
    )?;
    document.paint(
        "Texture",
        donor,
        Mode::Pixels,
        Brush::hard(1),
        &[Dab::at(9.0, 4.0, 1.0)?],
    )?;
    let mut bytes = Vec::new();
    document.write_patch_bundle(&mut bytes)?;
    let mut entries = std::collections::BTreeMap::new();
    for file in tar::Archive::new(bytes.as_slice()).entries()? {
        let mut file = file?;
        let path = file.path()?.into_owned();
        let mut data = Vec::new();
        let _written = file.read_to_end(&mut data)?;
        let _previous = entries.insert(path, data);
    }
    let entry = |path: &str| {
        entries
            .get(std::path::Path::new(path))
            .ok_or("Missing patch bundle entry.")
    };
    let metadata: serde_json::Value = serde_json::from_slice(entry("manifest.json")?)?;
    if metadata.pointer("/layers/0/bounds") != Some(&serde_json::to_value([9_usize, 4, 1, 1])?) {
        return Err("The bundle must preserve reference placement.".into());
    }
    let mut patch =
        tiff::decoder::Decoder::new(std::io::Cursor::new(entry("0001.tiff")?.as_slice()))?;
    let tiff::decoder::DecodingResult::F32(samples) = patch.read_image()? else {
        return Err("The patch lost its floating-point format.".into());
    };
    if samples != [1.25, -0.25, 0.5] {
        return Err("The patch changed the resolved donor samples.".into());
    }
    let mask = pancake::retouch::Mask::read_png(entry("0001.png")?, crop)?;
    if mask.at(9, 4) != u16::MAX || mask.at(8, 3) != 0 {
        return Err("The mask lost its coverage or placement.".into());
    }
    Ok(())
}

/// Automatic depth has its own fixed canvas and remains available after reopen.
///
/// # Errors
/// Returns invalid fixture geometry or changed automatic depth samples.
#[test]
fn automatic_depth_survives_retouch_project_reopen() -> Result<(), String> {
    use pancake::result_view::DepthMap;
    use pancake::retouch::View;

    let canvas = Bounds::new(0, 0, 8, 8)?;
    let crop = Bounds::new(2, 1, 6, 6)?;
    let image = Arc::new(RgbImage::new(6, 6, vec![0.4; 108])?);
    let mut document = Document::new(image, crop)?;
    let depth = DepthMap::from_grid(canvas, [3, 3], vec![0.25; 9])?;
    document.set_automatic_depth(Some(Arc::new(depth)))?;
    let pixels = document.render_region(crop, View::AutomaticDepth)?.image;
    let reopened = Document::open(&document.save()?)?;
    let restored = reopened.render_region(crop, View::AutomaticDepth)?.image;
    if pixels.samples() == [0.4; 108] || restored.samples() != pixels.samples() {
        return Err(
            "The saved project must keep automatic depth on the original coordinate grid.".into(),
        );
    }
    Ok(())
}

/// Original links retain their identity, registration, and capture order.
///
/// # Errors
/// Returns invalid reference data or a mismatch in relocation validation.
#[test]
fn original_links_require_exact_file_fingerprints() -> Result<(), String> {
    use pancake::retouch::{CaptureCatalog, OriginalCapture, fingerprint};

    let crop = Bounds::new(0, 0, 4, 4)?;
    let mut document = Document::new(Arc::new(RgbImage::new(4, 4, vec![0.25; 48])?), crop)?;
    let bytes = b"original fixture";
    let capture = OriginalCapture {
        name: "frame-0001.tif".into(),
        fingerprint: Some(fingerprint(bytes)),
        transform: Affine::IDENTITY.matrix(),
        projective_transform: None,
        sampling: Resampling::Bilinear,
        embedded: None,
    };
    document.set_capture_catalog(CaptureCatalog {
        canvas: [0, 0, 4, 4],
        resize_unregistered: false,
        originals: vec![capture.clone(), capture],
    })?;
    let reopen = Document::open(&document.save()?)?;
    let catalog = reopen
        .capture_catalog()
        .ok_or("Missing original catalog.")?;
    if catalog.originals.len() != 2
        || catalog.match_original(1, b"replacement").is_ok()
        || catalog.match_original(1, bytes)?.name != "frame-0001.tif"
    {
        return Err("The workfile accepted changed bytes or merged two captures.".into());
    }
    Ok(())
}

/// A cancelled contextual restack publishes no edit. Per-source exclusions then
/// leave only the eligible original inside the selected repair.
///
/// # Errors
/// Returns a failed setup, cancellation, or unexpected compositing result.
#[test]
fn regional_fusion_respects_exclusions_and_cancellation() -> Result<(), String> {
    use pancake::config::{DevicePreference, JobSettings};
    use pancake::retouch::{Editor, Encoding, Input, Mask};
    use pancake::runtime::select_runtime;

    let crop = Bounds::new(0, 0, 8, 8)?;
    let image = Arc::new(RgbImage::new(8, 8, vec![0.25; 192])?);
    let mut editor = Editor::new(Document::new(image, crop)?);
    let near = editor.add_donor(
        "Near",
        Arc::new(RgbImage::new(8, 8, vec![0.875; 192])?),
        Affine::IDENTITY,
        Encoding::Linear,
    )?;
    let far = editor.add_donor(
        "Far",
        Arc::new(RgbImage::new(8, 8, vec![0.5; 192])?),
        Affine::IDENTITY,
        Encoding::Linear,
    )?;
    editor.choose(near)?;
    let excluded = Mask::rectangle(crop, Bounds::new(3, 3, 2, 2)?)?;
    let mut png = Vec::new();
    excluded.write_png(&mut png)?;
    editor.import_mask(&png)?;
    let _updated = editor.input(&Input {
        action: "assist".into(),
        text: "exclude".into(),
        numbers: [0.0; 3],
        zoom: None,
    })?;
    let selection = Mask::rectangle(crop, Bounds::new(1, 1, 6, 6)?)?;
    png.clear();
    selection.write_png(&mut png)?;
    editor.import_mask(&png)?;
    let runtime = select_runtime(DevicePreference::Cpu, None, 256 * 1024 * 1024, None)?;
    let settings = JobSettings::default();
    let cancelled = editor.restack_native(&runtime, &settings, &[near, far], true, |_, _| {
        Err("Cancelled the regional computation.".into())
    });
    if cancelled.is_ok()
        || editor.document().revision() != 0
        || editor.document().donors().len() != 3
    {
        return Err("A cancelled restack changed the project.".into());
    }
    let _variant = editor.restack_native(&runtime, &settings, &[near, far], true, |_, _| Ok(()))?;
    let output = editor.document().render()?;
    if output.samples().get(81..84) != Some(&[0.5; 3][..])
        || output.samples().first() != Some(&0.25)
        || editor.document().layers().len() != 1
    {
        return Err(
            "The region must use the remaining donor and preserve pixels outside selection.".into(),
        );
    }
    Ok(())
}

/// Clone samples the edited image without an explicit source selection.
///
/// # Errors
/// Returns invalid image data or a mismatch in the cloned sample.
#[test]
fn workspace_clone_samples_the_visible_edit() -> Result<(), String> {
    use pancake::retouch::{Editor, Input, Mask, Settings, Tone};

    let canvas = Bounds::new(0, 0, 8, 8)?;
    let image = Arc::new(RgbImage::new(8, 8, vec![0.125; 192])?);
    let mut document = Document::new(image, canvas)?;
    document.apply(
        "Brighten source",
        0,
        Mode::Tone,
        Settings {
            tone: Tone {
                exposure: 100,
                ..Tone::default()
            },
            ..Settings::default()
        },
        Mask::rectangle(canvas, Bounds::new(2, 2, 1, 1)?)?,
    )?;
    let mut editor = Editor::new(document);
    let mut command = |action: &str, text: &str, numbers: [f32; 3]| {
        editor.input(&Input {
            action: action.into(),
            text: text.into(),
            numbers,
            zoom: None,
        })
    };
    let _update = command("workspace-tool", "clone", [0.0; 3])?;
    let _update = command("brush", "size", [1.0, 0.0, 0.0])?;
    let _update = command("brush", "hardness", [100.0, 0.0, 0.0])?;
    let _update = command("down", "", [1.0, 1.0, 1.0])?;
    let _update = command("up", "", [1.0, 1.0, 1.0])?;
    let _update = command("tool", "anchor", [0.0; 3])?;
    let _update = command("down", "", [2.0, 2.0, 1.0])?;
    let _update = command("up", "", [2.0, 2.0, 1.0])?;
    let _update = command("down", "", [5.0, 5.0, 1.0])?;
    let _update = command("up", "", [5.0, 5.0, 1.0])?;
    let edited = editor.document().render()?;
    if edited.samples().get(135..138) != Some(&[0.25; 3][..])
        || editor.document().layers().len() != 2
        || editor.document().donors().len() != 2
    {
        return Err(
            "The clone should reuse the sampled revision and match the edited sample.".into(),
        );
    }
    Ok(())
}

/// Smoothing stays outside saved history until the background preview is applied.
///
/// # Errors
/// Returns invalid image data or a nontransactional background repair.
#[test]
fn background_preview_requires_confirmation() -> Result<(), String> {
    use pancake::retouch::{Editor, Encoding, Input, Mask};

    let bounds = Bounds::new(0, 0, 8, 8)?;
    let original = Arc::new(RgbImage::new(8, 8, vec![0.25; 192])?);
    let mut editor = Editor::new(Document::new(original, bounds)?);
    let source = editor.admit_source(
        "Original frame",
        Arc::new(RgbImage::new(8, 8, vec![0.3; 192])?),
        Affine::IDENTITY,
        Encoding::Linear,
    )?;
    let mut mask = Vec::new();
    Mask::rectangle(bounds, Bounds::new(2, 2, 4, 4)?)?.write_png(&mut mask)?;
    editor.import_mask(&mask)?;
    let before = editor.document().save_point();
    let command = |text: &str| Input {
        action: "background".into(),
        text: text.into(),
        numbers: [0.0; 3],
        zoom: None,
    };

    editor.preview_background(source)?;
    if editor.document().save_point() != before {
        return Err("Previewing should leave the saved revision intact.".into());
    }
    let _cancelled = editor.input(&command("cancel"))?;
    if editor.document().save_point() != before {
        return Err("Cancelling should leave the saved revision intact.".into());
    }
    editor.preview_background(source)?;
    let _applied = editor.input(&command("apply"))?;
    if editor
        .document()
        .layers()
        .first()
        .map(|layer| layer.name.as_str())
        != Some("Smooth background")
    {
        return Err("Confirming should commit one editable background layer.".into());
    }
    Ok(())
}

/// Make distinguishable originals and a neutral render for workspace gesture contracts.
/// # Errors
/// Returns invalid fixture geometry or source pixels.
fn workspace_edit() -> Result<pancake::retouch::Editor, String> {
    let bounds = Bounds::new(0, 0, 24, 16)?;
    let base = Arc::new(RgbImage::new(24, 16, vec![0.125; 24 * 16 * 3])?);
    let mut document = Document::with_encoding(base, bounds, Encoding::Linear)?;
    let _donor = document.add_donor(
        "Far capture",
        Arc::new(RgbImage::new(24, 16, vec![0.75; 24 * 16 * 3])?),
        Affine::IDENTITY,
    )?;
    Ok(pancake::retouch::Editor::new(document))
}

/// Send the exact command shape used by both Retouch hosts.
/// # Errors
/// Returns an editor validation or rendering error.
fn edit_command(
    editor: &mut pancake::retouch::Editor,
    action: &str,
    text: &str,
    numbers: [f32; 3],
) -> Result<(), String> {
    let _update = editor.input(&pancake::retouch::Input {
        action: action.into(),
        text: text.into(),
        numbers,
        zoom: None,
    })?;
    Ok(())
}

/// A stroke that crosses the selection only modifies covered pixels.
/// # Errors
/// Returns a gesture error or paint or erasure outside the selection.
#[test]
fn retouch_selection_clips_paint_and_eraser() -> Result<(), String> {
    let mut editor = workspace_edit()?;
    edit_command(&mut editor, "pin-donor", "", [1.0, 0.0, 0.0])?;
    edit_command(&mut editor, "brush", "size", [3.0, 0.0, 0.0])?;
    editor.select_rectangle(Bounds::new(8, 4, 6, 8)?)?;
    edit_command(&mut editor, "coordinate-stroke", "5 8, 17 8", [0.0; 3])?;
    let layer = editor
        .document()
        .layers()
        .first()
        .ok_or("No brush layer.")?;
    if layer.mask.at(5, 8) != 0 || layer.mask.at(11, 8) == 0 || layer.mask.at(17, 8) != 0 {
        return Err("The brush crossed the selection boundary.".into());
    }
    editor.select_rectangle(Bounds::new(8, 4, 3, 8)?)?;
    edit_command(&mut editor, "workspace-tool", "erase", [0.0; 3])?;
    edit_command(&mut editor, "coordinate-stroke", "9 8, 15 8", [0.0; 3])?;
    let layer = editor
        .document()
        .layers()
        .first()
        .ok_or("The painted layer was lost.")?;
    if layer.mask.at(9, 8) != 0 || layer.mask.at(12, 8) == 0 {
        return Err("The eraser crossed the selection boundary.".into());
    }
    Ok(())
}

/// An excluded stroke leaves the revision and undo state intact.
/// # Errors
/// Returns a gesture error or a spurious history revision.
#[test]
fn retouch_selection_excludes_an_entire_stroke() -> Result<(), String> {
    let mut editor = workspace_edit()?;
    edit_command(&mut editor, "pin-donor", "", [1.0, 0.0, 0.0])?;
    edit_command(&mut editor, "brush", "size", [1.0, 0.0, 0.0])?;
    editor.select_rectangle(Bounds::new(18, 8, 4, 4)?)?;
    edit_command(&mut editor, "coordinate-stroke", "2 2, 5 2", [0.0; 3])?;
    if editor.document().can_undo() || !editor.document().layers().is_empty() {
        return Err("An excluded stroke created an edit.".into());
    }
    Ok(())
}

/// Switching to selection and back preserves a chosen Stack Brush effect.
/// # Errors
/// Returns a command error or a reset effect.
#[test]
fn retouch_stack_brush_keeps_its_effect_after_tool_changes() -> Result<(), String> {
    let mut editor = workspace_edit()?;
    edit_command(&mut editor, "mode", "detail", [0.0; 3])?;
    edit_command(&mut editor, "workspace-tool", "rectangle", [0.0; 3])?;
    edit_command(&mut editor, "workspace-tool", "brush", [0.0; 3])?;
    let state: serde_json::Value =
        serde_json::from_str(&editor.state()).map_err(|error| error.to_string())?;
    if state.get("mode").and_then(serde_json::Value::as_str) != Some("detail") {
        return Err("Returning to the Stack Brush reset its effect.".into());
    }
    Ok(())
}

/// Aligned cloning continues across separate strokes until a new sample is explicitly set.
/// # Errors
/// Returns a command error or inconsistent offsets in consecutive layers.
#[test]
fn retouch_clone_keeps_its_alignment_between_strokes() -> Result<(), String> {
    let mut editor = workspace_edit()?;
    edit_command(&mut editor, "workspace-tool", "clone", [0.0; 3])?;
    edit_command(&mut editor, "brush", "size", [1.0, 0.0, 0.0])?;
    edit_command(&mut editor, "coordinate-stroke", "3 4", [0.0; 3])?;
    edit_command(&mut editor, "coordinate-stroke", "8 8", [0.0; 3])?;
    edit_command(&mut editor, "coordinate-stroke", "9 9", [0.0; 3])?;
    let [first, second] = editor.document().layers() else {
        return Err("Expected two separate clone strokes.".into());
    };
    if first.settings.offset != second.settings.offset {
        return Err("The second stroke jumped back to the initial sample.".into());
    }
    Ok(())
}

/// Changing exposure previews the adjustment without creating a revision.
/// # Errors
/// Returns a render error, missing preview, or duplicate tone commit.
#[test]
fn retouch_tone_previews_before_a_single_commit() -> Result<(), String> {
    let mut editor = workspace_edit()?;
    let before = editor.preview([24, 16], None)?.1.pixels;
    edit_command(&mut editor, "workspace-tool", "tone", [0.0; 3])?;
    edit_command(&mut editor, "tone", "exposure", [100.0, 0.0, 0.0])?;
    let preview = editor.preview([24, 16], None)?.1.pixels;
    if before == preview || editor.document().can_undo() {
        return Err("The exposure preview must change pixels without committing.".into());
    }
    edit_command(&mut editor, "mask", "tone", [0.0; 3])?;
    edit_command(&mut editor, "mask", "tone", [0.0; 3])?;
    if editor.document().layers().len() != 1 || editor.preview([24, 16], None)?.1.pixels != preview
    {
        return Err("Apply should commit the preview exactly once.".into());
    }
    Ok(())
}

/// Undoing a layer adjustment preserves the selected surviving layer.
/// # Errors
/// Returns an editor failure or a lost layer selection.
#[test]
fn retouch_undo_keeps_the_layer_selected() -> Result<(), String> {
    let mut editor = workspace_edit()?;
    edit_command(&mut editor, "pin-donor", "", [1.0, 0.0, 0.0])?;
    edit_command(&mut editor, "coordinate-stroke", "8 8", [0.0; 3])?;
    edit_command(&mut editor, "layer", "opacity", [65.0, 0.0, 0.0])?;
    edit_command(&mut editor, "history", "undo", [0.0; 3])?;
    let state: serde_json::Value =
        serde_json::from_str(&editor.state()).map_err(|error| error.to_string())?;
    if state.get("layer").and_then(serde_json::Value::as_i64) != Some(0_i64) {
        return Err("Undo lost the selected layer even though it still exists.".into());
    }
    Ok(())
}

/// An automatic repair reports its actual source and compares that source.
/// # Errors
/// Returns an editor failure or an unnamed or stale comparison.
#[test]
fn retouch_automatic_source_is_visible_for_the_stroke() -> Result<(), String> {
    let mut editor = workspace_edit()?;
    let before = editor.comparison_preview([24, 16], None)?.1.pixels;
    editor.prepare_stack_brush([8.0, 8.0], &[1], false)?;
    edit_command(&mut editor, "coordinate-stroke", "8 8", [0.0; 3])?;
    let state: serde_json::Value =
        serde_json::from_str(&editor.state()).map_err(|error| error.to_string())?;
    if !state
        .get("status")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|status| status.contains("Far capture"))
        || before == editor.comparison_preview([24, 16], None)?.1.pixels
    {
        return Err("An automatic stroke needs to credit and show its donor.".into());
    }
    Ok(())
}
