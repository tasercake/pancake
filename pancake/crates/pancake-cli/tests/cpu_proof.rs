//! Exercise a regional proof against the exact pixels of a completed stack.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;

use pancake::config::{
    AlignmentCorrection, BitDepth, DevicePreference, JobSettings, ReviewPolicy, recipe::StackRecipe,
};
use pancake::image_io::{RgbImage, decode};
use pancake::registration::{Bounds, Resampling};
use pancake::retouch::Document;

/// The same explicitly ordered example frames for both invocations.
fn inputs() -> [PathBuf; 2] {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../assets/quickstart");
    [folder.join("focus-near.png"), folder.join("focus-far.png")]
}

/// Run the binary built by Cargo.
fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_pancake-cli"))
}

/// Show the actual diagnostic when an invocation fails.
/// # Errors
/// Returns the CLI diagnostic.
fn success(output: &Output) -> Result<(), Box<dyn Error>> {
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).into_owned().into())
    }
}

/// The proof uses source-resolution pixels, absolute coordinates and the standard encoder.
/// # Errors
/// Returns an invocation, decode, geometry, or numeric equality failure.
#[test]
fn regional_pixels_match_a_full_stack_and_preserve_the_destination() -> Result<(), Box<dyn Error>> {
    let folder = tempfile::tempdir()?;
    let full = folder.path().join("full.tif");
    let proof = folder.path().join("proof.tif");
    success(
        &cli()
            .args([
                "--cpu",
                "--alignment-mode",
                "off",
                "--keep-order",
                "--bit-depth",
                "16",
                "--input",
            ])
            .args(inputs())
            .arg("--output")
            .arg(&full)
            .output()?,
    )?;
    let proof_command = || {
        let mut command = cli();
        let _arguments = command
            .args([
                "proof",
                "render",
                "--cpu",
                "--alignment-mode",
                "off",
                "--keep-order",
                "--input",
            ])
            .args(inputs())
            .args(["--region", "11,17,21,19", "--output"])
            .arg(&proof);
        command
    };
    success(&proof_command().output()?)?;
    require_crop(&decode(&full)?, &decode(&proof)?, [11, 17, 21, 19])?;
    let before = fs::read(&proof)?;
    if proof_command().output()?.status.success() || fs::read(&proof)? != before {
        return Err("A proof invocation replaced an existing destination.".into());
    }
    Ok(())
}

/// Both recorded reconstruction rules must see the same registered subpixel samples.
/// # Errors
/// Returns an invocation or numeric equality error, including an insensitive fixture.
#[test]
fn registered_proofs_match_full_renders_for_bilinear_and_cubic_recipes()
-> Result<(), Box<dyn Error>> {
    let folder = tempfile::tempdir()?;
    let names = ["near.png", "far.png"];
    let originals = names.map(|name| folder.path().join(name));
    for (source, destination) in inputs().iter().zip(&originals) {
        let _copied = fs::copy(source, destination)?;
    }
    let mut witnesses = Vec::new();
    for (name, sampling) in [
        ("bilinear", Resampling::Bilinear),
        ("cubic", Resampling::Cubic),
    ] {
        let settings = JobSettings {
            device: DevicePreference::Cpu,
            bit_depth: BitDepth::Sixteen,
            alignment_correction: Some(AlignmentCorrection::new(2, [3.5, -2.25])?),
            alignment_resampling: sampling,
            auto_crop: false,
            review_policy: ReviewPolicy::AllowWarnings,
            ..JobSettings::default()
        };
        let recipe = folder.path().join(format!("{name}.json"));
        let document = StackRecipe::new(names.map(str::to_owned).to_vec(), settings, Vec::new())?;
        let _written = document.write_file(&recipe, &originals)?;
        let full = folder.path().join(format!("{name}.tif"));
        let proof = folder.path().join(format!("{name}-proof.tif"));
        success(
            &cli()
                .arg("--recipe")
                .arg(&recipe)
                .arg("--output")
                .arg(&full)
                .output()?,
        )?;
        success(
            &cli()
                .args(["proof", "render", "--recipe"])
                .arg(&recipe)
                .args(["--region", "85,32,70,52", "--output"])
                .arg(&proof)
                .output()?,
        )?;
        let proof = decode(&proof)?;
        require_crop(&decode(&full)?, &proof, [85, 32, 70, 52])?;
        witnesses.push(
            proof
                .samples()
                .iter()
                .map(|value| value.to_bits())
                .collect::<Vec<_>>(),
        );
    }
    if matches!(witnesses.as_slice(), [a, b] if a == b) {
        return Err("The selected crop must distinguish the two sampling rules.".into());
    }
    Ok(())
}

