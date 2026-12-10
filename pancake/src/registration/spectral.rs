//! Coarse translation from normalized cross-power of two luma thumbnails.

use cubecl::prelude::*;
use cubecl::std::tensor::TensorHandle;

use super::{
    geometry::Extent,
    kernels::{bilinear, read},
};

/// Small fixed maximum for two separable radix-two transforms.
const SPECTRUM_LIMIT: usize = 128;

/// Resolve a widely supported translation in thumbnail coordinates.
///
/// # Errors
///
/// Returns a failed device readback or a malformed transform buffer error.
pub(super) async fn phase_peaks(
    client: &Client,
    reference: &TensorHandle,
    source: &TensorHandle,
    extent: Extent,
) -> Result<Vec<[f32; 2]>, String> {
    let side = if extent.width.min(extent.height) < 128 {
        64
    } else {
        SPECTRUM_LIMIT
    };
    let area = side.saturating_mul(side);
    let complex = area.saturating_mul(2);
    let twiddles = TensorHandle::empty(client, [side.saturating_mul(2)], f32::cube_type());
    let a = forward(client, reference, extent, side, complex, &twiddles, true);
    let b = forward(client, source, extent, side, complex, &twiddles, false);
    let phase = TensorHandle::empty(client, [complex], f32::cube_type());
    let dim = CubeDim::new(client, area);
    let count = cubecl::calculate_cube_count_elemwise(client, area, dim);
    cross_phase::launch(
        client,
        count,
        dim,
        a.into_arg(),
        b.into_arg(),
        phase.clone().into_arg(),
        side,
    );
    let inverse = transform(client, phase, side, complex, &twiddles, true);
    let samples = read(client, inverse, complex).await?;
    dominant_peaks(&samples, side, extent)
}

/// Window a grayscale plane and compute its complete complex Fourier transform.
fn forward(
    client: &Client,
    samples: &TensorHandle,
    extent: Extent,
    side: usize,
    complex: usize,
    twiddles: &TensorHandle,
    prepare_twiddles: bool,
) -> TensorHandle {
    let input = TensorHandle::empty(client, [complex], f32::cube_type());
    let area = side.saturating_mul(side);
    let dim = CubeDim::new(client, area);
    let count = cubecl::calculate_cube_count_elemwise(client, area, dim);
    window_luma::launch(
        client,
        count,
        dim,
        samples.clone().into_arg(),
        input.clone().into_arg(),
        twiddles.clone().into_arg(),
        usize::from(extent.width),
        usize::from(extent.height),
        side,
        u32::from(prepare_twiddles),
    );
    transform(client, input, side, complex, twiddles, false)
}

/// Execute row and column passes on the same client.
fn transform(
    client: &Client,
    input: TensorHandle,
    side: usize,
    complex: usize,
    twiddles: &TensorHandle,
    inverse: bool,
) -> TensorHandle {
    let scratch = TensorHandle::empty(client, [complex], f32::cube_type());
    let result = TensorHandle::empty(client, [complex], f32::cube_type());
    let direction_offset = if inverse { 2 } else { 0 };
    launch_lines(client, input, &scratch, twiddles, side, 0, direction_offset);
    launch_lines(
        client,
        scratch,
        &result,
        twiddles,
        side,
        1,
        direction_offset,
    );
    result
}

/// Use one workgroup per Fourier line when the adapter has enough shared memory.
fn launch_lines(
    client: &Client,
    input: TensorHandle,
    output: &TensorHandle,
    twiddles: &TensorHandle,
    side: usize,
    axis: usize,
    direction_offset: usize,
) {
    let lanes = side
        .checked_div(2)
        .and_then(|half| u32::try_from(half).ok())
        .unwrap_or_default();
    let limits = &client.properties().hardware;
    let shared_bytes = SPECTRUM_LIMIT.saturating_mul(size_of::<[f32; 2]>());
    if lanes != 0
        && limits.num_cpu_cores.is_none()
        && lanes <= limits.max_units_per_cube
        && lanes <= limits.max_cube_dim.0
        && shared_bytes <= limits.max_shared_memory_size
    {
        let count = cubecl::calculate_cube_count_elemwise(client, side, CubeDim::new_single());
        parallel_lines::launch(
            client,
            count,
            CubeDim::new_1d(lanes),
            input.into_arg(),
            output.clone().into_arg(),
            twiddles.clone().into_arg(),
            side,
            axis,
            direction_offset,
        );
    } else {
        let dim = CubeDim::new(client, side);
        let count = cubecl::calculate_cube_count_elemwise(client, side, dim);
        fft_lines::launch(
            client,
            count,
            dim,
            input.into_arg(),
            output.clone().into_arg(),
            twiddles.clone().into_arg(),
            side,
            axis,
            direction_offset,
        );
    }
}

