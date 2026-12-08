//! Recover perspective from spatially distributed, independently matched patches.

use super::{Affine, Thumbnail};
use crate::registration::{Bounds, Transform};

/// The reported map and its held-out error.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PerspectiveFit {
    /// Reference canvas to the normalized moving canvas.
    pub(crate) map: Transform,
    /// Photometric and geometric agreement across the tested cells.
    pub(crate) confidence: f32,
}

/// Matching locations on a jointly observable portion of a pair.
#[derive(Clone, Copy)]
struct Match {
    /// Fixed image coordinates, centered and scaled while solving.
    fixed: [f64; 2],
    /// Independently localized target coordinates.
    moving: [f64; 2],
    /// Patch correlation.
    agreement: f64,
    /// Hold one out of every three cells out of estimation.
    held_out: bool,
}

/// Coordinates and samples for a single matching window.
struct Template {
    /// Offsets of the moving samples relative to each candidate center.
    offsets: [[f32; 2]; 25],
    /// Zero-mean source luminance at the same offsets.
    samples: [f32; 25],
    /// Sum of squared source samples.
    variance: f32,
}

/// Candidate search grid established by the current global seed.
struct Search {
    /// Central predicted moving coordinate.
    guess: [f32; 2],
    /// Width of the local search on either side of the guess.
    radius: i16,
    /// Step of the first, integer-coordinate pass.
    stride: u16,
}

/// General perspective requires a measurable improvement over an affine fit.
/// # Errors
/// Returns an invalid normalized grid or unaddressable transform.
pub(crate) fn fit(
    reference: &Thumbnail,
    source: &Thumbnail,
    seed: Affine,
) -> Result<Option<PerspectiveFit>, String> {
    let width = f32::from(reference.extent.width);
    let height = f32::from(reference.extent.height);
    let side = width.max(height);
    let center = [0.5_f32.mul_add(width, -0.5), 0.5_f32.mul_add(height, -0.5)];
    let span = f64::from(side * 0.5);
    let small = [
        usize::from(reference.extent.width),
        usize::from(reference.extent.height),
    ];
    let full = [
        usize::from(reference.canvas.width),
        usize::from(reference.canvas.height),
    ];
    let down = Affine::IDENTITY.rescale_source(full, small)?;
    let up = Affine::IDENTITY.rescale_source(small, full)?;
    let proxy_seed = down.compose(seed)?.compose(up)?;
    let matches = collect(reference, source, proxy_seed, [width, height], center, span);
    let Some((rows, confidence)) = consensus(&matches, span) else {
        return Ok(None);
    };
    let normalized = Transform::projective(rows)?;
    let origin = Affine::from_matrix([[side * 0.5, 0.0, center[0]], [0.0, side * 0.5, center[1]]])?;
    let map = Transform::affine(up.compose(origin)?)
        .compose(normalized)?
        .compose(Transform::affine(origin.inverse()?.compose(down)?))?
        .validate_canvas(Bounds::new(0, 0, full[0], full[1])?)?;
    Ok(Some(PerspectiveFit { map, confidence }))
}

