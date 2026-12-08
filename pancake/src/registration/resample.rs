//! Support-aware reconstruction and low-pass filtering of registered RGB.

use cubecl::prelude::*;
use serde::{Deserialize, Serialize};

/// Recorded sampling rule for reproducing a stack or aligned donor.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Resampling {
    /// The sampler used by recipes written before sampling was recorded.
    #[default]
    Bilinear,
    /// Range-preserving cubic interpolation with a scaled low-pass for reduction.
    Cubic,
}

/// A cubic Hermite interval with centered slopes and one-sided boundary slopes.
///
/// Limit the result to the two measured interval endpoints. Thin highlights
/// can retain their range without introducing halos or clipped shadow colors.
#[cube(expand_only)]
fn cubic(left: f32, a: f32, b: f32, right: f32, t: f32, start: bool, end: bool) -> f32 {
    let magnitude = left.abs().max(a.abs()).max(b.abs()).max(right.abs());
    let scale = if magnitude > 1e30_f32 {
        magnitude
    } else {
        1.0_f32
    };
    let u = a / scale;
    let v = b / scale;
    let delta = v - u;
    let m = if start {
        delta
    } else {
        0.5 * (v - left / scale)
    };
    let n = if end {
        delta
    } else {
        0.5 * (right / scale - u)
    };
    let value = u + t * (m + t * ((3.0 * delta - 2.0 * m - n) + t * (m + n - 2.0 * delta)));
    value.clamp(u.min(v), u.max(v)) * scale
}

/// Sample four measured centers in one row, with no extrapolated boundary taps.
#[cube(expand_only)]
fn row(input: &Tensor<f32>, x: f32, y: usize, width: usize, channel: usize) -> f32 {
    let column = usize::cast_from(x);
    let t = x - f32::cast_from(column);
    let end = width - 1;
    let start = y * width;
    let a = input[(start + column) * 3 + channel];
    if t == 0.0_f32 {
        a
    } else {
        let b = input[(start + column + 1) * 3 + channel];
        let left = input[(start + column.saturating_sub(1)) * 3 + channel];
        let right = input[(start + (column + 2).min(end)) * 3 + channel];
        cubic(left, a, b, right, t, column == 0, column + 1 == end)
    }
}

/// Reconstruct a point whose center lies on the original raster.
#[cube(expand_only)]
pub(super) fn interpolate(
    input: &Tensor<f32>,
    x: f32,
    y: f32,
    width: usize,
    height: usize,
    channel: usize,
) -> f32 {
    let scan = usize::cast_from(y);
    let t = y - f32::cast_from(scan);
    let end = height - 1;
    let a = row(input, x, scan, width, channel);
    if t == 0.0_f32 {
        a
    } else {
        let b = row(input, x, scan + 1, width, channel);
        let left = row(input, x, scan.saturating_sub(1), width, channel);
        let right = row(input, x, (scan + 2).min(end), width, channel);
        cubic(left, a, b, right, t, scan == 0, scan + 1 == end)
    }
}

/// Three-lobe windowed sinc, evaluated at the source spacing per output pixel.
#[cube(expand_only)]
fn lanczos(distance: f32, scale: f32) -> f32 {
    let x = distance.abs() / scale;
    if x < 0.000_01_f32 {
        1.0_f32
    } else if x >= 3.0_f32 {
        0.0_f32
    } else {
        let a = core::f32::consts::PI * x;
        let b = a / 3.0;
        a.sin() * b.sin() / (a * b)
    }
}

/// Return the in-bounds lattice centers inside this filter's support.
#[cube(expand_only)]
fn taps(center: f32, scale: f32, length: usize) -> (usize, usize) {
    let radius = 3.0 * scale;
    let first = (center - radius).ceil().clamp(0.0, f32::cast_from(length));
    let last = (center + radius)
        .floor()
        .clamp(0.0, f32::cast_from(length - 1));
    (usize::cast_from(first), usize::cast_from(last) + 1)
}

/// Low-pass each reduced axis and normalize only over observed source samples.
#[cube(expand_only)]
pub(super) fn low_pass(
    input: &Tensor<f32>,
    x: f32,
    y: f32,
    width: usize,
    height: usize,
    channel: usize,
    scale_x: f32,
    scale_y: f32,
) -> f32 {
    let (start_y, end_y) = taps(y, scale_y, height);
    let (start_x, end_x) = taps(x, scale_x, width);
    let mut sum = 0.0_f32;
    let mut norm = 0.0_f32;
    let center = (usize::cast_from(y) * width + usize::cast_from(x)) * 3 + channel;
    let mut lo = input[center];
    let mut hi = lo;
    for sy in start_y..end_y {
        let wy = lanczos(y - f32::cast_from(sy), scale_y);
        let start = sy * width;
        for sx in start_x..end_x {
            let weight = wy * lanczos(x - f32::cast_from(sx), scale_x);
            let value = input[(start + sx) * 3 + channel];
            // Scale HDR extremes before accumulation so signed lobes remain finite.
            sum += weight * (value * (1.0_f32 / 4096.0_f32));
            norm += weight;
            lo = lo.min(value);
            hi = hi.max(value);
        }
    }
    if norm > 0.000_01_f32 {
        ((sum / norm) * 4096.0).clamp(lo, hi)
    } else {
        interpolate(input, x, y, width, height, channel)
    }
}
