//! CLI alignment correction and reported geometry contracts.

use std::error::Error;
use std::fs;
use std::path::Path;
use std::process::Command;

/// Frame checking uses the actual stack alignment mode and committed shift.
/// # Errors
/// Returns a rejected bracket or a mismatch between the planned and previewed framing.
#[test]
fn frame_check_respects_alignment_off_and_manual_shift() -> Result<(), Box<dyn Error>> {
    let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../assets/quickstart");
    let report = Command::new(env!("CARGO_BIN_EXE_pancake-cli"))
        .args([
            "--cpu",
            "--check-frames",
            "--alignment-mode",
            "off",
            "--alignment-correction",
            "2,12,0",
            "--keep-order",
            "--input",
        ])
        .arg(samples.join("focus-near.png"))
        .arg(samples.join("focus-far.png"))
        .output()?;
    if !report.status.success() {
        return Err(String::from_utf8_lossy(&report.stderr).into_owned().into());
    }
    let report: serde_json::Value = serde_json::from_slice(&report.stdout)?;
    let crop = serde_json::to_value([12_i32, 0_i32, 180_i32, 128_i32])?;
    if report
        .pointer("/frames/0/status")
        .and_then(serde_json::Value::as_str)
        != Some("off")
        || report
            .pointer("/frames/1/status")
            .and_then(serde_json::Value::as_str)
            != Some("corrected")
        || report.pointer("/crop") != Some(&crop)
    {
        return Err(format!("Unexpected framing with alignment off: {report}").into());
    }
    Ok(())
}

/// The streaming meter advances before blending and through overlapping slabs.
/// # Errors
/// Returns a worker failure, an unreported milestone, or progress moving backwards.
#[test]
fn stack_events_publish_monotone_work_across_overlapping_slabs() -> Result<(), Box<dyn Error>> {
    let folder = tempfile::tempdir()?;
    let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../assets/quickstart");
    let near = samples.join("focus-near.png");
    let far = samples.join("focus-far.png");
    let third = folder.path().join("third.png");
    let _copied = fs::copy(&near, &third)?;
    let reported = Command::new(env!("CARGO_BIN_EXE_pancake-cli"))
        .args([
            "--cpu",
            "--events=jsonl",
            "--slab-size",
            "2",
            "--slab-overlap",
            "1",
            "--keep-order",
            "--input",
        ])
        .args([&near, &far, &third])
        .arg("--output")
        .arg(folder.path().join("stack.tif"))
        .output()?;
    if !reported.status.success() {
        return Err(String::from_utf8_lossy(&reported.stderr)
            .into_owned()
            .into());
    }
    let mut previous = 0;
    let mut before_first_frame = false;
    let mut after_last_frame = false;
    for line in String::from_utf8(reported.stdout)?.lines() {
        let record: serde_json::Value = serde_json::from_str(line)?;
        if record.get("event").and_then(serde_json::Value::as_str) != Some("progress") {
            continue;
        }
        let progress = record
            .get("progress_bps")
            .and_then(serde_json::Value::as_u64)
            .ok_or("Progress event is missing its work fraction.")?;
        if progress < previous || progress > 10_000 {
            return Err(format!("Invalid progress transition {previous} to {progress}.").into());
        }
        let completed = record.get("completed").and_then(serde_json::Value::as_u64);
        before_first_frame |= progress > previous && completed == Some(0);
        after_last_frame |= progress > previous && completed == Some(3) && progress < 10_000;
        previous = progress;
    }
    if !before_first_frame || !after_last_frame || previous != 10_000 {
        return Err("The meter missed preparation, finalization, or completion.".into());
    }
    Ok(())
}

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
