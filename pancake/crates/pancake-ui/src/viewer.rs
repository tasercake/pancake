//! Geometry and raster readiness independently of the rendering toolkit.

#[cfg(target_family = "wasm")]
use wasm_bindgen::prelude::wasm_bindgen;

/// Cover both physical viewport axes up to the pixels available in the original.
#[cfg_attr(target_family = "wasm", wasm_bindgen)]
#[must_use]
pub fn covers_viewport(
    raster_width: u32,
    raster_height: u32,
    image_width: u32,
    image_height: u32,
    view_width: u32,
    view_height: u32,
) -> bool {
    image_width > 0
        && image_height > 0
        && raster_width > 0
        && raster_height > 0
        && raster_width >= image_width.min(view_width)
        && raster_height >= image_height.min(view_height)
}

/// Fit the canvas in logical coordinates, up to one physical pixel per sample.
#[cfg_attr(target_family = "wasm", wasm_bindgen)]
#[must_use]
pub fn fit_scale(
    width: f64,
    height: f64,
    frame_width: f64,
    frame_height: f64,
    actual: f64,
    maximum: f64,
) -> f64 {
    if frame_width > 0.0 && frame_height > 0.0 {
        maximum
            .min(actual)
            .min(width / frame_width)
            .min(height / frame_height)
    } else {
        actual
    }
}
