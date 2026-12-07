//! Optional per-pixel frame attribution on the same device as the fused RGB.

use cubecl::{prelude::*, std::tensor::TensorHandle};

use super::elementwise;

/// The original frame index and, for Parfait, the largest observed weight.
pub(super) struct Inspection {
    /// Original indices followed by the float bits of Parfait's maximum weights.
    /// Both planes share a binding so the kernel fits WebGPU's storage limit.
    pub(super) records: TensorHandle,
    /// A second plane is present only for Parfait.
    weighted: bool,
}

impl Inspection {
    /// Allocate only the planes used by this method.
    pub(super) fn new(client: &Client, area: usize, weighted: bool) -> Self {
        Self {
            records: TensorHandle::empty(
                client,
                [area.saturating_mul(if weighted { 2 } else { 1 })],
                u32::cube_type(),
            ),
            weighted,
        }
    }

    /// Read one word per pixel. Its high half holds the normalized Parfait weight.
    /// # Errors
    /// Returns a device or invalid readback error.
    pub(super) async fn finish(
        self,
        client: &Client,
        totals: &TensorHandle,
        area: usize,
    ) -> Result<Vec<u32>, String> {
        if self.weighted {
            let (groups, dim) = elementwise(client, area);
            pack_weight::launch(
                client,
                groups,
                dim,
                self.records.clone().into_arg(),
                totals.clone().into_arg(),
            );
        }
        let packed_bytes = u64::try_from(area)
            .map_err(|error| error.to_string())?
            .saturating_mul(4);
        let trailing = self
            .records
            .handle
            .size_in_used()
            .checked_sub(packed_bytes)
            .ok_or("source inspection buffer is shorter than the stack canvas")?;
        let packed = self.records.handle.offset_end(trailing).copy_descriptor(
            [area].into(),
            [1_usize].into(),
            size_of::<u32>(),
        );
        let buffers = client
            .read_tensor_async(vec![packed])
            .await
            .map_err(|error| error.to_string())?;
        let [bytes] = buffers.as_slice() else {
            return Err("device returned the wrong number of source inspection buffers".into());
        };
        let (words, remainder) = bytes.as_chunks::<4>();
        if !remainder.is_empty() || words.len() != area {
            return Err("source inspection readback did not match the stack canvas".into());
        }
        Ok(words.iter().map(|word| u32::from_ne_bytes(*word)).collect())
    }
}

/// Store the largest normalized source weight alongside its exact frame index.
#[cube(launch, expand_only)]
fn pack_weight(records: &mut Tensor<u32>, totals: &Tensor<f32>) {
    let pixel = ABSOLUTE_POS;
    let area = totals.len();
    if pixel >= area {
        terminate!();
    }
    let best = f32::reinterpret(records[pixel + area]);
    let fraction = f32::min(best / totals[pixel], 1.0);
    let code = u32::cast_from(fraction * 65535.0 + 0.5);
    records[pixel] = records[pixel] | (code << 16);
}
