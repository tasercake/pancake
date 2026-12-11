//! Coherent focus evidence and bounded whole-pixel composition.

use cubecl::{prelude::*, std::tensor::TensorHandle};

use super::super::buffers::covered;
use filter::context_coefficients;
use kernel::{composite, measure_weights, resolve_weights, smooth_corrections, smooth_weights};

use super::{FocusState, ImageShape, Submission, elementwise, reflect, upload};

mod filter;

/// Radius of the edge-guided blend-weight filter in each axis.
pub(super) const WEIGHT_RADIUS: usize = 20;

/// Every offset of the triangular blend filter, excluding its center.
const WEIGHT_TAPS: [(usize, f32); 40] = [
    (0, 1.0),
    (1, 2.0),
    (2, 3.0),
    (3, 4.0),
    (4, 5.0),
    (5, 6.0),
    (6, 7.0),
    (7, 8.0),
    (8, 9.0),
    (9, 10.0),
    (10, 11.0),
    (11, 12.0),
    (12, 13.0),
    (13, 14.0),
    (14, 15.0),
    (15, 16.0),
    (16, 17.0),
    (17, 18.0),
    (18, 19.0),
    (19, 20.0),
    (21, 20.0),
    (22, 19.0),
    (23, 18.0),
    (24, 17.0),
    (25, 16.0),
    (26, 15.0),
    (27, 14.0),
    (28, 13.0),
    (29, 12.0),
    (30, 11.0),
    (31, 10.0),
    (32, 9.0),
    (33, 8.0),
    (34, 7.0),
    (35, 6.0),
    (36, 5.0),
    (37, 4.0),
    (38, 3.0),
    (39, 2.0),
    (40, 1.0),
];

#[cfg(test)]
mod tests {
    use cubecl::{prelude::*, std::tensor::TensorHandle};

    use super::{WEIGHT_RADIUS, WEIGHT_TAPS, round_energy, sum_contrast};

    /// Evaluate the rounding boundary in the compute runtime.
    #[cube(launch, expand_only)]
    fn contrast_boundary(input: &Tensor<f32>, output: &mut Tensor<f32>) {
        if ABSOLUTE_POS < output.len() {
            output[ABSOLUTE_POS] = round_energy(input[ABSOLUTE_POS]);
        }
    }

    /// Check that the two weak sides of a contrast probe contribute together.
    #[cube(launch, expand_only)]
    fn contrast_pairing(input: &Tensor<f32>, output: &mut Tensor<f32>) {
        if ABSOLUTE_POS == 0 {
            output[0] = sum_contrast(input[0], input[1], input[2], input[3]);
        }
    }

    /// Preserve a full low bit of contrast when each of two sides supplies half.
    /// # Errors
    /// Returns a runtime error or a lost contrast term.
    #[test]
    fn contrast_sum_retains_two_half_bit_terms() -> Result<(), String> {
        let device = cubecl::Device::cpu().map_err(|error| error.to_string())?;
        let client = device.client();
        let half_bit = f32::from_bits(0x3380_0000);
        let input = super::upload(&client, &[1.0, 0.0, half_bit, half_bit]);
        let output = TensorHandle::empty(&client, [1_usize], f32::cube_type());
        contrast_pairing::launch(
            &client,
            CubeCount::Static(1, 1, 1),
            CubeDim::new_single(),
            input.into_arg(),
            output.clone().into_arg(),
        );
        let values =
            cubecl::future::block_on(super::super::super::tensor::read_image(&client, output, 1))?;
        if values.into_iter().map(f32::to_bits).ne([0x3f80_0001]) {
            return Err("Adding weak contrast terms separately lost their combined energy.".into());
        }
        Ok(())
    }

    /// Preserve the low significand bit of a bounded contrast intermediate.
    /// # Errors
    /// Returns a device error or a changed contrast value.
    #[test]
    fn contrast_boundary_preserves_valid_bits() -> Result<(), String> {
        let device = cubecl::Device::cpu().map_err(|error| error.to_string())?;
        let client = device.client();
        let bits = [0x38fc_bd17, 0x38fc_bd19, 0x3f80_0001, 0x427f_ffff];
        let input = super::upload(&client, &bits.map(f32::from_bits));
        let output = TensorHandle::empty(&client, [bits.len()], f32::cube_type());
        let (groups, dim) = super::elementwise(&client, bits.len());
        contrast_boundary::launch(
            &client,
            groups,
            dim,
            input.into_arg(),
            output.clone().into_arg(),
        );
        let values = cubecl::future::block_on(super::super::super::tensor::read_image(
            &client,
            output,
            bits.len(),
        ))?;
        if values.into_iter().map(f32::to_bits).ne(bits) {
            return Err("Contrast rounding discarded a valid significand bit.".into());
        }
        Ok(())
    }