/// One match per grid cell. Reject flat patches and ambiguous reverse matches.
fn collect(
    reference: &Thumbnail,
    source: &Thumbnail,
    seed: Affine,
    [width, height]: [f32; 2],
    center: [f32; 2],
    span: f64,
) -> Vec<Match> {
    let mut matches = Vec::new();
    let reverse = seed.inverse().unwrap_or(Affine::IDENTITY);
    let (radius, stride) = if seed == Affine::IDENTITY {
        (24, 3)
    } else {
        (9, 2)
    };
    let normalized = |[x, y]: [f32; 2]| {
        [
            f64::from(x - center[0]) / span,
            f64::from(y - center[1]) / span,
        ]
    };
    for row in 0_u16..6 {
        for column in 0_u16..7 {
            let center = [
                ((f32::from(column) + 0.5) * width / 7.0).round(),
                ((f32::from(row) + 0.5) * height / 6.0).round(),
            ];
            let Some((fixed, template)) =
                choose_patch(reference, seed, center, [width / 32.0, height / 32.0])
            else {
                continue;
            };
            let guess = seed.point(fixed[0], fixed[1]);
            let search = Search {
                guess,
                radius,
                stride,
            };
            let Some((moving, agreement)) = search.locate(source, &template) else {
                continue;
            };
            let Some(back) = Template::new(source, reverse, moving) else {
                continue;
            };
            let reverse_search = Search {
                guess: fixed,
                radius: 2,
                stride: 1,
            };
            let Some((again, _)) = reverse_search.locate(reference, &back) else {
                continue;
            };
            if (again[0] - fixed[0]).hypot(again[1] - fixed[1]) > 0.9 {
                continue;
            }
            matches.push(Match {
                fixed: normalized(fixed),
                moving: normalized(moving),
                agreement: f64::from(agreement),
                held_out: row.saturating_add(column.saturating_mul(2)) % 3 == 0,
            });
        }
    }
    matches
}

/// Keep a strong two-axis patch within the cell's local neighborhood.
fn choose_patch(
    image: &Thumbnail,
    map: Affine,
    [x, y]: [f32; 2],
    [dx, dy]: [f32; 2],
) -> Option<([f32; 2], Template)> {
    [
        [x, y],
        [x - dx, y - dy],
        [x + dx, y - dy],
        [x - dx, y + dy],
        [x + dx, y + dy],
    ]
    .into_iter()
    .filter_map(|at| {
        let at = at.map(f32::round);
        Template::new(image, map, at).map(|template| (at, template))
    })
    .max_by(|(_, a), (_, b)| a.variance.total_cmp(&b.variance))
}

impl Template {
    /// Read a measured patch and carry the coarse map's orientation into correlation.
    fn new(image: &Thumbnail, map: Affine, [x, y]: [f32; 2]) -> Option<Self> {
        let [u, v] = map.point(x, y);
        let mut offsets = [[0.0; 2]; 25];
        let mut samples = [0.0; 25];
        for ((dx, dy), (offset, value)) in (-2_i16..=2)
            .flat_map(|row| {
                (-2_i16..=2).map(move |col| (f32::from(col) * 2.0, f32::from(row) * 2.0))
            })
            .zip(offsets.iter_mut().zip(&mut samples))
        {
            *value = image.sample(x + dx, y + dy)?;
            let [sx, sy] = map.point(x + dx, y + dy);
            *offset = [sx - u, sy - v];
        }
        let mean = samples.iter().sum::<f32>() / 25.0;
        for value in &mut samples {
            *value -= mean;
        }
        let variance = samples.iter().map(|v| v * v).sum::<f32>();
        let [xx, xy, yy] = texture(&samples);
        let determinant = xx.mul_add(yy, -xy * xy);
        (variance > 0.000_004 && determinant > 0.014 * (xx + yy).powi(2)).then_some(Self {
            offsets,
            samples,
            variance,
        })
    }

    /// Normalize gain and bias separately per patch before comparing evidence.
    fn score(&self, image: &Thumbnail, x: f32, y: f32) -> Option<f32> {
        let mut sum = 0.0_f32;
        let mut squares = 0.0_f32;
        let mut shared = 0.0_f32;
        for ([dx, dy], fixed) in self.offsets.into_iter().zip(self.samples) {
            let value = image.sample(x + dx, y + dy)?;
            sum += value;
            squares = value.mul_add(value, squares);
            shared = value.mul_add(fixed, shared);
        }
        let spread = (-sum / 25.0).mul_add(sum, squares);
        (spread > 0.000_004).then(|| shared / (spread * self.variance).sqrt())
    }
}

