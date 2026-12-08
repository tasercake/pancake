//! Streaming multiscale exposure fusion.

use std::fmt;

use cubecl::prelude::*;
use cubecl::std::tensor::TensorHandle;

use crate::registration::{Coverage, ResidentRgb};

mod coverage;
mod levels;
mod pyramid;
mod weights;

#[cfg(test)]
mod tests;

use super::buffers::{ImageShape, empty, read_image, upload, upload_coverage};
use coverage::BatchSupport;
use levels::Level;
use pyramid::{grids, reconstruct, reduce, reduce_supported};

/// Maximum frames retained by the exposure batch tree before reconstruction.
const EXPOSURE_BATCH_SIZE: usize = 4;

/// Bounded stream of frames in a common coordinate system.
///
/// Each added frame completes its device work before returning. Persistent
/// statistics scale with image size and pyramid depth independently of the
/// frame count. The caller owns registration, output, and scheduling.
pub struct ExposureAccumulator {
    /// Selected compute stream; CPU and physical GPUs dispatch the same kernels.
    client: Client,
    /// Untiled input and output grid.
    grid: ImageShape,
    /// Statistics ordered from the original grid to the smallest grid.
    levels: Vec<Level>,
    /// Accepted frames since the current batch began.
    frames: usize,
    /// Running sum of fully reconstructed exposure batches.
    batch_sum: Option<TensorHandle>,
    /// Valid batches at each pixel once any batch has partial coverage.
    batch_counts: Option<TensorHandle>,
    /// Finest-grid support and sole contributors for the current batch.
    support: BatchSupport,
    /// Whether the working budget accommodates sparse-source staging.
    coverage_available: bool,
    /// Number of exposure batches represented in the sum.
    batches: u32,
    /// A failed submission leaves the stream's retained output unusable.
    failure: Option<String>,
}

impl fmt::Debug for ExposureAccumulator {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ExposureAccumulator")
            .field("grid", &self.grid)
            .field("frames", &self.frames)
            .field("batches", &self.batches)
            .finish_non_exhaustive()
    }
}

impl ExposureAccumulator {
    /// Allocate a streaming accumulator for already registered RGB frames.
    ///
    /// Logical arrays and staging are checked before starting the known device.
    ///
    /// # Errors
    /// Returns an error for invalid dimensions, an unsupported pyramid depth,
    /// or a request above the caller's working-data budget.
    pub fn new(
        device: &cubecl::Device,
        width: usize,
        height: usize,
        pyramid_levels: usize,
        max_working_bytes: usize,
    ) -> Result<Self, String> {
        let grid = ImageShape::new([width, height])?;
        if pyramid_levels > 32 {
            return Err(format!(
                "fusion pyramid depth {pyramid_levels} is outside 0..=32"
            ));
        }
        let grids = grids(grid, pyramid_levels)?;
        validate_budget(&grids, grid, max_working_bytes)?;
        let coverage_available =
            budget(&grids, grid)?.saturating_add(grid.area.saturating_mul(16)) <= max_working_bytes;
        let client = device.client();
        validate_buffer_limit(grid, client.properties().memory.max_page_size)?;
        let levels = grids
            .into_iter()
            .map(|level| Level::new(&client, level))
            .collect();
        Ok(Self {
            client,
            grid,
            levels,
            frames: 0,
            batch_sum: None,
            batch_counts: None,
            support: BatchSupport::default(),
            coverage_available,
            batches: 0,
            failure: None,
        })
    }

    /// Add the next finite interleaved RGB frame at its original precision.
    ///
    /// # Errors
    /// Returns a shape, nonfinite-sample, arithmetic or runtime completion error.
    pub fn add_frame(&mut self, rgb: &[f32]) -> Result<(), String> {
        cubecl::future::block_on(self.add_normalized_frame(rgb, None, &Coverage::Full))
    }

    /// Whether a partly covered frame can enter this accumulator.
    pub(crate) const fn accepts_partial_coverage(&self) -> bool {
        self.coverage_available
    }

