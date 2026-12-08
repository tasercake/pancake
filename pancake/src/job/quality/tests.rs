//! Geometric support for quality evidence before rendering an aligned bracket.

use crate::preview::AlignmentSample;
use crate::registration::{Resampling, Sampling, Transform};

use super::{Bounds, Method, Quality, RgbImage};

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
    let sample = AlignmentSample {
        canvas: [size; 2],
        source: [size; 2],
        transform: map.linear_rows(),
        projective_transform: map.perspective_rows(),
    };
    let serialized = serde_json::to_vec(&sample).map_err(|error| error.to_string())?;
    let restored: AlignmentSample =
        serde_json::from_slice(&serialized).map_err(|error| error.to_string())?;
    let [before, after] = restored.render(&image)?;
    if before.pixels == after.pixels {
        return Err("The preview request lost its perspective coefficients.".into());
    }
    Ok(())
}
