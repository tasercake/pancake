//! Finished result export formats, cancellation, and atomic no-clobber publication.

use std::fs;
use std::io::Cursor;
use std::path::Path;

use pancake::config::{BitDepth, DevicePreference, JobConfig, JobSettings, Method};
use pancake::image_io::{ExportFormat, RgbImage, export, prepare_export};
use pancake::job::{Options, StackResult, run};
use pancake::result_export::{Artifact, encode, encode_with_source_labels, prepare};
use pancake::result_view::Wiggle;

/// A typed recipe accepts only suffixes that identify its exact encoder.
/// # Errors
/// Returns a mismatch if a filename resolves to a different format.
#[test]
fn artifact_names_agree_with_format_and_precision() -> Result<(), String> {
    let tiff = Artifact::Image {
        format: ExportFormat::Tiff,
        depth: BitDepth::Sixteen,
        quality: 95,
    };
    tiff.validate_path(Path::new("stack.TIFF"))?;
    let jpeg16 = Artifact::Image {
        format: ExportFormat::Jpeg,
        depth: BitDepth::Sixteen,
        quality: 95,
    };
    require(
        tiff.suffix() == "tif"
            && tiff.suffixes() == ["tif", "tiff"]
            && tiff.mime() == "image/tiff"
            && tiff.validate_path(Path::new("stack.jpg")).is_err()
            && tiff.validate_path(Path::new("stack")).is_err()
            && jpeg16.validate_path(Path::new("stack.jpg")).is_err(),
        "The typed format must reject a different suffix or incompatible precision.",
    )?;
    let motion = Artifact::Wiggle {
        magnitude: 0.04,
        speed: 1.0,
        pivot: 0.5,
    };
    motion.validate_path(Path::new("orbit.APNG"))?;
    motion.validate_path(Path::new("orbit.png"))?;
    require(
        Artifact::Depth
            .validate_path(Path::new("depth.apng"))
            .is_err()
            && Artifact::Wiggle {
                magnitude: 0.04,
                speed: f32::NAN,
                pivot: 0.5,
            }
            .validate()
            .is_err()
            && motion.suffix() == "png",
        "Invalid motion timing or a depth animation suffix was accepted.",
    )
}

/// Finished depth uses the crop, and motion encodes the live preview's scene.
/// # Errors
/// Returns a failure in the fixture, raster contract, or animation contract.
#[test]
fn result_artifacts_write_grayscale_depth_and_looping_motion() -> TestResult {
    let directory = tempfile::tempdir()?;
    let result = stack(directory.path(), true, Method::Parfait)?;
    let depth = encode(&result, Artifact::Depth, |_, _| true)?;
    let mut reader = png::Decoder::new(Cursor::new(depth)).read_info()?;
    let output_size = reader
        .output_buffer_size()
        .ok_or("Depth PNG is oversized.")?;
    let mut pixels = vec![0; output_size];
    let raster = reader.next_frame(&mut pixels)?;
    let [width, height] = output_dimensions(&result)?;
    let measured = pixels
        .as_chunks::<2>()
        .0
        .iter()
        .map(|sample| u16::from_be_bytes(*sample));
    require(
        raster.width == width
            && raster.height == height
            && raster.color_type == png::ColorType::Grayscale
            && raster.bit_depth == png::BitDepth::Sixteen
            && measured.clone().min() != measured.max()
            && reader.info().animation_control.is_none(),
        "Depth should be a full-crop grayscale image with relative 16-bit samples.",
    )?;

    let artifact = Artifact::Wiggle {
        magnitude: 0.04,
        speed: 1.0,
        pivot: 0.5,
    };
    let mut updates = Vec::new();
    let motion = encode(&result, artifact, |done, total| {
        updates.push((done, total));
        true
    })?;
    let mut reader = png::Decoder::new(Cursor::new(motion)).read_info()?;
    let control = reader
        .info()
        .animation_control
        .ok_or("Missing APNG animation control.")?;
    let expected_frames = 24;
    require(
        control.num_frames == expected_frames && control.num_plays == 0,
        "The file should loop a full sequence of motion frames.",
    )?;
    let output_size = reader
        .output_buffer_size()
        .ok_or("Motion PNG is oversized.")?;
    let mut pixels = vec![0; output_size];
    let scene = result
        .depth()
        .ok_or("Fixture has no depth grid.")?
        .scene(result.image(), result.crop())?;
    let first = scene.wiggle(Wiggle::new(0.0, 0.04, 0.5)?)?;
    for frame in 0..expected_frames {
        let raster = reader.next_frame(&mut pixels)?;
        require(
            raster.width == width
                && raster.height == height
                && raster.color_type == png::ColorType::Rgba
                && raster.bit_depth == png::BitDepth::Eight
                && (frame != 0 || pixels == bytemuck::cast_slice::<_, u8>(&first)),
            "A motion frame differs from the full-size preview contract.",
        )?;
    }
    reader.finish()?;
    require(
        updates
            .into_iter()
            .eq((0..=expected_frames).map(|done| (done, expected_frames))),
        "Export progress should announce useful completed frames.",
    )?;
    Ok(())
}

