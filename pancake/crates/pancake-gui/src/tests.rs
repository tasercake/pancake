//! Render the embedded workspace through Slint's pinned software renderer.

use std::cell::Cell;
use std::error::Error;
use std::fs;
use std::path::Path;
use std::rc::{Rc, Weak};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use num_traits::ToPrimitive as _;
use pancake::config::JobSettings;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{
    Key, Platform, PlatformError, PointerEventButton, WindowAdapter, WindowEvent,
};
use slint::{
    Color, ComponentHandle as _, Image, LogicalPosition, PhysicalSize, Rgb8Pixel, SharedPixelBuffer,
};
use slint_interpreter::{ComponentInstance, Value};

use super::preferences::{Accent, Preferences, Store, Theme};
use super::sponsor::Prompt;

mod filmstrip;

/// Count successful stacks across launches and preserve each prompt's opt-out independently.
/// # Errors
/// Returns a temporary profile or persistence failure.
#[test]
fn sponsor_prompt_persists_its_threshold_and_opt_out_by_id() -> Result<(), Box<dyn Error>> {
    let profile = tempfile::tempdir()?;
    let prompt = Prompt::active(profile.path())?;
    check_sponsor_completions(&prompt, &[false; 4])?;
    let reopened = Prompt::active(profile.path())?;
    check_sponsor_completions(&reopened, &[true, false, false, false, false, true])?;
    reopened.suppress()?;

    let updated_app = Prompt::active(profile.path())?;
    let other_prompt = Prompt::new(profile.path(), "independent-test-prompt");
    check_sponsor_completions(&updated_app, &[false; 5])?;
    check_sponsor_completions(&other_prompt, &[false, false, false, false, true])
}

/// Record completions and check exactly when each prompt would be due.
/// # Errors
/// Returns a persistence failure or an unexpected prompt decision.
fn check_sponsor_completions(prompt: &Prompt, expected: &[bool]) -> Result<(), Box<dyn Error>> {
    for &due in expected {
        let actual = prompt.completed()?;
        if actual != due {
            return Err(format!("Expected prompt due={due}, got {actual}.").into());
        }
    }
    Ok(())
}

/// Own access to system fonts for the lifetime of one offscreen GUI thread.
static OFFSCREEN_UI: Mutex<()> = Mutex::new(());

/// Run one offscreen workspace with its own Slint context.
///
/// Keep font discovery, use, and thread-local destruction inside the lock.
///
/// # Errors
/// Returns a thread setup, synchronization, or workspace test error.
fn run_offscreen_test(exercise: fn() -> Result<(), Box<dyn Error>>) -> Result<(), Box<dyn Error>> {
    let _ownership = OFFSCREEN_UI.lock()?;
    let owner = thread::Builder::new()
        .name("pancake-offscreen-ui".into())
        .spawn(move || exercise().map_err(|error| error.to_string()))?;
    owner
        .join()
        .map_err(|_| "The offscreen GUI test thread panicked.")??;
    Ok(())
}

/// An offscreen window using the same renderer as the software desktop backend.
struct Offscreen(Weak<MinimalSoftwareWindow>, Option<Rc<Cell<Duration>>>);

impl Platform for Offscreen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let adapter = self.0.upgrade().ok_or_else(|| {
            PlatformError::Other("The offscreen window is no longer available.".into())
        })?;
        Ok(adapter)
    }

    fn duration_since_start(&self) -> Duration {
        self.1.as_ref().map_or(Duration::ZERO, |time| time.get())
    }
}

/// The embedded workspace's preferred width.
const WIDTH: usize = 1_170;
/// The embedded workspace's preferred height.
const HEIGHT: usize = 730;
/// A color distinct from the source and the toolkit chrome.
const RESULT: Rgb8Pixel = Rgb8Pixel {
    r: 237,
    g: 19,
    b: 63,
};
/// A color distinct from the result and the toolkit chrome.
const SOURCE: Rgb8Pixel = Rgb8Pixel {
    r: 13,
    g: 229,
    b: 91,
};

/// The native stack entry point captures enabled slab settings and rejects invalid values.
/// # Errors
/// Returns an offscreen renderer or stack settings failure.
#[test]
fn stack_settings_capture_slabs_only_when_applicable() -> Result<(), Box<dyn Error>> {
    run_offscreen_test(exercise_slab_settings)
}

/// Read the real Slint settings with and without slabbing, including Exposure Fusion.
/// # Errors
/// Returns an invalid binding or a mismatch with the expected job settings.
fn exercise_slab_settings() -> Result<(), Box<dyn Error>> {
    let adapter = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Offscreen(Rc::downgrade(&adapter), None)))?;
    let workspace = super::create_workspace()?;
    let settings = || pancake_workspace::presentation::settings(&workspace, JobSettings::default());
    let slabs = || settings().map(|job| (job.slab_size, job.slab_overlap));
    let initial = settings()?;
    let engine = JobSettings::default();
    if initial.method != engine.method
        || initial.alignment != engine.alignment
        || initial.kernel_size != engine.kernel_size
        || initial.pyramid_levels != engine.pyramid_levels
        || initial.auto_crop != engine.auto_crop
    {
        return Err(
            "The compiled workspace opened with defaults that differ from the engine.".into(),
        );
    }
    if slabs()? != (0, 0) {
        return Err("The desktop must start with slabbing off.".into());
    }

    workspace.set_property("slab-enabled", true.into())?;
    workspace.set_property("slab-size", slint::SharedString::from("3").into())?;
    workspace.set_property("slab-overlap", slint::SharedString::from("1").into())?;
    if slabs()? != (3, 1) {
        return Err("The native job did not capture the configured slab size and overlap.".into());
    }
    for (size, overlap) in [("1", "0"), ("3", "3"), ("3", "-1")] {
        workspace.set_property("slab-size", slint::SharedString::from(size).into())?;
        workspace.set_property("slab-overlap", slint::SharedString::from(overlap).into())?;
        if settings().is_ok() {
            return Err(
                format!("The desktop accepted slab size {size} with overlap {overlap}.").into(),
            );
        }
    }

    let exposure = pancake_workspace::contract::load()?
        .methods
        .iter()
        .position(|choice| choice.id == "exposure_fusion")
        .ok_or("Exposure Fusion is missing from the workspace.")?;
    let focus = workspace.get_property("method-index")?;
    workspace.set_property("method-index", i32::try_from(exposure)?.into())?;
    if slabs()? != (0, 0) {
        return Err("Exposure Fusion must use the complete bracket.".into());
    }
    workspace.set_property("method-index", focus)?;
    workspace.set_property("slab-enabled", false.into())?;
    if slabs()? != (0, 0) {
        return Err("Turning off slabbing must ignore the previous slab fields.".into());
    }
    Ok(())
}

/// The real funding popup has an unchecked box and accepts keyboard dismissal.
/// # Errors
/// Returns offscreen renderer, binding, or preference failures.
#[test]
fn sponsor_dialog_honors_a_keyboard_opt_out() -> Result<(), Box<dyn Error>> {
    run_offscreen_test(exercise_sponsor_dialog)
}

