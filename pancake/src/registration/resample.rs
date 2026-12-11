//! Support-aware reconstruction and low-pass filtering of registered RGB.

use cubecl::prelude::*;
use serde::{Deserialize, Serialize};

use super::{Affine, Transform};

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

impl Resampling {
    /// Omit the historical rule when writing a backwards-compatible record.
    #[must_use]
    pub const fn is_bilinear(&self) -> bool {
        matches!(self, Self::Bilinear)
    }
}

/// The exact geometry and reconstruction rule of a registered source.
#[derive(Clone, Copy, Debug)]
pub struct Sampling {
    /// Full-canvas mapping to the upright original.
    pub transform: Transform,
    /// The interpolation and low-pass rule recorded with the result.
    pub filter: Resampling,
}

impl From<Affine> for Sampling {
    fn from(map: Affine) -> Self {
        (map.into(), Resampling::Bilinear).into()
    }
}

impl From<Transform> for Sampling {
    fn from(map: Transform) -> Self {
        (map, Resampling::Bilinear).into()
    }
}

impl From<(Transform, Resampling)> for Sampling {
    fn from((transform, filter): (Transform, Resampling)) -> Self {
        Self { transform, filter }
    }
}

/// A cubic Hermite interval with centered slopes and one-sided boundary slopes.
///
/// Limit the result to the two measured interval endpoints. Thin highlights
/// can retain their range without introducing halos or clipped shadow colors.
#[cube]
fn cubic(
    left: f32,
    first: f32,
    second: f32,
    right: f32,
    fraction: f32,
    start: bool,
    end: bool,
) -> f32 {
    let magnitude = left
        .abs()
        .max(first.abs())
        .max(second.abs())
        .max(right.abs());
    let scale = if magnitude > 1e30_f32 {
        magnitude
    } else {
        1.0_f32
    };
    let upper = first / scale;
    let lower = second / scale;
    let delta = lower - upper;
    let first_slope = if start {
        delta
    } else {
        0.5 * (lower - left / scale)
    };
    let second_slope = if end {
        delta
    } else {
        0.5 * (right / scale - upper)
    };
    let twice_delta = 2.0 * delta;
    let triple_delta = 3.0 * delta;
    let twice_slope = 2.0 * first_slope;
    let bending = triple_delta - twice_slope - second_slope;
    let rate = first_slope + second_slope - twice_delta;
    let correction = fraction * rate;
    let curvature = fraction * (bending + correction);
    let displacement = fraction * (first_slope + curvature);
    (upper + displacement).clamp(upper.min(lower), upper.max(lower)) * scale
}

/// Sample four measured centers in one row, with no extrapolated boundary taps.
#[cube(expand_only)]
fn row(
    input: &Tensor<f32>,
    x: f32,
    y: usize,
    width: usize,
    layout: (usize, usize),
    channel: usize,
) -> f32 {
    let (pitch, base) = layout;
    let column = usize::cast_from(x);
    let t = x - f32::cast_from(column);
    let end = width - 1;
    let start = base + y * pitch;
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
    layout: (usize, usize),
    channel: usize,
) -> f32 {
    let scan = usize::cast_from(y);
    let t = y - f32::cast_from(scan);
    let end = height - 1;
    let a = row(input, x, scan, width, layout, channel);
    if t == 0.0_f32 {
        a
    } else {
        let b = row(input, x, scan + 1, width, layout, channel);
        let left = row(input, x, scan.saturating_sub(1), width, layout, channel);
        let right = row(input, x, (scan + 2).min(end), width, layout, channel);
        cubic(left, a, b, right, t, scan == 0, scan + 1 == end)
    }
}

/// Three-lobe windowed sinc, evaluated at the source spacing per output pixel.
#[cube]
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

