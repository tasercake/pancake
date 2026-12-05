//! Known focus ordering, crop coordinates and circular reprojection.

use crate::{image_io::RgbImage, registration::Bounds};

use super::{DepthEstimator, DepthMap, Scene, Wiggle};

/// Full-size motion preserves a single native pixel in the selected crop.
///
/// # Errors
///
/// Returns a raster or native geometry mismatch.
#[test]
fn wiggle_moves_native_detail_at_full_crop_resolution() -> Result<(), String> {
    let canvas = Bounds::new(0, 0, 832, 20)?;
    let crop = Bounds::new(32, 4, 768, 12)?;
    let mut samples = vec![0.0; 768 * 12 * 3];
    *samples
        .get_mut((6 * 768 + 401) * 3)
        .ok_or("Missing red sample")? = 1.0;
    let image = RgbImage::new(768, 12, samples)?;
    let depth = DepthMap {
        canvas,
        size: [2, 2],
        values: vec![0.75, 0.25, 0.75, 0.25],
    };
    let scene = depth.scene(&image, crop)?;
    let pixels = scene.wiggle(Wiggle::new(0.0, 0.0625, 0.75)?)?;
    if scene.dimensions() != [768, 12]
        || pixels.len() != 768 * 12
        || pixels.get(6 * 768 + 377) != Some(&[255, 0, 0, 255])
        || pixels.get(6 * 768 + 376) != Some(&[0, 0, 0, 255])
    {
        return Err("The moving crop lost its full-size dimensions or single-pixel detail.".into());
    }
    Ok(())
}

/// Independently focus the two halves of the image at opposite ends of the bracket.
///
/// # Errors
///
/// Returns a depth, crop or rendering error.
#[test]
fn ordered_focus_evidence_survives_the_result_crop() -> Result<(), String> {
    let canvas = Bounds::new(0, 0, 24, 16)?;
    let mut estimate = DepthEstimator::new(canvas, 2)?;
    for index in 0..2 {
        let mut pixels = Vec::new();
        for y in 0..canvas.height() {
            for x in 0..canvas.width() {
                let sharp = (x < 12) == (index == 0);
                let value = if !sharp {
                    0.5
                } else if x.saturating_add(y) % 2 == 0 {
                    0.2
                } else {
                    0.8
                };
                pixels.extend([value; 3]);
            }
        }
        estimate.add_frame(index, &pixels)?;
    }
    let depth = estimate.finish(&vec![0.5; 24 * 16 * 3])?;
    let crop = Bounds::new(12, 0, 10, 12)?;
    let (size, grayscale) = depth.preview(crop)?;
    if size != [10, 12] || grayscale.get(54).is_none_or(|pixel| pixel[0] >= 40) {
        return Err("The far half did not stay dark after cropping to the right.".into());
    }
    Ok(())
}

/// A point on the pivot stays fixed, and a foreground point moves along both axes.
///
/// # Errors
///
/// Returns a checked raster or position mismatch.
#[test]
fn circular_reprojection_preserves_the_selected_depth_at_both_axes() -> Result<(), String> {
    let bounds = Bounds::new(0, 0, 21, 21)?;
    let mut depths = vec![0.5; 21 * 21];
    *depths.get_mut(10 * 21 + 8).ok_or("Missing near sample")? = 0.0;
    let depth = DepthMap {
        canvas: bounds,
        size: [21, 21],
        values: depths,
    };
    let mut samples = vec![0.0; 21 * 21 * 3];
    *samples
        .get_mut((10 * 21 + 8) * 3)
        .ok_or("Missing red sample")? = 1.0;
    *samples
        .get_mut((10 * 21 + 15) * 3 + 1)
        .ok_or("Missing green sample")? = 1.0;
    let scene: Scene = depth.scene(&RgbImage::new(21, 21, samples)?, bounds)?;
    for (turn, position) in [(0.0, 10 * 21 + 7), (0.25, 9 * 21 + 8)] {
        let view = scene.wiggle(Wiggle::new(turn, 0.1, 0.5)?)?;
        if view.get(position) != Some(&[255, 0, 0, 255])
            || view.get(10 * 21 + 15) != Some(&[0, 255, 0, 255])
        {
            return Err("Circular motion moved the pivot or misplaced a foreground sample.".into());
        }
    }
    Ok(())
}