/// Check exact RGB and color metadata at a rectangle's absolute stack position.
/// # Errors
/// Returns invalid geometry, working color, or any difference in retained RGB.
fn require_crop(
    full: &RgbImage,
    proof: &RgbImage,
    [column, row, width, height]: [usize; 4],
) -> Result<(), Box<dyn Error>> {
    if [proof.width(), proof.height()] != [width, height]
        || proof.icc_profile() != full.icc_profile()
    {
        return Err("The proof did not preserve dimensions and working color.".into());
    }
    let stride = width.saturating_mul(3);
    for (sample_row, actual) in proof.samples().chunks_exact(stride).enumerate() {
        let offset = sample_row
            .saturating_add(row)
            .saturating_mul(full.width())
            .saturating_add(column)
            .saturating_mul(3);
        let target = full
            .samples()
            .get(offset..offset.saturating_add(stride))
            .ok_or("Proof coordinates exceed the full stack.")?;
        if !target
            .iter()
            .zip(actual)
            .all(|(&expected, &current)| expected.to_bits() == current.to_bits())
        {
            return Err(format!("The proof changed retained pixels on row {sample_row}.").into());
        }
    }
    Ok(())
}

/// Save individually colored versions cropped at different absolute origins.
/// # Errors
/// Returns a numerical, geometry, or file error.
fn save_variant(path: &Path, x: usize, green: f32) -> Result<(), Box<dyn Error>> {
    let image = RgbImage::new(4, 4, [0.0, green, 0.0].repeat(16))?;
    let crop = Bounds::new(x, 1, 4, 4)?;
    Ok(Document::new(Arc::new(image), crop)?.save_file(path)?)
}

/// Comparison reads immutable bases and clips both images at the same absolute pixels.
/// # Errors
/// Returns changed pixels, an incorrect dimension, or an unexpected success.
#[test]
fn comparison_exports_the_same_window_of_each_saved_render() -> Result<(), Box<dyn Error>> {
    let folder = tempfile::tempdir()?;
    let a = folder.path().join("a.pancake");
    let b = folder.path().join("b.pancake");
    let output_a = folder.path().join("a.tif");
    let output_b = folder.path().join("b.tif");
    save_variant(&a, 1, 0.0)?;
    save_variant(&b, 3, 1.0)?;
    let compare = |region: &str| {
        let mut command = cli();
        let _arguments = command
            .args(["proof", "compare", "--a"])
            .arg(&a)
            .arg("--b")
            .arg(&b)
            .args(["--region", region, "--output-a"])
            .arg(&output_a)
            .arg("--output-b")
            .arg(&output_b);
        command.output()
    };
    if compare("2,2,2,1")?.status.success() || output_a.exists() || output_b.exists() {
        return Err("Comparison must reject proof pixels outside either crop.".into());
    }
    success(&compare("3,2,2,1")?)?;
    let a = decode(&output_a)?;
    let b = decode(&output_b)?;
    if [a.width(), a.height(), b.width(), b.height()] != [2, 1, 2, 1]
        || !a
            .samples()
            .iter()
            .all(|pixel| pixel.to_bits() == 0.0_f32.to_bits())
        || b.samples()
            .iter()
            .map(|pixel| pixel.to_bits())
            .ne([0.0_f32, 1.0, 0.0, 0.0, 1.0, 0.0].map(f32::to_bits))
    {
        return Err("Comparison did not preserve original sizes and colors.".into());
    }
    Ok(())
}
