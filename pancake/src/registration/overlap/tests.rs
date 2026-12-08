//! Independent overlap expectations for asymmetric and slanted footprints.

use super::{Affine, Bounds, overlap_crop};

/// Keep the valid half-width of a translated source and reject disjoint coverage.
/// # Errors
/// Returns an invalid or unexpected rectangle.
#[test]
fn one_sided_overlap_preserves_all_shared_columns() -> Result<(), String> {
    let size = [128, 128];
    let canvas = Bounds::new(0, 0, 128, 128)?;
    let shifted = Affine::from_matrix([[1.0, 0.0, 64.0], [0.0, 1.0, 0.0]])?;
    let disjoint = Affine::from_matrix([[1.0, 0.0, -128.0], [0.0, 1.0, 0.0]])?;
    if overlap_crop(
        canvas,
        [(Affine::IDENTITY, size), (shifted, size)].into_iter(),
    )? != Some(Bounds::new(0, 0, 64, 128)?)
        || overlap_crop(canvas, [(disjoint, size)].into_iter())?.is_some()
    {
        return Err("one-sided geometry did not retain precisely the shared pixels".into());
    }
    Ok(())
}

/// Find the biggest rectangle under a diagonal boundary.
/// # Errors
/// Returns an invalid or unexpected rectangle.
#[test]
fn sheared_overlap_keeps_a_maximum_rectangle() -> Result<(), String> {
    let canvas = Bounds::new(0, 0, 10, 10)?;
    let shear = Affine::from_matrix([[1.0, 1.0, 0.0], [0.0, 1.0, 0.0]])?;
    let crop = overlap_crop(canvas, [(shear, [10, 10])].into_iter())?;
    // With x + y at most 9, the largest rectangle has sides 6 and 5.
    if crop != Some(Bounds::new(0, 0, 6, 5)?) {
        return Err(format!(
            "unexpected crop under the diagonal boundary: {crop:?}"
        ));
    }
    Ok(())
}
