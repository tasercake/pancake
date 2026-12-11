//! Portable image sampling and registration scoring.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use cubecl::bytes::Bytes;
use cubecl::prelude::*;
use cubecl::std::tensor::TensorHandle;
use cubecl_environment::stream::Stream;

use super::{
    ResidentRgb, Transform,
    geometry::{Affine, Bounds, Extent, Frame},
    resample::{self, Resampling},
    tiles::{self, PIECE},
};

/// Limit one warp output allocation to one MiB of f32 samples.
const WARP_TILE: usize = 262_144;
/// Number of texture samples contributing to one correlation record.
const SCORE_BLOCK: usize = 64;
/// Use one workgroup shape for score batches of every size.
const SCORE_GROUP: usize = 128;
/// Number of sufficient statistics produced by each score block.
const MOMENTS: usize = 6;
/// Minimum fraction of the reference grid that a candidate must cover.
const MIN_SCORE_COVERAGE: f64 = 0.6;

#[cfg(target_family = "wasm")]
thread_local! {
    /// Keep small WebGPU score mappings out of the full-resolution staging pool.
    static SCORE_STREAM: Stream = Stream::new();
}

/// Sampling area used during search and validation.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum ScoreArea {
    /// Keep the optimization grid away from uncertain image boundaries.
    Interior,
    /// Include detail near the image edges.
    Whole,
}

impl ScoreArea {
    /// Number of excluded pixels at each end of a reference axis.
    pub(super) const fn margin(self, length: usize) -> usize {
        match self {
            Self::Interior => length / 8,
            Self::Whole => 0,
        }
    }
}

/// Resample one RGB source into a reference-space rectangle.
///
/// The source upload remains resident across output tiles. The same bounded
/// cubic and low-pass filters run on CPU and GPU. Uncovered centers are zero.
///
/// # Errors
///
/// Returns a budget, coordinate, readback, or nonfinite sample error. The
/// caller must supply a device whose runtime is available to this build.
pub fn warp(
    device: &cubecl::Device,
    frame: Frame<'_>,
    transform: Affine,
    output: Bounds,
    working_budget: usize,
) -> Result<Vec<f32>, String> {
    cubecl::future::block_on(warp_async(device, frame, transform, output, working_budget))
}

/// Sample one reference-space crop and await its device output tiles.
///
/// # Errors
/// Returns invalid coordinates, a resource limit, or a readback failure.
pub async fn warp_async(
    device: &cubecl::Device,
    frame: Frame<'_>,
    transform: Affine,
    output: Bounds,
    working_budget: usize,
) -> Result<Vec<f32>, String> {
    warp_with_sampling(
        device,
        frame,
        transform.into(),
        output,
        working_budget,
        Resampling::Cubic,
    )
    .await
}

/// Render an applied map using the sampler stored with its recipe.
/// # Errors
/// Returns invalid geometry, an allocation limit, or a device readback failure.
#[expect(
    clippy::redundant_pub_crate,
    reason = "the registration job shares this item without exposing it as a public API"
)]
pub(crate) async fn warp_with_sampling(
    device: &cubecl::Device,
    frame: Frame<'_>,
    transform: Transform,
    output: Bounds,
    working_budget: usize,
    sampling: Resampling,
) -> Result<Vec<f32>, String> {
    let expected = output.extent.samples()?;
    let tile = expected.min(WARP_TILE);
    let client = device.client();
    let transform = transform.validate_canvas(output)?;
    // Full uploads remain useful for small images, including the legacy rule.
    let upload_limit = upload_capacity(&client)?;
    let budget = check_budget(frame.samples.len(), expected, tile, working_budget);
    // Retain the direct budget limit for warps that fit in a single dispatch.
    if sampling == Resampling::Cubic
        && (frame.samples.len() > upload_limit
            || frame.samples.len() > 16 * WARP_TILE
            || (expected > WARP_TILE && budget.is_err()))
    {
        return tiles::warp(
            &client,
            frame,
            transform,
            output,
            working_budget,
            upload_limit,
        )
        .await;
    }
    budget?;
    let input = upload(&client, frame.samples);
    let region = Bounds::new(
        0,
        0,
        usize::from(frame.extent.width),
        usize::from(frame.extent.height),
    )?;
    let warp = WarpPiece::new(&client, input, region, transform, output, sampling);
    let mut output_samples = Vec::with_capacity(expected);
    for start in (0..expected).step_by(tile) {
        let count = expected.saturating_sub(start).min(tile);
        let result = warp.submit(&client, start, count, None);
        output_samples.extend(read(&client, result, count).await?);
    }
    let _frame = Frame::new(output.width(), output.height(), &output_samples)?;
    Ok(output_samples)
}

/// Apply the same tiled warp to an original already on this job's compute stream.
/// Returns no resident result when the device or working budget needs staged tiles.
/// # Errors
/// Returns invalid geometry, incompatible device ownership, or a failed readback.
#[expect(
    clippy::redundant_pub_crate,
    reason = "The stack job shares the resident warp within Pancake"
)]
#[expect(
    clippy::future_not_send,
    reason = "The original and warped tensors stay on the caller's compute stream"
)]
pub(crate) async fn warp_resident(
    device: &cubecl::Device,
    frame: Frame<'_>,
    transform: Transform,
    output: Bounds,
    budget: usize,
    original: ResidentRgb,
    points: Option<&[u32]>,
) -> Result<Option<(Vec<f32>, ResidentRgb)>, String> {
    let expected = output.extent.samples()?;
    let client = device.client();
    let upload_limit = upload_capacity(&client)?;
    let input_count = frame.samples.len();
    if input_count <= 16 * WARP_TILE
        || expected > upload_limit
        || check_budget(
            input_count,
            expected,
            expected,
            budget.saturating_sub(tiles::layout_bytes(output)),
        )
        .is_err()
    {
        return Ok(None);
    }
    let transform = transform.validate_canvas(output)?;
    let Some(tiles) =
        tiles::resident_layout(&client, frame, transform, output, budget, upload_limit)?
    else {
        return Ok(None);
    };
    let width = usize::from(frame.extent.width);
    let height = usize::from(frame.extent.height);
    let source = Bounds::new(0, 0, width, height)?;
    let input = original.into_tensor(&client, width, height)?;
    let warp = WarpPiece::new(&client, input, source, transform, output, Resampling::Cubic);
    let result = warp.submit(&client, 0, expected, Some(tiles));
    drop(warp);
    let pixels = if let Some(points) = points {
        read_rgb_points(&client, result.clone(), expected, points).await?
    } else {
        read(&client, result.clone(), expected).await?
    };
    Ok(Some((pixels, ResidentRgb::new(output.extent, result))))
}

