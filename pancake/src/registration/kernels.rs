//! Portable image sampling and registration scoring.

use cubecl::bytes::Bytes;
use cubecl::prelude::*;
use cubecl::std::tensor::TensorHandle;

use super::{
    ResidentRgb, Transform,
    geometry::{Affine, Bounds, Extent, Frame},
    resample::{self, Resampling},
};

/// Limit one warp output allocation to one MiB of f32 samples.
const WARP_TILE: usize = 262_144;
/// Number of texture samples contributing to one correlation record.
const SCORE_BLOCK: usize = 64;
/// Number of sufficient statistics produced by each score block.
const MOMENTS: usize = 6;
/// Minimum fraction of the reference grid that a candidate must cover.
const MIN_SCORE_COVERAGE: f64 = 0.6;

/// Sampling area used during search and validation.
#[derive(Clone, Copy, Debug)]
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
    let upload_limit = usize::try_from(client.properties().memory.max_page_size)
        .unwrap_or(usize::MAX)
        .checked_div(size_of::<f32>())
        .ok_or("Invalid device page size.")?;
    if sampling == Resampling::Cubic
        && (frame.samples.len() > upload_limit || frame.samples.len() > 16 * WARP_TILE)
    {
        return super::tiles::warp(
            &client,
            frame,
            transform,
            output,
            working_budget,
            upload_limit,
        )
        .await;
    }
    check_budget(frame.samples.len(), expected, tile, working_budget)?;
    let input = upload(&client, frame.samples);
    let region = Bounds::new(
        0,
        0,
        usize::from(frame.extent.width),
        usize::from(frame.extent.height),
    )?;
    render_piece(&client, input, region, transform, output, sampling).await
}

/// Sample one source subrectangle, using absolute destination pixel centers.
/// # Errors
/// Returns invalid geometry or a device readback failure.
#[expect(
    clippy::many_single_char_names,
    reason = "the equations use conventional homogeneous matrix and coordinate notation"
)]
pub(super) async fn render_piece(
    client: &Client,
    input: TensorHandle,
    source: Bounds,
    transform: Transform,
    output: Bounds,
    sampling: Resampling,
) -> Result<Vec<f32>, String> {
    let expected = output.extent.samples()?;
    let tile = expected.min(WARP_TILE);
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
    let mut output_samples = Vec::with_capacity(expected);
    // A checked nonempty extent guarantees a positive tile size.
    for start in (0..expected).step_by(tile) {
        let count = expected.saturating_sub(start).min(tile);
        let result = TensorHandle::empty(client, [count], f32::cube_type());
        let dimension = CubeDim::new(client, count);
        let cubes = cubecl::calculate_cube_count_elemwise(client, count, dimension);
        warp_rgb::launch(
            client,
            cubes,
            dimension,
            input.clone().into_arg(),
            mapping.clone().into_arg(),
            result.clone().into_arg(),
            source.width(),
            source.height(),
            output.width(),
            start,
        );
        output_samples.extend(read(client, result, count).await?);
    }
    let _frame = Frame::new(output.width(), output.height(), &output_samples)?;
    Ok(output_samples)
}

