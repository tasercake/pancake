//! Run independent registration oracles through the production CPU backend.

include!("common/registration_cases.rs");

/// Recover known translation and crop coordinates, and reject featureless motion.
///
/// # Errors
///
/// Returns a device or numerical error.
#[test]
fn cpu_registration_geometry() -> Result<(), String> {
    let device = cubecl::Device::cpu().map_err(|error| error.to_string())?;
    crop_and_warp_preserve_rgb_coordinates(&device)?;
    registration_recovers_subpixel_translation(&device)?;
    featureless_pair_has_zero_confidence(&device)?;
    registration_recovers_wide_shift(&device)
}

/// Recover a real centered 3% expansion with the affine fallback.
/// # Errors
/// Returns a device, geometry, confidence or scale error.
#[test]
fn affine_registration_recovers_focus_breathing() -> Result<(), String> {
    const WIDTH: u16 = 321;
    const HEIGHT: u16 = 257;
    const CENTER: [f32; 2] = [160.0, 128.0];
    const SCALE: f32 = 1.03;
    const INVERSE: f32 = 1.0 / SCALE;
    const BUDGET: usize = 16_777_216;
    let device = cubecl::Device::cpu().map_err(|error| error.to_string())?;
    let mut reference = Vec::new();
    let mut source = Vec::new();
    for y in (0..HEIGHT).map(f32::from) {
        for x in (0..WIDTH).map(f32::from) {
            reference.extend([scene_sample(x / 2.5, y / 2.5); 3]);
            let original_x = INVERSE.mul_add(x, (1.0 - INVERSE) * CENTER[0]);
            let original_y = INVERSE.mul_add(y, (1.0 - INVERSE) * CENTER[1]);
            source.extend([scene_sample(original_x / 2.5, original_y / 2.5); 3]);
        }
    }
    let prepare = |samples| {
        let [width, height] = [usize::from(WIDTH), usize::from(HEIGHT)];
        thumbnail(
            &device,
            Frame::new(width, height, samples)?,
            width,
            height,
            BUDGET,
        )
    };
    let reference = prepare(&reference)?;
    let source = prepare(&source)?;
    let estimated = estimate_pair(&device, &reference, &source, Model::Affine)?;
    let [[xx, xy, tx], [yx, yy, ty]] = estimated.transform.matrix();
    let center_x = xx.mul_add(CENTER[0], xy.mul_add(CENTER[1], tx));
    let center_y = yx.mul_add(CENTER[0], yy.mul_add(CENTER[1], ty));
    if !estimated.confidence.is_finite()
        || estimated.confidence <= 0.0
        || (center_x - CENTER[0])
            .abs()
            .max((center_y - CENTER[1]).abs())
            > 0.5
        || (xx - SCALE).abs().max((yy - SCALE).abs()) > 0.002
        || xy.abs().max(yx.abs()) > 0.002
    {
        return Err(format!(
            "Expected a centered expansion by {SCALE}: {estimated:?}"
        ));
    }
    Ok(())
}

/// A translated signed shear is reversible in both composition orders.
///
/// # Errors
///
/// Returns a matrix or composition that disagrees with the independent inverse.
#[test]
fn cpu_affine_inverse_reverses_signed_shear() -> Result<(), String> {
    // The linear map has determinant one. Inverting the two linear equations
    // gives x = 3X/4 - Y/2 - 13/4 and y = X/2 + Y + 1/2.
    let forward = Affine::from_matrix([[1.0, 0.5, 3.0], [-0.5, 0.75, -2.0]])?;
    let expected = Affine::from_matrix([[0.75, -0.5, -3.25], [0.5, 1.0, 0.5]])?;
    let inverse = forward.inverse()?;
    let round_trips = [inverse.compose(forward)?, forward.compose(inverse)?];
    if inverse != expected || round_trips != [Affine::IDENTITY; 2] {
        return Err(format!(
            "signed shear inverse did not recover coordinates: {inverse:?}, {round_trips:?}"
        ));
    }
    Ok(())
}

/// Scale displacement is measured from the last pixel center.
///
/// # Errors
///
/// Returns a crop error or a mismatch with the independently derived bounds.
#[test]
fn cpu_scaled_crop_uses_the_last_pixel_center() -> Result<(), String> {
    // The last of 20 centers is x=19. Its 0.988-pixel displacement needs one
    // rounded-up pixel plus one for interpolation. The y axis only needs
    // the interpolation margin because it is unchanged.
    let scale = Affine::from_matrix([[1.052, 0.0, 0.0], [0.0, 1.0, 0.0]])?;
    let crop = symmetric_crop(20, 10, &[scale])?;
    let expected = Bounds::new(2, 1, 16, 8)?;
    if crop != expected {
        return Err(format!(
            "scaled last-pixel crop expected {expected:?}, got {crop:?}"
        ));
    }
    Ok(())
}