/// Download selected packed RGB pixels without transferring the full warped image.
/// # Errors
/// Returns invalid sample indices or a device readback error.
async fn read_rgb_points(
    client: &Client,
    input: TensorHandle,
    samples: usize,
    points: &[u32],
) -> Result<Vec<f32>, String> {
    if points.is_empty()
        || points
            .iter()
            .any(|&point| usize::try_from(point).map_or(true, |point| point >= samples / 3))
    {
        return Err("Invalid sparse warp sample indices.".into());
    }
    let count = points.len().saturating_mul(3);
    let mut bytes = Bytes::from_bytes_vec(Vec::new());
    bytes.extend_from_byte_slice(u32::as_bytes(points));
    let points =
        TensorHandle::new_contiguous([points.len()], client.create(bytes), u32::cube_type());
    let output = TensorHandle::empty(client, [count], f32::cube_type());
    let dimension = CubeDim::new(client, count);
    let cubes = cubecl::calculate_cube_count_elemwise(client, count, dimension);
    gather_rgb::launch(
        client,
        cubes,
        dimension,
        input.into_arg(),
        points.into_arg(),
        output.clone().into_arg(),
    );
    read(client, output, count).await
}

/// Copy three consecutive channels per selected pixel.
#[cube(launch, expand_only)]
fn gather_rgb(input: &Tensor<f32>, points: &Tensor<u32>, output: &mut Tensor<f32>) {
    if ABSOLUTE_POS >= output.len() {
        terminate!();
    }
    let point = usize::cast_from(points[ABSOLUTE_POS / 3]);
    output[ABSOLUTE_POS] = input[point * 3 + ABSOLUTE_POS % 3];
}

/// Device input and mapping for a warp in absolute destination coordinates.
pub(super) struct WarpPiece {
    /// Original RGB for this rectangle and its filter support.
    input: TensorHandle,
    /// Transform, source origin, and absolute destination origin.
    mapping: TensorHandle,
    /// Source rectangle represented by the input allocation.
    source: Bounds,
    /// Rectangle being resampled.
    output: Bounds,
}

impl WarpPiece {
    /// Prepare the mapping once for all output samples in this rectangle.
    #[expect(
        clippy::many_single_char_names,
        reason = "the equations use conventional homogeneous matrix and coordinate notation"
    )]
    pub(super) fn new(
        client: &Client,
        input: TensorHandle,
        source: Bounds,
        transform: Transform,
        output: Bounds,
        sampling: Resampling,
    ) -> Self {
        let [[a, b, tx], [c, d, ty], [p, q, w]] = transform.rows();
        let scales = filter_scales([[a, b], [c, d]]);
        let mapping = upload(
            client,
            &[
                a,
                b,
                tx,
                c,
                d,
                ty,
                p,
                q,
                w,
                f32::from(output.x),
                f32::from(output.y),
                scales[0],
                scales[1],
                f32::from(source.x),
                f32::from(source.y),
                f32::from(u8::from(sampling == Resampling::Bilinear)),
                f32::from(u8::from(transform.perspective_rows().is_some())),
            ],
        );
        Self {
            input,
            mapping,
            source,
            output,
        }
    }

    /// Queue one checked output range and return its device buffer.
    pub(super) fn submit(
        &self,
        client: &Client,
        start: usize,
        count: usize,
        tiles: Option<TensorHandle>,
    ) -> TensorHandle {
        let result = TensorHandle::empty(client, [count], f32::cube_type());
        let dimension = CubeDim::new(client, count);
        let cubes = cubecl::calculate_cube_count_elemwise(client, count, dimension);
        warp_rgb::launch(
            client,
            cubes,
            dimension,
            self.input.clone().into_arg(),
            self.mapping.clone().into_arg(),
            result.clone().into_arg(),
            tiles.map(|table| table.binding().into_buffer_arg()).into(),
            self.source.width(),
            self.source.height(),
            self.output.width(),
            start,
        );
        result
    }
}

/// Bound the source-space cutoff, including slanted direction changes.
#[expect(
    clippy::many_single_char_names,
    reason = "the four scalars are entries of the sampling Jacobian"
)]
fn filter_scales([[a, b], [c, d]]: [[f32; 2]; 2]) -> [f32; 2] {
    let x = libm::hypotf(a, b);
    let y = libm::hypotf(c, d);
    let cross = a.mul_add(c, b * d).abs();
    // For orthogonal rows the footprint is separable. A shear enlarges both
    // cutoffs so its most compressed direction cannot leak an alias.
    [
        x.mul_add(x, cross).sqrt().max(1.0),
        y.mul_add(y, cross).sqrt().max(1.0),
    ]
}

/// Check explicit caller, device, staging and returned-buffer sizes before use.
///
/// # Errors
///
/// Returns an error for an overflowing or oversized request.
fn check_budget(input: usize, output: usize, tile: usize, budget: usize) -> Result<(), String> {
    let count = input
        .checked_mul(2)
        .and_then(|samples| samples.checked_add(output))
        .and_then(|samples| samples.checked_add(tile.checked_mul(3)?))
        .and_then(|samples| samples.checked_add(32))
        .ok_or("registration working byte count exceeds address space")?;
    crate::validate_working_budget(count, size_of::<f32>(), budget)
}

/// Maximum packed float32 samples in one device allocation.
/// # Errors
/// Returns an invalid device page size.
fn upload_capacity(client: &Client) -> Result<usize, String> {
    usize::try_from(client.properties().memory.max_page_size)
        .unwrap_or(usize::MAX)
        .checked_div(size_of::<f32>())
        .ok_or_else(|| "Invalid device page size.".to_owned())
}

/// Upload packed rows or short affine parameters as one typed device tensor.
fn upload(client: &Client, data: &[f32]) -> TensorHandle {
    // Establish the native byte alignment before copying the source.
    let mut bytes = Bytes::from_bytes_vec(Vec::new());
    bytes.extend_from_byte_slice(f32::as_bytes(data));
    TensorHandle::new_contiguous([data.len()], client.create(bytes), f32::cube_type())
}

