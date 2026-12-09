//! Application image input contracts with real temporary source files.

use std::error::Error;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;

use image::codecs::png::PngEncoder;
use image::{DynamicImage, ExtendedColorType, GrayImage, ImageBuffer, ImageEncoder, ImageFormat};

use pancake::config::BitDepth;
use pancake::image_io::{
    ExportFormat, RgbImage, SampleEncoding, decode, decode_bytes, encode_bytes,
};

/// Test results include recoverable fixture construction and application errors.
type TestResult = Result<(), Box<dyn Error>>;

/// An oversized IHDR with a correct CRC and no compressed data.
const OVERSIZED_PNG: [u8; 33] = [
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 1, 0, 0, 0, 1, 0, 0, 8, 2, 0,
    0, 0, 0xe3, 0xe6, 0xa7, 0xb4,
];

/// A 16384×8192 RGB8 PNG envelope with correct CRCs and one compressed pixel.
const EXCESS_AREA_PNG: [u8; 69] = [
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x40, 0x00, 0x00, 0x00, 0x20, 0x00, 0x08, 0x02, 0x00, 0x00, 0x00, 0xad, 0x1c, 0xcb,
    0x36, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x60, 0x60, 0x60, 0x00,
    0x00, 0x00, 0x04, 0x00, 0x01, 0xf6, 0x17, 0x38, 0x55, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e,
    0x44, 0xae, 0x42, 0x60, 0x82,
];

/// Little-endian RGB16 tiles with horizontal predictor, DEFLATE and a known ICC profile.
const TILED_RGB16: &[u8] = include_bytes!("data/tiled-rgb16-zip.tif");

/// Independently encoded RGB16 tiles using the historical DEFLATE compression tag.
const TILED_RGB16_OLD_DEFLATE: &[u8] = include_bytes!("data/tiled-rgb16-old-deflate.tif");

/// The same encoded sample codes with big-endian storage and EXIF orientation 6.
const TILED_RGB16_ROTATED: &[u8] = include_bytes!("data/tiled-rgb16-zip-rotated.tif");

/// A profiled DEFLATE frame large enough for the production row-worker route.
const TILED_RGB16_WORKER_BANDS: &[u8] = include_bytes!("data/tiled-rgb16-worker-bands.tif");

/// Check actual test behavior without panicking in a fallible test.
///
/// # Errors
///
/// Returns the specific contract failure when the condition is false.
fn require(condition: bool, diagnostic: &str) -> TestResult {
    if condition {
        Ok(())
    } else {
        Err(io::Error::other(diagnostic.to_owned()).into())
    }
}

/// Display decoding respects JPEG orientation, physical dimensions, and original code values.
/// # Errors
/// Returns a file, codec, raster geometry, or sample mismatch.
#[cfg(not(target_family = "wasm"))]
#[test]
fn file_preview_matches_the_oriented_jpeg() -> TestResult {
    use image::codecs::jpeg::JpegEncoder;
    use pancake::preview::{Quality, Raster};

    let directory = tempfile::tempdir()?;
    let path = directory.path().join("oriented.JPG");
    let mut encoder = JpegEncoder::new_with_quality(File::create(&path)?, 94);
    encoder.set_exif_metadata(vec![
        0x49, 0x49, 42, 0, 8, 0, 0, 0, 1, 0, 0x12, 1, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0,
    ])?;
    let raw = (0_u8..=255).cycle().take(53 * 73 * 3).collect::<Vec<_>>();
    encoder.write_image(&raw, 53, 73, ExtendedColorType::Rgb8)?;
    let image = decode(&path)?;
    for extent in [[33, 24], [1200, 1000]] {
        let (display, axes) = Raster::source(&path, extent)?;
        let reference = Raster::sample(&image, Quality::Viewport(extent))?;
        if axes != [73, 53]
            || display.size != reference.size
            || display
                .pixels
                .iter()
                .zip(&reference.pixels)
                .any(|(actual, expected)| {
                    actual
                        .iter()
                        .zip(expected)
                        .any(|(&a, &b)| a.abs_diff(b) > 1)
                })
        {
            return Err(
                format!("JPEG viewer preview changed the oriented image at {extent:?}.").into(),
            );
        }
    }
    Ok(())
}

/// Byte-backed inputs preserve the same orientation, ICC and working samples as file inputs.
///
/// # Errors
///
/// Returns an I/O or pixel-contract failure.
#[test]
fn byte_backed_tiff_matches_file_and_round_trips_rgb16() -> TestResult {
    let directory = tempfile::tempdir()?;
    let name = "rotated.tif";
    let path = directory.path().join(name);
    fs::write(&path, TILED_RGB16_ROTATED)?;
    let file = decode(&path)?;
    let original = decode_bytes(name, TILED_RGB16_ROTATED.to_vec())?;
    let encoded = encode_bytes(&original, ExportFormat::Tiff, BitDepth::Sixteen, 95)?;
    let exported = decode_bytes("export.tif", encoded)?;
    for raster in [&original, &exported] {
        require(
            (raster.width(), raster.height()) == (259, 257),
            "byte I/O changed the oriented dimensions",
        )?;
        require(
            raster.sample_encoding() == SampleEncoding::U16,
            "lost RGB16 precision",
        )?;
        require(
            raster.icc_profile() == file.icc_profile(),
            "lost the source ICC profile",
        )?;
        require(
            raster
                .samples()
                .iter()
                .map(|value| value.to_bits())
                .eq(file.samples().iter().map(|value| value.to_bits())),
            "byte I/O changed working samples",
        )?;
    }
    require(
        decode_bytes("invalid.png", OVERSIZED_PNG.to_vec()).is_err(),
        "byte I/O accepted an oversized raster envelope",
    )
}