/// Open the popup, toggle the opt-out by keyboard, and dismiss it with Escape.
/// # Errors
/// Returns offscreen renderer, input, binding, or preference failures.
fn exercise_sponsor_dialog() -> Result<(), Box<dyn Error>> {
    let adapter = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Offscreen(Rc::downgrade(&adapter), None)))?;
    adapter.set_size(PhysicalSize::new(
        u32::try_from(WIDTH)?,
        u32::try_from(HEIGHT)?,
    ));
    super::branding::register_fonts()?;
    let workspace = super::create_workspace()?;
    let profile = tempfile::tempdir()?;
    let prompt = Prompt::active(profile.path())?;
    let weak = workspace.as_weak();
    workspace.set_callback("dismiss-sponsor", move |_| {
        if let Some(workspace) = weak.upgrade() {
            let _dismissed = prompt.dismiss(&workspace);
        }
        Value::Void
    })?;
    workspace.show()?;
    workspace.set_property("sponsor-open", true.into())?;
    slint::platform::update_timers_and_animations();
    let _shown = render(&adapter)?;
    if !matches!(
        workspace.get_property("sponsor-opt-out")?,
        Value::Bool(false)
    ) {
        return Err("The opt-out must start unchecked.".into());
    }
    for key in [Key::Backtab, Key::Space, Key::Escape] {
        let _press = workspace
            .window()
            .dispatch_event_with_result(WindowEvent::KeyPressed { text: key.into() })?;
        let _release = workspace
            .window()
            .dispatch_event_with_result(WindowEvent::KeyReleased { text: key.into() })?;
    }
    if !matches!(workspace.get_property("sponsor-open")?, Value::Bool(false)) {
        return Err("Escape did not dismiss the funding popup.".into());
    }
    let reopened = Prompt::active(profile.path())?;
    check_sponsor_completions(&reopened, &[false; 5])?;
    workspace.hide()?;
    Ok(())
}

/// The view switcher is limited to results and calls the live mode action.
///
/// # Errors
///
/// Returns a workspace or input dispatch error.
#[test]
fn result_view_controls_follow_the_preview_selection() -> Result<(), Box<dyn Error>> {
    run_offscreen_test(exercise_result_views)
}

/// Show a result and activate Depth map with a pointer on the floating group.
///
/// # Errors
///
/// Returns a workspace, input, or visibility mismatch.
fn exercise_result_views() -> Result<(), Box<dyn Error>> {
    let adapter = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let clock = Rc::new(Cell::new(Duration::ZERO));
    slint::platform::set_platform(Box::new(Offscreen(
        Rc::downgrade(&adapter),
        Some(Rc::clone(&clock)),
    )))?;
    adapter.set_size(PhysicalSize::new(
        u32::try_from(WIDTH)?,
        u32::try_from(HEIGHT)?,
    ));
    super::branding::register_fonts()?;
    let workspace = super::create_workspace()?;
    let selected = Rc::new(Cell::new(false));
    let action = Rc::clone(&selected);
    workspace.set_callback("select-result-view", move |args| {
        action.set(
            args.first()
                .is_some_and(|value| i32::try_from(value.clone()) == Ok(1_i32)),
        );
        Value::Void
    })?;
    let frames = Rc::new(Cell::new(0_u32));
    let painted = Rc::clone(&frames);
    workspace.set_callback("render-wiggle", move |_| {
        painted.set(painted.get().saturating_add(1));
        Value::Void
    })?;
    workspace.show()?;
    let visible = || {
        workspace
            .get_property("result-controls-visible")
            .map(|value| value == Value::Bool(true))
    };
    if visible()? {
        return Err("Result modes appeared without a selected result.".into());
    }
    workspace.set_property("preview", solid(RESULT).into())?;
    workspace.set_property("preview-width", 320_i32.into())?;
    workspace.set_property("preview-height", 40_i32.into())?;
    workspace.set_property("selected-result", 0_i32.into())?;
    workspace.set_property("has-result-depth", true.into())?;
    let _shown = render(&adapter)?;
    let window = workspace.window();
    let point = LogicalPosition::new(781.0, 120.0);
    let _press = window.dispatch_event_with_result(WindowEvent::PointerPressed {
        position: point,
        button: PointerEventButton::Left,
    })?;
    let _release = window.dispatch_event_with_result(WindowEvent::PointerReleased {
        position: point,
        button: PointerEventButton::Left,
    })?;
    if !visible()? || !selected.get() {
        return Err(format!(
            "The floating Depth map control did not select its view (visible {}, clicked {}).",
            visible()?,
            selected.get()
        )
        .into());
    }
    workspace.set_property("result-view", 2_i32.into())?;
    slint::platform::update_timers_and_animations();
    let initial = frames.get();
    clock.set(Duration::from_millis(80));
    slint::platform::update_timers_and_animations();
    let animated = frames.get();
    if animated <= initial {
        return Err("Wiggle did not advance on the Slint animation clock.".into());
    }
    workspace.set_property("inspecting-source", true.into())?;
    clock.set(Duration::from_millis(160));
    slint::platform::update_timers_and_animations();
    if visible()? || frames.get() != animated {
        return Err("Result modes remained active during source inspection.".into());
    }
    workspace.hide()?;
    Ok(())
}

/// A small native raster with an easily identified color.
fn solid(color: Rgb8Pixel) -> Image {
    let mut buffer = SharedPixelBuffer::new(320, 40);
    buffer.make_mut_slice().fill(color);
    Image::from_rgb8(buffer)
}

/// Rasterize actual output pixels from the production component.
///
/// # Errors
///
/// Returns an error if the renderer did not draw the workspace.
fn render(window: &MinimalSoftwareWindow) -> Result<Vec<Rgb8Pixel>, &'static str> {
    let mut buffer = vec![Rgb8Pixel::default(); WIDTH * HEIGHT];
    let drawn = window.draw_if_needed(|renderer| {
        let _damage = renderer.render(&mut buffer, WIDTH);
    });
    drawn
        .then_some(buffer)
        .ok_or("The workspace did not redraw.")
}

/// Check one viewport pixel against its expected image color.
///
/// # Errors
///
/// Returns a coordinate or color mismatch with its viewport context.
fn check_pixel(
    pixels: &[Rgb8Pixel],
    x: usize,
    y: usize,
    expected: Rgb8Pixel,
    context: &str,
) -> Result<(), String> {
    let rows = pixels.as_chunks::<WIDTH>().0;
    let actual = rows
        .get(y)
        .and_then(|row| row.get(x))
        .copied()
        .ok_or("The pixel probe is outside the rendered window.")?;
    if actual != expected {
        return Err(format!(
            "{context} at ({x}, {y}): expected {expected:?}, got {actual:?}"
        ));
    }
    Ok(())
}

/// Inspect source shows two complete views and reports cropped canvas coordinates.
/// # Errors
/// Returns a rendering, input dispatch, or coordinate error.
#[test]
fn source_inspector_tracks_hover_in_the_left_image() -> Result<(), Box<dyn Error>> {
    run_offscreen_test(|| exercise_viewer(observe_source_inspection))
}

