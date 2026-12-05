//! Validate preview reuse and eviction with actual decoded RGB samples.

use pancake::image_io::RgbImage;

use super::{Cache, ImageKey, Preview};

/// Display cache reuses one immutable preview and evicts the oldest entry.
///
/// # Errors
///
/// Returns an invalid preview or a violated cache boundary.
#[test]
fn retains_no_more_than_four_display_images() -> Result<(), String> {
    let mut cache = Cache::for_runtime(None);
    let raster = RgbImage::new(1, 1, vec![0.2, 0.4, 0.6])?;
    let viewport = [1200, 1000];
    for index in 0_usize..4 {
        let _preview = cache.get(ImageKey::Result(index, false), viewport, || {
            Preview::new(&raster, viewport)
        })?;
    }
    let _preview = cache.get(ImageKey::Result(0, false), viewport, || {
        Err("new preview for cached result".into())
    })?;
    let _preview = cache.get(ImageKey::Result(4, false), viewport, || {
        Preview::new(&raster, viewport)
    })?;
    let _preview = cache.get(ImageKey::Result(0, false), viewport, || {
        Err("evicted recently used preview".into())
    })?;
    if cache
        .get(ImageKey::Result(1, false), viewport, || {
            Err("preview was evicted".into())
        })
        .is_ok()
    {
        return Err("oldest preview was retained over the four-image limit".into());
    }
    Ok(())
}

/// A larger viewport replaces an undersized cached sample on either axis.
/// # Errors
/// Returns an invalid result raster or preview size mismatch.
#[test]
fn cached_preview_grows_to_cover_both_physical_axes() -> Result<(), String> {
    let mut cache = Cache::for_runtime(None);
    let frame = RgbImage::new(600, 400, vec![0.5; 600_usize * 400 * 3])?;
    for (viewport, expected) in [
        ([240, 80], [240, 160]),
        ([240, 220], [330, 220]),
        ([1200, 1000], [600, 400]),
    ] {
        let preview = cache.get(ImageKey::Result(0, false), viewport, || {
            Preview::new(&frame, viewport)
        })?;
        let size = preview.picture.size();
        if [size.width, size.height] != expected {
            return Err(format!("Expected raster {expected:?}, got {size:?}."));
        }
    }
    Ok(())
}

/// A filmstrip thumbnail retains image orientation and bounded RGB samples.
/// # Errors
/// Returns a sample, geometry or renderer-buffer mismatch.
#[test]
fn thumbnail_samples_a_real_wide_frame_with_bounded_storage() -> Result<(), String> {
    let width = 480;
    let height = 240;
    let mut samples = Vec::with_capacity(480_usize.saturating_mul(240).saturating_mul(3));
    for _ in 0..height {
        for x in 0..width {
            let sample = if x == 0 {
                [1.0, 0.0, 0.0]
            } else {
                [0.0, 0.0, 1.0]
            };
            samples.extend(sample);
        }
    }
    let frame = RgbImage::new(width, height, samples)?;
    let thumbnail = super::PreviewRaster::thumbnail(&frame)?.into_preview();
    if (thumbnail.width, thumbnail.height) != (480, 240) {
        return Err("A thumbnail must retain the native viewer geometry.".into());
    }
    let raster = thumbnail
        .picture
        .to_rgba8()
        .ok_or("Missing filmstrip thumbnail raster.")?;
    let first = raster
        .as_slice()
        .first()
        .ok_or("Missing thumbnail sample.")?;
    let last = raster
        .as_slice()
        .last()
        .ok_or("Missing thumbnail sample.")?;
    if (
        raster.width(),
        raster.height(),
        first.r,
        first.b,
        last.r,
        last.b,
    ) != (160, 80, 255, 0, 0, 255)
    {
        return Err(
            "The thumbnail lost real source samples, proportions, or its size limit.".into(),
        );
    }
    Ok(())
}