/// Match the device cutoff for an affine or perspective map at one point.
#[expect(
    clippy::many_single_char_names,
    reason = "the quotient rule uses conventional homogeneous and Jacobian coefficients"
)]
pub(super) fn filter_scales(map: Transform, [x, y]: [f32; 2], [u, v]: [f32; 2]) -> [f32; 2] {
    let [[a, b, _], [c, d, _], [p, q, z]] = map.rows();
    let w = p.mul_add(x, q.mul_add(y, z));
    let [a, b, c, d] = [
        (-u).mul_add(p, a) / w,
        (-u).mul_add(q, b) / w,
        (-v).mul_add(p, c) / w,
        (-v).mul_add(q, d) / w,
    ];
    let cross = a.mul_add(c, b * d).abs();
    [
        a.mul_add(a, b.mul_add(b, cross)).sqrt().max(1.0),
        c.mul_add(c, d.mul_add(d, cross)).sqrt().max(1.0),
    ]
}

/// Sample an aligned RGB donor without uploading or materializing its raster.
/// # Errors
/// Returns a failed read from valid source coordinates.
#[expect(
    clippy::redundant_pub_crate,
    reason = "the registration job shares this item without exposing it as a public API"
)]
pub(crate) fn sample_cubic(
    map: Transform,
    point: [f32; 2],
    [width, height]: [usize; 2],
    mut read: impl FnMut(usize, usize) -> Result<[f32; 3], String>,
) -> Result<Option<[f32; 3]>, String> {
    let Some([x, y]) = map.point(point[0], point[1]) else {
        return Ok(None);
    };
    let (Some(col), Some(row)) = (interval(x, width), interval(y, height)) else {
        return Ok(None);
    };
    let scales = filter_scales(map, point, [x, y]);
    if scales[0] > 1.001 || scales[1] > 1.001 {
        return smooth_color(&mut read, [x, y], [width, height], scales).map(Some);
    }
    let mut stripe = |index| col.sample(|column| read(column, index));
    row.sample(&mut stripe).map(Some)
}

/// An interpolation interval with an optional extra measured tap at each end.
struct Interval {
    /// Lower and upper center and their neighbors.
    taps: [usize; 4],
    /// Fractional location inside the center interval.
    fraction: f32,
}

impl Interval {
    /// Preserve exact center samples and use measured one-sided edge slopes.
    /// # Errors
    /// Returns a source read error.
    fn sample(
        &self,
        mut read: impl FnMut(usize) -> Result<[f32; 3], String>,
    ) -> Result<[f32; 3], String> {
        let [before, a, b, after] = self.taps;
        let first = read(a)?;
        if self.fraction == 0.0 {
            return Ok(first);
        }
        let second = read(b)?;
        let left = if a == before { first } else { read(before)? };
        let right = if after == b { second } else { read(after)? };
        let evaluate =
            |[l, x, y, r]: [f32; 4]| cubic(l, x, y, r, self.fraction, a == before, b == after);
        let [lr, lg, lb] = left;
        let [ar, ag, ab] = first;
        let [br, bg, bb] = second;
        let [rr, rg, rb] = right;
        Ok([
            evaluate([lr, ar, br, rr]),
            evaluate([lg, ag, bg, rg]),
            evaluate([lb, ab, bb, rb]),
        ])
    }
}

/// Establish the same center domain as the registration footprint.
fn interval(coordinate: f32, length: usize) -> Option<Interval> {
    use num_traits::ToPrimitive as _;
    let last = length.checked_sub(1)?;
    if !(0.0..=f32::from(u16::try_from(last).ok()?)).contains(&coordinate) {
        return None;
    }
    let a = coordinate.to_usize()?;
    Some(Interval {
        taps: [
            a.saturating_sub(1),
            a,
            a.saturating_add(1).min(last),
            a.saturating_add(2).min(last),
        ],
        fraction: coordinate.fract(),
    })
}

