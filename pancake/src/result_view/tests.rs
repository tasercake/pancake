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
        .get_mut((6 * 768 + 610) * 3)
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
        || pixels.get(6 * 768 + 586) != Some(&[255, 0, 0, 255])
        || pixels.get(6 * 768 + 585) != Some(&[0, 0, 0, 255])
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

/// Move the true RGB silhouette when the depth lattice straddles its boundary.
/// # Errors
/// Returns a raster error or foreground color left behind by a depth cell.
#[test]
fn depth_boundary_follows_the_native_silhouette() -> Result<(), String> {
    let canvas = Bounds::new(0, 0, 48, 8)?;
    let image = RgbImage::new(
        48,
        8,
        (0_usize..48 * 8)
            .flat_map(|index| {
                if index % 48 < 27 {
                    [1.0, 0.0, 0.0]
                } else {
                    [0.0, 1.0, 0.0]
                }
            })
            .collect(),
    )?;
    let depth = DepthMap {
        canvas,
        size: [4, 1],
        values: vec![0.25, 0.25, 0.75, 0.75],
    };
    let rendered = depth
        .scene(&image, canvas)?
        .wiggle(Wiggle::new(0.0, 1.0 / 12.0, 0.75)?)?;
    if rendered.get(3 * 48 + 24) != Some(&[255, 0, 0, 255])
        || rendered.get(3 * 48 + 26) != Some(&[0, 255, 0, 255])
    {
        return Err("the projected edge followed a grid column instead of the subject".into());
    }
    Ok(())
}

/// Weak pixel fluctuations do not create a foreground or background plane.
/// # Errors
/// Returns faulty estimation or a nonneutral depth from sub-code-value noise.
#[test]
fn weak_focus_evidence_does_not_move_an_untextured_surface() -> Result<(), String> {
    let canvas = Bounds::new(0, 0, 20, 12)?;
    let mut estimate = DepthEstimator::new(canvas, 2)?;
    let noise = (0_usize..20 * 12)
        .flat_map(|index| {
            let offset = if (index + index / 20) % 2 == 0 {
                0.001
            } else {
                -0.001
            };
            [0.4 + offset; 3]
        })
        .collect::<Vec<_>>();
    let plain = vec![0.4; noise.len()];
    estimate.add_frame(0, &noise)?;
    estimate.add_frame(1, &plain)?;
    let (_, preview) = estimate.finish(&plain)?.preview(canvas)?;
    if !preview.iter().all(|&color| color == [128, 128, 128, 255]) {
        return Err("faint noise alone predicted confident focus depth".into());
    }
    Ok(())
}

/// An intermediate one-half-pixel pose interpolates native color continuously.
/// # Errors
/// Returns projection errors or pixel-quantized motion.
#[test]
fn wiggle_interpolates_subpixel_motion() -> Result<(), String> {
    let canvas = Bounds::new(0, 0, 20, 10)?;
    let mut rgb = vec![0.0; 20 * 10 * 3];
    *rgb.get_mut((5 * 20 + 10) * 3).ok_or("Missing red sample")? = 1.0;
    let depth = DepthMap {
        canvas,
        size: [1, 1],
        values: vec![1.0],
    };
    let image = RgbImage::new(20, 10, rgb)?;
    let output = depth
        .scene(&image, canvas)?
        .wiggle(Wiggle::new(0.0, 0.05, 0.5)?)?;
    for x in [10, 11] {
        if !output
            .get(5 * 20 + x)
            .is_some_and(|color| (126..=129).contains(&color[0]))
        {
            return Err(
                "half a pixel of motion did not divide the red sample between its neighbors".into(),
            );
        }
    }
    Ok(())
}

