//! Test whether independently textured parts of the pair support original placement.

use super::Thumbnail;

/// Average disjoint blocks before measuring motion so fine defocus does not dominate.
const BLOCK: usize = 8;

/// Return paired low-frequency samples in the common proxy coordinates.
fn means(image: &Thumbnail) -> Vec<f64> {
    let width = usize::from(image.extent.width);
    let columns = width / BLOCK;
    let mut result = Vec::new();
    for band in image.pixels.chunks_exact(width.saturating_mul(BLOCK)) {
        let start = result.len();
        result.resize(start.saturating_add(columns), 0.0_f64);
        for row in band.chunks_exact(width) {
            for (sum, pixels) in result
                .iter_mut()
                .skip(start)
                .zip(row.as_chunks::<BLOCK>().0)
            {
                *sum += pixels.iter().map(|&sample| f64::from(sample)).sum::<f64>() / 64.0_f64;
            }
        }
    }
    result
}

/// Translation normal equation and residual across one independent image quadrant.
#[derive(Default)]
struct Motion {
    /// Horizontal gradient energy.
    xx: f64,
    /// Product of the horizontal and vertical gradients.
    xy: f64,
    /// Vertical gradient energy.
    yy: f64,
    /// Brightness residual projected on the horizontal gradient.
    xr: f64,
    /// Brightness residual projected on the vertical gradient.
    yr: f64,
    /// Total squared change after averaging.
    residual: f64,
}

impl Motion {
    /// Accumulate symmetric gradient evidence at a corresponding pair of cells.
    const fn observe(&mut self, x: f64, y: f64, residual: f64) {
        self.xx = x.mul_add(x, self.xx);
        self.xy = x.mul_add(y, self.xy);
        self.yy = y.mul_add(y, self.yy);
        self.xr = x.mul_add(residual, self.xr);
        self.yr = y.mul_add(residual, self.yr);
        self.residual = residual.mul_add(residual, self.residual);
    }

    /// Reject weak, one-dimensional, displaced, and poorly matching structure.
    fn stationary(&self, tolerance: f64) -> bool {
        let energy = self.xx + self.yy;
        let determinant = self.xx.mul_add(self.yy, -self.xy * self.xy);
        if energy < 0.001_f64
            || determinant < 0.02_f64 * energy * energy
            || self.residual > 0.09_f64 * energy
        {
            return false;
        }
        let dx = self.yy.mul_add(self.xr, -self.xy * self.yr);
        let dy = self.xx.mul_add(self.yr, -self.xy * self.xr);
        dx.hypot(dy) < determinant * tolerance
    }
}

/// Verify subpixel agreement in all four quadrants on two-axis landmarks.
pub(super) fn agrees(fixed: &Thumbnail, moving: &Thumbnail) -> bool {
    if fixed.extent != moving.extent
        || fixed.canvas != moving.canvas
        || fixed.support.is_some()
        || moving.support.is_some()
    {
        return false;
    }
    let columns = usize::from(fixed.extent.width) / BLOCK;
    let rows = usize::from(fixed.extent.height) / BLOCK;
    if columns < 12 || rows < 12 {
        return false;
    }
    let reference = means(fixed);
    let source = means(moving);
    let mut quadrants: [Motion; 4] = std::array::from_fn(|_| Motion::default());
    let paired_rows = reference
        .windows(columns.saturating_mul(3))
        .step_by(columns)
        .zip(source.windows(columns.saturating_mul(3)).step_by(columns));
    for (y, (a, b)) in paired_rows.enumerate() {
        let (at, rest) = a.split_at(columns);
        let (am, ab) = rest.split_at(columns);
        let (bt, rest) = b.split_at(columns);
        let (bm, bb) = rest.split_at(columns);
        let gradients = am.windows(3).zip(bm.windows(3));
        let vertical = at.iter().zip(ab).zip(bt.iter().zip(bb)).skip(1);
        for (x, ((a, b), ((at, ab), (bt, bb)))) in gradients.zip(vertical).enumerate() {
            let ([al, ac, ar], [bl, bc, br]) = (a, b) else {
                continue;
            };
            let quadrant = usize::from(y.saturating_add(1) >= rows / 2)
                .saturating_mul(2)
                .saturating_add(usize::from(x.saturating_add(1) >= columns / 2));
            if let Some(region) = quadrants.get_mut(quadrant) {
                region.observe(
                    ((ar - al) + (br - bl)) * 0.25,
                    ((ab - at) + (bb - bt)) * 0.25,
                    bc - ac,
                );
            }
        }
    }
    let scale = (f64::from(fixed.extent.width) / f64::from(fixed.canvas.width))
        .min(f64::from(fixed.extent.height) / f64::from(fixed.canvas.height));
    quadrants
        .iter()
        .all(|region| region.stationary(0.5 * scale / 8.0))
}

#[cfg(test)]
mod tests {
    use super::{Thumbnail, agrees};

    /// Constant pixels, one-directional texture, and partial coverage cannot prove stationarity.
    /// # Errors
    /// Returns invalid fixture dimensions or acceptance without independent structure.
    #[test]
    fn flat_lines_and_partial_coverage_do_not_establish_placement() -> Result<(), String> {
        let constant = Thumbnail::from_test_luma([160, 128], |_, _| 0.25)?;
        let stripes = Thumbnail::from_test_luma([160, 128], |x, _| (f32::from(x) * 0.08).cos())?;
        let mut cropped = Thumbnail::from_test_luma([160, 128], |x, y| {
            (f32::from(x) * 0.1).sin() + (f32::from(y) * 0.13).cos()
        })?;
        cropped.support = Some([4.0, 4.0, 140.0, 110.0]);
        if [&constant, &stripes, &cropped]
            .into_iter()
            .any(|image| agrees(image, image))
        {
            return Err("Missing two-axis support for stationary placement.".to_owned());
        }
        Ok(())
    }
}
