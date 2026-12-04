//! Independent numerical expectations for portable focus fusion and resizing.

use pancake::fusion::{FocusAccumulator, FocusMethod, resize, sharpness};

/// Ensure distinct focus planes are both retained and ties follow input order.
/// # Errors
/// Returns launch, readback or numerical contract failures.
pub fn focus_contract(device: &cubecl::Device) -> Result<(), String> {
    let first = [0.0_f32, 0.0, 0.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0];
    let second = [1.0_f32, 1.0, 1.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    let weighted = combine(device, FocusMethod::WeightedAverage, &first, &second)?;
    if weighted != [0.5; 9] {
        return Err(format!(
            "equal Laplacian weight did not average sources: {weighted:?}"
        ));
    }
    let depth = combine(device, FocusMethod::DepthMap, &first, &second)?;
    if depth != first {
        return Err(format!("depth ties did not keep first source: {depth:?}"));
    }
    let flat = [0.4_f32; 9];
    for method in [FocusMethod::WeightedAverage, FocusMethod::DepthMap] {
        let detailed = combine(device, method, &flat, &first)?;
        if detailed != first {
            return Err(format!(
                "{method:?} discarded the focused source: {detailed:?}"
            ));
        }
        let zero = combine(device, method, &flat, &[0.7; 9])?;
        if zero != flat {
            return Err(format!(
                "{method:?} lost the first source in a flat region: {zero:?}"
            ));
        }
        let gradient = [
            0.10001, 0.23003, 0.37007, 0.20021, 0.34003, 0.51007, 0.70001, 0.80003, 0.87007,
        ];
        let identity = combine(device, method, &gradient, &gradient)?;
        if identity != gradient {
            return Err(format!(
                "{method:?} changed the identical high-precision sources"
            ));
        }
    }
    complementary_planes(device)?;
    sharpness_contract(device)
}

/// Check both focus regions of an independently constructed checker scene.
/// # Errors
/// Returns a runtime error or a boundary pixel that lost focus detail.
fn complementary_planes(device: &cubecl::Device) -> Result<(), String> {
    let scene = (0_usize..33)
        .map(|column| {
            let detail = if column % 2 == 0 { 0.25 } else { 0.75 };
            [detail, detail, detail]
        })
        .collect::<Vec<_>>();
    let left = scene
        .iter()
        .enumerate()
        .flat_map(
            |(column, pixel)| {
                if column < 16 { *pixel } else { [0.5; 3] }
            },
        )
        .collect::<Vec<_>>();
    let right = scene
        .iter()
        .enumerate()
        .flat_map(
            |(column, pixel)| {
                if column >= 16 { *pixel } else { [0.5; 3] }
            },
        )
        .collect::<Vec<_>>();
    for method in [FocusMethod::WeightedAverage, FocusMethod::DepthMap] {
        let mut accumulator = FocusAccumulator::new(device, scene.len(), 1, method, 3, 4096)?;
        accumulator.add_frame(&left)?;
        accumulator.add_frame(&right)?;
        let output = accumulator.finish()?;
        let (pixels, _) = output.as_chunks::<3>();
        for (column, (pixel, expected)) in pixels.iter().zip(&scene).enumerate() {
            if column <= 7 || column >= 24 {
                close(pixel, expected).map_err(|error| {
                    format!("{method:?} focus at column {column}: {error}; {pixels:?}")
                })?;
            }
        }
    }
    Ok(())
}

/// Compare image sharpness to independent analytical squared Laplacian energy.
/// # Errors
/// Returns a runtime error or a result that differs from the analytic energy.
fn sharpness_contract(device: &cubecl::Device) -> Result<(), String> {
    let impulse = [0.0_f32, 0.0, 0.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0];
    let measured = sharpness(device, 3, 1, &impulse, 4096)?;
    close(&[measured], &[4.0])?;

    // Reflect-101 at both borders gives Laplacians [-4, 2, 2, 0].
    // Their squared energies sum to 24 over the four pixels.
    let corner = [1.0_f32, 0.0, 0.0, 0.0].map(|sample| [sample; 3]);
    let measured = sharpness(device, 2, 2, corner.as_flattened(), 4096)?;
    close(&[measured], &[6.0])
        .map_err(|_| format!("2×2 corner impulse energy expected 6, got {measured}"))?;

    let flat = sharpness(device, 3, 1, &[0.27; 9], 4096)?;
    close(&[flat], &[0.0])
}

/// Verify pixel-center interpolation, reduction footprints and channel order.
/// # Errors
/// Returns launch, readback or numerical contract failures.
pub fn resize_contract(device: &cubecl::Device) -> Result<(), String> {
    let source = [0.0_f32, 0.2, 0.4, 1.0, 0.2, 0.4, 0.0, 0.2, 0.4];
    let expanded = resize(device, [3, 1], [5, 1], &source, 4096)?;
    let expected = [
        0.0, 0.2, 0.4, 0.4, 0.2, 0.4, 1.0, 0.2, 0.4, 0.4, 0.2, 0.4, 0.0, 0.2, 0.4,
    ];
    close(&expanded, &expected)?;
    let reduced = resize(device, [3, 1], [1, 1], &source, 4096)?;
    close(&reduced, &[1.0 / 3.0, 0.2, 0.4])?;
    let tall = resize(device, [1, 1], [1, 3], &[0.11, 0.55, 1.2], 4096)?;
    close(&tall, &[0.11, 0.55, 1.2, 0.11, 0.55, 1.2, 0.11, 0.55, 1.2])?;
    let reduced_y = resize(device, [1, 3], [1, 1], &source, 4096)?;
    close(&reduced_y, &[1.0 / 3.0, 0.2, 0.4])?;
    let identical = resize(device, [3, 1], [3, 1], &source, 4096)?;
    close(&identical, &source)?;
    let grid = [
        0.0_f32, 0.0, 0.0, 1.0, 1.0, 1.0, 0.5, 0.5, 0.5, 0.25, 0.25, 0.25,
    ];
    let mixed = resize(device, [2, 2], [3, 1], &grid, 4096)?;
    close(
        &mixed,
        &[
            0.25, 0.25, 0.25, 0.4375, 0.4375, 0.4375, 0.625, 0.625, 0.625,
        ],
    )
}

/// Verify exactly two inputs against the same supported runtime.
/// # Errors
/// Returns a shape, budget, launch, or readback error.
fn combine(
    device: &cubecl::Device,
    method: FocusMethod,
    first: &[f32],
    second: &[f32],
) -> Result<Vec<f32>, String> {
    let mut accumulator = FocusAccumulator::new(device, 3, 1, method, 3, 4096)?;
    accumulator.add_frame(first)?;
    accumulator.add_frame(second)?;
    accumulator.finish()
}

/// Compare element counts and samples with an absolute f32 rounding budget.
/// # Errors
/// Returns a detailed error for an incorrect shape or sample.
fn close(actual: &[f32], expected: &[f32]) -> Result<(), String> {
    if actual.len() != expected.len()
        || actual
            .iter()
            .zip(expected)
            .any(|(a, b)| (*a - *b).abs() > 0.000_001)
    {
        return Err(format!("resize expected {expected:?}, got {actual:?}"));
    }
    Ok(())
}

/// Verify Parfait's range, sharp-edge profile, and handling of unsupported detail.
/// # Errors
/// Returns runtime failures or numerical contradictions on the analytical inputs.
pub fn parfait_contract(device: &cubecl::Device) -> Result<(), String> {
    let method = FocusMethod::Parfait;
    if !matches!(
        FocusAccumulator::new(device, 1, 1, method, 63, 1024),
        Err(error) if error.contains("working-data budget")
    ) {
        return Err("Parfait accepted a budget that omits contextual scratch".into());
    }
    let mut flat = FocusAccumulator::new(device, 1, 1, method, 63, 4096)?;
    flat.add_frame(&[f32::MAX, -f32::MAX, 0.25])?;
    flat.add_frame(&[-f32::MAX, f32::MAX, 0.75])?;
    close(&flat.finish()?, &[0.0, 0.0, 0.5])?;

    let sharp = (0_u16..97)
        .flat_map(|x| [if x < 48 { 0.2 } else { 0.8 }; 3])
        .collect::<Vec<_>>();
    let blurred = (0_u16..97)
        .flat_map(|x| {
            let ramp = f32::from(x.saturating_sub(32).min(32)) * (0.6 / 32.0);
            [0.2 + ramp; 3]
        })
        .collect::<Vec<_>>();
    let mut edge = FocusAccumulator::new(device, 97, 1, method, 3, 65_536)?;
    edge.add_frame(&blurred)?;
    edge.add_frame(&sharp)?;
    let result = edge.finish()?;
    if result
        .iter()
        .zip(&sharp)
        .any(|(&actual, &target)| (actual - target).abs() > 0.002)
        || result
            .windows(2)
            .any(|values| matches!(values, [low, high] if *low > *high + 0.000_001))
    {
        return Err("Parfait broadened or duplicated an isolated focused edge".into());
    }

    let complementary = FocusAccumulator::new(device, 65, 9, method, 3, 65_536)?;
    supported_color_detail(complementary)?;
    weak_repeated_detail(device)
}

/// Exercise isolated-noise rejection and equally bright red and green fine texture.
/// # Errors
/// Returns a shape, runtime, or focus selection failure.
fn supported_color_detail(mut accumulator: FocusAccumulator) -> Result<(), String> {
    let red = [0.587_f32, 0.0, 0.08];
    let green = [0.0_f32, 0.299, 0.08];
    let blurred = [0.2935_f32, 0.1495, 0.08];
    let mut first = Vec::new();
    let mut second = Vec::new();
    for y in 0_usize..9 {
        for x in 0_usize..65 {
            let sharp = if x % 2 == 0 { red } else { green };
            first.extend(if x < 32 { sharp } else { blurred });
            second.extend(if x >= 32 {
                sharp
            } else if x == 8 && y == 4 {
                [0.0, 0.0, 1.0]
            } else {
                blurred
            });
        }
    }
    accumulator.add_frame(&first)?;
    accumulator.add_frame(&second)?;
    let result = accumulator.finish()?;
    let (pixels, _) = result.as_chunks::<3>();
    for (index, rgb) in pixels.iter().enumerate() {
        let x = index % 65;
        if x <= 15 || x >= 49 {
            let target = if x % 2 == 0 { red } else { green };
            if rgb.iter().zip(target).any(|(a, b)| (*a - b).abs() > 0.025) {
                return Err(format!(
                    "Parfait lost supported color detail at pixel {index}: {rgb:?}"
                ));
            }
        }
    }
    Ok(())
}

/// Stable fine detail of roughly six code steps should outweigh a flat peer.
/// # Errors
/// Returns launch, readback, or a loss of contrast in the repeating texture.
fn weak_repeated_detail(device: &cubecl::Device) -> Result<(), String> {
    let mut sharp = Vec::new();
    for _ in 0_usize..7 {
        for x in 0_usize..129 {
            sharp.extend([if x % 2 == 0 { 0.389 } else { 0.411 }; 3]);
        }
    }
    let flat = vec![0.4_f32; sharp.len()];
    let mut focus = FocusAccumulator::new(device, 129, 7, FocusMethod::Parfait, 3, 131_072)?;
    focus.add_frame(&flat)?;
    focus.add_frame(&sharp)?;
    let result = focus.finish()?;
    let (pixels, _) = result.as_chunks::<3>();
    let [dark, light] = pixels.get(451..453).ok_or("missing test texture")? else {
        return Err("expected a pair of test pixels".into());
    };
    let contrast = light[0] - dark[0];
    if contrast < 0.014 {
        return Err(format!(
            "Parfait discarded weak repeated contrast: {contrast}"
        ));
    }
    Ok(())
}

/// An isolated bright point must not bias the exposure of the surrounding background.
/// # Errors
/// Returns runtime failures or a background sample influenced by the point.
pub fn parfait_point_contract(device: &cubecl::Device) -> Result<(), String> {
    for window in [1, 3, 5, 63] {
        for (width, height, point_x, point_y) in [
            (127_usize, 127_usize, 63_usize, 63_usize),
            (127, 127, 1, 20),
            (127, 1, 63, 0),
            (1, 127, 0, 1),
        ] {
            let mut focus = FocusAccumulator::new(
                device,
                width,
                height,
                FocusMethod::Parfait,
                window,
                2_097_152,
            )?;
            let mut dark = Vec::new();
            let mut light = Vec::new();
            for y in 0..height {
                for x in 0..width {
                    let point = x == point_x && y == point_y;
                    dark.extend([if point { 0.29 } else { 0.08 }; 3]);
                    light.extend([if point { 0.25 } else { 0.18 }; 3]);
                }
            }
            focus.add_frame(&dark)?;
            focus.add_frame(&light)?;
            let result = focus.finish()?;
            let (pixels, _) = result.as_chunks::<3>();
            for (index, rgb) in pixels.iter().enumerate() {
                let x = index.checked_rem(width).ok_or("invalid test width")?;
                let y = index.checked_div(width).ok_or("invalid test width")?;
                if (x.abs_diff(point_x) > 3 || y.abs_diff(point_y) > 3)
                    && rgb.iter().any(|sample| (*sample - 0.13).abs() > 0.002)
                {
                    return Err(format!(
                        "Parfait window {window} spread a point to the background at {x},{y}: {rgb:?}"
                    ));
                }
            }
        }
    }
    Ok(())
}

/// A wide defocus skirt must not turn a smooth source ramp into a second contour.
/// # Errors
/// Returns runtime failures, a damaged true edge or an artificial transition.
pub fn parfait_transition_contract(device: &cubecl::Device) -> Result<(), String> {
    let mut sharp = Vec::new();
    let mut blurred = Vec::new();
    for _ in 0_usize..7 {
        for x in 0_u16..161 {
            sharp.extend([if x < 80 { 0.15 } else { 0.8 }; 3]);
            let ramp = f32::from(x.saturating_sub(16).min(128)) / 128.0;
            blurred.extend([ramp.mul_add(0.65, 0.15); 3]);
        }
    }
    let mut focus = FocusAccumulator::new(device, 161, 7, FocusMethod::Parfait, 3, 131_072)?;
    focus.add_frame(&blurred)?;
    focus.add_frame(&sharp)?;
    let result = focus.finish()?;
    let (pixels, _) = result.as_chunks::<3>();
    let row = pixels.get(483..644).ok_or("missing Parfait test row")?;
    for (x, pair) in row.windows(2).enumerate() {
        if let [left, right] = pair {
            let change = (right[0] - left[0]).abs();
            if x == 79 && change < 0.60 {
                return Err(format!("Parfait softened the real contour by {change}"));
            }
            if !(76..=83).contains(&x) && change > 0.02 {
                return Err(format!(
                    "Parfait added a false contour at column {x} with step {change}"
                ));
            }
        }
    }
    Ok(())
}
