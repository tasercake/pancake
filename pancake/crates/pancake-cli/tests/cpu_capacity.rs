//! Native entry point for projects handed off by the browser.

use std::path::{Path, PathBuf};
use std::process::Command;

use pancake::config::{AlignmentMode, BitDepth, DevicePreference, JobSettings};
use pancake::project::{Project, Recipe};

/// Relative sources in a browser handoff resolve from the project file.
///
/// # Errors
/// Returns an unavailable capture, unexpected delivery behavior, or a CPU stack error.
#[test]
fn a_desktop_handoff_runs_from_outside_the_source_folder() -> Result<(), Box<dyn std::error::Error>>
{
    let scratch = tempfile::tempdir()?;
    let moved = scratch.path().join("relocated");
    std::fs::create_dir(&moved)?;
    let sample_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../assets/quickstart");
    for name in ["focus-near.png", "focus-far.png"] {
        let _copied = std::fs::copy(sample_root.join(name), moved.join(name))?;
    }
    let settings = JobSettings {
        alignment: AlignmentMode::Off,
        device: DevicePreference::Cpu,
        bit_depth: BitDepth::Sixteen,
        ..JobSettings::default()
    };
    let mut recipe = Recipe::new(
        ["focus-near.png", "excluded.png", "focus-far.png"].map(PathBuf::from),
        settings,
    );
    recipe
        .frames
        .get_mut(1)
        .ok_or("Missing fixture frame.")?
        .included = false;
    let project = moved.join("browser-desktop.pancake");
    std::fs::write(&project, Project::new("Browser bracket", recipe).encode()?)?;
    let destination = scratch.path().join("native.tif");
    let result = Command::new(env!("CARGO_BIN_EXE_pancake-cli"))
        .current_dir(scratch.path())
        .args(["project", "run"])
        .arg(&project)
        .arg("--output")
        .arg(&destination)
        .output()?;
    if !result.status.success() {
        return Err(String::from_utf8_lossy(&result.stderr).into_owned().into());
    }
    let image = pancake::image_io::decode(&destination)?;
    if [image.width(), image.height()] != [192, 128]
        || image.sample_encoding() != pancake::image_io::SampleEncoding::U16
    {
        return Err("The desktop handoff altered the capture size or output precision.".into());
    }
    Ok(())
}
