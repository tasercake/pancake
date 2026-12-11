//! Native numerical contracts for registration parameter conversion.

use super::{Affine, Coordinates, Extent, Model, Parameters, Thumbnail, is_plausible};

impl Thumbnail {
    /// Create a proxy fixture directly on its native coordinate grid.
    /// # Errors
    /// Returns invalid fixture dimensions.
    pub(crate) fn from_test_luma(
        size: [usize; 2],
        sample: impl Fn(u16, u16) -> f32,
    ) -> Result<Self, String> {
        let extent = Extent::new(size[0], size[1])?;
        let pixels = (0..extent.height)
            .flat_map(|y| {
                let sample = &sample;
                (0..extent.width).map(move |x| sample(x, y))
            })
            .collect();
        Ok(Self {
            extent,
            canvas: extent,
            pixels,
            support: None,
        })
    }
}

/// Recover on coarse structure and refine again on its original proxy grid.
/// # Errors
/// Returns a missing refinement or a displacement error.
#[test]
fn coarse_recovery_returns_to_the_finest_supported_sampling_grid() -> Result<(), String> {
    use super::recover_coarse;

    let device = cubecl::Device::cpu().map_err(|error| error.to_string())?;
    let extent = Extent::new(123, 105)?;
    let texture = |dx: f32, dy: f32| {
        let mut samples = Vec::new();
        for y in (0..extent.height).map(f32::from) {
            for x in (0..extent.width).map(f32::from) {
                let u = x - dx;
                let v = y - dy;
                let first = 0.02_f32.mul_add(u.sin(), 0.27_f32.mul_add(u, v * 0.03).sin());
                let second = 0.07_f32.mul_add(u, -0.11 * v).cos();
                samples.push(second.mul_add((v * 0.21).cos(), first));
            }
        }
        Thumbnail {
            extent,
            canvas: extent,
            pixels: samples,
            support: None,
        }
    };
    let (fit, measured_extent) = cubecl::future::block_on(recover_coarse(
        &device,
        &texture(0.0, 0.0),
        &texture(4.25, -2.75),
        Model::Translation,
        &mut Vec::new(),
    ))?
    .ok_or("No bidirectionally supported translation.")?;
    let [[_, _, x], [_, _, y]] = fit.estimate.transform.matrix();
    if measured_extent != extent || (x - 4.25).abs().max((y + 2.75).abs()) > 0.2 {
        return Err(format!(
            "Expected fine [4.25, −2.75], got {fit:?} at {measured_extent:?}."
        ));
    }
    Ok(())
}

/// An affine rotation rotates in pixel-center coordinates without scaling.
///
/// # Errors
///
/// Returns invalid geometry or a failure of the independent rigid-map checks.
#[test]
fn affine_parameters_preserve_rotation_about_the_center() -> Result<(), String> {
    const CENTER: [f64; 2] = [64.0, 48.0];
    const TRANSLATED_CENTER: [f64; 2] = [67.25, 46.5];

    // 24² + 143² = 145², so these integer ratios describe a known unit rotation.
    let expected_cosine = 143.0_f64 / 145.0_f64;
    let expected_sine = 24.0_f64 / 145.0_f64;
    let (sine, cosine) = 24.0_f32.atan2(143.0_f32).sin_cos();
    let extent = Extent::new(129, 97)?;
    let transform = Coordinates::new(extent).convert(
        Model::Affine,
        Parameters([
            3.25,
            -1.5,
            (cosine - 1.0) * 64.0,
            -sine * 64.0,
            sine * 64.0,
            (cosine - 1.0) * 64.0,
        ]),
    )?;
    let [[a, b, tx], [c, d, ty]] = transform.matrix().map(|row| row.map(f64::from));

    let gram_errors = [
        a.mul_add(a, c * c) - 1.0_f64,
        b.mul_add(b, d * d) - 1.0_f64,
        a.mul_add(b, c * d),
        a.mul_add(d, -(b * c)) - 1.0_f64,
    ];
    if gram_errors
        .into_iter()
        .any(|error| error.abs() > 0.000_002_f64)
    {
        return Err(format!(
            "Euclidean matrix is not a rigid rotation: {transform:?}"
        ));
    }

    // Verify the native center and two basis points against independently rotated offsets.
    let [center_x, center_y] = CENTER;
    let [translated_x, translated_y] = TRANSLATED_CENTER;
    let points: [([f64; 2], [f64; 2]); 3] = [
        (CENTER, TRANSLATED_CENTER),
        (
            [96.0, 48.0],
            [
                32.0_f64.mul_add(expected_cosine, translated_x),
                32.0_f64.mul_add(expected_sine, translated_y),
            ],
        ),
        (
            [64.0, 72.0],
            [
                24.0_f64.mul_add(-expected_sine, translated_x),
                24.0_f64.mul_add(expected_cosine, translated_y),
            ],
        ),
    ];
    for ([x, y], [u, v]) in points {
        let mapped_x = a.mul_add(x, b.mul_add(y, tx));
        let mapped_y = c.mul_add(x, d.mul_add(y, ty));
        // Recover the original position using the independently specified transpose.
        let local_x = mapped_x - translated_x;
        let local_y = mapped_y - translated_y;
        let recovered_x =
            expected_cosine.mul_add(local_x, expected_sine.mul_add(local_y, center_x));
        let recovered_y =
            (-expected_sine).mul_add(local_x, expected_cosine.mul_add(local_y, center_y));
        if [mapped_x - u, mapped_y - v, recovered_x - x, recovered_y - y]
            .into_iter()
            .any(|error| error.abs() > 0.000_02_f64)
        {
            return Err(format!(
                "Affine map did not rotate and recover [{x}, {y}]: {transform:?}"
            ));
        }
    }
    Ok(())
}