/// Move the pointer across the rendered result, the source pane, and the matte.
/// # Errors
/// Returns a workspace binding error or incorrect layout/hover behavior.
fn observe_source_inspection(
    workspace: &ComponentInstance,
    adapter: &MinimalSoftwareWindow,
) -> Result<(), Box<dyn Error>> {
    let outside = [-1_i32, -1_i32];
    let last = Rc::new(Cell::new(outside));
    let received = Rc::clone(&last);
    workspace.set_callback("inspect-pixel", move |args| {
        if let [x, y] = args
            && let (Ok(x), Ok(y)) = (i32::try_from(x.clone()), i32::try_from(y.clone()))
        {
            received.set([x, y]);
        }
        Value::Void
    })?;
    workspace.set_property("preview", solid(RESULT).into())?;
    workspace.set_property("preview-width", 192_i32.into())?;
    workspace.set_property("preview-height", 40_i32.into())?;
    workspace.set_property("preview-x", 20_i32.into())?;
    workspace.set_property("preview-y", 10_i32.into())?;
    workspace.set_property("base-width", 232_i32.into())?;
    workspace.set_property("base-height", 60_i32.into())?;
    workspace.set_property("selected-result", 0_i32.into())?;
    workspace.set_property("has-source-inspection", true.into())?;
    workspace.set_property("inspecting-source", true.into())?;
    workspace.set_property("inspect-frame", 1_i32.into())?;
    workspace.set_property(
        "inspect-preview",
        pancake_workspace::presentation::photo(solid(SOURCE), 192, 40, 1, false),
    )?;
    let pixels = render(adapter)?;
    let result = pixels
        .iter()
        .position(|&pixel| pixel == RESULT)
        .ok_or("Left image is missing.")?;
    let source = pixels
        .iter()
        .position(|&pixel| pixel == SOURCE)
        .ok_or("Right image is missing.")?;
    let result_left = result % WIDTH;
    let source_left = source % WIDTH;
    if result_left.saturating_add(192) > source_left {
        return Err(
            format!("Stack and source begin at x = {result_left} and {source_left}.").into(),
        );
    }
    let move_to = |x: usize, y: usize| -> Result<(), Box<dyn Error>> {
        let position = LogicalPosition::new(
            f32::from(u16::try_from(x)?) + 0.25,
            f32::from(u16::try_from(y)?) + 0.5,
        );
        let _moved = workspace
            .window()
            .dispatch_event_with_result(WindowEvent::PointerMoved { position })?;
        slint::platform::update_timers_and_animations();
        Ok(())
    };
    move_to(
        result_left.saturating_add(41),
        (result / WIDTH).saturating_add(9),
    )?;
    if last.get() != [61_i32, 19_i32] {
        return Err(format!("Hover missed the crop offset: {:?}.", last.get()).into());
    }
    move_to(
        source_left.saturating_add(25),
        (source / WIDTH).saturating_add(9),
    )?;
    if last.get() != outside {
        return Err("Hovering the source pane still inspected the stack.".into());
    }
    workspace.set_property("inspect-frame", 2_i32.into())?;
    workspace.window().request_redraw();
    if !render(adapter)?.contains(&SOURCE) {
        return Err(
            "A pending contributor replaced the confirmed source with a blank pane.".into(),
        );
    }
    Ok(())
}

/// The fitted stack fills its pane, and both views pan together at 1:1.
/// # Errors
/// Returns a rendering error or an incorrect pan or hit test.
#[test]
fn source_inspector_fits_and_pans_a_large_stack() -> Result<(), Box<dyn Error>> {
    run_offscreen_test(|| exercise_viewer(observe_large_stack_inspection))
}

/// Probe the full width of a larger-than-viewport result and drag across it.
/// # Errors
/// Returns a workspace, renderer, or pointer dispatch error.
fn observe_large_stack_inspection(
    workspace: &ComponentInstance,
    adapter: &MinimalSoftwareWindow,
) -> Result<(), Box<dyn Error>> {
    let last = Rc::new(Cell::new([-1_i32, -1_i32]));
    let received = Rc::clone(&last);
    workspace.set_callback("inspect-pixel", move |args| {
        if let [x, y] = args
            && let (Ok(x), Ok(y)) = (i32::try_from(x.clone()), i32::try_from(y.clone()))
        {
            received.set([x, y]);
        }
        Value::Void
    })?;
    workspace.set_property(
        "preview",
        landmark_image([480, 320], RESULT, STACK_LANDMARK)?.into(),
    )?;
    workspace.set_property("preview-width", 960_i32.into())?;
    workspace.set_property("preview-height", 640_i32.into())?;
    workspace.set_property("selected-result", 0_i32.into())?;
    workspace.set_property("has-source-inspection", true.into())?;
    workspace.set_property("inspecting-source", true.into())?;
    set_inspection_transform(workspace, 0, [24.0, -16.0])?;
    pancake_workspace::presentation::show_inspect_preview(
        workspace,
        pancake_workspace::presentation::photo(
            landmark_image([504, 304], Rgb8Pixel::new(42, 42, 42), SOURCE)?,
            960,
            640,
            0,
            false,
        ),
    )?;
    slint::platform::update_timers_and_animations();
    let pixels = render(adapter)?;
    let [width, _] = crate::preview::viewport(workspace)?;
    let row = pixels
        .as_chunks::<WIDTH>()
        .0
        .get(HEIGHT / 2)
        .ok_or("Missing stack row.")?;
    let start = row.iter().position(|&pixel| pixel == RESULT);
    let end = row.iter().rposition(|&pixel| pixel == RESULT);
    let last_column = usize::try_from(width)?.saturating_sub(2);
    if start.is_none_or(|start| start > 1) || end.is_none_or(|end| end < last_column) {
        return Err(format!(
            "The fitted stack missed the edges of its {width}px pane: {start:?} to {end:?}."
        )
        .into());
    }
    observe_shared_pan(workspace, adapter, &last, usize::try_from(width)?)
}

