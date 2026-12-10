//! Public headless diagnostics for execution settings, progress and export.

use std::path::Path;
use std::process::Command;

use clap as _;
use pancake::config::{BitDepth, DevicePreference};
use pancake::image_io::{RgbImage, SampleEncoding, decode, export};
use pancake::runtime::select_runtime;

/// A single numerical stack can furnish the fused image and all diagnostic files.
///
/// # Errors
/// Returns fixture, process, raster, or animation inspection errors.
#[test]
fn diagnostic_exports_share_the_stack() -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    write_sources(directory.path())?;
    let outcome = headless_command(directory.path(), "parfait")
        .args([
            "--cpu",
            "--output",
            "stack.tif",
            "--bit-depth",
            "16",
            "--depth-output",
            "depth.PNG",
            "--wiggle-output",
            "wiggle.apng",
            "--wiggle-magnitude",
            "0",
            "--wiggle-speed",
            "2",
            "--wiggle-pivot",
            "25",
            "--source-attribution-output",
            "sources.png",
        ])
        .output()?;
    let standard = String::from_utf8(outcome.stdout)?;
    let diagnostics = String::from_utf8(outcome.stderr)?;
    if !outcome.status.success() || standard.matches("progress 2/2").count() != 1 {
        return Err(format!("Expected one stack: {standard}\n{diagnostics}").into());
    }
    if !["depth.PNG", "wiggle.apng", "sources.png"]
        .into_iter()
        .all(|name| diagnostics.contains(name))
    {
        return Err(format!("The delivered filenames were missing: {diagnostics}").into());
    }
    let stack = decode(&directory.path().join("stack.tif"))?;
    let depth = decode(&directory.path().join("depth.PNG"))?;
    let encoded_depth = std::fs::read(directory.path().join("depth.PNG"))?;
    if [stack.width(), stack.height()] != [13, 11]
        || [depth.width(), depth.height()] != [13, 11]
        || encoded_depth.get(24..26) != Some(&[16, 0])
    {
        return Err("Expected full-size fused pixels and a grayscale sixteen-bit PNG.".into());
    }
    let wiggle = std::fs::read(directory.path().join("wiggle.apng"))?;
    if !wiggle.starts_with(b"\x89PNG\r\n\x1a\n")
        || !wiggle.windows(4).any(|chunk| chunk == b"acTL")
        || wiggle.windows(4).filter(|chunk| *chunk == b"fcTL").count() < 2
    {
        return Err("Expected an animated PNG with more than one frame.".into());
    }
    Ok(())
}

/// Invalid diagnostic destinations fail before any stack progress or delivery.
///
/// # Errors
/// Returns a fixture, process, or unsafe publication error.
#[test]
fn diagnostic_destination_preflight_protects_existing_files()
-> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    write_sources(directory.path())?;
    let original_depth = directory.path().join("existing.png");
    std::fs::write(&original_depth, b"keep the previous depth map")?;
    let first = directory.path().join("first.png");
    let original_source = std::fs::read(&first)?;
    std::fs::hard_link(&first, directory.path().join("source-copy.png"))?;
    for (args, expected) in [
        (
            &["--output", "fused.tif", "--depth-output", "existing.png"][..],
            "already exists",
        ),
        (
            &["--output", "same.png", "--depth-output", "./same.png"][..],
            "same destination",
        ),
        (
            &[
                "--depth-output",
                "same.png",
                "--wiggle-output",
                "./same.png",
            ][..],
            "same destination",
        ),
        (
            &[
                "--output",
                "fused.tif",
                "--depth-output",
                "source-copy.png",
                "--replace-diagnostics",
            ][..],
            "aliases input",
        ),
        (&["--depth-output", "wrong.jpg"][..], "wrong.jpg"),
        (
            &["--wiggle-output", "motion.apng", "--wiggle-speed", "3"][..],
            "speed",
        ),
    ] {
        let outcome = cmd(directory.path()).args(args).output()?;
        let diagnostic = String::from_utf8(outcome.stderr)?;
        if outcome.status.code() != Some(2_i32)
            || !outcome.stdout.is_empty()
            || !diagnostic.contains(expected)
        {
            return Err(format!("{args:?} was not rejected before stacking: {diagnostic}").into());
        }
    }
    if directory.path().join("fused.tif").exists()
        || directory.path().join("same.png").exists()
        || std::fs::read(&original_depth)? != b"keep the previous depth map"
        || std::fs::read(first)? != original_source
    {
        return Err("An invalid request changed a file or published a fused image.".into());
    }
    Ok(())
}

