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

/// RGB8 conversion preserves every integer level in the floating-point working raster.
/// # Errors
/// Returns an invalid fixture or an incorrect transferred sample.
#[test]
fn camera_rgb8_preserves_every_code() -> Result<(), String> {
    let samples = (0..=u8::MAX)
        .flat_map(|value| [value, u8::MAX.saturating_sub(value), value])
        .collect::<Vec<_>>();
    let fixture =
        image::RgbImage::from_raw(256, 1, samples.clone()).ok_or("Invalid RGB8 fixture.")?;
    let decoded = super::raster_to_rgb(
        image::DynamicImage::ImageRgb8(fixture),
        Some(image::ImageFormat::Jpeg),
        None,
    )?;
    let expected = samples
        .into_iter()
        .map(|value| (f32::from(value) / 255.0).to_bits());
    if decoded.sample_encoding() != super::SampleEncoding::U8
        || decoded
            .samples()
            .iter()
            .copied()
            .map(f32::to_bits)
            .ne(expected)
    {
        return Err("A camera RGB8 code changed in the working raster.".into());
    }
    Ok(())
}

/// A prepared camera original has the same samples, dimensions and encoding as a normal decode.
/// # Errors
/// Returns an invalid fixture, failed decode or changed working samples.
#[test]
fn camera_transfer_preserves_jpeg_raster() -> Result<(), String> {
    let mut encoded = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut encoded)
        .encode(
            &[0, 125, 255, 120, 63, 31, 7, 255, 242, 255, 235, 43],
            2,
            2,
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|error| error.to_string())?;
    let actual = super::decode_camera_codes("camera.jpg", encoded.clone())?
        .ok_or("JPEG was not prepared for transfer.")?
        .into_image()?;
    let expected = super::decode_bytes("camera.jpg", encoded)?;
    let actual_size = [actual.width(), actual.height()];
    let expected_size = [expected.width(), expected.height()];
    if actual_size != expected_size
        || actual.sample_encoding() != expected.sample_encoding()
        || actual.icc_profile() != expected.icc_profile()
        || actual
            .samples()
            .iter()
            .map(|value| value.to_bits())
            .ne(expected.samples().iter().map(|value| value.to_bits()))
    {
        return Err("The prepared JPEG changed its working raster.".into());
    }
    Ok(())
}
