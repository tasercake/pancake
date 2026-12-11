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
    let inspected = command()
        .args(["retouch", "inspect"])
        .arg(&copy)
        .arg("--json")
        .output()?;
    if !inspected.status.success() {
        return Err(String::from_utf8(inspected.stderr)?.into());
    }
    let summary: serde_json::Value = serde_json::from_slice(&inspected.stdout)?;
    if summary.pointer("/project/revision") != Some(&0_i32.into())
        || summary.pointer("/project/redo_action") != Some(&"Retouch".into())
    {
        return Err("Inspection lost the active edit history.".into());
    }
    Ok(())
}

/// A JSON gesture is durable, undoable, and validated before a workfile is written.
/// # Errors
/// Returns a rejected round trip, script, or destination error.
#[test]
fn edit_brush_gesture_and_restore_history() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let project = root.path().join("retouch.pancake");
    let paint = root.path().join("painted.pancake");
    let earlier = root.path().join("earlier.pancake");
    let gesture = root.path().join("stroke.json");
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
    std::fs::write(&gesture, br#"{"tool":"brush","donor":1,"points":[[9,0]]}"#)?;
    let rejected = edit(&project, &paint)
        .arg("stroke")
        .arg(&gesture)
        .output()?;
    if rejected.status.success() || paint.exists() {
        return Err("An invalid gesture wrote a file.".into());
    }
    std::fs::write(
        &gesture,
        br#"{"tool":"brush","donor":1,"size":1,"points":[[0,0],[1,1]]}"#,
    )?;
    let painted = edit(&project, &paint)
        .arg("stroke")
        .arg(&gesture)
        .output()?;
    if !painted.status.success() {
        return Err(String::from_utf8(painted.stderr)?.into());
    }
    let painted = Document::read_project(std::fs::File::open(&paint)?)?;
    if painted.repairs().len() != 1 || painted.render()?.samples().first() != Some(&1.0) {
        return Err("The recorded stroke was not reproduced.".into());
    }
    let undone = edit(&paint, &earlier).arg("undo").output()?;
    if !undone.status.success() {
        return Err(String::from_utf8(undone.stderr)?.into());
    }
    let mut reopened = Document::read_project(std::fs::File::open(&earlier)?)?;
    if !reopened.repairs().is_empty()
        || !reopened.redo()
        || reopened.render()?.samples() != painted.render()?.samples()
    {
        return Err("Undo and Redo did not survive the workfile round trip.".into());
    }
    Ok(())
}

/// Export the flattened photo, its independent selection mask and the editable graph.
/// # Errors
/// Returns a failed publication or artifact that differs from the frozen revision.
#[test]
fn render_exports_photo_selection_and_editable_project_copy()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let project = root.path().join("retouch.pancake");
    write_project(&project)?;
    let outcome = render_in(
        root.path(),
        &[
            "--revision",
            "selected",
            "--output",
            "rendered.png",
            "--selection-mask-output",
            "selection.png",
            "--project-output",
            "copy.pancake",
        ],
    )?;
    if !outcome.status.success() {
        return Err(String::from_utf8(outcome.stderr)?.into());
    }
    let photo = pancake::image_io::decode(&root.path().join("rendered.png"))?;
    let crop = Bounds::new(0, 0, 2, 2)?;
    let selection =
        pancake::retouch::Mask::read_png(&std::fs::read(root.path().join("selection.png"))?, crop)?;
    let copy = Document::read_project(std::fs::File::open(root.path().join("copy.pancake"))?)?;
    if photo.samples().get(9..12) != Some(&[1.0; 3][..])
        || selection.at(0, 0) != u16::MAX
        || selection.at(1, 1) != 0
        || copy.versions().get("selected") != Some(&copy.revision())
        || copy.repairs().len() != 1
    {
        return Err("Published artifacts did not share the exact named revision.".into());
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
    let earlier = root.path().join("earlier.png");
    std::fs::write(&earlier, b"keep the earlier mask")?;
    std::fs::hard_link(&project, root.path().join("alias.pancake"))?;
    for (args, expected) in [
        (
            &[
                "--revision",
                "selected",
                "--selection-mask-output",
                "earlier.png",
            ][..],
            "already exists",
        ),
        (
            &["--project-output", "alias.pancake", "--replace-diagnostics"][..],
            "aliases input",
        ),
        (
            &[
                "--revision",
                "selected",
                "--selection-mask-output",
                "same.png",
                "--output",
                "./same.png",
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
        || std::fs::read(&earlier)? != b"keep the earlier mask"
        || root.path().join("same.png").exists()
    {
        return Err("Retouch preflight allowed an unsafe publication.".into());
    }
    let replacement = render_in(
        root.path(),
        &[
            "--revision",
            "selected",
            "--selection-mask-output",
            "earlier.png",
            "--replace-diagnostics",
        ],
    )?;
    if !replacement.status.success() || std::fs::read(&earlier)? == b"keep the earlier mask" {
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
    let first = edit.revision();
    let mut editor = pancake::retouch::Editor::new(edit);
    let mut mask = Vec::new();
    pancake::retouch::Mask::rectangle(Bounds::new(0, 0, 2, 2)?, Bounds::new(0, 0, 1, 1)?)?
        .write_png(&mut mask)?;
    editor.import_mask(&mask)?;
    let mut edit = editor.document().clone();
    edit.keep("selected")?;
    edit.select_revision(first)?;
    if !(edit.undo()) {
        return Err("The named revision can be exported while another revision is active".into());
    }
    edit.save_file(project)?;
    Ok(())
}