/// A correlated source cannot establish motion against a nearly flat reference.
///
/// # Errors
///
/// Returns a device error or an incorrect registration decision.
#[test]
fn cpu_registration_requires_detail_in_the_reference() -> Result<(), String> {
    let (width, height) = (113_u16, 95_u16);
    let (dx, dy) = (3.0_f32, -3.0_f32);
    let (reference, source) = scene_pair(width, height, dx, dy, 1.0);
    let device = cubecl::Device::cpu().map_err(|error| error.to_string())?;
    let prepare = |samples| {
        let w = usize::from(width);
        let h = usize::from(height);
        thumbnail(&device, Frame::new(w, h, samples)?, w, h, 2_097_152)
    };
    let estimate = |reference, source| {
        estimate_pair(
            &device,
            &prepare(reference)?,
            &prepare(source)?,
            Model::Translation,
        )
    };
    let control = estimate(&reference, &source)?;
    let [[_, _, tx], [_, _, ty]] = control.transform.matrix();
    if (tx - dx).abs() > 0.14 || (ty - dy).abs() > 0.14 || control.confidence <= 0.5 {
        return Err(format!(
            "expected textured motion [{dx}, {dy}], got {control:?}"
        ));
    }

    // Both exposures retain the same translated structure, but the reference
    // has only one quarter of the moving image's contrast.
    let near_flat = reference
        .iter()
        .map(|sample| sample * 0.002)
        .collect::<Vec<_>>();
    let brighter = source
        .iter()
        .map(|sample| sample * 0.008)
        .collect::<Vec<_>>();
    let result = estimate(&near_flat, &brighter)?;
    if result.transform != Affine::IDENTITY || result.confidence.abs() >= f32::EPSILON {
        return Err(format!(
            "near-flat reference claimed unsupported motion: {result:?}"
        ));
    }
    Ok(())
}

/// Align a pair with a clear center and distinct marks in the outer bands.
/// # Errors
/// Returns a device, geometry, or motion accuracy error.
#[test]
fn cpu_registration_matches_detail_near_the_edges() -> Result<(), String> {
    const WIDTH: u16 = 384;
    const HEIGHT: u16 = 288;
    const MOTION: [f32; 2] = [11.75, -7.25];
    let device = cubecl::Device::cpu().map_err(|error| error.to_string())?;
    let render = |[dx, dy]: [f32; 2]| {
        let marks = [
            (18.0_f32, 48.0_f32, 19.0_f32),
            (15.0, 211.0, 37.0),
            (182.0, 18.0, 24.0),
            (358.0, 155.0, 43.0),
            (288.0, 268.0, 27.0),
        ];
        let mut samples = Vec::new();
        for y in (0..HEIGHT).map(f32::from) {
            for x in (0..WIDTH).map(f32::from) {
                let detail = marks.iter().fold(0.0, |total, &(mx, my, radius)| {
                    let offset_x = x - dx - mx;
                    let squared_distance = offset_x.mul_add(offset_x, (y - dy - my).powi(2));
                    let profile = (1.0 - squared_distance / radius).max(0.0);
                    profile.mul_add(profile, total)
                });
                samples.extend([0.5_f32.mul_add(detail, 0.2); 3]);
            }
        }
        samples
    };
    let width = usize::from(WIDTH);
    let height = usize::from(HEIGHT);
    let prepare = |pixels: &[f32]| {
        thumbnail(
            &device,
            Frame::new(width, height, pixels)?,
            width,
            height,
            16_777_216,
        )
    };
    let reference = prepare(&render([0.0, 0.0]))?;
    let source = prepare(&render(MOTION))?;
    let fit = estimate_pair(&device, &reference, &source, Model::Translation)?;
    let [[_, _, tx], [_, _, ty]] = fit.transform.matrix();
    if (tx - MOTION[0]).abs().max((ty - MOTION[1]).abs()) > 0.2 || fit.confidence < 0.8 {
        return Err(format!(
            "peripheral detail should recover {MOTION:?}: {fit:?}"
        ));
    }
    Ok(())
}