/// Check every normalized 16-bit sample, partial edge tile and unchanged ICC payload.
///
/// # Errors
///
/// Returns a file, image decoding or raster and metadata mismatch error.
#[test]
fn tiled_tiff_keeps_rgb16_edge_pixels_and_orientation() -> TestResult {
    let directory = tempfile::tempdir()?;
    let mut big_endian = TILED_RGB16_ROTATED.to_vec();
    // The Orientation entry contains an inline big-endian SHORT at byte 78.
    big_endian
        .get_mut(78..80)
        .ok_or_else(|| io::Error::other("fixture orientation is missing"))?
        .copy_from_slice(&1_u16.to_be_bytes());
    for (bytes, rotated, width, height) in [
        (TILED_RGB16, false, 257_usize, 259_usize),
        (TILED_RGB16_OLD_DEFLATE, false, 257, 259),
        (big_endian.as_slice(), false, 257, 259),
        (TILED_RGB16_ROTATED, true, 259, 257),
    ] {
        let path = directory.path().join("profiled-tiles.tif");
        fs::write(&path, bytes)?;
        let frame = decode(&path)?;
        require(
            (frame.width(), frame.height()) == (width, height),
            "TIFF bounds and orientation changed",
        )?;
        require(
            frame.icc_profile() == Some(include_bytes!("data/srgb.png.icc").as_slice()),
            "the source ICC profile changed",
        )?;
        require(
            frame.sample_encoding() == SampleEncoding::U16,
            "tiled RGB16 source precision changed",
        )?;
        let (pixels, remainder) = frame.samples().as_chunks::<3>();
        require(remainder.is_empty(), "decoded an incomplete RGB triple")?;
        for (output_index, pixel) in pixels.iter().enumerate() {
            let x = output_index
                .checked_rem(width)
                .ok_or_else(|| io::Error::other("missing TIFF fixture width"))?;
            let y = output_index
                .checked_div(width)
                .ok_or_else(|| io::Error::other("missing TIFF fixture width"))?;
            let source_row = if rotated {
                258_usize.checked_sub(x)
            } else {
                Some(y)
            };
            let source_column = if rotated { y } else { x };
            let code = source_row
                .and_then(|row| row.checked_mul(257))
                .and_then(|row_start| row_start.checked_add(source_column))
                .and_then(|source_index| source_index.checked_mul(3))
                .ok_or_else(|| io::Error::other("invalid TIFF fixture pixel location"))?;
            for (sample, delta) in pixel.iter().zip([0, 1, 2]) {
                let code = code
                    .checked_add(delta)
                    .and_then(|value| u16::try_from(value % 65_536).ok())
                    .ok_or_else(|| io::Error::other("invalid TIFF fixture code"))?;
                if sample.to_bits() != (f32::from(code) / 65_535.0).to_bits() {
                    return Err(io::Error::other(format!(
                        "pixel {output_index} channel {delta} changed source code {code}"
                    ))
                    .into());
                }
            }
        }
    }
    Ok(())
}

/// Segments claiming one byte or reaching past EOF must fail whole-frame decode.
///
/// # Errors
///
/// Returns a fixture mutation error or an error if a malformed tile was accepted.
#[test]
fn tiled_tiff_rejects_invalid_compressed_spans() -> TestResult {
    let directory = tempfile::tempdir()?;
    // Classic little-endian IFD with first TileOffset at 264 and TileByteCount at 364.
    for (field, bytes, name) in [
        (364..368, 0_u32.to_le_bytes(), "zero-count.tif"),
        (364..368, 1_u32.to_le_bytes(), "short-count.tif"),
        (264..268, u32::MAX.to_le_bytes(), "past-eof.tif"),
        (364..368, 65_536_u32.to_le_bytes(), "range-overflow.tif"),
    ] {
        let path = directory.path().join(name);
        let mut mutated = TILED_RGB16.to_vec();
        mutated
            .get_mut(field)
            .ok_or_else(|| io::Error::other("tile directory field is missing"))?
            .copy_from_slice(&bytes);
        fs::write(&path, mutated)?;
        let error = decode(&path).err().ok_or_else(|| {
            io::Error::other(format!("malformed {name} supplied a complete frame"))
        })?;
        require(error.contains(name) && error.contains("tile"), &error)?;
    }
    Ok(())
}

/// Whole-frame imports preserve RGB and ICC and report corruption in the last tile row.
///
/// # Errors
///
/// Returns file, ICC, sample precision, or accepted corruption errors.
#[test]
fn large_tiled_tiff_preserves_profile_and_reports_later_tile_failure() -> TestResult {
    let directory = tempfile::tempdir()?;
    let valid = directory.path().join("many-tile-rows.tif");
    fs::write(&valid, TILED_RGB16_WORKER_BANDS)?;
    let frame = decode(&valid)?;
    require(
        (frame.width(), frame.height(), frame.samples().len()) == (1025, 1027, 3_158_025),
        "tiled row output changed the RGB dimensions",
    )?;
    require(
        frame.sample_encoding() == SampleEncoding::U16,
        "tiled row output changed the source sample width",
    )?;
    require(
        frame.icc_profile() == Some(include_bytes!("data/srgb.png.icc").as_slice()),
        "tiled row output lost the original ICC profile",
    )?;
    for (index, value) in frame.samples().iter().enumerate() {
        let code = u16::try_from(index % 65_536)?;
        require(
            value.to_bits() == (f32::from(code) / 65_535.0).to_bits(),
            "tiled row output changed an encoded sample",
        )?;
    }

    let mut corrupt = TILED_RGB16_WORKER_BANDS.to_vec();
    // The final LONG in the TileByteCounts array describes tile 288.
    corrupt
        .get_mut(2560..2564)
        .ok_or_else(|| io::Error::other("missing the last TIFF tile count"))?
        .copy_from_slice(&1_u32.to_le_bytes());
    let path = directory.path().join("short-last-tile.tif");
    fs::write(&path, corrupt)?;
    let diagnostic = decode(&path)
        .err()
        .ok_or_else(|| io::Error::other("a short tile produced a complete frame"))?;
    require(
        diagnostic.contains("short-last-tile.tif") && diagnostic.contains("TIFF tile 288"),
        &diagnostic,
    )
}

