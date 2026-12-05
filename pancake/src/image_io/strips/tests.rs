//! Sample precision and fallback contracts for direct strip imports.

use std::error::Error;
use std::io::{self, Cursor};

use tiff::encoder::{TiffEncoder, colortype::RGB16};
use tiff::tags::Tag;

use super::decode;
use crate::image_io::{SampleEncoding, decode_bytes};

/// Shared test result for TIFF creation and decode checks.
type TestResult = Result<(), Box<dyn Error>>;

/// Metadata retained by the working frame without interpreting its contents.
const PROFILE: &[u8] = b"strip profile";

/// Create a packed TIFF with a short final strip and an explicit orientation.
/// # Errors
/// Returns TIFF fixture encoding errors.
fn fixture(
    width: u32,
    height: u32,
    orientation: u16,
    codes: &[u16],
) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut file = Cursor::new(Vec::new());
    let mut tiff = TiffEncoder::new(&mut file)?;
    let mut image = tiff.new_image::<RGB16>(width, height)?;
    image.rows_per_strip(17)?;
    image.encoder().write_tag(Tag::IccProfile, PROFILE)?;
    image.encoder().write_tag(Tag::Orientation, orientation)?;
    image.write_data(codes)?;
    Ok(file.into_inner())
}

/// Eligible strips preserve every unsigned code's normalized f32 bits.
/// # Errors
/// Returns invalid fixtures or changed samples and metadata.
#[test]
fn direct_strips_preserve_all_u16_codes_and_profile() -> TestResult {
    let codes = (u16::MIN..=u16::MAX)
        .cycle()
        .take(256 * 257 * 3)
        .collect::<Vec<_>>();
    let bytes = fixture(256, 257, 1, &codes)?;
    let decoded = decode(&mut Cursor::new(bytes), &mut Vec::new())?
        .ok_or_else(|| io::Error::other("packed RGB16 strips did not use direct import"))?;
    if (
        decoded.width(),
        decoded.height(),
        decoded.sample_encoding(),
        decoded.icc_profile(),
    ) != (256, 257, SampleEncoding::U16, Some(PROFILE))
        || decoded.samples().len() != codes.len()
        || !decoded.samples().iter().zip(codes).all(|(sample, code)| {
            sample.to_bits() == (f32::from(code) / f32::from(u16::MAX)).to_bits()
        })
    {
        return Err(
            io::Error::other("direct strip decoding changed the raster or metadata").into(),
        );
    }
    Ok(())
}

/// Orientation remains part of the general import contract.
/// # Errors
/// Returns invalid fixtures or a changed oriented result.
#[test]
fn oriented_strips_keep_the_general_decoder() -> TestResult {
    let codes = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17];
    let bytes = fixture(3, 2, 6, &codes)?;
    if decode(&mut Cursor::new(&bytes), &mut Vec::new())?.is_some() {
        return Err(io::Error::other("oriented TIFF was admitted to the direct decoder").into());
    }
    let frame = decode_bytes("oriented.tiff", bytes)?;
    if (frame.width(), frame.height(), frame.icc_profile()) != (2, 3, Some(PROFILE)) {
        return Err(io::Error::other("TIFF orientation fallback changed dimensions or ICC").into());
    }
    Ok(())
}

/// Consecutive strips fill the same integer allocation with their own samples.
/// # Errors
/// Returns fixture, raster, or allocation reuse failures.
#[test]
fn consecutive_strips_reuse_the_integer_buffer() -> TestResult {
    let mut scratch = vec![u16::MAX; 6];
    let buffer = scratch.as_ptr();
    for codes in [[0, 1, 2, 3, 4, 5], [6, 7, 8, 9, 10, u16::MAX]] {
        let file = fixture(2, 1, 1, &codes)?;
        let frame = decode(&mut Cursor::new(file), &mut scratch)?
            .ok_or_else(|| io::Error::other("packed strips did not use direct import"))?;
        if scratch != codes
            || scratch.as_ptr() != buffer
            || !frame.samples().iter().zip(codes).all(|(sample, code)| {
                sample.to_bits() == (f32::from(code) / f32::from(u16::MAX)).to_bits()
            })
        {
            return Err(
                io::Error::other("strip import replaced or failed to refill the buffer").into(),
            );
        }
    }
    Ok(())
}
