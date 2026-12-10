//! Bound source staging for large warps to overlapping input rectangles.

use cubecl::bytes::Bytes;
use cubecl::prelude::*;
use cubecl::std::tensor::TensorHandle;
use num_traits::ToPrimitive as _;

use super::{Bounds, Frame, Resampling, Transform, kernels::WarpPiece, resample};

/// Initial upload geometry for a single destination piece.
pub(super) const PIECE: [usize; 2] = [768, 96];
/// Limit how many independent rectangles can await readback together.
const READBACK_PIECES: usize = 8;

/// Stream filter support rectangles and retain only one packed output raster.
/// # Errors
/// Returns a device or allocation error, or an image above its working budget.
pub(super) async fn warp(
    client: &Client,
    frame: Frame<'_>,
    transform: Transform,
    output: Bounds,
    bytes: usize,
    upload_limit: usize,
) -> Result<Vec<f32>, String> {
    let samples = output.extent.samples()?;
    let permanent = samples
        .checked_add(frame.samples.len())
        .ok_or("Registration image size exceeds the host address space.")?;
    let spare = bytes
        .checked_div(size_of::<f32>())
        .unwrap_or_default()
        .checked_sub(permanent)
        .ok_or("Registration has insufficient space for the original and warped output.")?;
    let mut rendered = Vec::new();
    rendered
        .try_reserve_exact(samples)
        .map_err(|error| error.to_string())?;
    rendered.resize(samples, 0.0);
    let mut pieces = output_pieces(output).collect::<Result<Vec<_>, _>>()?;
    let mut pending = Vec::with_capacity(READBACK_PIECES);
    let mut queued = 0_usize;
    while let Some(piece) = pieces.pop() {
        let Some(source) = taps(transform, piece, frame)? else {
            continue;
        };
        let source_samples = source.extent.samples()?;
        let piece_samples = piece.extent.samples()?;
        let working = piece_working_samples(source_samples, piece_samples);
        if working > spare || source_samples > upload_limit || piece_samples > upload_limit {
            pieces.extend(split(piece)?);
            continue;
        }
        if pending.len() == READBACK_PIECES || working > spare.saturating_sub(queued) {
            read_pieces(client, output, &mut pending, &mut rendered).await?;
            queued = 0;
        }
        let input = upload(client, frame, source)?;
        let warp = WarpPiece::new(client, input, source, transform, piece, Resampling::Cubic);
        pending.push((piece, warp.submit(client, 0, piece_samples, None)));
        queued = queued.saturating_add(working);
    }
    read_pieces(client, output, &mut pending, &mut rendered).await?;
    Ok(rendered)
}

/// Walk the original output tile grid in row order for either storage path.
fn output_pieces(output: Bounds) -> impl Iterator<Item = Result<Bounds, String>> {
    (0..output.height()).step_by(PIECE[1]).flat_map(move |y| {
        (0..output.width()).step_by(PIECE[0]).map(move |x| {
            Bounds::new(
                output.x().saturating_add(x),
                output.y().saturating_add(y),
                output.width().saturating_sub(x).min(PIECE[0]),
                output.height().saturating_sub(y).min(PIECE[1]),
            )
        })
    })
}

/// Account for input staging, readback, output, and fixed parameters per tile.
const fn piece_working_samples(source: usize, output: usize) -> usize {
    source
        .saturating_mul(2)
        .saturating_add(output.saturating_mul(4))
        .saturating_add(64)
}

/// Number of geometry values in one copy of the rectangle table.
fn layout_entries(output: Bounds) -> usize {
    output
        .width()
        .div_ceil(PIECE[0])
        .saturating_mul(output.height().div_ceil(PIECE[1]))
        .saturating_mul(4)
}

/// Reserve both host and device copies of the rectangle table.
pub(super) fn layout_bytes(output: Bounds) -> usize {
    layout_entries(output).saturating_mul(size_of::<[u32; 2]>())
}