/// Read exactly the declared number of finite device samples.
///
/// # Errors
///
/// Returns a device error or malformed readback error.
#[expect(
    clippy::redundant_closure_for_method_calls,
    reason = "the closure accepts a Cow with any staging-buffer lifetime"
)]
pub(super) async fn read(
    client: &Client,
    handle: TensorHandle,
    count: usize,
) -> Result<Vec<f32>, String> {
    read_with(client, handle, count, |values| values.into_owned()).await
}

/// Decode contiguous registration data on the mapped bytes when they are aligned.
/// # Errors
/// Returns a device fault, a wrong-size readback, or a nonfinite sample.
async fn read_with<T>(
    client: &Client,
    handle: TensorHandle,
    count: usize,
    consume: impl Fn(Cow<'_, [f32]>) -> T + Send + Sync,
) -> Result<T, String> {
    let consume_bytes = |bytes: &[u8]| registration_samples(bytes, count).map(&consume);
    let buffers = client
        .read_tensor_async(vec![handle.into_copy_descriptor()])
        .await
        .map_err(|error| error.to_string())?;
    let [bytes] = buffers.as_slice() else {
        return Err("registration did not return one device buffer".to_owned());
    };
    consume_bytes(bytes)
}

/// Validate the finite samples and length before consuming a mapped plane.
/// # Errors
/// Returns an incomplete, wrong-size, or nonfinite result.
fn registration_samples(bytes: &[u8], count: usize) -> Result<Cow<'_, [f32]>, String> {
    let values = registration_values(bytes)?;
    if values.len() != count {
        return Err("registration readback did not return the expected sample count".to_owned());
    }
    Ok(values)
}

/// Borrow aligned f32 samples and keep the existing checked decoder for other buffers.
/// # Errors
/// Returns an incomplete or nonfinite sample error.
fn registration_values(bytes: &[u8]) -> Result<Cow<'_, [f32]>, String> {
    let Ok(values) = bytemuck::try_cast_slice::<u8, f32>(bytes) else {
        return crate::decode_variance_values(bytes).map(Cow::Owned);
    };
    if values.iter().any(|sample| !sample.is_finite()) {
        return Err("device variance result is nonfinite".to_owned());
    }
    Ok(Cow::Borrowed(values))
}

/// Prefilter a compact, one-channel registration image in normalized coordinates.
///
/// # Errors
///
/// Returns a budget, shape or readback error.
#[expect(
    clippy::future_not_send,
    reason = "The optional retained tensor is local to the calling stream"
)]
pub(super) async fn make_luma(
    device: &cubecl::Device,
    frame: Frame<'_>,
    dimensions: Extent,
    budget: usize,
    retain_input: bool,
) -> Result<(Vec<f32>, Option<ResidentRgb>), String> {
    let count = dimensions.area()?;
    check_budget(frame.samples.len(), count, count, budget)?;
    let client = device.client();
    let input = upload(&client, frame.samples);
    let resident = retain_input.then(|| ResidentRgb::new(frame.extent, input.clone()));
    let output = TensorHandle::empty(&client, [count], f32::cube_type());
    let dim = CubeDim::new(&client, count);
    let cubes = cubecl::calculate_cube_count_elemwise(&client, count, dim);
    let scale_x = f32::from(frame.extent.width) / f32::from(dimensions.width);
    let scale_y = f32::from(frame.extent.height) / f32::from(dimensions.height);
    if scale_x >= 1.0_f32 && scale_y >= 1.0_f32 && frame.extent != dimensions {
        let reduced = TensorHandle::empty(&client, [count], f32::cube_type());
        area_luma::launch(
            &client,
            cubes.clone(),
            dim,
            input.into_arg(),
            reduced.clone().into_arg(),
            usize::from(frame.extent.width),
            usize::from(frame.extent.height),
            usize::from(dimensions.width),
            scale_x,
            scale_y,
        );
        smooth_plane::launch(
            &client,
            cubes,
            dim,
            reduced.into_arg(),
            output.clone().into_arg(),
            usize::from(dimensions.width),
            usize::from(dimensions.height),
        );
    } else {
        smooth_luma::launch(
            &client,
            cubes,
            dim,
            input.into_arg(),
            output.clone().into_arg(),
            usize::from(frame.extent.width),
            usize::from(frame.extent.height),
            usize::from(dimensions.width),
            scale_x,
            scale_y,
        );
    }
    let pixels = read(&client, output, count).await?;
    Ok((pixels, resident))
}

/// Build the next smaller low-pass registration plane on the same backend.
/// # Errors
/// Returns invalid dimensions or a device readback error.
pub(super) async fn reduce_luma(
    device: &cubecl::Device,
    samples: &[f32],
    from: Extent,
    to: Extent,
) -> Result<Vec<f32>, String> {
    let [result] = reduce_luma_batch(device, [samples], from, to).await?;
    Ok(result)
}

/// Reduce same-sized proxy planes and read them at a single device boundary.
/// # Errors
/// Returns invalid dimensions or an incomplete, nonfinite device result.
pub(super) async fn reduce_luma_batch<const PLANES: usize>(
    device: &cubecl::Device,
    samples: [&[f32]; PLANES],
    from: Extent,
    to: Extent,
) -> Result<[Vec<f32>; PLANES], String> {
    let client = device.client();
    let count = to.area()?;
    let dim = CubeDim::new(&client, count);
    let cubes = cubecl::calculate_cube_count_elemwise(&client, count, dim);
    let sources = samples.map(|plane| upload(&client, plane));
    let outputs = sources.map(|plane| {
        let result = TensorHandle::empty(&client, [count], f32::cube_type());
        low_pass_plane::launch(
            &client,
            cubes.clone(),
            dim,
            plane.into_arg(),
            result.clone().into_arg(),
            usize::from(from.width),
            usize::from(from.height),
            usize::from(to.width),
            f32::from(from.width) / f32::from(to.width),
            f32::from(from.height) / f32::from(to.height),
        );
        result.into_copy_descriptor()
    });
    let buffers = client
        .read_tensor_async(Vec::from(outputs))
        .await
        .map_err(|error| error.to_string())?;
    buffers
        .into_iter()
        .map(|bytes| registration_samples(&bytes, count).map(Cow::into_owned))
        .collect::<Result<Vec<_>, _>>()?
        .try_into()
        .map_err(|_| "registration did not return the requested reduced planes".to_owned())
}

/// One exact map scored on a given sampling lattice.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct ScoreKey {
    /// Coefficient bits preserve distinctions such as signed zero.
    map: [[u32; 3]; 2],
    /// Distance between adjacent score samples.
    stride: u16,
    /// Sampling margin convention.
    area: ScoreArea,
}