/// Probe aligned markers at 1:1 and pan with a new contributor still pending.
/// # Errors
/// Returns an input dispatch or incorrect camera mapping.
fn observe_shared_pan(
    workspace: &ComponentInstance,
    adapter: &MinimalSoftwareWindow,
    last: &Cell<[i32; 2]>,
    pane_width: usize,
) -> Result<(), Box<dyn Error>> {
    let window = workspace.window();
    let anchor = LogicalPosition::new(110.25, 300.25);
    let destination = LogicalPosition::new(142.25, 320.25);
    let button = PointerEventButton::Left;
    for event in [
        WindowEvent::PointerPressed {
            position: anchor,
            button,
        },
        WindowEvent::PointerReleased {
            position: anchor,
            button,
        },
        WindowEvent::KeyPressed { text: "1".into() },
        WindowEvent::KeyReleased { text: "1".into() },
        WindowEvent::PointerMoved { position: anchor },
    ] {
        let _dispatched = window.dispatch_event_with_result(event)?;
    }
    slint::platform::update_timers_and_animations();
    let [before_x, before_y] = last.get();
    let zoomed = render(adapter)?;
    let [stack_x, stack_y] = observe_landmark(&zoomed, STACK_LANDMARK)?;
    let [source_x, source_y] = observe_landmark(&zoomed, SOURCE)?;
    if source_y.abs_diff(stack_y) > 1
        || source_x
            .abs_diff(stack_x)
            .abs_diff(pane_width.saturating_add(1))
            > 1
    {
        return Err("The magnified source and the stack did not align at the marker.".into());
    }
    set_inspection_transform(workspace, 1, [-20.0, 20.0])?;
    for event in [
        WindowEvent::PointerPressed {
            position: anchor,
            button,
        },
        WindowEvent::PointerMoved {
            position: destination,
        },
        WindowEvent::PointerReleased {
            position: destination,
            button,
        },
        WindowEvent::PointerMoved { position: anchor },
    ] {
        let _dispatched = window.dispatch_event_with_result(event)?;
    }
    slint::platform::update_timers_and_animations();
    let [after_x, after_y] = last.get();
    if after_x.is_negative()
        || after_x != before_x.saturating_sub(32)
        || after_y != before_y.saturating_sub(20)
    {
        return Err(format!("Pan did not move the stack under the same pointer: {before_x},{before_y} to {after_x},{after_y}.").into());
    }
    let expected = [source_x.saturating_add(32), source_y.saturating_add(20)];
    if observe_landmark(&render(adapter)?, SOURCE)? != expected {
        return Err("Waiting for a new contributor displaced the panned source.".into());
    }
    pancake_workspace::presentation::show_inspect_preview(
        workspace,
        pancake_workspace::presentation::photo(
            landmark_image([460, 340], Rgb8Pixel::new(42, 42, 42), SOURCE)?,
            960,
            640,
            1,
            false,
        ),
    )?;
    if observe_landmark(&render(adapter)?, SOURCE)? != expected {
        return Err("The next contributor did not inherit the same camera position.".into());
    }
    Ok(())
}

/// Color of the stack's matching landmark in the software renderer.
const STACK_LANDMARK: Rgb8Pixel = Rgb8Pixel {
    r: 38,
    g: 123,
    b: 214,
};

/// Request a translated original through the shared inspection presenter.
/// # Errors
/// Returns a workspace binding or transform error.
fn set_inspection_transform(
    workspace: &ComponentInstance,
    frame: usize,
    [dx, dy]: [f32; 2],
) -> Result<(), Box<dyn Error>> {
    let transform = pancake::registration::Affine::from_matrix([[1.0, 0.0, dx], [0.0, 1.0, dy]])?;
    let _changed = pancake_workspace::presentation::inspect_sample(
        workspace,
        "original.png",
        pancake::job::SourcePixel {
            frame,
            position: [0.0, 0.0],
            weight: 0.5,
        },
        transform,
    )?;
    Ok(())
}

/// Place a 16 by 16 mark in the stack or in a translated original.
/// # Errors
/// Returns an out-of-bounds mark.
fn landmark_image(
    [x, y]: [usize; 2],
    background: Rgb8Pixel,
    landmark: Rgb8Pixel,
) -> Result<Image, Box<dyn Error>> {
    let mut raster = SharedPixelBuffer::new(960, 640);
    let pixels = raster.make_mut_slice();
    pixels.fill(background);
    let (rows, _) = pixels.as_chunks_mut::<960>();
    for row in rows.iter_mut().skip(y).take(16) {
        row.get_mut(x..x.saturating_add(16))
            .ok_or("The source mark is outside the raster.")?
            .fill(landmark);
    }
    Ok(Image::from_rgb8(raster))
}

/// Find the fully magnified landmark in the actual desktop framebuffer.
/// # Errors
/// Returns a missing or incorrectly scaled landmark.
fn observe_landmark(
    pixels: &[Rgb8Pixel],
    landmark: Rgb8Pixel,
) -> Result<[usize; 2], Box<dyn Error>> {
    let area = pixels.iter().filter(|&&pixel| pixel == landmark).count();
    if area != 256 {
        return Err(format!("Expected a 16 by 16 landmark at 1:1, got {area} pixels.").into());
    }
    let start = pixels
        .iter()
        .position(|&pixel| pixel == landmark)
        .ok_or("The landmark is missing.")?;
    Ok([start % WIDTH, start / WIDTH])
}

/// The stack inspector reserves space beside the viewer after a toolbar click.
/// # Errors
/// Returns a window, input, or inspector layout regression.
#[test]
fn toolbar_click_keeps_the_stack_inspector_visible() -> Result<(), Box<dyn Error>> {
    run_offscreen_test(|| {
        exercise_viewer(|workspace, adapter| {
            workspace.set_property("device-index", 1_i32.into())?;
            if pancake_workspace::presentation::settings(workspace, JobSettings::default())?.method
                != pancake::config::Method::Parfait
            {
                return Err("The stacking inspector did not select Parfait.".into());
            }
            let _shown = render(adapter)?;
            let before = super::preview::viewport(workspace)?;
            let [width, _] = before;
            if width == 0 || width >= u32::try_from(WIDTH)? {
                return Err("The stack inspector did not reserve space beside the viewer.".into());
            }

            // Click where the Stack toggle used to sit next to Open files.
            let position = LogicalPosition::new(274.0, 22.0);
            let window = workspace.window();
            let _press = window.dispatch_event_with_result(WindowEvent::PointerPressed {
                position,
                button: PointerEventButton::Left,
            })?;
            let _release = window.dispatch_event_with_result(WindowEvent::PointerReleased {
                position,
                button: PointerEventButton::Left,
            })?;
            slint::platform::update_timers_and_animations();
            if super::preview::viewport(workspace)? != before {
                return Err(
                    "A toolbar click changed the space reserved for the stack inspector.".into(),
                );
            }
            Ok(())
        })
    })
}

/// The desktop File popup dismisses without moving the workspace, and Enter chooses New.
/// # Errors
/// Returns a window, input dispatch, command or layout regression.
#[test]
fn file_menu_dismisses_and_dispatches_new() -> Result<(), Box<dyn Error>> {
    run_offscreen_test(|| {
        exercise_viewer(|workspace, adapter| {
            let new_requests = Rc::new(Cell::new(0_u8));
            let observed = Rc::clone(&new_requests);
            workspace.set_callback("project-command", move |args| {
                if args.first() == Some(&Value::String("new".into())) {
                    observed.set(observed.get().saturating_add(1));
                }
                Value::Void
            })?;
            let initial = render(adapter)?;
            let sample = 100 * WIDTH + 230;
            let before = super::preview::viewport(workspace)?;
            let file = LogicalPosition::new(30.0, 22.0);
            let outside = LogicalPosition::new(560.0, 250.0);
            let window = workspace.window();
            for (position, opened) in [
                (file, true),
                (file, false),
                (file, true),
                (outside, false),
                (file, true),
            ] {
                let button = PointerEventButton::Left;
                let _move =
                    window.dispatch_event_with_result(WindowEvent::PointerMoved { position })?;
                let _press = window
                    .dispatch_event_with_result(WindowEvent::PointerPressed { position, button })?;
                let _release = window.dispatch_event_with_result(WindowEvent::PointerReleased {
                    position,
                    button,
                })?;
                slint::platform::update_timers_and_animations();
                window.request_redraw();
                let drawn = render(adapter)?;
                let overlay = drawn.get(sample) != initial.get(sample);
                let after = super::preview::viewport(workspace)?;
                if overlay != opened || after != before {
                    return Err(format!(
                        "Expected File menu open={opened} after {position:?}, with viewer {before:?}. Got menu overlay={overlay} and viewer {after:?}."
                    ).into());
                }
            }
            for key in [Key::Escape, Key::Return, Key::Return] {
                let _press = window
                    .dispatch_event_with_result(WindowEvent::KeyPressed { text: key.into() })?;
                let _release = window
                    .dispatch_event_with_result(WindowEvent::KeyReleased { text: key.into() })?;
            }
            if new_requests.get() != 1 {
                return Err("Escape did not return to File or Enter did not choose New.".into());
            }
            Ok(())
        })
    })
}