/// Reject translation beyond the entire scale of the search canvas on either axis.
///
/// # Errors
///
/// Returns invalid fixture geometry or a failed motion plausibility check.
#[test]
fn plausibility_rejects_translation_outside_search_radius() -> Result<(), String> {
    let coordinates = Coordinates::new(Extent::new(201, 151)?);
    let translation = |x, y| Affine::from_matrix([[1.0, 0.0, x], [0.0, 1.0, y]]);
    let ordinary = translation(20.0, -25.0)?;
    if !is_plausible(ordinary, coordinates) {
        return Err("ordinary rigid translation was rejected".to_owned());
    }
    for [x, y] in [[125.0_f32, 0.0_f32], [0.0_f32, -125.0_f32]] {
        if is_plausible(translation(x, y)?, coordinates) {
            return Err(format!(
                "translation [{x}, {y}] exceeded the search radius but was accepted"
            ));
        }
    }
    Ok(())
}

/// Rotation about the reference center must not count as center movement.
/// # Errors
/// Returns invalid fixture geometry or a rejected in-range shift.
#[test]
fn plausibility_measures_drift_at_the_reference_center() -> Result<(), String> {
    let coordinates = Coordinates::new(Extent::new(385, 289)?);
    let (sine, cosine) = 24.0_f32.atan2(143.0_f32).sin_cos();
    let span = coordinates.span;
    let transform = coordinates.convert(
        Model::Affine,
        Parameters([
            110.0,
            0.0,
            (cosine - 1.0) * span,
            -sine * span,
            sine * span,
            (cosine - 1.0) * span,
        ]),
    )?;
    if !is_plausible(transform, coordinates) {
        return Err(format!("a 110 px center shift was rejected: {transform:?}"));
    }
    Ok(())
}

/// Recover a known update from symmetric device records with coupled terms.
/// # Errors
/// Returns a singular equation, a missing test entry or incorrect parameters.
#[test]
fn packed_affine_equations_preserve_geometry_and_photometry() -> Result<(), String> {
    let step: [f64; 8] = [0.25, -0.5, 0.125, -0.25, 0.75, 1.0, -0.125, 0.25];
    let mut records = [0.0_f64; 45];
    let mut destination = records.iter_mut();
    for (row, &target) in step.iter().enumerate() {
        for column in row..step.len() {
            *destination.next().ok_or("Missing matrix entry.")? =
                if row == column { 16.0_f64 } else { 1.0_f64 };
        }
        *destination.next().ok_or("Missing right-hand side.")? =
            15.0_f64.mul_add(target, step.iter().sum());
    }
    *destination.next().ok_or("Missing support count.")? = 100.0_f64;
    let result = super::solve_affine_update(&records).ok_or("Could not solve test geometry.")?;
    let expected: [f32; 8] = [0.25, -0.5, 0.125, -0.25, 0.75, 1.0, -0.125, 0.25];
    if result.map(f32::to_bits) != expected.map(f32::to_bits) {
        return Err(format!("Expected {expected:?}, got {result:?}."));
    }
    Ok(())
}

