//! Exposure weights from local contrast and color saturation.

use cubecl::prelude::*;
use cubecl::std::tensor::TensorHandle;

use super::super::buffers::{ImageShape, covered, empty};
use super::elementwise;
use super::pyramid::{Supported, clamp_after, clamp_before};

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
        None.into(),
        grid.width,
        grid.height,
    );
    point
}

/// Prepare RGB, exposure weight and validity for a normalized pyramid.
pub(super) fn supported(
    client: &Client,
    rgb: &TensorHandle,
    mask: &TensorHandle,
    grid: ImageShape,
) -> Supported {
    let color = empty(client, grid.samples);
    let evidence = empty(client, grid.area.saturating_mul(2));
    let (blocks, threads) = elementwise(client, grid.area);
    pack_supported::launch(
        client,
        blocks,
        threads,
        rgb.clone().into_arg(),
        color.clone().into_arg(),
        evidence.clone().into_arg(),
        Some(mask.clone().binding().into_buffer_arg()).into(),
        grid.width,
        grid.height,
    );
    Supported { color, evidence }
}

/// Read Rec. 601 luminance from the RGB source order.
#[cube(expand_only)]
fn luma(rgb: &Tensor<f32>, pixel: usize) -> f32 {
    let address = 3 * pixel;
    rgb[address] * 0.299 + rgb[address + 1] * 0.587 + rgb[address + 2] * 0.114
}

/// Measure luminance contrast and color saturation.
#[cube(launch, expand_only)]
fn measure(
    rgb: &Tensor<f32>,
    result: &mut Tensor<f32>,
    mask: ComptimeOption<Box<[u32]>>,
    width: usize,
    height: usize,
) {
    let pixel = ABSOLUTE_POS;
    if pixel >= result.len() {
        terminate!();
    }
    result[pixel] = exposure_weight(rgb, &mask, pixel, width, height);
}

/// Premultiply valid samples once. Uncovered centers cannot seed coarser levels.
#[cube(launch, expand_only)]
fn pack_supported(
    rgb: &Tensor<f32>,
    color: &mut Tensor<f32>,
    evidence: &mut Tensor<f32>,
    mask: ComptimeOption<Box<[u32]>>,
    width: usize,
    height: usize,
) {
    let pixel = ABSOLUTE_POS;
    if pixel >= evidence.len() / 2 {
        terminate!();
    }
    let base = pixel * 2;
    if covered(&mask, pixel) {
        for channel in 0..3 {
            color[pixel * 3 + channel] = rgb[pixel * 3 + channel];
        }
        evidence[base] = exposure_weight(rgb, &mask, pixel, width, height);
        evidence[base + 1] = 1.0;
    } else {
        for channel in 0..3 {
            color[pixel * 3 + channel] = 0.0;
        }
        evidence[base] = 0.0;
        evidence[base + 1] = 0.0;
    }
}

/// Measure contrast using a neutral derivative wherever a neighbor has no support.
#[cube(expand_only)]
fn exposure_weight(
    rgb: &Tensor<f32>,
    mask: &ComptimeOption<Box<[u32]>>,
    pixel: usize,
    width: usize,
    height: usize,
) -> f32 {
    let x = pixel % width;
    let y = pixel / width;
    let center = luma(rgb, pixel);
    let left = supported_luma(rgb, mask, y * width + clamp_before(x, 1), center);
    let right = supported_luma(rgb, mask, y * width + clamp_after(x, 1, width - 1), center);
    let above = supported_luma(rgb, mask, clamp_before(y, 1) * width + x, center);
    let below = supported_luma(rgb, mask, clamp_after(y, 1, height - 1) * width + x, center);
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
    weight + 0.000_000_000_001
}

/// Substitute the observed center only for an out-of-footprint contrast probe.
#[cube(expand_only)]
fn supported_luma(
    rgb: &Tensor<f32>,
    mask: &ComptimeOption<Box<[u32]>>,
    pixel: usize,
    center: f32,
) -> f32 {
    if covered(mask, pixel) {
        luma(rgb, pixel)
    } else {
        center
    }
}
