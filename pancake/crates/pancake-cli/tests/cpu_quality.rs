//! Public quality reports for checked brackets and completed stacks.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use pancake::config::BitDepth;
use pancake::image_io::{ExportFormat, RgbImage, encode_bytes};
use serde_json::Value;

/// Size of the analytical bracket, including several independent review cells.
const SIZE: [usize; 2] = [192, 128];

/// Write deterministic RGB from one analytically specified focus or exposure plane.
///
/// # Errors
/// Returns a failed raster construction, encoding or write.
fn frame(
    folder: &Path,
    index: usize,
    luma: impl Fn(usize, usize) -> f32,
) -> Result<PathBuf, Box<dyn Error>> {
    let [width, height] = SIZE;
    let samples = (0..height)
        .flat_map(|y| (0..width).map(move |x| [x, y]))
        .flat_map(|[x, y]| [luma(x, y); 3])
        .collect();
    let image = RgbImage::new(width, height, samples)?;
    let data = encode_bytes(&image, ExportFormat::Png, BitDepth::Sixteen, 90)?;
    let path = folder.join(format!("{index}.png"));
    std::fs::write(&path, data)?;
    Ok(path)
}

/// Resolve the CLI from this build.
fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_pancake-cli"))
}

/// Report both diagnostic streams if the process fails.
///
/// # Errors
/// Returns a process failure or invalid structured output.
fn report(output: &Output) -> Result<Value, Box<dyn Error>> {
    if !output.status.success() {
        return Err(format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        )
        .into());
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}

/// A triangle wave represents real texture without a narrow peak in its focus evidence.
fn soft_detail(x: usize) -> f32 {
    let phase = u8::try_from(x & 31).unwrap_or_default();
    let rising = phase.min(32_u8.saturating_sub(phase));
    f32::from(rising).mul_add(0.033, 0.19)
}

/// A sharply bounded stripe supports the same capture scale.
const fn crisp_detail(x: usize) -> f32 {
    if x.is_multiple_of(4) { 0.75 } else { 0.25 }
}

/// Clean and interrupted exposure progression have the same synthetic scene structure.
fn bracket_detail(x: usize, y: usize) -> f32 {
    if y < 56 {
        crisp_detail(x)
    } else {
        soft_detail(x)
    }
}

/// Bracket diagnostics identify a flash outlier and give weak-focus areas without writing a render.
///
/// # Errors
/// Returns a failed bracket, missing summary, or incorrect warning.
#[test]
fn frame_review_reports_brightness_and_weak_focus() -> Result<(), Box<dyn Error>> {
    let folder = tempfile::tempdir()?;
    let paths = [
        frame(folder.path(), 1, bracket_detail)?,
        frame(folder.path(), 2, |x, y| bracket_detail(x, y) * 0.43)?,
        frame(folder.path(), 3, bracket_detail)?,
    ];
    let result = report(
        &cli()
            .args(["--cpu", "--check-frames", "--input"])
            .args(paths)
            .output()?,
    )?;
    let quality = result.get("quality").ok_or("No frame-quality report.")?;
    let frames = quality
        .get("frames")
        .and_then(Value::as_array)
        .ok_or("No per-frame quality summary.")?;
    if frames.len() != 3
        || frames
            .iter()
            .any(|row| row.get("sharpness").and_then(Value::as_f64).is_none())
        || frames
            .get(1)
            .and_then(|row| row.get("exposure_deviation"))
            .and_then(Value::as_f64)
            .is_none()
        || frames
            .iter()
            .any(|row| row.get("dominant_share").and_then(Value::as_f64).is_some())
    {
        return Err(format!("Incorrect frame quality summary: {quality}").into());
    }
    let regions = quality
        .get("regions")
        .and_then(Value::as_array)
        .ok_or("No review regions.")?;
    if !regions.iter().any(|region| {
        region.get("issue").and_then(Value::as_str) == Some("weak_focus")
            && region
                .get("bounds")
                .and_then(Value::as_array)
                .and_then(|bounds| bounds.get(1))
                .and_then(Value::as_u64)
                .is_some_and(|top| top >= 56)
    }) {
        return Err(format!("The deliberately soft texture was not reported: {quality}").into());
    }
    Ok(())
}

/// A bright textured feature moves across an otherwise stable background.
fn moving_detail(x: usize, y: usize, origin: usize) -> f32 {
    let background = crisp_detail(x).mul_add(0.22, 0.29);
    if (origin..origin.saturating_add(32)).contains(&x) && (32..96).contains(&y) {
        background + 0.33
    } else {
        background
    }
}

