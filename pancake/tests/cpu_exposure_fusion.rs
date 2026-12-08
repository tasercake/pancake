//! Independent CPU contracts for multiscale exposure fusion.

use pancake::fusion::exposure::ExposureAccumulator;
use wgpu as _;

#[path = "common/exposure_fusion_cases.rs"]
pub mod exposure_fusion_cases;

use exposure_fusion_cases::{BUDGET, HEIGHT, WIDTH};

/// Run the same independent cases as the physical GPU.
///
/// # Errors
/// Returns a numerical or compute error.
#[test]
fn cpu_exposure_fusion() -> Result<(), String> {
    let device = cubecl::Device::Cpu(cubecl::cpu::CpuDevice);
    exposure_fusion_cases::check_constant(&device)?;
    exposure_fusion_cases::check_exposure_batches(&device)?;
    exposure_fusion_cases::check_exposure_precision(&device)?;
    exposure_fusion_cases::check_exposure_specialization(&device)
}

/// Reject malformed caller samples before accepting the next complete frame.
/// # Errors
/// Returns a numerical, validation, or runtime error.
#[test]
fn exposure_host_frame_validation_preserves_recovery() -> Result<(), String> {
    let device = cubecl::Device::Cpu(cubecl::cpu::CpuDevice);
    let mut accumulator = ExposureAccumulator::new(&device, 3, 1, 2, BUDGET)?;
    let valid = [0.625; 9];
    let mut nonfinite = valid;
    *nonfinite
        .first_mut()
        .ok_or("expected a nonempty RGB frame")? = f32::NAN;
    if !matches!(accumulator.add_frame(&[0.0]), Err(error) if error == "sample count does not match packed RGB dimensions")
        || !matches!(accumulator.add_frame(&nonfinite), Err(error) if error == "image contains a nonfinite sample")
    {
        return Err("exposure fusion did not reject malformed host samples".to_owned());
    }
    accumulator.add_frame(&valid)?;
    let output = accumulator.finish()?;
    if output.len() != valid.len()
        || output
            .iter()
            .zip(valid)
            .any(|(actual, expected)| (*actual - expected).abs() > f32::EPSILON)
    {
        return Err("rejected samples changed the accepted exposure result".to_owned());
    }
    Ok(())
}

/// Invalid dimensions, depth, and budget fail before runtime access.
/// # Errors
/// Returns an unexpected validation result.
#[test]
fn exposure_resource_limits_precede_runtime_access() -> Result<(), String> {
    let unavailable = cubecl::Device::Hip(cubecl::device::AmdDevice::default());
    for (width, height, depth, bytes, diagnostic) in [
        (0, HEIGHT, 4, BUDGET, "dimensions"),
        (WIDTH, HEIGHT, 33, BUDGET, "pyramid depth"),
        (WIDTH, HEIGHT, 4, 1, "budget"),
    ] {
        let result = ExposureAccumulator::new(&unavailable, width, height, depth, bytes);
        if !matches!(result, Err(error) if error.contains(diagnostic)) {
            return Err(format!("invalid exposure request must report {diagnostic}"));
        }
    }
    Ok(())
}
