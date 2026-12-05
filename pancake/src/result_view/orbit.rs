//! Pinhole reprojection around an on-axis focus point.

use std::f32::consts::TAU;

use super::{DEPTH_MAX, coord};

/// Map relative focus positions to a bounded camera-space depth interval.
const DEPTH_SPAN: f32 = 0.5;

/// Camera parameters for a roll-free, circular look-at motion.
pub(super) struct Orbit {
    /// Unit direction of the camera's lateral displacement in the reference image.
    axis: [f32; 2],
    /// Pixel coordinates of the optical axis.
    center: [f32; 2],
    /// Focal length in pixels.
    focal: f32,
    /// Sine of the camera tilt toward the pivot.
    tilt: f32,
    /// Change in longitudinal scale from the tilt's cosine.
    tilt_delta: f32,
    /// Camera-space distance from the reference view to the pivot.
    pivot: f32,
}

/// Terms shared by all the source pixels on a focus plane.
#[derive(Clone, Copy)]
pub(super) struct Plane {
    /// Change in the constant part of the projective denominator.
    axial: f32,
    /// Motion along the camera's lateral axis at the image center.
    lateral: f32,
}

#[expect(
    clippy::suboptimal_flops,
    reason = "Separate arithmetic avoids software fused multiply-add calls in the projection loop"
)]
impl Orbit {
    /// Create a camera that looks at the image center at the selected focus depth.
    pub(super) fn new(size: [usize; 2], turn: f32, magnitude: f32, pivot: f32) -> Self {
        let [width, height] = size;
        let (axis_y, axis_x) = (turn * TAU).sin_cos();
        let pivot = distance(pivot);
        let edge = coord(width.max(height));
        let focal = 1.25 * edge;
        let tilt = (magnitude * edge * pivot) / (focal * DEPTH_SPAN);
        Self {
            axis: [axis_x, axis_y],
            center: [
                0.5 * coord(width.saturating_sub(1)),
                0.5 * coord(height.saturating_sub(1)),
            ],
            focal,
            tilt,
            tilt_delta: -tilt * tilt / (1.0 + (1.0 - tilt * tilt).sqrt()),
            pivot,
        }
    }

    /// Prepare the transform for one reference depth.
    pub(super) fn plane(&self, depth: u16) -> Plane {
        let relative = 1.0 - self.pivot / distance(f32::from(depth) / f32::from(DEPTH_MAX));
        Plane {
            axial: self.tilt_delta * relative,
            lateral: self.focal * self.tilt * relative,
        }
    }

    /// Transform a reference pixel through the tilted camera.
    #[inline]
    pub(super) fn project(&self, point: [f32; 2], plane: Plane) -> [f32; 2] {
        let [x, y] = self.relative(point);
        let along = self.axis[0] * x + self.axis[1] * y;
        let offset = self.tilt_delta * along + plane.lateral;
        let scale = (1.0 + plane.axial - (self.tilt / self.focal) * along).recip();
        [
            self.center[0] + (x + self.axis[0] * offset) * scale,
            self.center[1] + (y + self.axis[1] * offset) * scale,
        ]
    }

    /// Trace a view ray back to its reference position on a known plane.
    pub(super) fn unproject(&self, point: [f32; 2], plane: Plane) -> [f32; 2] {
        let [x, y] = self.relative(point);
        let along = self.axis[0] * x + self.axis[1] * y;
        let perspective = self.tilt / self.focal;
        let source_along = ((1.0 + plane.axial) * along - plane.lateral)
            / (1.0 + self.tilt_delta + perspective * along);
        let offset = self.tilt_delta * source_along + plane.lateral;
        let scale = 1.0 + plane.axial - perspective * source_along;
        [
            self.center[0] + (x * scale - self.axis[0] * offset),
            self.center[1] + (y * scale - self.axis[1] * offset),
        ]
    }

    /// Bound row displacements at every depth and image coordinate, including
    /// both subpixel taps. Perspective also changes Y during a horizontal orbit.
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "The rounded conservative bound is positive and below the image coordinate limit"
    )]
    pub(super) fn row_margin(&self, first: Plane, last: Plane) -> usize {
        let parallel = self.axis[0].abs() * self.center[0] + self.axis[1].abs() * self.center[1];
        let axial = first.axial.abs().max(last.axial.abs());
        let lateral = first.lateral.abs().max(last.lateral.abs());
        let denominator_delta = axial + (self.tilt / self.focal) * parallel;
        let along_shift = self.tilt_delta.abs() * parallel + lateral;
        let y_shift = (self.center[1] * denominator_delta + self.axis[1].abs() * along_shift)
            / (1.0 - denominator_delta);
        (y_shift.ceil() as usize).saturating_add(2)
    }

    /// Subtract the optical center of the reference view.
    fn relative(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        [x - self.center[0], y - self.center[1]]
    }
}

/// The focus sweep is relative, so use a positive normalized depth scale.
fn distance(depth: f32) -> f32 {
    DEPTH_SPAN.mul_add(depth - 0.5, 1.0)
}

#[cfg(test)]
mod tests {
    use super::{DEPTH_MAX, Orbit, coord};

    /// Inverse rays return to the original samples even at oblique poses.
    /// # Errors
    /// Returns a geometric or memory bound mismatch.
    #[test]
    fn camera_round_trip_and_stripe_bound_hold_at_extreme_poses() -> Result<(), String> {
        for size in [[3_072, 2_304], [2_304, 3_072], [8, 1], [1, 8]] {
            for turn in [0.0, 0.125, 0.25, 0.375, 0.5, 0.625, 0.75, 0.875] {
                for pivot in [0.0, 0.5, 1.0] {
                    let camera = Orbit::new(size, turn, 0.1, pivot);
                    let margin = coord(camera.row_margin(camera.plane(0), camera.plane(DEPTH_MAX)));
                    for depth in [0, DEPTH_MAX / 3, DEPTH_MAX / 2, DEPTH_MAX] {
                        let plane = camera.plane(depth);
                        for x in [0, size[0] / 3, size[0].saturating_sub(1)] {
                            for y in [0, size[1] / 3, size[1].saturating_sub(1)] {
                                let original = [coord(x), coord(y)];
                                let projected = camera.project(original, plane);
                                let source = camera.unproject(projected, plane);
                                if (projected[1] - original[1]).abs() > margin
                                    || (source[0] - original[0]).abs() > 0.002
                                    || (source[1] - original[1]).abs() > 0.002
                                {
                                    return Err("The projection exceeded its declared row bound or failed to invert.".into());
                                }
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }
}
