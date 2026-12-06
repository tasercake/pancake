//! Shared expansion of packed unsigned RGB16 on the device that fuses the frame.

use cubecl::{bytes::Bytes, prelude::*, std::tensor::TensorHandle};

use super::{elementwise, empty};

/// Reusable input and expanded RGB tensors for the owning compute stream.
#[derive(Debug)]
pub(super) struct Staging {
    /// Number of device words, including any final padded word.
    words: usize,
    /// Destination for the compact host upload.
    input: TensorHandle,
    /// Normalized RGB sampled by the focus kernels.
    output: TensorHandle,
}

impl Staging {
    /// Allocate the two buffers once for a sequence of matching sources.
    pub(super) fn new(client: &Client, count: usize) -> Self {
        let words = count.div_ceil(2);
        Self {
            words,
            input: TensorHandle::empty(client, [words], u32::cube_type()),
            output: empty(client, count),
        }
    }

    /// Upload two samples per word and expand on the same stream as focus measurement.
    pub(super) fn expand(&self, client: &Client, input: Bytes) -> TensorHandle {
        client.write(&self.input.handle, input);
        let (groups, dim) = elementwise(client, self.words);
        unpack::launch(
            client,
            groups,
            dim,
            self.input.clone().into_arg(),
            self.output.clone().into_arg(),
        );
        self.output.clone()
    }
}

/// Reconstruct the rounded f32 value of `code / 65535` from its repeated
/// sixteen-bit fraction. Nonzero fractions have subsequent one bits, so the
/// first discarded bit decides round-up without a halfway tie.
#[cube(expand_only)]
fn normalized(code: u32) -> f32 {
    if code == 0 {
        0.0_f32
    } else {
        let zeros = code.leading_zeros() - 16;
        let period = (code << 16) | code;
        let aligned = (period << zeros) | (code >> (16 - zeros));
        let exponent = (126 - zeros) << 23;
        let mantissa = (aligned >> 8) & 0x007f_ffff;
        f32::from_bits(exponent + mantissa + ((aligned >> 7) & 1))
    }
}

/// Expand both codes in a device word, omitting the pad at the end of an odd raster.
#[cube(launch, expand_only)]
fn unpack(words: &Tensor<u32>, rgb: &mut Tensor<f32>) {
    let index = ABSOLUTE_POS;
    if index >= words.len() {
        terminate!();
    }
    let word = words[index];
    let first = index * 2;
    rgb[first] = normalized(word & 0xffff);
    if first + 1 < rgb.len() {
        rgb[first + 1] = normalized(word >> 16);
    }
}
