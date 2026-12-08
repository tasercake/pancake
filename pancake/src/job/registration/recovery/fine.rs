//! Full-resolution translation witnesses for one recovered global map.

use crate::image_io::RgbImage;
use crate::job::quality::preview_luma;
use crate::registration::{Affine, Bounds};

/// Independent native-resolution samples retained without storing an original raster.
#[derive(Debug, Default)]
pub(in crate::job::registration) struct Landmarks {
    /// A three-by-three lattice of bounded regions in common-canvas coordinates.
    patches: Vec<Vec<Sample>>,
}

/// One pixel center and its original luminance.
#[derive(Debug)]
struct Sample {
    /// Position on the unwarped reference canvas.
    point: [f32; 2],
    /// Bilinear reference luma at the corresponding original point.
    luma: f64,
}

/// Distinguish agreement from conflicting observable geometry.
#[derive(Debug)]
pub(super) enum Verification {
    /// The fit stands, with a refined residual if enough tiles agreed.
    Refined(Affine),
    /// Independently observable parts of the image claimed different motion.
    Inconsistent,
}

impl Landmarks {
    /// Retain a fixed-size lattice from the full original where proxy reduction is substantial.
    /// # Errors
    /// Returns a canvas outside the registered coordinate range.
    pub(in crate::job::registration) fn capture(
        image: &RgbImage,
        canvas: Bounds,
        region: Option<[u8; 4]>,
    ) -> Result<Self, String> {
        let size = [canvas.width(), canvas.height()];
        if canvas.width().max(canvas.height()) <= 768 {
            return Ok(Self::default());
        }
        let original = Affine::IDENTITY.placed_source(size, [image.width(), image.height()])?;
        let [width, height] = size.map(|length| u16::try_from(length).map(f32::from));
        let width = width.map_err(|error| error.to_string())?;
        let height = height.map_err(|error| error.to_string())?;
        let [left, top, right, bottom] = region.unwrap_or([0, 0, 100, 100]).map(f32::from);
        let [region_width, region_height] = [
            (right - left) * width / 100.0,
            (bottom - top) * height / 100.0,
        ];
        let radius = 12.0_f32;
        if region_width < 8.0 * radius || region_height < 8.0 * radius {
            return Ok(Self::default());
        }
        let [origin_x, origin_y] = [left * width / 100.0, top * height / 100.0];
        let mut patches = Vec::new();
        for vertical in [0.17_f32, 0.5, 0.83] {
            for horizontal in [0.17_f32, 0.5, 0.83] {
                let center = [
                    horizontal.mul_add(region_width, origin_x),
                    vertical.mul_add(region_height, origin_y),
                ];
                let mut patch = Vec::new();
                for row in (-12_i16..=12).step_by(2) {
                    for column in (-12_i16..=12).step_by(2) {
                        let [cx, cy] = center;
                        let point = [cx + f32::from(column), cy + f32::from(row)];
                        let [px, py] = point;
                        let [u, v] = original.point(px, py);
                        if let Some(luma) = preview_luma(image, u, v) {
                            patch.push(Sample {
                                point,
                                luma: f64::from(luma),
                            });
                        }
                    }
                }
                if patch.len() >= 144 {
                    patches.push(patch);
                }
            }
        }
        Ok(Self { patches })
    }

    /// Fit a small residual independently in each informative region.
    /// # Errors
    /// Returns a nonfinite composition or an invalid source canvas.
    pub(super) fn verify(
        &self,
        image: &RgbImage,
        canvas: Bounds,
        proposal: Affine,
    ) -> Result<Verification, String> {
        let placement = Affine::IDENTITY.placed_source(
            [canvas.width(), canvas.height()],
            [image.width(), image.height()],
        )?;
        let mut observations = Vec::new();
        for patch in &self.patches {
            if let Some(estimate) = residual(patch, image, placement, proposal) {
                observations.push(estimate);
            }
        }
        if observations.len() < 3 {
            return Ok(Verification::Refined(proposal));
        }
        let median = |axis: fn([f32; 2]) -> f32| -> Result<f32, String> {
            let mut offsets = observations.iter().copied().map(axis).collect::<Vec<_>>();
            offsets.sort_by(f32::total_cmp);
            offsets
                .get(offsets.len() / 2)
                .copied()
                .ok_or_else(|| "Missing alignment witness.".into())
        };
        let [x, y] = [median(|[x, _]| x)?, median(|[_, y]| y)?];
        if observations
            .iter()
            .filter(|&&[u, v]| (u - x).abs().max((v - y).abs()) > 1.25)
            .count()
            > 1
        {
            return Ok(Verification::Inconsistent);
        }
        let translate = Affine::from_matrix([[1.0, 0.0, x], [0.0, 1.0, y]])?;
        Ok(Verification::Refined(translate.compose(proposal)?))
    }
}