/// A stack with no focus evidence falls back to a stable neutral depth.
///
/// # Errors
///
/// Returns a checked raster or false parallax.
#[test]
fn uniform_bracket_stays_on_the_middle_plane() -> Result<(), String> {
    let canvas = Bounds::new(0, 0, 8, 6)?;
    let mut estimate = DepthEstimator::new(canvas, 2)?;
    estimate.add_frame(0, &[0.2; 8 * 6 * 3])?;
    estimate.add_frame(1, &[0.7; 8 * 6 * 3])?;
    let image = RgbImage::new(8, 6, vec![0.2; 8 * 6 * 3])?;
    let (_, pixels) = estimate.finish(image.samples())?.preview(canvas)?;
    if pixels.iter().any(|&p| p != [128, 128, 128, 255]) {
        return Err("A flat bracket predicted spurious depth.".into());
    }
    Ok(())
}

/// The foreground wins an overlap and the background fills the opened gap.
///
/// # Errors
///
/// Returns a checked parameter or visibility mismatch.
#[test]
fn wiggle_handles_overlap_and_disocclusion() -> Result<(), String> {
    let far = [0, 255, 0, 255];
    let near = [255, 0, 0, 255];
    let canvas = Bounds::new(0, 0, 21, 1)?;
    let foreground = 8_usize..=12;
    let samples = (0_usize..21)
        .flat_map(|x| {
            if foreground.contains(&x) {
                [1.0, 0.0, 0.0]
            } else {
                [0.0, 1.0, 0.0]
            }
        })
        .collect();
    let depth = DepthMap {
        canvas,
        size: [21, 1],
        values: (0_usize..21)
            .map(|x| if foreground.contains(&x) { 0.0 } else { 1.0 })
            .collect(),
    };
    let scene = depth.scene(&RgbImage::new(21, 1, samples)?, canvas)?;
    let rendered = scene.wiggle(Wiggle::new(0.0, 0.1, 0.0)?)?;
    if rendered.get(8) != Some(&near) || rendered.get(14) != Some(&far) {
        return Err("Reprojection lost the near edge or stretched it into a hole.".into());
    }
    if scene.wiggle(Wiggle::new(0.5, 0.0, 0.9)?)? != scene.colors
        || Wiggle::new(0.0, 0.2, 0.5).is_ok()
        || Wiggle::new(0.0, 0.05, f32::NAN).is_ok()
    {
        return Err("Wiggle did not enforce its preview parameter range.".into());
    }
    Ok(())
}

/// Sampling a fractional crop at viewer size preserves its original depth cells.
/// # Errors
/// Returns a sampling or native resolution boundary mismatch.
#[test]
fn depth_preview_uses_requested_crop_resolution() -> Result<(), String> {
    let depth = DepthMap {
        canvas: Bounds::new(0, 0, 1_200, 800)?,
        size: [2, 2],
        values: vec![0.0, 1.0, 0.0, 1.0],
    };
    let crop = Bounds::new(300, 100, 600, 500)?;
    let pixels = depth.preview_at(crop, [540, 450])?;
    if pixels.len() != 540 * 450
        || pixels.first() != Some(&[255, 255, 255, 255])
        || pixels.last() != Some(&[0, 0, 0, 255])
    {
        return Err("The viewer-sized depth preview lost its crop or depth samples.".into());
    }
    for size in [[0, 450], [601, 500], [600, 501]] {
        if depth.preview_at(crop, size).is_ok() {
            return Err("The depth preview accepted a raster outside the crop.".into());
        }
    }
    if depth
        .preview_at(Bounds::new(1_200, 0, 2, 2)?, [1, 1])
        .is_ok()
    {
        return Err("The depth preview accepted a crop outside the original canvas.".into());
    }
    Ok(())
}
