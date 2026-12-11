//! Ordered convolution for Parfait's nonnegative focus evidence.

use cubecl::{prelude::*, std::tensor::TensorHandle};

use super::{elementwise, reflect};

use kernels::convolve;
pub(super) use kernels::direct;

/// Adjacent output pixels each lane accumulates along the filter axis.
const OUTPUTS: usize = 8;

/// Samples carried from one group of taps to the next.
const CARRY: usize = OUTPUTS - 1;

/// Samples needed to apply a group of taps to all of a lane's outputs.
const WINDOW: usize = OUTPUTS + CARRY;

/// The dimensions of one shared tile, including its filter radius.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct Tile {
    /// Whether the taps advance across columns.
    horizontal: bool,
    /// Horizontal work items.
    columns: u16,
    /// Vertical work items.
    rows: u16,
    /// Samples required on either side of each output.
    radius: usize,
}

impl Tile {
    /// Keep adjacent columns together for both axes.
    const fn new(horizontal: bool, radius: usize) -> Self {
        let (columns, rows) = if horizontal { (32, 4) } else { (16, 8) };
        Self {
            horizontal,
            columns,
            rows,
            radius,
        }
    }

    /// The number of work items along and across the filter axis.
    fn lanes(self) -> (usize, usize) {
        if self.horizontal {
            (usize::from(self.columns), usize::from(self.rows))
        } else {
            (usize::from(self.rows), usize::from(self.columns))
        }
    }

    /// Number of input positions along the axis, including the reflected halo.
    fn extent(self) -> usize {
        self.lanes()
            .0
            .saturating_mul(OUTPUTS)
            .saturating_add(self.radius.saturating_mul(2))
    }

    /// The output rectangle in image coordinates.
    fn output_size(self) -> (usize, usize) {
        let (along, across) = self.lanes();
        let along = along.saturating_mul(OUTPUTS);
        if self.horizontal {
            (along, across)
        } else {
            (across, along)
        }
    }

    /// The shared length of each of the interleaved tap groups.
    fn span(self) -> usize {
        self.extent().div_ceil(OUTPUTS)
    }

    /// Number of shared samples, rounded to include complete tap groups.
    fn storage(self) -> usize {
        self.span()
            .saturating_mul(OUTPUTS)
            .saturating_mul(self.lanes().1)
    }
}

/// Apply one contextual pass to a validated image.
///
/// The horizontal pass cubes the trusted energy while loading its halo.
/// The vertical pass reads the horizontal result.
pub(super) fn launch(
    client: &Client,
    [width, height]: [usize; 2],
    input: &TensorHandle,
    coefficients: &TensorHandle,
    output: &TensorHandle,
    radius: usize,
    horizontal: bool,
) {
    let tile = Tile::new(horizontal, radius);
    let dim = CubeDim::new_2d(u32::from(tile.columns), u32::from(tile.rows));
    let limits = &client.properties().hardware;
    if dim.num_elems() > limits.max_units_per_cube
        || (dim.x > limits.max_cube_dim.0 || dim.y > limits.max_cube_dim.1)
        || tile.storage().saturating_mul(size_of::<f32>()) > limits.max_shared_memory_size
    {
        let (groups, dim) = elementwise(client, width.saturating_mul(height));
        direct::launch(
            client,
            groups,
            dim,
            input.clone().into_arg(),
            coefficients.clone().into_arg(),
            output.clone().into_arg(),
            width,
            height,
            radius,
            horizontal,
            horizontal,
        );
        return;
    }
    let (tile_width, tile_height) = tile.output_size();
    let tiles_x = width.div_ceil(tile_width);
    let tiles = tiles_x.saturating_mul(height.div_ceil(tile_height));
    let groups = cubecl::calculate_cube_count_elemwise(client, tiles, CubeDim::new_single());
    convolve::launch(
        client,
        groups,
        dim,
        input.clone().into_arg(),
        coefficients.clone().into_arg(),
        output.clone().into_arg(),
        width,
        height,
        tiles_x,
        tile,
    );
}