/// Read the strongest unambiguous shift from the normalized correlation surface.
///
/// # Errors
///
/// Returns an error if coordinate arithmetic exceeds the bounded FFT layout.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "nonzero power-of-two FFT side bounds division and signed wraparound"
)]
fn dominant_peaks(matrix: &[f32], side: usize, extent: Extent) -> Result<Vec<[f32; 2]>, String> {
    let (bins, _) = matrix.as_chunks::<2>();
    let bins = bins.iter().enumerate();
    let Some((index, &[strength, _])) = bins
        .clone()
        .max_by(|(_, [a, _]), (_, [b, _])| a.total_cmp(b))
    else {
        return Ok(Vec::new());
    };
    let radius = |candidate: usize, peak: usize| {
        let distance = candidate.abs_diff(peak);
        distance.min(side.saturating_sub(distance))
    };
    let edge = i16::try_from(side).map_err(|error| error.to_string())?;
    let minimum = 0.05 * f32::from(edge).powi(2);
    if strength < minimum {
        return Ok(Vec::new());
    }
    let displacement = |bin: usize, dimension: u16| -> Result<f32, String> {
        let bin = i16::try_from(bin).map_err(|error| error.to_string())?;
        let signed = if bin >= edge / 2 { bin - edge } else { bin };
        Ok((f32::from(signed) / f32::from(edge)) * f32::from(dimension))
    };
    let mut peaks = vec![(index % side, index / side)];
    for _ in 0_i32..2_i32 {
        let next = bins
            .clone()
            .filter_map(|(index, &[strength, _])| {
                (strength >= minimum).then_some((index % side, index / side, strength))
            })
            .filter(|&(x, y, _)| {
                peaks
                    .iter()
                    .all(|&(u, v)| radius(x, u).max(radius(y, v)) > 2)
            })
            .max_by(|a, b| a.2.total_cmp(&b.2));
        let Some((x, y, _)) = next else {
            break;
        };
        peaks.push((x, y));
    }
    peaks
        .into_iter()
        .map(|(x, y)| {
            Ok([
                displacement(x, extent.width)?,
                displacement(y, extent.height)?,
            ])
        })
        .collect()
}

/// Window image gradients to suppress false shifts at the periodic FFT boundary.
#[cube(launch, expand_only)]
fn window_luma(
    input: &Tensor<f32>,
    output: &mut Tensor<f32>,
    twiddles: &mut Tensor<f32>,
    width: usize,
    height: usize,
    side: usize,
    prepare_twiddles: u32,
) {
    let pixel = ABSOLUTE_POS;
    if pixel >= side * side {
        terminate!();
    }
    let half = side / 2;
    if prepare_twiddles != 0 && ABSOLUTE_POS < half {
        let at = ABSOLUTE_POS * 4;
        let scale = f32::cast_from(half);
        let numerator = core::f32::consts::PI * f32::cast_from(ABSOLUTE_POS);
        let forward = -numerator / scale;
        let inverse = numerator / scale;
        twiddles[at] = forward.cos();
        twiddles[at + 1] = forward.sin();
        twiddles[at + 2] = inverse.cos();
        twiddles[at + 3] = inverse.sin();
    }
    let edge = f32::cast_from(side);
    let col = f32::cast_from(pixel % side) + 0.5;
    let row = f32::cast_from(pixel / side) + 0.5;
    let sx = f32::cast_from(width) / edge;
    let sy = f32::cast_from(height) / edge;
    let x = col * sx - 0.5;
    let y = row * sy - 0.5;
    let center = bilinear(input, x, y, width, height, 0, 1);
    let left = bilinear(input, x - sx, y, width, height, 0, 1);
    let right = bilinear(input, x + sx, y, width, height, 0, 1);
    let top = bilinear(input, x, y - sy, width, height, 0, 1);
    let bottom = bilinear(input, x, y + sy, width, height, 0, 1);
    let dx = (col * core::f32::consts::PI / edge).sin();
    let dy = (row * core::f32::consts::PI / edge).sin();
    output[2 * pixel] = dx * dx * dy * dy * (center - 0.25 * (left + right + top + bottom));
    output[2 * pixel + 1] = 0.0_f32;
}

