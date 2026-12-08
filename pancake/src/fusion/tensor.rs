//! Contiguous `CubeCL` tensor allocation, launch geometry and checked readback.

use cubecl::{bytes::Bytes, prelude::*, std::tensor::TensorHandle};

/// Allocate device storage that the initial kernel or upload will fully populate.
pub(super) fn empty(client: &Client, count: usize) -> TensorHandle {
    TensorHandle::empty(client, [count], f32::cube_type())
}

/// Transfer exactly one contiguous f32 array using an owned upload buffer.
pub(super) fn upload(client: &Client, samples: &[f32]) -> TensorHandle {
    TensorHandle::new_contiguous(
        [samples.len()],
        client.create(Bytes::from_bytes_vec(f32::as_bytes(samples).to_vec())),
        f32::cube_type(),
    )
}

/// Transfer a packed plane using the sample allocation as the owned upload buffer.
pub(super) fn upload_owned(client: &Client, samples: Vec<f32>) -> TensorHandle {
    TensorHandle::new_contiguous(
        [samples.len()],
        client.create(Bytes::from_elems(samples)),
        f32::cube_type(),
    )
}

/// Launch geometry shared by the checked per-pixel and per-channel kernels.
pub(super) fn elementwise(client: &Client, count: usize) -> (CubeCount, CubeDim) {
    let dim = CubeDim::new(client, count);
    (
        cubecl::calculate_cube_count_elemwise(client, count, dim),
        dim,
    )
}

/// Copy one completed device tensor and validate the full f32 readback.
/// # Errors
/// Returns a runtime, wrong-size or nonfinite result error.
pub(super) async fn read_image(
    client: &Client,
    tensor: TensorHandle,
    expected_samples: usize,
) -> Result<Vec<f32>, String> {
    let output = read_f32(client, tensor, expected_samples).await?;
    if output.iter().any(|sample| !sample.is_finite()) {
        return Err("device returned a nonfinite image sample".to_owned());
    }
    Ok(output)
}

/// Read a checked f32 plane while preserving its device values, including raw focus scores.
///
/// # Errors
/// Returns a runtime or readback size error.
pub(super) async fn read_f32(
    client: &Client,
    tensor: TensorHandle,
    expected_samples: usize,
) -> Result<Vec<f32>, String> {
    let buffers = client
        .read_tensor_async(vec![tensor.into_copy_descriptor()])
        .await
        .map_err(|error| error.to_string())?;
    let [bytes] = buffers.as_slice() else {
        return Err("device returned the wrong number of image buffers".to_owned());
    };
    let (samples, remainder) = bytes.as_chunks::<4>();
    if !remainder.is_empty() || samples.len() != expected_samples {
        return Err("device returned a truncated or oversized image".to_owned());
    }
    Ok(samples
        .iter()
        .map(|sample| f32::from_ne_bytes(*sample))
        .collect())
}