/// Refine a seeded affine across a change in exposure on the portable compute path.
/// # Errors
/// Returns an unavailable device, invalid fixture, rejected proposal, or wrong geometry.
#[test]
fn direct_refinement_recovers_seeded_affine() -> Result<(), String> {
    use super::{Pair, Refiner, ScoreArea, one};

    let size = [112, 88];
    let extent = Extent::new(size[0], size[1])?;
    let coordinates = Coordinates::new(extent);
    let span = coordinates.span;
    let truth = coordinates.convert(
        Model::Affine,
        Parameters([
            1.72,
            -1.26,
            0.028 * span,
            -0.012 * span,
            0.018 * span,
            -0.017 * span,
        ]),
    )?;
    let inverse = truth.inverse()?;
    let pattern = |x: f32, y: f32| {
        let u = x - coordinates.x;
        let v = y - coordinates.y;
        [
            (0.09_f32, 0.41_f32.mul_add(v, 0.32 * u).sin()),
            (0.11_f32, (-0.26_f32).mul_add(v, 0.21 * u).sin()),
            (0.12_f32, 0.07_f32.mul_add(v, 0.40 * u).cos()),
            (0.08_f32, (-0.53_f32).mul_add(v, 0.16 * u).cos()),
        ]
        .into_iter()
        .fold(0.5, |sum, (amplitude, value)| amplitude.mul_add(value, sum))
    };
    let reference = Thumbnail::from_test_luma(size, |x, y| pattern(f32::from(x), f32::from(y)))?;
    let source = Thumbnail::from_test_luma(size, |x, y| {
        let [u, v] = inverse.point(f32::from(x), f32::from(y));
        (pattern(u, v) - 0.06) / 1.17
    })?;
    let device = cubecl::Device::cpu().map_err(|error| error.to_string())?;
    let mut refiner = Refiner {
        pair: Pair::new(&device, &reference.pixels, &source.pixels, extent),
        coordinates,
        model: Model::Affine,
        area: ScoreArea::Interior,
        interior: true,
        identical: false,
    };
    let predicted = cubecl::future::block_on(async {
        let baseline = one(&refiner.scores(&[Parameters::default()]).await?)?;
        let initial = Parameters([1.0, -1.0, 0.0, 0.0, 0.0, 0.0]);
        let seed_score = one(&refiner.scores(&[initial]).await?)?;
        refiner.direct_affine((initial, seed_score), baseline).await
    })?
    .ok_or("Direct refinement rejected the known affine.")?;
    let map = coordinates.convert(Model::Affine, predicted)?;
    for [x, y] in [[0.0, 0.0], [111.0, 0.0], [0.0, 87.0], [111.0, 87.0]] {
        let [actual_x, actual_y] = map.point(x, y);
        let [expected_x, expected_y] = truth.point(x, y);
        if (actual_x - expected_x).hypot(actual_y - expected_y) > 0.08 {
            return Err(format!("Expected {truth:?}, received {map:?}."));
        }
    }
    let (fit, verified) = cubecl::future::block_on(super::fit_preferred_models(
        &device, &reference, &source, None, true,
    ));
    let fit = fit?;
    if !verified || fit.issue.is_some() {
        return Err(format!(
            "A locally verified affine still requested a wider search: {fit:?}."
        ));
    }
    for point in [[8.0, 8.0], [103.0, 79.0]] {
        let [x, y] = truth.point(point[0], point[1]);
        let [u, v] = fit.estimate.transform.point(point[0], point[1]);
        if (x - u).hypot(y - v) > 0.35 {
            return Err(format!(
                "The local affine missed its independent landmark at {point:?}."
            ));
        }
    }
    Ok(())
}

