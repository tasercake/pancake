//! Independent overlap expectations for asymmetric and slanted footprints.

use super::{Affine, Bounds, Coverage, overlap_crop};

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

/// Compare odd-width packed rows and a disjoint union against analytic coverage.
/// # Errors
/// Returns a geometry error or a mismatch in a reference center.
#[test]
fn packed_coverage_keeps_disjoint_spans_in_a_crop() -> Result<(), String> {
    let canvas = Bounds::new(11, 5, 37, 7)?;
    let slanted = Affine::from_matrix([[1.0, 0.25, -14.0], [0.0, 1.0, -5.0]])?;
    let right = Affine::from_matrix([[1.0, 0.0, -43.0], [0.0, 1.0, -5.0]])?;
    let sources = [(slanted, [17, 7]), (right, [6, 7])];
    let coverage = Coverage::union(canvas, sources)?;
    let mut count = 0_usize;
    for (row, y) in (5_i32..12_i32).enumerate() {
        for (column, x) in (11_i32..48_i32).enumerate() {
            let slanted = x.saturating_mul(4).saturating_add(y).saturating_sub(56);
            let expected = (0_i32..=64_i32).contains(&slanted) || (43_i32..=48_i32).contains(&x);
            let pixel = row.saturating_mul(37).saturating_add(column);
            if coverage.contains(pixel) != expected {
                return Err(format!("Unexpected support at canvas center ({x}, {y})."));
            }
            count = count.saturating_add(usize::from(expected));
        }
    }
    if coverage.partial_count() != Some(count) || coverage.contains(259) {
        return Err("Packed coverage counted storage padding or lost a row.".into());
    }
    Ok(())
}