    /// On a flat guide, the blend filter should nearly cancel alternating
    /// confidence samples. A symmetric 41-tap triangle has DC gain 441,
    /// with one extra unit of weight in the phase containing its center.
    /// # Errors
    /// Returns the measured weights if either response differs from the triangle.
    #[test]
    fn blend_taper_suppresses_alternating_votes() -> Result<(), String> {
        let center =
            u16::try_from(WEIGHT_RADIUS.saturating_add(1)).map_err(|error| error.to_string())?;
        let mut steady = f32::from(center);
        let mut alternating = steady;
        for (offset, weight) in WEIGHT_TAPS {
            steady += weight;
            alternating += if offset.is_multiple_of(2) {
                weight
            } else {
                -weight
            };
        }
        if (steady - 441.0).abs() > f32::EPSILON || (alternating - 1.0).abs() > f32::EPSILON {
            return Err(format!(
                "Blend taper gives steady weight {steady} and alternating weight {alternating}."
            ));
        }
        Ok(())
    }
}

/// Coefficients and radius of Parfait's broad evidence footprint.
#[derive(Debug)]
pub(super) struct Context {
    /// Normalized taper that extends reliable focus evidence through a defocus skirt.
    coefficients: TensorHandle,
    /// Radius of the wide stencil in pixels.
    radius: usize,
    /// Distance of the shorter probes that distinguish detail from defocus.
    probe: usize,
}

impl Context {
    /// Bound the context on large focus windows and keep it wider than the local window.
    const fn core_radius(local_window: u16) -> u16 {
        let radius = local_window.saturating_mul(8).saturating_add(40);
        // Upper bound limits the cost of a pass at full resolution.
        if radius < 80 { radius } else { 80 }
    }

    /// Include the weak continuation beyond the original context footprint.
    pub(super) const fn width(local_window: u16) -> u16 {
        Self::core_radius(local_window)
            .saturating_mul(4)
            .saturating_add(1)
    }

    /// Distance of the detail probes, independent of the context's outer taper.
    pub(super) const fn probe(local_window: u16) -> u16 {
        Self::core_radius(local_window) / 2
    }

