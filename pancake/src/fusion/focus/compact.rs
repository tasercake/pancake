//! Shared expansion of packed unsigned RGB16 on the device that fuses the frame.

use cubecl::{bytes::Bytes, prelude::*, std::tensor::TensorHandle};

use super::{elementwise, empty};

/// Upload two samples per word and expand on the same stream as focus measurement.
pub(super) fn expand(client: &Client, words: Vec<u32>, count: usize) -> TensorHandle {
    let (groups, dim) = elementwise(client, words.len());
    let input = TensorHandle::new_contiguous(
        [words.len()],
        client.create(Bytes::from_elems(words)),
        u32::cube_type(),
    );
    let result = empty(client, count);
    unpack::launch(
        client,
        groups,
        dim,
        input.into_arg(),
        result.clone().into_arg(),
    );
    result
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
