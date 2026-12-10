//! Bind Slint presentations to the shared workspace rules.

use std::error::Error;

use slint::{ComponentHandle as _, LogicalPosition, platform::WindowEvent};
use slint_interpreter::{ComponentInstance, Struct, Value};

use crate::{contract, presentation};

/// Install the functions used in declarative workspace bindings.
/// # Errors
/// Reports a callback missing from the bundled view.
pub(super) fn connect(window: &ComponentInstance) -> Result<(), Box<dyn Error>> {
    window.set_global_callback("WorkspacePolicy", "command-state", commands)?;
    window.set_global_callback("WorkspacePolicy", "covers-raster", covers)?;
    window.set_global_callback("WorkspacePolicy", "fit", fit)?;
    window.set_global_callback("WorkspacePolicy", "source-step", step)?;
    window.set_global_callback("WorkspacePolicy", "follow-start", follow)?;
    window.set_global_callback("WorkspacePolicy", "integer-error", integer_error)?;
    window.set_global_callback("WorkspacePolicy", "slab-overlap-error", slab_overlap_error)?;
    window.set_global_callback("WorkspacePolicy", "correction-error", correction_error)?;
    let owner = window.as_weak();
    window.set_callback("refresh-viewer-pointer", move |args| {
        if let [x, y] = args
            && let (Ok(x), Ok(y)) = (f32::try_from(x.clone()), f32::try_from(y.clone()))
            && let Some(owner) = owner.upgrade()
        {
            // Slint reads the cursor binding when it hit-tests a pointer event.
            let _refresh = owner
                .window()
                .dispatch_event_with_result(WindowEvent::PointerMoved {
                    position: LogicalPosition::new(x, y),
                });
        }
        Value::Void
    })?;
    Ok(())
}

/// Report the engine's integer bounds beside an active field in either host.
fn integer_error(args: &[Value]) -> Value {
    let [Value::String(id), Value::String(source)] = args else {
        return Value::default();
    };
    let result = contract::load()
        .map_err(ToString::to_string)
        .and_then(|contract| contract.number(id, source));
    slint::SharedString::from(result.err().unwrap_or_default()).into()
}

/// Validate overlap against the parsed active slab size when both fields are numeric.
fn slab_overlap_error(args: &[Value]) -> Value {
    let [Value::String(size), Value::String(overlap)] = args else {
        return Value::default();
    };
    let result = contract::load()
        .map_err(ToString::to_string)
        .and_then(|contract| {
            let overlap = contract.number("slab_overlap", overlap)?;
            if let Ok(size) = contract.number("slab_size", size) {
                presentation::validate_slab_overlap(size, overlap)?;
            }
            Ok(())
        });
    slint::SharedString::from(result.err().unwrap_or_default()).into()
}

/// Validate the optional manual shift while editing its source and coordinates.
fn correction_error(args: &[Value]) -> Value {
    let [Value::String(input)] = args else {
        return Value::default();
    };
    slint::SharedString::from(
        presentation::parse_correction(input)
            .err()
            .unwrap_or_default(),
    )
    .into()
}

/// Publish the common command booleans as Slint's `WorkspaceActions` value.
fn commands(args: &[Value]) -> Value {
    let [
        count,
        selection,
        Value::Bool(result),
        Value::Bool(running),
        Value::Bool(live),
    ] = args
    else {
        return Struct::default().into();
    };
    let actions = pancake_ui::actions(
        usize::try_from(count.clone()).unwrap_or_default(),
        usize::try_from(selection.clone()).unwrap_or_default(),
        *result,
        *running,
        *live,
    );
    Struct::from_iter(
        [
            ("edit", actions.edit),
            ("start", actions.start),
            ("export", actions.export),
            ("select-all", actions.select_all),
            ("remove", actions.remove),
            ("result-views", actions.result_views),
        ]
        .map(|(name, enabled)| (name.to_owned(), enabled.into())),
    )
    .into()
}

/// Check that the actual renderer raster covers the viewport.
fn covers(args: &[Value]) -> Value {
    let [
        width,
        height,
        image_width,
        image_height,
        view_width,
        view_height,
    ] = args
    else {
        return false.into();
    };
    let size = |value: &Value| u32::try_from(value.clone()).unwrap_or_default();
    pancake_ui::covers_viewport(
        size(width),
        size(height),
        size(image_width),
        size(image_height),
        size(view_width),
        size(view_height),
    )
    .into()
}

/// Resolve fit zoom without enlarging small originals.
fn fit(args: &[Value]) -> Value {
    let [
        Value::Number(width),
        Value::Number(height),
        Value::Number(frame_width),
        Value::Number(frame_height),
        Value::Number(actual),
        Value::Number(maximum),
    ] = args
    else {
        return 1_f64.into();
    };
    pancake_ui::fit_scale(
        *width,
        *height,
        *frame_width,
        *frame_height,
        *actual,
        *maximum,
    )
    .into()
}

/// Resolve arrow navigation against the actual source catalog.
fn step(args: &[Value]) -> Value {
    let [current, direction, count] = args else {
        return (-1_i32).into();
    };
    pancake_ui::source_step(
        i32::try_from(current.clone()).unwrap_or(-1),
        i32::try_from(direction.clone()).unwrap_or_default(),
        usize::try_from(count.clone()).unwrap_or_default(),
    )
    .and_then(|index| i32::try_from(index).ok())
    .unwrap_or(-1)
    .into()
}

/// Resolve the earliest thumbnail in the common live-follow window.
fn follow(args: &[Value]) -> Value {
    let [frame, visible] = args else {
        return 0_i32.into();
    };
    pancake_ui::follow_start(
        usize::try_from(frame.clone()).unwrap_or_default(),
        usize::try_from(visible.clone()).unwrap_or_default(),
    )
    .try_into()
    .map_or_else(|_| 0_i32.into(), |start: i32| start.into())
}