    /// Add host samples or reuse a resident frame from a validated source image.
    /// # Errors
    /// Returns a sample, device ownership, layout, or runtime completion error.
    #[expect(
        clippy::future_not_send,
        reason = "The original upload belongs to the calling compute stream"
    )]
    pub(crate) async fn add_normalized_frame(
        &mut self,
        rgb: &[f32],
        resident: Option<ResidentRgb>,
        coverage: &Coverage,
    ) -> Result<(), String> {
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        if !matches!(coverage, Coverage::Full) && !self.coverage_available {
            return Err(
                "fusion working-data budget exceeded for partial exposure coverage".to_owned(),
            );
        }
        let image = if let Some(input) = resident {
            input.into_tensor(&self.client, self.grid.width, self.grid.height)?
        } else {
            self.grid.validate(rgb)?;
            upload(&self.client, rgb)
        };
        let result = self.submit_frame(image, coverage).await;
        if let Err(error) = &result {
            self.failure = Some(error.clone());
        }
        result
    }

    /// Queue the shared pipeline, then check all mutated output buffers.
    ///
    /// # Errors
    /// Returns resource, submission or completed-kernel errors.
    async fn submit_frame(
        &mut self,
        image: TensorHandle,
        coverage: &Coverage,
    ) -> Result<(), String> {
        let mask = upload_coverage(&self.client, coverage);
        self.support
            .record(&self.client, self.grid, &image, mask.as_ref(), self.frames);
        if let Some(mask) = mask {
            self.submit_supported(image, &mask)?;
        } else {
            self.submit_full(image)?;
        }
        self.frames = self
            .frames
            .checked_add(1)
            .ok_or("fusion frame count overflow")?;
        if self.frames == EXPOSURE_BATCH_SIZE {
            self.finish_batch()?;
        }
        let outputs = self
            .levels
            .iter()
            .flat_map(Level::outputs)
            .chain(self.batch_sum.iter().map(|sum| &sum.handle))
            .chain(self.batch_counts.iter().map(|counts| &counts.handle))
            .chain(self.support.outputs());
        self.client
            .sync_buffers(outputs)
            .await
            .map_err(|error| error.to_string())
    }

    /// Blend a fully covered source with the original arithmetic path.
    /// # Errors
    /// Returns unaddressable intermediate geometry.
    fn submit_full(&self, mut image: TensorHandle) -> Result<(), String> {
        let first = self.frames == 0;
        let mut weights = weights::weights(&self.client, &image, self.grid);
        let mut levels = self.levels.iter().peekable();
        while let Some(level) = levels.next() {
            let Some(next) = levels.peek() else {
                level.accumulate(&self.client, &image, None, &weights, first);
                break;
            };
            let (coarse, reduced_weights) =
                reduce(&self.client, &image, &weights, level.grid, next.grid)?;
            level.accumulate(
                &self.client,
                &image,
                Some((&coarse, next.grid)),
                &weights,
                first,
            );
            weights = reduced_weights;
            image = coarse;
        }

        Ok(())
    }

    /// Keep validity, RGB and exposure weights on the same reduced grid.
    /// # Errors
    /// Returns unaddressable intermediate geometry.
    fn submit_supported(&self, image: TensorHandle, coverage: &TensorHandle) -> Result<(), String> {
        let mut fine = weights::supported(&self.client, &image, coverage, self.grid);
        drop(image);
        let first = self.frames == 0;
        let mut levels = self.levels.iter().peekable();
        while let Some(level) = levels.next() {
            let Some(next) = levels.peek() else {
                level.accumulate_supported(&self.client, &fine, None, first);
                break;
            };
            let coarse = reduce_supported(&self.client, &fine, level.grid, next.grid)?;
            level.accumulate_supported(&self.client, &fine, Some((&coarse, next.grid)), first);
            fine = coarse;
        }
        Ok(())
    }

    /// Reconstruct and read back an output on the original (possibly odd) grid.
    ///
    /// # Errors
    /// Returns a runtime or numerical error, or an error for an empty stream.
    pub fn finish(self) -> Result<Vec<f32>, String> {
        cubecl::future::block_on(self.finish_async())
    }

    /// Reconstruct and await the output in its original geometry.
    ///
    /// # Errors
    /// Returns an empty-stream, numerical, or device readback failure.
    pub(crate) async fn finish_async(mut self) -> Result<Vec<f32>, String> {
        if let Some(error) = self.failure.take() {
            return Err(error);
        }
        if self.frames > 0 {
            self.finish_batch()?;
        }
        let output = self
            .batch_sum
            .ok_or("cannot finish fusion without frames")?;
        if let Some(counts) = self.batch_counts {
            let output = coverage::average(&self.client, self.grid, &output, &counts);
            return read_image(&self.client, output, self.grid.samples).await;
        }
        let (blocks, threads) = elementwise(&self.client, self.grid.samples);
        levels::average_batches::launch(
            &self.client,
            blocks,
            threads,
            output.clone().into_arg(),
            self.batches,
        );
        read_image(&self.client, output, self.grid.samples).await
    }

    /// Reconstruct a display sample using the scratch budget for final readback.
    ///
    /// When an exposure batch is open, publish it once it has been merged with
    /// earlier batches so the preview count describes exactly what it shows.
    ///
    /// # Errors
    /// Returns a reconstruction or device readback failure.
    pub(crate) async fn preview(&self) -> Result<Option<super::preview::PreviewRaster>, String> {
        let (image, divisor) = if let Some(sum) = &self.batch_sum {
            if self.frames != 0 {
                return Ok(None);
            }
            self.batch_counts.as_ref().map_or_else(
                || (sum.clone(), self.batches),
                |counts| (coverage::average(&self.client, self.grid, sum, counts), 1),
            )
        } else {
            (self.reconstruct()?, 1)
        };
        super::preview::capture(&self.client, &image, self.grid, divisor)
            .await
            .map(Some)
    }

    /// Keep the partial batch exactly as influential as each set of four.
    ///
    /// # Errors
    /// Returns an error if reconstruction fails or the batch count overflows.
    fn finish_batch(&mut self) -> Result<(), String> {
        let output = self.reconstruct()?;
        let first = self.batch_sum.is_none();
        let sum = self
            .batch_sum
            .get_or_insert_with(|| empty(&self.client, self.grid.samples));
        if self.batch_counts.is_some() || self.support.counts().is_some() {
            coverage::merge(
                &self.client,
                self.grid,
                &output,
                sum,
                &mut self.batch_counts,
                &self.support,
                self.batches,
            );
        } else {
            let (blocks, threads) = elementwise(&self.client, self.grid.samples);
            levels::accumulate_batch::launch(
                &self.client,
                blocks,
                threads,
                output.into_arg(),
                sum.clone().into_arg(),
                u32::from(first),
            );
        }
        self.support = BatchSupport::default();
        self.frames = 0;
        self.batches = self
            .batches
            .checked_add(1)
            .ok_or("exposure batch count overflow")?;
        Ok(())
    }

    /// Traverse adjacent scales from the coarsest plane to the input grid.
    ///
    /// # Errors
    /// Returns an error if the pyramid has no input grid.
    fn reconstruct(&self) -> Result<TensorHandle, String> {
        if self.batch_counts.is_some()
            && let Some(first) = self.support.single_full()
        {
            return Ok(first);
        }
        let mut levels = self.levels.iter().rev();
        let coarsest = levels.next().ok_or("missing source grid")?;
        let mut output = coarsest.finish(&self.client);
        let mut coarse_grid = coarsest.grid;
        for level in levels {
            let band = level.finish(&self.client);
            output = reconstruct(&self.client, &band, output, level.grid, coarse_grid);
            coarse_grid = level.grid;
        }
        self.support.restore(&self.client, self.grid, &output);
        Ok(output)
    }
}