/// Recover the shared geometry even when fine detail appears at opposite ends.
/// # Errors
/// Returns a device, geometry, or motion accuracy error.
#[test]
fn cpu_registration_recovers_after_focus_swaps() -> Result<(), String> {
    const WIDTH: u16 = 384;
    const HEIGHT: u16 = 288;
    const MOTION: [f32; 2] = [12.0, -8.0];
    let device = cubecl::Device::cpu().map_err(|error| error.to_string())?;
    let render = |[dx, dy]: [f32; 2], focus_left: bool| {
        let mut samples = Vec::new();
        for y in (0..HEIGHT).map(f32::from) {
            for x in (0..WIDTH).map(f32::from) {
                let (x, y) = (x - dx, y - dy);
                let left = ((240.0 - x) / 95.0).clamp(0.0, 1.0);
                let sharpness = if focus_left { left } else { 1.0 - left };
                let coarse = 0.15 * smooth_target(x * 1.6, y * 1.6);
                let horizontal = 1.03_f32.mul_add(x, 0.77 * y).sin();
                let vertical = 0.38_f32.mul_add(x, -0.93 * y).cos();
                let diagonal = 1.36_f32.mul_add(x, 0.0006_f32.mul_add(x, 0.2) * y).cos();
                let fine = 0.19_f32.mul_add(diagonal, 0.27 * horizontal * vertical);
                let light = sharpness.mul_add(fine, 0.45 + coarse);
                samples.extend([light; 3]);
            }
        }
        samples
    };
    let width = usize::from(WIDTH);
    let height = usize::from(HEIGHT);
    let prepare = |pixels: &[f32]| {
        thumbnail(
            &device,
            Frame::new(width, height, pixels)?,
            width,
            height,
            16_777_216,
        )
    };
    let reference = prepare(&render([0.0, 0.0], true))?;
    let source = prepare(&render(MOTION, false))?;
    let fit = cubecl::future::block_on(pancake::registration::fit_pair(
        &device,
        &reference,
        &source,
        Model::Translation,
    ))?;
    let [[_, _, tx], [_, _, ty]] = fit.estimate.transform.matrix();
    if (tx - MOTION[0]).abs().max((ty - MOTION[1]).abs()) > 1.0 || fit.estimate.confidence < 0.45 {
        return Err(format!("opposing focus should recover {MOTION:?}: {fit:?}"));
    }
    Ok(())
}

/// An elongated reference canvas keeps aspect ratio within the thumbnail working budget.
///
/// # Errors
/// Returns a device error or an admission decision inconsistent with the packed proxy dimensions.
#[test]
fn cpu_panorama_thumbnail_respects_proxy_budget() -> Result<(), String> {
    // On an 8192 × 160 canvas, the bounded proxy is 3686 × 72 pixels.
    // Four working f32 samples per proxy pixel, two copies of the 12 input
    // samples and 32 fixed f32 scalars require exactly 4,246,496 bytes.
    const PROXY_BUDGET: usize = 4_246_496;
    let device = cubecl::Device::cpu().map_err(|error| error.to_string())?;
    let pixels = [0.5_f32; 12];
    let source = Frame::new(2, 2, &pixels)?;
    let below_budget = thumbnail(&device, source, 8192, 160, 4_246_495);
    if below_budget.err().as_deref() != Some("kernel working-data budget exceeded") {
        return Err("the panorama proxy must reject a budget one byte too small".to_owned());
    }
    let _proxy = thumbnail(&device, source, 8192, 160, PROXY_BUDGET).map_err(|error| {
        format!("the bounded panorama proxy must fit {PROXY_BUDGET} bytes: {error}")
    })?;
    Ok(())
}

/// Preserve every output sample when the final registration tile is partial.
/// # Errors
/// Returns an allocation, device, or sample mismatch error.
#[test]
fn cpu_registration_preserves_partial_final_tile() -> Result<(), String> {
    let (width, height) = (301, 293);
    let pixels = (0_u16..=u16::MAX)
        .cycle()
        .take(264_579)
        .map(f32::from)
        .collect::<Vec<_>>();
    let frame = Frame::new(width, height, &pixels)?;
    let bounds = Bounds::new(0, 0, width, height)?;
    let device = cubecl::Device::cpu().map_err(|error| error.to_string())?;
    let result = warp(&device, frame, Affine::IDENTITY, bounds, 8_388_608)?;
    if result != pixels {
        return Err("tiled registration did not preserve the complete RGB frame".to_owned());
    }
    Ok(())
}

