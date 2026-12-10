//! Invoke the distributed CLI against the same versioned workfile as the app.

use std::path::Path;
use std::process::{Command, Output};
use std::sync::Arc;

use pancake::image_io::RgbImage;
use pancake::registration::{Affine, Bounds};
use pancake::retouch::{Brush, Dab, Document, Mode};

/// A normal stack project retains exact editability without carrying its rendered base.
/// # Errors
/// Returns a failed stack, project write or replay, or changed pixels after reopening.
#[test]
fn stack_project_reopens_without_embedded_base() -> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let captures = [
        folder.path().join("near.png"),
        folder.path().join("far.png"),
    ];
    let project = folder.path().join("edit.pancake");
    let automatic = folder.path().join("automatic.tif");
    let reopened = folder.path().join("reopened.tif");
    for (index, path) in captures.iter().enumerate() {
        let image = RgbImage::new(
            64,
            48,
            vec![0.1_f32.mul_add(f32::from(u8::try_from(index)?), 0.4); 9216],
        )?;
        let bytes = pancake::image_io::encode_bytes(
            &image,
            pancake::image_io::ExportFormat::Png,
            pancake::config::BitDepth::Sixteen,
            95,
        )?;
        std::fs::write(path, bytes)?;
    }
    let cli = || Command::new(env!("CARGO_BIN_EXE_pancake-cli"));
    let output = cli()
        .args(["--cpu", "--alignment-mode", "off", "--input"])
        .args(&captures)
        .arg("--output")
        .arg(&automatic)
        .args(["--bit-depth", "16", "--project-output"])
        .arg(&project)
        .output()?;
    if !output.status.success() {
        return Err(format!("Project save failed: {:?}", output.stderr).into());
    }
    let data = std::fs::read(&project)?;
    if data.len() >= 64 * 48 * 12 {
        return Err("Project publication contains a rendered RGB base.".into());
    }
    let output = cli()
        .args(["retouch", "render"])
        .arg(&project)
        .args(["--bit-depth", "16", "--output"])
        .arg(&reopened)
        .output()?;
    if !output.status.success() {
        return Err(format!("Project replay failed: {:?}", output.stderr).into());
    }
    if pancake::image_io::decode(&automatic)?.samples()
        != pancake::image_io::decode(&reopened)?.samples()
    {
        return Err("Reopening the project changed the rendered photo.".into());
    }
    let relocated = folder.path().join("moved");
    std::fs::create_dir(&relocated)?;
    for path in &captures {
        std::fs::rename(
            path,
            relocated.join(path.file_name().ok_or("Missing filename.")?),
        )?;
    }
    let relinked = cli()
        .args(["retouch", "validate"])
        .arg(&project)
        .arg("--originals")
        .arg(&relocated)
        .output()?;
    if !relinked.status.success() {
        return Err(format!("Moved originals did not reopen: {:?}", relinked.stderr).into());
    }
    let edited_capture = relocated.join("near.png");
    let _copied = std::fs::copy(relocated.join("far.png"), &edited_capture)?;
    let changed = cli()
        .args(["retouch", "validate"])
        .arg(&project)
        .arg("--originals")
        .arg(&relocated)
        .output()?;
    if changed.status.success() || !String::from_utf8(changed.stderr)?.contains("differs") {
        return Err("The linked workfile accepted a substituted original.".into());
    }
    Ok(())
}

