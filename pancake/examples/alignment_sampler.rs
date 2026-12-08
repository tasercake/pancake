//! Measure bounded alignment sampling on 45 MP and 61 MP rasters.

use std::io::Write as _;
use std::time::Instant;

use pancake::registration::{Affine, Bounds, Frame, warp};

/// Render one analytic scene at the specified size and verify tile joins.
/// # Errors
/// Returns invalid input, a warp failure, or unexpected samples.
fn main() -> Result<(), String> {
    let [width, height] = match std::env::args().nth(1).as_deref() {
        Some("45") => [7_500_u16, 6_000_u16],
        Some("61") => [9_000_u16, 6_800_u16],
        _ => return Err("Pass 45 or 61 to select the fixture size.".into()),
    };
    let dimensions = [usize::from(width), usize::from(height)];
    let [columns, rows] = dimensions;
    let mut samples = Vec::new();
    samples
        .try_reserve_exact(columns.saturating_mul(rows).saturating_mul(3))
        .map_err(|error| error.to_string())?;
    for row in 0..height {
        for column in 0..width {
            samples.extend([
                f32::from(column % 251_u16) / 256.0,
                f32::from(row % 241_u16) / 256.0,
                3.25,
            ]);
        }
    }
    let source = Frame::new(columns, rows, &samples)?;
    let canvas = Bounds::new(0, 0, columns, rows)?;
    let device = cubecl::Device::cpu().map_err(|error| error.to_string())?;
    let map = Affine::from_matrix([[1.0, 0.0, 0.5], [0.0, 1.0, 0.0]])?;
    let start = Instant::now();
    let output = warp(&device, source, map, canvas, 1_650_000_000)?;
    let elapsed = start.elapsed();
    let (pixels, tail) = output.as_chunks::<3>();
    if !tail.is_empty() || pixels.len() != columns.saturating_mul(rows) {
        return Err("The large-raster warp returned the wrong sample count.".into());
    }
    for (x, y) in [
        (16_u16, 8_u16),
        (767, 95),
        (768, 96),
        (1_536, 192),
        (5_073, 4_017),
    ] {
        let offset = usize::from(y)
            .saturating_mul(columns)
            .saturating_add(usize::from(x));
        let expected = [
            (f32::from(x % 251_u16) + 0.5) / 256.0,
            f32::from(y % 241_u16) / 256.0,
            3.25,
        ];
        if pixels.get(offset) != Some(&expected) {
            return Err(format!("Unexpected sample at tile boundary {x}, {y}."));
        }
    }
    if pixels.last() != Some(&[0.0; 3]) {
        return Err("The uncovered edge invented an original sample.".into());
    }
    writeln!(
        std::io::stdout().lock(),
        "{width} × {height} pixels, {} samples, {:.3} s with checked tile boundaries",
        output.len(),
        elapsed.as_secs_f64()
    )
    .map_err(|error| error.to_string())
}