/// Opening a gap beside a near surface extends the varying farther background.
/// # Errors
/// Returns render errors, stretched scanlines, or foreground leakage into the gap.
#[test]
fn disocclusion_retains_background_variation() -> Result<(), String> {
    let canvas = Bounds::new(0, 0, 128, 24)?;
    let foreground = 44..84;
    let pixels = (0_u16..24)
        .flat_map(|y| {
            (0_u16..128).flat_map({
                let foreground = foreground.clone();
                move |x| {
                    if foreground.contains(&x) {
                        [1.0, 0.0, 0.0]
                    } else {
                        [0.0, f32::from(x) / 128.0, f32::from(y) / 24.0]
                    }
                }
            })
        })
        .collect();
    let depth = DepthMap {
        canvas,
        size: [128, 24],
        values: (0_usize..24)
            .flat_map(|_| (0..128).map(|x| if foreground.contains(&x) { 0.0 } else { 1.0 }))
            .collect(),
    };
    let scene = depth.scene(&RgbImage::new(128, 24, pixels)?, canvas)?;
    let view = scene.wiggle(Wiggle::new(0.0, 0.1, 0.0)?)?;
    let interior = view
        .get(12 * 128 + 85..12 * 128 + 95)
        .ok_or("Missing disocclusion")?;
    if interior
        .iter()
        .any(|color| color[0] != 0 || color[3] != 255)
        || interior.windows(2).all(|pair| pair.first() == pair.last())
    {
        return Err("the gap became a scanline streak or inherited foreground color".into());
    }
    Ok(())
}

/// A weak focus peak on a dark mark should not bend the surrounding surface.
/// # Errors
/// Returns invalid focus evidence or exaggerated depth on the mark.
#[test]
fn weak_pigment_detail_inherits_the_surrounding_plane() -> Result<(), String> {
    let canvas = Bounds::new(0, 0, 72, 48)?;
    let mut estimate = DepthEstimator::new(canvas, 3)?;
    let mut fused = Vec::new();
    for index in 0..3 {
        let pixels = (0_usize..72 * 48)
            .flat_map(|pixel| {
                let x = pixel % 72;
                let y = pixel / 72;
                let dark_mark = (20..52).contains(&x) && (10..38).contains(&y);
                let (albedo, contrast) = if dark_mark {
                    (0.13, if index == 2 { 0.0085 } else { 0.0025 })
                } else {
                    (0.68, if index == 1 { 0.10 } else { 0.015 })
                };
                let sign: f32 = if x.saturating_add(y).is_multiple_of(2) {
                    1.0
                } else {
                    -1.0
                };
                [sign.mul_add(contrast, albedo); 3]
            })
            .collect::<Vec<_>>();
        estimate.add_frame(index, &pixels)?;
        if index == 1 {
            fused = pixels;
        }
    }
    let (_, gray) = estimate.finish(&fused)?.preview(canvas)?;
    let mark = gray
        .get(24 * 72 + 36)
        .ok_or("The center of the dark mark is missing.")?;
    let &[luma, _, _, _] = mark;
    if !(109..=147).contains(&luma) {
        return Err(format!(
            "the weak dark mark moved off the surrounding focus plane: {mark:?}"
        ));
    }
    Ok(())
}

/// A narrow subject should retain depth without pulling an unsupported backdrop forward.
/// # Errors
/// Returns invalid focus evidence or depth leakage into a flat backdrop.
#[test]
fn a_thin_subject_does_not_set_depth_for_the_flat_backdrop() -> Result<(), String> {
    let canvas = Bounds::new(0, 0, 128, 64)?;
    let foreground = (0_usize..128 * 64)
        .flat_map(|index| {
            let (x, y) = (index % 128, index / 128);
            let contrast = if (58..70).contains(&x) {
                if x.saturating_add(y).is_multiple_of(2) {
                    0.24
                } else {
                    -0.24
                }
            } else {
                0.0
            };
            [0.32 + contrast; 3]
        })
        .collect::<Vec<_>>();
    let mut estimate = DepthEstimator::new(canvas, 2)?;
    estimate.add_frame(0, &foreground)?;
    estimate.add_frame(1, &vec![0.32; foreground.len()])?;
    let (_, gray) = estimate.finish(&foreground)?.preview(canvas)?;
    let &[subject, _, _, _] = gray.get(32 * 128 + 64).ok_or("Missing subject depth.")?;
    let &[backdrop, _, _, _] = gray.get(32 * 128 + 94).ok_or("Missing backdrop depth.")?;
    if subject < 185 || backdrop > 154 {
        return Err(format!(
            "the foreground attracted backdrop depth: {subject}, {backdrop}"
        ));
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