impl ScoreKey {
    /// Match only an identical map on the same lattice.
    fn new(map: Affine, stride: u16, area: ScoreArea) -> Self {
        Self {
            map: map.matrix().map(|row| row.map(f32::to_bits)),
            stride,
            area,
        }
    }
}

/// Device-owned prepared pair reused across all search iterations.
pub(super) struct Pair {
    /// Client that owns both thumbnails and short score buffers.
    client: Client,
    /// Submission stream that owns the proxy and score staging.
    stream: Stream,
    /// Luminance of the reference canvas.
    reference: TensorHandle,
    /// Luminance of the moving source in same-size coordinates.
    source: TensorHandle,
    /// Dimensions common to both thumbnails.
    extent: Extent,
    /// Candidate scores from the same immutable source, excluding shared-support scores.
    scores: HashMap<ScoreKey, f32>,
    /// Coarse peaks do not depend on the score margin or refinement model.
    peaks: Option<Vec<[f32; 2]>>,
}

impl Pair {
    /// Upload both validated, same-size thumbnails once per pair.
    pub(super) fn new(
        device: &cubecl::Device,
        reference: &[f32],
        source: &[f32],
        extent: Extent,
    ) -> Self {
        let client = device.client();
        #[cfg(target_family = "wasm")]
        let stream = SCORE_STREAM.with(|stream| *stream);
        #[cfg(not(target_family = "wasm"))]
        let stream = Stream::from_id(cubecl_environment::stream::StreamId::current());
        let (reference, source) =
            stream.enter(|| (upload(&client, reference), upload(&client, source)));
        Self {
            reference,
            source,
            extent,
            client,
            stream,
            scores: HashMap::new(),
            peaks: None,
        }
    }

    /// Report whether this pair has run its wide translation search.
    #[cfg(test)]
    pub(super) const fn has_spectral_seeds(&self) -> bool {
        self.peaks.is_some()
    }

    /// Find a coarse spectral translation on the same prepared device pair.
    ///
    /// # Errors
    ///
    /// Returns an error for failed FFT readback or a malformed correlation surface.
    pub(super) async fn spectral_seeds(&mut self) -> Result<&[[f32; 2]], String> {
        if self.peaks.is_none() {
            self.peaks = Some(
                self.stream
                    .attach(super::spectral::phase_peaks(
                        &self.client,
                        &self.reference,
                        &self.source,
                        self.extent,
                    ))
                    .await?,
            );
        }
        Ok(self.peaks.as_deref().unwrap_or_default())
    }

    /// Evaluate correlation for a small batch of candidate maps.
    ///
    /// # Errors
    ///
    /// Returns an error for oversized score buffers or failed GPU readback.
    pub(super) async fn correlation(
        &mut self,
        maps: &[Affine],
        stride: u16,
        area: ScoreArea,
    ) -> Result<Vec<f32>, String> {
        let mut queued = HashSet::new();
        let missing = maps
            .iter()
            .copied()
            .filter(|&map| {
                let key = ScoreKey::new(map, stride, area);
                !self.scores.contains_key(&key) && queued.insert(key)
            })
            .collect::<Vec<_>>();
        if !missing.is_empty() {
            let scores = self
                .stream
                .attach(self.correlate(&self.source, &missing, stride, area, None))
                .await?;
            for (map, score) in missing.into_iter().zip(scores) {
                let _previous = self.scores.insert(ScoreKey::new(map, stride, area), score);
            }
        }
        maps.iter()
            .map(|&map| {
                self.scores
                    .get(&ScoreKey::new(map, stride, area))
                    .copied()
                    .ok_or_else(|| "Registration did not return a candidate score.".to_owned())
            })
            .collect()
    }

    /// Score original placement and the fitted map on the same valid pixels.
    /// # Errors
    /// Returns a device readback or malformed result error.
    pub(super) async fn compare_on_support(
        &self,
        fit: Affine,
        stride: u16,
    ) -> Result<[f32; 2], String> {
        self.stream
            .attach(self.correlate(
                &self.source,
                &[Affine::IDENTITY, fit],
                stride,
                ScoreArea::Whole,
                Some(fit),
            ))
            .await?
            .try_into()
            .map_err(|_| "registration did not return two comparable scores".to_owned())
    }

    /// Evaluate how closely a displaced reference repeats its original texture.
    ///
    /// # Errors
    ///
    /// Returns an error for oversized score buffers or failed device readback.
    pub(super) async fn reference_correlation(
        &self,
        maps: &[Affine],
        stride: u16,
    ) -> Result<Vec<f32>, String> {
        self.stream
            .attach(self.correlate(&self.reference, maps, stride, ScoreArea::Whole, None))
            .await
    }

    /// Use the same sample grid and moment reduction for both kinds of candidate.
    ///
    /// # Errors
    ///
    /// Returns an error for oversized score buffers or failed device readback.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "the fractional margin cannot consume an axis and the stride is at least one"
    )]
    async fn correlate(
        &self,
        moving: &TensorHandle,
        maps: &[Affine],
        stride: u16,
        area: ScoreArea,
        support: Option<Affine>,
    ) -> Result<Vec<f32>, String> {
        let w = usize::from(self.extent.width);
        let h = usize::from(self.extent.height);
        let stride = usize::from(stride);
        let margin_x = area.margin(w);
        let margin_y = area.margin(h);
        let columns = (w - margin_x * 2).div_ceil(stride);
        let rows = (h - margin_y * 2).div_ceil(stride);
        let samples = columns
            .checked_mul(rows)
            .ok_or("registration correlation sample count exceeds address space")?;
        let blocks = samples.div_ceil(SCORE_BLOCK);
        let records = blocks
            .checked_mul(maps.len())
            .ok_or("too many registration candidates")?;
        let output_count = records
            .checked_mul(MOMENTS)
            .ok_or("registration correlation output exceeds address space")?;
        let layout = [
            w,
            h,
            margin_x,
            margin_y,
            stride,
            columns,
            samples,
            blocks,
            records,
            usize::from(support.is_some()),
            maps.len(),
        ]
        .map(|entry| u32::try_from(entry).map_err(|error| error.to_string()))
        .into_iter()
        .collect::<Result<Vec<u32>, _>>()?;
        let parameters = core::iter::once(support.unwrap_or(Affine::IDENTITY))
            .chain(maps.iter().copied())
            .flat_map(|map| map.matrix().into_iter().flatten())
            .collect::<Vec<_>>();
        let maps_device = upload(&self.client, &parameters);
        let metadata = TensorHandle::new_contiguous(
            [layout.len()],
            self.client.create_from_slice(u32::as_bytes(&layout)),
            u32::cube_type(),
        );
        let output = TensorHandle::empty(&self.client, [output_count], f32::cube_type());
        let dim = CubeDim::new(&self.client, SCORE_GROUP);
        let cubes = cubecl::calculate_cube_count_elemwise(&self.client, records, dim);
        correlation_moments::launch(
            &self.client,
            cubes,
            dim,
            self.reference.clone().into_arg(),
            moving.clone().into_arg(),
            maps_device.into_arg(),
            metadata.into_arg(),
            output.clone().into_arg(),
        );
        let sample_count = u32::try_from(samples).map_err(|error| error.to_string())?;
        let per_candidate = blocks
            .checked_mul(MOMENTS)
            .ok_or("oversize registration result")?;
        read_with(&self.client, output, output_count, |moments| {
            moments
                .chunks_exact(per_candidate)
                .map(|chunks| pearson(chunks, sample_count))
                .collect()
        })
        .await
    }
}

