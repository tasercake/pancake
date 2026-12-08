//! Exercise a regional proof against the exact pixels of a completed stack.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;

use pancake::image_io::{RgbImage, decode};
use pancake::registration::Bounds;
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
fn success(output: Output) -> Result<(), Box<dyn Error>> {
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
        cli()
            .args(["--cpu", "--keep-order", "--bit-depth", "16", "--input"])
            .args(inputs())
            .arg("--output")
            .arg(&full)
            .output()?,
    )?;
    let proof_command = || {
        let mut command = cli();
        let _arguments = command
            .args(["proof", "render", "--cpu", "--keep-order", "--input"])
            .args(inputs())
            .args(["--region", "11,17,21,19", "--output"])
            .arg(&proof);
        command
    };
    success(proof_command().output()?)?;
    let retained = decode(&full)?;
    let crop = decode(&proof)?;
    if [crop.width(), crop.height()] != [21, 19] || crop.icc_profile() != retained.icc_profile() {
        return Err("The proof did not preserve dimensions and working color.".into());
    }
    for (row, actual) in crop.samples().chunks_exact(21 * 3).enumerate() {
        let offset = row
            .saturating_add(17)
            .saturating_mul(retained.width())
            .saturating_add(11)
            .saturating_mul(3);
        let target = retained
            .samples()
            .get(offset..offset.saturating_add(21 * 3))
            .ok_or("Proof coordinates exceed the full stack.")?;
        if !target
            .iter()
            .zip(actual)
            .all(|(&expected, &actual)| expected.to_bits() == actual.to_bits())
        {
            return Err(format!("The proof changed retained pixels on row {row}.").into());
        }
    }
    let before = std::fs::read(&proof)?;
    if proof_command().output()?.status.success() || std::fs::read(&proof)? != before {
        return Err("A proof invocation replaced an existing destination.".into());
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
    success(compare("3,2,2,1")?)?;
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