/// A finer level uses the supplied translation without repeating the wide FFT search.
/// # Errors
/// Returns a failed fit, inaccurate refined shift, or redundant spectral search.
#[test]
fn translated_prior_refines_without_computing_another_spectrum() -> Result<(), String> {
    use super::{Pair, Refiner, ScoreArea};
    let size = [64, 48];
    let pattern = |x: f32, y: f32| {
        0.2_f32.mul_add(
            (0.31_f32.mul_add(x, 0.17 * y)).sin(),
            0.3_f32.mul_add((0.11_f32.mul_add(x, -0.23 * y)).cos(), 0.5),
        )
    };
    let fixed = Thumbnail::from_test_luma(size, |x, y| pattern(f32::from(x), f32::from(y)))?;
    let moving = Thumbnail::from_test_luma(size, |x, y| pattern(f32::from(x) - 2.0, f32::from(y)))?;
    let device = cubecl::Device::cpu().map_err(|error| error.to_string())?;
    let mut search = Refiner {
        pair: Pair::new(&device, &fixed.pixels, &moving.pixels, fixed.extent),
        coordinates: Coordinates::new(fixed.extent),
        model: Model::Translation,
        area: ScoreArea::Interior,
        interior: true,
        identical: false,
    };
    let prior = Parameters([2.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
    let fit = cubecl::future::block_on(search.fit(Some(prior)))?;
    let [x, y] = fit.estimate.transform.point(0.0, 0.0);
    if fit.issue.is_some() || (x - 2.0).abs().max(y.abs()) > 0.1 {
        return Err(format!("Expected two-pixel translation, got {fit:?}."));
    }
    if search.pair.has_spectral_seeds() {
        return Err("Repeated wide search despite a supplied finer-level seed.".to_owned());
    }
    Ok(())
}

/// A change in fine contrast alone must not move well-constrained coarse landmarks.
/// # Errors
/// Returns an invalid proxy, registration failure, or spurious motion.
#[test]
fn changing_fine_contrast_preserves_stationary_landmarks() -> Result<(), String> {
    let size = [160, 128];
    let make = |detail: f32, shift: f32| {
        Thumbnail::from_test_luma(size, |x, y| {
            let u = f32::from(x) - shift;
            let v = f32::from(y);
            let broad = 0.18_f32.mul_add(
                (u.mul_add(0.09, v * 0.05)).sin(),
                0.13_f32.mul_add((u.mul_add(-0.03, v * 0.13)).cos(), 0.5),
            );
            let phase = if (x ^ y).is_multiple_of(2) { 1.0 } else { -1.0 };
            detail.mul_add(phase, broad)
        })
    };
    let fixed = make(0.10, 0.0)?;
    let device = cubecl::Device::cpu().map_err(|error| error.to_string())?;
    for (shift, stationary) in [(0.0, true), (2.25, false)] {
        let moving = make(0.01, shift)?;
        let (fit, _) = cubecl::future::block_on(super::fit_preferred_models(
            &device, &fixed, &moving, None, true,
        ));
        let fit = fit?;
        let [dx, dy] = fit.estimate.transform.point(80.0, 64.0);
        if fit.issue.is_some()
            || (dx - 80.0 - shift).hypot(dy - 64.0) > 0.25
            || fit.estimate.stationary != stationary
        {
            return Err(format!(
                "Expected stationary={stationary} at shift {shift}, got {fit:?}."
            ));
        }
    }
    Ok(())
}

/// A zoom and a shift beyond the finest search radius must have independent support.
/// # Errors
/// Returns an invalid fixture or a misplaced landmark.
#[test]
fn local_affine_resolves_motion_wider_than_one_patch() -> Result<(), String> {
    let size = [384, 256];
    let pattern = |x: f32, y: f32| {
        let a = y.mul_add(0.047, x * 0.113).sin();
        let b = y.mul_add(-0.149, x * 0.062).cos();
        let c = x.mul_add(0.034, 0.00037 * x * y).cos();
        0.12_f32.mul_add(c, 0.13_f32.mul_add(b, 0.14_f32.mul_add(a, 0.5)))
    };
    let map = Affine::from_matrix([[1.024, 0.008, 7.2], [-0.006, 1.014, -4.1]])?;
    let inverse = map.inverse()?;
    let reference = Thumbnail::from_test_luma(size, |x, y| pattern(f32::from(x), f32::from(y)))?;
    let moving = Thumbnail::from_test_luma(size, |x, y| {
        let [u, v] = inverse.point(f32::from(x), f32::from(y));
        pattern(u, v)
    })?;
    let device = cubecl::Device::cpu().map_err(|error| error.to_string())?;
    let (fit, verified) = cubecl::future::block_on(super::fit_preferred_models(
        &device, &reference, &moving, None, true,
    ));
    let fit = fit?;
    if !verified || fit.issue.is_some() {
        return Err("The distributed fit did not verify the wider motion.".into());
    }
    for point in [[20.0, 18.0], [350.0, 226.0]] {
        let [x, y] = map.point(point[0], point[1]);
        let [u, v] = fit.estimate.transform.point(point[0], point[1]);
        if (x - u).hypot(y - v) > 0.65 {
            return Err(format!(
                "The verified map misplaced landmark {point:?}: {fit:?}."
            ));
        }
    }
    Ok(())
}
