//! Recover perspective from spatially distributed, independently matched patches.

use super::{Affine, Model, Thumbnail};
use crate::registration::{Bounds, Transform};

mod native;

#[expect(
    clippy::redundant_pub_crate,
    reason = "the registration job shares this item without exposing it as a public API"
)]
pub(crate) use native::FineDetail;

/// The reported map and its held-out error.
#[derive(Clone, Copy, Debug)]
#[expect(
    clippy::redundant_pub_crate,
    reason = "the registration job shares this item without exposing it as a public API"
)]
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
#[derive(Debug)]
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
#[expect(
    clippy::redundant_pub_crate,
    reason = "the registration job shares this item without exposing it as a public API"
)]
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
    let search = if proxy_seed == Affine::IDENTITY {
        (24, 3)
    } else {
        (9, 2)
    };
    let matches = collect(reference, source, proxy_seed, center, span, search);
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

/// Fit a chosen model on independently observed regions of the shared scene.
/// # Errors
/// Returns invalid normalized coordinates or a singular map.
#[expect(
    clippy::redundant_pub_crate,
    reason = "the registration job shares this item without exposing it as a public API"
)]
pub(crate) fn fit_supported(
    reference: &Thumbnail,
    source: &Thumbnail,
    model: Model,
) -> Result<Option<PerspectiveFit>, String> {
    if model == Model::Translation {
        return supported_translation(reference, source);
    }
    supported_affine(reference, source, Affine::IDENTITY, (24, 3))
}

/// Fit an affine within the requested search radius and check independent cells.
/// # Errors
/// Returns invalid normalized coordinates or a singular map.
#[expect(
    clippy::many_single_char_names,
    reason = "the equations use conventional homogeneous matrix and coordinate notation"
)]
pub(super) fn supported_affine(
    reference: &Thumbnail,
    source: &Thumbnail,
    seed: Affine,
    search: (i16, u16),
) -> Result<Option<PerspectiveFit>, String> {
    let w = f32::from(reference.extent.width);
    let h = f32::from(reference.extent.height);
    let side = w.max(h) * 0.5;
    let center = [0.5_f32.mul_add(w, -0.5), 0.5_f32.mul_add(h, -0.5)];
    let span = f64::from(side);
    let matches = collect(reference, source, seed, center, span, search);
    let training = matches
        .iter()
        .copied()
        .filter(|m| !m.held_out)
        .collect::<Vec<_>>();
    let held_out = matches
        .iter()
        .copied()
        .filter(|m| m.held_out)
        .collect::<Vec<_>>();
    if training.len() < 6 || held_out.len() < 3 || quadrants(&training) < 3 {
        return Ok(None);
    }
    let Some(initial) = solve(training.iter().copied(), 6) else {
        return Ok(None);
    };
    let observed = training.len();
    let accepted = training
        .into_iter()
        .filter(|&m| residual(initial, m) * span <= 1.45_f64)
        .collect::<Vec<_>>();
    if accepted.len() < 6
        || accepted.len().saturating_mul(3) < observed.saturating_mul(2)
        || quadrants(&accepted) < 3
    {
        return Ok(None);
    }
    let Some(parameters) = solve(accepted.into_iter(), 6) else {
        return Ok(None);
    };
    let mut verification = held_out
        .iter()
        .map(|&m| residual(parameters, m) * span)
        .collect::<Vec<_>>();
    verification.sort_unstable_by(f64::total_cmp);
    let Some(&median) = verification.get(verification.len() / 2) else {
        return Ok(None);
    };
    if median > 0.85_f64
        || verification
            .iter()
            .filter(|&&error| error < 1.5_f64)
            .count()
            .saturating_mul(3)
            < verification.len().saturating_mul(2)
    {
        return Ok(None);
    }
    let [a, b, dx, c, d, dy, ..] = parameters.map(finite_float);
    let coords = Affine::from_matrix([[side, 0.0, center[0]], [0.0, side, center[1]]])?;
    let raw = Affine::from_matrix([[a, b, dx], [c, d, dy]])?;
    let proxy_map = coords.compose(raw)?.compose(coords.inverse()?)?;
    let lifted = super::change_extent(proxy_map, reference.extent, reference.canvas)?;
    let coordinates = super::Coordinates::new(reference.canvas);
    let affine =
        coordinates.convert(Model::Affine, coordinates.parameters(Model::Affine, lifted))?;
    Ok(
        super::is_plausible(affine, coordinates).then_some(PerspectiveFit {
            map: affine.into(),
            confidence: finite_float(f64::mul_add(median, -0.5, 1.0)),
        }),
    )
}

