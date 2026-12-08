//! Public discovery, preflight, and delivery contracts.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Start the CLI built from this workspace.
fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_pancake-cli"))
}

/// Resolve the two shipped focus frames from the repository.
fn frames() -> [PathBuf; 2] {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../assets/quickstart");
    [folder.join("focus-near.png"), folder.join("focus-far.png")]
}

/// Preserve both output streams in failures.
///
/// # Errors
/// Returns the process output when it exits unsuccessfully.
fn success(output: Output) -> Result<Vec<u8>, Box<dyn Error>> {
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        )
        .into())
    }
}

/// Discovery and the generated reference cover the same subcommands and flags.
///
/// # Errors
/// Returns a process or UTF-8 error, or missing public documentation.
#[test]
fn help_and_reference_include_subcommands() -> Result<(), Box<dyn Error>> {
    let help = String::from_utf8(success(cli().arg("--help").output()?)?)?;
    let reference = String::from_utf8(success(cli().arg("reference").output()?)?)?;
    for name in ["retouch", "project", "reference", "--dry-run", "--events"] {
        if !help.contains(name) || !reference.contains(name) {
            return Err(format!("Help or reference is missing {name}.").into());
        }
    }
    if !reference.contains("pancake-cli retouch render")
        || !reference.contains("pancake-cli project queue run")
    {
        return Err("The reference must describe nested commands.".into());
    }
    let checked_in = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/cli-reference.md");
    let _verified = success(
        cli()
            .args(["reference", "--check"])
            .arg(checked_in)
            .output()?,
    )?;
    Ok(())
}

/// Preflight resolves ordinary inputs without writing a requested export.
///
/// # Errors
/// Returns a process failure or an incorrect preflight outcome.
#[test]
fn preflight_reports_a_plan_without_rendering() -> Result<(), Box<dyn Error>> {
    let folder = tempfile::tempdir()?;
    let destination = folder.path().join("result.tif");
    let output = success(
        cli()
            .args(["--dry-run", "--json", "--input"])
            .args(frames())
            .arg("--output")
            .arg(&destination)
            .output()?,
    )?;
    let record = String::from_utf8(output)?;
    if destination.exists()
        || !record.contains(r#""status":"planned""#)
        || !record.contains("focus-near.png")
        || !record.contains("result.tif")
    {
        return Err(format!("Incorrect preflight output: {record}").into());
    }
    Ok(())
}

/// The event stream confirms an artifact only when it can be opened.
///
/// # Errors
/// Returns an execution, encoding, or event contract failure.
#[test]
fn events_confirm_a_written_tiff() -> Result<(), Box<dyn Error>> {
    let folder = tempfile::tempdir()?;
    let destination = folder.path().join("result.tif");
    let output = success(
        cli()
            .args(["--cpu", "--events=jsonl", "--input"])
            .args(frames())
            .arg("--output")
            .arg(&destination)
            .args(["--bit-depth", "16"])
            .output()?,
    )?;
    let events = String::from_utf8(output)?;
    if !events
        .lines()
        .any(|line| line.contains(r#""event":"progress""#))
        || !events.contains(r#""status":"saved""#)
        || !events.contains(r#""bit_depth":16"#)
        || std::fs::metadata(destination)?.len() == 0
    {
        return Err(format!("Incomplete delivery evidence: {events}").into());
    }
    Ok(())
}

/// A saved recipe can be moved with its inputs and replayed without changing their order.
///
/// # Errors
/// Returns a failed portable stack or a changed preflight plan.
#[test]
fn recipe_round_trips_as_project_relative_paths() -> Result<(), Box<dyn Error>> {
    let base = tempfile::tempdir()?;
    let original = base.path().join("original");
    let moved = base.path().join("moved");
    std::fs::create_dir(&original)?;
    for (frame, name) in frames().into_iter().zip(["near.png", "far.png"]) {
        let _bytes = std::fs::copy(frame, original.join(name))?;
    }
    let _record = success(
        cli()
            .current_dir(&original)
            .args([
                "--cpu",
                "--input",
                "*.png",
                "--output",
                "stack.tif",
                "--bit-depth",
                "16",
                "--dry-run",
                "--save-recipe",
                "stack.json",
            ])
            .output()?,
    )?;
    std::fs::rename(&original, &moved)?;
    let finished = success(
        cli()
            .arg("--recipe")
            .arg(moved.join("stack.json"))
            .arg("--json")
            .output()?,
    )?;
    let finished = String::from_utf8(finished)?;
    if !moved.join("stack.tif").is_file() || !finished.contains(r#""bit_depth":16"#) {
        return Err(format!("The moved stack recipe failed: {finished}").into());
    }
    let collision = cli()
        .arg("--recipe")
        .arg(moved.join("stack.json"))
        .output()?;
    if collision.status.success() {
        return Err("A portable recipe must protect existing outputs.".into());
    }
    let _replaced = success(
        cli()
            .arg("--recipe")
            .arg(moved.join("stack.json"))
            .args(["--replace-output", "--json"])
            .output()?,
    )?;
    Ok(())
}

/// An untouched stack can be reopened for a later exact Retouch inspection.
///
/// # Errors
/// Returns a failed stack, missing provenance, or malformed project.
#[test]
fn stack_delivers_an_editable_base_and_point_diagnostic() -> Result<(), Box<dyn Error>> {
    let folder = tempfile::tempdir()?;
    let project = folder.path().join("stack.pancake");
    let output = success(
        cli()
            .args(["--cpu", "--json", "--input"])
            .args(frames())
            .arg("--project-output")
            .arg(&project)
            .args(["--inspect-pixel", "1", "1"])
            .output()?,
    )?;
    let record = String::from_utf8(output)?;
    let project = pancake::retouch::Document::read_project(std::fs::File::open(project)?)?;
    if project.capture_catalog().is_none()
        || !record.contains(r#""point":[1,1]"#)
        || !record.contains(r#""artifact":"project""#)
    {
        return Err(format!("Missing editable stack or attribution: {record}").into());
    }
    Ok(())
}