/// Closing a background project keeps the active tab and its recipe selected.
/// # Errors
/// Returns a native workspace, persistence, or tab routing error.
#[test]
fn closing_background_project_preserves_active_tab() -> Result<(), Box<dyn Error>> {
    run_offscreen_test(|| {
        exercise_viewer(|workspace, _| {
            use pancake::project::{Batch, read_document};

            let profile = tempfile::tempdir()?;
            let state = profile.path().join("stack-session.json");
            super::session::configure(
                workspace,
                &[],
                profile.path(),
                pancake::job::Options::default(),
                false,
            )?;
            let original = Batch::decode(&read_document(&state)?)?
                .active()
                .ok_or("Missing initial project.")?;
            let _new_tab = workspace.invoke(
                "project-command",
                &[slint::SharedString::from("new").into(), 0_i32.into()],
            )?;
            let active = Batch::decode(&read_document(&state)?)?
                .active()
                .filter(|&id| id != original)
                .ok_or("The new project was not selected.")?;
            let _closed = workspace.invoke(
                "project-command",
                &[
                    slint::SharedString::from("close").into(),
                    i32::try_from(original)?.into(),
                ],
            )?;
            let after = Batch::decode(&read_document(&state)?)?;
            if after.active() != Some(active) || after.tabs().len() != 1 {
                return Err("Closing the background tab also changed the active project.".into());
            }
            Ok(())
        })
    })
}

/// The primary W chords close the selected tab and request window closure separately.
/// # Errors
/// Returns a shortcut, project persistence, or window routing regression.
#[test]
fn close_shortcuts_target_the_active_tab_and_the_window() -> Result<(), Box<dyn Error>> {
    run_offscreen_test(|| {
        exercise_viewer(|workspace, _| {
            use pancake::project::{Batch, read_document};
            use pancake_workspace::shortcuts::{Modifiers, pressed};

            let profile = tempfile::tempdir()?;
            let state = profile.path().join("stack-session.json");
            super::session::configure(
                workspace,
                &[],
                profile.path(),
                pancake::job::Options::default(),
                false,
            )?;
            let original = Batch::decode(&read_document(&state)?)?
                .active()
                .ok_or("Missing initial project.")?;
            let _new_tab = workspace.invoke(
                "project-command",
                &[slint::SharedString::from("new").into(), 0_i32.into()],
            )?;
            let window_closes = Rc::new(Cell::new(false));
            let observed = Rc::clone(&window_closes);
            workspace.set_callback("close-request", move |_| {
                observed.set(true);
                Value::Void
            })?;
            let primary = if cfg!(target_os = "macos") {
                Modifiers::META
            } else {
                Modifiers::CONTROL
            };
            if !pressed(workspace, "w", primary, false, Some(true))
                || !pressed(workspace, "w", primary, true, None)
            {
                return Err(
                    "The project close shortcut did not consume the press and repeat.".into(),
                );
            }
            let after = Batch::decode(&read_document(&state)?)?;
            if window_closes.get() || after.active() != Some(original) || after.tabs().len() != 1 {
                return Err("The project close shortcut did not close only the active tab.".into());
            }
            if !pressed(workspace, "W", primary | Modifiers::SHIFT, false, None)
                || !window_closes.get()
                || Batch::decode(&read_document(&state)?)?.active() != Some(original)
            {
                return Err(
                    "The window close shortcut changed the active tab or missed the window.".into(),
                );
            }
            Ok(())
        })
    })
}

/// Observe the real fit command without letting button decoration schedule more frames.
/// # Errors
/// Returns a window, input, or rendered-image regression.
#[test]
fn viewer_fit_updates_without_decorative_animation() -> Result<(), Box<dyn Error>> {
    run_offscreen_test(|| exercise_viewer(observe_fit_command))
}

/// Observe zoom limits and scroll sensitivity on the displayed photograph.
/// # Errors
/// Returns a window, input, or rendered-image regression.
#[test]
fn viewer_zoom_is_bounded_and_scroll_is_slowed() -> Result<(), Box<dyn Error>> {
    run_offscreen_test(|| exercise_viewer(observe_zoom_limits))
}

/// Wheel zoom keeps the photograph's top-left corner under the pointer.
/// # Errors
/// Returns a window, input, or rendered-image regression.
#[test]
fn viewer_scroll_anchors_both_axes_at_the_cursor() -> Result<(), Box<dyn Error>> {
    run_offscreen_test(|| {
        exercise_viewer(|workspace, adapter| {
            let mut square = SharedPixelBuffer::new(240, 240);
            square.make_mut_slice().fill(RESULT);
            workspace.set_property("preview", Image::from_rgb8(square).into())?;
            workspace.set_property("preview-width", 240_i32.into())?;
            workspace.set_property("preview-height", 240_i32.into())?;
            let bounds = || -> Result<(usize, usize, usize), Box<dyn Error>> {
                let pixels = render(adapter)?;
                let index = pixels
                    .iter()
                    .position(|&pixel| pixel == RESULT)
                    .ok_or("Missing photograph.")?;
                Ok((index % WIDTH, index / WIDTH, photo_width(&pixels)?))
            };
            let (x, y, mut width) = bounds()?;
            let position = LogicalPosition::new(
                x.to_f32().ok_or("Invalid cursor column.")?,
                y.to_f32().ok_or("Invalid cursor row.")?,
            );
            let window = workspace.window();
            let _moved =
                window.dispatch_event_with_result(WindowEvent::PointerMoved { position })?;
            for delta_y in [1.0, 1.0, -1.0] {
                let _scrolled =
                    window.dispatch_event_with_result(WindowEvent::PointerScrolled {
                        position,
                        delta_x: 0.0,
                        delta_y,
                    })?;
                let (left, top, new_width) = bounds()?;
                if (delta_y > 0.0 && new_width <= width) || (delta_y < 0.0 && new_width >= width) {
                    return Err(
                        format!("Unexpected zoom from {width} to {new_width} pixels.").into(),
                    );
                }
                width = new_width;
                if left.abs_diff(x) > 1 || top.abs_diff(y) > 1 {
                    return Err(format!("Wheel zoom moved ({x}, {y}) to ({left}, {top}).").into());
                }
            }
            Ok(())
        })
    })
}