/// A structure tensor on the local sample grid rejects unoriented lines.
fn texture(samples: &[f32; 25]) -> [f32; 3] {
    let mut tensor = [0.0; 3];
    for (stripe, next) in samples.chunks_exact(5).zip(samples.chunks_exact(5).skip(1)) {
        for ((&a, &b), &c) in stripe.iter().zip(stripe.iter().skip(1)).zip(next) {
            let (dx, dy) = (b - a, c - a);
            let [xx, xy, yy] = tensor;
            tensor = [dx.mul_add(dx, xx), dx.mul_add(dy, xy), dy.mul_add(dy, yy)];
        }
    }
    tensor
}

impl Search {
    /// Search distinct basins, then refine the winning basin to a sixteenth of a pixel.
    fn locate(&self, image: &Thumbnail, template: &Template) -> Option<([f32; 2], f32)> {
        let [x, y] = self.guess;
        let offsets = (-self.radius..=self.radius).step_by(usize::from(self.stride));
        let trials = offsets.clone().flat_map(|dy| {
            offsets
                .clone()
                .map(move |dx| [x + f32::from(dx), y + f32::from(dy)])
        });
        let mut best = ([x, y], template.score(image, x, y).unwrap_or(-1.0));
        let mut scores = Vec::new();
        for at in trials {
            if let Some(score) = template.score(image, at[0], at[1]) {
                scores.push((at, score));
                if score > best.1 {
                    best = (at, score);
                }
            }
        }
        for step in [1.5_f32, 0.75, 0.375, 0.1875, 0.09375, 0.046875] {
            let [x, y] = best.0;
            for dy in [-step, 0.0, step] {
                for dx in [-step, 0.0, step] {
                    if let Some(score) = template.score(image, x + dx, y + dy)
                        && score > best.1
                    {
                        best = ([x + dx, y + dy], score);
                    }
                }
            }
        }
        let ambiguous = scores.into_iter().any(|([u, v], score)| {
            (best.0[0] - u).hypot(best.0[1] - v) >= 4.5 && score > best.1 - 0.004
        });
        (best.1 >= 0.88 && !ambiguous).then_some(best)
    }
}

/// Fit deterministic hypotheses, then verify their distributed held-out improvement.
fn consensus(matches: &[Match], span: f64) -> Option<([[f32; 3]; 3], f32)> {
    let training = matches
        .iter()
        .copied()
        .filter(|m| !m.held_out)
        .collect::<Vec<_>>();
    let validation = matches
        .iter()
        .copied()
        .filter(|m| m.held_out)
        .collect::<Vec<_>>();
    if training.len() < 9 || validation.len() < 4 {
        return None;
    }
    let mut rng = 94587_u32;
    let mut best = Vec::new();
    let tolerance = 1.45 / span;
    for _ in 0..128 {
        let mut chosen = std::collections::BTreeSet::new();
        for _ in 0..12 {
            rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let _inserted = chosen.insert(usize::try_from(rng >> 8).ok()? % training.len());
            if chosen.len() == 4 {
                break;
            }
        }
        let trials = chosen
            .into_iter()
            .filter_map(|index| training.get(index).copied());
        let Some(model) = solve(trials, 8) else {
            continue;
        };
        let inliers = training
            .iter()
            .copied()
            .filter(|m| residual(model, *m) < tolerance)
            .collect::<Vec<_>>();
        if inliers.len() > best.len() {
            best = inliers;
        }
        if best.len() == training.len() {
            break;
        }
    }
    if best.len() < 8
        || best.len().saturating_mul(3) < training.len().saturating_mul(2)
        || quadrants(&best) < 4
    {
        return None;
    }
    let affine = solve(best.iter().copied(), 6)?;
    let projective = solve(best.iter().copied(), 8)?;
    let mut held_out = validation
        .iter()
        .map(|&m| (residual(projective, m) * span, residual(affine, m) * span))
        .collect::<Vec<_>>();
    let agreeing = held_out.iter().filter(|(error, _)| *error < 1.2).count();
    held_out.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let median = held_out.get(held_out.len() / 2)?.0;
    held_out.sort_unstable_by(|a, b| a.1.total_cmp(&b.1));
    let simpler = held_out.get(held_out.len() / 2)?.1;
    if agreeing.saturating_mul(3) < validation.len().saturating_mul(2)
        || median > 0.75
        || simpler - median < 0.18
        || median > simpler * 0.65
    {
        return None;
    }
    let [a, b, c, d, e, f, p, q] = projective;
    let rows = [[a, b, c], [d, e, f], [p, q, 1.0]];
    Some((
        rows.map(|row| row.map(finite_float)),
        finite_float((1.0 - median / 2.0).clamp(0.0, 1.0)),
    ))
}

