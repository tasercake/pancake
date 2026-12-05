//! Shared Gaussian stencils, boundary reflection and ordered aggregation.

use cubecl::prelude::*;

/// Build a normalized odd-width Gaussian stencil for the shared kernel.
pub(super) fn gaussian_coefficients(window: u16) -> Vec<f32> {
    match window {
        1 => vec![1.0],
        3 => vec![0.25, 0.5, 0.25],
        5 => vec![0.0625, 0.25, 0.375, 0.25, 0.0625],
        _ => sampled_gaussian(window, f32::from(window).mul_add(0.15, 0.35)),
    }
}

/// Sample and normalize a Gaussian centered on an odd-width stencil.
fn sampled_gaussian(window: u16, sigma: f32) -> Vec<f32> {
    let center = (f32::from(window) - 1.0) * 0.5;
    let offsets = (0..window).map(|i| {
        let delta = (f32::from(i) - center) / sigma;
        (-0.5 * delta * delta).exp()
    });
    let mut coefficients = offsets.collect::<Vec<_>>();
    let total = coefficients.iter().sum::<f32>();
    for coefficient in &mut coefficients {
        *coefficient /= total;
    }
    coefficients
}

/// Reflect coordinate +/- a filter radius across the two outermost sample centers.
#[cube(expand_only)]
pub(super) fn reflect(coordinate: usize, offset: usize, radius: usize, count: usize) -> usize {
    if count == 1 {
        0_usize
    } else {
        let period = (count - 1) * 2;
        let wrapped = (coordinate + offset + period - radius % period) % period;
        if wrapped < count {
            wrapped
        } else {
            period - wrapped
        }
    }
}

/// Convolve one axis with a Gaussian stencil or a normalized box footprint.
#[cube(launch, expand_only)]
pub(super) fn aggregate(
    input: &Tensor<f32>,
    coefficients: &Tensor<f32>,
    output: &mut Tensor<f32>,
    width: usize,
    height: usize,
    radius: usize,
    horizontal: u32,
    box_filter: u32,
    accumulate: u32,
) {
    if ABSOLUTE_POS >= output.len() {
        terminate!();
    }
    let x = ABSOLUTE_POS % width;
    let y = ABSOLUTE_POS / width;
    let kernel_width = radius * 2 + 1;
    let mut sum = 0.0_f32;
    for tap in 0..kernel_width {
        let index = if horizontal != 0 {
            y * width + reflect(x, tap, radius, width)
        } else {
            reflect(y, tap, radius, height) * width + x
        };
        sum += if box_filter != 0 {
            input[index]
        } else {
            input[index] * coefficients[tap]
        };
    }
    if box_filter != 0 {
        sum /= f32::cast_from(kernel_width);
    }
    if accumulate != 0 {
        sum += output[ABSOLUTE_POS];
    }
    output[ABSOLUTE_POS] = sum;
}
