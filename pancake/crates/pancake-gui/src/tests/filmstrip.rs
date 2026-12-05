//! Native pointer dispatch, selection, and progressive viewer presentation.

use std::cell::Cell;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use pancake::config::BitDepth;
use pancake::image_io::{RgbImage, export};
use pancake::job::Options;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{EventLoopProxy, Key, Platform, PointerEventButton, WindowEvent};
use slint::{
    ComponentHandle as _, EventLoopError, LogicalPosition, Model as _, PhysicalSize, Rgb8Pixel,
};
use slint_interpreter::{ComponentInstance, Value};

use super::{HEIGHT, Offscreen, WIDTH, check_pixel, render, run_offscreen_test};
use crate::{compile_workspace, session};

/// Hit the centers of the first four filmstrip tiles at the test window size.
const TILES: [LogicalPosition; 4] = [
    LogicalPosition::new(180.0, 650.0),
    LogicalPosition::new(289.0, 650.0),
    LogicalPosition::new(398.0, 650.0),
    LogicalPosition::new(507.0, 650.0),
];
/// Move the pointer off the strip without activating another control.
const CANVAS: LogicalPosition = LogicalPosition::new(400.0, 300.0);
/// The PNG colors used to identify the 0th through 3rd source in the viewer.
const COLORS: [Rgb8Pixel; 4] = [
    Rgb8Pixel { r: 255, g: 0, b: 0 },
    Rgb8Pixel { r: 0, g: 255, b: 0 },
    Rgb8Pixel { r: 0, g: 0, b: 255 },
    Rgb8Pixel {
        r: 255,
        g: 255,
        b: 0,
    },
];
/// Each full preview is wide enough to differ from its thumbnail.
const SOURCE_WIDTH: u32 = 384;
/// Each source fits the real test canvas in either display quality.
const SOURCE_HEIGHT: u32 = 256;

/// Dispatch actual modifier clicks, then remove exactly the resulting selection.
/// # Errors
/// Returns a rendering, input, or source selection error.
#[test]
fn filmstrip_modifier_clicks_select_and_deselect_ranges() -> Result<(), Box<dyn Error>> {
    run_offscreen_test(exercise_modifier_clicks)
}

/// Exercise a stable range anchor, toggle off a range, and remove the remaining group.
/// # Errors
/// Returns a filesystem, workspace, or input dispatch error.
fn exercise_modifier_clicks() -> Result<(), Box<dyn Error>> {
    let adapter = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Offscreen(Rc::downgrade(&adapter), None)))?;
    let profile = tempfile::tempdir()?;
    let workspace = open(&adapter, profile.path())?;
    click(&workspace, 1, &[])?;
    click(&workspace, 3, &[Key::Shift])?;
    check_selection(&workspace, &[1, 2, 3])?;
    click(&workspace, 2, &[Key::Shift])?;
    check_selection(&workspace, &[1, 2])?;
    click(&workspace, 0, &[])?;
    click(&workspace, 3, &[Key::Control])?;
    click(&workspace, 2, &[Key::Shift, Key::Control])?;
    check_selection(&workspace, &[0, 2, 3])?;
    click(&workspace, 1, &[])?;
    click(&workspace, 2, &[Key::Shift])?;
    click(&workspace, 0, &[Key::Control])?;
    click(&workspace, 3, &[Key::Control])?;
    check_selection(&workspace, &[0, 1, 2, 3])?;
    click(&workspace, 2, &[Key::Control])?;
    click(&workspace, 1, &[Key::Shift])?;
    check_selection(&workspace, &[0, 3])?;
    let _removed = workspace.invoke("remove-selected-sources", &[])?;
    let Value::Model(frames) = workspace.get_property("frames")? else {
        return Err("No source list was published.".into());
    };
    let names: Vec<_> = frames.iter().collect();
    if names != [Value::String("1.png".into()), Value::String("2.png".into())] {
        return Err(format!("Remove kept the wrong frames: {names:?}.").into());
    }
    click(&workspace, 0, &[Key::Control])?;
    check_selection(&workspace, &[])?;
    workspace.hide()?;
    Ok(())
}

/// Receive the same asynchronous publications as Winit without a desktop window.
type Event = Box<dyn FnOnce() + Send>;

/// Queue callbacks so the test can observe paint before any full decode is delivered.
#[derive(Clone)]
struct Proxy(Sender<Event>);

impl EventLoopProxy for Proxy {
    fn quit_event_loop(&self) -> Result<(), EventLoopError> {
        Ok(())
    }

    fn invoke_from_event_loop(&self, event: Event) -> Result<(), EventLoopError> {
        self.0
            .send(event)
            .map_err(|_| EventLoopError::EventLoopTerminated)
    }
}

/// A software platform with an owned event queue and a controllable event clock.
struct PreviewPlatform(Offscreen, Proxy);

impl Platform for PreviewPlatform {
    fn create_window_adapter(
        &self,
    ) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
        self.0.create_window_adapter()
    }

    fn duration_since_start(&self) -> Duration {
        self.0.duration_since_start()
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        Some(Box::new(self.1.clone()))
    }
}