/// Geometry coefficients followed by gain and offset in the affine optimizer.
const AFFINE_FIT_TERMS: usize = 8;
/// Upper triangle, gradient and count for one block of robust observations.
const AFFINE_FIT_VALUES: usize = 45;
/// Use a small fixed stride to limit work until the dense acceptance check.
const AFFINE_FIT_STRIDE: usize = 3;
/// Keep each work item small enough to retain its normal equation in registers.
const AFFINE_FIT_BLOCK: usize = 16;

impl Pair {
    /// Collect a gain- and bias-aware affine update in one device readback.
    /// # Errors
    /// Returns an oversized proxy or unsuccessful device result.
    pub(super) async fn affine_update(
        &self,
        map: Affine,
        gain: f32,
        bias: f32,
        area: ScoreArea,
    ) -> Result<[f64; AFFINE_FIT_VALUES], String> {
        self.stream
            .attach(self.collect_affine_update(map, gain, bias, area))
            .await
    }

    /// Run the robust normal equations on this immutable prepared pair.
    /// # Errors
    /// Returns an oversized proxy or invalid device moments.
    async fn collect_affine_update(
        &self,
        map: Affine,
        gain: f32,
        bias: f32,
        area: ScoreArea,
    ) -> Result<[f64; AFFINE_FIT_VALUES], String> {
        let [width, height] = [self.extent.width, self.extent.height].map(usize::from);
        let margin_x = area.margin(width);
        let margin_y = area.margin(height);
        let columns = width
            .saturating_sub(margin_x.saturating_mul(2))
            .div_ceil(AFFINE_FIT_STRIDE);
        let rows = height
            .saturating_sub(margin_y.saturating_mul(2))
            .div_ceil(AFFINE_FIT_STRIDE);
        let samples = columns
            .checked_mul(rows)
            .ok_or("Oversized affine update lattice.")?;
        let blocks = samples.div_ceil(AFFINE_FIT_BLOCK);
        let total = blocks
            .checked_mul(AFFINE_FIT_VALUES)
            .ok_or("Oversized affine update.")?;
        let metadata = [width, height, margin_x, margin_y, columns, samples, blocks]
            .map(|entry| u32::try_from(entry).map_err(|error| error.to_string()))
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?;
        let [[a, b, tx], [c, d, ty]] = map.matrix();
        let center_x = 0.5_f32.mul_add(f32::from(self.extent.width), -0.5);
        let center_y = 0.5_f32.mul_add(f32::from(self.extent.height), -0.5);
        let inverse_span = center_x.max(center_y).max(1.0).recip();
        let parameters = upload(
            &self.client,
            &[
                a,
                b,
                tx,
                c,
                d,
                ty,
                gain,
                bias,
                center_x,
                center_y,
                inverse_span,
            ],
        );
        let layout = TensorHandle::new_contiguous(
            [metadata.len()],
            self.client.create_from_slice(u32::as_bytes(&metadata)),
            u32::cube_type(),
        );
        let output = TensorHandle::empty(&self.client, [total], f32::cube_type());
        let dimension = CubeDim::new(&self.client, blocks.min(64));
        let groups = cubecl::calculate_cube_count_elemwise(&self.client, blocks, dimension);
        affine_moments::launch(
            &self.client,
            groups,
            dimension,
            self.reference.clone().into_arg(),
            self.source.clone().into_arg(),
            parameters.into_arg(),
            layout.into_arg(),
            output.clone().into_arg(),
        );
        read_with(&self.client, output, total, |readback| {
            let mut moments = [0.0_f64; AFFINE_FIT_VALUES];
            for record in readback.as_chunks::<AFFINE_FIT_VALUES>().0 {
                for (sum, &value) in moments.iter_mut().zip(record) {
                    *sum += f64::from(value);
                }
            }
            moments
        })
        .await
    }
}

/// Bilinear moving intensity and the exact gradient inside the selected cell.
#[cube(expand_only)]
fn intensity_gradient(
    source: &Tensor<f32>,
    x: f32,
    y: f32,
    width: usize,
    height: usize,
) -> (f32, f32, f32) {
    let column = usize::cast_from(x);
    let row = usize::cast_from(y);
    let next_x = (column + 1).min(width - 1);
    let next_y = (row + 1).min(height - 1);
    let u = x - f32::cast_from(column);
    let v = y - f32::cast_from(row);
    let upper_left = source[row * width + column];
    let upper_dx = source[row * width + next_x] - upper_left;
    let lower_left = source[next_y * width + column];
    let lower_dx = source[next_y * width + next_x] - lower_left;
    let upper = upper_left + u * upper_dx;
    let lower = lower_left + u * lower_dx;
    let dy = lower - upper;
    (upper + v * dy, upper_dx + v * (lower_dx - upper_dx), dy)
}