/// Cancelled encoding and unavailable depth cannot create live destinations.
/// # Errors
/// Returns a failure when cancellation or missing depth touches a destination.
#[test]
fn cancelled_motion_and_unavailable_depth_never_publish() -> TestResult {
    let directory = tempfile::tempdir()?;
    let result = stack(directory.path(), true, Method::Parfait)?;
    let destination = directory.path().join("motion.png");
    fs::write(&destination, b"previous export")?;
    let motion = Artifact::Wiggle {
        magnitude: 0.04,
        speed: 1.0,
        pivot: 0.5,
    };
    let cancelled = prepare(&result, motion, &destination, |done, _| done == 0);
    require(
        cancelled.err().as_deref() == Some("Export cancelled.")
            && fs::read(&destination)? == b"previous export"
            && fs::read_dir(directory.path())?.count() == 3,
        "Cancelling a motion render should leave the prior file and clean staging.",
    )?;
    let result = stack(directory.path(), false, Method::Parfait)?;
    let depth_path = directory.path().join("depth.png");
    require(
        prepare(&result, Artifact::Depth, &depth_path, |_, _| true).is_err()
            && !depth_path.exists(),
        "An image without depth should fail without writing a diagnostic file.",
    )?;
    Ok(())
}

/// Native publication and browser bytes describe the exact frozen result.
/// # Errors
/// Returns fixture, IO, format, or attribution metadata mismatches.
#[test]
fn source_attribution_binds_records_to_ordered_basename_labels() -> TestResult {
    let directory = tempfile::tempdir()?;
    let result = stack(directory.path(), true, Method::Parfait)?;
    let crop = result.crop();
    let artifact = Artifact::SourceAttribution;
    let destination = directory.path().join("attribution.PNG");
    let staged = prepare(&result, artifact, &destination, |_, _| true)?;
    require(!destination.exists(), "Publication must wait for commit.")?;
    let committed = staged.publish_no_replace()?;
    let mut reader = png::Decoder::new(Cursor::new(fs::read(committed)?)).read_info()?;
    let metadata = attribution_metadata(reader.info())?;
    let output_size = reader
        .output_buffer_size()
        .ok_or("Attribution PNG is oversized.")?;
    let mut samples = vec![0; output_size];
    let raster = reader.next_frame(&mut samples)?;
    let [width, height] = output_dimensions(&result)?;
    let [r, g, b] = *samples
        .as_chunks::<2>()
        .0
        .first_chunk::<3>()
        .ok_or("Missing first attribution pixel.")?;
    let sample = result
        .source_at([crop.x(), crop.y()])
        .ok_or("Missing retained source sample.")?;
    let matrix = result
        .source_transform(sample.frame)
        .ok_or("Missing retained source transform.")?
        .matrix();
    require(
        raster.width == width
            && raster.height == height
            && raster.color_type == png::ColorType::Rgb
            && raster.bit_depth == png::BitDepth::Sixteen
            && usize::from(u16::from_be_bytes(r)) == sample.frame
            && u16::from_be_bytes(b) == u16::MAX
            && sample.weight.map(f32::to_bits)
                == Some((f32::from(u16::from_be_bytes(g)) / f32::from(u16::MAX)).to_bits())
            && metadata
                == serde_json::json!({
                    "schema": "pancake-source-attribution-v1",
                    "crop": [crop.x(), crop.y(), width, height],
                    "frames": ["far.png", "near-森林.png"],
                    "canvas_to_original": [matrix, matrix],
                    "weight": "parfait-normalized-u16",
                }),
        "PNG channels and metadata must identify the exact result and source order.",
    )?;
    let labels = ["/private/α.png".to_owned(), r"C:\private\β.png".to_owned()];
    let browser = encode_with_source_labels(&result, artifact, &labels, |_, _| true)?;
    let browser_info = png::Decoder::new(Cursor::new(browser)).read_info()?;
    let browser_metadata = attribution_metadata(browser_info.info())?;
    require(
        browser_metadata.get("frames") == Some(&serde_json::json!(["α.png", "β.png"]))
            && encode_with_source_labels(&result, artifact, &[], |_, _| true).is_err(),
        "Browser labels must match the result ordering and omit directory components.",
    )
    .map_err(Into::into)
}

