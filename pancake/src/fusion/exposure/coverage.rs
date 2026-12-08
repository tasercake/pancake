//! Track original support independently of Gaussian support in Exposure Fusion.

use cubecl::{prelude::*, server::Handle, std::tensor::TensorHandle};

use super::super::buffers::{ImageShape, covered, elementwise, empty};

/// Exact support on the finest grid of the current batch.
#[derive(Default)]
pub(super) struct BatchSupport {
    /// The sole full-frame input until a subsequent frame establishes its support.
    first: Option<TensorHandle>,
    /// Per-pixel support needed only when the batch could have holes or singletons.
    partial: Option<PartialBatch>,
}

/// Counts and an exact sample for positions that have been covered by one frame.
struct PartialBatch {
    /// Number of usable originals at each canvas pixel.
    counts: TensorHandle,
    /// First valid RGB sample. It matters only while the count is one.
    first: TensorHandle,
}

impl BatchSupport {
    /// Record the original RGB before the pyramid spreads its weighted support.
    pub(super) fn record(
        &mut self,
        client: &Client,
        grid: ImageShape,
        image: &TensorHandle,
        coverage: Option<&TensorHandle>,
        frames: usize,
    ) {
        if self.partial.is_none() && coverage.is_none() {
            self.first = (frames == 0).then(|| image.clone());
            return;
        }
        if self.partial.is_none() && frames >= 2 {
            // Two full-coverage sources guarantee support and a blend everywhere.
            return;
        }

        let (groups, dim) = elementwise(client, grid.area);
        let mask = coverage.map(|mask| mask.clone().binding().into_buffer_arg());
        let partial = self.partial.get_or_insert_with(|| {
            let counts = empty(client, grid.area);
            let first = self.first.take().map_or_else(
                || empty(client, grid.samples),
                |source| {
                    mark_full::launch(client, groups.clone(), dim, counts.clone().into_arg());
                    source
                },
            );
            PartialBatch { counts, first }
        });
        record_support::launch(
            client,
            groups,
            dim,
            image.clone().into_arg(),
            mask.into(),
            partial.counts.clone().into_arg(),
            partial.first.clone().into_arg(),
            u32::from(frames == 0),
        );
    }

    /// Use an exact sample where a batch has one contributor and clear holes.
    pub(super) fn restore(&self, client: &Client, grid: ImageShape, batch: &TensorHandle) {
        if let Some(partial) = &self.partial {
            let (groups, dim) = elementwise(client, grid.samples);
            restore_unique::launch(
                client,
                groups,
                dim,
                batch.clone().into_arg(),
                partial.first.clone().into_arg(),
                partial.counts.clone().into_arg(),
            );
        }
    }

    /// Finest-grid counts for partial batches.
    pub(super) fn counts(&self) -> Option<&TensorHandle> {
        self.partial.as_ref().map(|partial| &partial.counts)
    }

    /// A one-frame full-coverage batch can use the original samples directly.
    pub(super) fn single_full(&self) -> Option<TensorHandle> {
        self.first.clone()
    }

    /// Device buffers mutated while recording the current batch.
    pub(super) fn outputs(&self) -> impl Iterator<Item = &Handle> {
        self.partial
            .iter()
            .flat_map(|batch| [&batch.counts.handle, &batch.first.handle])
    }
}

/// Mark the earlier full frame when a partial second frame arrives.
#[cube(launch, expand_only)]
fn mark_full(counts: &mut Tensor<f32>) {
    if ABSOLUTE_POS < counts.len() {
        counts[ABSOLUTE_POS] = 1.0;
    }
}