/// Fit small affine increments with a continuous robust weight on each residual.
#[cube(launch, expand_only)]
fn affine_moments(
    reference: &Tensor<f32>,
    source: &Tensor<f32>,
    parameters: &Tensor<f32>,
    layout: &Tensor<u32>,
    output: &mut Tensor<f32>,
) {
    let block = ABSOLUTE_POS;
    if block >= usize::cast_from(layout[6]) {
        terminate!();
    }
    let width = usize::cast_from(layout[0]);
    let height = usize::cast_from(layout[1]);
    let margin_x = usize::cast_from(layout[2]);
    let margin_y = usize::cast_from(layout[3]);
    let columns = usize::cast_from(layout[4]);
    let samples = usize::cast_from(layout[5]);
    let gain = parameters[6];
    let bias = parameters[7];
    let center_x = parameters[8];
    let center_y = parameters[9];
    let inv_span = parameters[10];
    let rows = affine_rows(parameters, 0);
    let last_x = f32::cast_from(width - 1);
    let last_y = f32::cast_from(height - 1);
    let start = block * AFFINE_FIT_BLOCK;
    let end = (start + AFFINE_FIT_BLOCK).min(samples);
    let mut moments = Array::<f32>::new(AFFINE_FIT_VALUES);
    for i in 0..AFFINE_FIT_VALUES {
        moments[i] = 0.0_f32;
    }
    for site in start..end {
        let column = margin_x + (site % columns) * AFFINE_FIT_STRIDE;
        let row = margin_y + (site / columns) * AFFINE_FIT_STRIDE;
        let x = f32::cast_from(column);
        let y = f32::cast_from(row);
        let (mapped_x, mapped_y) = mapped_position(rows, x, y);
        if mapped_x >= 0.0 && mapped_x <= last_x && mapped_y >= 0.0 && mapped_y <= last_y {
            let (intensity, ix, iy) = intensity_gradient(source, mapped_x, mapped_y, width, height);
            let residual = reference[row * width + column] - (gain * intensity + bias);
            let contrast = residual / 0.06_f32;
            let weight = 1.0_f32 / (1.0_f32 + contrast * contrast);
            let u = (x - center_x) * inv_span;
            let v = (y - center_y) * inv_span;
            let dx = gain * ix;
            let dy = gain * iy;
            let mut jacobian = Array::<f32>::new(AFFINE_FIT_TERMS);
            jacobian[0] = dx;
            jacobian[1] = dy;
            jacobian[2] = u * dx;
            jacobian[3] = v * dx;
            jacobian[4] = u * dy;
            jacobian[5] = v * dy;
            jacobian[6] = intensity;
            jacobian[7] = 1.0_f32;
            let mut index = 0_usize;
            for a in 0..AFFINE_FIT_TERMS {
                let coefficient = weight * jacobian[a];
                for b in a..AFFINE_FIT_TERMS {
                    moments[index] += coefficient * jacobian[b];
                    index += 1;
                }
                moments[index] += coefficient * residual;
                index += 1;
            }
            moments[index] += 1.0_f32;
        }
    }
    for i in 0..AFFINE_FIT_VALUES {
        output[block * AFFINE_FIT_VALUES + i] = moments[i];
    }
}

/// Reduce block moments in fixed order and evaluate normalized correlation.
#[expect(
    clippy::as_conversions,
    reason = "the score is finite and clamped before narrowing"
)]
#[expect(
    clippy::cast_possible_truncation,
    reason = "final correlation is clamped to [-1,1]"
)]
fn pearson(moments: &[f32], samples: u32) -> f32 {
    let mut totals = [0.0_f64; MOMENTS];
    let (groups, _) = moments.as_chunks::<MOMENTS>();
    for group in groups {
        for (total, &value) in totals.iter_mut().zip(group) {
            *total += f64::from(value);
        }
    }
    let [sum_a, sum_b, square_a, square_b, product, count] = totals;
    if count < f64::from(samples) * MIN_SCORE_COVERAGE {
        return 0.0;
    }
    let var_a = (-sum_a / count).mul_add(sum_a, square_a);
    let var_b = (-sum_b / count).mul_add(sum_b, square_b);
    if var_a <= 1e-7_f64 * count || var_b <= 1e-7_f64 * count {
        return 0.0;
    }
    let covariance = (-sum_a / count).mul_add(sum_b, product);
    (covariance / (var_a * var_b).sqrt()).clamp(-1.0, 1.0) as f32
}

/// Checked bilinear sampling in a clamped image, including single-pixel axes.
#[cube(expand_only)]
pub(super) fn bilinear(
    input: &Tensor<f32>,
    x: f32,
    y: f32,
    width: usize,
    height: usize,
    channel: usize,
    channels: usize,
) -> f32 {
    let max_x = width - 1;
    let max_y = height - 1;
    let px = x.max(0.0).min(f32::cast_from(max_x));
    let py = y.max(0.0).min(f32::cast_from(max_y));
    let x0 = usize::cast_from(px);
    let y0 = usize::cast_from(py);
    let x1 = (x0 + 1).min(max_x);
    let y1 = (y0 + 1).min(max_y);
    let wx = px - f32::cast_from(x0);
    let wy = py - f32::cast_from(y0);
    let v00 = input[(y0 * width + x0) * channels + channel];
    let v10 = input[(y0 * width + x1) * channels + channel];
    let v01 = input[(y1 * width + x0) * channels + channel];
    let v11 = input[(y1 * width + x1) * channels + channel];
    let a = (1.0 - wx) * v00 + wx * v10;
    let b = (1.0 - wx) * v01 + wx * v11;
    (1.0 - wy) * a + wy * b
}