/// Verify a named revision can be validated and exported through the normal process.
///
/// # Errors
/// Returns an error when the rendered edit differs from the expected result.
#[test]
fn validate_and_export_named_retouch_revision() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let project = root.path().join("retouch.pancake");
    let output = root.path().join("edited.tif");
    write_project(&project)?;
    let validation = Command::new(env!("CARGO_BIN_EXE_pancake-cli"))
        .args(["retouch", "validate"])
        .arg(&project)
        .output()?;
    if !(validation.status.success()) {
        return Err(format!("Project validation failed: {:?}", validation.stderr).into());
    }
    let render = Command::new(env!("CARGO_BIN_EXE_pancake-cli"))
        .args(["retouch", "render"])
        .arg(&project)
        .arg("--output")
        .arg(&output)
        .args(["--revision", "first repair"])
        .output()?;
    if !(render.status.success()) {
        return Err(format!("Revision render failed: {:?}", render.stderr).into());
    }
    let image = pancake::image_io::decode(&output)?;
    if !(image.samples().get(9..12) == Some(&[1.0, 1.0, 1.0][..])) {
        return Err("The selected paint appears".into());
    }
    if !(image.samples().first() == Some(&0.0)) {
        return Err("The named revision leaves unrelated pixels alone".into());
    }
    Ok(())
}

/// A headless edit preserves history and can be inspected with an exact crop.
///
/// # Errors
/// Returns a failed edit, read, or crop contract.
#[test]
fn edit_and_inspect_workfile() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let project = root.path().join("retouch.pancake");
    let copy = root.path().join("previous.pancake");
    write_project(&project)?;
    let original = std::fs::read(&project)?;
    let command = || Command::new(env!("CARGO_BIN_EXE_pancake-cli"));
    let undo = command()
        .args(["retouch", "edit"])
        .arg(&project)
        .arg("--output")
        .arg(&copy)
        .args(["--json", "--revision", "first repair", "undo"])
        .output()?;
    if !undo.status.success() || std::fs::read(&project)? != original {
        return Err(format!("Retouch edit failed: {:?}", undo.stderr).into());
    }
    let preview = root.path().join("region.png");
    let inspected = command()
        .args(["retouch", "inspect"])
        .arg(&copy)
        .args(["--json", "--region", "0", "0", "1", "1", "--output"])
        .arg(&preview)
        .output()?;
    if !inspected.status.success() {
        return Err(format!("Retouch inspection failed: {:?}", inspected.stderr).into());
    }
    let image = pancake::image_io::decode(&preview)?;
    if [image.width(), image.height()] != [1, 1] {
        return Err("The crop used incorrect coordinates.".into());
    }
    Ok(())
}

/// Coordinate edits and layer changes address the same saved history and stable identity.
/// # Errors
/// Returns a failed command, workfile read, or revision mismatch.
#[test]
fn edit_coordinate_stroke_and_layer_by_identity() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let project = root.path().join("retouch.pancake");
    let paint = root.path().join("painted.pancake");
    let hidden = root.path().join("hidden.pancake");
    write_project(&project)?;
    let edit = |source: &Path, output: &Path| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_pancake-cli"));
        let _command = command
            .args(["retouch", "edit"])
            .arg(source)
            .arg("--output")
            .arg(output);
        command
    };
    let painted = edit(&project, &paint)
        .args(["stroke", "0 0, 1 1", "--donor", "1", "--brush-size", "1"])
        .output()?;
    if !painted.status.success() {
        return Err(String::from_utf8(painted.stderr)?.into());
    }
    let document = Document::read_project(std::fs::File::open(&paint)?)?;
    let id = document.layers().last().ok_or("No painted layer.")?.id();
    let changed = edit(&paint, &hidden)
        .arg("layer")
        .arg(id.to_string())
        .args([
            "--name",
            "My repair",
            "--visible",
            "false",
            "--opacity",
            "32768",
        ])
        .output()?;
    if !changed.status.success() {
        return Err(String::from_utf8(changed.stderr)?.into());
    }
    let document = Document::read_project(std::fs::File::open(hidden)?)?;
    let layer = document.layers().last().ok_or("No changed layer.")?;
    if layer.id() != id || layer.name != "My repair" || layer.visible || layer.opacity != 32_768 {
        return Err("The layer change lost its stable identity or properties.".into());
    }
    Ok(())
}