/// Fit preserves a small original's native physical pixel count on a 2× display.
/// # Errors
/// Returns a window, scaling, or rendered-image regression.
#[test]
fn viewer_fit_preserves_native_pixels_on_high_dpi() -> Result<(), Box<dyn Error>> {
    run_offscreen_test(|| {
        exercise_viewer(|workspace, adapter| {
            workspace.set_property("preview", solid(RESULT).into())?;
            workspace.set_property("preview-width", 320_i32.into())?;
            workspace.set_property("preview-height", 40_i32.into())?;
            let _scaled =
                workspace
                    .window()
                    .dispatch_event_with_result(WindowEvent::ScaleFactorChanged {
                        scale_factor: 2.0,
                    })?;
            adapter.set_size(PhysicalSize::new(
                u32::try_from(WIDTH)?,
                u32::try_from(HEIGHT)?,
            ));
            let pixels = render(adapter)?;
            let actual = pixels
                .as_chunks::<WIDTH>()
                .0
                .iter()
                .map(|row| row.iter().filter(|&&pixel| pixel == RESULT).count())
                .max();
            if actual != Some(320) {
                return Err(
                    format!("Fit should render 320 physical pixels, got {actual:?}.").into(),
                );
            }
            Ok(())
        })
    })
}

/// Run a viewer exercise and verify that its workspace is released.
/// # Errors
/// Returns a window, input, or rendered-image regression.
fn exercise_viewer(
    observe: impl FnOnce(&ComponentInstance, &MinimalSoftwareWindow) -> Result<(), Box<dyn Error>>,
) -> Result<(), Box<dyn Error>> {
    let adapter = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let platform_window = Rc::downgrade(&adapter);
    slint::platform::set_platform(Box::new(Offscreen(platform_window.clone(), None)))?;
    adapter.set_size(PhysicalSize::new(
        u32::try_from(WIDTH)?,
        u32::try_from(HEIGHT)?,
    ));
    super::branding::register_fonts()?;
    let workspace = super::create_workspace()?;
    workspace.set_property("native-menu-bar", false.into())?;
    let mut portrait = SharedPixelBuffer::new(40, 640);
    portrait.make_mut_slice().fill(RESULT);
    workspace.set_property("preview", Image::from_rgb8(portrait).into())?;
    workspace.set_property("preview-width", 40_i32.into())?;
    workspace.set_property("preview-height", 640_i32.into())?;
    let component = workspace.as_weak();
    let observed = workspace
        .show()
        .map_err(Box::<dyn Error>::from)
        .and_then(|()| observe(&workspace, &adapter));
    let hidden = workspace.hide().map_err(Box::<dyn Error>::from);
    drop(workspace);
    drop(adapter);
    observed.and(hidden)?;
    if component.upgrade().is_some() || platform_window.upgrade().is_some() {
        return Err("The finished viewer exercise retained its offscreen workspace.".into());
    }
    Ok(())
}

/// Recover the toolbar position from the photograph's actual rendered bounds.
/// # Errors
/// Returns rendered geometry, input dispatch, or view behavior errors.
fn observe_fit_command(
    workspace: &ComponentInstance,
    adapter: &MinimalSoftwareWindow,
) -> Result<(), Box<dyn Error>> {
    let original = render(adapter)?;
    let rows = original.as_chunks::<WIDTH>().0;
    let bottom = rows
        .iter()
        .rposition(|row| row.contains(&RESULT))
        .ok_or("The fit image did not reach its canvas edge.")?;
    let y = bottom / 2;
    let middle = rows.get(y).ok_or("Missing image row.")?;
    let canvas = Rgb8Pixel::new(25, 25, 25);
    let left = middle
        .iter()
        .position(|&pixel| pixel == canvas)
        .ok_or("Missing canvas background.")?;
    let position = |x: usize, y: usize| -> Result<LogicalPosition, &'static str> {
        let (x, y) = x
            .to_f32()
            .zip(y.to_f32())
            .ok_or("Invalid pointer position.")?;
        Ok(LogicalPosition::new(x, y))
    };
    let window = workspace.window();
    let _scrolled = window.dispatch_event_with_result(WindowEvent::PointerScrolled {
        position: position(left.saturating_add(32), y)?,
        delta_x: 0.0,
        delta_y: 1.0,
    })?;
    let zoomed = render(adapter).map_err(|error| format!("After viewer scroll: {error}"))?;
    let photo_pixels =
        |picture: &[Rgb8Pixel]| picture.iter().filter(|&&pixel| pixel == RESULT).count();
    if photo_pixels(&zoomed) <= photo_pixels(&original) {
        return Err("Scrolling did not change the real displayed photograph.".into());
    }

    // Fit is the first outlined control in the right-hand toolbar group.
    let toolbar_y = 22;
    let field_edge = Rgb8Pixel::new(127, 127, 127);
    let toolbar = rows.get(toolbar_y).ok_or("Missing workspace toolbar.")?;
    let first_field = toolbar
        .iter()
        .enumerate()
        .skip(WIDTH / 2)
        .find(|&(_, &pixel)| pixel == field_edge)
        .map(|(index, _)| index)
        .ok_or("Missing the toolbar's first viewer control.")?;
    let fit = position(first_field.saturating_add(14), toolbar_y)?;
    let _hover = window.dispatch_event_with_result(WindowEvent::PointerMoved { position: fit })?;
    let _hovered = render(adapter).map_err(|error| format!("After Fit hover: {error}"))?;
    if window.has_active_animations() {
        return Err("Hovering on Fit scheduled a decorative animation.".into());
    }
    let _press = window.dispatch_event_with_result(WindowEvent::PointerPressed {
        position: fit,
        button: PointerEventButton::Left,
    })?;
    let _release = window.dispatch_event_with_result(WindowEvent::PointerReleased {
        position: fit,
        button: PointerEventButton::Left,
    })?;
    let fitted = render(adapter).map_err(|error| format!("After Fit click: {error}"))?;
    if photo_pixels(&fitted) != photo_pixels(&original) || window.has_active_animations() {
        return Err(
            "A Fit click must restore the photograph with no trailing skin animation.".into(),
        );
    }

    // Fit returns focus to the canvas. Reverse tab order reaches its zoom toolbar.
    for key in [
        Key::Backtab,
        Key::Backtab,
        Key::Backtab,
        Key::Backtab,
        Key::Backtab,
        Key::Return,
    ] {
        let _pressed =
            window.dispatch_event_with_result(WindowEvent::KeyPressed { text: key.into() })?;
        let _released =
            window.dispatch_event_with_result(WindowEvent::KeyReleased { text: key.into() })?;
    }
    let actual =
        render(adapter).map_err(|error| format!("After toolbar keyboard access: {error}"))?;
    if photo_width(&actual)? != 40 || window.has_active_animations() {
        return Err(
            "Keyboard activation must show the photograph at 1:1 without animation.".into(),
        );
    }
    Ok(())
}

