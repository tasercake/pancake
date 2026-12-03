//! Coherent focus evidence and bounded whole-pixel composition.

use cubecl::{prelude::*, std::tensor::TensorHandle};

use super::{
    FocusState, ImageShape, aggregate, elementwise, empty, reflect, sampled_gaussian, upload,
};

/// Extra scratch for Parfait's broad evidence footprint.
#[derive(Debug)]
pub(super) struct Context {
    /// Normalized Gaussian that carries peak evidence along a defocus skirt.
    coefficients: TensorHandle,
    /// Broad evidence after both filter passes.
    evidence: TensorHandle,
    /// Radius of the wide stencil in pixels.
    radius: usize,
}

impl Context {
    /// Bound the context on large focus windows and keep it wider than the local window.
    pub(super) const fn width(local_window: u16) -> u16 {
        let radius = local_window.saturating_mul(8).saturating_add(8);
        // Upper bound limits the cost of a pass at full resolution.
        let capped = if radius < 48 { radius } else { 48 };
        capped.saturating_mul(2).saturating_add(1)
    }

    /// Allocate the additional reusable plane and upload its separable stencil.
    pub(super) fn new(client: &Client, shape: ImageShape, local_window: u16) -> Self {
        let window = Self::width(local_window);
        let radius = window / 2;
        let coefficients = sampled_gaussian(window, f32::from(radius) * 0.375);
        Self {
            coefficients: upload(client, &coefficients),
            evidence: empty(client, shape.area),
            radius: usize::from(radius),
        }
    }

    /// Produce coherent focus weights and accumulate this frame on the existing stream.
    pub(super) fn submit(
        &self,
        state: &FocusState,
        shape: ImageShape,
        frame: &TensorHandle,
        local_radius: usize,
        first: bool,
    ) {
        let client = &state.client;
        let (groups, dim) = elementwise(client, shape.area);
        coherent_energy::launch(
            client,
            groups.clone(),
            dim,
            frame.clone().into_arg(),
            state.energy.clone().into_arg(),
            shape.width,
            shape.height,
        );
        state.filter(shape, local_radius, false, false);
        peak_moment::launch(
            client,
            groups.clone(),
            dim,
            state.weights.clone().into_arg(),
        );
        aggregate::launch(
            client,
            groups.clone(),
            dim,
            state.weights.clone().into_arg(),
            self.coefficients.clone().into_arg(),
            state.luma.clone().into_arg(),
            shape.width,
            shape.height,
            self.radius,
            1,
            0,
            0,
        );
        aggregate::launch(
            client,
            groups.clone(),
            dim,
            state.luma.clone().into_arg(),
            self.coefficients.clone().into_arg(),
            self.evidence.clone().into_arg(),
            shape.width,
            shape.height,
            self.radius,
            0,
            0,
            0,
        );
        composite::launch(
            client,
            groups,
            dim,
            frame.clone().into_arg(),
            state.weights.clone().into_arg(),
            self.evidence.clone().into_arg(),
            state.scores.clone().into_arg(),
            state.image.clone().into_arg(),
            u32::from(first),
        );
    }
}

/// Bound out-of-range values in the focus signal while leaving normal code values linear.
/// The RGB samples used for composition keep their original range.
#[cube(expand_only)]
fn signal(frame: &Tensor<f32>, index: usize) -> f32 {
    let sample = frame[index];
    let unit = f32::max(-1.0, f32::min(sample, 1.0));
    unit * (2.0 - 1.0 / f32::max(sample.abs(), 1.0))
}

/// Pool signed gradients across three parallel scan lines before taking energy.
#[cube(expand_only)]
fn transverse(first: f32, middle: f32, last: f32) -> f32 {
    (first + last) * 0.25 + middle * 0.5
}

/// Use both adjacent differences at each center, preserving repeated one-pixel detail.
/// Coherent chromatic edges can carry focus even where computed luma is flat.
#[cube(launch, expand_only)]
fn coherent_energy(frame: &Tensor<f32>, energy: &mut Tensor<f32>, width: usize, height: usize) {
    let pixel = ABSOLUTE_POS;
    if pixel >= energy.len() {
        terminate!();
    }
    let x = pixel % width;
    let y = pixel / width;
    let left = reflect(x, 0, 1, width);
    let right = reflect(x, 2, 1, width);
    let top = reflect(y, 0, 1, height) * width;
    let middle = y * width;
    let bottom = reflect(y, 2, 1, height) * width;
    let mut total = 0.0_f32;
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
        let channel_weight = if channel == 0 {
            0.299_f32
        } else if channel == 1 {
            0.587_f32
        } else {
            0.114_f32
        };
        total += squared * channel_weight;
    }
    energy[pixel] = total * 0.5;
}

/// Preserve peaks of locally supported energy when averaging over the broad footprint.
/// Sampling a third moment favors one steep transition over many shallow slopes.
#[cube(launch, expand_only)]
fn peak_moment(energy: &mut Tensor<f32>) {
    let pixel = ABSOLUTE_POS;
    if pixel >= energy.len() {
        terminate!();
    }
    let value = energy[pixel];
    energy[pixel] = value * value * value;
}

/// Interpolate inside the source interval even for arbitrary finite signed RGB values.
#[cube(expand_only)]
fn between(previous: f32, current: f32, fraction: f32) -> f32 {
    if previous == current {
        previous
    } else {
        // Subtracting values of opposite signs can overflow even when their blend is finite.
        let blended = if (previous < 0.0) != (current < 0.0) {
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

/// Maintain a convex RGB mean. The floor keeps the weak-evidence fallback well defined.
#[cube(launch, expand_only)]
fn composite(
    source: &Tensor<f32>,
    local: &Tensor<f32>,
    context: &Tensor<f32>,
    totals: &mut Tensor<f32>,
    output: &mut Tensor<f32>,
    first: u32,
) {
    let pixel = ABSOLUTE_POS;
    if pixel >= local.len() {
        terminate!();
    }
    // Match the moment of roughly two 8-bit code steps of directional contrast.
    let floor = 2.0_f32 / 255.0_f32;
    let floor_cubed = floor * floor * floor;
    // Strong context helps keep the same source through weak tails of a sharp edge.
    let strength = (local[pixel] + 16.0 * context[pixel]) / 17.0 + floor_cubed * floor_cubed;
    let weight = strength * strength;
    let offset = pixel * 3;
    if first != 0 {
        totals[pixel] = weight;
        for channel in 0..3 {
            output[offset + channel] = source[offset + channel];
        }
    } else {
        let total = totals[pixel] + weight;
        let fraction = weight / total;
        totals[pixel] = total;
        for channel in 0..3 {
            let address = offset + channel;
            output[address] = between(output[address], source[address], fraction);
        }
    }
}