/// One f32 channel per lane, with ROI coordinates retained across tiles.
#[cube(launch, expand_only)]
fn warp_rgb(
    input: &Tensor<f32>,
    map: &Tensor<f32>,
    output: &mut Tensor<f32>,
    tiles: ComptimeOption<Box<[u32]>>,
    width: usize,
    height: usize,
    destination_width: usize,
    start: usize,
) {
    if ABSOLUTE_POS >= output.len() {
        terminate!();
    }
    let channel_index = ABSOLUTE_POS + start;
    let pixel = channel_index / 3;
    let column = pixel % destination_width;
    let row = pixel / destination_width;
    let mut source_width = width;
    let mut source_height = height;
    let mut base = 0_usize.runtime();
    let mut origin_x = map[13];
    let mut origin_y = map[14];
    #[comptime]
    if let ComptimeOption::Some(tiles) = tiles {
        let columns = comptime![PIECE[0]];
        let rows = comptime![PIECE[1]];
        let tiles_x = (destination_width + columns - 1) / columns;
        let at = 4 * (row / rows * tiles_x + column / columns);
        let source_x = usize::cast_from(tiles[at]);
        let source_y = usize::cast_from(tiles[at + 1]);
        source_width = usize::cast_from(tiles[at + 2]);
        source_height = usize::cast_from(tiles[at + 3]);
        if source_width == 0 {
            output[ABSOLUTE_POS] = 0.0_f32;
            terminate!();
        }
        base = source_y * width + source_x;
        origin_x = f32::cast_from(source_x);
        origin_y = f32::cast_from(source_y);
    }
    let x = f32::cast_from(column) + map[9];
    let y = f32::cast_from(row) + map[10];
    let mut sx = map[0] * x + map[1] * y + map[2];
    let mut sy = map[3] * x + map[4] * y + map[5];
    let mut scale_x = map[11];
    let mut scale_y = map[12];
    if map[16] != 0.0_f32 {
        let w = map[6] * x + map[7] * y + map[8];
        sx /= w;
        sy /= w;
        let a = (map[0] - sx * map[6]) / w;
        let b = (map[1] - sx * map[7]) / w;
        let c = (map[3] - sy * map[6]) / w;
        let d = (map[4] - sy * map[7]) / w;
        let cross = (a * c + b * d).abs();
        scale_x = (a * a + b * b + cross).sqrt().max(1.0_f32);
        scale_y = (c * c + d * d + cross).sqrt().max(1.0_f32);
    }
    sx -= origin_x;
    sy -= origin_y;
    let channel = channel_index % 3;
    if map[15] != 0.0_f32 {
        output[ABSOLUTE_POS] = bilinear(input, sx, sy, width, height, channel, 3);
    } else if sx < 0.0_f32
        || sy < 0.0_f32
        || sx > f32::cast_from(source_width - 1)
        || sy > f32::cast_from(source_height - 1)
    {
        output[ABSOLUTE_POS] = 0.0_f32;
    } else if scale_x > 1.001_f32 || scale_y > 1.001_f32 {
        output[ABSOLUTE_POS] = resample::low_pass(
            input,
            sx,
            sy,
            source_width,
            source_height,
            (width, base),
            channel,
            scale_x,
            scale_y,
        );
    } else {
        output[ABSOLUTE_POS] = resample::interpolate(
            input,
            sx,
            sy,
            source_width,
            source_height,
            (width, base),
            channel,
        );
    }
}

/// Binomial five-tap low-pass coefficients.
#[cube(expand_only)]
fn binomial(index: usize) -> f32 {
    if index == 2 {
        6.0_f32
    } else if index % 2 == 1 {
        4.0_f32
    } else {
        1.0_f32
    }
}

/// Compute luminance without losing scene-linear highlights.
#[cube(expand_only)]
fn luminance(r: f32, g: f32, b: f32) -> f32 {
    // Bound extreme finite input so the squared correlation moments stay finite.
    0.299 * r.clamp(-1e12_f32, 1e12_f32)
        + 0.587 * g.clamp(-1e12_f32, 1e12_f32)
        + 0.114 * b.clamp(-1e12_f32, 1e12_f32)
}

/// Integrate every source pixel in each reduced pixel's continuous footprint.
#[cube(launch, expand_only)]
fn area_luma(
    input: &Tensor<f32>,
    output: &mut Tensor<f32>,
    width: usize,
    height: usize,
    out_width: usize,
    scale_x: f32,
    scale_y: f32,
) {
    if ABSOLUTE_POS >= output.len() {
        terminate!();
    }
    let x0 = f32::cast_from(ABSOLUTE_POS % out_width) * scale_x;
    let y0 = f32::cast_from(ABSOLUTE_POS / out_width) * scale_y;
    let x1 = (x0 + scale_x).min(f32::cast_from(width));
    let y1 = (y0 + scale_y).min(f32::cast_from(height));
    let mut total = 0.0_f32;
    for row in usize::cast_from(y0)..usize::cast_from(y1.ceil()).min(height) {
        let top = f32::cast_from(row);
        let wy = (top + 1.0).min(y1) - top.max(y0);
        for col in usize::cast_from(x0)..usize::cast_from(x1.ceil()).min(width) {
            let left = f32::cast_from(col);
            let wx = (left + 1.0).min(x1) - left.max(x0);
            let idx = (row * width + col) * 3;
            total += wx * wy * luminance(input[idx], input[idx + 1], input[idx + 2]);
        }
    }
    output[ABSOLUTE_POS] = total / ((x1 - x0) * (y1 - y0));
}

/// Match the low-pass response on the already antialiased thumbnail.
#[cube(launch, expand_only)]
fn smooth_plane(input: &Tensor<f32>, output: &mut Tensor<f32>, width: usize, height: usize) {
    if ABSOLUTE_POS >= output.len() {
        terminate!();
    }
    let center_x = ABSOLUTE_POS % width;
    let center_y = ABSOLUTE_POS / width;
    let mut value = 0.0_f32;
    for row in 0..5 {
        let sy = (center_y + row).max(2) - 2;
        for col in 0..5 {
            let sx = (center_x + col).max(2) - 2;
            let offset = sy.min(height - 1) * width + sx.min(width - 1);
            value += binomial(col) * binomial(row) * input[offset];
        }
    }
    output[ABSOLUTE_POS] = value / 256.0;
}

/// Generate a low-pass luminance thumbnail directly from packed source RGB.
#[cube(launch, expand_only)]
fn smooth_luma(
    input: &Tensor<f32>,
    output: &mut Tensor<f32>,
    width: usize,
    height: usize,
    out_width: usize,
    scale_x: f32,
    scale_y: f32,
) {
    let center_x = f32::cast_from(ABSOLUTE_POS % out_width) + 0.5;
    let center_y = f32::cast_from(ABSOLUTE_POS / out_width) + 0.5;
    let mut value = 0.0_f32;
    for row in 0..5 {
        let sy = (center_y + f32::cast_from(row) - 2.0) * scale_y - 0.5;
        for col in 0..5 {
            let sx = (center_x + f32::cast_from(col) - 2.0) * scale_x - 0.5;
            let r = bilinear(input, sx, sy, width, height, 0, 3);
            let g = bilinear(input, sx, sy, width, height, 1, 3);
            let b = bilinear(input, sx, sy, width, height, 2, 3);
            value += binomial(col) * binomial(row) * luminance(r, g, b);
        }
    }
    output[ABSOLUTE_POS] = value / 256.0;
}

