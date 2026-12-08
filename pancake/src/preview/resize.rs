//! Row-oriented triangle filtering for viewport rasters.

#[cfg(not(target_family = "wasm"))]
use rayon::prelude::*;
#[cfg(not(target_family = "wasm"))]
use std::sync::LazyLock;

use moxcms::TransformF32Executor;

use super::Raster;

/// Bound interactive filtering so it has CPU available to paint the result.
#[cfg(not(target_family = "wasm"))]
static PREVIEW_POOL: LazyLock<Result<rayon::ThreadPool, String>> = LazyLock::new(|| {
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    rayon::ThreadPoolBuilder::new()
        .num_threads(threads.min(4))
        .build()
        .map_err(|error| error.to_string())
});

/// One output coordinate's contiguous source pixels and normalized weights.
struct Kernel {
    /// Inclusive starting coordinate in the source.
    start: usize,
    /// One triangle weight per source coordinate.
    weights: Vec<f32>,
}

impl Kernel {
    /// Prepare aligned triangle filters for pixel centers along one downsampled axis.
    /// # Errors
    /// Returns an image dimension or filter allocation error.
    #[expect(
        clippy::as_conversions,
        reason = "Filter bounds are clamped to the source axis"
    )]
    #[expect(
        clippy::cast_possible_truncation,
        reason = "Filter bounds are rounded to integer coordinates"
    )]
    #[expect(
        clippy::cast_sign_loss,
        reason = "Filter bounds are clamped to nonnegative coordinates"
    )]
    #[expect(
        clippy::suboptimal_flops,
        reason = "Match the reference triangle filter's unfused pixel center calculation"
    )]
    fn axis(source: usize, target: usize) -> Result<Vec<Self>, String> {
        let source_length = coordinate(source)?;
        let ratio = source_length / coordinate(target)?;
        let mut kernels = Vec::new();
        kernels
            .try_reserve_exact(target)
            .map_err(|error| error.to_string())?;
        for output in 0..target {
            let center = (coordinate(output)? + 0.5) * ratio - 0.5;
            let start = (center - ratio).ceil().max(0.0) as usize;
            let end = (center + ratio).floor().max(0.0) as usize;
            let end = end.saturating_add(1).min(source);
            let mut weights = Vec::new();
            weights
                .try_reserve_exact(end.saturating_sub(start))
                .map_err(|error| error.to_string())?;
            for input in start..end {
                weights.push((1.0 - ((coordinate(input)? - center) / ratio).abs()).max(0.0));
            }
            let total: f32 = weights.iter().sum();
            for weight in &mut weights {
                *weight /= total;
            }
            kernels.push(Self { start, weights });
        }
        Ok(kernels)
    }
}

/// Native source axes are bounded to the exact integer range of this conversion.
/// # Errors
/// Returns a dimension that exceeds the supported source bounds.
fn coordinate(value: usize) -> Result<f32, String> {
    u16::try_from(value)
        .map(f32::from)
        .map_err(|error| error.to_string())
}

/// Allocate only the output and one reusable vertically filtered row per worker.
///
/// Running both passes per output row keeps the intermediates in contiguous
/// memory and avoids a full floating-point image between the filter and RGBA.
/// # Errors
/// Returns an invalid source shape or allocation error.
pub(super) fn sample<T: Copy + Into<f32> + Sync>(
    source: &[[T; 3]],
    [width, height]: [usize; 2],
    size: [usize; 2],
    code_scale: f32,
    display: Option<&TransformF32Executor>,
) -> Result<Raster, String> {
    let [columns, rows] = size;
    let horizontal = Kernel::axis(width, columns)?;
    let vertical = Kernel::axis(height, rows)?;
    let count = columns.checked_mul(rows).ok_or("Preview is too large.")?;
    let mut pixels = buffer(count, [0_u8; 4])?;
    let render = |scratch: &mut [[f32; 3]], output: &mut [[u8; 4]], y: &Kernel| {
        filter_row(source, scratch, y)?;
        for (pixel, x) in output.iter_mut().zip(&horizontal) {
            let sample = sample_pixel(scratch, x)?;
            let [red, green, blue] = crate::color::display_sample(display, sample)?;
            *pixel = [
                display_byte(red, code_scale)?,
                display_byte(green, code_scale)?,
                display_byte(blue, code_scale)?,
                255,
            ];
        }
        Ok::<(), String>(())
    };
    #[cfg(not(target_family = "wasm"))]
    if count >= 65_536
        && let Ok(pool) = PREVIEW_POOL.as_ref()
    {
        pool.install(|| {
            pixels
                .par_chunks_mut(columns)
                .zip(vertical.par_iter())
                .with_min_len(32)
                .try_for_each_init(
                    || buffer(width, [0.0_f32; 3]),
                    |scratch, (output, y)| {
                        render(scratch.as_mut().map_err(|error| error.clone())?, output, y)
                    },
                )
        })?;
        return Ok(Raster { size, pixels });
    }
    let mut scratch = buffer(width, [0.0_f32; 3])?;
    for (output, y) in pixels.chunks_exact_mut(columns).zip(&vertical) {
        render(&mut scratch, output, y)?;
    }
    Ok(Raster { size, pixels })
}