/// Taper the local context and a weaker extension into the open background.
/// The outer term extends strong, resolved silhouettes past diffuse echoes.
pub(super) fn context_coefficients(window: u16) -> Vec<f32> {
    let radius = f32::from(window / 2);
    let mut coefficients = (0..window)
        .map(|tap| {
            let offset = (f32::from(tap) - radius) / radius;
            let taper = |position: f32| {
                let gaussian = libm::expf(-0.5 * (position / 0.46).powi(2));
                gaussian * position.mul_add(-position, 1.0).max(0.0).powi(4)
            };
            0.002_f32.mul_add(taper(offset), taper(2.0 * offset))
        })
        .collect::<Vec<_>>();
    let total = coefficients.iter().sum::<f32>();
    for coefficient in &mut coefficients {
        *coefficient /= total;
    }
    coefficients
}

/// Read fine evidence or derive the broad seed at the original float precision.
#[cube(expand_only)]
fn evidence(sample: f32, #[comptime] cube_input: bool) -> f32 {
    if comptime![cube_input] {
        sample * sample * sample
    } else {
        sample
    }
}

/// Keep the product rounded before each addition, as in the original
/// aggregation. The evidence and coefficients make the product nonnegative.
#[cube(expand_only)]
fn tap_product(sample: f32, coefficient: f32) -> f32 {
    (sample * coefficient).abs()
}

/// Fold one line in increasing tap order, using direct addresses in the interior.
#[cube(expand_only)]
pub(super) fn direct_sum(
    input: &Tensor<f32>,
    coefficients: &Tensor<f32>,
    pixel: usize,
    width: usize,
    height: usize,
    radius: usize,
    #[comptime] horizontal: bool,
    #[comptime] cube_input: bool,
) -> f32 {
    let (site, length, stride) = if comptime![horizontal] {
        (pixel % width, width, 1_usize)
    } else {
        (pixel / width, height, width)
    };
    let mut sum = 0.0_f32;
    if site >= radius && site + radius < length {
        let mut address = pixel - radius * stride;
        for tap in 0..2 * radius + 1 {
            sum += tap_product(evidence(input[address], cube_input), coefficients[tap]);
            address += stride;
        }
    } else {
        let start = pixel - site * stride;
        for tap in 0..2 * radius + 1 {
            let sample = input[start + reflect(site, tap, radius, length) * stride];
            sum += tap_product(evidence(sample, cube_input), coefficients[tap]);
        }
    }
    sum
}

/// Keep lanes in adjacent shared addresses for each tap of a group. The
/// physical row pitch stays contiguous along columns for either axis.
#[cube(expand_only)]
fn slot(axis: usize, across: usize, #[comptime] tile: Tile) -> usize {
    let span = comptime![tile.span()];
    let axis = (axis % OUTPUTS) * span + axis / OUTPUTS;
    if comptime![tile.horizontal] {
        across * comptime![span.saturating_mul(OUTPUTS)] + axis
    } else {
        axis * comptime![usize::from(tile.columns)] + across
    }
}

/// Reflect the halo, using a direct coordinate when the left fold is enough.
#[cube(expand_only)]
fn halo(origin: usize, site: usize, radius: usize, length: usize) -> usize {
    let point = origin + site;
    let distance = if point >= radius {
        point - radius
    } else {
        radius - point
    };
    if distance < length {
        distance
    } else {
        reflect(origin, site, radius, length)
    }
}

#[cfg_attr(
    not(test),
    expect(
        clippy::missing_docs_in_private_items,
        reason = "CubeCL generates private fields for these compile-time launch arguments without a documentation hook"
    )
)]
mod kernels {
    use cubecl::prelude::*;

    use super::{CARRY, OUTPUTS, Tile, WINDOW, direct_sum, evidence, halo, slot, tap_product};

    /// Run a short pass directly, or use it on devices with limited shared memory.
    #[cube(launch, expand_only)]
    pub(in super::super) fn direct(
        input: &Tensor<f32>,
        coefficients: &Tensor<f32>,
        output: &mut Tensor<f32>,
        width: usize,
        height: usize,
        radius: usize,
        #[comptime] horizontal: bool,
        #[comptime] cube_input: bool,
    ) {
        let pixel = ABSOLUTE_POS;
        if pixel >= output.len() {
            terminate!();
        }
        output[pixel] = direct_sum(
            input,
            coefficients,
            pixel,
            width,
            height,
            radius,
            horizontal,
            cube_input,
        );
    }