/// Recover a single translation supported by independent patches despite occlusion.
/// # Errors
/// Returns a nonfinite or unsupported mapped grid.
fn supported_translation(
    reference: &Thumbnail,
    source: &Thumbnail,
) -> Result<Option<PerspectiveFit>, String> {
    let Some(grid) = SharedGrid::new(reference, source) else {
        return Ok(None);
    };
    let Some((forward, confidence)) = grid.translation(reference, source, [0.0, 0.0], 24, 3) else {
        return Ok(None);
    };
    let reciprocal = forward.map(|value| -value);
    let Some((back, reverse_confidence)) = grid.translation(source, reference, reciprocal, 3, 1)
    else {
        return Ok(None);
    };
    if (back[0] - reciprocal[0]).hypot(back[1] - reciprocal[1]) > 0.45 {
        return Ok(None);
    }
    let proxy = Affine::from_matrix([[1.0, 0.0, forward[0]], [0.0, 1.0, forward[1]]])?;
    let lifted = super::change_extent(proxy, reference.extent, reference.canvas)?;
    let coordinates = super::Coordinates::new(reference.canvas);
    Ok(
        super::is_plausible(lifted, coordinates).then_some(PerspectiveFit {
            map: lifted.into(),
            confidence: confidence.min(reverse_confidence),
        }),
    )
}

/// Prefer one conflicting map only when both directions favor it on shared anchor cells.
#[expect(
    clippy::redundant_pub_crate,
    reason = "the registration job shares this item without exposing it as a public API"
)]
pub(crate) fn prefer_reference_map(
    anchor: &Thumbnail,
    source: &Thumbnail,
    candidates: [Transform; 2],
) -> Option<usize> {
    let grid = SharedGrid::new(anchor, source)?;
    let small = [
        usize::from(anchor.extent.width),
        usize::from(anchor.extent.height),
    ];
    let full = [
        usize::from(anchor.canvas.width),
        usize::from(anchor.canvas.height),
    ];
    let down = Transform::affine(Affine::IDENTITY.rescale_source(full, small).ok()?);
    let up = Transform::affine(Affine::IDENTITY.rescale_source(small, full).ok()?);
    let [first, second] = candidates.map(|map| down.compose(map).ok()?.compose(up).ok());
    let [first, second] = [first?, second?];
    let forward = grid.preferred(anchor, source, [first, second])?;
    let reverse = grid.preferred(
        source,
        anchor,
        [first.inverse().ok()?, second.inverse().ok()?],
    )?;
    (forward == reverse).then_some(forward)
}

/// One fixed matching lattice inside the support common to both inputs.
struct SharedGrid {
    /// Top-left and dimensions of the shared lattice in proxy pixels.
    area: [f32; 4],
}

impl SharedGrid {
    /// Determine where both inputs have genuine source data.
    fn new(reference: &Thumbnail, source: &Thumbnail) -> Option<Self> {
        let [x, y, right, bottom] = reference.valid();
        let [u, v, source_right, source_bottom] = source.valid();
        let [left, top] = [x.max(u), y.max(v)];
        let width = right.min(source_right) - left;
        let height = bottom.min(source_bottom) - top;
        (width >= 12.0 && height >= 12.0).then_some(Self {
            area: [left, top, width, height],
        })
    }

    /// Pair each textured cell with its fixed position and held-out assignment.
    fn patches(
        &self,
        image: &Thumbnail,
        seed: Affine,
    ) -> impl Iterator<Item = (usize, [f32; 2], Template)> {
        let [left, top, width, height] = self.area;
        (0_u16..6).flat_map(move |row| {
            (0_u16..7).filter_map(move |column| {
                let point = [
                    (left + (f32::from(column) + 0.5) * width / 7.0).round(),
                    (top + (f32::from(row) + 0.5) * height / 6.0).round(),
                ];
                let (fixed, template) =
                    choose_patch(image, seed, point, [width / 32.0, height / 32.0])?;
                let fold = usize::from(row.saturating_add(column.saturating_mul(2)) % 3);
                Some((fold, fixed, template))
            })
        })
    }