/// Corrupt paths are individually diagnosed without returning a decoded frame.
///
/// # Errors
///
/// Returns construction, unexpected decode success, or diagnostic/immutability errors.
#[test]
fn malformed_file_diagnostics_identify_each_input() -> TestResult {
    let directory = tempfile::tempdir()?;
    for extension in ["png", "dng", "cr3", "npy", "unknown"] {
        let path = directory.path().join(format!("invalid‐frame.{extension}"));
        let content = b"not a valid encoded image\x00\xff";
        fs::write(&path, content)?;
        let error = decode(&path).err().ok_or_else(|| {
            io::Error::other(format!(
                "malformed {extension} was accepted as a valid frame"
            ))
        })?;
        require(
            error.contains(&*path.to_string_lossy()),
            &format!("missing source path: {error}"),
        )?;
        require(
            fs::read(path)? == content,
            "decoding must preserve the input",
        )?;
    }
    Ok(())
}

/// The pixel limit is applied to the dimensions before requiring a raster.
///
/// # Errors
///
/// Returns construction, unexpected decode success, or dimension diagnostic errors.
#[test]
fn oversized_png_is_rejected_before_pixels_are_read() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("oversized.png");
    fs::write(&path, OVERSIZED_PNG)?;
    let error = decode(&path)
        .err()
        .ok_or_else(|| io::Error::other("oversized frame was decoded"))?;
    require(
        error.contains("limit") && error.contains("oversized.png"),
        &format!("must reject oversized dimensions before decoding compressed data: {error}"),
    )
}

/// Reject the total pixel count of an image whose individual axes meet the limit.
///
/// # Errors
/// Returns filesystem errors or reports acceptance or a misleading decode diagnostic.
#[test]
fn png_pixel_budget_is_checked_before_incomplete_raster() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("too-many-pixels.png");
    fs::write(&path, EXCESS_AREA_PNG)?;
    let error = decode(&path)
        .err()
        .ok_or_else(|| io::Error::other("over-budget PNG was decoded"))?;
    require(
        error.contains("too-many-pixels.png")
            && error.contains("dimensions 16384×8192 exceed the image limit of 110000000 pixels"),
        &format!("expected a pixel-budget diagnostic before a raster error: {error}"),
    )
}

/// Shared frames validate RGB count, positive shape and finite samples.
///
/// # Errors
///
/// Returns an error if any boundary is incorrectly validated or alters sample bits.
#[test]
fn raster_constructor_validates_shape_and_samples() -> TestResult {
    let image = RgbImage::new(2, 1, vec![0.0_f32, 0.25, 0.5, 0.75, 1.0, 1.25])?;
    require((image.width(), image.height()) == (2, 1), "shape survives")?;
    require(
        image
            .samples()
            .iter()
            .map(|value| value.to_bits())
            .eq([0.0_f32, 0.25, 0.5, 0.75, 1.0, 1.25].map(f32::to_bits)),
        "sample bits survive",
    )?;
    require(
        RgbImage::new(0, 1, Vec::new()).is_err(),
        "zero width must fail",
    )?;
    require(
        RgbImage::new(1, 0, Vec::new()).is_err(),
        "zero height must fail",
    )?;
    require(
        RgbImage::new(usize::MAX, 2, Vec::new()).is_err(),
        "overflowing area must fail",
    )?;
    require(
        RgbImage::new(1, 1, vec![0.0_f32]).is_err(),
        "sample undercount must fail",
    )?;
    require(
        RgbImage::new(1, 1, vec![0.0_f32, 1.0, f32::NAN]).is_err(),
        "nonfinite samples must fail",
    )
}

/// Check normalized integer codes in RGB order without lossy reconversion.
///
/// # Errors
///
/// Returns an error for an altered sample count or normalized sample value.
fn require_codes(
    frame: &RgbImage,
    expected: impl IntoIterator<Item = u16>,
    maximum_code: f32,
) -> TestResult {
    let mut actual = frame.samples().iter().copied();
    for code in expected {
        let sample = actual
            .next()
            .ok_or_else(|| io::Error::other("decoded sample count is too short"))?;
        require(
            sample.mul_add(maximum_code, -f32::from(code)).abs() <= 0.01,
            &format!("working sample {sample} changed encoded value {code}"),
        )?;
    }
    require(actual.next().is_none(), "decoded sample count is too long")
}

/// Keep every RGB16 code and treat alpha as an unassociated, discarded channel.
///
/// # Errors
///
/// Returns an encoding, decoding or precision-preservation error.
#[test]
fn png_codec_keeps_low_bits_and_drops_alpha() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("焦点‐sixteen.png");
    let native = [1_u16, 257, 32769, 43, 65535, 555, 1234, 0];
    let source = ImageBuffer::from_raw(2, 1, native.to_vec())
        .ok_or_else(|| io::Error::other("bad RGBA16 fixture shape"))?;
    DynamicImage::ImageRgba16(source).save_with_format(&path, ImageFormat::Png)?;
    let frame = decode(&path)?;
    require(
        frame.sample_encoding() == SampleEncoding::U16,
        "source precision changed",
    )?;
    require(frame.icc_profile().is_none(), "source has no profile")?;
    require_codes(&frame, [1, 257, 32769, 65535, 555, 1234], 65535.0)
}

/// Apply each native EXIF geometry exactly once on an asymmetric six-pixel frame.
///
/// # Errors
///
/// Returns an encoding, decoding or orientation mismatch error.
#[test]
fn png_orientation_follows_each_exif_value() -> TestResult {
    let directory = tempfile::tempdir()?;
    let rasters: [(u8, usize, [u16; 6]); 8] = [
        (1, 2, [3, 17, 42, 64, 90, 251]),
        (2, 2, [17, 3, 64, 42, 251, 90]),
        (3, 2, [251, 90, 64, 42, 17, 3]),
        (4, 2, [90, 251, 42, 64, 3, 17]),
        (5, 3, [3, 42, 90, 17, 64, 251]),
        (6, 3, [90, 42, 3, 251, 64, 17]),
        (7, 3, [251, 64, 17, 90, 42, 3]),
        (8, 3, [17, 64, 251, 3, 42, 90]),
    ];
    for (orientation, width, raster) in rasters {
        let path = directory
            .path()
            .join(format!("orientation-{orientation}.png"));
        let mut encoder = PngEncoder::new(File::create(&path)?);
        encoder.set_exif_metadata(vec![
            0x49,
            0x49,
            42,
            0,
            8,
            0,
            0,
            0,
            1,
            0,
            0x12,
            0x01,
            3,
            0,
            1,
            0,
            0,
            0,
            orientation,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ])?;
        encoder.write_image(&[3, 17, 42, 64, 90, 251], 2, 3, ExtendedColorType::L8)?;
        let frame = decode(&path)?;
        require(
            (frame.width(), frame.height()) == (width, if width == 2 { 3 } else { 2 }),
            "wrong oriented dimensions",
        )?;
        require_codes(&frame, raster.into_iter().flat_map(|code| [code; 3]), 255.0)?;
    }
    Ok(())
}

