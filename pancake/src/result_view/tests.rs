//! Known focus ordering, crop coordinates and circular reprojection.

use crate::{
    image_io::RgbImage,
    registration::{Bounds, Coverage},
};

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
        || pixels.get(6 * 768 + 583).is_none_or(|pixel| pixel[0] < 128)
        || pixels.get(6 * 768 + 581) != Some(&[0, 0, 0, 255])
        || pixels.get(6 * 768 + 584) != Some(&[0, 0, 0, 255])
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
        estimate.add_frame(index, &pixels, &Coverage::Full)?;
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
        .get_mut((10 * 21 + 10) * 3 + 1)
        .ok_or("Missing green sample")? = 1.0;
    let scene: Scene = depth.scene(&RgbImage::new(21, 21, samples)?, bounds)?;
    for (turn, position) in [(0.0, 10 * 21 + 7), (0.25, 9 * 21 + 8)] {
        let view = scene.wiggle(Wiggle::new(turn, 0.1, 0.5)?)?;
        if view.get(position).is_none_or(|pixel| pixel[0] < 128)
            || view.get(10 * 21 + 10).is_none_or(|pixel| pixel[1] < 240)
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
    estimate.add_frame(0, &[0.2; 8 * 6 * 3], &Coverage::Full)?;
    estimate.add_frame(1, &[0.7; 8 * 6 * 3], &Coverage::Full)?;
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
    if rendered.get(10) != Some(&near)
        || rendered.get(8).is_none_or(|pixel| pixel[0] < 128)
        || rendered.get(14) != Some(&far)
    {
        return Err(format!(
            "Reprojection lost the near edge or stretched it into a hole: {:?}",
            rendered.get(7..16)
        ));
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
    estimate.add_frame(0, &noise, &Coverage::Full)?;
    estimate.add_frame(1, &plain, &Coverage::Full)?;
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
        .wiggle(Wiggle::new(0.0, 0.0625, 0.5)?)?;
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
        estimate.add_frame(index, &pixels, &Coverage::Full)?;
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
    estimate.add_frame(0, &foreground, &Coverage::Full)?;
    estimate.add_frame(1, &vec![0.32; foreground.len()], &Coverage::Full)?;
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

/// Repeatable, dim focus detail should retain its position in a long sweep.
/// # Errors
/// Returns a checked raster or an incorrect depth for a dim textured surface.
#[test]
fn dim_repeatable_focus_stays_off_the_neutral_plane() -> Result<(), String> {
    let canvas = Bounds::new(0, 0, 48, 40)?;
    let mut estimator = DepthEstimator::new(canvas, 9)?;
    let mut fused = Vec::new();
    for (index, contrast) in [
        0.002, 0.004, 0.006, 0.004, 0.002, 0.001, 0.001, 0.001, 0.001,
    ]
    .into_iter()
    .enumerate()
    {
        let pixels: Vec<_> = (0_usize..48 * 40)
            .flat_map(|pixel| {
                let sign = if (pixel + pixel / 48).is_multiple_of(2) {
                    1.0
                } else {
                    -1.0
                };
                [f32::mul_add(sign, contrast, 0.07); 3]
            })
            .collect();
        estimator.add_frame(index, &pixels, &Coverage::Full)?;
        if index == 2 {
            fused = pixels;
        }
    }
    let (_, preview) = estimator
        .finish(&fused)?
        .preview(Bounds::new(0, 0, 48, 40)?)?;
    let level = preview.get(20 * 48 + 24).ok_or("Missing shadow depth.")?;
    if !(171..=211).contains(&level[0]) {
        return Err(format!(
            "Persistent focus in shadow moved toward the middle: {level:?}"
        ));
    }
    Ok(())
}

/// Texture that gets steadily sharper through the final frame belongs near the sweep endpoint.
/// # Errors
/// Returns a checked raster or an estimate that loses the supported endpoint.
#[test]
fn weak_focus_ramping_up_to_the_endpoint_stays_far() -> Result<(), String> {
    let canvas = Bounds::new(0, 0, 48, 40)?;
    let mut estimator = DepthEstimator::new(canvas, 9)?;
    let mut fused = Vec::new();
    for (index, contrast) in [
        0.001, 0.001, 0.001, 0.001, 0.0014, 0.002, 0.003, 0.0045, 0.006,
    ]
    .into_iter()
    .enumerate()
    {
        let pixels: Vec<_> = (0_usize..48 * 40)
            .flat_map(|pixel| {
                let sign = if (pixel + pixel / 48).is_multiple_of(2) {
                    1.0
                } else {
                    -1.0
                };
                [f32::mul_add(sign, contrast, 0.37); 3]
            })
            .collect();
        estimator.add_frame(index, &pixels, &Coverage::Full)?;
        fused = pixels;
    }
    let (_, preview) = estimator.finish(&fused)?.preview(canvas)?;
    let level = preview.get(20 * 48 + 24).ok_or("Missing endpoint depth.")?;
    if level[0] > 33 {
        return Err(format!(
            "The last focus plane moved toward the middle: {level:?}"
        ));
    }
    Ok(())
}

/// A look-at orbit holds the on-axis pivot while nearby points change perspective.
/// # Errors
/// Returns a checked raster or an incorrect stationary plane.
#[test]
fn only_the_on_axis_pivot_stays_fixed_during_perspective_rotation() -> Result<(), String> {
    let canvas = Bounds::new(0, 0, 101, 81)?;
    let samples = (0_usize..101 * 81)
        .flat_map(|pixel| {
            let x = pixel % 101;
            let y = pixel / 101;
            if (38..=42).contains(&y) && (81..=85).contains(&x) {
                [1.0, 0.0, 0.0]
            } else if x == 50 && y == 40 {
                [0.0, 1.0, 0.0]
            } else {
                [0.0; 3]
            }
        })
        .collect();
    let scene = DepthMap::from_grid(canvas, [1, 1], vec![0.5])?
        .scene(&RgbImage::new(101, 81, samples)?, canvas)?;
    let row_for = |turn| -> Result<Vec<usize>, String> {
        let frame = scene.wiggle(Wiggle::new(turn, 0.1, 0.5)?)?;
        let row = frame.get(40 * 101..41 * 101).ok_or("Missing pivot row.")?;
        if row.get(50).is_none_or(|pixel| pixel[1] < 248) {
            return Err("The selected center pivot moved.".into());
        }
        Ok(row
            .iter()
            .enumerate()
            .filter(|(_, pixel)| pixel[0] > 128)
            .map(|(x, _)| x)
            .collect())
    };
    let right = row_for(0.0)?;
    let left = row_for(0.5)?;
    if right
        .first()
        .zip(left.first())
        .is_none_or(|(a, b)| *a < b.saturating_add(2))
    {
        return Err(format!(
            "The pivot plane stayed rigidly translated: {right:?}, {left:?}"
        ));
    }
    Ok(())
}

/// Opposing phases reveal the same reconstructed reference-space background.
/// # Errors
/// Returns a render or background visibility mismatch.
#[test]
fn two_views_reveal_one_background_behind_a_thin_subject() -> Result<(), String> {
    let canvas = Bounds::new(0, 0, 129, 97)?;
    let foreground = |x, y| (62..=66).contains(&x) && (16..=80).contains(&y);
    let samples = (0_u16..97)
        .flat_map(|y| {
            (0_u16..129).flat_map(move |x| {
                if foreground(x, y) {
                    [1.0, 0.0, 0.0]
                } else {
                    [0.0, if x < 64 { 0.30 } else { 0.66 }, f32::from(y) / 106.0]
                }
            })
        })
        .collect();
    let values = (0_u16..97)
        .flat_map(|y| (0_u16..129).map(move |x| if foreground(x, y) { 0.0 } else { 1.0 }))
        .collect();
    let scene = DepthMap::from_grid(canvas, [129, 97], values)?
        .scene(&RgbImage::new(129, 97, samples)?, canvas)?;
    let clockwise = scene.wiggle(Wiggle::new(0.0, 0.095, 1.0)?)?;
    let counter = scene.wiggle(Wiggle::new(0.5, 0.095, 1.0)?)?;
    for y in [36, 48, 60] {
        let a = clockwise
            .get(y * 129 + 64)
            .ok_or("Missing first revealed patch.")?;
        let b = counter
            .get(y * 129 + 64)
            .ok_or("Missing second revealed patch.")?;
        if a[0] > 5
            || b[0] > 5
            || !(113..=132).contains(&a[1])
            || a[1].abs_diff(b[1]) > 5
            || a[2].abs_diff(b[2]) > 5
        {
            return Err(format!(
                "The reconstructed background changed sides: {a:?} and {b:?}"
            ));
        }
    }
    Ok(())
}

/// A low-detail patch enclosed by reliable samples belongs to their surface.
/// # Errors
/// Returns a checked raster or a spurious depth discontinuity inside a surface.
#[test]
fn weak_patch_keeps_the_surrounding_noncentral_depth() -> Result<(), String> {
    let canvas = Bounds::new(0, 0, 90, 64)?;
    let mut estimator = DepthEstimator::new(canvas, 9)?;
    let mut fused = Vec::new();
    for (index, contrast) in [0.02, 0.14, 0.30, 0.17, 0.06, 0.01, 0.01, 0.01, 0.01]
        .into_iter()
        .enumerate()
    {
        let pixels = (0_usize..90 * 64)
            .flat_map(|index| {
                let x = index % 90;
                let y = index / 90;
                let value = if (24..66).contains(&x) && (15..49).contains(&y) {
                    0.18
                } else if (x + y).is_multiple_of(2) {
                    0.62 + contrast
                } else {
                    0.62 - contrast
                };
                [value; 3]
            })
            .collect::<Vec<_>>();
        estimator.add_frame(index, &pixels, &Coverage::Full)?;
        if index == 2 {
            fused = pixels;
        }
    }
    let (_, preview) = estimator.finish(&fused)?.preview(canvas)?;
    let patch = preview.get(32 * 90 + 45).ok_or("Missing shaded patch.")?;
    if !(172..=211).contains(&patch[0]) {
        return Err(format!(
            "Missing evidence created an isolated mid-depth patch: {patch:?}"
        ));
    }
    Ok(())
}

/// A rippling weak signal should not split an otherwise coherent focus surface.
/// # Errors
/// Returns a checked raster or a false localized depth discontinuity.
#[test]
fn unstable_weak_curves_do_not_dimple_a_supported_surface() -> Result<(), String> {
    let canvas = Bounds::new(0, 0, 84, 64)?;
    let mut estimate = DepthEstimator::new(canvas, 15)?;
    let mut fused = Vec::new();
    for (frame, smooth) in [
        0.001, 0.001, 0.001, 0.001, 0.001, 0.001, 0.001, 0.002, 0.003, 0.005, 0.009, 0.006, 0.003,
        0.002, 0.001,
    ]
    .into_iter()
    .enumerate()
    {
        let unstable = [
            0.001, 0.009, 0.012, 0.002, 0.006, 0.002, 0.006, 0.001, 0.006, 0.002, 0.008, 0.002,
            0.006, 0.002, 0.001,
        ];
        let contrast = *unstable.get(frame).ok_or("Missing unstable focus trace.")?;
        let pixels = (0_usize..84 * 64)
            .flat_map(|pixel| {
                let x = pixel % 84;
                let y = pixel / 84;
                let strength = if (32..52).contains(&x) && (20..44).contains(&y) {
                    contrast
                } else {
                    smooth
                };
                let sign: f32 = if (x + y).is_multiple_of(2) { 1.0 } else { -1.0 };
                [sign.mul_add(strength, 0.23); 3]
            })
            .collect::<Vec<_>>();
        estimate.add_frame(frame, &pixels, &Coverage::Full)?;
        if frame == 10 {
            fused = pixels;
        }
    }
    let (_, preview) = estimate.finish(&fused)?.preview(canvas)?;
    let clipped = preview.get(32 * 84 + 42).ok_or("Missing patch depth.")?;
    let surface = preview
        .get(32 * 84 + 68)
        .ok_or("Missing stable surface depth.")?;
    if clipped[0].abs_diff(surface[0]) > 32 {
        return Err(format!(
            "Unstable detail pulled the surface forward: {clipped:?} vs {surface:?}"
        ));
    }
    Ok(())
}

/// A subpixel foreground edge should share coverage with a visible rear surface.
/// # Errors
/// Returns a checked raster or an opaque one-pixel fringe.
#[test]
fn a_fractional_antenna_edge_does_not_become_an_opaque_fringe() -> Result<(), String> {
    let canvas = Bounds::new(0, 0, 65, 33)?;
    let colors = (0_usize..65 * 33)
        .map(|pixel| {
            if pixel % 65 == 32 {
                [255, 0, 0, 255]
            } else {
                [0, 0, 255, 255]
            }
        })
        .collect();
    let values = (0_usize..65 * 33)
        .map(|pixel| if pixel % 65 == 32 { 0.0 } else { 0.75 })
        .collect();
    let scene = DepthMap::from_grid(canvas, [65, 33], values)?.scene_from_colors(canvas, colors)?;
    let frame = scene.wiggle(Wiggle::new(0.0, 0.039, 0.75)?)?;
    let Some(row) = frame.get(16 * 65..17 * 65) else {
        return Err("Missing antenna row.".into());
    };
    if !row.iter().any(|pixel| pixel[0] > 30 && pixel[2] > 30) {
        return Err("The fractional foreground edge became fully opaque.".into());
    }
    Ok(())
}

/// A broad surface can have a repeatable endpoint despite noisy local traces.
/// # Errors
/// Returns a checked raster or a background incorrectly anchored to the pivot.
#[test]
fn spatial_agreement_recovers_a_noisy_late_surface() -> Result<(), String> {
    let canvas = Bounds::new(0, 0, 84, 64)?;
    let mut estimate = DepthEstimator::new(canvas, 33)?;
    let mut fused = Vec::new();
    for frame in 0_usize..33 {
        let pixels = (0_usize..84 * 64)
            .flat_map(|pixel| {
                let x = pixel % 84;
                let y = pixel / 84;
                let contrast = match frame {
                    29 => 0.0030,
                    30 => 0.0040,
                    31 => 0.0054,
                    32 => 0.0070,
                    _ if (frame + x / 12 + y / 12).is_multiple_of(2) => 0.0022,
                    _ => 0.0009,
                };
                let sign: f32 = if (x + y).is_multiple_of(2) { 1.0 } else { -1.0 };
                [sign.mul_add(contrast, 0.32); 3]
            })
            .collect::<Vec<_>>();
        estimate.add_frame(frame, &pixels, &Coverage::Full)?;
        if frame == 32 {
            fused = pixels;
        }
    }
    let (_, preview) = estimate.finish(&fused)?.preview(canvas)?;
    let surface = preview
        .get(32 * 84 + 42)
        .ok_or("Missing diffuse surface.")?;
    if surface[0] > 51 {
        return Err(format!(
            "The supported late surface remained near the pivot: {surface:?}"
        ));
    }
    Ok(())
}