    /// Cache the reflected halo and reuse overlapping samples between taps.
    #[cube(launch, expand_only)]
    pub(super) fn convolve(
        input: &Tensor<f32>,
        coefficients: &Tensor<f32>,
        output: &mut Tensor<f32>,
        width: usize,
        height: usize,
        tiles_x: usize,
        #[comptime] tile: Tile,
    ) {
        let (out_width, out_height) = comptime![tile.output_size()];
        let x = CUBE_POS % tiles_x * out_width;
        let y = CUBE_POS / tiles_x * out_height;
        let col = UNIT_POS_X as usize;
        let row = UNIT_POS_Y as usize;
        let (origin, line, axis, across, length, lines, stride, pitch) =
            if comptime![tile.horizontal] {
                (x, y + row, col, row, width, height, 1_usize, width)
            } else {
                (y, x + col, row, col, height, width, width, 1_usize)
            };
        let (lanes, _) = comptime![tile.lanes()];
        let extent = comptime![tile.extent()];
        let mut samples = Shared::new_slice(comptime![tile.storage()]);
        if line < lines && origin < length {
            for chunk in 0..comptime![extent.div_ceil(lanes)] {
                let site = axis + chunk * lanes;
                if site < extent {
                    let source = halo(origin, site, tile.radius, length);
                    let value = input[line * pitch + source * stride];
                    samples[slot(site, across, tile)] = evidence(value, comptime![tile.horizontal]);
                }
            }
        }
        sync_cube();
        let first = axis * OUTPUTS;
        if line >= lines || origin + first >= length {
            terminate!();
        }
        let mut sums = Array::<f32>::new(OUTPUTS);
        let mut window = Array::<f32>::new(WINDOW);
        #[unroll]
        for lane in 0..OUTPUTS {
            sums[lane] = 0.0_f32;
        }
        #[unroll]
        for offset in 0..CARRY {
            window[offset] = samples[slot(first + offset, across, tile)];
        }
        let taps = comptime![tile.radius.saturating_mul(2).saturating_add(1)];
        for block in 0..comptime![taps / OUTPUTS] {
            #[unroll]
            for offset in 0..OUTPUTS {
                let site = first + block * OUTPUTS + CARRY + offset;
                window[CARRY + offset] = samples[slot(site, across, tile)];
            }
            #[unroll]
            for tap in 0..OUTPUTS {
                let coefficient = coefficients[block * OUTPUTS + tap];
                #[unroll]
                for lane in 0..OUTPUTS {
                    sums[lane] += tap_product(window[tap + lane], coefficient);
                }
            }
            #[unroll]
            for offset in 0..CARRY {
                window[offset] = window[OUTPUTS + offset];
            }
        }
        for tap in comptime![(taps / OUTPUTS).saturating_mul(OUTPUTS)]..taps {
            let coefficient = coefficients[tap];
            #[unroll]
            for lane in 0..OUTPUTS {
                let sample = samples[slot(first + tap + lane, across, tile)];
                sums[lane] += tap_product(sample, coefficient);
            }
        }
        #[unroll]
        for lane in 0..OUTPUTS {
            let site = origin + first + lane;
            if site < length {
                output[line * pitch + site * stride] = sums[lane];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Tile;

    /// Check output rectangles, reflected halos and the rounded shared pitch.
    /// # Errors
    /// Returns the first tile whose geometry differs from the launch contract.
    #[test]
    fn tile_geometry_covers_the_output_and_halo() -> Result<(), String> {
        for (tile, output, extent, span, storage) in [
            (Tile::new(true, 65), (256, 4), 386, 49, 1568),
            (Tile::new(false, 65), (16, 64), 194, 25, 3200),
            (Tile::new(true, 0), (256, 4), 256, 32, 1024),
        ] {
            let actual = (
                tile.output_size(),
                tile.extent(),
                tile.span(),
                tile.storage(),
            );
            if actual != (output, extent, span, storage) {
                return Err(format!("incorrect geometry for {tile:?}: {actual:?}"));
            }
        }
        Ok(())
    }
}
