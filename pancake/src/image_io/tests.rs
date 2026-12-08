//! Native raster admission without allocating a complete frame.

use super::checked_pixel_count;

/// Full-frame and medium-format capture dimensions fit the native pipeline.
///
/// # Errors
/// Returns an incorrect geometry limit.
#[test]
fn native_admission_accepts_61_and_102_megapixel_captures() -> Result<(), String> {
    for (width, height) in [(9_504_usize, 6_336_usize), (11_648, 8_736)] {
        if checked_pixel_count(width, height)? != width.saturating_mul(height) {
            return Err("Native admission changed the capture geometry.".into());
        }
    }
    if checked_pixel_count(11_000, 10_001).is_ok()
        || checked_pixel_count(32_769, 1).is_ok()
        || checked_pixel_count(0, 8_736).is_ok()
    {
        return Err("Native admission accepted geometry beyond its checked limits.".into());
    }
    Ok(())
}