/// Check f32 planes plus conservative host staging and reusable kernel scratch.
///
/// # Errors
/// Returns an error if the working set exceeds the budget or host addressing.
fn validate_budget(grids: &[ImageShape], grid: ImageShape, available: usize) -> Result<(), String> {
    let required = budget(grids, grid)?;
    if required > available {
        return Err(format!(
            "fusion working-data budget exceeded: needs {required} bytes, have {available}"
        ));
    }
    Ok(())
}

/// Compute the same conservative estimate used to admit an exposure bracket.
/// # Errors
/// Returns an invalid layout or overflow.
pub(crate) fn minimum_bytes(dimensions: [usize; 2], levels: usize) -> Result<usize, String> {
    let grid = ImageShape::new(dimensions)?;
    budget(&grids(grid, levels)?, grid)
}

/// Count persistent planes and peak staging before allocating the multiscale pyramid.
/// # Errors
/// Returns working-byte overflow.
fn budget(grids: &[ImageShape], grid: ImageShape) -> Result<usize, String> {
    let persistent_bytes_per_pixel = 16;
    let total_persistent = grids
        .iter()
        .try_fold(0_usize, |total, level| {
            total.checked_add(level.area.checked_mul(persistent_bytes_per_pixel)?)
        })
        .ok_or("fusion persistent byte count overflow")?;
    let scratch_and_staging = grid
        .area
        .checked_mul(80)
        .ok_or("fusion scratch byte count overflow")?;
    total_persistent
        .checked_add(scratch_and_staging)
        .ok_or_else(|| "fusion byte count overflow".into())
}

/// Require the largest packed source or coefficient allocation to fit a page.
///
/// # Errors
/// Returns an error for an unaddressable or oversized allocation.
fn validate_buffer_limit(grid: ImageShape, limit: u64) -> Result<(), String> {
    let required = grid
        .samples
        .checked_mul(size_of::<f32>())
        .and_then(|bytes| u64::try_from(bytes).ok())
        .ok_or("fusion buffer bytes overflow")?;
    if required > limit {
        return Err(format!(
            "fusion device buffer needs {required} bytes, limit is {limit}"
        ));
    }
    Ok(())
}

/// Reuse one kernel specialization through all pyramid levels.
///
/// Choose the device's normal full workgroup once by policy. Every multiscale
/// kernel bounds its own tail lanes, so shrinking levels only change the number
/// of groups. Otherwise small levels repeatedly compile the same operation.
fn elementwise(client: &Client, elements: usize) -> (CubeCount, CubeDim) {
    let workgroup_limit = client.properties().hardware.max_units_per_cube;
    let full_workgroup = usize::try_from(workgroup_limit).unwrap_or(usize::MAX);
    let dimensions = CubeDim::new(client, full_workgroup);
    (
        cubecl::calculate_cube_count_elemwise(client, elements, dimensions),
        dimensions,
    )
}
