//! Bounded display sampling of the device-resident composite.

use cubecl::{prelude::Client, std::tensor::TensorHandle};

use super::buffers::{ImageShape, read_image};
use super::resize::axis_pass;

/// Longest live edge, keeping one RGBA payload at most 6.25 MiB on the wire.
const EDGE: usize = 1280;

/// Bounded float samples with the same aspect as the registered canvas.
#[derive(Debug)]
#[expect(
    clippy::redundant_pub_crate,
    reason = "Job execution uses the preview plane but only the live job payload is public"
)]
pub(crate) struct PreviewRaster {
    /// Dimensions before the viewer scales back to the registered canvas.
    pub(crate) size: [usize; 2],
    /// Row-major RGB in the stack's working encoding.
    pub(crate) samples: Vec<f32>,
}

/// Resample the accumulated image on its compute stream before readback.
///
/// # Errors
/// Returns an invalid display geometry, exposure count, or device error.
pub(super) async fn capture(
    client: &Client,
    source: &TensorHandle,
    shape: ImageShape,
    divisor: u32,
) -> Result<PreviewRaster, String> {
    let longest = shape.width.max(shape.height);
    let edge = longest.min(EDGE);
    let size = [shape.width, shape.height].map(|side| side.saturating_mul(edge).div_ceil(longest));
    let grid = ImageShape::new(size)?;
    let horizontal = ImageShape::new([grid.width, shape.height])?;
    if divisor == 0 {
        return Err("preview exposure count is zero".to_owned());
    }
    let count = u16::try_from(divisor).map_err(|error| error.to_string())?;
    let scale = f32::from(count);
    let rows = axis_pass(client, shape, horizontal, source.clone(), true);
    let reduced = axis_pass(client, horizontal, grid, rows, false);
    let mut samples = read_image(client, reduced, grid.samples).await?;
    if count > 1 {
        for sample in &mut samples {
            *sample /= scale;
        }
    }
    Ok(PreviewRaster { size, samples })
}
