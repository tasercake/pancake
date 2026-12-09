//! Coherent focus evidence and bounded whole-pixel composition.

use cubecl::{prelude::*, std::tensor::TensorHandle};

use super::super::buffers::covered;
use filter::context_coefficients;
use kernel::composite;

use super::{FocusState, ImageShape, Submission, elementwise, reflect, upload};

mod filter;

/// Coefficients and radius of Parfait's broad evidence footprint.
#[derive(Debug)]
pub(super) struct Context {
    /// Normalized taper that extends reliable focus evidence through a defocus skirt.
    coefficients: TensorHandle,
    /// Radius of the wide stencil in pixels.
    radius: usize,
}

impl Context {
    /// Bound the context on large focus windows and keep it wider than the local window.
    pub(super) const fn width(local_window: u16) -> u16 {
        let radius = local_window.saturating_mul(8).saturating_add(40);
        // Upper bound limits the cost of a pass at full resolution.
        let capped = if radius < 80 { radius } else { 80 };
        capped.saturating_mul(2).saturating_add(1)
    }

    /// Upload the reusable contextual stencil.
    pub(super) fn new(client: &Client, local_window: u16) -> Self {
        let window = Self::width(local_window);
        let radius = window / 2;
        Self {
            coefficients: upload(client, &context_coefficients(window)),
            radius: usize::from(radius),
        }
    }

    /// Produce coherent focus weights and accumulate this frame on the existing stream.
    pub(super) fn submit(
        &self,
        state: &FocusState,
        shape: ImageShape,
        frame: &TensorHandle,
        coverage: Option<&TensorHandle>,
        local_radius: usize,
        submission: Submission,
    ) {
        let client = &state.client;
        let (groups, dim) = elementwise(client, shape.area);
        let coverage = || coverage.map(|mask| mask.clone().binding().into_buffer_arg());
        coherent_energy::launch(
            client,
            groups.clone(),
            dim,
            frame.clone().into_arg(),
            state.energy.clone().into_arg(),
            coverage().into(),
            shape.width,
            shape.height,
            self.radius / 2,
        );
        filter::direct::launch(
            client,
            groups.clone(),
            dim,
            state.energy.clone().into_arg(),
            state.coefficients.clone().into_arg(),
            state.weights.clone().into_arg(),
            shape.width,
            shape.height,
            local_radius,
            true,
            false,
        );
        filter::launch(
            client,
            [shape.width, shape.height],
            &state.energy,
            &self.coefficients,
            &state.luma,
            self.radius,
            true,
        );
        filter::launch(
            client,
            [shape.width, shape.height],
            &state.luma,
            &self.coefficients,
            &state.energy,
            self.radius,
            false,
        );
        let sources = state
            .inspection
            .as_ref()
            .map(|inspect| inspect.records.clone().binding().into_buffer_arg());
        composite::launch(
            client,
            groups,
            dim,
            frame.clone().into_arg(),
            state.weights.clone().into_arg(),
            state.coefficients.clone().into_arg(),
            state.energy.clone().into_arg(),
            state.scores.clone().into_arg(),
            state.image.clone().into_arg(),
            coverage().into(),
            sources.into(),
            submission.source,
            shape.width,
            shape.height,
            self.radius / 2,
            u32::from(submission.first),
            local_radius,
            state
                .inspection
                .as_ref()
                .is_some_and(|inspect| inspect.records_sources),
            submission.capture_weights,
        );
    }
}

/// Bound out-of-range values in the focus signal while leaving normal code values linear.
/// The RGB samples used for composition keep their original range.
#[cube(expand_only)]
fn signal(frame: &Tensor<f32>, index: usize) -> f32 {
    let sample = frame[index];
    let magnitude = sample.abs();
    if magnitude > 1.0 {
        let compressed = 2.0 - 1.0 / magnitude;
        if sample < 0.0_f32 {
            -compressed
        } else {
            compressed
        }
    } else {
        sample
    }
}

/// Pool signed gradients across three parallel scan lines before taking energy.
#[cube(expand_only)]
fn transverse(first: f32, middle: f32, last: f32) -> f32 {
    (first + last) * 0.25 + middle * 0.5
}

/// Per-channel evidence weights shared by the fine and coarse measurements.
#[cube(expand_only)]
fn channel_weight(channel: usize) -> f32 {
    if channel == 0 {
        0.299_f32
    } else if channel == 1 {
        0.587_f32
    } else {
        0.114_f32
    }
}