/// Keep a pinned source through event-driven stack completion using the same queue.
///
/// # Errors
/// Returns an execution, event delivery, or presentation contract error.
fn exercise_live_stack(
    workspace: &ComponentInstance,
    receive: &Receiver<Event>,
) -> Result<(), Box<dyn Error>> {
    workspace.set_property("device-index", 1_i32.into())?;
    drop(workspace.invoke("stack", &[])?);
    click(workspace, 2, &[])?;
    until(receive, || {
        Ok(workspace.get_property("running")? == Value::Bool(false))
    })?;
    if workspace.get_property("selected-source")? != 2_i32.into()
        || workspace.get_property("live-mode")? != Value::String("inspect".into())
    {
        return Err("Stack completion displaced the pinned source.".into());
    }
    drop(workspace.invoke("live-view-action", &[])?);
    if workspace.get_property("selected-result")? != 0_i32.into()
        || workspace.get_property("live-mode")? != Value::String("".into())
    {
        return Err("Back to live did not present the completed stack.".into());
    }
    Ok(())
}

/// A cold click or hover uses ready pixels before the full preview event is run.
/// # Errors
/// Returns a preview, timer, or input dispatch error.
#[test]
fn filmstrip_previews_without_waiting_for_full_decode() -> Result<(), Box<dyn Error>> {
    run_offscreen_test(exercise_previews)
}

/// Withhold worker callbacks while painting the fallback, then deliver the refinement.
/// # Errors
/// Returns an incorrect preview, selection, or mouse-exit delay.
fn exercise_previews() -> Result<(), Box<dyn Error>> {
    let adapter = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let time = Rc::new(Cell::new(Duration::ZERO));
    let (send, receive) = mpsc::channel();
    slint::platform::set_platform(Box::new(PreviewPlatform(
        Offscreen(Rc::downgrade(&adapter), Some(Rc::clone(&time))),
        Proxy(send),
    )))?;
    let profile = tempfile::tempdir()?;
    let workspace = open(&adapter, profile.path())?;
    until(&receive, || {
        let Value::Model(photos) = workspace.get_property("thumbnails")? else {
            return Err("No filmstrip photos were published.".into());
        };
        Ok(photos.row_count() == TILES.len()
            && photos
                .iter()
                .all(|photo| picture_width(&photo).is_ok_and(|width| width > 0)))
    })?;

    hover(&workspace, TILES[1_usize])?;
    check_view(&workspace, &adapter, COLORS[1_usize])?;
    check_selection(&workspace, &[0])?;
    if picture_width(&workspace.get_property("hover-preview")?)? != 0 {
        return Err("Hover should paint before the detailed preview is delivered.".into());
    }
    hover(&workspace, CANVAS)?;
    time.set(Duration::from_millis(99));
    slint::platform::update_timers_and_animations();
    check_view(&workspace, &adapter, COLORS[1_usize])?;
    time.set(Duration::from_millis(100));
    slint::platform::update_timers_and_animations();
    check_view(&workspace, &adapter, COLORS[0_usize])?;

    click(&workspace, 2, &[])?;
    check_view(&workspace, &adapter, COLORS[2_usize])?;
    check_selection(&workspace, &[2])?;
    if picture_width(&workspace.get_property("source-preview")?)? != 0 {
        return Err("A cold click should paint before the detailed preview is delivered.".into());
    }
    until(&receive, || {
        Ok(picture_width(&workspace.get_property("source-preview")?)? == SOURCE_WIDTH)
    })?;
    check_view(&workspace, &adapter, COLORS[2_usize])?;

    hover(&workspace, TILES[3_usize])?;
    check_view(&workspace, &adapter, COLORS[3_usize])?;
    click(&workspace, 0, &[])?;
    check_view(&workspace, &adapter, COLORS[0_usize])?;
    check_selection(&workspace, &[0])?;
    until(&receive, || {
        Ok(picture_width(&workspace.get_property("source-preview")?)? == SOURCE_WIDTH)
    })?;
    check_view(&workspace, &adapter, COLORS[0_usize])?;
    exercise_live_stack(&workspace, &receive)?;
    exercise_close_during_stack(&workspace, &receive)?;
    workspace.hide()?;
    Ok(())
}

/// Exercise the normal stack and close callbacks while the render clock is stopped.
/// # Errors
/// Returns a missing stack publication or discard confirmation.
fn exercise_close_during_stack(
    workspace: &ComponentInstance,
    receive: &Receiver<Event>,
) -> Result<(), Box<dyn Error>> {
    let _second_stack = workspace.invoke("stack", &[])?;
    let _close = workspace.invoke("close-request", &[])?;
    if workspace.get_property("prompt")? != Value::String("close".into()) {
        return Err(
            "Closing during a second stack did not protect the first retained result.".into(),
        );
    }
    let _continue = workspace.invoke("cancel-transition", &[])?;
    let _stop = workspace.invoke("cancel", &[])?;
    until(receive, || {
        Ok(workspace.get_property("running")? == Value::Bool(false))
    })
}