/// Decode an ordinary BMP grayscale raster and reject a directory passed as one.
///
/// # Errors
///
/// Returns an encoding, decoding or sample-count error.
#[test]
fn bmp_and_directory_input_paths() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("frame.bmp");
    let native = GrayImage::from_raw(2, 1, vec![7, 237])
        .ok_or_else(|| io::Error::other("bad BMP fixture dimensions"))?;
    native.save_with_format(&path, ImageFormat::Bmp)?;
    let frame = decode(&path)?;
    require(
        frame.sample_encoding() == SampleEncoding::U8,
        "BMP changed precision",
    )?;
    require_codes(&frame, [7, 7, 7, 237, 237, 237], 255.0)?;
    require(
        decode(directory.path()).is_err(),
        "directory was treated as an image",
    )
}

/// Verify TIFF metadata chooses the correct normalized float code scale.
///
/// # Errors
///
/// Returns an encoding, decoding or scaled-sample mismatch error.
#[test]
fn float_tiff_keeps_levels_on_both_input_scales() -> TestResult {
    let directory = tempfile::tempdir()?;
    for (name, samples, expected) in [
        ("normalized", [0.0_f32, 0.25, 1.0], [0.0_f32, 0.25, 1.0]),
        ("code-values", [0.0, 49.0, 255.0], [0.0, 49.0 / 255.0, 1.0]),
        ("hdr", [-0.5, 0.25, 65504.0], [-0.5, 0.25, 65504.0]),
    ] {
        let path = directory.path().join(format!("{name}.tiff"));
        let source = ImageBuffer::from_raw(1, 1, samples.to_vec())
            .ok_or_else(|| io::Error::other("bad float TIFF fixture dimensions"))?;
        DynamicImage::ImageRgb32F(source).save_with_format(&path, ImageFormat::Tiff)?;
        let frame = decode(&path)?;
        require(
            frame.sample_encoding() == SampleEncoding::Float,
            "TIFF lost float precision",
        )?;
        require(
            frame
                .into_samples()
                .into_iter()
                .map(f32::to_bits)
                .eq(expected.map(f32::to_bits)),
            "unexpected TIFF float scale",
        )?;
    }
    Ok(())
}

/// Preserve finite HDR EXR floats and reject a nonfinite raster during decode.
///
/// # Errors
///
/// Returns an encoding, decode, precision or nonfinite acceptance error.
#[test]
fn exr_decode_keeps_float_bits_and_rejects_nonfinite_values() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("exposure.exr");
    let samples = [-0.25_f32, f32::from_bits(0x3f00_0001), 65504.0];
    let source = ImageBuffer::from_raw(1, 1, samples.to_vec())
        .ok_or_else(|| io::Error::other("bad float EXR fixture dimensions"))?;
    DynamicImage::ImageRgb32F(source).save_with_format(&path, ImageFormat::OpenExr)?;
    let frame = decode(&path)?;
    require(
        frame
            .into_samples()
            .into_iter()
            .map(f32::to_bits)
            .eq(samples.map(f32::to_bits)),
        "EXR changed float sample bits",
    )?;
    let source = ImageBuffer::from_raw(1, 1, vec![0.0_f32, f32::NAN, 0.0])
        .ok_or_else(|| io::Error::other("bad malformed EXR fixture dimensions"))?;
    DynamicImage::ImageRgb32F(source).save_with_format(&path, ImageFormat::OpenExr)?;
    require(
        decode(&path).is_err(),
        "nonfinite EXR samples were accepted",
    )
}

/// Write a version 1 `NumPy` dictionary and test-owned binary payload.
///
/// # Errors
///
/// Returns header-size conversion, write or path errors.
fn write_array(path: &Path, dtype: &str, shape: &str, payload: &[u8]) -> TestResult {
    let dictionary = format!("{{'descr': '{dtype}', 'fortran_order': False, 'shape': {shape}, }}");
    let padding = 64_usize.saturating_sub(dictionary.len().saturating_add(11) % 64);
    let dictionary = format!("{dictionary}{}\n", " ".repeat(padding));
    let mut output = File::create(path)?;
    output.write_all(b"\x93NUMPY\x01\x00")?;
    output.write_all(&u16::try_from(dictionary.len())?.to_le_bytes())?;
    output.write_all(dictionary.as_bytes())?;
    output.write_all(payload)?;
    Ok(())
}

/// Decode real grayscale/RGB array files with their actual byte order.
///
/// # Errors
///
/// Returns a test-file write, decode, or sample-value mismatch error.
#[test]
fn npy_array_decodes_endian_codes_and_requires_complete_payload() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("values.npy");
    write_array(&path, ">u2", "(1, 2)", &[0, 1, 1, 2])?;
    let frame = decode(&path)?;
    require_codes(&frame, [1, 1, 1, 258, 258, 258], 65535.0)?;
    write_array(&path, "|u1", "(1, 2, 3)", &[1, 7, 255, 42, 53, 48])?;
    let frame = decode(&path)?;
    require_codes(&frame, [1, 7, 255, 42, 53, 48], 255.0)?;
    for payload in [&[1, 7, 255, 42, 53, 48, 0][..], &[1, 7][..]] {
        write_array(&path, "|u1", "(1, 2, 3)", payload)?;
        require(
            decode(&path).is_err(),
            "invalid array byte count was accepted",
        )?;
    }
    Ok(())
}

