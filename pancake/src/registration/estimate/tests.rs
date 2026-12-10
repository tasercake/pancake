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
    use super::{FitOptions, recover_coarse};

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
        FitOptions {
            model: Model::Translation,
            max_precision: true,
        },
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