/// Bound the source-space cutoff, including slanted direction changes.
#[expect(
    clippy::many_single_char_names,
    reason = "the four scalars are entries of the sampling Jacobian"
)]
fn filter_scales([[a, b], [c, d]]: [[f32; 2]; 2]) -> [f32; 2] {
    let x = a.hypot(b);
    let y = c.hypot(d);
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
pub(super) async fn read(
    client: &Client,
    handle: TensorHandle,
    count: usize,
) -> Result<Vec<f32>, String> {
    let buffers = client
        .read_tensor_async(vec![handle.into_copy_descriptor()])
        .await
        .map_err(|error| error.to_string())?;
    let mut result = Vec::with_capacity(count);
    for bytes in buffers {
        result.extend(crate::decode_variance_values(&bytes)?);
    }
    if result.len() == count {
        Ok(result)
    } else {
        Err("registration readback did not return the expected sample count".to_owned())
    }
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
    let client = device.client();
    let count = to.area()?;
    let result = TensorHandle::empty(&client, [count], f32::cube_type());
    let dim = CubeDim::new(&client, count);
    let cubes = cubecl::calculate_cube_count_elemwise(&client, count, dim);
    low_pass_plane::launch(
        &client,
        cubes,
        dim,
        upload(&client, samples).into_arg(),
        result.clone().into_arg(),
        usize::from(from.width),
        usize::from(from.height),
        usize::from(to.width),
        f32::from(from.width) / f32::from(to.width),
        f32::from(from.height) / f32::from(to.height),
    );
    read(&client, result, count).await
}

/// Device-owned prepared pair reused across all search iterations.
pub(super) struct Pair {
    /// Client that owns both thumbnails and short score buffers.
    client: Client,
    /// Luminance of the reference canvas.
    reference: TensorHandle,
    /// Luminance of the moving source in same-size coordinates.
    source: TensorHandle,
    /// Dimensions common to both thumbnails.
    extent: Extent,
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
        Self {
            reference: upload(&client, reference),
            source: upload(&client, source),
            extent,
            client,
        }
    }

    /// Find a coarse spectral translation on the same prepared device pair.
    ///
    /// # Errors
    ///
    /// Returns an error for failed FFT readback or a malformed correlation surface.
    pub(super) async fn spectral_seeds(&self) -> Result<Vec<[f32; 2]>, String> {
        super::spectral::phase_peaks(&self.client, &self.reference, &self.source, self.extent).await
    }

    /// Evaluate correlation for a small batch of candidate maps.
    ///
    /// # Errors
    ///
    /// Returns an error for oversized score buffers or failed GPU readback.
    pub(super) async fn correlation(
        &self,
        maps: &[Affine],
        stride: u16,
        area: ScoreArea,
    ) -> Result<Vec<f32>, String> {
        self.correlate(&self.source, maps, stride, area, None).await
    }

    /// Score original placement and the fitted map on the same valid pixels.
    /// # Errors
    /// Returns a device readback or malformed result error.
    pub(super) async fn compare_on_support(
        &self,
        fit: Affine,
        stride: u16,
    ) -> Result<[f32; 2], String> {
        self.correlate(
            &self.source,
            &[Affine::IDENTITY, fit],
            stride,
            ScoreArea::Whole,
            Some(fit),
        )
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
        self.correlate(&self.reference, maps, stride, ScoreArea::Whole, None)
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
        let dim = CubeDim::new(&self.client, records);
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
        let moments = read(&self.client, output, output_count).await?;
        let sample_count = u32::try_from(samples).map_err(|error| error.to_string())?;
        let per_candidate = blocks
            .checked_mul(MOMENTS)
            .ok_or("oversize registration result")?;
        Ok(moments
            .chunks_exact(per_candidate)
            .map(|chunks| pearson(chunks, sample_count))
            .collect())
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
    let x = f32::cast_from(pixel % destination_width) + map[9];
    let y = f32::cast_from(pixel / destination_width) + map[10];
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
    sx -= map[13];
    sy -= map[14];
    let channel = channel_index % 3;
    if map[15] != 0.0_f32 {
        output[ABSOLUTE_POS] = bilinear(input, sx, sy, width, height, channel, 3);
    } else if sx < 0.0_f32
        || sy < 0.0_f32
        || sx > f32::cast_from(width - 1)
        || sy > f32::cast_from(height - 1)
    {
        output[ABSOLUTE_POS] = 0.0_f32;
    } else if scale_x > 1.001_f32 || scale_y > 1.001_f32 {
        output[ABSOLUTE_POS] =
            resample::low_pass(input, sx, sy, width, height, channel, scale_x, scale_y);
    } else {
        output[ABSOLUTE_POS] = resample::interpolate(input, sx, sy, width, height, channel);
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

/// Evaluate an affine source position for a correlation sample.
#[cube(expand_only)]
fn mapped_position(maps: &Tensor<f32>, offset: usize, x: f32, y: f32) -> (f32, f32) {
    (
        maps[offset] * x + maps[offset + 1] * y + maps[offset + 2],
        maps[offset + 3] * x + maps[offset + 4] * y + maps[offset + 5],
    )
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
    let block = ABSOLUTE_POS % blocks;
    let candidate = (ABSOLUTE_POS / blocks + 1) * 6;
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
    for pos in start..end {
        let col = margin_x + (pos % columns) * stride;
        let row = margin_y + (pos / columns) * stride;
        let x = f32::cast_from(col);
        let y = f32::cast_from(row);
        let (sx, sy) = mapped_position(maps, candidate, x, y);
        let mut supported = sx >= 0.0 && sx <= last_x && sy >= 0.0 && sy <= last_y;
        if shared_support {
            let (u, v) = mapped_position(maps, 0, x, y);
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
    }
    let record = ABSOLUTE_POS * MOMENTS;
    output[record] = sum_a;
    output[record + 1] = sum_b;
    output[record + 2] = sum_aa;
    output[record + 3] = sum_bb;
    output[record + 4] = sum_ab;
    output[record + 5] = supported_count;
}