/// Exercise complete Bayer development with a generated DNG without a thumbnail.
///
/// # Errors
///
/// Returns setup, source decode, dimensions or real RGB16 precision errors.
#[test]
fn bayer_dng_develops_true_sixteen_bit_rgb() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("bayer.dng");
    // Frozen generator bayer_dng frame_00, source 99051b2e…66817.
    let encoded = include_bytes!("data/bayer-pattern.dng");
    fs::write(&path, encoded)?;
    let frame = decode(&path)?;
    require(
        (frame.width(), frame.height(), frame.sample_encoding()) == (160, 112, SampleEncoding::U16),
        "RAW was not developed at full geometry and deep precision",
    )?;
    let (low, high) = frame
        .samples()
        .iter()
        .copied()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), value| {
            (low.min(value), high.max(value))
        });
    require(high - low > 0.15, "developed RAW lost tonal range")?;
    let native_low_bits = frame
        .samples()
        .iter()
        .filter(|&&value| {
            let code = (value * 65_535.0_f32).round();
            code % 257.0 > 0.0
        })
        .count();
    require(
        native_low_bits > 10_000,
        "RAW was quantized to eight-bit or lost native sample precision",
    )?;
    require(
        fs::read(&path)? == encoded.as_slice(),
        "source was modified",
    )
}

/// Check original RGB profile bytes without changing sample encoding.
///
/// # Errors
///
/// Returns native PNG setup, decode, profile or sample-preservation errors.
#[test]
fn png_input_retains_embedded_icc_without_altering_rgb() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("profiled.png");
    let icc = include_bytes!("data/srgb.png.icc");
    let mut encoder = PngEncoder::new(File::create(&path)?);
    encoder.set_icc_profile(icc.to_vec())?;
    encoder.write_image(&[11, 49, 137], 1, 1, ExtendedColorType::Rgb8)?;
    let frame = decode(&path)?;
    require(
        frame.icc_profile() == Some(icc.as_slice()),
        "embedded color profile changed",
    )?;
    require_codes(&frame, [11, 49, 137], 255.0)
}

/// Return the first classic little-endian TIFF directory's tag fields.
///
/// # Errors
///
/// Returns malformed or truncated fixture directory errors.
fn tiff_fields(bytes: &mut [u8]) -> Result<&mut [[u8; 12]], Box<dyn Error>> {
    let offset = bytes
        .get(4..8)
        .ok_or_else(|| io::Error::other("no TIFF header"))?;
    let offset = usize::try_from(u32::from_le_bytes(offset.try_into()?))?;
    let directory = bytes
        .get_mut(offset..)
        .ok_or_else(|| io::Error::other("no TIFF directory"))?;
    let ([count_low, count_high], fields) = directory
        .split_first_chunk_mut::<2>()
        .ok_or_else(|| io::Error::other("truncated TIFF directory"))?;
    let count = usize::from(u16::from_le_bytes([*count_low, *count_high]));
    fields
        .as_chunks_mut::<12>()
        .0
        .get_mut(..count)
        .ok_or_else(|| io::Error::other("truncated TIFF directory fields").into())
}

/// Identify a classic TIFF field by its unsigned tag number.
const fn tiff_tag(field: &[u8; 12]) -> u16 {
    let [identifier_low, identifier_high, ..] = *field;
    u16::from_le_bytes([identifier_low, identifier_high])
}

/// Update one classic TIFF scalar tag value, leaving the raster payload untouched.
///
/// # Errors
///
/// Returns invalid fixture header/directory or missing-tag errors.
fn set_dng_scalar(bytes: &mut [u8], tag: u16, value: u32) -> TestResult {
    let field = tiff_fields(bytes)?
        .iter_mut()
        .find(|field| tiff_tag(field) == tag)
        .ok_or_else(|| io::Error::other(format!("TIFF fixture omitted tag {tag}")))?;
    let [.., output_a, output_b, output_c, output_d] = field;
    [*output_a, *output_b, *output_c, *output_d] = value.to_le_bytes();
    Ok(())
}

/// Reject impossible camera sensor dimensions and extra channels before decompression.
///
/// # Errors
///
/// Returns fixture modification, false decode success or missing diagnostic errors.
#[test]
fn malformed_dng_sensor_metadata_fails_preflight() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("oversized-sensor.dng");
    for (tag, value, message) in [
        (256, 65_536, "image limit"),
        (277, 2, "one or three channels"),
    ] {
        let mut bytes = include_bytes!("data/bayer-pattern.dng").to_vec();
        set_dng_scalar(&mut bytes, tag, value)?;
        fs::write(&path, bytes)?;
        let error = decode(&path)
            .err()
            .ok_or_else(|| io::Error::other("unsafe RAW shape accepted"))?;
        require(
            error.contains(message),
            &format!("expected {message}, got {error}"),
        )?;
    }
    Ok(())
}

/// The encoded RAW limit includes its last byte and preserves native Bayer RGB.
///
/// # Errors
/// Returns file setup, decode, or native sample parity errors.
#[test]
fn encoded_raw_at_limit_develops_identically() -> TestResult {
    const ENCODED_LIMIT: u64 = 268_435_456;
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("encoded-at-limit.dng");
    fs::write(&path, include_bytes!("data/bayer-pattern.dng"))?;
    let unpadded = decode(&path)?;

    // The original IFDs and Bayer strip precede the zero-filled trailer.
    File::options()
        .write(true)
        .open(&path)?
        .set_len(ENCODED_LIMIT)?;
    require(
        fs::metadata(&path)?.len() == ENCODED_LIMIT,
        "could not stage the exact encoded RAW size limit",
    )?;
    let padded = decode(&path)?;
    require(
        (padded.width(), padded.height(), padded.sample_encoding())
            == (160, 112, SampleEncoding::U16),
        "exact-cap DNG lost native geometry or RGB16 precision",
    )?;
    require(
        padded.samples().len() == unpadded.samples().len()
            && padded
                .samples()
                .iter()
                .zip(unpadded.samples())
                .all(|(padded, unpadded)| padded.to_bits() == unpadded.to_bits()),
        "the trailing zeros changed Bayer development at the exact encoded limit",
    )
}