/// Contrast supported by at least two distinct sites in the neighborhood.
/// Reflection is for the derivative only. Counting a reflected site twice
/// would let a single point near a border supply its own support.
#[cube(expand_only)]
fn supported_span(samples: &Array<f32>, x: usize, y: usize, width: usize, height: usize) -> f32 {
    let mut low = 2.0_f32.runtime();
    let mut high = (-2.0_f32).runtime();
    let mut second_low = 2.0_f32.runtime();
    let mut second_high = (-2.0_f32).runtime();
    #[unroll]
    for row in 0_usize..3 {
        let valid_row = (row != 0 || y > 0) && (row != 2 || y + 1 < height);
        #[unroll]
        for column in 0_usize..3 {
            let valid_column = (column != 0 || x > 0) && (column != 2 || x + 1 < width);
            if valid_row && valid_column {
                let site = row.saturating_mul(3).saturating_add(column);
                let sample: f32 = samples[site];
                second_low = f32::min(second_low, f32::max(low, sample));
                second_high = f32::max(second_high, f32::min(high, sample));
                low = f32::min(low, sample);
                high = f32::max(high, sample);
            }
        }
    }
    f32::max(0.0_f32, second_high - second_low)
}

/// A one-dimensional derivative has no transverse support to check. When
/// the line has at least five sites, use five distinct longitudinal samples
/// so that an isolated extremum can still be distinguished from a step.
#[cube(expand_only)]
fn supported_line_energy(frame: &Tensor<f32>, pixel: usize, length: usize, channel: usize) -> f32 {
    let start = usize::min(pixel.saturating_sub(2), length - 5);
    let mut low = 2.0_f32.runtime();
    let mut high = (-2.0_f32).runtime();
    let mut second_low = 2.0_f32.runtime();
    let mut second_high = (-2.0_f32).runtime();
    #[unroll]
    for offset in 0_usize..5 {
        let sample = signal(frame, (start + offset) * 3 + channel);
        second_low = f32::min(second_low, f32::max(low, sample));
        second_high = f32::max(second_high, f32::min(high, sample));
        low = f32::min(low, sample);
        high = f32::max(high, sample);
    }
    let span = second_high - second_low;
    span * span
}

/// Reflect the two immediate neighbors of a valid coordinate.
#[cube(expand_only)]
fn adjacent(site: usize, count: usize) -> (usize, usize) {
    let before = site.saturating_sub(1);
    let after = site + 1;
    let left = if site > 0 {
        before
    } else {
        usize::min(1, count - 1)
    };
    let right = if after < count { after } else { before };
    (left, right)
}