/// Reorder one index by its low-order bits for a radix-two butterfly.
#[cube(expand_only)]
fn bit_reverse(index: usize, side: usize) -> usize {
    let mut value = index;
    let mut remaining = side;
    let mut reversed = 0_usize;
    while remaining > 1 {
        reversed = (reversed << 1) | (value & 1);
        value >>= 1;
        remaining >>= 1;
    }
    reversed
}

/// Pick a complex cell in a row or column of a square image.
#[cube(expand_only)]
fn cell(line: usize, index: usize, side: usize, vertical: bool) -> usize {
    if vertical {
        (index * side + line) * 2
    } else {
        (line * side + index) * 2
    }
}

/// Compute independent FFTs using two fixed-size local planes per active line.
#[cube(launch, expand_only)]
fn fft_lines(
    input: &Tensor<f32>,
    output: &mut Tensor<f32>,
    twiddles: &Tensor<f32>,
    side: usize,
    axis: usize,
    direction_offset: usize,
) {
    if ABSOLUTE_POS >= side {
        terminate!();
    }
    let mut real = Array::<f32>::new(SPECTRUM_LIMIT);
    let mut imaginary = Array::<f32>::new(SPECTRUM_LIMIT);
    let line = ABSOLUTE_POS;
    let vertical = axis != 0;
    for index in 0..side {
        let input_at = cell(line, bit_reverse(index, side), side, vertical);
        real[index] = input[input_at];
        imaginary[index] = input[input_at + 1];
    }

    let mut half = 1_usize;
    while half < side {
        // Every earlier stage is a dyadic subsample of the final-stage angles.
        let step = side / (2 * half);
        for pair in 0..side / 2 {
            let offset = pair % half;
            let first = 2 * (pair - offset) + offset;
            let second = first + half;
            let term = 4 * offset * step + direction_offset;
            let cos = twiddles[term];
            let sin = twiddles[term + 1];
            let re = real[second] * cos - imaginary[second] * sin;
            let im = real[second] * sin + imaginary[second] * cos;
            real[second] = real[first] - re;
            imaginary[second] = imaginary[first] - im;
            real[first] += re;
            imaginary[first] += im;
        }
        half *= 2;
    }

    for index in 0..side {
        let output_at = cell(line, index, side, vertical);
        output[output_at] = real[index];
        output[output_at + 1] = imaginary[index];
    }
}

