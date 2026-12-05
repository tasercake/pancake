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

/// Accept a proportionate watching raster independently of the window's scale.
#[cfg_attr(target_family = "wasm", wasm_bindgen)]
#[must_use]
pub fn live_preview_ready(
    raster_width: u32,
    raster_height: u32,
    canvas_width: u32,
    canvas_height: u32,
) -> bool {
    // A larger window can letterbox usable live samples. A small transport
    // placeholder must never replace the source or last good composite.
    let longest = canvas_width.max(canvas_height);
    let minimum = u64::from(longest.min(512));
    let longest = u64::from(longest);
    canvas_width > 0
        && canvas_height > 0
        && u64::from(raster_width).saturating_mul(longest)
            >= u64::from(canvas_width).saturating_mul(minimum)
        && u64::from(raster_height).saturating_mul(longest)
            >= u64::from(canvas_height).saturating_mul(minimum)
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