/// A completed render supplies measured dominant shares and actionable motion candidates.
///
/// # Errors
/// Returns a failed render or missing quality evidence.
#[test]
fn retained_result_reports_source_shares_and_motion() -> Result<(), Box<dyn Error>> {
    let folder = tempfile::tempdir()?;
    let paths = [
        frame(folder.path(), 1, |x, y| moving_detail(x, y, 16))?,
        frame(folder.path(), 2, |x, y| moving_detail(x, y, 128))?,
    ];
    let destination = folder.path().join("output.tif");
    let plain = folder.path().join("plain.tif");
    let result = report(
        &cli()
            .args([
                "--cpu",
                "--alignment-mode",
                "off",
                "--json",
                "--registration-report",
                "--input",
            ])
            .args(&paths)
            .arg("--output")
            .arg(&destination)
            .output()?,
    )?;
    let _receipt = report(
        &cli()
            .args(["--cpu", "--alignment-mode", "off", "--json", "--input"])
            .args(&paths)
            .arg("--output")
            .arg(&plain)
            .output()?,
    )?;
    if std::fs::read(plain)? != std::fs::read(destination)? {
        return Err("Advisory reporting changed the delivered image bytes.".into());
    }
    let quality = result
        .get("registration")
        .and_then(|record| record.get("quality"))
        .ok_or("No retained result quality report.")?;
    let frames = quality
        .get("frames")
        .and_then(Value::as_array)
        .ok_or("No quality summaries.")?;
    let shares: Vec<_> = frames
        .iter()
        .filter_map(|row| row.get("dominant_share").and_then(Value::as_f64))
        .collect();
    if shares.len() != 2 || (shares.iter().sum::<f64>() - 1.0).abs() > 0.000_01_f64 {
        return Err(format!("Dominant-source sample shares should sum to one: {quality}").into());
    }
    let regions = quality
        .get("regions")
        .and_then(Value::as_array)
        .ok_or("No review regions.")?;
    if !regions.iter().any(|region| {
        region.get("issue").and_then(Value::as_str) == Some("possible_motion")
            && region.get("related_frames") == Some(&serde_json::json!([0_usize, 1_usize]))
    }) {
        return Err(format!("The translated feature was not reported: {quality}").into());
    }
    Ok(())
}

/// An illumination step preserves the positions of the texture beneath it.
///
/// # Errors
/// Returns a failed render or a motion finding caused solely by an illumination step.
#[test]
fn local_brightness_change_preserves_structure() -> Result<(), Box<dyn Error>> {
    let folder = tempfile::tempdir()?;
    let paths = [
        frame(folder.path(), 1, |x, _| crisp_detail(x).mul_add(0.22, 0.29))?,
        frame(folder.path(), 2, |x, y| moving_detail(x, y, 16))?,
    ];
    let result = report(
        &cli()
            .args([
                "--cpu",
                "--alignment-mode",
                "off",
                "--json",
                "--quality-report",
                "--input",
            ])
            .args(&paths)
            .arg("--output")
            .arg(folder.path().join("output.tif"))
            .output()?,
    )?;
    let regions = result
        .pointer("/registration/quality/regions")
        .and_then(Value::as_array)
        .ok_or("No review regions.")?;
    if regions
        .iter()
        .any(|region| region["issue"] == "possible_motion")
        || !regions.iter().any(|region| {
            region["issue"] == "local_brightness_change"
                && region["related_frames"] == serde_json::json!([0_usize, 1_usize])
        })
    {
        return Err(format!("Local illumination reported as {regions:?}.").into());
    }
    Ok(())
}

/// A uniform studio backdrop cannot establish a focus gap or scene motion.
///
/// # Errors
/// Returns a failed render or a false advisory finding.
#[test]
fn uniform_regions_remain_unresolved_without_false_findings() -> Result<(), Box<dyn Error>> {
    let folder = tempfile::tempdir()?;
    let paths = [
        frame(folder.path(), 1, |_, _| 0.4)?,
        frame(folder.path(), 2, |_, _| 0.4)?,
    ];
    let result = report(
        &cli()
            .args(["--cpu", "--check-frames", "--input"])
            .args(paths)
            .output()?,
    )?;
    let quality = result.get("quality").ok_or("No frame-quality report.")?;
    if quality
        .get("regions")
        .and_then(Value::as_array)
        .is_none_or(|regions| !regions.is_empty())
    {
        return Err(format!("The uniform background suggested a defect: {quality}").into());
    }
    Ok(())
}