/// Explicit replacement allows a diagnostic-only export without a fused destination.
///
/// # Errors
/// Returns fixture, executable, or delivery verification errors.
#[test]
fn diagnostic_only_export_can_replace_a_prior_delivery() -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    write_sources(directory.path())?;
    let depth = directory.path().join("depth.png");
    std::fs::write(&depth, b"previous depth")?;
    let outcome = cmd(directory.path())
        .args(["--depth-output", "depth.png", "--replace-diagnostics"])
        .output()?;
    if !outcome.status.success()
        || std::fs::read(&depth)?.get(24..26) != Some(&[16, 0])
        || decode(&depth)?.width() != 13
    {
        return Err(format!(
            "Expected a confirmed diagnostic-only replacement: {}",
            String::from_utf8(outcome.stderr)?
        )
        .into());
    }
    Ok(())
}

/// A diagnostic-only stack delivers a data PNG with ordered original labels.
/// # Errors
/// Returns a fixture, CLI, or source attribution format error.
#[test]
fn source_attribution_only_delivers_the_retained_records() -> Result<(), Box<dyn std::error::Error>>
{
    let directory = tempfile::tempdir()?;
    write_sources(directory.path())?;
    let outcome = headless_command(directory.path(), "parfait")
        .args(["--cpu", "--source-attribution-output", "source.png"])
        .output()?;
    let diagnostics = String::from_utf8(outcome.stderr)?;
    if !outcome.status.success() || !diagnostics.contains("source.png") {
        return Err(format!("Expected a source attribution delivery: {diagnostics}").into());
    }
    if String::from_utf8(outcome.stdout)?
        .matches("progress 2/2")
        .count()
        != 1
    {
        return Err("Expected one completed stack for the attribution export.".into());
    }
    let path = directory.path().join("source.png");
    let encoded = std::fs::read(&path)?;
    let data = String::from_utf8_lossy(&encoded);
    let pixels = decode(&path)?;
    if encoded.get(24..26) != Some(&[16, 2])
        || !data.contains("pancake-source-attribution-v1")
        || !data.contains(r#""frames":["first.png","second.png"]"#)
        || [pixels.width(), pixels.height()] != [13, 11]
        || pixels.samples().get(..3) != Some(&[0.0, 32_768.0 / 65_535.0, 1.0])
    {
        return Err("Expected exact RGB16 attribution codes and original names.".into());
    }
    Ok(())
}

/// Exposure Fusion rejects attribution before any requested file is written.
/// # Errors
/// Returns a fixture, CLI, or protected destination error.
#[test]
fn unsupported_source_attribution_fails_before_stacking() -> Result<(), Box<dyn std::error::Error>>
{
    let directory = tempfile::tempdir()?;
    write_sources(directory.path())?;
    let outcome = headless_command(directory.path(), "exposure_fusion")
        .args([
            "--cpu",
            "--output",
            "photo.tif",
            "--source-attribution-output",
            "source.png",
        ])
        .output()?;
    let diagnostic = String::from_utf8(outcome.stderr)?;
    if outcome.status.code() != Some(2_i32)
        || !diagnostic.contains("Source attribution requires --method parfait.")
        || !outcome.stdout.is_empty()
        || directory.path().join("photo.tif").exists()
        || directory.path().join("source.png").exists()
    {
        return Err(
            format!("Expected an unsupported attribution method error: {diagnostic}").into(),
        );
    }
    Ok(())
}

/// Environment mistakes fail before numerical processing and preserve exports.
///
/// # Errors
///
/// Returns a fixture, process, diagnostic or existing-export integrity error.
#[test]
fn invalid_or_conflicting_runtime_preserves_the_export() -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    write_sources(directory.path())?;
    let destination = directory.path().join("previous.png");
    std::fs::write(&destination, b"previous export").map_err(|error| error.to_string())?;
    for (runtime, expected) in [
        ("unknown-runtime", ["PANCAKE_RUNTIME", "unknown-runtime"]),
        ("wgpu", ["wgpu", "conflicts with explicit CPU"]),
    ] {
        let outcome = cmd(directory.path())
            .env("PANCAKE_RUNTIME", runtime)
            .args(["--output", "previous.png", "--replace-output"])
            .output()
            .map_err(|error| error.to_string())?;
        let message = String::from_utf8(outcome.stderr).map_err(|error| error.to_string())?;
        if outcome.status.success() || !expected.into_iter().all(|term| message.contains(term)) {
            return Err(format!(
                "runtime {runtime} returned {:?}: {message}",
                outcome.status
            ));
        }
        let retained = std::fs::read(&destination).map_err(|error| error.to_string())?;
        if retained != b"previous export" || !outcome.stdout.is_empty() {
            return Err(format!(
                "rejected runtime {runtime} changed the output or emitted progress"
            ));
        }
    }
    Ok(())
}