/// Locally search an eight-pixel neighborhood without substituting a distant matching peak.
fn residual(
    patch: &[Sample],
    image: &RgbImage,
    placement: Affine,
    proposal: Affine,
) -> Option<[f32; 2]> {
    let mut best = (
        [0.0_f32; 2],
        score(patch, image, placement, proposal, [0.0; 2])?,
    );
    for step in [4.0_f32, 2.0, 1.0, 0.5, 0.25] {
        let ([x, y], _) = best;
        for dy in [-step, 0.0, step] {
            for dx in [-step, 0.0, step] {
                let offset = [x + dx, y + dy];
                if offset.into_iter().all(|value| value.abs() <= 8.0)
                    && let Some(quality) = score(patch, image, placement, proposal, offset)
                    && quality > best.1 + 0.000_2_f64
                {
                    best = (offset, quality);
                }
            }
        }
    }
    (best.1 >= 0.84).then_some(best.0)
}

/// Use gain-normalized luminance and require sufficient native texture in each patch.
fn score(
    patch: &[Sample],
    image: &RgbImage,
    placement: Affine,
    proposal: Affine,
    [dx, dy]: [f32; 2],
) -> Option<f64> {
    let mut count = 0_u16;
    let [
        mut sum_reference,
        mut sum_moving,
        mut sq_reference,
        mut sq_moving,
        mut cross,
    ] = [0.0_f64; 5];
    for sample in patch {
        let [x, y] = sample.point;
        let [u, v] = proposal.point(x, y);
        let [u, v] = placement.point(u + dx, v + dy);
        let Some(luma) = preview_luma(image, u, v).map(f64::from) else {
            continue;
        };
        let reference = sample.luma;
        count = count.saturating_add(1);
        sum_reference += reference;
        sum_moving += luma;
        sq_reference = reference.mul_add(reference, sq_reference);
        sq_moving = luma.mul_add(luma, sq_moving);
        cross = reference.mul_add(luma, cross);
    }
    let n = f64::from(count);
    if count < 144 {
        return None;
    }
    let reference_variance = (sq_reference - sum_reference * sum_reference / n) / n;
    let moving_variance = (sq_moving - sum_moving * sum_moving / n) / n;
    (reference_variance.min(moving_variance) >= 0.000_04).then(|| {
        ((cross - sum_reference * sum_moving / n) / n)
            / (reference_variance * moving_variance).sqrt()
    })
}

#[cfg(test)]
mod tests {
    use super::{Affine, Bounds, Landmarks, RgbImage, Verification};

    /// Sample a deterministic textured image with independently chosen row motion.
    /// # Errors
    /// Returns a raster error from the fixture.
    fn image(
        width: u16,
        height: u16,
        movement: impl Fn(u16) -> [f32; 2],
    ) -> Result<RgbImage, String> {
        let mut samples = Vec::new();
        for row in 0..height {
            let [dx, dy] = movement(row);
            for column in 0..width {
                let x = f32::from(column) - dx;
                let y = f32::from(row) - dy;
                let detail =
                    0.19_f32.mul_add(x, 0.035 * y).sin() + 0.24_f32.mul_add(y, 0.017 * x).sin();
                let sample = detail.mul_add(0.21, 0.5);
                samples.extend([sample; 3]);
            }
        }
        RgbImage::new(usize::from(width), usize::from(height), samples)
    }

    /// Detect incompatible local motion and refine an independently known translation.
    /// # Errors
    /// Returns incorrect native-resolution geometry or an invalid image.
    #[test]
    fn native_witnesses_check_several_parts_of_an_original() -> Result<(), String> {
        let [width, height] = [832_u16, 621];
        let canvas = Bounds::new(0, 0, usize::from(width), usize::from(height))?;
        let reference = image(width, height, |_| [0.0, 0.0])?;
        let landmarks = Landmarks::capture(&reference, canvas, None)?;
        let moving = image(width, height, |_| [2.5, -1.5])?;
        let Verification::Refined(map) = landmarks.verify(&moving, canvas, Affine::IDENTITY)?
        else {
            return Err("A uniform translation was reported as conflicting.".into());
        };
        let [x, y] = map.point(0.0, 0.0);
        if (x - 2.5).abs().max((y + 1.5).abs()) > 0.25 {
            return Err(format!(
                "The native witnesses lost the fine displacement: {map:?}"
            ));
        }
        let sheared = image(width, height, |row| {
            [if row < height / 2 { -3.0 } else { 3.0 }, 0.0]
        })?;
        if !matches!(
            landmarks.verify(&sheared, canvas, Affine::IDENTITY)?,
            Verification::Inconsistent
        ) {
            return Err("Conflicting branches were accepted as a single translation.".into());
        }
        Ok(())
    }
}