/// Count photograph pixels across the middle row of the viewer fixture.
/// # Errors
/// Returns an error if the image probe row is missing.
fn photo_width(pixels: &[Rgb8Pixel]) -> Result<usize, &'static str> {
    pixels
        .as_chunks::<WIDTH>()
        .0
        .get(HEIGHT / 2)
        .map(|row| row.iter().filter(|&&pixel| pixel == RESULT).count())
        .ok_or("Missing the viewer's image probe row.")
}

/// Exercise scroll and keyboard zoom through both limits.
/// # Errors
/// Returns an input or rendered-image error.
fn observe_zoom_limits(
    workspace: &ComponentInstance,
    adapter: &MinimalSoftwareWindow,
) -> Result<(), Box<dyn Error>> {
    let fit = photo_width(&render(adapter)?)?;
    let window = workspace.window();
    let scroll = |delta_y| {
        window.dispatch_event_with_result(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(100.0, 300.0),
            delta_x: 0.0,
            delta_y,
        })
    };
    let press = |text: &str| -> Result<(), PlatformError> {
        let _pressed =
            window.dispatch_event_with_result(WindowEvent::KeyPressed { text: text.into() })?;
        let _released =
            window.dispatch_event_with_result(WindowEvent::KeyReleased { text: text.into() })?;
        Ok(())
    };
    let _scrolled = scroll(1.0)?;
    let zoomed = photo_width(&render(adapter)?)?;
    if !(fit.saturating_mul(102)..=fit.saturating_mul(107)).contains(&zoomed.saturating_mul(100)) {
        return Err(format!(
            "One scroll event must grow the image by about 4%, got {fit} to {zoomed} pixels."
        )
        .into());
    }
    for _ in 0..3_u8 {
        let _scrolled = scroll(-1.0)?;
    }
    if photo_width(&render(adapter)?)? != fit {
        return Err("Scrolling out must stop at fit-to-viewer.".into());
    }

    for _ in 0..16_u8 {
        press("+")?;
    }
    if photo_width(&render(adapter)?)? != 160 {
        return Err("Zooming in must stop at 400% of the 40 pixel image width.".into());
    }
    for _ in 0..16_u8 {
        press("-")?;
    }
    if photo_width(&render(adapter)?)? != fit {
        return Err("Keyboard zoom-out must stop at fit-to-viewer.".into());
    }

    let mut small = SharedPixelBuffer::new(40, 80);
    small.make_mut_slice().fill(RESULT);
    workspace.set_property("preview", Image::from_rgb8(small).into())?;
    workspace.set_property("preview-height", 80_i32.into())?;
    if photo_width(&render(adapter)?)? != 40 {
        return Err("Fit-to-viewer must keep small photos at native size.".into());
    }
    Ok(())
}

/// Read the actual status displayed by the application's preference controls.
///
/// # Errors
/// Returns the binding error if the workspace has no string status.
fn preference_error(workspace: &ComponentInstance) -> Result<slint::SharedString, Box<dyn Error>> {
    let Value::String(message) = workspace.get_property("error-message")? else {
        return Err("The workspace preference status was not a string.".into());
    };
    Ok(message)
}

/// Report invalid profile data and allow the same window to save after repair.
///
/// # Errors
/// Returns a fixture, binding, persistence, or observed state error.
#[test]
fn preference_callback_reports_storage_errors_and_recovers() -> Result<(), Box<dyn Error>> {
    run_offscreen_test(exercise_preference_recovery)
}

/// Exercise profile recovery through the actual dialog callbacks.
/// # Errors
/// Returns a fixture, binding, persistence, or observed state error.
fn exercise_preference_recovery() -> Result<(), Box<dyn Error>> {
    let sandbox = tempfile::tempdir()?;
    let profile = sandbox.path().to_path_buf();
    let destination = profile.join("preferences.json");
    let malformed = b"{broken";
    fs::write(&destination, malformed)?;

    let adapter = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let platform_window = Rc::downgrade(&adapter);
    slint::platform::set_platform(Box::new(Offscreen(platform_window.clone(), None)))?;
    super::branding::register_fonts()?;
    let workspace = super::create_workspace()?;
    super::configure_preferences(&workspace, Store::new(profile.clone()))?;
    if !preference_error(&workspace)?.starts_with("Could not read preferences:")
        || workspace.get_property("theme-index")? != Value::from(1_i32)
        || workspace.get_property("device-index")? != Value::from(0_i32)
        || fs::read(&destination)? != malformed
    {
        return Err("An invalid profile must keep its bytes and display default choices.".into());
    }

    fs::remove_file(&destination)?;
    fs::create_dir(&destination)?;
    let protected = destination.join("other data");
    fs::write(&protected, b"preserved")?;
    let choices = [Value::String("Dark".into()), Value::String("CPU".into())];
    let _failed_save = workspace.invoke("save-preferences", &choices)?;
    if !preference_error(&workspace)?.starts_with("Could not save preferences:")
        || fs::read(&protected)? != b"preserved"
    {
        return Err("The failed save must report its error and preserve existing data.".into());
    }

    fs::remove_file(protected)?;
    fs::remove_dir(destination)?;
    let _saved = workspace.invoke("save-preferences", &choices)?;
    if !preference_error(&workspace)?.is_empty()
        || Store::new(profile.clone()).read()? != Preferences::from_choices("Dark", "CPU")?
    {
        return Err(
            "A successful retry must save the choices and clear the previous error.".into(),
        );
    }

    observe_accent_preferences(&workspace, &Store::new(profile))?;

    let component = workspace.as_weak();
    drop(workspace);
    drop(adapter);
    if component.upgrade().is_some() || platform_window.upgrade().is_some() {
        return Err(
            "The repaired profile window retained its callback or platform adapter.".into(),
        );
    }
    Ok(())
}

/// The real preference callbacks keep an accent across theme changes.
/// # Errors
/// Returns a persistence, color or status binding error.
fn observe_accent_preferences(
    workspace: &ComponentInstance,
    store: &Store,
) -> Result<(), Box<dyn Error>> {
    let white = Value::from(Color::from_rgb_u8(255, 255, 255));
    if workspace.get_property("accent-surface")? != white {
        return Err("The initial graphite workspace must use a white accent.".into());
    }
    let _invalid = workspace.invoke("save-accent", &[Value::String("#bad".into())])?;
    if !preference_error(workspace)?.ends_with("Enter an accent as #RRGGBB.")
        || store.read()?.accent != Accent::default()
        || workspace.get_property("accent-surface")? != white
    {
        return Err("A mistyped accent must preserve the applied and persisted colors.".into());
    }

    let accent = Accent::parse("#061329")?;
    let _accepted = workspace.invoke("save-accent", &[Value::String(accent.hex().into())])?;
    if store.read()?.accent != accent || !preference_error(workspace)?.is_empty() {
        return Err("The committed accent must survive a preference read.".into());
    }
    let dark = workspace.get_property("accent-surface")?;
    let _changed_theme = workspace.invoke(
        "save-preferences",
        &[Value::String("Light".into()), Value::String("CPU".into())],
    )?;
    let ([red, green, blue], _) = accent.presentation(Theme::Light)?;
    let light = workspace.get_property("accent-surface")?;
    if light == dark
        || light != Value::from(Color::from_rgb_u8(red, green, blue))
        || store.read()?.accent != accent
    {
        return Err(
            "Theme changes must resolve contrast without replacing the requested accent.".into(),
        );
    }
    Ok(())
}