/// Resolve screen sizes using the same zoom conversion as the graphical workspace.
/// # Errors
/// Returns a subprocess, workfile, or stroke geometry error.
#[test]
fn edit_stroke_with_screen_sizes_and_zoom() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let project = root.path().join("retouch.pancake");
    let paint = root.path().join("painted.pancake");
    write_project(&project)?;
    let stroke = |zoom: &str| {
        Command::new(env!("CARGO_BIN_EXE_pancake-cli"))
            .args(["retouch", "edit"])
            .arg(&project)
            .arg("--output")
            .arg(&paint)
            .args([
                "stroke",
                "1 1",
                "--tool",
                "heal",
                "--sample",
                "0 0",
                "--brush-size",
                "4",
                "--detail-scale",
                "6",
                "--zoom",
                zoom,
            ])
            .output()
    };
    let rejected = stroke("0")?;
    if rejected.status.success() || paint.exists() {
        return Err("An invalid zoom must not publish an edit.".into());
    }
    let painted = stroke("2")?;
    if !painted.status.success() {
        return Err(String::from_utf8(painted.stderr)?.into());
    }
    let document = Document::read_project(std::fs::File::open(paint)?)?;
    let [layer] = document.layers() else {
        return Err("Expected one repair from the zoomed stroke.".into());
    };
    if layer.settings.radius != 3 || layer.mask.at(1, 1) != u16::MAX || layer.mask.at(0, 1) != 0 {
        return Err("The saved footprint and detail radius must use the supplied zoom.".into());
    }
    Ok(())
}

/// Export layered delivery files and a copy of the named editable revision together.
/// # Errors
/// Returns a fixture, codec, or preserved history error.
#[test]
fn render_exports_layered_tiff_patch_bundle_and_project_copy()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let project = root.path().join("retouch.pancake");
    write_project(&project)?;
    let outcome = render_in(
        root.path(),
        &[
            "--revision",
            "first repair",
            "--output",
            "rendered.png",
            "--layered-tiff-output",
            "layers.tiff",
            "--patch-bundle-output",
            "patches.tar",
            "--project-output",
            "copy.pancake",
        ],
    )?;
    let diagnostics = String::from_utf8(outcome.stderr)?;
    if !outcome.status.success()
        || !["layers.tiff", "patches.tar", "copy.pancake"]
            .into_iter()
            .all(|name| diagnostics.contains(name))
        || !String::from_utf8(outcome.stdout)?.contains("revision 1")
    {
        return Err(format!("Retouch deliveries failed: {diagnostics}").into());
    }
    let layered = root.path().join("layers.tiff");
    let tiff = std::fs::read(&layered)?;
    let marker = b"Adobe Photoshop Document Data Block\0";
    let layered_image = pancake::image_io::decode(&layered)?;
    let flattened = pancake::image_io::decode(&root.path().join("rendered.png"))?;
    if !tiff.windows(marker.len()).any(|bytes| bytes == marker)
        || layered_image.samples().get(9..12) != Some(&[1.0, 1.0, 1.0])
        || layered_image.samples() != flattened.samples()
    {
        return Err("The layered TIFF lost its layers or named revision pixels.".into());
    }
    let archive = std::fs::read(root.path().join("patches.tar"))?;
    let archive = String::from_utf8_lossy(&archive);
    if !["0001.tiff", "0001.png", "manifest.json"]
        .into_iter()
        .all(|name| archive.contains(name))
    {
        return Err("The patch bundle lost its raster, mask, or manifest.".into());
    }
    let copy = Document::read_project(std::fs::File::open(root.path().join("copy.pancake"))?)?;
    let original = Document::read_project(std::fs::File::open(project)?)?;
    if copy.versions().get("first repair") != Some(&copy.revision())
        || copy.layers().len() != 1
        || original.revision() == copy.revision()
    {
        return Err("The project copy failed to preserve the named revision independently.".into());
    }
    Ok(())
}

