//! Share validation, elapsed request identity, and presentation for proof views.

use pancake::job::region::ProofRegion;
use pancake::preview::Raster;
use slint::{Image, Rgba8Pixel, SharedPixelBuffer, SharedString};
use slint_interpreter::{ComponentInstance, Value};

use crate::presentation::{UiResult, ordinal, text, value};

/// One action from the shared proof pane.
#[derive(Clone, Copy, Debug)]
pub enum Action {
    /// Render the selected area from the current included originals.
    Render(ProofRegion),
    /// Display the same area of exact retained result rows.
    Compare {
        /// The left and right result rows selected at submission.
        rows: [u32; 2],
        /// User rectangle, or a centered selection across the two actual crops.
        region: Option<ProofRegion>,
    },
    /// Invalidate any late delivery and leave the proof pane.
    Close,
}

/// Read accessible Slint fields with the same rectangle validator as the CLI.
/// # Errors
/// Returns an incomplete rectangle, invalid row, or unrecognized action.
pub fn action(args: &[Value]) -> UiResult<Action> {
    let [command, column, row, width, height, a, b] = args else {
        return Err("Incomplete proof request.".into());
    };
    let command = SharedString::try_from(command.clone()).map_err(|_| "Invalid proof command.")?;
    if command == "close" {
        return Ok(Action::Close);
    }
    let fields = [column, row, width, height]
        .map(|item| SharedString::try_from(item.clone()).map_err(|_| "Invalid proof coordinate."));
    let [column, row, width, height] = fields;
    let values = [column?, row?, width?, height?];
    let region = if values.iter().all(|item| item.trim().is_empty()) {
        None
    } else {
        let [column, row, width, height] = values;
        Some(format!("{column},{row},{width},{height}").parse::<ProofRegion>()?)
    };
    match command.as_str() {
        "render" => region
            .map(Action::Render)
            .ok_or_else(|| "Draw a region or enter its coordinates.".into()),
        "compare" => {
            let [left, right] = [ordinal(Some(a))?, ordinal(Some(b))?];
            if left == right {
                return Err("Choose two different saved results.".into());
            }
            Ok(Action::Compare {
                rows: [u32::try_from(left)?, u32::try_from(right)?],
                region,
            })
        }
        _ => Err("Unknown proof command.".into()),
    }
}

/// Start one request and make previous replies stale.
/// # Errors
/// Returns an exhausted request counter or invalid view binding.
pub fn begin(window: &ComponentInstance, status: &str) -> UiResult<i32> {
    let id = value::<i32>(window, "proof-request")?
        .checked_add(1)
        .ok_or("Proof request identifiers exhausted.")?;
    window.set_property("proof-request", id.into())?;
    window.set_property("proof-busy", true.into())?;
    text(window, "proof-status", status)?;
    Ok(id)
}

/// Invalidate late responses and return the last ticket so its host can cancel it.
/// # Errors
/// Returns an invalid proof binding.
pub fn close(window: &ComponentInstance) -> UiResult<i32> {
    let id = value::<i32>(window, "proof-request")?;
    window.set_property(
        "proof-request",
        id.checked_add(1)
            .ok_or("Proof request identifiers exhausted.")?
            .into(),
    )?;
    window.set_property("proof-open", false.into())?;
    window.set_property("proof-busy", false.into())?;
    window.set_property("proof-a-image", Image::default().into())?;
    window.set_property("proof-b-image", Image::default().into())?;
    text(window, "proof-status", "")?;
    Ok(id)
}

/// Check the pane still owns the specified work before displaying or allocating pixels.
/// # Errors
/// Returns an invalid proof binding.
fn accepts(window: &ComponentInstance, id: i32) -> UiResult<bool> {
    Ok(value::<bool>(window, "proof-open")? && value::<i32>(window, "proof-request")? == id)
}

/// Display an accepted failure without destroying a previous usable proof.
/// # Errors
/// Returns an invalid proof binding.
pub fn fail(window: &ComponentInstance, id: i32, message: &str) -> UiResult {
    if accepts(window, id)? {
        window.set_property("proof-busy", false.into())?;
        text(window, "proof-status", message)?;
    }
    Ok(())
}

/// Publish progress only while the pane owns the active request.
/// # Errors
/// Returns an invalid proof binding.
pub fn progress(window: &ComponentInstance, id: i32, completed: usize, total: usize) -> UiResult {
    if accepts(window, id)? && value::<bool>(window, "proof-busy")? {
        text(
            window,
            "proof-status",
            &format!("Rendering {completed} of {total} frames…"),
        )?;
    }
    Ok(())
}

/// Convert a completed proof or pair on the single GUI thread.
/// # Errors
/// Returns inconsistent display dimensions or an invalid proof binding.
pub fn show_rasters(
    window: &ComponentInstance,
    id: i32,
    left: &Raster,
    right: Option<&Raster>,
) -> UiResult {
    if !accepts(window, id)? {
        return Ok(());
    }
    let [width, height] = left.size;
    let dimensions = [u32::try_from(width)?, u32::try_from(height)?];
    let a = image(left.pixels.as_flattened(), dimensions)?;
    let b = if let Some(raster) = right {
        if raster.size != left.size {
            return Err("The proof pictures cover different regions.".into());
        }
        image(raster.pixels.as_flattened(), dimensions)?
    } else {
        Image::default()
    };
    show(window, a, b, dimensions)
}

/// Paint one or two RGBA rasters transferred by the browser worker.
/// # Errors
/// Returns invalid raster bytes or an invalid proof binding.
pub fn show_bytes(
    window: &ComponentInstance,
    id: i32,
    dimensions: [u32; 2],
    pair: bool,
    bytes: &[u8],
) -> UiResult {
    if !accepts(window, id)? {
        return Ok(());
    }
    let (left, right) = if pair {
        let (left, right) = bytes
            .split_at_checked(bytes.len() / 2)
            .ok_or("Missing comparison pixels.")?;
        (image(left, dimensions)?, image(right, dimensions)?)
    } else {
        (image(bytes, dimensions)?, Image::default())
    };
    show(window, left, right, dimensions)
}

/// Complete the visible proof without changing the active source or result.
/// # Errors
/// Returns an invalid proof binding.
fn show(
    window: &ComponentInstance,
    left: Image,
    right: Image,
    [width, height]: [u32; 2],
) -> UiResult {
    window.set_property("proof-view-width", width.into())?;
    window.set_property("proof-view-height", height.into())?;
    window.set_property("proof-b-image", right.into())?;
    window.set_property("proof-show-b", false.into())?;
    window.set_property("proof-a-image", left.into())?;
    window.set_property("proof-show-original", false.into())?;
    window.set_property("proof-busy", false.into())?;
    text(window, "proof-status", &format!("{width} × {height} px"))
}

/// Convert a correctly sized RGBA proof to the common Slint image type.
/// # Errors
/// Returns invalid dimensions or incomplete pixels.
fn image(bytes: &[u8], [width, height]: [u32; 2]) -> UiResult<Image> {
    let expected = usize::try_from(width)?
        .checked_mul(usize::try_from(height)?)
        .and_then(|area| area.checked_mul(4))
        .ok_or("Proof raster exceeds address space.")?;
    if width == 0 || height == 0 || bytes.len() != expected {
        return Err("Proof pixels do not match the supplied dimensions.".into());
    }
    Ok(Image::from_rgba8(
        SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(bytes, width, height),
    ))
}