/// Use both adjacent differences to retain one-pixel texture and chromatic edges.
/// Cap the directional energy by the contrast after dropping each channel's
/// minimum and maximum. A point cannot carry focus into its surroundings.
#[cube(launch, expand_only)]
fn coherent_energy(
    frame: &Tensor<f32>,
    energy: &mut Tensor<f32>,
    coverage: ComptimeOption<Box<[u32]>>,
    width: usize,
    height: usize,
    distance: usize,
) {
    let pixel = ABSOLUTE_POS;
    if pixel >= energy.len() {
        terminate!();
    }
    let x = pixel % width;
    let y = pixel / width;
    let (left, right) = adjacent(x, width);
    let (top, bottom) = adjacent(y, height);
    let top = top * width;
    let middle = y * width;
    let bottom = bottom * width;
    // An incomplete derivative stencil supplies no focus evidence.
    if !covered(&coverage, top + left)
        || !covered(&coverage, top + x)
        || !covered(&coverage, top + right)
        || !covered(&coverage, middle + left)
        || !covered(&coverage, pixel)
        || !covered(&coverage, middle + right)
        || !covered(&coverage, bottom + left)
        || !covered(&coverage, bottom + x)
        || !covered(&coverage, bottom + right)
    {
        energy[pixel] = 0.0_f32;
        terminate!();
    }
    if width == 1 || height == 1 {
        let length = usize::max(width, height);
        if length >= 5 {
            let start = usize::min(pixel.saturating_sub(2), length - 5);
            for offset in 0..5 {
                if !covered(&coverage, start + offset) {
                    energy[pixel] = 0.0_f32;
                    terminate!();
                }
            }
        }
    }
    let mut total = 0.0_f32;
    let mut supported = 0.0_f32;
    for channel in 0..3 {
        let tl = signal(frame, 3 * (top + left) + channel);
        let tc = signal(frame, 3 * (top + x) + channel);
        let tr = signal(frame, 3 * (top + right) + channel);
        let ml = signal(frame, 3 * (middle + left) + channel);
        let mc = signal(frame, 3 * pixel + channel);
        let mr = signal(frame, 3 * (middle + right) + channel);
        let bl = signal(frame, 3 * (bottom + left) + channel);
        let bc = signal(frame, 3 * (bottom + x) + channel);
        let br = signal(frame, 3 * (bottom + right) + channel);
        let hc = transverse(tc, mc, bc);
        let vc = transverse(ml, mc, mr);
        let dx0 = hc - transverse(tl, ml, bl);
        let dx1 = transverse(tr, mr, br) - hc;
        let dy0 = vc - transverse(tl, tc, tr);
        let dy1 = transverse(bl, bc, br) - vc;
        let squared = (dx0 * dx0 + dx1 * dx1) + (dy0 * dy0 + dy1 * dy1);
        let span_squared = if width == 1 || height == 1 {
            let length = usize::max(width, height);
            if length >= 5 {
                supported_line_energy(frame, pixel, length, channel)
            } else {
                squared
            }
        } else {
            let mut samples = Array::<f32>::new(9_usize);
            samples[0] = tl;
            samples[1] = tc;
            samples[2] = tr;
            samples[3] = ml;
            samples[4] = mc;
            samples[5] = mr;
            samples[6] = bl;
            samples[7] = bc;
            samples[8] = br;
            let span = supported_span(&samples, x, y, width, height);
            span * span
        };
        let weight = channel_weight(channel);
        total += squared * weight;
        supported += span_squared * weight;
    }
    let trusted = 0.5 * f32::min(total, supported);
    energy[pixel] = if trusted > 0.0 {
        let wide = coarse_variation(frame, &coverage, pixel, width, height, distance, false);
        // Compare the same colors at two scales before spreading evidence.
        // A diffuse ramp may have a large gradient, but it changes much more
        // across its skirt than it does between adjacent pixels.
        let one_code = 1.0_f32 / 255.0_f32;
        let noise = one_code * one_code;
        let detail = f32::min(1.0, (trusted + noise) / (0.125 * wide + noise));
        // Weak, genuinely diffuse detail can be the best available view.
        // Change its score only with substantial contrast at either scale.
        let fine_gate = contrast_gate(trusted, 10.0_f32 / 255.0_f32, 12.0_f32 / 255.0_f32);
        let spill = f32::max(fine_gate, ramp_gate(wide));
        trusted * (1.0 - spill + spill * detail * detail)
    } else {
        0.0_f32
    };
}

/// Transition from ordinary weighting to suppression over a contrast interval.
#[cube(expand_only)]
fn contrast_gate(energy: f32, low: f32, high: f32) -> f32 {
    let minimum = low * low;
    f32::max(
        0.0,
        f32::min(1.0, (energy - minimum) / (high * high - minimum)),
    )
}

/// A strong coarse ramp can carry foreground color well past the sharp outline.
#[cube(expand_only)]
fn ramp_gate(variation: f32) -> f32 {
    contrast_gate(variation, 0.24, 0.31)
}

/// Use encoded RGB for contrast, or remove shared luminance for a long hue probe.
#[cube(expand_only)]
fn probe_color(
    source: &Tensor<f32>,
    pixel: usize,
    channel: usize,
    #[comptime] chroma: bool,
) -> f32 {
    let sample = signal(source, pixel * 3 + channel);
    if comptime![chroma] {
        sample - signal(source, pixel * 3 + 1)
    } else {
        sample
    }
}

/// Measure wide color variation supported by two distinct samples in a direction.
/// A single bright point supplies neither broad contrast nor a second contour.
#[cube(expand_only)]
fn coarse_variation(
    source: &Tensor<f32>,
    coverage: &ComptimeOption<Box<[u32]>>,
    pixel: usize,
    width: usize,
    height: usize,
    distance: usize,
    #[comptime] chroma: bool,
) -> f32 {
    let x = pixel % width;
    let y = pixel / width;
    let half = distance / 2;
    let near_left = y * width + x.saturating_sub(half);
    let far_left = y * width + x.saturating_sub(distance);
    let near_right = y * width + usize::min(x + half, width - 1);
    let far_right = y * width + usize::min(x + distance, width - 1);
    let near_top = y.saturating_sub(half) * width + x;
    let far_top = y.saturating_sub(distance) * width + x;
    let near_bottom = usize::min(y + half, height - 1) * width + x;
    let far_bottom = usize::min(y + distance, height - 1) * width + x;
    let mut variation = 0.0_f32;
    for channel in 0..3 {
        let center = probe_color(source, pixel, channel, chroma);
        let left = supported_variation(
            source, coverage, near_left, far_left, channel, center, chroma,
        );
        let right = supported_variation(
            source, coverage, near_right, far_right, channel, center, chroma,
        );
        let top = supported_variation(source, coverage, near_top, far_top, channel, center, chroma);
        let bottom = supported_variation(
            source,
            coverage,
            near_bottom,
            far_bottom,
            channel,
            center,
            chroma,
        );
        let contrast = f32::max(f32::max(left, right), f32::max(top, bottom));
        if comptime![chroma] {
            variation += 0.5_f32 * contrast;
        } else {
            variation += channel_weight(channel) * contrast;
        }
    }
    variation
}