/// Preflight protects existing files and an input workfile even with explicit replacement.
/// # Errors
/// Returns a fixture, CLI, or unexpected output mutation error.
#[test]
fn retouch_diagnostic_preflight_protects_the_project_and_destinations()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let project = root.path().join("retouch.pancake");
    write_project(&project)?;
    let original = std::fs::read(&project)?;
    let earlier = root.path().join("earlier.tar");
    std::fs::write(&earlier, b"keep the earlier archive")?;
    std::fs::hard_link(&project, root.path().join("alias.pancake"))?;
    for (args, expected) in [
        (
            &["--patch-bundle-output", "earlier.tar"][..],
            "already exists",
        ),
        (
            &["--project-output", "alias.pancake", "--replace-diagnostics"][..],
            "aliases input",
        ),
        (
            &[
                "--layered-tiff-output",
                "same.tif",
                "--output",
                "./same.tif",
            ][..],
            "same destination",
        ),
    ] {
        let outcome = render_in(root.path(), args)?;
        let diagnostic = String::from_utf8(outcome.stderr)?;
        if outcome.status.success() || !outcome.stdout.is_empty() || !diagnostic.contains(expected)
        {
            return Err(
                format!("An unsafe request was not rejected: {args:?}: {diagnostic}").into(),
            );
        }
    }
    if std::fs::read(project)? != original
        || std::fs::read(&earlier)? != b"keep the earlier archive"
        || root.path().join("same.tif").exists()
    {
        return Err("Retouch preflight allowed an unsafe publication.".into());
    }
    let replacement = render_in(
        root.path(),
        &[
            "--patch-bundle-output",
            "earlier.tar",
            "--replace-diagnostics",
        ],
    )?;
    if !replacement.status.success() || std::fs::read(&earlier)? == b"keep the earlier archive" {
        return Err("Explicit diagnostic replacement failed.".into());
    }
    Ok(())
}

/// Render the local fixture with a particular set of CLI choices.
/// # Errors
/// Returns a child-process launch or output error.
fn render_in(directory: &Path, args: &[&str]) -> std::io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_pancake-cli"))
        .current_dir(directory)
        .args(["retouch", "render", "retouch.pancake"])
        .args(args)
        .output()
}

/// Store an edited revision while keeping a different revision active.
/// # Errors
/// Returns a fixture, history, or serialization error.
fn write_project(project: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let original = Arc::new(RgbImage::new(2, 2, vec![0.0; 12])?);
    let mut edit = Document::new(original, Bounds::new(0, 0, 2, 2)?)?;
    let donor = edit.add_donor(
        "White donor",
        Arc::new(RgbImage::new(2, 2, vec![1.0; 12])?),
        Affine::IDENTITY,
    )?;
    edit.paint(
        "Retouch",
        donor,
        Mode::Pixels,
        Brush::hard(1),
        &[Dab::at(1.0, 1.0, 1.0)?],
    )?;
    edit.keep("first repair")?;
    if !(edit.undo()) {
        return Err("The named revision can be exported while another revision is active".into());
    }
    edit.save_file(project)?;
    Ok(())
}

/// Render the exact named layer's grayscale coverage from a saved revision.
/// # Errors
/// Returns a fixture, encoder, or wrong mask error.
#[test]
fn retouch_cli_exports_the_named_layer_mask() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    write_project(&root.path().join("retouch.pancake"))?;
    let outcome = render_in(
        root.path(),
        &[
            "--revision",
            "first repair",
            "--layer-mask-id",
            "1",
            "--layer-mask-output",
            "repair.png",
        ],
    )?;
    if !outcome.status.success() {
        return Err(String::from_utf8(outcome.stderr)?.into());
    }
    let bytes = std::fs::read(root.path().join("repair.png"))?;
    if bytes.get(24..26) != Some(&[16, 0]) {
        return Err("The repair mask must be a 16-bit grayscale PNG.".into());
    }
    let document =
        Document::read_project(std::fs::File::open(root.path().join("retouch.pancake"))?)?;
    let mask = pancake::retouch::Mask::read_png(&bytes, document.crop())?;
    if mask.at(0, 0) != 0 || mask.at(1, 1) != u16::MAX {
        return Err("The repair mask did not preserve painted and unpainted values.".into());
    }
    Ok(())
}