/// Retain the same source origins and edge taps as the staged path.
/// Return no table when that path would split a tile to meet a tight budget.
/// # Errors
/// Returns invalid image or projected tile geometry.
pub(super) fn resident_layout(
    client: &Client,
    frame: Frame<'_>,
    transform: Transform,
    output: Bounds,
    bytes: usize,
    upload_limit: usize,
) -> Result<Option<TensorHandle>, String> {
    let permanent = output.extent.samples()?.saturating_add(frame.samples.len());
    let spare = bytes
        .checked_div(size_of::<f32>())
        .unwrap_or_default()
        .saturating_sub(permanent);
    let mut layout = Vec::new();
    layout
        .try_reserve_exact(layout_entries(output))
        .map_err(|error| error.to_string())?;
    for piece in output_pieces(output) {
        let piece = piece?;
        if let Some(source) = taps(transform, piece, frame)? {
            let source_samples = source.extent.samples()?;
            let piece_samples = piece.extent.samples()?;
            if source_samples > upload_limit
                || piece_samples > upload_limit
                || piece_working_samples(source_samples, piece_samples) > spare
            {
                return Ok(None);
            }
            layout.extend(
                [
                    source.x,
                    source.y,
                    source.extent.width,
                    source.extent.height,
                ]
                .map(u32::from),
            );
        } else {
            layout.extend([0_u32; 4]);
        }
    }
    Ok(Some(TensorHandle::new_contiguous(
        [layout.len()],
        client.create_from_slice(u32::as_bytes(&layout)),
        u32::cube_type(),
    )))
}

/// Read a bounded group of completed output rectangles with one queue submission.
/// # Errors
/// Returns an incomplete device readback, invalid samples, or inconsistent geometry.
async fn read_pieces(
    client: &Client,
    output: Bounds,
    pending: &mut Vec<(Bounds, TensorHandle)>,
    rendered: &mut [f32],
) -> Result<(), String> {
    if pending.is_empty() {
        return Ok(());
    }
    let reads = pending
        .iter()
        .map(|(_, buffer)| buffer.clone().into_copy_descriptor())
        .collect();
    let buffers = client
        .read_tensor_async(reads)
        .await
        .map_err(|error| error.to_string())?;
    if pending.len() != buffers.len() {
        return Err("Registration device returned an incomplete tile group.".to_owned());
    }
    for ((piece, _), buffer) in pending.drain(..).zip(buffers) {
        let rgb = crate::decode_variance_values(&buffer)?;
        if rgb.len() != piece.extent.samples()? {
            return Err("Registration device returned an incomplete tile.".to_owned());
        }
        blit(output, piece, &rgb, rendered)?;
    }
    Ok(())
}

/// Cover every original center consulted by a piece's reconstruction kernel.
/// # Errors
/// Returns invalid or unbounded projected geometry.
#[expect(
    clippy::many_single_char_names,
    reason = "the rectangular halo is formed directly from the mapping coefficients and corner coordinates"
)]
fn taps(map: Transform, target: Bounds, frame: Frame<'_>) -> Result<Option<Bounds>, String> {
    let [l, t, r, b] = target.corners();
    let mut low = [f32::INFINITY; 2];
    let mut high = [f32::NEG_INFINITY; 2];
    let mut radius = [2.0_f32; 2];
    let [[a, bx, _], [c, d, _], [p, q, z]] = map.rows();
    let mut min_w = 4.0_f32;
    for [x, y] in [[l, t], [r, t], [l, b], [r, b]] {
        let point = map
            .point(x, y)
            .ok_or("Invalid projected registration tile.")?;
        let w = p.mul_add(x, q.mul_add(y, z));
        min_w = min_w.min(w);
        let scales = resample::filter_scales(map, [x, y], point);
        for (axis, (minimum, (maximum, halo))) in low
            .iter_mut()
            .zip(high.iter_mut().zip(&mut radius))
            .enumerate()
        {
            let coordinate = *point.get(axis).ok_or("Invalid sampling axis.")?;
            *minimum = minimum.min(coordinate);
            *maximum = maximum.max(coordinate);
            *halo = halo.max(3.0 * scales.get(axis).copied().unwrap_or(1.0));
        }
    }
    if map.perspective_rows().is_some() {
        // Quotient derivatives are bounded by the smallest denominator and
        // largest numerator reached anywhere in this tile.
        let u = low[0].abs().max(high[0].abs());
        let v = low[1].abs().max(high[1].abs());
        let horizontal = p
            .abs()
            .mul_add(u, a.abs())
            .hypot(q.abs().mul_add(u, bx.abs()))
            / min_w;
        let vertical = p
            .abs()
            .mul_add(v, c.abs())
            .hypot(q.abs().mul_add(v, d.abs()))
            / min_w;
        let halo = 3.0 * horizontal.hypot(vertical).max(1.0);
        radius = radius.map(|value| value.max(halo));
    }
    let [width, height] = [frame.extent.width, frame.extent.height];
    let last_x = f32::from(width.saturating_sub(1));
    let last_y = f32::from(height.saturating_sub(1));
    let [x0, y0] = low;
    let [x1, y1] = high;
    if x1 < 0.0 || y1 < 0.0 || x0 > last_x || y0 > last_y {
        return Ok(None);
    }
    let axis = |lo: f32, hi: f32, halo: f32, last: f32| {
        let first = (lo - halo - 2.0).floor().clamp(0.0, last).to_usize()?;
        let end = (hi + halo + 2.0)
            .ceil()
            .clamp(0.0, last)
            .to_usize()?
            .saturating_add(1);
        Some((first, end.saturating_sub(first)))
    };
    let (x, w) = axis(x0, x1, radius[0], last_x).ok_or("Unusable horizontal filter extent.")?;
    let (y, h) = axis(y0, y1, radius[1], last_y).ok_or("Unusable vertical filter extent.")?;
    Bounds::new(x, y, w, h).map(Some)
}