/// Unsupported results and cancellation cannot publish attribution.
/// # Errors
/// Returns an attribution availability or publication mismatch.
#[test]
fn source_attribution_preserves_destinations_when_unavailable_or_cancelled() -> TestResult {
    let directory = tempfile::tempdir()?;
    let artifact = Artifact::SourceAttribution;
    let destination = directory.path().join("attribution.png");
    let unsupported = stack(directory.path(), true, Method::ExposureFusion)?;
    require(
        Method::Parfait.supports_source_attribution()
            && Method::DepthMap.supports_source_attribution()
            && !Method::ExposureFusion.supports_source_attribution()
            && !Method::WeightedAverage.supports_source_attribution()
            && prepare(&unsupported, artifact, &destination, |_, _| true).is_err()
            && !destination.exists(),
        "Unavailable attribution must fail without creating a file.",
    )?;
    let supported = stack(directory.path(), true, Method::DepthMap)?;
    fs::write(&destination, b"previous export")?;
    require(
        prepare(&supported, artifact, &destination, |done, _| done == 0)
            .err()
            .as_deref()
            == Some("Export cancelled.")
            && fs::read(&destination)? == b"previous export"
            && fs::read_dir(directory.path())?.count() == 3,
        "Cancellation must preserve the previous file and remove staging.",
    )
    .map_err(Into::into)
}

/// Decode the international text manifest without modifying the PNG sample data.
/// # Errors
/// Returns absent metadata or invalid JSON.
fn attribution_metadata(
    info: &png::Info<'_>,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let chunk = info
        .utf8_text
        .iter()
        .find(|entry| entry.keyword == "pancake-source-attribution")
        .ok_or("Missing source attribution metadata.")?;
    Ok(serde_json::from_str(&chunk.get_text()?)?)
}

/// An existing file created after staging cannot be silently replaced.
/// # Errors
/// Returns a failure if the collision replaces data or staging survives.
#[test]
fn no_replace_guards_the_publication_boundary() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("export.png");
    let image = RgbImage::new(1, 1, vec![0.25, 0.5, 0.75])?;
    let pending = prepare_export(&path, &image, BitDepth::Sixteen, 95, &[])?;
    fs::write(&path, b"conflicting editor file")?;
    require(
        pending.publish_no_replace().is_err()
            && fs::read(&path)? == b"conflicting editor file"
            && fs::read_dir(directory.path())?.count() == 1,
        "No-clobber must preserve a competitor file and remove staging.",
    )?;
    let second = directory.path().join("export-2.png");
    let committed =
        prepare_export(&second, &image, BitDepth::Sixteen, 95, &[])?.publish_no_replace()?;
    require(
        committed == fs::canonicalize(&second)?
            && image::open(&committed)?.color() == image::ColorType::Rgb16,
        "Success should identify the actual committed image.",
    )?;
    Ok(())
}