/// Reject an over-budget encoded RAW file by its actual byte count.
///
/// # Errors
///
/// Returns file setup or an unexpected decode result.
#[test]
fn encoded_raw_size_is_limited() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("encoded-too-large.dng");
    File::create(&path)?.set_len(268_435_457)?;
    let error = decode(&path)
        .err()
        .ok_or_else(|| io::Error::other("oversized compressed RAW was accepted"))?;
    require(
        error.contains("compressed RAW source exceeds the byte limit"),
        &format!("expected encoded size diagnostic, got {error}"),
    )
}

/// Reject missing sources and PNG files with a valid header but truncated raster.
///
/// # Errors
/// Returns a setup error or an incorrect input diagnosis.
#[test]
fn missing_and_truncated_rasters_report_the_offending_path() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("recoverable.png");
    let error = decode(&path)
        .err()
        .ok_or_else(|| io::Error::other("a missing raster was decoded"))?;
    require(
        error.contains("recoverable.png"),
        &format!("missing path diagnostic: {error}"),
    )?;
    let source = GrayImage::from_raw(2, 2, vec![7, 19, 47, 193])
        .ok_or_else(|| io::Error::other("bad PNG fixture dimensions"))?;
    source.save_with_format(&path, ImageFormat::Png)?;
    let mut bytes = fs::read(&path)?;
    let data_start = bytes
        .windows(4)
        .position(|marker| marker == b"IDAT")
        .ok_or_else(|| io::Error::other("PNG fixture has no IDAT"))?;
    bytes.truncate(data_start.saturating_add(5));
    fs::write(&path, &bytes)?;
    let error = decode(&path)
        .err()
        .ok_or_else(|| io::Error::other("a truncated PNG raster was decoded"))?;
    require(
        error.contains("recoverable.png"),
        &format!("corrupt path diagnostic: {error}"),
    )?;
    require(
        fs::read(&path)? == bytes,
        "decoder modified truncated source",
    )
}

/// Treat unknown positive HDR TIFF levels above 255 as working float data.
///
/// # Errors
/// Returns changed precision, an invalid sample, or fixture construction failure.
#[test]
fn positive_hdr_tiff_does_not_use_ordinary_integer_code_scale() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("positive-hdr.tif");
    let original = [0.25_f32, 256.0, 65504.0];
    let source = ImageBuffer::from_raw(1, 1, original.to_vec())
        .ok_or_else(|| io::Error::other("bad positive HDR fixture dimensions"))?;
    DynamicImage::ImageRgb32F(source).save_with_format(&path, ImageFormat::Tiff)?;
    let frame = decode(&path)?;
    require(
        frame
            .into_samples()
            .into_iter()
            .map(f32::to_bits)
            .eq(original.map(f32::to_bits)),
        "positive HDR TIFF was rescaled as an eight-bit raster",
    )
}

/// Huge raster area is rejected even when the two axes are within limits.
///
/// # Errors
/// Returns an invalid constructor result or a misleading geometry diagnostic.
#[test]
fn shape_caps_precede_sample_validation() -> TestResult {
    for (width, height) in [(32769, 2), (2, 32769), (16384, 8192)] {
        let error = RgbImage::new(width, height, Vec::new())
            .err()
            .ok_or_else(|| io::Error::other("oversized working raster shape was accepted"))?;
        require(
            error.contains("image limit"),
            &format!("expected shape cap before sample length checking: {error}"),
        )?;
    }
    Ok(())
}

/// Rotate a developed Bayer DNG according to its own raw metadata.
///
/// # Errors
/// Returns missing fixture metadata or a mismatch in decoded pixels or shape.
#[test]
fn developed_bayer_dng_obeys_camera_orientation() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("original.dng");
    let mut bytes = include_bytes!("data/bayer-pattern.dng").to_vec();
    fs::write(&path, &bytes)?;
    let base = decode(&path)?;

    let entries = tiff_fields(&mut bytes)?;
    let resolution = entries
        .iter_mut()
        .find(|entry| tiff_tag(entry) == 282)
        .ok_or_else(|| {
            io::Error::other("DNG fixture has no replaceable optional resolution tag")
        })?;
    // The optional XResolution is replaced by Orientation = 6 (90° clockwise).
    *resolution = [0x12, 0x01, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0];
    entries.sort_unstable_by_key(tiff_tag);
    let rotated_path = directory.path().join("rotated.dng");
    fs::write(&rotated_path, &bytes)?;
    let actual = decode(&rotated_path)?;
    require(
        (actual.width(), actual.height()) == (base.height(), base.width()),
        "camera orientation did not transpose output dimensions",
    )?;
    let rows = base.samples().as_chunks::<3>().0.chunks_exact(base.width());
    let expected = (0..base.width()).flat_map(|x| {
        rows.clone()
            .rev()
            .filter_map(move |row| row.get(x))
            .copied()
            .flatten()
    });
    require(
        actual
            .samples()
            .iter()
            .copied()
            .map(f32::to_bits)
            .eq(expected.map(f32::to_bits)),
        "camera orientation changed pixels or used the wrong rotation",
    )
}

/// Reject an existing TIFF whose orientation tag points outside the file.
///
/// # Errors
/// Returns a fixture or unexpected decode result.
#[test]
fn invalid_tiff_orientation_storage_reports_decode_failure() -> TestResult {
    use tiff::encoder::{TiffEncoder, colortype};
    use tiff::tags::Tag;

    let directory = tempfile::tempdir()?;
    let path = directory.path().join("invalid-orientation.tif");
    let mut encoder = TiffEncoder::new(File::create(&path)?)?;
    let mut image = encoder.new_image::<colortype::RGB8>(1, 1)?;
    image
        .encoder()
        .write_tag(Tag::Orientation, &[1_u16, 1, 1][..])?;
    image.write_data(&[7, 11, 23])?;
    let mut bytes = fs::read(&path)?;
    set_dng_scalar(&mut bytes, 274, u32::MAX)?;
    fs::write(&path, &bytes)?;
    let error = decode(&path)
        .err()
        .ok_or_else(|| io::Error::other("invalid TIFF orientation storage was accepted"))?;
    require(
        error.contains("invalid-orientation.tif"),
        &format!("missing TIFF path: {error}"),
    )?;
    require(
        fs::read(&path)? == bytes,
        "metadata failure changed the source file",
    )
}