/// Preserve full-precision registration when the budget requires smaller pieces.
/// # Errors
/// Returns an unrenderable warp or a difference between the two staging sizes.
#[test]
fn cpu_registration_uses_bounded_pieces_when_whole_warp_exceeds_budget() -> Result<(), String> {
    let (width, height) = (777, 223);
    let pixels = (0_u16..=u16::MAX)
        .cycle()
        .take(width * height * 3)
        .map(|value| f32::from(value) / f32::from(u16::MAX))
        .collect::<Vec<_>>();
    let frame = Frame::new(width, height, &pixels)?;
    let bounds = Bounds::new(0, 0, width, height)?;
    let shift = Affine::from_matrix([[1.0, 0.0, 0.3125], [0.0, 1.0, -0.1875]])?;
    let device = cubecl::Device::cpu().map_err(|error| error.to_string())?;
    let whole = warp(&device, frame, shift, bounds, 16 * 1024 * 1024)?;
    let bounded = warp(&device, frame, shift, bounds, 8 * 1024 * 1024)?;
    if !whole
        .iter()
        .map(|value| value.to_bits())
        .eq(bounded.iter().map(|value| value.to_bits()))
    {
        return Err("Bounded registration changed the warped float32 samples.".to_owned());
    }
    Ok(())
}

/// A real small displacement survives high identity correlation and HDR input.
///
/// # Errors
/// Returns a device, proxy, or motion accuracy error.
#[test]
fn cpu_smooth_subpixel_motion_survives_high_identity_correlation() -> Result<(), String> {
    let device = cubecl::Device::cpu().map_err(|error| error.to_string())?;
    let width = 360_u16;
    let height = 270_u16;
    for offset in [0.0_f32, 1.5] {
        let render = |dx: f32, dy: f32| {
            (0..height)
                .map(f32::from)
                .flat_map(move |y| {
                    (0..width)
                        .map(f32::from)
                        .flat_map(move |x| [smooth_target(x - dx, y - dy) + offset; 3])
                })
                .collect::<Vec<_>>()
        };
        let reference = render(0.0, 0.0);
        let source = render(1.25, -0.75);
        let [width, height] = [usize::from(width), usize::from(height)];
        let prepare = |pixels| {
            thumbnail(
                &device,
                Frame::new(width, height, pixels)?,
                width,
                height,
                16_777_216,
            )
        };
        let fit = estimate_pair(
            &device,
            &prepare(&reference)?,
            &prepare(&source)?,
            Model::Translation,
        )?;
        let [[_, _, x], [_, _, y]] = fit.transform.matrix();
        if (x - 1.25).abs() > 0.18 || (y + 0.75).abs() > 0.18 {
            return Err(format!(
                "small motion at input offset {offset} was lost: {fit:?}"
            ));
        }
    }
    Ok(())
}

/// Use a continuous low-frequency target with a unique two-dimensional match.
fn smooth_target(x: f32, y: f32) -> f32 {
    let mut sample = 0.5_f32;
    for [cx, cy, sigma, contrast] in [
        [83.0_f32, 103.0, 15.0, 0.23],
        [122.0, 182.0, 19.5, -0.27],
        [246.0, 144.0, 18.0, 0.26],
        [217.0, 79.0, 15.0, -0.17],
        [279.0, 228.0, 19.0, 0.12],
    ] {
        let ux = (x - cx) / sigma;
        let uy = (y - cy) / sigma;
        sample = contrast.mul_add((-0.5_f32 * ux.mul_add(ux, uy * uy)).exp(), sample);
    }
    sample
}

/// An integer reduction still sees texture between the old thumbnail sample sites.
///
/// # Errors
/// Returns a device, resampling, or alignment error.
#[test]
fn cpu_registration_averages_the_full_decimation_footprint() -> Result<(), String> {
    use pancake::registration::thumbnail_with_scale;

    let device = cubecl::Device::cpu().map_err(|error| error.to_string())?;
    let render = |dx: u16, dy: u16| {
        (0_u16..1024)
            .flat_map(move |y| {
                (0_u16..1536).flat_map(move |x| {
                    let x = x.saturating_sub(dx);
                    let y = y.saturating_sub(dy);
                    let sample = if x % 4 == 0 {
                        smooth_target(f32::from(x) * 0.25, f32::from(y) * 0.25)
                    } else {
                        0.5
                    };
                    [sample; 3]
                })
            })
            .collect::<Vec<_>>()
    };
    let prepare = |samples| {
        thumbnail_with_scale(
            &device,
            Frame::new(1536, 1024, samples)?,
            1536,
            1024,
            4,
            67_108_864,
        )
    };
    let fit = estimate_pair(
        &device,
        &prepare(&render(0, 0))?,
        &prepare(&render(24, 12))?,
        Model::Translation,
    )?;
    let [[_, _, x], [_, _, y]] = fit.transform.matrix();
    if (x - 24.0).abs() > 0.8 || (y - 12.0).abs() > 0.8 {
        return Err(format!(
            "the proxy lost texture at reduction factor four: {fit:?}"
        ));
    }
    Ok(())
}