/// Reduce a piece without changing its exact absolute coordinates.
/// # Errors
/// Returns a budget error once a single output pixel no longer fits.
fn split(piece: Bounds) -> Result<[Bounds; 2], String> {
    let [x, y, w, h] = [piece.x(), piece.y(), piece.width(), piece.height()];
    if w == 1 && h == 1 {
        return Err("A registration filter exceeds the available staging budget.".into());
    }
    if w >= h {
        let mid = w / 2;
        Ok([
            Bounds::new(x, y, mid, h)?,
            Bounds::new(x.saturating_add(mid), y, w.saturating_sub(mid), h)?,
        ])
    } else {
        let mid = h / 2;
        Ok([
            Bounds::new(x, y, w, mid)?,
            Bounds::new(x, y.saturating_add(mid), w, h.saturating_sub(mid))?,
        ])
    }
}

/// Upload only the source rows and columns consulted by the device tile.
/// # Errors
/// Returns an invalid source region.
fn upload(client: &Client, frame: Frame<'_>, source: Bounds) -> Result<TensorHandle, String> {
    let count = source.extent.samples()?;
    let width = usize::from(frame.extent.width);
    let stride = source.width().saturating_mul(3);
    let mut bytes = Bytes::from_bytes_vec(Vec::new());
    for row in source.y()..source.y().saturating_add(source.height()) {
        let offset = row
            .saturating_mul(width)
            .saturating_add(source.x())
            .saturating_mul(3);
        let samples = frame
            .samples
            .get(offset..offset.saturating_add(stride))
            .ok_or("Unusable source tile.")?;
        bytes.extend_from_byte_slice(f32::as_bytes(samples));
    }
    Ok(TensorHandle::new_contiguous(
        [count],
        client.create(bytes),
        f32::cube_type(),
    ))
}

/// Copy the piece without shifting its crop or reconstructing internal tile borders.
/// # Errors
/// Returns an invalid output extent or sample layout.
fn blit(canvas: Bounds, piece: Bounds, tile: &[f32], target: &mut [f32]) -> Result<(), String> {
    let x = piece.x().saturating_sub(canvas.x());
    let y = piece.y().saturating_sub(canvas.y());
    let step = piece.width().saturating_mul(3);
    for (row, input) in tile.chunks_exact(step).enumerate() {
        let offset = row
            .saturating_add(y)
            .saturating_mul(canvas.width())
            .saturating_add(x)
            .saturating_mul(3);
        target
            .get_mut(offset..offset.saturating_add(step))
            .ok_or("Unusable output tile.")?
            .copy_from_slice(input);
    }
    Ok(())
}