/// Split the independent butterflies of each stage across one Fourier line.
#[cube(launch, expand_only)]
fn parallel_lines(
    input: &Tensor<f32>,
    output: &mut Tensor<f32>,
    twiddles: &Tensor<f32>,
    side: usize,
    axis: usize,
    direction_offset: usize,
) {
    let line = CUBE_POS;
    if line >= side {
        terminate!();
    }
    let pair = UNIT_POS_X as usize;
    let vertical = axis != 0;
    let mut real = Shared::<[f32]>::new_slice(SPECTRUM_LIMIT);
    let mut imaginary = Shared::<[f32]>::new_slice(SPECTRUM_LIMIT);
    #[unroll]
    for part in 0_usize..2 {
        let index = pair + part * (side / 2);
        let input_at = cell(line, bit_reverse(index, side), side, vertical);
        real[index] = input[input_at];
        imaginary[index] = input[input_at + 1];
    }
    sync_cube();

    let mut half = 1_usize;
    while half < side {
        let step = side / (2 * half);
        let offset = pair % half;
        let first = 2 * (pair - offset) + offset;
        let second = first + half;
        let term = 4 * offset * step + direction_offset;
        let cos = twiddles[term];
        let sin = twiddles[term + 1];
        let re = real[second] * cos - imaginary[second] * sin;
        let im = real[second] * sin + imaginary[second] * cos;
        real[second] = real[first] - re;
        imaginary[second] = imaginary[first] - im;
        real[first] += re;
        imaginary[first] += im;
        sync_cube();
        half *= 2;
    }

    #[unroll]
    for part in 0_usize..2 {
        let index = pair + part * (side / 2);
        let output_at = cell(line, index, side, vertical);
        output[output_at] = real[index];
        output[output_at + 1] = imaginary[index];
    }
}

/// Normalize cross power and retain phase, with no contribution from zero bins.
#[cube(launch, expand_only)]
fn cross_phase(
    reference: &Tensor<f32>,
    source: &Tensor<f32>,
    phase: &mut Tensor<f32>,
    side: usize,
) {
    if ABSOLUTE_POS >= side * side {
        terminate!();
    }
    let index = ABSOLUTE_POS * 2;
    let dot = source[index] * reference[index] + source[index + 1] * reference[index + 1];
    let cross = source[index + 1] * reference[index] - source[index] * reference[index + 1];
    let magnitude = (dot * dot + cross * cross).sqrt();
    if magnitude > 1e-9 {
        phase[index] = dot / magnitude;
        phase[index + 1] = cross / magnitude;
    } else {
        phase[index] = 0.0_f32;
        phase[index + 1] = 0.0_f32;
    }
}

#[cfg(test)]
mod tests {
    use super::{Extent, dominant_peaks};

    /// A unique weak peak abstains and the supported signed peak is retained.
    /// # Errors
    /// Returns invalid test geometry or an incorrect reduction result.
    #[test]
    fn weak_spectral_peak_abstains_before_displacement() -> Result<(), String> {
        const SIDE: usize = 64;
        // The interleaved real slot for column 61 (wrapped to -3), row 8.
        const REAL_PEAK_SLOT: usize = 1146;
        let extent = Extent::new(192, 80)?;
        let mut surface = vec![0.0_f32; 8192];
        // Five percent of the 4096-point normalization area is 204.8.
        for (strength, expected) in [(204.75, None), (204.875, Some([-9.0_f32, 10.0_f32]))] {
            *surface
                .get_mut(REAL_PEAK_SLOT)
                .ok_or("missing fixture peak slot")? = strength;
            let peaks = dominant_peaks(&surface, SIDE, extent)?;
            let observed = peaks.first().copied();
            if observed.map(|shift| shift.map(f32::to_bits))
                != expected.map(|shift| shift.map(f32::to_bits))
            {
                return Err(format!(
                    "spectral peak {strength} returned {observed:?}, expected {expected:?}"
                ));
            }
        }
        Ok(())
    }

    /// Retain a separate plausible correlation basin while rejecting duplicate taps.
    /// # Errors
    /// Returns a malformed spectrum or incorrect peak sequence.
    #[test]
    fn separated_spectral_peaks_can_seed_independent_fits() -> Result<(), String> {
        let extent = Extent::new(16, 8)?;
        let mut coefficients = [0.0; 128];
        if let Some(peak) = coefficients.get_mut(2) {
            *peak = 32.0;
        }
        if let Some(peak) = coefficients.get_mut(4) {
            *peak = 31.0;
        }
        if let Some(peak) = coefficients.get_mut(66) {
            *peak = 22.0;
        }
        let peaks = dominant_peaks(&coefficients, 8, extent)?;
        if peaks != [[2.0, 0.0], [2.0, -4.0]] {
            return Err("The coarser fit lost a distinct correlation basin.".into());
        }
        Ok(())
    }
}
