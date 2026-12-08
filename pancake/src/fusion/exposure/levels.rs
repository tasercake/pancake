//! Per-level weighted accumulation for exposure fusion.

use cubecl::prelude::*;
use cubecl::server::Handle;
use cubecl::std::tensor::TensorHandle;

use super::super::buffers::{ImageShape, empty};
use super::elementwise;
use super::pyramid::expanded;

/// Resident output and scores for one level of a streaming pyramid.
#[derive(Debug)]
pub(super) struct Level {
    /// Dimensions of the RGB and scalar surfaces.
    pub(super) grid: ImageShape,
    /// Weighted sum of RGB bands.
    primary: TensorHandle,
    /// Sum of exposure weights.
    scores: TensorHandle,
}

impl Level {
    /// Allocate fixed-size device state for one level.
    pub(super) fn new(client: &Client, grid: ImageShape) -> Self {
        Self {
            grid,
            primary: empty(client, grid.samples),
            scores: empty(client, grid.area),
        }
    }

    /// Return every live output handle that the current frame may have changed.
    pub(super) const fn outputs(&self) -> [&Handle; 2] {
        [&self.primary.handle, &self.scores.handle]
    }

    /// Accumulate new coefficients beginning with a completely defined first frame.
    pub(super) fn accumulate(
        &self,
        client: &Client,
        fine: &TensorHandle,
        coarse: Option<(&TensorHandle, ImageShape)>,
        weights: &TensorHandle,
        first: bool,
    ) {
        let (blocks, threads) = elementwise(client, self.grid.area);
        let (lower, lower_width, lower_height) = coarse.map_or((fine, 0, 0), |(lower, grid)| {
            (lower, grid.width, grid.height)
        });
        add_weighted::launch(
            client,
            blocks,
            threads,
            fine.clone().into_arg(),
            lower.clone().into_arg(),
            weights.clone().into_arg(),
            self.primary.clone().into_arg(),
            self.scores.clone().into_arg(),
            u32::from(first),
            self.grid.width,
            lower_width,
            lower_height,
        );
    }

    /// Finish one band. The next batch overwrites the resulting device buffers.
    pub(super) fn finish(&self, client: &Client) -> TensorHandle {
        let (blocks, threads) = elementwise(client, self.grid.samples);
        normalize::launch(
            client,
            blocks,
            threads,
            self.primary.clone().into_arg(),
            self.scores.clone().into_arg(),
        );
        self.primary.clone()
    }
}

/// Accumulate weighted coefficients, deriving a band when a lower grid exists.
///
/// A zero lower width identifies the top Gaussian level. Otherwise the lower level is expanded at the original pixel grid.
#[cube(launch, expand_only)]
fn add_weighted(
    fine: &Tensor<f32>,
    lower: &Tensor<f32>,
    weight: &Tensor<f32>,
    primary: &mut Tensor<f32>,
    scores: &mut Tensor<f32>,
    first: u32,
    width: usize,
    lower_width: usize,
    lower_height: usize,
) {
    let pixel = ABSOLUTE_POS;
    if pixel >= scores.len() {
        terminate!();
    }
    let address = pixel * 3;
    let score = weight[pixel];
    if first != 0 {
        scores[pixel] = score;
    } else {
        scores[pixel] += score;
    }

    for channel in 0..3 {
        let sample = address + channel;
        let mut coefficient = fine[sample];
        if lower_width != 0 {
            let x = pixel % width;
            let y = pixel / width;
            coefficient -= expanded(lower, x, y, channel, lower_width, lower_height);
        }
        let scaled = score * coefficient;
        if first != 0 {
            primary[sample] = scaled;
        } else {
            primary[sample] += scaled;
        }
    }
}

/// Obtain one weighted exposure band before reconstructing the batch.
#[cube(launch, expand_only)]
fn normalize(primary: &mut Tensor<f32>, scores: &Tensor<f32>) {
    let sample = ABSOLUTE_POS;
    if sample >= primary.len() {
        terminate!();
    }
    primary[sample] /= scores[sample / 3];
}

/// Add a reconstructed exposure batch at equal weight to earlier batches.
#[cube(launch, expand_only)]
pub(super) fn accumulate_batch(image: &Tensor<f32>, sum: &mut Tensor<f32>, first: u32) {
    let sample = ABSOLUTE_POS;
    if sample >= sum.len() {
        terminate!();
    }
    if first != 0 {
        sum[sample] = image[sample];
    } else {
        sum[sample] += image[sample];
    }
}

/// Scale the sum of equal-weight exposure batches to their mean.
#[cube(launch, expand_only)]
pub(super) fn average_batches(sum: &mut Tensor<f32>, batches: u32) {
    let sample = ABSOLUTE_POS;
    if sample >= sum.len() {
        terminate!();
    }
    sum[sample] /= f32::cast_from(batches);
}