/// Common fallible test result for codec and filesystem operations.
type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Stack a bracket whose first and last planes sharpen different halves.
/// # Errors
/// Returns a fixture, IO, or stack execution error.
fn stack(directory: &Path, diagnostics: bool, method: Method) -> Result<StackResult, String> {
    let inputs = [directory.join("near-森林.png"), directory.join("far.png")];
    let [width, height]: [usize; 2] = [32, 16];
    for (index, path) in inputs.iter().enumerate() {
        let samples = (0..height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .flat_map(|(x, y)| {
                let sharp = (x < width / 2) == (index == 0);
                let sample = if !sharp {
                    0.5
                } else if x.saturating_add(y).is_multiple_of(2) {
                    0.2
                } else {
                    0.8
                };
                [sample, sample, sample]
            })
            .collect();
        let image = RgbImage::new(width, height, samples)?;
        export(path, &image, BitDepth::Sixteen, 95, &[])?;
    }
    let settings = JobSettings {
        device: DevicePreference::Cpu,
        method,
        ..JobSettings::default()
    };
    run(
        JobConfig::new(&inputs, None, settings)?,
        &Options {
            preview_depth: diagnostics,
            inspect_source: diagnostics,
            ..Options::default()
        },
        |_| {},
    )
    .map_err(|error| error.to_string())
}

/// Read the exact result crop dimensions in the codec's integer type.
/// # Errors
/// Returns an error if the dimensions cannot be represented.
fn output_dimensions(result: &StackResult) -> Result<[u32; 2], std::num::TryFromIntError> {
    Ok([
        u32::try_from(result.crop().width())?,
        u32::try_from(result.crop().height())?,
    ])
}

/// Return a test diagnostic without panicking.
/// # Errors
/// Returns the message if the condition was false.
fn require(condition: bool, message: &str) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(message.to_owned())
    }
}

/// A dangling directory entry is still an existing destination.
/// # Errors
/// Returns a failure if publication replaces the link or creates its target.
#[cfg(unix)]
#[test]
fn no_replace_preserves_a_dangling_link() -> TestResult {
    let directory = tempfile::tempdir()?;
    let link = directory.path().join("link.png");
    let target = directory.path().join("absent.png");
    std::os::unix::fs::symlink(&target, &link)?;
    let image = RgbImage::new(1, 1, vec![0.25, 0.5, 0.75])?;
    let pending = prepare_export(&link, &image, BitDepth::Sixteen, 95, &[])?;
    require(
        pending.publish_no_replace().is_err()
            && fs::read_link(&link)? == target
            && !target.exists()
            && fs::read_dir(directory.path())?.count() == 1,
        "No-clobber should recognize a link independently of its target.",
    )?;
    Ok(())
}

/// The desktop can add originals from outside the selected stack to its write guard.
/// # Errors
/// Returns an error if replacement can target a newly linked original.
#[test]
fn protect_sources_checks_for_new_aliases_at_replacement() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("output.png");
    let original = directory.path().join("other-run.png");
    fs::write(&original, b"original from another result")?;
    let image = RgbImage::new(1, 1, vec![0.25, 0.5, 0.75])?;
    let mut pending = prepare_export(&path, &image, BitDepth::Sixteen, 95, &[])?;
    pending.protect_sources(std::slice::from_ref(&original))?;
    fs::hard_link(&original, &path)?;
    require(
        pending.publish().is_err()
            && fs::read(&path)? == b"original from another result"
            && fs::read(&original)? == b"original from another result",
        "An explicit replacement should protect originals retained by other results.",
    )?;
    Ok(())
}