    /// Compare the same measured colors in both candidates on reserved cells.
    fn preferred(
        &self,
        fixed: &Thumbnail,
        moving: &Thumbnail,
        maps: [Transform; 2],
    ) -> Option<usize> {
        let [left, top, width, height] = self.area;
        let center = [0.5_f32.mul_add(width, left), 0.5_f32.mul_add(height, top)];
        let mut cells = self
            .patches(fixed, Affine::IDENTITY)
            .filter(|(fold, ..)| *fold == 0)
            .filter_map(|(_, [x, y], template)| {
                let [a, b] = maps.map(|map| {
                    template.score(
                        &|u, v| {
                            let [sx, sy] = map.point(u, v)?;
                            moving.sample(sx, sy)
                        },
                        x,
                        y,
                    )
                });
                let a = a?;
                let b = b?;
                let quadrant = u32::from(x >= center[0])
                    .saturating_add(u32::from(y >= center[1]).saturating_mul(2));
                Some((a - b, [a, b], 1_u8.wrapping_shl(quadrant)))
            })
            .collect::<Vec<_>>();
        if cells.len() < 8 {
            return None;
        }
        cells.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        let &(advantage, _, _) = cells.get(cells.len() / 2)?;
        if advantage.abs() < 0.0015 {
            return None;
        }
        let winner = usize::from(advantage.is_sign_negative());
        let mut quadrants = 0_u8;
        let supported = cells
            .iter()
            .filter(|(margin, scores, quadrant)| {
                let agrees = scores.get(winner).is_some_and(|&score| {
                    let improvement = margin * advantage.signum();
                    score >= 0.9 && improvement >= (0.25 * (1.0 - score)).max(0.0005)
                });
                if agrees {
                    quadrants |= *quadrant;
                }
                agrees
            })
            .count();
        (supported.saturating_mul(3) >= cells.len().saturating_mul(2)
            && quadrants.count_ones() >= 3)
            .then_some(winner)
    }

    /// Search against a median of locally normalized cells, then verify reserved cells.
    fn translation(
        &self,
        fixed: &Thumbnail,
        moving: &Thumbnail,
        guess: [f32; 2],
        radius: i16,
        stride: u16,
    ) -> Option<([f32; 2], f32)> {
        let (held, training): (Vec<_>, Vec<_>) = self
            .patches(fixed, Affine::IDENTITY)
            .partition(|(fold, ..)| *fold == 0);
        if training.len() < 8 || held.len() < 5 {
            return None;
        }
        let score = |patches: &[(usize, [f32; 2], Template)], dx, dy| {
            let mut scores = [0.0_f32; 42];
            for ((_, [x, y], template), out) in patches.iter().zip(&mut scores) {
                *out = template
                    .score(&|x, y| moving.sample(x, y), x + dx, y + dy)
                    .unwrap_or(-1.0);
            }
            let scores = scores.get_mut(..patches.len())?;
            let middle = scores.len() / 2;
            if middle == 0 {
                return None;
            }
            let (_, &mut median, upper) = scores.select_nth_unstable_by(middle, f32::total_cmp);
            let quarter = upper.len() / 2;
            let (_, &mut upper_quartile, _) = upper.select_nth_unstable_by(quarter, f32::total_cmp);
            Some(0.75_f32.mul_add(median, 0.25 * upper_quartile))
        };
        let search = Search {
            guess,
            radius,
            stride,
        };
        let ([dx, dy], confidence) = search.find(|dx, dy| score(&training, dx, dy))?;
        let validation = score(&held, dx, dy)?;
        let baseline = score(&held, 0.0, 0.0)?;
        (validation >= 0.89 && validation - baseline >= 0.003)
            .then_some(([dx, dy], confidence.min(validation)))
    }
}

