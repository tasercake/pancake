//! Public discovery, preflight, and delivery contracts.

use std::error::Error;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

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
    let removed = cli().args(["proof", "--help"]).output()?;
    if removed.status.success()
        || !String::from_utf8_lossy(&removed.stderr).contains("unrecognized subcommand 'proof'")
        || reference.contains("pancake-cli proof")
    {
        return Err("The regional proof command must be absent from the CLI.".into());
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

/// A valid filename and image signature cannot make a truncated capture ready.
///
/// # Errors
/// Returns an I/O error or a plan that accepts an unreadable capture.
#[test]
fn preflight_names_an_unreadable_capture() -> Result<(), Box<dyn Error>> {
    let folder = tempfile::tempdir()?;
    let corrupt = folder.path().join("truncated-capture.png");
    let [near, far] = frames();
    let bytes = std::fs::read(near)?;
    std::fs::write(&corrupt, bytes.get(..64).ok_or("Short fixture")?)?;
    let destination = folder.path().join("result.tif");
    let output = cli()
        .args(["--dry-run", "--json", "--input"])
        .args([far, corrupt])
        .arg("--output")
        .arg(&destination)
        .output()?;
    let record: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    if output.status.code() != Some(2_i32)
        || destination.exists()
        || record
            .pointer("/error/code")
            .and_then(serde_json::Value::as_str)
            != Some("invalid_request")
        || !String::from_utf8_lossy(&output.stderr).contains("truncated-capture.png")
    {
        return Err(format!("Incorrect corrupt-input preflight: {output:?}").into());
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
            .args([
                "--cpu",
                "--alignment-mode",
                "off",
                "--events=jsonl",
                "--input",
            ])
            .args(frames())
            .arg("--output")
            .arg(&destination)
            .output()?,
    )?;
    let events = String::from_utf8(output)?;
    if !events
        .lines()
        .any(|line| line.contains(r#""event":"progress""#))
        || !events.contains(r#""status":"saved""#)
        || !events.contains(r#""bit_depth":16"#)
        || pancake::image_io::decode(&destination)?.sample_encoding()
            != pancake::image_io::SampleEncoding::U16
    {
        return Err(format!("Incomplete delivery evidence: {events}").into());
    }
    Ok(())
}

/// The photograph from the bundled bracket is stable when the focus sweep is reversed.
///
/// # Errors
/// Returns an execution or encoding error, or a visible order-dependent difference.
#[test]
fn reversing_a_focus_bracket_preserves_the_fused_photo() -> Result<(), Box<dyn Error>> {
    let folder = tempfile::tempdir()?;
    let render = |name, sources| {
        let destination = folder.path().join(name);
        let _encoded = success(
            cli()
                .args([
                    "--cpu",
                    "--keep-order",
                    "--alignment-mode",
                    "off",
                    "--input",
                ])
                .args(sources)
                .arg("--output")
                .arg(&destination)
                .output()?,
        )?;
        Ok::<_, Box<dyn Error>>(pancake::image_io::decode(&destination)?)
    };
    let [near, far] = frames();
    let forward = render("forward.tif", [near.clone(), far.clone()])?;
    let reversed = render("reversed.tif", [far, near])?;
    if forward.samples().len() != reversed.samples().len()
        || forward
            .samples()
            .iter()
            .zip(reversed.samples())
            .any(|(&a, &b)| (a - b).abs() > 2.0 / 65535.0)
    {
        return Err("The order of the bracket changed the fused photo.".into());
    }
    Ok(())
}

/// A new project's photograph uses the same full-precision default as an immediate stack.
///
/// # Errors
/// Returns a project command failure or a raster of incorrect precision.
#[test]
fn project_render_matches_photo_format_defaults() -> Result<(), Box<dyn Error>> {
    let folder = tempfile::tempdir()?;
    let project = folder.path().join("subject.pancake");
    let _created = success(
        cli()
            .args(["project", "create", "--alignment-mode", "off", "--input"])
            .args(frames())
            .arg("--output")
            .arg(&project)
            .output()?,
    )?;
    for (file, precision) in [
        ("subject.tif", pancake::image_io::SampleEncoding::U16),
        ("subject.jpg", pancake::image_io::SampleEncoding::U8),
    ] {
        let path = folder.path().join(file);
        let _rendered = success(
            cli()
                .args(["project", "run"])
                .arg(&project)
                .args(["--cpu", "--output"])
                .arg(&path)
                .output()?,
        )?;
        if pancake::image_io::decode(&path)?.sample_encoding() != precision {
            return Err(format!("{file} does not use {precision:?}.").into());
        }
    }
    Ok(())
}

/// Stack completion follows publication of every requested file.
///
/// # Errors
/// Returns a failed render, malformed event, or incorrectly ordered delivery.
#[test]
fn events_follow_all_requested_publications() -> Result<(), Box<dyn Error>> {
    let folder = tempfile::tempdir()?;
    let output = success(
        cli()
            .args([
                "--cpu",
                "--alignment-mode",
                "off",
                "--events=jsonl",
                "--input",
            ])
            .args(frames())
            .arg("--output")
            .arg(folder.path().join("result.tif"))
            .arg("--depth-output")
            .arg(folder.path().join("depth.png"))
            .arg("--source-attribution-output")
            .arg(folder.path().join("sources.png"))
            .output()?,
    )?;
    let events = String::from_utf8(output)?
        .lines()
        .map(serde_json::from_str::<serde_json::Value>)
        .collect::<Result<Vec<_>, _>>()?;
    let mut saved = Vec::new();
    for event in &events {
        if event["event"] == "progress" && event["state"] == "completed" && saved.len() != 3 {
            return Err(
                format!("Reported completion before both diagnostic files: {event}").into(),
            );
        }
        if event["event"] == "artifact_progress" && event["state"] == "saved" {
            let path = event["path"].as_str().ok_or("Missing saved path.")?;
            if std::fs::metadata(path)?.len() == 0 {
                return Err(format!("Reported an empty export at {path}.").into());
            }
            saved.push(
                event["artifact"]
                    .as_str()
                    .ok_or("Missing saved artifact.")?,
            );
        }
    }
    let final_event = events.last().ok_or("Missing final event.")?;
    if saved != ["image", "relative_depth", "source_attribution"]
        || final_event["event"] != "finished"
        || final_event["status"] != "completed"
    {
        return Err(format!("Missing publication events: {saved:?}, {final_event}").into());
    }
    Ok(())
}

/// Keep a committed image, identify a lost delivery race, and report the files left unwritten.
///
/// # Errors
/// Returns a fixture, process, or delivery contract failure.
#[test]
fn partial_delivery_reports_each_artifact() -> Result<(), Box<dyn Error>> {
    let folder = tempfile::tempdir()?;
    let image = folder.path().join("result.tif");
    let depth = folder.path().join("depth.png");
    let project = folder.path().join("result.pancake");
    let [near, far] = frames();
    let input = (0..16_u8)
        .map(|index| {
            let path = folder.path().join(format!("source-{index}.png"));
            let source = if index < 8 { &near } else { &far };
            std::fs::copy(source, &path).map(|_| path)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut child = cli()
        .args([
            "--cpu",
            "--alignment-mode",
            "off",
            "--events=jsonl",
            "--input",
        ])
        .args(input)
        .arg("--output")
        .arg(&image)
        .arg("--depth-output")
        .arg(&depth)
        .arg("--project-output")
        .arg(&project)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdout = BufReader::new(child.stdout.take().ok_or("Missing progress stream.")?);
    let mut first = String::new();
    let _read = stdout.read_line(&mut first)?;
    std::fs::File::create_new(&depth)?.write_all(b"another process wrote this file")?;
    let mut remaining = String::new();
    let _read = stdout.read_to_string(&mut remaining)?;
    if child.wait()?.code() != Some(1_i32) || !first.contains(r#""event":"progress""#) {
        return Err(
            format!("Expected a delivery failure after progress. {first}{remaining}").into(),
        );
    }
    let final_record: serde_json::Value =
        serde_json::from_str(remaining.lines().last().ok_or("Missing final event.")?)?;
    let artifacts = final_record
        .get("artifacts")
        .and_then(serde_json::Value::as_array)
        .ok_or("Missing artifact receipts.")?;
    let statuses = artifacts
        .iter()
        .filter_map(|artifact| artifact.get("status")?.as_str())
        .collect::<Vec<_>>();
    if statuses != ["saved", "failed", "not_attempted"]
        || !image.is_file()
        || std::fs::read(&depth)? != b"another process wrote this file"
        || project.exists()
    {
        return Err(format!("Incorrect partial delivery: {final_record}").into());
    }
    Ok(())
}

/// Older settings and relative originals can be opened through the project workflow.
///
/// # Errors
/// Returns an obsolete save command, failed project render, or unprotected output.
#[test]
fn older_settings_open_as_a_project_with_relative_paths() -> Result<(), Box<dyn Error>> {
    let base = tempfile::tempdir()?;
    let original = base.path().join("original");
    let moved = base.path().join("moved");
    std::fs::create_dir(&original)?;
    for (frame, name) in frames().into_iter().zip(["near.png", "far.png"]) {
        let _bytes = std::fs::copy(frame, original.join(name))?;
    }
    std::fs::write(
        original.join("stack.json"),
        serde_json::to_vec(&serde_json::json!({
            "version": 1_i32, "inputs": ["near.png", "far.png"],
            "settings": {"alignment": "off", "bit_depth": "16"},
        }))?,
    )?;
    std::fs::rename(&original, &moved)?;
    let help = String::from_utf8(success(cli().arg("--help").output()?)?)?;
    if help.contains("--recipe") || help.contains("--save-recipe") {
        return Err("The CLI should use projects for saving settings.".into());
    }
    let run = || {
        let mut command = cli();
        let _arguments = command
            .args(["project", "run", "--cpu"])
            .arg(moved.join("stack.json"))
            .arg("--output")
            .arg(moved.join("stack.tif"));
        command
    };
    let _result = success(run().output()?)?;
    if !moved.join("stack.tif").is_file() || run().output()?.status.success() {
        return Err("The opened project must render and protect the existing output.".into());
    }
    let _replaced = success(run().arg("--replace-output").output()?)?;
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
            .args(["--cpu", "--alignment-mode", "off", "--json", "--input"])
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

/// A newly exported workfile opens through both project and Retouch commands.
/// # Errors
/// Returns a failed stack or an inconsistent workfile reader.
#[test]
fn new_editable_stack_opens_in_project_commands() -> Result<(), Box<dyn Error>> {
    let folder = tempfile::tempdir()?;
    let workfile = folder.path().join("editable.pancake");
    let _receipt = success(
        cli()
            .args(["--cpu", "--alignment-mode", "off", "--input"])
            .args(frames())
            .arg("--project-output")
            .arg(&workfile)
            .output()?,
    )?;
    let _retouch = success(
        cli()
            .args(["retouch", "inspect"])
            .arg(&workfile)
            .arg("--json")
            .output()?,
    )?;
    let recipe = success(cli().args(["project", "inspect"]).arg(&workfile).output()?)?;
    let project = pancake::project::Project::decode(&recipe)?;
    if project.recipe.frames.len() != 2 {
        return Err("The project opener omitted the workfile's source recipe.".into());
    }
    Ok(())
}

/// An uncertain fit still produces the requested TIFF, diagnostic and editable workfile.
/// # Errors
/// Returns a fixture error or an incorrect delivery outcome.
#[test]
fn uncertain_alignment_delivers_with_a_warning() -> Result<(), Box<dyn Error>> {
    let folder = tempfile::tempdir()?;
    let flat = folder.path().join("flat.png");
    let flat_image = pancake::image_io::RgbImage::new(192, 128, [0.3_f32; 3].repeat(192 * 128))?;
    pancake::image_io::export(
        &flat,
        &flat_image,
        pancake::config::BitDepth::Eight,
        95,
        &[],
    )?;
    let [first, _] = frames();
    let destination = folder.path().join("stack.tif");
    let depth = folder.path().join("depth.png");
    let workfile = folder.path().join("stack.pancake");
    let arguments = [
        "--cpu",
        "--keep-order",
        "--registration-report",
        "--json",
        "--input",
    ];
    let delivered = cli()
        .args(arguments)
        .args([&first, &flat])
        .arg("--output")
        .arg(&destination)
        .arg("--depth-output")
        .arg(&depth)
        .arg("--project-output")
        .arg(&workfile)
        .output()?;
    let report: serde_json::Value = serde_json::from_slice(&delivered.stdout)?;
    if !delivered.status.success()
        || report
            .pointer("/status")
            .and_then(serde_json::Value::as_str)
            != Some("completed")
        || report
            .pointer("/registration/frames/1/status")
            .and_then(serde_json::Value::as_str)
            != Some("uncertain")
        || !destination.is_file()
        || !depth.is_file()
        || !workfile.is_file()
        || !report
            .get("artifacts")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|artifacts| {
                artifacts.len() == 3
                    && artifacts.iter().all(|artifact| {
                        artifact.get("status").and_then(serde_json::Value::as_str) == Some("saved")
                    })
            })
    {
        return Err(
            format!("Expected a TIFF and workfile with an alignment warning. {report}").into(),
        );
    }
    Ok(())
}

/// Reproduce a render from its frozen registration, without re-estimating it.
/// # Errors
/// Returns an invalid saved variant or changed replay pixels.
#[test]
fn verified_replay_uses_the_recorded_registration() -> Result<(), Box<dyn Error>> {
    let folder = tempfile::tempdir()?;
    let original = folder.path().join("corrected.tif");
    let workfile = folder.path().join("edited.pancake");
    let _rendered = success(
        cli()
            .args(["--cpu", "--keep-order", "--bit-depth", "16"])
            .arg("--input")
            .args(frames())
            .arg("--output")
            .arg(&original)
            .arg("--project-output")
            .arg(&workfile)
            .output()?,
    )?;
    let project = pancake::retouch::Document::read_stack_project(std::fs::File::open(workfile)?)?
        .ok_or("Missing frozen stack recipe.")?;
    let recipe = (*project).clone();
    let variant = recipe.variants.first().ok_or("Missing saved variant.")?;
    let name = variant.name.clone();
    let saved = folder.path().join("recipe.pancake");
    std::fs::write(&saved, recipe.encode()?)?;
    let replayed = folder.path().join("replayed.tif");
    let _verified = success(
        cli()
            .args(["project", "run"])
            .arg(&saved)
            .args(["--variant", &name, "--cpu", "--output"])
            .arg(&replayed)
            .output()?,
    )?;
    if std::fs::read(original)? != std::fs::read(replayed)? {
        return Err(
            "The verified replay did not reproduce the recorded alignment and crop.".into(),
        );
    }
    Ok(())
}
