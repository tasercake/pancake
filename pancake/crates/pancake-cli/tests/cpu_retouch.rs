//! Invoke the distributed CLI against the same versioned workfile as the app.

use std::process::Command;
use std::sync::Arc;

use pancake::image_io::RgbImage;
use pancake::registration::{Affine, Bounds};
use pancake::retouch::{Brush, Dab, Document, Mode};

/// Verify a named revision can be validated and exported through the normal process.
///
/// # Errors
/// Returns an error when the rendered edit differs from the expected result.
#[test]
fn validate_and_export_named_retouch_revision() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let project = root.path().join("retouch.pancake");
    let output = root.path().join("edited.tif");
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
    edit.save_file(&project)?;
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