/// One match per grid cell. Reject flat patches and ambiguous reverse matches.
fn collect(
    reference: &Thumbnail,
    source: &Thumbnail,
    seed: Affine,
    center: [f32; 2],
    span: f64,
    (radius, stride): (i16, u16),
) -> Vec<Match> {
    let Some(grid) = SharedGrid::new(reference, source) else {
        return Vec::new();
    };
    let mut matches = Vec::new();
    let reverse = seed.inverse().unwrap_or(Affine::IDENTITY);
    let normalized = |[x, y]: [f32; 2]| {
        [
            f64::from(x - center[0]) / span,
            f64::from(y - center[1]) / span,
        ]
    };
    for (fold, fixed, template) in grid.patches(reference, seed) {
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
            held_out: fold == 0,
        });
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
        Self::read(&|x, y| image.sample(x, y), map, [x, y])
    }

    /// Read a template from a proxy or a bounded native window.
    fn read(
        sample: &impl Fn(f32, f32) -> Option<f32>,
        map: Affine,
        [x, y]: [f32; 2],
    ) -> Option<Self> {
        let [u, v] = map.point(x, y);
        let mut offsets = [[0.0; 2]; 25];
        let mut samples = [0.0; 25];
        for ([dx, dy], (offset, value)) in patch_offsets().zip(offsets.iter_mut().zip(&mut samples))
        {
            *value = sample(x + dx, y + dy)?;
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
    fn score(&self, sample: &impl Fn(f32, f32) -> Option<f32>, x: f32, y: f32) -> Option<f32> {
        let mut sum = 0.0_f32;
        let mut squares = 0.0_f32;
        let mut shared = 0.0_f32;
        for ([dx, dy], fixed) in self.offsets.into_iter().zip(self.samples) {
            let value = sample(x + dx, y + dy)?;
            sum += value;
            squares = value.mul_add(value, squares);
            shared = value.mul_add(fixed, shared);
        }
        let spread = (-sum / 25.0).mul_add(sum, squares);
        (spread > 0.000_004).then(|| shared / (spread * self.variance).sqrt())
    }
}

/// Lattice of the 25 measured positions within each matching window.
fn patch_offsets() -> impl Iterator<Item = [f32; 2]> {
    (-2_i16..=2).flat_map(|row| {
        (-2_i16..=2).map(move |column| [f32::from(column) * 2.0, f32::from(row) * 2.0])
    })
}

/// A structure tensor on the local sample grid rejects unoriented lines.
fn texture(samples: &[f32; 25]) -> [f32; 3] {
    let mut tensor = [0.0; 3];
    for (stripe, next) in samples
        .as_chunks::<5>()
        .0
        .iter()
        .zip(samples.as_chunks::<5>().0.iter().skip(1))
    {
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
        self.sample_best(&|x, y| image.sample(x, y), template)
    }

    /// Locate a measured patch on either sampling lattice.
    fn sample_best(
        &self,
        sample: &impl Fn(f32, f32) -> Option<f32>,
        template: &Template,
    ) -> Option<([f32; 2], f32)> {
        self.find(|x, y| template.score(sample, x, y))
    }

    /// Refine the strongest unambiguous candidate on the requested score lattice.
    fn find(&self, score: impl Fn(f32, f32) -> Option<f32>) -> Option<([f32; 2], f32)> {
        let [x, y] = self.guess;
        let offsets =
            (self.radius.saturating_neg()..=self.radius).step_by(usize::from(self.stride));
        let trials = offsets
            .clone()
            .flat_map(|dy| offsets.clone().map(move |dx| (dx, dy)));
        let center = score(x, y);
        let mut best = ([x, y], center.unwrap_or(-1.0));
        let mut scores = Vec::new();
        for (dx, dy) in trials {
            let at = [x + f32::from(dx), y + f32::from(dy)];
            let measured = if dx == 0 && dy == 0 {
                center
            } else {
                score(at[0], at[1])
            };
            if let Some(score) = measured {
                scores.push((at, score));
                if score > best.1 {
                    best = (at, score);
                }
            }
        }
        for step in [1.5_f32, 0.75, 0.375, 0.1875, 0.093_75, 0.046_875] {
            let [x, y] = best.0;
            for dy in [-step, 0.0, step] {
                for dx in [-step, 0.0, step] {
                    if dx == 0.0 && dy == 0.0 {
                        continue;
                    }
                    if let Some(score) = score(x + dx, y + dy)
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
#[expect(
    clippy::many_single_char_names,
    reason = "the equations use conventional homogeneous matrix and coordinate notation"
)]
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
    let tolerance = 1.45_f64 / span;
    for _ in 0_i32..128_i32 {
        let mut chosen = std::collections::BTreeSet::new();
        for _ in 0_i32..12_i32 {
            rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let index = usize::try_from(rng >> 8_i32)
                .ok()?
                .checked_rem(training.len())?;
            let _inserted = chosen.insert(index);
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
    let agreeing = held_out
        .iter()
        .filter(|(error, _)| *error < 1.2_f64)
        .count();
    held_out.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let median = held_out.get(held_out.len() / 2)?.0;
    held_out.sort_unstable_by(|a, b| a.1.total_cmp(&b.1));
    let simpler = held_out.get(held_out.len() / 2)?.1;
    if agreeing.saturating_mul(3) < validation.len().saturating_mul(2)
        || median > 0.75_f64
        || simpler - median < 0.18_f64
        || median > simpler * 0.65_f64
    {
        return None;
    }
    let [a, b, c, d, e, f, p, q] = projective;
    let rows = [[a, b, c], [d, e, f], [p, q, 1.0_f64]];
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
            let quadrant =
                u8::from(x >= 0.0_f64).saturating_add(2_u8.saturating_mul(u8::from(y >= 0.0_f64)));
            mask | 1_u8.wrapping_shl(u32::from(quadrant))
        })
        .count_ones()
}

/// Normalize coordinate error in the image plane, with singular rays rejected.
#[expect(
    clippy::many_single_char_names,
    reason = "the equations use conventional homogeneous matrix and coordinate notation"
)]
fn residual([a, b, c, d, e, f, p, q]: [f64; 8], m: Match) -> f64 {
    let [x, y] = m.fixed;
    let [u, v] = m.moving;
    let w = p.mul_add(x, q.mul_add(y, 1.0));
    if w <= 0.1_f64 {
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
            [x, y, 1.0_f64, 0.0_f64, 0.0_f64, 0.0_f64, -u * x, -u * y, u],
            [0.0_f64, 0.0_f64, 0.0_f64, x, y, 1.0_f64, -v * x, -v * y, v],
        ];
        for row in rows {
            for (line, value) in matrix.iter_mut().zip(row).take(terms) {
                for (entry, factor) in line.iter_mut().zip(row) {
                    *entry = (m.agreement * value).mul_add(factor, *entry);
                }
            }
        }
    }
    solve_matrix(matrix, terms)
}