/// Record one mask, using the frame's original color at newly covered pixels.
#[cube(launch, expand_only)]
fn record_support(
    rgb: &Tensor<f32>,
    mask: ComptimeOption<Box<[u32]>>,
    counts: &mut Tensor<f32>,
    first: &mut Tensor<f32>,
    initialize: u32,
) {
    let pixel = ABSOLUTE_POS;
    if pixel >= counts.len() {
        terminate!();
    }
    let previous = if initialize == 0 {
        counts[pixel]
    } else {
        0.0_f32
    };
    if covered(&mask, pixel) {
        if previous == 0.0_f32 {
            for channel in 0..3 {
                let sample = pixel * 3 + channel;
                first[sample] = rgb[sample];
            }
        }
        counts[pixel] = previous + 1.0;
    } else {
        counts[pixel] = previous;
    }
}

/// Avoid blurring the sole original into surrounding coverage during reconstruction.
#[cube(launch, expand_only)]
fn restore_unique(output: &mut Tensor<f32>, first: &Tensor<f32>, counts: &Tensor<f32>) {
    let sample = ABSOLUTE_POS;
    if sample < output.len() {
        let count = counts[sample / 3];
        if count == 1.0 {
            output[sample] = first[sample];
        } else if count == 0.0_f32 {
            output[sample] = 0.0_f32;
        }
    }
}

/// Add a batch using equal influence only where the batch contains valid pixels.
pub(super) fn merge(
    client: &Client,
    grid: ImageShape,
    batch: &TensorHandle,
    sum: &TensorHandle,
    counts: &mut Option<TensorHandle>,
    support: &BatchSupport,
    previous_batches: u32,
) {
    let initialize = counts.is_none();
    let counts = counts.get_or_insert_with(|| empty(client, grid.area));
    let support = support
        .counts()
        .map(|counts| counts.clone().binding().into_buffer_arg());
    let (groups, dim) = elementwise(client, grid.area);
    merge_supported::launch(
        client,
        groups,
        dim,
        batch.clone().into_arg(),
        support.into(),
        sum.clone().into_arg(),
        counts.clone().into_arg(),
        previous_batches,
        u32::from(initialize),
    );
}

/// Blend once per pixel so its batch count and RGB share the same admission.
#[cube(launch, expand_only)]
fn merge_supported(
    batch: &Tensor<f32>,
    support: ComptimeOption<Box<[f32]>>,
    sum: &mut Tensor<f32>,
    counts: &mut Tensor<f32>,
    previous_batches: u32,
    initialize: u32,
) {
    let pixel = ABSOLUTE_POS;
    if pixel >= counts.len() {
        terminate!();
    }
    let previous = if initialize == 0 {
        counts[pixel]
    } else {
        f32::cast_from(previous_batches)
    };
    let mut has_source = true;
    #[comptime]
    if let ComptimeOption::Some(support) = support {
        has_source = support[pixel] > 0.0_f32;
    }
    for channel in 0..3 {
        let sample = pixel * 3 + channel;
        let prior = if previous > 0.0_f32 {
            sum[sample]
        } else {
            0.0_f32
        };
        sum[sample] = if has_source {
            if previous > 0.0_f32 {
                prior + batch[sample]
            } else {
                batch[sample]
            }
        } else {
            prior
        };
    }
    counts[pixel] = if has_source { previous + 1.0 } else { previous };
}

/// Normalize a covered sum without changing the statistics used by later batches.
pub(super) fn average(
    client: &Client,
    grid: ImageShape,
    sum: &TensorHandle,
    counts: &TensorHandle,
) -> TensorHandle {
    let output = empty(client, grid.samples);
    let (groups, dim) = elementwise(client, grid.samples);
    average_supported::launch(
        client,
        groups,
        dim,
        sum.clone().into_arg(),
        counts.clone().into_arg(),
        output.clone().into_arg(),
    );
    output
}

/// Average only the exposure batches that cover each pixel.
#[cube(launch, expand_only)]
fn average_supported(sum: &Tensor<f32>, counts: &Tensor<f32>, output: &mut Tensor<f32>) {
    let sample = ABSOLUTE_POS;
    if sample < output.len() {
        let count = counts[sample / 3];
        output[sample] = if count > 0.0_f32 {
            sum[sample] / count
        } else {
            0.0_f32
        };
    }
}