/// Reject Bayer DNG containers when dimensions survive but the strip is incomplete.
///
/// # Errors
/// Returns a fixture error or incorrect source diagnostic.
#[test]
fn corrupt_bayer_payload_is_not_developed() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("incomplete.dng");
    let mut bytes = include_bytes!("data/bayer-pattern.dng").to_vec();
    set_dng_scalar(&mut bytes, 273, u32::MAX)?;
    fs::write(&path, &bytes)?;
    let error = decode(&path)
        .err()
        .ok_or_else(|| io::Error::other("incomplete RAW strip produced a raster"))?;
    require(
        error.contains("incomplete.dng"),
        &format!("missing RAW source path: {error}"),
    )?;
    require(
        fs::read(&path)? == bytes,
        "RAW failure changed the source file",
    )
}

/// An incorrectly typed optional ICC tag must not change a valid TIFF raster.
///
/// # Errors
/// Returns a fixture, decode, or metadata/raster integrity failure.
#[test]
fn malformed_optional_tiff_profile_preserves_valid_samples() -> TestResult {
    use tiff::encoder::{TiffEncoder, colortype};
    use tiff::tags::Tag;

    let directory = tempfile::tempdir()?;
    let path = directory.path().join("wrong-profile-type.tiff");
    let mut encoder = TiffEncoder::new(File::create(&path)?)?;
    let mut raster = encoder.new_image::<colortype::RGB16>(1, 1)?;
    raster
        .encoder()
        .write_tag(Tag::IccProfile, &[7_u16, 13, 251][..])?;
    raster.write_data(&[1, 17, 4097])?;
    let frame = decode(&path)?;
    require(
        frame.icc_profile().is_none() && frame.sample_encoding() == SampleEncoding::U16,
        "incorrectly typed ICC metadata changed source precision or was returned as a byte profile",
    )?;
    require_codes(&frame, [1, 17, 4097], 65_535.0)
}

/// Enforce the native TIFF metadata budget while retaining a valid small raster.
///
/// # Errors
/// Returns fixture creation, incorrect metadata acceptance, or decoded sample errors.
#[test]
fn oversized_optional_tiff_profile_preserves_valid_samples() -> TestResult {
    use tiff::encoder::{TiffEncoder, colortype};
    use tiff::tags::Tag;

    let directory = tempfile::tempdir()?;
    let path = directory.path().join("bounded-profile.tiff");
    let original = include_bytes!("data/srgb.png.icc");
    let limit = tiff::decoder::Limits::default().ifd_value_size;
    for expected_profile in [true, false] {
        let mut profile = original.to_vec();
        profile.resize(limit.saturating_add(usize::from(!expected_profile)), 0);
        let mut encoder = TiffEncoder::new(File::create(&path)?)?;
        let mut raster = encoder.new_image::<colortype::RGB16>(1, 1)?;
        raster
            .encoder()
            .write_tag(Tag::IccProfile, profile.as_slice())?;
        raster.write_data(&[1, 17, 4097])?;
        let frame = decode(&path)?;
        require(
            frame.icc_profile() == expected_profile.then_some(profile.as_slice())
                && frame.sample_encoding() == SampleEncoding::U16,
            "TIFF ICC field handling or raster precision differs at the metadata limit",
        )?;
        require_codes(&frame, [1, 17, 4097], 65_535.0)?;
    }
    Ok(())
}

/// Read the inline value or external word-array offset from a known DNG field.
/// # Errors
/// Returns an invalid fixture directory or missing-tag error.
fn dng_field_value(bytes: &mut [u8], tag: u16) -> Result<u32, Box<dyn Error>> {
    let field = tiff_fields(bytes)?
        .iter()
        .find(|field| tiff_tag(field) == tag)
        .ok_or_else(|| io::Error::other(format!("DNG fixture omitted tag {tag}")))?;
    let [.., a, b, c, d] = *field;
    Ok(u32::from_le_bytes([a, b, c, d]))
}

/// Replace the fixture's existing external LONG or RATIONAL payload words.
/// # Errors
/// Returns invalid tag storage, count, or fixture bounds errors.
fn replace_dng_words(bytes: &mut [u8], tag: u16, words: &[u32]) -> TestResult {
    let field = tiff_fields(bytes)?
        .iter()
        .find(|field| tiff_tag(field) == tag)
        .ok_or_else(|| io::Error::other(format!("DNG fixture omitted tag {tag}")))?;
    let [
        _,
        _,
        type_low,
        type_high,
        count_a,
        count_b,
        count_c,
        count_d,
        ..,
    ] = *field;
    let word_count = match u16::from_le_bytes([type_low, type_high]) {
        4 => 1,
        5 => 2,
        _ => return Err(io::Error::other("unexpected DNG word payload type").into()),
    };
    let count = usize::try_from(u32::from_le_bytes([count_a, count_b, count_c, count_d]))?;
    require(
        count.saturating_mul(word_count) == words.len(),
        "DNG word count changed",
    )?;
    let offset = usize::try_from(dng_field_value(bytes, tag)?)?;
    let length = words.len().saturating_mul(size_of::<u32>());
    require(length > 4, "DNG field uses inline storage")?;
    let payload = bytes
        .get_mut(offset..offset.saturating_add(length))
        .ok_or_else(|| io::Error::other("truncated DNG word payload"))?;
    for (field, word) in payload.as_chunks_mut::<4>().0.iter_mut().zip(words) {
        *field = word.to_le_bytes();
    }
    Ok(())
}

