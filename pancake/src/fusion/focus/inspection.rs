//! Optional per-pixel frame attribution on the same device as the fused RGB.

use cubecl::{prelude::*, std::tensor::TensorHandle};

use super::elementwise;

/// Winner indices, maximum weights, and an optional current weight plane.
pub(super) struct Inspection {
    /// All requested planes share one storage binding on WebGPU.
    pub(super) records: TensorHandle,
    /// Whether the first plane contains winner indices.
    pub(super) records_sources: bool,
    /// Whether the winner record includes a normalized weight at publication.
    weighted: bool,
}

impl Inspection {
    /// Allocate only the planes used by this method.
    pub(super) fn new(
        client: &Client,
        area: usize,
        weighted: bool,
        records_sources: bool,
        capture_weights: bool,
    ) -> Self {
        let planes = usize::from(records_sources)
            .saturating_add(usize::from(records_sources && weighted))
            .saturating_add(usize::from(capture_weights));
        Self {
            records: TensorHandle::empty(client, [area.saturating_mul(planes)], u32::cube_type()),
            records_sources,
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
        self.read(client, area, 0, 1).await
    }

    /// Read a contiguous subset of the packed planes without copying the others.
    ///
    /// # Errors
    /// Returns an invalid slice, incorrect device readback or runtime error.
    pub(super) async fn read(
        &self,
        client: &Client,
        area: usize,
        first: usize,
        planes: usize,
    ) -> Result<Vec<u32>, String> {
        let count = area
            .checked_mul(planes)
            .ok_or("Inspection plane size overflow.")?;
        let byte_count = |elements: usize| {
            u64::try_from(
                elements
                    .checked_mul(size_of::<u32>())
                    .ok_or("Inspection size overflow.")?,
            )
            .map_err(|_| "Inspection size is unaddressable.")
        };
        let offset = byte_count(
            area.checked_mul(first)
                .ok_or("Inspection offset overflow.")?,
        )?;
        let length = byte_count(count)?;
        let trailing = self
            .records
            .handle
            .size_in_used()
            .checked_sub(offset)
            .and_then(|remaining| remaining.checked_sub(length))
            .ok_or("source inspection buffer is shorter than the stack canvas")?;
        let packed = self
            .records
            .handle
            .clone()
            .offset_start(offset)
            .offset_end(trailing)
            .copy_descriptor([count].into(), [1_usize].into(), size_of::<u32>());
        let buffers = client
            .read_tensor_async(vec![packed])
            .await
            .map_err(|error| error.to_string())?;
        let [bytes] = buffers.as_slice() else {
            return Err("device returned the wrong number of source inspection buffers".into());
        };
        let (words, remainder) = bytes.as_chunks::<4>();
        if !remainder.is_empty() || words.len() != count {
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