    /// Upload the reusable contextual stencil.
    pub(super) fn new(client: &Client, local_window: u16) -> Self {
        let window = Self::width(local_window);
        let radius = window / 2;
        Self {
            coefficients: upload(client, &context_coefficients(window)),
            radius: usize::from(radius),
            probe: usize::from(Self::probe(local_window)),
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
        let coverage_arg = || coverage.map(|mask| mask.clone().binding().into_buffer_arg());
        coherent_energy::launch(
            client,
            groups.clone(),
            dim,
            frame.clone().into_arg(),
            state.energy.clone().into_arg(),
            coverage_arg().into(),
            shape.width,
            shape.height,
            self.probe,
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
        // Reuse the contextual plane for the per-pixel correction after its vote is read.
        measure_weights::launch(
            client,
            groups,
            dim,
            frame.clone().into_arg(),
            state.weights.clone().into_arg(),
            state.coefficients.clone().into_arg(),
            state.energy.clone().into_arg(),
            state.luma.clone().into_arg(),
            coverage_arg().into(),
            shape.width,
            shape.height,
            self.probe,
            local_radius,
        );
        Self::smooth_log_votes(state, shape, frame, coverage);
        Self::blend(state, shape, frame, coverage, submission);
    }

    /// Complete the vertical vote and blend the frame into the running result.
    fn blend(
        state: &FocusState,
        shape: ImageShape,
        frame: &TensorHandle,
        coverage: Option<&TensorHandle>,
        submission: Submission,
    ) {
        let client = &state.client;
        // Keep fewer lanes in each group for the unrolled vertical guide and composition.
        let dim = CubeDim::new(client, shape.area.min(64));
        let groups = cubecl::calculate_cube_count_elemwise(client, shape.area, dim);
        let coverage_arg = || coverage.map(|mask| mask.clone().binding().into_buffer_arg());
        let sources = state
            .inspection
            .as_ref()
            .map(|inspect| inspect.records.clone().binding().into_buffer_arg());
        // The fused kernel with both optional planes needs eight storage bindings,
        // including CubeCL's metadata. Leave a slot for the WebGPU backend on
        // minimum-limit devices by resolving the weights into existing scratch.
        let (weights, corrections) = if coverage.is_some()
            && sources.is_some()
            && (cfg!(target_family = "wasm") || client.properties().hardware.max_bindings < 8)
        {
            resolve_weights::launch(
                client,
                groups.clone(),
                dim,
                frame.clone().into_arg(),
                state.weights.clone().into_arg(),
                state.luma.clone().into_arg(),
                state.energy.clone().into_arg(),
                coverage_arg().into(),
                shape.width,
                shape.height,
                shape.height > WEIGHT_RADIUS,
            );
            (&state.energy, None)
        } else {
            (
                &state.weights,
                Some(state.luma.clone().binding().into_buffer_arg()),
            )
        };
        composite::launch(
            client,
            groups,
            dim,
            frame.clone().into_arg(),
            weights.clone().into_arg(),
            corrections.into(),
            state.scores.clone().into_arg(),
            state.image.clone().into_arg(),
            coverage_arg().into(),
            sources.into(),
            submission.source,
            shape.width,
            shape.height,
            u32::from(submission.first),
            state
                .inspection
                .as_ref()
                .is_some_and(|inspect| inspect.records_sources),
            submission.capture_weights,
            shape.height > WEIGHT_RADIUS,
        );
    }

    /// Smooth the initial log votes and the diffuse-contrast correction on the first axis.
    fn smooth_log_votes(
        state: &FocusState,
        shape: ImageShape,
        frame: &TensorHandle,
        coverage: Option<&TensorHandle>,
    ) {
        let client = &state.client;
        let (groups, dim) = elementwise(client, shape.area);
        let coverage = || coverage.map(|mask| mask.clone().binding().into_buffer_arg());
        // Keep the correction and the original vote separate through both axes.
        smooth_weights::launch(
            client,
            groups.clone(),
            dim,
            frame.clone().into_arg(),
            state.luma.clone().into_arg(),
            state.weights.clone().into_arg(),
            coverage().into(),
            shape.width,
            shape.height,
            shape.width > WEIGHT_RADIUS,
        );
        smooth_corrections::launch(
            client,
            groups,
            dim,
            state.energy.clone().into_arg(),
            state.luma.clone().into_arg(),
            coverage().into(),
            shape.width,
            shape.height,
            shape.width > WEIGHT_RADIUS,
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
    let mut curvature = 0.0_f32;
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
        let bend_x = dx1 - dx0;
        let bend_y = dy1 - dy0;
        curvature += (bend_x * bend_x + bend_y * bend_y) * weight;
        total += squared * weight;
        supported += span_squared * weight;
    }
    let trusted = 0.5 * f32::min(total, supported);
    energy[pixel] = if trusted > 0.0 {
        let wide = coarse_variation(
            frame, &coverage, pixel, width, height, distance, false, false,
        );
        let one_code = 1.0_f32 / 255.0_f32;
        let noise = one_code * one_code;
        let detail = f32::min(1.0, (trusted + noise) / (0.125 * wide + noise));
        // Preserve low-contrast texture when the surrounding change can also
        // come from a separate edge. Strong ramps need fine-scale support.
        let fine_gate = contrast_gate(trusted, 10.0_f32 / 255.0_f32, 12.0_f32 / 255.0_f32);
        let spill = f32::max(fine_gate, contrast_gate(wide, 0.24, 0.31));
        // A sharp step or repeated fine detail changes the adjacent slope.
        // A broad defocus ramp can accumulate gradient energy without that
        // change. Check the longer profile only where the slope persists.
        let shape = f32::min(1.0, (curvature + noise) / (0.50 * trusted + noise));
        let resolved = if shape < 1.0 {
            let (_, _, near) =
                background_variation(frame, &coverage, pixel, width, height, distance / 8);
            let (_, _, far) =
                background_variation(frame, &coverage, pixel, width, height, distance / 4);
            // A true rim often reaches its full contrast in the short
            // footprint. A diffuse slope keeps growing on both sides.
            let extended = f32::max(0.0, far - 2.25 * near);
            let continued = contrast_gate(extended, 1.0_f32 / 255.0_f32, 5.0_f32 / 255.0_f32);
            // Match the short profile to the center slope so a nearby
            // unrelated edge cannot stand in for continued blur.
            let slope = near / f32::cast_from((distance / 8) * (distance / 8));
            let agreement = contrast_gate(slope / (trusted + noise), 0.30, 0.70);
            1.0 - 0.95 * agreement * continued * (1.0 - shape)
        } else {
            1.0_f32
        };
        trusted * (1.0 - spill + spill * detail * detail) * resolved
    } else {
        0.0_f32
    };
}

/// Transition smoothly in and out of the two-scale detail test.
#[cube(expand_only)]
fn contrast_gate(energy: f32, low: f32, high: f32) -> f32 {
    let minimum = low * low;
    f32::max(
        0.0,
        f32::min(1.0, (energy - minimum) / (high * high - minimum)),
    )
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

/// Measure supported color contrast, optionally requiring continued color change.
#[cube(expand_only)]
fn coarse_variation(
    source: &Tensor<f32>,
    coverage: &ComptimeOption<Box<[u32]>>,
    pixel: usize,
    width: usize,
    height: usize,
    distance: usize,
    #[comptime] chroma: bool,
    #[comptime] progressive: bool,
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
            source,
            coverage,
            near_left,
            far_left,
            channel,
            center,
            chroma,
            progressive,
        );
        let right = supported_variation(
            source,
            coverage,
            near_right,
            far_right,
            channel,
            center,
            chroma,
            progressive,
        );
        let top = supported_variation(
            source,
            coverage,
            near_top,
            far_top,
            channel,
            center,
            chroma,
            progressive,
        );
        let bottom = supported_variation(
            source,
            coverage,
            near_bottom,
            far_bottom,
            channel,
            center,
            chroma,
            progressive,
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

/// A ramp continues in the same direction between three measured sites.
#[cube(expand_only)]
fn supported_variation(
    source: &Tensor<f32>,
    coverage: &ComptimeOption<Box<[u32]>>,
    near: usize,
    far: usize,
    channel: usize,
    center: f32,
    #[comptime] chroma: bool,
    #[comptime] progressive: bool,
) -> f32 {
    let mut variation = 0.0_f32;
    if near != far && covered(coverage, near) && covered(coverage, far) {
        let middle = probe_color(source, near, channel, chroma);
        let first = middle - center;
        let end = probe_color(source, far, channel, chroma);
        let shared = if comptime![progressive] {
            let second = end - middle;
            f32::max(
                0.0,
                f32::max(f32::min(first, second), f32::min(-first, -second)),
            )
        } else {
            f32::min(first.abs(), (end - center).abs())
        };
        variation = shared * shared;
    }
    variation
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

/// Keep rounding boundaries at full precision using the upper bound on contrast energy.
/// Each squared signal difference is at most 16 and their weighted sum is at most 64.
#[cube(expand_only)]
fn round_energy(value: f32) -> f32 {
    f32::reinterpret(u32::min(u32::reinterpret(value), 0x4280_0000))
}

/// Combine pairs before adding all four terms to keep weak contrast contributions.
#[cube(expand_only)]
fn sum_contrast(first: f32, second: f32, third: f32, fourth: f32) -> f32 {
    round_energy(round_energy(first + second) + round_energy(third + fourth))
}

/// Keep the fixed contrast rounding used for the unmasked guide.
#[cube(expand_only)]
fn round_unmasked_energy(value: f32) -> f32 {
    f32::reinterpret(u32::reinterpret(value) & 0xffff_fffe)
}

/// Measure surrounding contrast, enclosed regions and changes through the center.
#[cube(expand_only)]
fn background_variation(
    source: &Tensor<f32>,
    coverage: &ComptimeOption<Box<[u32]>>,
    pixel: usize,
    width: usize,
    height: usize,
    distance: usize,
) -> (f32, f32, f32) {
    let x = pixel % width;
    let y = pixel / width;
    let left = y * width + x.saturating_sub(distance);
    let right = y * width + usize::min(x + distance, width - 1);
    let top = y.saturating_sub(distance) * width + x;
    let bottom = usize::min(y + distance, height - 1) * width + x;
    let mut variation = 0.0_f32;
    let mut enclosed = 0.0_f32;
    let mut through = 0.0_f32;
    for channel in 0..3 {
        let center = signal(source, pixel * 3 + channel);
        let a = variation_at(source, coverage, left, channel, center, false);
        let b = variation_at(source, coverage, right, channel, center, false);
        let c = variation_at(source, coverage, top, channel, center, false);
        let d = variation_at(source, coverage, bottom, channel, center, false);
        let brighter = f32::min(f32::min(a, b), f32::min(c, d));
        let darker = -f32::max(f32::max(a, b), f32::max(c, d));
        let brightness = f32::max(0.0, f32::max(brighter, darker));
        let weight = channel_weight(channel);
        enclosed += brightness * brightness * weight;
        let horizontal = f32::max(f32::min(a, -b), f32::min(-a, b));
        let vertical = f32::max(f32::min(c, -d), f32::min(-c, d));
        let change = f32::max(0.0, f32::max(horizontal, vertical));
        through += change * change * weight;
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
        let a = f32::min(horizontal, second);
        let b = f32::min(vertical, second);
        let c = f32::min(left, right);
        let d = f32::min(top, bottom);
        #[comptime]
        match coverage {
            ComptimeOption::Some(_) => {
                let energy = sum_contrast(a, b, c, d);
                variation = round_energy(variation + round_energy(energy * weight));
            }
            ComptimeOption::None => {
                let pair = round_unmasked_energy(a + b);
                let triple = round_unmasked_energy(pair + c);
                let energy = round_unmasked_energy(triple + d);
                variation =
                    round_unmasked_energy(variation + round_unmasked_energy(energy * weight));
            }
        }
    }
    (variation * 0.25, enclosed, through)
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
        WEIGHT_RADIUS, WEIGHT_TAPS, background_variation, between, channel_weight,
        coarse_variation, contrast_gate, covered, filter, quiet_weight, reflect, signal,
    };

    /// Reflect a taper tap within an axis. Beyond the taper radius, one fold is sufficient.
    #[cube(expand_only)]
    fn weight_site(
        coordinate: usize,
        offset: usize,
        length: usize,
        #[comptime] single_reflection: bool,
    ) -> usize {
        if comptime![single_reflection] {
            let shifted = coordinate + offset;
            let index = shifted.max(WEIGHT_RADIUS) - shifted.min(WEIGHT_RADIUS);
            index.min(2 * (length - 1) - index)
        } else {
            reflect(coordinate, offset, WEIGHT_RADIUS, length)
        }
    }

    /// Capture the logarithm of the focus weight for edge-guided regularization.
    #[cube(launch, expand_only)]
    pub(super) fn measure_weights(
        source: &Tensor<f32>,
        local: &Tensor<f32>,
        coefficients: &Tensor<f32>,
        context: &mut Tensor<f32>,
        logs: &mut Tensor<f32>,
        coverage: ComptimeOption<Box<[u32]>>,
        width: usize,
        height: usize,
        distance: usize,
        radius: usize,
    ) {
        let pixel = ABSOLUTE_POS;
        if pixel >= local.len() {
            terminate!();
        }
        let broad = 4.0 * context[pixel];
        if covered(&coverage, pixel) {
            let (weight, correction) = focus_weight(
                source,
                local,
                coefficients,
                broad,
                &coverage,
                pixel,
                width,
                height,
                distance,
                radius,
            );
            // Some runtimes flush subnormal values to zero. Keep the weight
            // finite in log space even for extreme, scene-linear RGB.
            logs[pixel] = f32::ln(f32::max(f32::MIN_POSITIVE, weight));
            context[pixel] = correction;
        } else {
            logs[pixel] = 0.0;
            context[pixel] = 0.0;
        }
    }

    /// Smooth the log-weight correction independently of the frame's sharp edges.
    #[cube(launch, expand_only)]
    pub(super) fn smooth_corrections(
        corrections: &Tensor<f32>,
        output: &mut Tensor<f32>,
        coverage: ComptimeOption<Box<[u32]>>,
        width: usize,
        height: usize,
        #[comptime] single_reflection: bool,
    ) {
        let pixel = ABSOLUTE_POS;
        if pixel >= output.len() {
            terminate!();
        }
        output[pixel] = if covered(&coverage, pixel) {
            mean_correction(
                corrections.as_slice(),
                &coverage,
                pixel,
                width,
                height,
                (true, single_reflection),
            )
        } else {
            0.0_f32
        };
    }

    /// Apply a spatial taper to the slow confidence changes from diffuse blur.
    #[cube(expand_only)]
    fn mean_correction(
        corrections: &[f32],
        coverage: &ComptimeOption<Box<[u32]>>,
        pixel: usize,
        width: usize,
        height: usize,
        #[comptime] direction: (bool, bool),
    ) -> f32 {
        let (horizontal, single_reflection) = comptime!(direction);
        let x = pixel % width;
        let y = pixel / width;
        let mut sum = 21.0_f32 * corrections[pixel];
        let mut total = 21.0_f32;
        #[unroll]
        for tap in 0_usize..comptime!(WEIGHT_TAPS.len()) {
            let (offset, taper) = comptime!(WEIGHT_TAPS.get(tap).copied().unwrap_or_default());
            let neighbor = if comptime![horizontal] {
                y * width + weight_site(x, offset, width, single_reflection)
            } else {
                weight_site(y, offset, height, single_reflection) * width + x
            };
            if covered(coverage, neighbor) {
                sum += taper * corrections[neighbor];
                total += taper;
            }
        }
        sum / total
    }

    /// Smooth the focus weights across the first axis.
    #[cube(launch, expand_only)]
    pub(super) fn smooth_weights(
        source: &Tensor<f32>,
        logs: &Tensor<f32>,
        filtered: &mut Tensor<f32>,
        coverage: ComptimeOption<Box<[u32]>>,
        width: usize,
        height: usize,
        #[comptime] single_reflection: bool,
    ) {
        let pixel = ABSOLUTE_POS;
        if pixel >= filtered.len() {
            terminate!();
        }
        filtered[pixel] = if covered(&coverage, pixel) {
            guided_sum(
                source,
                logs,
                &coverage,
                pixel,
                width,
                height,
                (true, single_reflection),
            )
        } else {
            0.0_f32
        };
    }

    /// Smooth relative votes along one axis, with limited influence across visible edges.
    /// Log weights let weak regions transition without leaking large focus weights into them.
    #[cube(expand_only)]
    fn guided_sum(
        source: &Tensor<f32>,
        logs: &Tensor<f32>,
        coverage: &ComptimeOption<Box<[u32]>>,
        pixel: usize,
        width: usize,
        height: usize,
        #[comptime] direction: (bool, bool),
    ) -> f32 {
        let (horizontal, single_reflection) = comptime!(direction);
        let x = pixel % width;
        let y = pixel / width;
        let center = logs[pixel];
        let red = signal(source, 3 * pixel);
        let green = signal(source, 3 * pixel + 1);
        let blue = signal(source, 3 * pixel + 2);
        let (surround, _, ramp) = background_variation(source, coverage, pixel, width, height, 3);
        let continued = contrast_gate(ramp, 0.75_f32 / 255.0_f32, 3.0_f32 / 255.0_f32);
        let gentle = 1.0 - contrast_gate(surround, 6.0_f32 / 255.0_f32, 15.0_f32 / 255.0_f32);
        // A gradual slope can cross several code steps inside the taper.
        // Keep smoothing its votes across that slope while guarding sharp edges.
        let scale = 255.0 / (13.0 + 17.0 * continued * gentle);
        let mut sum = 0.0_f32;
        let mut total = 21.0_f32;
        #[unroll]
        for tap in 0_usize..comptime!(WEIGHT_TAPS.len()) {
            let (offset, taper) = comptime!(WEIGHT_TAPS.get(tap).copied().unwrap_or_default());
            let neighbor = if comptime![horizontal] {
                y * width + weight_site(x, offset, width, single_reflection)
            } else {
                weight_site(y, offset, height, single_reflection) * width + x
            };
            if covered(coverage, neighbor) {
                let delta = f32::max(
                    (red - signal(source, 3 * neighbor)).abs(),
                    f32::max(
                        (green - signal(source, 3 * neighbor + 1)).abs(),
                        (blue - signal(source, 3 * neighbor + 2)).abs(),
                    ),
                );
                let range = delta * scale;
                let falloff = 1.0 + range * range;
                let influence = taper / (falloff * falloff);
                sum += influence * (logs[neighbor] - center);
                total += influence;
            }
        }
        center + sum / total
    }

    /// Resolve the vertical vote and diffuse correction in their usual order.
    #[cube(expand_only)]
    fn resolved_weight(
        source: &Tensor<f32>,
        logs: &Tensor<f32>,
        corrections: &[f32],
        coverage: &ComptimeOption<Box<[u32]>>,
        pixel: usize,
        width: usize,
        height: usize,
        #[comptime] single_reflection: bool,
    ) -> f32 {
        let direction = comptime!((false, single_reflection));
        let base = guided_sum(source, logs, coverage, pixel, width, height, direction);
        let correction = mean_correction(corrections, coverage, pixel, width, height, direction);
        f32::exp(f32::max(f32::ln(f32::MIN_POSITIVE), base + correction))
    }

    /// Materialize the final vote when composition has a smaller binding budget.
    #[cube(launch, expand_only)]
    pub(super) fn resolve_weights(
        source: &Tensor<f32>,
        logs: &Tensor<f32>,
        corrections: &Tensor<f32>,
        weights: &mut Tensor<f32>,
        coverage: ComptimeOption<Box<[u32]>>,
        width: usize,
        height: usize,
        #[comptime] single_reflection: bool,
    ) {
        let pixel = ABSOLUTE_POS;
        if pixel >= weights.len() {
            terminate!();
        }
        weights[pixel] = if covered(&coverage, pixel) {
            resolved_weight(
                source,
                logs,
                corrections.as_slice(),
                &coverage,
                pixel,
                width,
                height,
                single_reflection,
            )
        } else {
            0.0_f32
        };
    }

    /// Maintain a convex RGB mean with a fallback that favors smooth source regions.
    #[cube(launch, expand_only)]
    pub(super) fn composite(
        source: &Tensor<f32>,
        votes: &Tensor<f32>,
        corrections: ComptimeOption<Box<[f32]>>,
        totals: &mut Tensor<f32>,
        output: &mut Tensor<f32>,
        coverage: ComptimeOption<Box<[u32]>>,
        sources: ComptimeOption<Box<[u32]>>,
        source_index: u32,
        width: usize,
        height: usize,
        first: u32,
        #[comptime] record_source: bool,
        #[comptime] capture_weights: bool,
        #[comptime] single_reflection: bool,
    ) {
        let pixel = ABSOLUTE_POS;
        if pixel >= votes.len() {
            terminate!();
        }
        let supported = covered(&coverage, pixel);
        let weight = if supported {
            #[comptime]
            match corrections {
                ComptimeOption::Some(corrections) => resolved_weight(
                    source,
                    votes,
                    &corrections,
                    &coverage,
                    pixel,
                    width,
                    height,
                    single_reflection,
                ),
                ComptimeOption::None => votes[pixel],
            }
        } else {
            0.0_f32
        };
        let offset = pixel * 3;
        #[comptime]
        if let ComptimeOption::Some(mut records) = sources {
            if record_source {
                let best = pixel + votes.len();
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
                    records[2 * votes.len() + pixel] = u32::reinterpret(weight);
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

    /// Detect resolved detail across the short horizontal and vertical neighborhood.
    #[cube(expand_only)]
    fn nearby_detail(local: &Tensor<f32>, pixel: usize, width: usize, height: usize) -> f32 {
        let x = pixel % width;
        let y = pixel / width;
        let mut detail = local[pixel];
        #[unroll]
        for row in 0_usize..5 {
            let sample_y = usize::min((y + 2 * row).saturating_sub(4), height - 1);
            #[unroll]
            for column in 0_usize..5 {
                let sample_x = usize::min((x + 2 * column).saturating_sub(4), width - 1);
                detail = f32::max(detail, local[sample_y * width + sample_x]);
            }
        }
        detail
    }

    /// Return the focus vote and a log correction for unsupported diffuse contrast.
    #[cube(expand_only)]
    fn focus_weight(
        source: &Tensor<f32>,
        local: &Tensor<f32>,
        coefficients: &Tensor<f32>,
        broad: f32,
        coverage: &ComptimeOption<Box<[u32]>>,
        pixel: usize,
        width: usize,
        height: usize,
        distance: usize,
        radius: usize,
    ) -> (f32, f32) {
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
        // Use a five-code contrast reference for weak evidence so low-contrast
        // repeated detail can still outweigh the fallback.
        let contrast = 5.0_f32 / 255.0_f32;
        let energy_floor = contrast * contrast;
        let floor = energy_floor * energy_floor * energy_floor;
        let strength = direct + broad;
        let strong = 64.0 * floor;
        let detail_limit = 5.5_f32 / 255.0_f32;
        let weak_detail = fine < detail_limit * detail_limit;
        let mut ramp = 0.0_f32;
        let mut short_ramp = 0.0_f32;
        let mut correction = 0.0_f32;
        if strength < strong || weak_detail {
            let gradual = coarse_variation(
                source, coverage, pixel, width, height, distance, false, true,
            );
            let short = coarse_variation(
                source,
                coverage,
                pixel,
                width,
                height,
                distance / 4,
                false,
                true,
            );
            short_ramp = 2.0 * short;
            ramp = f32::max(gradual, short_ramp);
            if weak_detail && broad > floor {
                let continued = f32::max(short_ramp, f32::min(gradual, 8.0 * short));
                let noise = 2.0_f32 / 255.0_f32;
                let unsupported = f32::max(0.0, continued - (3.0 * fine + noise * noise));
                if unsupported > 0.0 {
                    let nearby = nearby_detail(local, pixel, width, height);
                    let shallow = 1.0 - contrast_gate(nearby, 1.75_f32 / 255.0_f32, detail_limit);
                    // Reduce the borrowed vote where a sustained color ramp
                    // extends through a neighborhood with little resolved detail.
                    let quiet = quiet_weight(unsupported, 1.25_f32 / 255.0_f32);
                    let muted = direct + broad * quiet * quiet;
                    let mut brightness = 0.0_f32;
                    #[unroll]
                    for channel in 0_usize..3 {
                        brightness +=
                            signal(source, pixel * 3 + channel).abs() * channel_weight(channel);
                    }
                    // In deep shadows a small observed ramp gives weak evidence
                    // of spill. Keep the original vote as the signal nears black.
                    let visible =
                        contrast_gate(brightness * brightness, 3.0 * contrast, 8.0 * contrast);
                    correction =
                        2.0 * shallow * visible * f32::ln((muted + floor) / (strength + floor));
                }
            }
        }
        // Preserve the contextual response between neighboring sharp details.
        let base = if strength >= strong {
            strength * strength
        } else {
            let (background, enclosed, _) =
                background_variation(source, coverage, pixel, width, height, distance);
            let coarse_contrast = 6.0_f32 / 255.0_f32;
            let chroma = coarse_variation(
                source,
                coverage,
                pixel,
                width,
                height,
                distance * 3,
                true,
                false,
            );
            let neutral = quiet_weight(chroma, 5.0_f32 / 255.0_f32);
            let clean = neutral * quiet_weight(ramp, 1.5_f32 / 255.0_f32);
            let quiet = 0.08 + 0.92 * quiet_weight(background, coarse_contrast);
            let support = strength / strong;
            // A narrow floor of a textured cavity can be surrounded by a
            // wide contrast but has no sustained ramp across the sample.
            let red = signal(source, pixel * 3);
            let green = signal(source, pixel * 3 + 1);
            let blue = signal(source, pixel * 3 + 2);
            let brightness = f32::max(f32::max(red.abs(), green.abs()), blue.abs());
            let shadow_limit = 16.0_f32 / 255.0_f32;
            let shadow_confidence = if brightness < shadow_limit {
                let surround = coarse_variation(
                    source,
                    coverage,
                    pixel,
                    width,
                    height,
                    distance * 3,
                    false,
                    false,
                );
                let dim =
                    1.0 - contrast_gate(brightness * brightness, 4.0_f32 / 255.0_f32, shadow_limit);
                let contrast = contrast_gate(surround, 1.75_f32 / 255.0_f32, 5.0_f32 / 255.0_f32);
                let pocket = contrast_gate(enclosed, 4.0_f32 / 255.0_f32, 12.0_f32 / 255.0_f32);
                // A flat black patch is less reliable where a wider shadow
                // skirt varies, unless the neighboring samples enclose it.
                1.0 - 0.95 * dim * contrast * (1.0 - pocket)
            } else {
                1.0_f32
            };
            let color_span =
                f32::max(f32::max(red, green), blue) - f32::min(f32::min(red, green), blue);
            let neutral_center = 1.0
                - contrast_gate(
                    color_span * color_span,
                    10.0_f32 / 255.0_f32,
                    32.0_f32 / 255.0_f32,
                );
            // A strongly colored patch needs surrounding contrast before it
            // can borrow additional evidence through a smooth area.
            let pocket = f32::max(
                neutral_center,
                contrast_gate(enclosed, 2.0_f32 / 255.0_f32, 6.0_f32 / 255.0_f32),
            );
            let enclosed_support = neutral * quiet_weight(short_ramp, 6.0_f32 / 255.0_f32);
            let local_support = clean + pocket * (enclosed_support - clean);
            let supported = direct + (support + (1.0 - support) * local_support) * broad;
            // A sustained colored ramp can have larger code differences
            // than a clear shadow. Normalize weak ramp votes by their
            // signal level and preserve the response to resolved texture.
            let intensity = red.abs() * channel_weight(0)
                + green.abs() * channel_weight(1)
                + blue.abs() * channel_weight(2);
            let excess = f32::max(0.0, intensity - 0.20);
            let slack = 1.0 - support;
            let sustained = contrast_gate(ramp, 1.25_f32 / 255.0_f32, 4.5_f32 / 255.0_f32);
            let colorful = contrast_gate(
                color_span * color_span,
                12.0_f32 / 255.0_f32,
                32.0_f32 / 255.0_f32,
            );
            let relative = 1.0 + 20.0 * excess * sustained * colorful * (slack * slack);
            (supported * supported + clean * quiet * shadow_confidence * floor * floor)
                / (relative * relative)
        };
        (base, correction)
    }
}