/// Verify that the default DNG crop selects the specified sensor rectangle.
/// # Errors
/// Returns fixture construction, camera decode or exact crop mismatch errors.
#[test]
fn developed_dng_uses_the_asymmetric_metadata_crop() -> TestResult {
    let directory = tempfile::tempdir()?;
    let original = directory.path().join("full.dng");
    let cropped = directory.path().join("lens-crop.DNG");
    let mut bytes = include_bytes!("data/bayer-pattern.dng").to_vec();
    fs::write(&original, &bytes)?;
    let full = decode(&original)?;
    replace_dng_words(&mut bytes, 50_719, &[11, 7])?;
    replace_dng_words(&mut bytes, 50_720, &[73, 53])?;
    fs::write(&cropped, &bytes)?;

    let frame = decode(&cropped)?;
    require(
        (frame.width(), frame.height(), frame.sample_encoding()) == (73, 53, SampleEncoding::U16),
        "DNG metadata crop or source precision was lost",
    )?;
    let expected = full
        .samples()
        .chunks_exact(full.width().saturating_mul(3))
        .skip(7)
        .take(53)
        .flat_map(|row| row.iter().copied().skip(11 * 3).take(73 * 3));
    require(
        frame
            .samples()
            .iter()
            .copied()
            .map(f32::to_bits)
            .eq(expected.map(f32::to_bits)),
        "DNG default crop selected different sensor pixels",
    )?;
    require(fs::read(cropped)? == bytes, "DNG crop changed its source")
}

/// Make four known Bayer exposures with an intentionally non-neutral camera response.
/// # Errors
/// Returns fixture metadata, storage bounds, or malformed pattern errors.
fn dng_exposure_chart(bytes: &mut [u8]) -> TestResult {
    set_dng_scalar(bytes, 50_714, 512)?;
    set_dng_scalar(bytes, 50_717, 16_896)?;
    replace_dng_words(bytes, 50_728, &[1, 2, 1, 1, 1, 4])?;
    let start = usize::try_from(dng_field_value(bytes, 273)?)?;
    let length = usize::try_from(dng_field_value(bytes, 279)?)?;
    require(
        length == 160 * 112 * 2,
        "DNG fixture no longer has one unpacked RGGB strip",
    )?;
    let raster = bytes
        .get_mut(start..start.saturating_add(length))
        .ok_or_else(|| io::Error::other("DNG fixture strip extends beyond the file"))?;
    for (index, code) in raster.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        let x = index % 160;
        let y = index / 160;
        let distance: u16 = match (x < 80, y < 56) {
            (true, true) => 0,
            (false, true) => 32,
            (true, false) => 4_096,
            (false, false) => 16_384,
        };
        let encoded = match (x % 2, y % 2) {
            (0, 0) => distance / 2,
            (1, 1) => distance / 4,
            _ => distance,
        };
        *code = 512_u16.saturating_add(encoded).to_le_bytes();
    }
    Ok(())
}

/// Exercise camera white balance, black/white scaling and gamma through public decode.
/// # Errors
/// Returns fixture failure, color mismatch, or changed source data.
#[test]
fn developed_bayer_chart_matches_independent_srgb_levels() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("camera-exposures.dng");
    let mut bytes = include_bytes!("data/bayer-pattern.dng").to_vec();
    dng_exposure_chart(&mut bytes)?;
    fs::write(&path, &bytes)?;
    let frame = decode(&path)?;
    require(
        (frame.width(), frame.height(), frame.sample_encoding()) == (160, 112, SampleEncoding::U16),
        "DNG chart geometry or precision changed",
    )?;

    // Standard sRGB for linear levels 0, 1/512, 1/4 and 1. Read well inside
    // each uniform CFA patch so no border interpolation enters the oracle.
    for (x, y, expected) in [
        (40_usize, 28_usize, 0.0_f32),
        (120, 28, 0.025_234_375),
        (40, 84, 0.537_098_7),
        (120, 84, 1.0),
    ] {
        let start = y.saturating_mul(160).saturating_add(x).saturating_mul(3);
        let channels = frame
            .samples()
            .get(start..start.saturating_add(3))
            .ok_or_else(|| io::Error::other("DNG chart pixel missing"))?;
        for channel in channels {
            require(
                channel.mul_add(1.0, -expected).abs() <= 2.0 / 65_535.0,
                &format!("DNG chart ({x}, {y}) expected neutral {expected}, got {channels:?}"),
            )?;
        }
    }
    require(
        fs::read(path)? == bytes,
        "developing the chart changed its source",
    )
}

/// Reject missing DNG sensor fields and a zero-sized sensor before unpacking its strip.
/// # Errors
/// Returns missing fixture metadata, inappropriate acceptance or wrong diagnostic.
#[test]
fn dng_preflight_requires_real_sensor_metadata() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("missing-sensor-field.dng");
    for (tag, field_name) in [
        (256_u16, "ImageWidth"),
        (257, "ImageLength"),
        (277, "SamplesPerPixel"),
    ] {
        let mut bytes = include_bytes!("data/bayer-pattern.dng").to_vec();
        let fields = tiff_fields(&mut bytes)?;
        let [tag_low, tag_high, ..] = fields
            .iter_mut()
            .find(|field| tiff_tag(field) == tag)
            .ok_or_else(|| io::Error::other("expected a sensor field"))?;
        [*tag_low, *tag_high] = 65_000_u16.to_le_bytes();
        fields.sort_unstable_by_key(tiff_tag);
        fs::write(&path, &bytes)?;
        let error = decode(&path)
            .err()
            .ok_or_else(|| io::Error::other("missing sensor metadata accepted"))?;
        require(
            error.contains(&format!("DNG has no valid {field_name}"))
                && error.contains("missing-sensor-field.dng"),
            &format!("wrong missing-field diagnostic: {error}"),
        )?;
        require(
            fs::read(&path)? == bytes,
            "failed RAW preflight changed the encoded source",
        )?;
    }

    let mut bytes = include_bytes!("data/bayer-pattern.dng").to_vec();
    set_dng_scalar(&mut bytes, 256, 0)?;
    fs::write(&path, &bytes)?;
    let error = decode(&path)
        .err()
        .ok_or_else(|| io::Error::other("zero-width DNG accepted"))?;
    require(error.contains("image dimensions must be nonzero"), &error)
}
