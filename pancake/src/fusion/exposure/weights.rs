//! Exposure weights from local contrast and color saturation.

use cubecl::prelude::*;
use cubecl::std::tensor::TensorHandle;

use super::super::buffers::{ImageShape, empty};
use super::elementwise;
use super::pyramid::{clamp_after, clamp_before};

/// Produce Mertens-style weights for the Gaussian pyramid.
pub(super) fn weights(client: &Client, rgb: &TensorHandle, grid: ImageShape) -> TensorHandle {
    let (blocks, threads) = elementwise(client, grid.area);
    let point = empty(client, grid.area);
    measure::launch(
        client,
        blocks,
        threads,
        rgb.clone().into_arg(),
        point.clone().into_arg(),
        grid.width,
        grid.height,
    );
    point
}

/// Read Rec. 601 luminance from the RGB source order.
#[cube(expand_only)]
fn luma(rgb: &Tensor<f32>, pixel: usize) -> f32 {
    let address = 3 * pixel;
    rgb[address] * 0.299 + rgb[address + 1] * 0.587 + rgb[address + 2] * 0.114
}

/// Measure luminance contrast and color saturation.
#[cube(launch, expand_only)]
fn measure(rgb: &Tensor<f32>, result: &mut Tensor<f32>, width: usize, height: usize) {
    let pixel = ABSOLUTE_POS;
    if pixel >= result.len() {
        terminate!();
    }
    let x = pixel % width;
    let y = pixel / width;
    let center = luma(rgb, pixel);
    let left = luma(rgb, y * width + clamp_before(x, 1));
    let right = luma(rgb, y * width + clamp_after(x, 1, width - 1));
    let above = luma(rgb, clamp_before(y, 1) * width + x);
    let below = luma(rgb, clamp_after(y, 1, height - 1) * width + x);
    let dx = (center - left) + (center - right);
    let dy = (center - above) + (center - below);
    let red = rgb[pixel * 3];
    let green = rgb[pixel * 3 + 1];
    let blue = rgb[pixel * 3 + 2];
    let contrast = f32::abs(dx + dy);
    let rg = red - green;
    let gb = green - blue;
    let br = blue - red;
    let saturation = f32::sqrt((rg * rg + gb * gb + br * br) / 3.0);
    let weight = if contrast >= 0.000_001 {
        contrast * saturation
    } else {
        0.0_f32
    };
    result[pixel] = weight + 0.000_000_000_001;
}