/// Deliver queued UI callbacks until a real pixel publication satisfies the test.
/// # Errors
/// Returns a test condition error or a bounded wait for the worker.
fn until(
    events: &Receiver<Event>,
    ready: impl Fn() -> Result<bool, Box<dyn Error>>,
) -> Result<(), Box<dyn Error>> {
    let start = Instant::now();
    while !ready()? {
        events.recv_timeout(Duration::from_secs(10).saturating_sub(start.elapsed()))?();
    }
    Ok(())
}

/// Read the display raster width from the dynamic preview structure.
/// # Errors
/// Returns a mismatched property type.
fn picture_width(photo: &Value) -> Result<u32, &'static str> {
    let Value::Struct(photo) = photo else {
        return Err("Expected a source preview with native dimensions.");
    };
    let Some(Value::Image(image)) = photo.get_field("picture") else {
        return Err("Expected a source preview raster.");
    };
    Ok(image.size().width)
}

/// Launch the actual workspace and configure it with uniquely colored PNGs.
/// # Errors
/// Returns a fixture or startup failure.
fn open(
    adapter: &MinimalSoftwareWindow,
    profile: &Path,
) -> Result<ComponentInstance, Box<dyn Error>> {
    adapter.set_size(PhysicalSize::new(
        u32::try_from(WIDTH)?,
        u32::try_from(HEIGHT)?,
    ));
    crate::branding::register_fonts()?;
    let paths = fixtures(profile)?;
    let workspace = compile_workspace()?.create()?;
    session::configure(&workspace, &paths, profile, Options::default(), false)?;
    workspace.show()?;
    slint::platform::update_timers_and_animations();
    let _painted = render(adapter)?;
    Ok(workspace)
}

/// Create normal file-backed sources without test-only application entry points.
/// # Errors
/// Returns a PNG encoding or file publication error.
fn fixtures(profile: &Path) -> Result<Vec<PathBuf>, String> {
    let width = usize::try_from(SOURCE_WIDTH).map_err(|error| error.to_string())?;
    let height = usize::try_from(SOURCE_HEIGHT).map_err(|error| error.to_string())?;
    let pixels = width
        .checked_mul(height)
        .ok_or("Test image is too large.")?;
    COLORS
        .iter()
        .enumerate()
        .map(|(index, color)| {
            let path = profile.join(format!("{index}.png"));
            let channels = [color.r, color.g, color.b].map(|value| f32::from(value) / 255.0);
            let image = RgbImage::new(width, height, vec![channels; pixels].into_flattened())?;
            export(&path, &image, BitDepth::Eight, 95, &[])?;
            Ok(path)
        })
        .collect()
}

/// Send a mouse move through the real window input path.
/// # Errors
/// Returns a native event dispatch error.
fn hover(workspace: &ComponentInstance, position: LogicalPosition) -> Result<(), Box<dyn Error>> {
    let _moved = workspace
        .window()
        .dispatch_event_with_result(WindowEvent::PointerMoved { position })?;
    slint::platform::update_timers_and_animations();
    Ok(())
}

/// Dispatch a click with toolkit modifiers held through release.
/// # Errors
/// Returns an invalid hit position or native event dispatch error.
fn click(workspace: &ComponentInstance, index: usize, keys: &[Key]) -> Result<(), Box<dyn Error>> {
    let position = *TILES.get(index).ok_or("No tile hit position.")?;
    let window = workspace.window();
    hover(workspace, position)?;
    for &key in keys {
        let _press =
            window.dispatch_event_with_result(WindowEvent::KeyPressed { text: key.into() })?;
    }
    let button = PointerEventButton::Left;
    let _pressed =
        window.dispatch_event_with_result(WindowEvent::PointerPressed { position, button })?;
    let _released =
        window.dispatch_event_with_result(WindowEvent::PointerReleased { position, button })?;
    for &key in keys {
        let _release =
            window.dispatch_event_with_result(WindowEvent::KeyReleased { text: key.into() })?;
    }
    slint::platform::update_timers_and_animations();
    Ok(())
}

/// Assert the membership used for both outlines and source removal.
/// # Errors
/// Returns a different selection or a dynamic property binding failure.
fn check_selection(
    workspace: &ComponentInstance,
    expected: &[usize],
) -> Result<(), Box<dyn Error>> {
    let Value::Model(selected) = workspace.get_property("selected-frames")? else {
        return Err("No frame selection was published.".into());
    };
    let actual: Vec<_> = selected
        .iter()
        .enumerate()
        .filter_map(|(index, flag)| matches!(flag, Value::Bool(true)).then_some(index))
        .collect();
    if actual != expected {
        return Err(format!("Expected frame selection {expected:?}, got {actual:?}.").into());
    }
    Ok(())
}

/// Observe the rendered viewer center, independent of Slint image property assignments.
/// # Errors
/// Returns a failed render or a wrong source pixel.
fn check_view(
    workspace: &ComponentInstance,
    adapter: &MinimalSoftwareWindow,
    expected: Rgb8Pixel,
) -> Result<(), Box<dyn Error>> {
    workspace.window().request_redraw();
    check_pixel(&render(adapter)?, 400, 300, expected, "Filmstrip viewer")?;
    Ok(())
}