/// Require distinct probes so clamping at a canvas edge cannot supply false support.
#[cube(expand_only)]
fn supported_variation(
    source: &Tensor<f32>,
    coverage: &ComptimeOption<Box<[u32]>>,
    near: usize,
    far: usize,
    channel: usize,
    center: f32,
    #[comptime] chroma: bool,
) -> f32 {
    if near == far {
        0.0_f32
    } else {
        let a = variation_at(source, coverage, near, channel, center, chroma).abs();
        let b = variation_at(source, coverage, far, channel, center, chroma).abs();
        let shared = f32::min(a, b);
        shared * shared
    }
}

/// Ignore a broad contrast probe that lands outside this source.
#[cube(expand_only)]
fn variation_at(
    source: &Tensor<f32>,
    coverage: &ComptimeOption<Box<[u32]>>,
    pixel: usize,
    channel: usize,
    center: f32,
    #[comptime] chroma: bool,
) -> f32 {
    if covered(coverage, pixel) {
        probe_color(source, pixel, channel, chroma) - center
    } else {
        0.0_f32
    }
}

/// Weight weak detail using the contrast shared by multiple nearby probes.
#[cube(expand_only)]
fn background_variation(
    source: &Tensor<f32>,
    coverage: &ComptimeOption<Box<[u32]>>,
    pixel: usize,
    width: usize,
    height: usize,
    distance: usize,
) -> f32 {
    let x = pixel % width;
    let y = pixel / width;
    let left = y * width + x.saturating_sub(distance);
    let right = y * width + usize::min(x + distance, width - 1);
    let top = y.saturating_sub(distance) * width + x;
    let bottom = usize::min(y + distance, height - 1) * width + x;
    let mut variation = 0.0_f32;
    for channel in 0..3 {
        let center = signal(source, pixel * 3 + channel);
        let a = variation_at(source, coverage, left, channel, center, false);
        let b = variation_at(source, coverage, right, channel, center, false);
        let c = variation_at(source, coverage, top, channel, center, false);
        let d = variation_at(source, coverage, bottom, channel, center, false);
        let left = a * a;
        let right = b * b;
        let top = c * c;
        let bottom = d * d;
        let horizontal = f32::max(left, right);
        let vertical = f32::max(top, bottom);
        let second = f32::max(
            f32::min(horizontal, vertical),
            f32::max(f32::min(left, right), f32::min(top, bottom)),
        );
        variation += (f32::min(horizontal, second)
            + f32::min(vertical, second)
            + f32::min(left, right)
            + f32::min(top, bottom))
            * channel_weight(channel);
    }
    variation * 0.25
}

/// Give a flat observation its full baseline weight and taper wider changes.
#[cube(expand_only)]
fn quiet_weight(energy: f32, contrast: f32) -> f32 {
    let falloff = 1.0 + energy / (contrast * contrast);
    1.0 / (falloff * falloff)
}

/// Interpolate inside the source interval even for arbitrary finite signed RGB values.
#[cube(expand_only)]
fn between(previous: f32, current: f32, fraction: f32) -> f32 {
    if previous == current {
        previous
    } else {
        // Subtracting values of opposite signs can overflow even when their blend is finite.
        let blended = if (previous < 0.0_f32) != (current < 0.0_f32) {
            previous * (1.0 - fraction) + current * fraction
        } else {
            previous + fraction * (current - previous)
        };
        f32::min(
            f32::max(blended, f32::min(previous, current)),
            f32::max(previous, current),
        )
    }
}

#[cfg_attr(
    not(test),
    expect(
        clippy::missing_docs_in_private_items,
        reason = "CubeCL generates undocumented launch fields for the compile-time attribution flags"
    )
)]
mod kernel {
    use cubecl::prelude::*;

    use super::{
        background_variation, between, coarse_variation, covered, filter, quiet_weight, ramp_gate,
    };