/// The installed plug-in owns its scripts and points to a standalone executable.
/// # Errors
/// Returns filesystem errors or a mismatch in the installed payload.
#[test]
fn lightroom_install_can_repair_an_installed_copy() -> Result<(), Box<dyn Error>> {
    let sandbox = tempfile::tempdir()?;
    let executable = sandbox.path().join("Pancake's build");
    fs::write(&executable, b"executable")?;
    let modules = sandbox.path().join("Adobe/Lightroom/Modules");
    let plugin = modules.join("Pancake.lrplugin");
    let install = super::lightroom::Installation::new(&executable, &modules)?;
    if install.is_current() {
        return Err("The plug-in should be absent before installation".into());
    }
    install.write()?;
    if !install.is_current() || plugin.join("Info.lua").symlink_metadata()?.is_symlink() {
        return Err("Lightroom needs a real copy of the complete plug-in".into());
    }
    let connection = fs::read_to_string(plugin.join("Connection.txt"))?;
    if Path::new(&connection) != executable.canonicalize()? {
        return Err("The plug-in must point to the standalone executable".into());
    }
    let presets = plugin.join("presets");
    let edited = presets.join("Pancake (With Lightroom Edits).lrtemplate");
    if !presets.join("Pancake (Originals).lrtemplate").is_file() || !edited.is_file() {
        return Err("Lightroom needs both installed export presets".into());
    }
    fs::remove_file(&edited)?;
    if install.is_current() {
        return Err("A missing preset requires repair".into());
    }
    install.write()?;
    if !install.is_current() || !edited.is_file() {
        return Err("Reinstall must restore the missing preset".into());
    }
    Ok(())
}

/// The shared retouch viewer keeps its brush outline fixed and emits an image-space gesture.
///
/// # Errors
/// Returns an offscreen setup error or a pointer dispatch regression.
#[test]
fn retouch_pointer_dispatches_stroke_without_panning() -> Result<(), Box<dyn Error>> {
    run_offscreen_test(|| exercise_viewer(observe_retouch_stroke))
}

/// Exercise Slint's brush outline, zoom, and pointer dispatch.
///
/// # Errors
/// Returns a viewer binding or pointer dispatch regression.
fn observe_retouch_stroke(
    workspace: &ComponentInstance,
    adapter: &MinimalSoftwareWindow,
) -> Result<(), Box<dyn Error>> {
    let events = Rc::new(std::cell::RefCell::new(Vec::new()));
    let recorded = Rc::clone(&events);
    workspace.set_callback("retouch-input", move |args| {
        if let Some(action) = args
            .first()
            .and_then(|value| slint::SharedString::try_from(value.clone()).ok())
        {
            recorded.borrow_mut().push(action);
        }
        Value::Void
    })?;
    workspace.set_property("retouch-active", true.into())?;
    workspace.set_property("retouch-ready", true.into())?;
    workspace.set_property("retouch-picture", workspace.get_property("preview")?)?;
    workspace.set_property("retouch-width", 40_i32.into())?;
    workspace.set_property("retouch-height", 640_i32.into())?;
    let painted = render(adapter)?;
    let (x, y) = painted
        .as_chunks::<WIDTH>()
        .0
        .iter()
        .enumerate()
        .find_map(|(y, row)| {
            (y > 150 && y < 350)
                .then(|| row.iter().position(|&pixel| pixel == RESULT))
                .flatten()
                .map(|x| (x, y))
        })
        .ok_or("The retouch fixture has no visible image.")?;
    let position = LogicalPosition::new(
        x.saturating_add(1).to_f32().ok_or("Invalid x")?,
        y.to_f32().ok_or("Invalid y")?,
    );

    adapter.dispatch_event(WindowEvent::PointerMoved { position });
    let fitted = render(adapter)?;
    adapter.dispatch_event(WindowEvent::KeyPressed { text: "=".into() });
    adapter.dispatch_event(WindowEvent::KeyReleased { text: "=".into() });
    let zoomed = render(adapter)?;
    if photo_width(&zoomed)? <= photo_width(&fitted)?
        || brush_cursor_span(&fitted, x, y)? >= brush_cursor_span(&zoomed, x, y)?
    {
        return Err("Zooming in should enlarge the brush outline along with the image.".into());
    }
    adapter.dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    adapter.dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    let received = events.borrow();
    if !received.iter().any(|event| event == "down") {
        return Err("Pointer down begins a stroke".into());
    }
    if !received.iter().any(|event| event == "up") {
        return Err("Pointer up commits a stroke".into());
    }
    Ok(())
}

/// Measure the light stroke of the brush outline across its center.
///
/// # Errors
/// Returns an offscreen probe with no visible outline.
fn brush_cursor_span(pixels: &[Rgb8Pixel], x: usize, y: usize) -> Result<usize, &'static str> {
    let row = pixels
        .as_chunks::<WIDTH>()
        .0
        .get(y)
        .and_then(|row| row.get(x.saturating_sub(32)..x.saturating_add(33)))
        .ok_or("Missing brush outline probe.")?;
    let outline = |pixel: &Rgb8Pixel| pixel.r > 140 && pixel.g > 140 && pixel.b > 140;
    let (left, right) = row
        .iter()
        .position(outline)
        .zip(row.iter().rposition(outline))
        .ok_or("Missing brush outline.")?;
    Ok(right.saturating_sub(left).saturating_add(1))
}

/// A large profile must never instantiate the whole history on the event thread.
/// # Errors
/// Returns a missing binding or unbounded viewport request.
#[test]
fn welcome_requests_only_nearby_cards() -> Result<(), Box<dyn Error>> {
    run_offscreen_test(|| {
        let adapter = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Offscreen(Rc::downgrade(&adapter), None)))?;
        let workspace = super::create_workspace()?;
        let requested = Rc::new(Cell::new(None));
        let observed = Rc::clone(&requested);
        workspace.set_callback("request-recents", move |args| {
            if let [Value::Number(start), Value::Number(end)] = args {
                observed.set(Some((*start, *end)));
            }
            Value::Void
        })?;
        workspace.set_property("recent-count", 100_000_i32.into())?;
        workspace.show()?;
        slint::platform::update_timers_and_animations();
        let _shown = render(&adapter)?;
        slint::platform::update_timers_and_animations();
        if !matches!(requested.get(), Some((0.0_f64, end)) if end > 0.0_f64 && end < 50.0_f64) {
            return Err(format!("Unexpected welcome band {:?}", requested.get()).into());
        }
        workspace.hide()?;
        Ok(())
    })
}
