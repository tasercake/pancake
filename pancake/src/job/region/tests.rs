//! Projective proof sampling on the same absolute grid as a full warp.

use super::{
    Frame, JobSettings, Plan, ProofRegion, Request, Resampling, RgbImage, Transform, copy_crop,
    native_budget, sample_region, warp_with_sampling,
};

/// A small proof qualifies with its own budget and respects an explicit ceiling.
/// # Errors
/// Returns bad fixture geometry or over-admission of native device memory.
#[test]
fn small_proof_does_not_request_full_native_stack_capacity() -> Result<(), String> {
    let settings = JobSettings::default();
    let request = Request {
        settings: &settings,
        region: ProofRegion::new([2, 3, 17, 19])?,
        frames: 2,
        working_bytes: super::super::Options::default().working_bytes,
    };
    let original = RgbImage::new(96, 128, vec![0.5_f32; 96 * 128 * 3])?;
    let budget = native_budget(request, &original)?;
    let explicit = Request {
        working_bytes: 8 * 1024 * 1024,
        ..request
    };
    if budget < size_of_val(original.samples())
        || budget > 64 * 1024 * 1024
        || native_budget(explicit, &original)? != explicit.working_bytes
    {
        return Err("A small proof must reserve only its regional working set.".into());
    }
    Ok(())
}

/// Preserve the projective coordinates and exact samples across the proof context.
/// # Errors
/// Returns invalid fixture geometry, a runtime error, or differing samples.
#[test]
fn projective_proof_keeps_the_full_warps_absolute_coordinates() -> Result<(), String> {
    let settings = JobSettings {
        alignment_resampling: Resampling::Cubic,
        ..JobSettings::default()
    };
    let request = Request {
        settings: &settings,
        region: ProofRegion::new([151, 150, 37, 31])?,
        frames: 2,
        working_bytes: 32 * 1024 * 1024,
    };
    let size = 320_u16;
    let samples = (0..size)
        .flat_map(|row| {
            (0..size).flat_map(move |column| {
                [column % 11, row % 7, column.abs_diff(row) % 13]
                    .map(|value| f32::from(value) / 16.0)
            })
        })
        .collect();
    let image = RgbImage::new(usize::from(size), usize::from(size), samples)?;
    let plan = Plan::new(request, &image)?;
    if plan.context.x() == 0 || plan.context.y() == 0 {
        return Err("The proof fixture must retain a nonzero context origin.".into());
    }
    let map = Transform::projective([
        [1.005, 0.0125, -9.25],
        [-0.014, 0.995, -5.5],
        [0.000_35, -0.000_22, 1.0],
    ])?;
    let device = cubecl::Device::Cpu(cubecl::cpu::CpuDevice);
    let frame = Frame::new(image.width(), image.height(), image.samples())?;
    let full = cubecl::future::block_on(warp_with_sampling(
        &device,
        frame,
        map,
        plan.canvas,
        request.working_bytes,
        settings.alignment_resampling,
    ))?;
    let full = RgbImage::new(image.width(), image.height(), full)?;
    let expected = copy_crop(&full, plan.canvas, plan.context)?;
    let regional = cubecl::future::block_on(sample_region(&device, &image, map, &plan))?;
    if regional
        .iter()
        .map(|value| value.to_bits())
        .ne(expected.samples().iter().map(|value| value.to_bits()))
    {
        return Err("The regional warp changed pixels or lost the projective origin.".into());
    }
    Ok(())
}