/// Solve an assembled normal equation with pivoting and finite-result checks.
pub(super) fn solve_matrix(mut matrix: [[f64; 9]; 8], terms: usize) -> Option<[f64; 8]> {
    for column in 0..terms {
        let pivot = (column..terms).max_by(|&a, &b| {
            let value = |row| entry(&matrix, row, column).unwrap_or_default().abs();
            value(a).total_cmp(&value(b))
        })?;
        let scale = entry(&matrix, pivot, column)?;
        if scale.abs() < 1e-8_f64 {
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
    let mut result = [0.0_f64; 8];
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
const fn finite_float(value: f64) -> f32 {
    value as f32
}

#[cfg(test)]
mod tests {
    /// A stationary patch needs one score at its central coordinate.
    /// # Errors
    /// Returns an incorrect match or a repeated evaluation of the same center.
    #[test]
    fn stationary_patch_scores_its_center_once() -> Result<(), String> {
        let visits = std::cell::Cell::new(0_u32);
        let search = super::Search {
            guess: [5.0, 8.0],
            radius: 2,
            stride: 1,
        };
        let found = search.find(|x, y| {
            let distance = (x - 5.0).hypot(y - 8.0);
            if distance == 0.0 {
                visits.set(visits.get().saturating_add(1));
            }
            Some(1.0 - distance)
        });
        if found != Some(([5.0, 8.0], 1.0)) || visits.get() != 1 {
            return Err(format!(
                "Found {found:?} after {} center evaluations.",
                visits.get()
            ));
        }
        Ok(())
    }
}