/// A successful numeric stack reports sharpness, JPEG depth and actual runtime identity.
///
/// # Errors
///
/// Returns a fixture, process, decode or missing diagnostic error.
#[test]
fn jpeg_depth_warning_and_quality_describe_a_real_export() -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    write_sources(directory.path())?;
    let events = directory.path().join("completion.jsonl");
    let outcome = cmd(directory.path())
        .env("CONFORMANCE_EVENTS_PATH", &events)
        .args([
            "--output",
            "stack.jpg",
            "--bit-depth",
            "16",
            "--quality-report",
        ])
        .output()
        .map_err(|error| error.to_string())?;
    let diagnostics = String::from_utf8(outcome.stderr).map_err(|error| error.to_string())?;
    let output = String::from_utf8(outcome.stdout).map_err(|error| error.to_string())?;
    if !outcome.status.success()
        || !diagnostics.contains("16-bit request will be exported as 8-bit JPEG")
    {
        return Err(format!(
            "JPEG export did not explain its actual depth: {diagnostics}"
        ));
    }
    let sharpness = output
        .lines()
        .find_map(|line| line.strip_prefix("sharpness "))
        .ok_or("measured sharpness is missing")?
        .parse::<f32>()
        .map_err(|error| error.to_string())?;
    if !output.contains("progress 2/2") || !sharpness.is_finite() || sharpness <= 0.0 {
        return Err(format!(
            "measured sharpness or progress was missing: {output}"
        ));
    }
    let decoded = decode(&directory.path().join("stack.jpg"))?;
    if (decoded.width(), decoded.height(), decoded.sample_encoding())
        != (13, 11, SampleEncoding::U8)
    {
        return Err(
            "published JPEG did not have the requested geometry and eight-bit precision".to_owned(),
        );
    }
    let cpu = select_runtime(DevicePreference::Cpu, None, 1024, None)?;
    let client = cpu.device().client();
    let fingerprint = &client.properties().identity.fingerprint;
    let completion = std::fs::read_to_string(events).map_err(|error| error.to_string())?;
    if fingerprint.trim().is_empty()
        || !completion.contains(r#""event":"stack_complete""#)
        || !completion.contains(r#""actual_backend":"cpu""#)
        || !completion.contains(&format!(r#""device_fingerprint":"{fingerprint}""#))
    {
        return Err("completed CPU export lost its runtime compilation identity".to_owned());
    }
    Ok(())
}

/// Create one common headless command with isolated observer and runtime options.
fn cmd(directory: &Path) -> Command {
    let mut command = headless_command(directory, "parfait");
    let _command = command.arg("--cpu");
    command
}

/// Base command for independently selected devices and overrides.
fn headless_command(directory: &Path, method: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_pancake-cli"));
    let _command = command
        .current_dir(directory)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("PANCAKE_RUNTIME")
        .env_remove("CONFORMANCE_EVENTS_PATH")
        .args([
            "--input",
            "first.png",
            "second.png",
            "--method",
            method,
            "--alignment-mode",
            "off",
        ]);
    command
}

/// Use a real, textured sixteen-bit two-frame stack.
///
/// # Errors
///
/// Returns a raster validation or publication error.
fn write_sources(directory: &Path) -> Result<(), String> {
    let samples = (0_u16..143)
        .flat_map(|index| {
            if index.is_multiple_of(3) {
                [0.1, 0.55, 0.9]
            } else {
                [0.8, 0.1, 0.2]
            }
        })
        .collect();
    let image = RgbImage::new(13, 11, samples)?;
    for name in ["first.png", "second.png"] {
        export(&directory.join(name), &image, BitDepth::Sixteen, 95, &[])?;
    }
    Ok(())
}

/// A malformed runtime environment fails without numerical submission.
///
/// # Errors
/// Returns fixture, process, or wrong rejection diagnostics.
#[cfg(unix)]
#[test]
fn non_unicode_runtime_override_fails_before_processing() -> Result<(), String> {
    use std::os::unix::ffi::OsStrExt;
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    write_sources(directory.path())?;
    let output = cmd(directory.path())
        .env("PANCAKE_RUNTIME", std::ffi::OsStr::from_bytes(b"wgpu-\xff"))
        .args(["--output", "result.png"])
        .output()
        .map_err(|error| error.to_string())?;
    let diagnostic = String::from_utf8(output.stderr).map_err(|error| error.to_string())?;
    if output.status.success()
        || !output.stdout.is_empty()
        || directory.path().join("result.png").exists()
        || !diagnostic.contains("PANCAKE_RUNTIME must be valid UTF-8")
    {
        return Err(format!(
            "invalid override did not fail cleanly: {diagnostic}"
        ));
    }
    Ok(())
}

/// A loader without any accelerators permits real CPU fallback only for Auto.
///
/// # Errors
/// Returns isolation, process, numerical publication or backend evidence errors.
#[cfg(target_os = "linux")]
#[test]
fn missing_vulkan_device_falls_back_only_when_unforced() -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let root = directory.path();
    write_sources(root)?;
    let cache = root.join("compute-cache");
    let disabled_driver = root.join("absent-icd.json");
    let base = || {
        let mut command = headless_command(root, "parfait");
        let _command = command
            .env("VK_DRIVER_FILES", &disabled_driver)
            .env("VK_ICD_FILENAMES", &disabled_driver)
            .env("CUDA_VISIBLE_DEVICES", "")
            .env("XDG_RUNTIME_DIR", root)
            .env("PANCAKE_COMPUTE_CACHE_DIR", &cache)
            .args(["--output", "result.png"]);
        command
    };
    let selected = base()
        .args(["--device", "auto"])
        .env("CONFORMANCE_EVENTS_PATH", root.join("completion.jsonl"))
        .output()
        .map_err(|error| error.to_string())?;
    let diagnostic = String::from_utf8(selected.stderr).map_err(|error| error.to_string())?;
    if !selected.status.success() {
        return Err(format!(
            "Auto failed to finish on the actual CPU: {diagnostic}"
        ));
    }
    let published = root.join("result.png");
    let decoded = decode(&published)?;
    let event = std::fs::read_to_string(root.join("completion.jsonl"))
        .map_err(|error| error.to_string())?;
    if [decoded.width(), decoded.height()] != [13, 11]
        || !event.contains(r#""actual_backend":"cpu""#)
        || !event.contains(r#""physical_gpu":false"#)
        || !event.contains(r#""fallback_reason":"wgpu Vulkan found no physical GPU"#)
    {
        return Err(format!(
            "completion misrepresented the actual fallback: {event}"
        ));
    }
    let retained = std::fs::read(&published).map_err(|error| error.to_string())?;
    for (extra, expected) in [
        (&["--gpu"][..], "found no physical GPU"),
        (&["--gpu", "--gpu-id", "0"][..], "GPU index 0 is absent"),
    ] {
        let strict = base()
            .arg("--replace-output")
            .args(extra)
            .output()
            .map_err(|error| error.to_string())?;
        let message = String::from_utf8(strict.stderr).map_err(|error| error.to_string())?;
        if strict.status.success()
            || !strict.stdout.is_empty()
            || !message.contains(expected)
            || std::fs::read(&published).map_err(|error| error.to_string())? != retained
        {
            return Err(format!(
                "strict GPU request did not preserve the completed export: {message}"
            ));
        }
    }
    Ok(())
}

/// An absent progress reader must cause a CLI delivery failure
/// while retaining each requested file and the truthful stack observation.
///
/// # Errors
/// Returns a pipe, fixture, process, observer or publication error.
#[test]
fn closed_progress_stream_leaves_a_completed_export() -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    write_sources(root)?;
    let destination = root.join("result.png");
    let events = root.join("completion.jsonl");
    let (reader, writer) = std::io::pipe()?;
    drop(reader);
    let outcome = cmd(root)
        .env("CONFORMANCE_EVENTS_PATH", &events)
        .stdout(writer)
        .args([
            "--output",
            "result.png",
            "--bit-depth",
            "16",
            "--depth-output",
            "depth.png",
        ])
        .output()?;
    let diagnostic = String::from_utf8(outcome.stderr)?;
    if outcome.status.code() != Some(1_i32)
        || !diagnostic.contains("error:")
        || !outcome.stdout.is_empty()
    {
        return Err(format!("closed progress stream reported success: {diagnostic}").into());
    }
    let exported = decode(&destination)?;
    let source = decode(&root.join("first.png"))?;
    let completion = std::fs::read_to_string(events)?;
    if exported.samples() != source.samples()
        || !completion.contains(r#""event":"stack_complete""#)
        || !completion.contains(r#""actual_backend":"cpu""#)
    {
        return Err("progress delivery failure changed the completed CPU stack".into());
    }
    if !root.join("depth.png").is_file() || !diagnostic.contains("depth.png") {
        return Err("closed progress stream lost or misrepresented the depth export".into());
    }
    Ok(())
}

/// Closing the diagnostic reader makes the genuine JPEG precision warning
/// undeliverable. The process reports that failure after each file commits.
///
/// # Errors
/// Returns a pipe, fixture, process or JPEG verification error.
#[test]
fn closed_warning_stream_leaves_a_completed_export() -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    write_sources(root)?;
    let (reader, writer) = std::io::pipe()?;
    drop(reader);
    let outcome = cmd(root)
        .stderr(writer)
        .args([
            "--output",
            "result.jpg",
            "--bit-depth",
            "16",
            "--depth-output",
            "depth.png",
            "--wiggle-output",
            "wiggle.apng",
        ])
        .output()?;
    let progress = String::from_utf8(outcome.stdout)?;
    let published = decode(&root.join("result.jpg"))?;
    if outcome.status.code() != Some(1_i32)
        || !outcome.stderr.is_empty()
        || !progress.lines().any(|line| line == "progress 2/2")
        || (
            published.width(),
            published.height(),
            published.sample_encoding(),
        ) != (13, 11, SampleEncoding::U8)
    {
        return Err("closed warning stream lost or misrepresented the published JPEG".into());
    }
    if !root.join("depth.png").is_file() || !root.join("wiggle.apng").is_file() {
        return Err("closed warning stream prevented one or more diagnostic exports".into());
    }
    Ok(())
}
