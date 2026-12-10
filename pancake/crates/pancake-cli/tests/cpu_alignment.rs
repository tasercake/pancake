//! CLI alignment correction and reported geometry contracts.

use std::error::Error;
use std::fs;
use std::path::Path;
use std::process::Command;

/// Apply a signed shift to exactly the selected source in the published report.
/// # Errors
/// Returns an execution or geometry mismatch.
#[test]
fn manual_shift_moves_only_the_selected_original() -> Result<(), Box<dyn Error>> {
    let folder = tempfile::tempdir()?;
    let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../assets/quickstart");
    let output = folder.path().join("corrected.tif");
    let result = Command::new(env!("CARGO_BIN_EXE_pancake-cli"))
        .args([
            "--cpu",
            "--alignment-mode",
            "off",
            "--keep-order",
            "--json",
            "--registration-report",
            "--auto-crop",
        ])
        .args(["--alignment-correction", "2,3.5,-2"])
        .arg("--input")
        .arg(samples.join("focus-near.png"))
        .arg(samples.join("focus-far.png"))
        .arg("--output")
        .arg(&output)
        .output()?;
    if !result.status.success() {
        return Err(String::from_utf8_lossy(&result.stderr).into_owned().into());
    }
    let report: serde_json::Value = serde_json::from_slice(&result.stdout)?;
    let frames = report
        .pointer("/registration/frames")
        .and_then(serde_json::Value::as_array);
    let Some([first, corrected]) = frames.map(Vec::as_slice) else {
        return Err(format!("Missing corrected bracket in {report}.").into());
    };
    let expected: [[f64; 3]; 2] = [[1.0, 0.0, -3.5], [0.0, 1.0, 2.0]];
    if first.pointer("/status") != Some(&serde_json::json!("off"))
        || corrected.pointer("/status") != Some(&serde_json::json!("corrected"))
        || corrected.pointer("/transform") != Some(&serde_json::json!(expected))
        || !output.exists()
    {
        return Err(format!("The selected correction did not own the result: {report}.").into());
    }
    Ok(())
}

/// Correct a saved stack without reevaluating its fit or admitting a changed original.
/// # Errors
/// Returns a process, file, or frozen-source verification mismatch.
#[test]
fn saved_variant_shift_preserves_the_archive_and_verifies_originals() -> Result<(), Box<dyn Error>>
{
    let folder = tempfile::tempdir()?;
    let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../assets/quickstart");
    let near = folder.path().join("near.png");
    let far = folder.path().join("far.png");
    let workfile = folder.path().join("archive.pancake");
    let baseline = folder.path().join("base.tif");
    let corrected = folder.path().join("corrected.tif");
    let _source_size = fs::copy(samples.join("focus-near.png"), &near)?;
    let _source_size = fs::copy(samples.join("focus-far.png"), &far)?;
    let cli = || Command::new(env!("CARGO_BIN_EXE_pancake-cli"));
    let original = cli()
        .args([
            "--cpu",
            "--alignment-mode",
            "off",
            "--keep-order",
            "--input",
        ])
        .args([&near, &far])
        .arg("--output")
        .arg(&baseline)
        .arg("--project-output")
        .arg(&workfile)
        .output()?;
    if !original.status.success() {
        return Err(String::from_utf8_lossy(&original.stderr)
            .into_owned()
            .into());
    }
    let before = fs::read(&workfile)?;
    let project = cli().args(["project", "inspect"]).arg(&workfile).output()?;
    let fields: serde_json::Value = serde_json::from_slice(&project.stdout)?;
    let variant = fields
        .pointer("/variants/0/name")
        .and_then(serde_json::Value::as_str)
        .ok_or("Missing named archive render.")?;
    let retry = |destination: &Path| {
        cli()
            .args(["project", "run"])
            .arg(&workfile)
            .args([
                "--variant",
                variant,
                "--cpu",
                "--alignment-correction",
                "2,3,1",
            ])
            .arg("--output")
            .arg(destination)
            .output()
    };
    let result = retry(&corrected)?;
    if !result.status.success() {
        return Err(String::from_utf8_lossy(&result.stderr).into_owned().into());
    }
    if fs::read(&workfile)? != before || fs::read(&corrected)? == fs::read(&baseline)? {
        return Err("The correction changed the archive or kept identical output pixels.".into());
    }
    let _replaced = fs::copy(&near, &far)?;
    let invalid_output = folder.path().join("invalid.tif");
    let failed = retry(&invalid_output)?;
    if failed.status.success()
        || invalid_output.exists()
        || !String::from_utf8_lossy(&failed.stderr).contains("differs from the original")
    {
        return Err("The saved-variant shift accepted changed original bytes.".into());
    }
    Ok(())
}
