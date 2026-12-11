//! Verify bounded, source-ordered consumption of prefetched files.

use std::fs::File;

use tiff::encoder::{TiffEncoder, colortype::RGB16};

use super::{CompactPool, compact_reader_count, with_loader};

/// Keep the compact queue bounded, including the frame currently uploading.
/// # Errors
/// Returns a missing permit, an overcommitted pool, or an incorrect reader limit.
#[test]
fn compact_reader_limits_keep_an_explicit_upload_spare() -> Result<(), Box<dyn std::error::Error>> {
    let large = 8192 * 5456 * 3;
    if compact_reader_count(large, 100, super::JOB_WORKING_BYTES, 32) != 7
        || compact_reader_count(large, 100, super::JOB_WORKING_BYTES / 4, 32) != 1
        || compact_reader_count(large, 3, super::JOB_WORKING_BYTES, 32) != 2
    {
        return Err("the reader limit lost its frame, memory, or upload-spare bound".into());
    }
    let pool = CompactPool::new(2);
    let first = pool.take([1, 1]).ok_or("first input permit is missing")?;
    let second = pool.take([1, 1]).ok_or("second input permit is missing")?;
    if pool.take([1, 1]).is_some() {
        return Err("the input pool granted more than its declared capacity".into());
    }
    drop(first);
    if pool.take([1, 1]).is_none() {
        return Err("dropping an unused reader permit lost it".into());
    }
    drop(second);
    Ok(())
}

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
    with_loader(&paths, 1, None, |loader| {
        if loader.reader(1).and_then(|reader| reader.pending) != Some(1) {
            return Err("the next original was not scheduled".into());
        }
        let second = loader.load(1)?.into_rgb()?;
        if second.samples() != [0.0, 1.0, 0.0]
            || loader.reader(2).and_then(|reader| reader.pending) != Some(2)
        {
            return Err("the loader did not advance by exactly one original".into());
        }
        let error = loader
            .load(2)
            .err()
            .ok_or("an unreadable original succeeded")?;
        if !error.contains("missing.tif")
            || loader.reader(2).and_then(|reader| reader.pending).is_some()
        {
            return Err("the input error lost its source or scheduled more work".into());
        }
        Ok(())
    })?;
    Ok(())
}

/// Parallel requests stay bounded and yield their results in source order.
/// # Errors
/// Returns fixture failures or loss of the requested result order.
#[test]
fn parallel_file_loader_keeps_one_request_per_reader() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let paths =
        ["first.tif", "second.tif", "third.tif", "missing.tif"].map(|name| dir.path().join(name));
    for (path, codes) in [(&paths[1], [u16::MAX, 0, 0]), (&paths[2], [0, u16::MAX, 0])] {
        let mut encoder = TiffEncoder::new(File::create(path)?)?;
        encoder.write_image::<RGB16>(1, 1, &codes)?;
    }
    with_loader(&paths, 2, Some([1, 1]), |loader| {
        if loader.reader(1).and_then(|reader| reader.pending) != Some(1)
            || loader.reader(2).and_then(|reader| reader.pending) != Some(2)
        {
            return Err("both available readers did not start together".into());
        }
        if loader.load(1)?.into_rgb()?.samples() != [1.0, 0.0, 0.0]
            || loader.reader(3).and_then(|reader| reader.pending) != Some(3)
            || loader.load(2)?.into_rgb()?.samples() != [0.0, 1.0, 0.0]
        {
            return Err("parallel decoding did not preserve source order".into());
        }
        match loader.load(3) {
            Err(error) if error.contains("missing.tif") => Ok(()),
            _ => Err("the missing source did not fail in order".into()),
        }
    })?;
    Ok(())
}

/// A staged original may bypass its reader while the fusion pass continues.
/// # Errors
/// Returns fixture failures or a reader left on a skipped source.
#[test]
fn staged_source_does_not_block_later_read_ahead() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let paths =
        ["first.tif", "skipped.tif", "blue.tif", "next.tif"].map(|name| dir.path().join(name));
    let mut encoder = TiffEncoder::new(File::create(&paths[2])?)?;
    encoder.write_image::<RGB16>(1, 1, &[0, 0, u16::MAX])?;
    with_loader(&paths, 1, None, |loader| {
        let image = loader.load(2)?.into_rgb()?;
        if image.samples() != [0.0, 0.0, 1.0]
            || loader.reader(3).and_then(|reader| reader.pending) != Some(3)
        {
            return Err("skipping a staged source stopped read-ahead".into());
        }
        Ok(())
    })?;
    Ok(())
}