    /// Maintain a convex RGB mean with a fallback that favors smooth source regions.
    #[cube(launch, expand_only)]
    pub(super) fn composite(
        source: &Tensor<f32>,
        local: &Tensor<f32>,
        coefficients: &Tensor<f32>,
        context: &Tensor<f32>,
        totals: &mut Tensor<f32>,
        output: &mut Tensor<f32>,
        coverage: ComptimeOption<Box<[u32]>>,
        sources: ComptimeOption<Box<[u32]>>,
        source_index: u32,
        width: usize,
        height: usize,
        distance: usize,
        first: u32,
        radius: usize,
        #[comptime] record_source: bool,
        #[comptime] capture_weights: bool,
    ) {
        let pixel = ABSOLUTE_POS;
        if pixel >= local.len() {
            terminate!();
        }
        let supported = covered(&coverage, pixel);
        let weight = if supported {
            focus_weight(
                source,
                local,
                coefficients,
                context,
                &coverage,
                pixel,
                width,
                height,
                distance,
                radius,
            )
        } else {
            0.0_f32
        };
        let offset = pixel * 3;
        #[comptime]
        if let ComptimeOption::Some(mut records) = sources {
            if record_source {
                let best = pixel + local.len();
                let mut replaces = true;
                if first == 0 {
                    replaces = weight > f32::reinterpret(records[best]);
                }
                if replaces {
                    records[pixel] = source_index;
                    records[best] = u32::reinterpret(weight);
                }
            }
            if capture_weights {
                if record_source {
                    records[2 * local.len() + pixel] = u32::reinterpret(weight);
                } else {
                    records[pixel] = u32::reinterpret(weight);
                }
            }
        }
        if first != 0 {
            totals[pixel] = weight;
            for channel in 0..3 {
                output[offset + channel] = if supported {
                    source[offset + channel]
                } else {
                    0.0_f32
                };
            }
        } else if supported {
            let previous = totals[pixel];
            let total = previous + weight;
            let fraction = weight / total;
            totals[pixel] = total;
            for channel in 0..3 {
                let address = offset + channel;
                output[address] = if previous == 0.0_f32 {
                    source[address]
                } else {
                    between(output[address], source[address], fraction)
                };
            }
        }
    }

    /// Combine local and broad evidence for a source that covers this pixel.
    #[cube(expand_only)]
    fn focus_weight(
        source: &Tensor<f32>,
        local: &Tensor<f32>,
        coefficients: &Tensor<f32>,
        context: &Tensor<f32>,
        coverage: &ComptimeOption<Box<[u32]>>,
        pixel: usize,
        width: usize,
        height: usize,
        distance: usize,
        radius: usize,
    ) -> f32 {
        let fine = filter::direct_sum(
            local,
            coefficients,
            pixel,
            width,
            height,
            radius,
            false,
            false,
        );
        let direct = fine * fine * fine;
        let broad = 4.0 * context[pixel];
        let strength = direct + broad;
        // Use a five-code contrast reference for weak evidence so low-contrast
        // repeated detail can still outweigh the fallback.
        let contrast = 5.0_f32 / 255.0_f32;
        let energy_floor = contrast * contrast;
        let floor = energy_floor * energy_floor * energy_floor;
        // Favor clean backgrounds while keeping a positive contribution from
        // every covered source. A long sweep can contain many blurred skirts.
        let coarse_contrast = 6.0_f32 / 255.0_f32;
        // Strong context is the sixth power of contrast. Doubling the
        // five-code reference preserves context near genuinely sharp detail.
        let strong = 64.0 * floor;
        let adjustment = floor * floor;
        // Keep this bound's square separate from the weight expression below so
        // the latter can use the backend's original multiply-add contraction.
        let magnitude = strength.abs();
        let base = magnitude * magnitude;
        // The fallback factor is at most one. A probe is unnecessary when even
        // its largest adjustment rounds away with either form of the multiply-add.
        if strength >= strong
            && base.abs() + adjustment == base
            && fma(strength, strength, adjustment) == base
        {
            base
        } else {
            let background = background_variation(source, coverage, pixel, width, height, distance);
            let variation =
                coarse_variation(source, coverage, pixel, width, height, distance, false);
            let chroma =
                coarse_variation(source, coverage, pixel, width, height, distance * 3, true);
            let clean_color = quiet_weight(chroma, coarse_contrast);
            let spill = ramp_gate(variation);
            let clean_tone = 1.0 - spill + spill * quiet_weight(variation, 4.0_f32 / 255.0_f32);
            let quiet = (0.08 + 0.92 * quiet_weight(background, coarse_contrast))
                * clean_color
                * clean_tone;
            // On a low-detail backdrop, a distant color ramp should not win
            // just because a neighboring feature was sharp in this frame.
            let support = f32::min(1.0, strength / strong);
            let supported = direct + broad * (support + (1.0 - support) * clean_color);
            supported * supported + floor * floor * quiet
        }
    }
}
