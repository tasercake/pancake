//! Focus, coverage, and geometry suggestions on already registered photo data.

use num_traits::ToPrimitive as _;

use super::{Document, Donor, Mask, axes, mask, real};

/// Candidate score and the fraction of neighborhood with usable coverage.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Candidate {
    /// Original project donor ordinal.
    pub donor: Donor,
    /// Relative measure of the available detail for comparison within the same search.
    pub score: f32,
    /// Fraction from 0 to 1 with complete valid samples.
    pub coverage: f32,
}

impl Document {
    /// Rank the supplied donors using comparable local contrast and geometry.
    ///
    /// # Errors
    /// Rejects unavailable donor identifiers or an invalid query point.
    pub fn rank(
        &self,
        point: [f32; 2],
        donors: &[Donor],
        exposure: bool,
    ) -> Result<Vec<Candidate>, String> {
        let mut ranked = Vec::new();
        for &donor in donors {
            let mut score = 0.0_f32;
            let mut count = 0_u16;
            for dy in -4_i16..=4 {
                for dx in -4_i16..=4 {
                    let sample = [point[0] + f32::from(dx), point[1] + f32::from(dy)];
                    let Some(rgb) = self.donor_sample(donor, sample)? else {
                        continue;
                    };
                    let Some(contrast) = self.local_contrast(donor, sample)? else {
                        continue;
                    };
                    let value = luma(rgb);
                    let useful = if exposure {
                        (1.0 - 2.0_f32.mul_add(value, -1.0).abs()).max(0.0)
                    } else {
                        contrast
                    };
                    score += useful;
                    count = count.saturating_add(1);
                }
            }
            if count > 0 {
                ranked.push(Candidate {
                    donor,
                    score: score / 81.0,
                    coverage: f32::from(count) / 81.0,
                });
            }
        }
        ranked.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.donor.cmp(&b.donor)));
        Ok(ranked)
    }

    /// Estimate a small donor displacement using normalized local correlation.
    ///
    /// A flat neighborhood or a broad/tied peak yields no result.
    ///
    /// # Errors
    /// Returns an unavailable donor or invalid query.
    pub fn align_patch(&self, donor: Donor, point: [f32; 2]) -> Result<Option<[f32; 2]>, String> {
        let mut scores = Vec::with_capacity(169);
        for dy in -6_i16..=6 {
            for dx in -6_i16..=6 {
                let shift = [f32::from(dx), f32::from(dy)];
                if let Some(score) = self.correlation(donor, point, shift)? {
                    scores.push((shift, score));
                }
            }
        }
        scores.sort_by(|a, b| b.1.total_cmp(&a.1));
        let Some(&(peak, score)) = scores.first() else {
            return Ok(None);
        };
        let competitor = scores
            .iter()
            .find(|(shift, _)| (shift[0] - peak[0]).abs().max((shift[1] - peak[1]).abs()) > 1.0);
        if score < 0.65 || competitor.is_some_and(|other| score - other.1 < 0.015) {
            return Ok(None);
        }
        let offset = |before: f32, after: f32| {
            ((before - after) / 2.0_f32.mul_add(-score, before + after) * 0.5).clamp(-0.5, 0.5)
        };
        let score_at = |x: f32, y: f32| {
            scores
                .iter()
                .find(|(shift, _)| (shift[0] - x).abs() < 0.001 && (shift[1] - y).abs() < 0.001)
                .map_or(score, |entry| entry.1)
        };
        let [x, y] = peak;
        let px = offset(score_at(x - 1.0, y), score_at(x + 1.0, y));
        let py = offset(score_at(x, y - 1.0), score_at(x, y + 1.0));
        Ok(Some([
            x + if px.is_finite() { px } else { 0.0 },
            y + if py.is_finite() { py } else { 0.0 },
        ]))
    }

    /// Suggest a conservative mask in smooth, aligned background neighborhoods.
    ///
    /// # Errors
    /// Rejects a missing source, incompatible selection or mask allocation error.
    pub fn background(&self, donor: Donor, selection: &Mask) -> Result<Mask, String> {
        selection.validate(self.crop())?;
        let mut output = Mask::empty(self.crop());
        let Some(bounds) = selection.active_bounds() else {
            return Ok(output);
        };
        let (cols, rows) = axes(bounds);
        for y in rows {
            for x in cols.clone() {
                let alpha = mask::alpha(selection.at(x, y));
                if alpha == 0.0 {
                    continue;
                }
                let point = [real(x)?, real(y)?];
                let (Some(base), Some(source)) = (
                    self.local_contrast(0, point)?,
                    self.local_contrast(donor, point)?,
                ) else {
                    continue;
                };
                let (Some(a), Some(b)) = (
                    self.donor_sample(0, point)?,
                    self.donor_sample(donor, point)?,
                ) else {
                    continue;
                };
                let edge = base.max(source).mul_add(-20.0, 1.0).clamp(0.0, 1.0);
                let difference = (luma(a) - luma(b)).abs().mul_add(-3.0, 1.0).clamp(0.0, 1.0);
                output.set(x, y, mask::coverage(alpha * edge * difference))?;
            }
        }
        Ok(output)
    }

    /// Local mean difference, valid only with real samples on all sides.
    ///
    /// # Errors
    /// Returns a missing or unreadable donor.
    fn local_contrast(&self, donor: Donor, [x, y]: [f32; 2]) -> Result<Option<f32>, String> {
        let Some(center) = self.donor_sample(donor, [x, y])? else {
            return Ok(None);
        };
        let luminance = luma(center);
        let mut differences = 0.0;
        for point in [[x - 1.0, y], [x + 1.0, y], [x, y - 1.0], [x, y + 1.0]] {
            let Some(neighbor) = self.donor_sample(donor, point)? else {
                return Ok(None);
            };
            differences += (luma(neighbor) - luminance).abs();
        }
        Ok(Some(differences * 0.25))
    }

    /// Measure registration confidence over a small bounded, textured window.
    ///
    /// # Errors
    /// Returns an unavailable donor or an unrepresentable sample count.
    fn correlation(
        &self,
        donor: Donor,
        point: [f32; 2],
        shift: [f32; 2],
    ) -> Result<Option<f32>, String> {
        let mut pairs = Vec::with_capacity(81);
        for dy in -8_i16..=8 {
            for dx in -8_i16..=8 {
                let x = point[0] + f32::from(dx);
                let y = point[1] + f32::from(dy);
                if let Some(a) = self.donor_sample(0, [x, y])?
                    && let Some(b) = self.donor_sample(donor, [x + shift[0], y + shift[1]])?
                {
                    pairs.push([luma(a), luma(b)]);
                }
            }
        }
        let count = pairs
            .len()
            .to_f32()
            .ok_or("Alignment sample count is too large.")?;
        if count < 64.0 {
            return Ok(None);
        }
        let sums = pairs
            .iter()
            .copied()
            .fold([0.0, 0.0], |[a, b], [x, y]| [a + x, b + y]);
        let means = sums.map(|sum| sum / count);
        let [xx, yy, xy] = pairs
            .into_iter()
            .fold([0.0, 0.0, 0.0], |[xx, yy, xy], [a, b]| {
                let x = a - means[0];
                let y = b - means[1];
                [x.mul_add(x, xx), y.mul_add(y, yy), x.mul_add(y, xy)]
            });
        let norm = (xx * yy).sqrt();
        Ok((norm > 0.005).then_some(xy / norm))
    }
}

/// Luminance weighting used only to rank or align donor candidates.
fn luma([r, g, b]: [f32; 3]) -> f32 {
    r.mul_add(0.2126, g.mul_add(0.7152, b * 0.0722))
}