/// Filter before reducing a luminance plane while preserving pixel centers.
#[cube(launch, expand_only)]
fn low_pass_plane(
    input: &Tensor<f32>,
    output: &mut Tensor<f32>,
    width: usize,
    height: usize,
    out_width: usize,
    scale_x: f32,
    scale_y: f32,
) {
    if ABSOLUTE_POS >= output.len() {
        terminate!();
    }
    let cx = (f32::cast_from(ABSOLUTE_POS % out_width) + 0.5) * scale_x - 0.5;
    let cy = (f32::cast_from(ABSOLUTE_POS / out_width) + 0.5) * scale_y - 0.5;
    let mut value = 0.0_f32;
    for row in 0..5 {
        let y = cy + f32::cast_from(row) - 2.0;
        for col in 0..5 {
            let x = cx + f32::cast_from(col) - 2.0;
            value += binomial(col) * binomial(row) * bilinear(input, x, y, width, height, 0, 1);
        }
    }
    output[ABSOLUTE_POS] = value / 256.0;
}

/// Load a candidate once before walking its samples.
#[cube(expand_only)]
fn affine_rows(maps: &Tensor<f32>, offset: usize) -> ((f32, f32, f32), (f32, f32, f32)) {
    (
        (maps[offset], maps[offset + 1], maps[offset + 2]),
        (maps[offset + 3], maps[offset + 4], maps[offset + 5]),
    )
}

/// Evaluate an affine source position for a correlation sample.
#[cube(expand_only)]
fn mapped_position(rows: ((f32, f32, f32), (f32, f32, f32)), x: f32, y: f32) -> (f32, f32) {
    let ((xx, xy, tx), (yx, yy, ty)) = rows;
    (xx * x + xy * y + tx, yx * x + yy * y + ty)
}

/// Output independent short reductions over valid pixels, one block per candidate.
#[cube(launch, expand_only)]
fn correlation_moments(
    reference: &Tensor<f32>,
    source: &Tensor<f32>,
    maps: &Tensor<f32>,
    layout: &Tensor<u32>,
    output: &mut Tensor<f32>,
) {
    if ABSOLUTE_POS >= usize::cast_from(layout[8]) {
        terminate!();
    }
    let w = usize::cast_from(layout[0]);
    let h = usize::cast_from(layout[1]);
    let margin_x = usize::cast_from(layout[2]);
    let margin_y = usize::cast_from(layout[3]);
    let stride = usize::cast_from(layout[4]);
    let columns = usize::cast_from(layout[5]);
    let count = usize::cast_from(layout[6]);
    let blocks = usize::cast_from(layout[7]);
    let shared_support = layout[9] != 0;
    let candidates = usize::cast_from(layout[10]);
    // Adjacent lanes read the same part of the reference across candidates.
    let block = ABSOLUTE_POS / candidates;
    let candidate = ABSOLUTE_POS % candidates;
    let map = affine_rows(maps, (candidate + 1) * 6);
    let validation = if shared_support {
        affine_rows(maps, 0)
    } else {
        ((0.0_f32, 0.0_f32, 0.0_f32), (0.0_f32, 0.0_f32, 0.0_f32))
    };
    let start = block * SCORE_BLOCK;
    let end = (start + SCORE_BLOCK).min(count);
    let last_x = f32::cast_from(w - 1);
    let last_y = f32::cast_from(h - 1);
    let mut sum_a = 0.0_f32;
    let mut sum_b = 0.0_f32;
    let mut sum_aa = 0.0_f32;
    let mut sum_bb = 0.0_f32;
    let mut sum_ab = 0.0_f32;
    let mut supported_count = 0.0_f32;
    let mut col = margin_x + (start % columns) * stride;
    let mut row = margin_y + (start / columns) * stride;
    let row_end = margin_x + columns * stride;
    for _sample in start..end {
        let x = f32::cast_from(col);
        let y = f32::cast_from(row);
        let (sx, sy) = mapped_position(map, x, y);
        let mut supported = sx >= 0.0 && sx <= last_x && sy >= 0.0 && sy <= last_y;
        if shared_support {
            let (u, v) = mapped_position(validation, x, y);
            supported = supported && u >= 0.0 && u <= last_x && v >= 0.0 && v <= last_y;
        }
        if supported {
            let a = reference[row * w + col];
            let b = bilinear(source, sx, sy, w, h, 0, 1);
            sum_a += a;
            sum_b += b;
            sum_aa += a * a;
            sum_bb += b * b;
            sum_ab += a * b;
            supported_count += 1.0;
        }
        col += stride;
        if col == row_end {
            col = margin_x;
            row += stride;
        }
    }
    let record = (candidate * blocks + block) * MOMENTS;
    output[record] = sum_a;
    output[record + 1] = sum_b;
    output[record + 2] = sum_aa;
    output[record + 3] = sum_bb;
    output[record + 4] = sum_ab;
    output[record + 5] = supported_count;
}

#[cfg(test)]
mod tests {
    use super::filter_scales;

    /// A sparse readback retains exact float bits and requested pixel order.
    /// # Errors
    /// Returns unavailable CPU runtime, failed readback, or wrong samples.
    #[test]
    fn warp_readback_gathers_packed_rgb() -> Result<(), String> {
        let device = cubecl::Device::cpu().map_err(|error| error.to_string())?;
        let client = device.client();
        let pixels = [0.0, -0.0, 0.25, 0.125, 0.5, 1.0, 0.75, 0.625, 0.875];
        let input = super::upload(&client, &pixels);
        let sparse = cubecl::future::block_on(super::read_rgb_points(&client, input, 9, &[2, 0]))?;
        let expected = [0.75_f32, 0.625, 0.875, 0.0, -0.0, 0.25].map(f32::to_bits);
        if sparse.into_iter().map(f32::to_bits).ne(expected) {
            return Err("Sparse warp readback changed packed RGB values or order.".into());
        }
        Ok(())
    }

    /// Keep identical affine cutoffs for the native and Wasm warp samplers.
    /// # Errors
    /// Returns a cutoff whose bits differ from the portable result.
    #[test]
    fn affine_filter_cutoff_has_portable_rounding() -> Result<(), String> {
        let matrix = [
            [f32::from_bits(0x3f8f_9484), f32::from_bits(0xbb97_5cf6)],
            [f32::from_bits(0x3bcd_af14), f32::from_bits(0x3f8e_6253)],
        ];
        let actual = filter_scales(matrix).map(f32::to_bits);
        if actual != [0x3f8f_b09c, 0x3f8e_7eea] {
            return Err(format!("Unexpected affine cutoff bits {actual:08x?}."));
        }
        Ok(())
    }
}