/// Accumulate aligned vertical weights over contiguous RGB samples.
/// # Errors
/// Returns an incomplete source row.
#[expect(
    clippy::suboptimal_flops,
    reason = "Separate SIMD-friendly operations avoid a scalar software FMA per sample"
)]
fn filter_row<T: Copy + Into<f32>>(
    source: &[[T; 3]],
    scratch: &mut [[f32; 3]],
    kernel: &Kernel,
) -> Result<(), String> {
    let width = scratch.len();
    scratch.fill([0.0; 3]);
    let start = kernel.start.saturating_mul(width);
    let end = start.saturating_add(kernel.weights.len().saturating_mul(width));
    let rows = source
        .get(start..end)
        .ok_or("Invalid vertical preview samples.")?;
    for (&weight, row) in kernel.weights.iter().zip(rows.chunks_exact(width)) {
        for (total, &sample) in scratch
            .as_flattened_mut()
            .iter_mut()
            .zip(row.as_flattened())
        {
            *total += sample.into() * weight;
        }
    }
    Ok(())
}

/// Complete the horizontal pass in the source encoding.
/// # Errors
/// Returns invalid filter bounds or a nonfinite display sample.
#[expect(
    clippy::suboptimal_flops,
    reason = "Preserve the reference triangle sums without scalar software FMA calls"
)]
fn sample_pixel(scratch: &[[f32; 3]], kernel: &Kernel) -> Result<[f32; 3], String> {
    let end = kernel.start.saturating_add(kernel.weights.len());
    let samples = scratch
        .get(kernel.start..end)
        .ok_or("Invalid horizontal preview samples.")?;
    let (mut r, mut g, mut b) = (0.0_f32, 0.0_f32, 0.0_f32);
    for (&[red, green, blue], &weight) in samples.iter().zip(&kernel.weights) {
        r += red * weight;
        g += green * weight;
        b += blue * weight;
    }
    Ok([r, g, b])
}

/// Convert filtered code values directly to bytes with one display rounding.
/// # Errors
/// Returns an invalid display sample.
#[expect(
    clippy::as_conversions,
    reason = "Only rounded byte values are converted"
)]
#[expect(
    clippy::cast_possible_truncation,
    reason = "Adding half before truncation rounds to the nearest byte"
)]
#[expect(
    clippy::cast_sign_loss,
    reason = "The result is clamped to a nonnegative value"
)]
#[expect(
    clippy::suboptimal_flops,
    reason = "Keep preview rounding portable without a software FMA per display channel"
)]
fn display_byte(sample: f32, scale: f32) -> Result<u8, String> {
    let code = (sample * scale + 0.5).clamp(0.0, 255.0);
    if !code.is_finite() {
        return Err("Preview received a nonfinite color component.".into());
    }
    Ok(code as u8)
}

/// Allocate a checked, initialized display buffer.
/// # Errors
/// Returns an allocation error.
fn buffer<T: Clone>(len: usize, fill: T) -> Result<Vec<T>, String> {
    let mut buffer = Vec::new();
    buffer
        .try_reserve_exact(len)
        .map_err(|error| error.to_string())?;
    buffer.resize(len, fill);
    Ok(buffer)
}