/// Count the independent quadrants represented by the accepted constraints.
fn quadrants(matches: &[Match]) -> u32 {
    matches
        .iter()
        .fold(0_u8, |mask, m| {
            let [x, y] = m.fixed;
            let quadrant = u8::from(x >= 0.0) + 2 * u8::from(y >= 0.0);
            mask | (1_u8 << quadrant)
        })
        .count_ones()
}

/// Normalize coordinate error in the image plane, with singular rays rejected.
fn residual([a, b, c, d, e, f, p, q]: [f64; 8], m: Match) -> f64 {
    let [x, y] = m.fixed;
    let [u, v] = m.moving;
    let w = p.mul_add(x, q.mul_add(y, 1.0));
    if w <= 0.1 {
        return f64::INFINITY;
    }
    (a.mul_add(x, b.mul_add(y, c)) / w - u).hypot(d.mul_add(x, e.mul_add(y, f)) / w - v)
}

/// Solve the weighted normal equations for a normalized affine or projective model.
fn solve(matches: impl Iterator<Item = Match>, terms: usize) -> Option<[f64; 8]> {
    let mut matrix = [[0.0_f64; 9]; 8];
    for m in matches {
        let [x, y] = m.fixed;
        let [u, v] = m.moving;
        let rows = [
            [x, y, 1.0, 0.0, 0.0, 0.0, -u * x, -u * y, u],
            [0.0, 0.0, 0.0, x, y, 1.0, -v * x, -v * y, v],
        ];
        for row in rows {
            for (line, value) in matrix.iter_mut().zip(row).take(terms) {
                for (entry, factor) in line.iter_mut().zip(row) {
                    *entry = (m.agreement * value).mul_add(factor, *entry);
                }
            }
        }
    }
    for column in 0..terms {
        let pivot = (column..terms).max_by(|&a, &b| {
            let value = |row| entry(&matrix, row, column).unwrap_or_default().abs();
            value(a).total_cmp(&value(b))
        })?;
        let scale = entry(&matrix, pivot, column)?;
        if scale.abs() < 1e-8 {
            return None;
        }
        matrix.swap(column, pivot);
        let line = matrix.get_mut(column)?;
        for value in line.iter_mut() {
            *value /= scale;
        }
        let normalized = *line;
        for (index, other) in matrix.iter_mut().enumerate().take(terms) {
            if column != index {
                let scale = -*other.get(column)?;
                for (target, value) in other.iter_mut().zip(normalized) {
                    *target = scale.mul_add(value, *target);
                }
            }
        }
    }
    let mut result = [0.0; 8];
    for (value, row) in result.iter_mut().zip(matrix).take(terms) {
        let target = row.last()?;
        if !target.is_finite() {
            return None;
        }
        *value = *target;
    }
    Some(result)
}

/// Read one element of the fixed-size, checked solver matrix.
fn entry(matrix: &[[f64; 9]; 8], row: usize, col: usize) -> Option<f64> {
    matrix.get(row)?.get(col).copied()
}

/// Narrow validated geometry and scores, with final map validation at admission.
#[expect(
    clippy::as_conversions,
    reason = "the fit is verified again in its f32 representation"
)]
#[expect(
    clippy::cast_possible_truncation,
    reason = "applied transforms use checked f32 coordinates"
)]
fn finite_float(value: f64) -> f32 {
    value as f32
}
