//! Check the float32 products and tap order against the original aggregation.

use cubecl::prelude::Client;

use crate::fusion::buffers::{ImageShape, elementwise, empty, read_image, upload};
use crate::fusion::focus::{aggregate, gaussian_coefficients};

use super::super::context_coefficients;
use super::{direct, launch};

/// Cover complete and partial tiles, repeated reflection, and singleton axes.
/// # Errors
/// Returns a validation, device or bit-exact comparison error.
#[test]
fn gaussian_passes_match_legacy_aggregation() -> Result<(), String> {
    let client = cubecl::Device::Cpu(cubecl::cpu::CpuDevice).client();
    for (extent, local, context) in [
        ([263, 69], 3_u16, 161_u16),
        ([15, 17], 5, 129),
        ([1, 5], 1, 97),
        ([9, 1], 63, 161),
    ] {
        let shape = ImageShape::new(extent)?;
        let samples = (0..shape.area)
            .map(|pixel| {
                let code = pixel.wrapping_mul(29_891).wrapping_add(19_769) % 65_521;
                u16::try_from(code).map(|code| f32::from(code) / 65_535.0)
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        compare_passes(
            &client,
            shape,
            &samples,
            &gaussian_coefficients(local),
            false,
        )?;
        compare_passes(
            &client,
            shape,
            &samples,
            &context_coefficients(context),
            true,
        )?;
    }
    Ok(())
}

/// Compare the direct pass and, for context, the shared tile with the old pass.
/// # Errors
/// Returns an error when an output fails or rounds to a different sample.
fn compare_passes(
    client: &Client,
    shape: ImageShape,
    samples: &[f32],
    coefficients: &[f32],
    contextual: bool,
) -> Result<(), String> {
    let radius = coefficients.len() / 2;
    let coefficients = upload(client, coefficients);
    let input = upload(client, samples);
    for horizontal in [true, false] {
        let cube_input = contextual && horizontal;
        let baseline_input = if cube_input {
            let cubes = samples
                .iter()
                .map(|&value| value * value * value)
                .collect::<Vec<_>>();
            upload(client, &cubes)
        } else {
            input.clone()
        };
        let expected = empty(client, shape.area);
        let actual = empty(client, shape.area);
        let (groups, dim) = elementwise(client, shape.area);
        aggregate::launch(
            client,
            groups.clone(),
            dim,
            baseline_input.into_arg(),
            coefficients.clone().into_arg(),
            expected.clone().into_arg(),
            shape.width,
            shape.height,
            radius,
            u32::from(horizontal),
            0,
            0,
        );
        direct::launch(
            client,
            groups,
            dim,
            input.clone().into_arg(),
            coefficients.clone().into_arg(),
            actual.clone().into_arg(),
            shape.width,
            shape.height,
            radius,
            horizontal,
            cube_input,
        );
        let expected = cubecl::future::block_on(read_image(client, expected, shape.area))?;
        let direct = cubecl::future::block_on(read_image(client, actual, shape.area))?;
        compare_bits(&expected, &direct, shape, radius, horizontal)?;
        if contextual {
            let tiled = empty(client, shape.area);
            launch(
                client,
                shape,
                &input,
                &coefficients,
                &tiled,
                radius,
                horizontal,
            );
            let tiled = cubecl::future::block_on(read_image(client, tiled, shape.area))?;
            compare_bits(&expected, &tiled, shape, radius, horizontal)?;
        }
    }
    Ok(())
}

/// Locate the first difference in float32 representation, including signed zero.
/// # Errors
/// Returns the location and values of the first rounded sample mismatch.
fn compare_bits(
    expected: &[f32],
    actual: &[f32],
    shape: ImageShape,
    radius: usize,
    horizontal: bool,
) -> Result<(), String> {
    for (index, (&old, &new)) in expected.iter().zip(actual).enumerate() {
        if old.to_bits() != new.to_bits() {
            return Err(format!(
                "{shape:?}, radius {radius}, horizontal {horizontal}, pixel {index}: {old} became {new}"
            ));
        }
    }
    Ok(())
}
