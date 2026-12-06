//! Check the float32 products and tap order against the original aggregation.

/// Native fixture sharing the production modules without exporting their internals.
#[path = "."]
mod parity {
    use cubecl::prelude::Client;

    // Compile the private production kernels in this native integration target
    // so the bit-exact test stays off the library's host-only Miri path.
    #[path = "../src/fusion/focus/compact.rs"]
    mod compact;
    #[path = "../src/fusion/focus/convolution.rs"]
    mod convolution;
    #[path = "../src/fusion/focus/parfait/filter.rs"]
    mod filter;
    #[path = "../src/fusion/tensor.rs"]
    mod tensor;

    use convolution::{aggregate, gaussian_coefficients, reflect};
    use filter::{context_coefficients, direct, launch};
    use pancake as _;
    use tensor::{elementwise, empty, read_image, upload, upload_owned};
    use wgpu as _;

    /// Compare every RGB16 code with host decoding and omit one padded sample.
    /// # Errors
    /// Returns invalid device output or a normalization mismatch.
    #[test]
    fn packed_rgb16_expands_every_code_and_handles_an_odd_sample_count() -> Result<(), String> {
        let client = cubecl::Device::Cpu(cubecl::cpu::CpuDevice).client();
        let codes = (u16::MIN..=u16::MAX).chain([301]).collect::<Vec<_>>();
        let (pairs, _) = codes.as_chunks::<2>();
        let words = pairs
            .iter()
            .map(|&[low, high]| u32::from(low) | (u32::from(high) << 16_u32))
            .chain([0xffff_012d])
            .collect();
        let staging = compact::Staging::new(&client, codes.len());
        for (data, expected_codes) in [
            (words, codes.clone()),
            (vec![0_u32; codes.len().div_ceil(2)], vec![0; codes.len()]),
        ] {
            let image = staging.expand(&client, cubecl::bytes::Bytes::from_elems(data));
            let samples = cubecl::future::block_on(read_image(&client, image, codes.len()))?;
            for (code, actual) in expected_codes.into_iter().zip(samples) {
                let expected = (f32::from(code) / f32::from(u16::MAX)).to_bits();
                if actual.to_bits() != expected {
                    return Err(format!("RGB16 code {code} expanded to {actual}"));
                }
            }
        }
        Ok(())
    }

    /// Cover complete and partial tiles, repeated reflection, and singleton axes.
    /// # Errors
    /// Returns a validation, device or bit-exact comparison error.
    #[test]
    fn gaussian_passes_match_legacy_aggregation() -> Result<(), String> {
        let client = cubecl::Device::Cpu(cubecl::cpu::CpuDevice).client();
        for ([width, height], local, context) in [
            ([263_usize, 69_usize], 3_u16, 161_u16),
            ([15, 17], 5, 129),
            ([1, 5], 1, 97),
            ([9, 1], 63, 161),
        ] {
            let samples = (0..width.saturating_mul(height))
                .map(|pixel| {
                    let code = pixel.wrapping_mul(29_891).wrapping_add(19_769) % 65_521;
                    u16::try_from(code).map(|code| f32::from(code) / 65_535.0)
                })
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| error.to_string())?;
            compare_passes(
                &client,
                [width, height],
                &samples,
                &gaussian_coefficients(local),
                false,
            )?;
            compare_passes(
                &client,
                [width, height],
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
        [width, height]: [usize; 2],
        samples: &[f32],
        coefficients: &[f32],
        contextual: bool,
    ) -> Result<(), String> {
        let area = samples.len();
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
                upload_owned(client, cubes)
            } else {
                input.clone()
            };
            let expected = empty(client, area);
            let actual = empty(client, area);
            let (groups, dim) = elementwise(client, area);
            aggregate::launch(
                client,
                groups.clone(),
                dim,
                baseline_input.into_arg(),
                coefficients.clone().into_arg(),
                expected.clone().into_arg(),
                width,
                height,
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
                width,
                height,
                radius,
                horizontal,
                cube_input,
            );
            let expected = cubecl::future::block_on(read_image(client, expected, area))?;
            let direct = cubecl::future::block_on(read_image(client, actual, area))?;
            compare_bits(&expected, &direct, [width, height], radius, horizontal)?;
            if contextual {
                let tiled = empty(client, area);
                launch(
                    client,
                    [width, height],
                    &input,
                    &coefficients,
                    &tiled,
                    radius,
                    horizontal,
                );
                let tiled = cubecl::future::block_on(read_image(client, tiled, area))?;
                compare_bits(&expected, &tiled, [width, height], radius, horizontal)?;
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
        extent: [usize; 2],
        radius: usize,
        horizontal: bool,
    ) -> Result<(), String> {
        for (index, (&old, &new)) in expected.iter().zip(actual).enumerate() {
            if old.to_bits() != new.to_bits() {
                return Err(format!(
                    "{extent:?}, radius {radius}, horizontal {horizontal}, pixel {index}: {old} became {new}"
                ));
            }
        }
        Ok(())
    }
}