/// Apply the same scale-adaptive, support-normalized low-pass to a backed RGB source.
/// # Errors
/// Returns invalid geometry or a source storage error.
fn smooth_color(
    read: &mut impl FnMut(usize, usize) -> Result<[f32; 3], String>,
    [x, y]: [f32; 2],
    size: [usize; 2],
    [scale_x, scale_y]: [f32; 2],
) -> Result<[f32; 3], String> {
    use num_traits::ToPrimitive as _;
    let range = |center: f32, scale: f32, length: usize| -> Result<std::ops::Range<u16>, String> {
        let limit = u16::try_from(length).map_err(|error| error.to_string())?;
        let extent = f32::from(limit);
        let radius = 3.0 * scale;
        let low = (center - radius)
            .ceil()
            .clamp(0.0, extent)
            .to_u16()
            .ok_or("Unusable filter extent.")?;
        let high = ((center + radius).floor() + 1.0)
            .clamp(0.0, extent)
            .to_u16()
            .ok_or("Unusable filter extent.")?;
        Ok(low..high)
    };
    let columns = range(x, scale_x, size[0])?;
    let rows = range(y, scale_y, size[1])?;
    let center = read(
        x.to_usize().ok_or("Unusable source x.")?,
        y.to_usize().ok_or("Unusable source y.")?,
    )?;
    let mut bounds = center.map(|value| (value, value, 0.0_f64));
    let mut total = 0.0_f64;
    for row in rows {
        let wy = lanczos(y - f32::from(row), scale_y);
        for column in columns.clone() {
            let weight = f64::from(wy * lanczos(x - f32::from(column), scale_x));
            let rgb = read(usize::from(column), usize::from(row))?;
            for ((min, max, sum), value) in bounds.iter_mut().zip(rgb) {
                *min = min.min(value);
                *max = max.max(value);
                *sum = weight.mul_add(f64::from(value), *sum);
            }
            total += weight;
        }
    }
    Ok(if total > 0.000_01 {
        bounds.map(|(min, max, sum)| bounded_sample(sum / total, min, max))
    } else {
        center
    })
}

/// Narrow smoother output inside the measured sample range.
#[expect(
    clippy::as_conversions,
    reason = "the reconstruction is limited to f32 inputs"
)]
#[expect(
    clippy::cast_possible_truncation,
    reason = "stored donor RGB uses f32 precision"
)]
fn bounded_sample(value: f64, min: f32, max: f32) -> f32 {
    value.clamp(f64::from(min), f64::from(max)) as f32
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

/// Cache the horizontal weights for the common bounded resampling footprint.
const CACHED_WARP_TAPS: usize = 16;

/// Low-pass each reduced axis and normalize only over observed source samples.
#[cube(expand_only)]
pub(super) fn low_pass(
    input: &Tensor<f32>,
    x: f32,
    y: f32,
    width: usize,
    height: usize,
    layout: (usize, usize),
    channel: usize,
    scale_x: f32,
    scale_y: f32,
) -> f32 {
    let (pitch, base) = layout;
    let (start_y, end_y) = taps(y, scale_y, height);
    let (start_x, end_x) = taps(x, scale_x, width);
    let reuse_horizontal = end_x - start_x <= CACHED_WARP_TAPS;
    let mut horizontal = Array::<f32>::new(CACHED_WARP_TAPS);
    if reuse_horizontal {
        for sx in start_x..end_x {
            horizontal[sx - start_x] = lanczos(x - f32::cast_from(sx), scale_x);
        }
    }
    let mut sum = 0.0_f32;
    let mut norm = 0.0_f32;
    let center = (base + usize::cast_from(y) * pitch + usize::cast_from(x)) * 3 + channel;
    let mut lo = input[center];
    let mut hi = lo;
    for sy in start_y..end_y {
        let wy = lanczos(y - f32::cast_from(sy), scale_y);
        let start = base + sy * pitch;
        for sx in start_x..end_x {
            let wx = if reuse_horizontal {
                horizontal[sx - start_x]
            } else {
                lanczos(x - f32::cast_from(sx), scale_x)
            };
            let weight = wy * wx;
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
        interpolate(input, x, y, width, height, (pitch, base), channel)
    }
}
