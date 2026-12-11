//! Geometric support for quality evidence before rendering an aligned bracket.

use crate::registration::{Affine, Coverage, Resampling, Sampling, Transform};

use super::{Bounds, Method, Quality, RgbImage};

/// Sparse warp measurements preserve the entire report under cropped coverage.
/// # Errors
/// Returns invalid fixture geometry, a missing point, or an advisory mismatch.
#[test]
fn sparse_warp_preserves_advisory_measurements() -> Result<(), String> {
    let extent = [201, 165];
    let [width, height] = extent;
    let canvas = Bounds::new(0, 0, width, height)?;
    let map = Affine::from_matrix([[1.0, 0.0, 10.0], [0.0, 1.0, -16.0]])?;
    let coverage = Coverage::union(canvas, [(map, extent)])?;
    let mut full = Quality::new(canvas, 3, Method::Parfait);
    let mut sparse = Quality::new(canvas, 3, Method::Parfait);
    let points = sparse.readback_points().ok_or("Missing advisory points.")?;
    if points.is_empty() || points.len() >= width.saturating_mul(height) {
        return Err("The advisory sample set did not reduce the full image.".into());
    }
    for frame in 0..3_usize {
        let scale = [0.25, 0.5, 0.75]
            .get(frame)
            .copied()
            .ok_or("Missing scale.")?;
        let pixels = (0..height)
            .flat_map(|y| {
                (0..width).map(move |x| {
                    if (x.saturating_add(y) % 3) == 0 {
                        [scale, 0.25, 0.5]
                    } else {
                        [0.0, scale, 0.75]
                    }
                })
            })
            .collect::<Vec<_>>();
        let mut sampled = Vec::new();
        for &point in &points {
            let position = usize::try_from(point).map_err(|error| error.to_string())?;
            sampled.extend(pixels.get(position).ok_or("Sample outside fixture.")?);
        }
        full.registered(frame, pixels.as_flattened(), &coverage, true);
        sparse.registered_samples(frame, &points, &sampled, &coverage, true);
    }
    if full.finish(canvas, None) != sparse.finish(canvas, None) {
        return Err("Sparse warp measurements changed the advisory report.".into());
    }
    Ok(())
}

/// A changing denominator moves the observed brightness to the true source locations.
/// # Errors
/// Returns invalid geometry, an unreadable fixture, or a missing projected observation.
#[test]
fn observes_the_projective_map_for_preflight() -> Result<(), String> {
    let size = 96_usize;
    let samples = (0..size)
        .flat_map(|_| 0_u16..96)
        .flat_map(|column| [f32::from(column) / 96.0; 3])
        .collect();
    let image = RgbImage::new(size, size, samples)?;
    let bounds = Bounds::new(0, 0, size, size)?;
    let identity = Sampling::from((Transform::IDENTITY, Resampling::Cubic));
    let map = Transform::projective([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.009, 0.0, 1.0]])?;
    let projected = Sampling::from((map, Resampling::Cubic));
    let mut checked = Quality::new(bounds, 2, Method::Parfait);
    checked.preflight(0, Some((&image, identity)), true);
    checked.preflight(1, Some((&image, projected)), true);
    let report = checked.finish(bounds, None);
    let [before, after] = report.frames.as_slice() else {
        return Err("Expected evidence for both source maps.".into());
    };
    let before = before
        .brightness
        .ok_or("The original has no measured brightness.")?;
    let after = after
        .brightness
        .ok_or("The projected source has no measured brightness.")?;
    if before - after < 0.10 {
        return Err(format!(
            "Expected the perspective denominator to change the sampled ramp. Before {before}, after {after}."
        ));
    }
    Ok(())
}
