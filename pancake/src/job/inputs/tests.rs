//! Verify bounded, source-ordered consumption of prefetched files.

use std::fs::File;

use tiff::encoder::{TiffEncoder, colortype::RGB16};

use super::with_loader;

/// At most one next source is queued, and its error surfaces at that source.
/// # Errors
/// Returns fixture failures or broken read-ahead ordering.
#[test]
fn native_file_loader_prefetches_one_source_in_order() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let paths = [
        dir.path().join("first.tif"),
        dir.path().join("second.tif"),
        dir.path().join("missing.tif"),
    ];
    let mut encoder = TiffEncoder::new(File::create(&paths[1])?)?;
    encoder.write_image::<RGB16>(1, 1, &[0, u16::MAX, 0])?;
    with_loader(&paths, true, |loader| {
        if loader.pending != Some(1) {
            return Err("the next original was not scheduled".into());
        }
        let second = loader.load(1)?;
        if second.samples() != [0.0, 1.0, 0.0] || loader.pending != Some(2) {
            return Err("the loader did not advance by exactly one original".into());
        }
        let error = loader
            .load(2)
            .err()
            .ok_or("an unreadable original succeeded")?;
        if !error.contains("missing.tif") || loader.pending.is_some() {
            return Err("the input error lost its source or scheduled more work".into());
        }
        Ok(())
    })?;
    Ok(())
}
