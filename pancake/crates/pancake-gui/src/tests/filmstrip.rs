//! Native pointer dispatch, selection, and progressive viewer presentation.

use std::cell::Cell;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use pancake::config::BitDepth;
use pancake::image_io::{RgbImage, export};
use pancake::job::Options;
use pancake::preview::viewport_size;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{EventLoopProxy, Key, Platform, PointerEventButton, WindowEvent};
use slint::{
    ComponentHandle as _, EventLoopError, LogicalPosition, Model as _, ModelRc, PhysicalSize,
    Rgb8Pixel, SharedString,
};
use slint_interpreter::{ComponentInstance, Struct, Value};

use super::{HEIGHT, Offscreen, WIDTH, check_pixel, render, run_offscreen_test};
use crate::{create_workspace, session};

/// Hit the centers of the first four filmstrip tiles at the test window size.
const TILES: [LogicalPosition; 4] = [
    LogicalPosition::new(180.0, 650.0),
    LogicalPosition::new(289.0, 650.0),
    LogicalPosition::new(398.0, 650.0),
    LogicalPosition::new(507.0, 650.0),
];
/// Probe each half of the eight-pixel gap between the first and second tiles.
const FIRST_GAP: [LogicalPosition; 2] = [
    LogicalPosition::new(236.0, 650.0),
    LogicalPosition::new(240.0, 650.0),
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
/// Each source fits within the real test canvas at native resolution.
const SOURCE_HEIGHT: u32 = 256;

/// Dispatch actual modifier clicks, then remove exactly the resulting selection.
/// # Errors
/// Returns a rendering, input, or source selection error.
#[test]
fn filmstrip_modifier_clicks_select_and_deselect_ranges() -> Result<(), Box<dyn Error>> {
    run_offscreen_test(exercise_modifier_clicks)
}

/// Temporarily hide a scrolled strip, then rebind it to the source catalog after a removal.
/// # Errors
/// Returns fixture, rendering, input, or thumbnail delivery failures.
fn exercise_scrolled_strip(
    adapter: &MinimalSoftwareWindow,
    receive: &Receiver<Event>,
) -> Result<(), Box<dyn Error>> {
    let profile = tempfile::tempdir()?;
    let mut paths = Vec::new();
    for index in 0_u8..36 {
        let path = profile.path().join(format!("frame-{index:02}.png"));
        let Rgb8Pixel { r, g, b } = strip_color(index);
        let pixel = [r, g, b].map(|value| f32::from(value) / 255.0);
        let image = RgbImage::new(32, 24, vec![pixel; 32 * 24].into_flattened())?;
        export(&path, &image, BitDepth::Eight, 95, &[])?;
        paths.push(path);
    }
    adapter.set_size(PhysicalSize::new(
        u32::try_from(WIDTH)?,
        u32::try_from(HEIGHT)?,
    ));
    crate::branding::register_fonts()?;
    let workspace = create_workspace()?;
    session::configure(
        &workspace,
        &paths,
        profile.path(),
        Options::default(),
        false,
    )?;
    workspace.show()?;
    let _painted = paint_strip(&workspace, adapter)?;
    wait_for_thumbnails(&workspace, receive, 0..9)?;
    let _scroll = workspace
        .window()
        .dispatch_event_with_result(WindowEvent::PointerScrolled {
            position: TILES[0_usize],
            delta_x: -1090.0,
            delta_y: 0.0,
        })?;
    let _painted = paint_strip(&workspace, adapter)?;
    wait_for_thumbnails(&workspace, receive, 10..19)?;
    if picture_width(&thumbnail(&workspace, 0)?)? != 0 {
        return Err("Scrolling did not evict the first thumbnail.".into());
    }
    check_strip_tiles(&workspace, adapter, 10)?;

    workspace.set_property("retouch-active", true.into())?;
    check_hidden_strip(&workspace, adapter)?;
    workspace.set_property("retouch-active", false.into())?;
    check_strip_tiles(&workspace, adapter, 10)?;
    for page in ["about", "export"] {
        workspace.set_property("page", Value::String(page.into()))?;
        check_hidden_strip(&workspace, adapter)?;
        if workspace.invoke("dismiss-active", &[])? != Value::Bool(true) {
            return Err(format!("The {page} page did not close.").into());
        }
        check_strip_tiles(&workspace, adapter, 10)?;
    }

    drop(workspace.invoke("remove-sources", &[10_i32.into()])?);
    let _painted = paint_strip(&workspace, adapter)?;
    wait_for_thumbnails(&workspace, receive, 0..9)?;
    check_strip_tiles(&workspace, adapter, 0)?;
    check_selection(&workspace, &[0])?;
    workspace.hide()?;
    Ok(())
}

/// The long strip gives every ordinal a distinct raster so scroll resets are visible.
const fn strip_color(index: u8) -> Rgb8Pixel {
    Rgb8Pixel {
        r: 40_u8.saturating_add(index.saturating_mul(5)),
        g: 220,
        b: 70,
    }
}

/// Read the controller's real thumbnail row for the source ordinal.
/// # Errors
/// Returns a missing thumbnail model or row.
fn thumbnail(workspace: &ComponentInstance, index: usize) -> Result<Value, Box<dyn Error>> {
    let Value::Model(photos) = workspace.get_property("thumbnails")? else {
        return Err("No thumbnails were published.".into());
    };
    photos
        .row_data(index)
        .ok_or_else(|| "Missing thumbnail.".into())
}

/// Wait for image publications without sending further input to the workspace.
/// # Errors
/// Returns a failed decode, binding, or worker timeout.
fn wait_for_thumbnails(
    workspace: &ComponentInstance,
    events: &Receiver<Event>,
    indices: std::ops::Range<usize>,
) -> Result<(), Box<dyn Error>> {
    until(events, || {
        for index in indices.clone() {
            if picture_width(&thumbnail(workspace, index)?)? == 0 {
                return Ok(false);
            }
        }
        Ok(true)
    })
}

/// Each photographed tile must contain its own pixels across the full visible rail.
/// # Errors
/// Returns a missing or incorrect rendered thumbnail.
fn check_strip_tiles(
    workspace: &ComponentInstance,
    adapter: &MinimalSoftwareWindow,
    first: u8,
) -> Result<(), Box<dyn Error>> {
    let pixels = paint_strip(workspace, adapter)?;
    for column in 0_u8..9 {
        check_pixel(
            &pixels,
            180_usize.saturating_add(usize::from(column).saturating_mul(109)),
            650,
            strip_color(first.saturating_add(column)),
            "Source thumbnail",
        )?;
    }
    Ok(())
}

/// Allow Slint to publish viewport changes around the next real paint.
/// # Errors
/// Returns an unavailable render surface.
fn paint_strip(
    workspace: &ComponentInstance,
    adapter: &MinimalSoftwareWindow,
) -> Result<Vec<Rgb8Pixel>, Box<dyn Error>> {
    slint::platform::update_timers_and_animations();
    workspace.window().request_redraw();
    let pixels = render(adapter)?;
    slint::platform::update_timers_and_animations();
    Ok(pixels)
}

/// The source rail must vanish on other pages.
/// # Errors
/// Returns a rendering failure or a source tile still visible on a hidden rail.
fn check_hidden_strip(
    workspace: &ComponentInstance,
    adapter: &MinimalSoftwareWindow,
) -> Result<(), Box<dyn Error>> {
    let pixels = paint_strip(workspace, adapter)?;
    if check_pixel(
        &pixels,
        180,
        650,
        strip_color(10),
        "Hidden source thumbnail",
    )
    .is_ok()
    {
        return Err("The source rail stayed visible in another view.".into());
    }
    Ok(())
}

/// Exercise a stable range anchor, toggle off a range, and remove the remaining group.
/// # Errors
/// Returns a filesystem, workspace, or input dispatch error.
fn exercise_modifier_clicks() -> Result<(), Box<dyn Error>> {
    let adapter = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Offscreen(Rc::downgrade(&adapter), None)))?;
    let profile = tempfile::tempdir()?;
    let workspace = open(&adapter, profile.path())?;
    let [first_half, second_half] = FIRST_GAP;
    hover(&workspace, second_half)?;
    if workspace.get_property("hovered-source")? != 1_i32.into() {
        return Err("The right half of the gap did not hover the second tile.".into());
    }
    click_at(&workspace, second_half, &[])?;
    check_selection(&workspace, &[1])?;
    hover(&workspace, first_half)?;
    if workspace.get_property("hovered-source")? != 0_i32.into() {
        return Err("The left half of the gap did not hover the first tile.".into());
    }
    click_at(&workspace, first_half, &[Key::Control])?;
    check_selection(&workspace, &[0, 1])?;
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

/// Route Slint's process-wide proxy to the current serialized offscreen test.
static PREVIEW_EVENTS: Mutex<PreviewEvents> = Mutex::new(PreviewEvents {
    installed: false,
    sender: None,
});

/// Each test owns a separate receiver and Slint context.
struct PreviewEvents {
    installed: bool,
    sender: Option<Sender<Event>>,
}

/// Queue callbacks so the test can observe paint before any full decode is delivered.
struct Proxy;

impl EventLoopProxy for Proxy {
    fn quit_event_loop(&self) -> Result<(), EventLoopError> {
        Ok(())
    }

    fn invoke_from_event_loop(&self, event: Event) -> Result<(), EventLoopError> {
        let events = PREVIEW_EVENTS
            .lock()
            .map_err(|_| EventLoopError::EventLoopTerminated)?;
        events
            .sender
            .as_ref()
            .ok_or(EventLoopError::EventLoopTerminated)?
            .send(event)
            .map_err(|_| EventLoopError::EventLoopTerminated)
    }
}

/// A software platform with an owned event queue and a controllable event clock.
struct PreviewPlatform(Offscreen, bool);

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
        self.1
            .then(|| -> Box<dyn EventLoopProxy> { Box::new(Proxy) })
    }
}

/// Install the loop proxy once, then attach the current offscreen test's queue.
/// # Errors
/// Returns a platform or event routing setup error.
fn preview_events(platform: Offscreen) -> Result<Receiver<Event>, Box<dyn Error>> {
    let (sender, receiver) = mpsc::channel();
    let install = !PREVIEW_EVENTS.lock()?.installed;
    slint::platform::set_platform(Box::new(PreviewPlatform(platform, install)))?;
    let mut events = PREVIEW_EVENTS.lock()?;
    events.installed = true;
    events.sender = Some(sender);
    drop(events);
    Ok(receiver)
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
    if workspace.get_property("live-action-label")? != Value::String("Show finished stack".into())
        || workspace.get_property("live-finished")? != Value::Bool(true)
    {
        return Err("A finished stack must be identifiable while its source stays pinned.".into());
    }
    drop(workspace.invoke("live-view-action", &[])?);
    if workspace.get_property("selected-result")? != 0_i32.into()
        || workspace.get_property("live-mode")? != Value::String("".into())
    {
        return Err("Show finished stack did not present the completed stack.".into());
    }
    Ok(())
}

/// Place the pointer over a tile, then publish a much later active frame.
/// # Errors
/// Returns a misrouted click or an offscreen renderer error.
fn exercise_stable_filmstrip_target(
    adapter: &MinimalSoftwareWindow,
    receive: &Receiver<Event>,
) -> Result<(), Box<dyn Error>> {
    let profile = tempfile::tempdir()?;
    let mut paths = fixtures(profile.path())?;
    let first = paths.first().ok_or("Missing first input.")?.clone();
    for index in 4_i32..18_i32 {
        let path = profile.path().join(format!("{index}.png"));
        let _copied = std::fs::copy(&first, &path)?;
        paths.push(path);
    }
    adapter.set_size(PhysicalSize::new(
        u32::try_from(WIDTH)?,
        u32::try_from(HEIGHT)?,
    ));
    crate::branding::register_fonts()?;
    let workspace = create_workspace()?;
    session::configure(
        &workspace,
        &paths,
        profile.path(),
        Options::default(),
        false,
    )?;
    workspace.show()?;
    let _painted = render(adapter)?;
    until(receive, || {
        let Value::Model(photos) = workspace.get_property("thumbnails")? else {
            return Err("No filmstrip photos were published.".into());
        };
        Ok(photos
            .iter()
            .all(|photo| picture_width(&photo).is_ok_and(|width| width > 0)))
    })?;
    hover(&workspace, TILES[1_usize])?;
    workspace.set_property("live-mode", Value::String("follow".into()))?;
    workspace.set_property("working-frame", 16_i32.into())?;
    slint::platform::update_timers_and_animations();
    let _painted = render(adapter)?;
    click(&workspace, 1, &[])?;
    check_selection(&workspace, &[1])?;
    workspace.hide()?;
    Ok(())
}

/// Fail an explicitly requested, unlinked runtime, then reuse the imported originals.
/// # Errors
/// Returns an input, runtime, or recovery contract error.
fn exercise_cpu_retry(
    adapter: &MinimalSoftwareWindow,
    receive: &Receiver<Event>,
) -> Result<(), Box<dyn Error>> {
    let profile = tempfile::tempdir()?;
    let workspace = open_with_options(
        adapter,
        profile.path(),
        Options {
            runtime: Some(pancake::runtime::RuntimeOverride::Hip),
            ..Options::default()
        },
    )?;
    workspace.set_property("device-index", 2_i32.into())?;
    drop(workspace.invoke("stack", &[])?);
    until(receive, || {
        Ok(workspace.get_property("stack-status")? == Value::String("Stack failed".into()))
    })?;
    if workspace.get_property("retry-cpu-available")? != Value::Bool(true)
        || workspace.get_property("error-details")? == Value::String("".into())
    {
        return Err("GPU initialization failure had no recovery action or diagnostics.".into());
    }
    drop(workspace.invoke(
        "edit-source-order",
        &[Value::String("toggle".into()), 1_i32.into()],
    )?);
    drop(workspace.invoke("retry-cpu", &[])?);
    until(receive, || {
        Ok(workspace.get_property("stack-status")? == Value::String("Stack complete".into()))
    })?;
    if workspace.get_property("device-index")? != 2_i32.into()
        || workspace.get_property("retry-cpu-available")? != Value::Bool(false)
    {
        return Err("The one-run retry changed the processing preference.".into());
    }
    let saved = pancake::project::Batch::decode(&std::fs::read(
        profile.path().join("stack-session.json"),
    )?)?;
    let project = &saved
        .tab(
            saved
                .active()
                .ok_or("The retried project was not retained.")?,
        )?
        .document;
    let render = project
        .variants
        .first()
        .ok_or("The retry had no saved render.")?;
    if project
        .recipe
        .frames
        .iter()
        .filter(|frame| frame.included)
        .count()
        != 3
        || render
            .recipe
            .frames
            .iter()
            .filter(|frame| frame.included)
            .count()
            != 4
        || render.recipe.settings.device != pancake::config::DevicePreference::Cpu
        || render
            .geometry
            .as_ref()
            .and_then(|geometry| geometry.provenance.as_ref())
            .is_none_or(|provenance| provenance.sources.len() != 4)
    {
        return Err("CPU retry did not retain the original bracket with its actual device.".into());
    }
    workspace.hide()?;
    Ok(())
}

/// Only qualified previews reach the canvas, with Stackroom's hover timing.
/// # Errors
/// Returns a preview, timer, or input dispatch error.
#[test]
fn filmstrip_shows_native_previews_with_stackroom_hover_timing() -> Result<(), Box<dyn Error>> {
    run_offscreen_test(exercise_previews)
}

/// Withhold worker callbacks while probing the strip's preview quality and exit delay.
/// # Errors
/// Returns an incorrect preview, selection, or mouse-exit delay.
fn exercise_previews() -> Result<(), Box<dyn Error>> {
    let adapter = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let time = Rc::new(Cell::new(Duration::ZERO));
    let receive = preview_events(Offscreen(Rc::downgrade(&adapter), Some(Rc::clone(&time))))?;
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
    until(&receive, || {
        Ok(picture_width(&workspace.get_property("source-preview")?)? == SOURCE_WIDTH)
    })?;
    exercise_fast_source_navigation(&workspace, &adapter, &receive)?;

    let Value::Model(thumbnails) = workspace.get_property("thumbnails")? else {
        return Err("No filmstrip photos were published.".into());
    };
    let Value::Struct(mut thumbnail) = thumbnails
        .row_data(1)
        .ok_or("The second thumbnail is missing.")?
    else {
        return Err("Expected a real thumbnail raster.".into());
    };
    thumbnail.set_field("index".into(), 1_i32.into());
    workspace.set_property("hover-preview", Value::Struct(thumbnail))?;
    workspace.set_property("hovered-source", 1_i32.into())?;
    check_view(&workspace, &adapter, COLORS[0_usize])?;
    workspace.set_property("hovered-source", (-1_i32).into())?;

    hover(&workspace, TILES[1_usize])?;
    until(&receive, || {
        Ok(picture_width(&workspace.get_property("hover-preview")?)? == SOURCE_WIDTH)
    })?;
    check_view(&workspace, &adapter, COLORS[1_usize])?;
    check_selection(&workspace, &[0])?;

    // Keep worker publications queued while the pointer moves to another tile.
    hover(&workspace, TILES[2_usize])?;
    check_view(&workspace, &adapter, COLORS[1_usize])?;
    check_filename(&workspace, "1.png")?;
    hover(&workspace, TILES[3_usize])?;
    check_view(&workspace, &adapter, COLORS[1_usize])?;
    until(&receive, || {
        let name = workspace.get_property("viewed-source-name")?;
        if name == Value::String("2.png".into()) {
            return Err("A superseded hover replaced the visible preview.".into());
        }
        Ok(name == Value::String("3.png".into()))
    })?;
    check_view(&workspace, &adapter, COLORS[3_usize])?;
    check_selection(&workspace, &[0])?;
    hover(&workspace, CANVAS)?;
    time.set(Duration::from_millis(99));
    slint::platform::update_timers_and_animations();
    check_view(&workspace, &adapter, COLORS[3_usize])?;
    check_filename(&workspace, "3.png")?;
    time.set(Duration::from_millis(100));
    slint::platform::update_timers_and_animations();
    check_view(&workspace, &adapter, COLORS[0_usize])?;
    check_filename(&workspace, "0.png")?;

    hover(&workspace, TILES[1_usize])?;
    until(&receive, || {
        Ok(workspace.get_property("viewed-source-name")? == Value::String("1.png".into()))
    })?;
    click(&workspace, 2, &[])?;
    check_selection(&workspace, &[2])?;
    check_view(&workspace, &adapter, COLORS[0_usize])?;
    check_filename(&workspace, "0.png")?;
    until(&receive, || {
        Ok(workspace.get_property("viewed-source-name")? == Value::String("2.png".into()))
    })?;
    check_view(&workspace, &adapter, COLORS[2_usize])?;

    hover(&workspace, TILES[3_usize])?;
    until(&receive, || {
        Ok(picture_width(&workspace.get_property("hover-preview")?)? == SOURCE_WIDTH)
    })?;
    check_view(&workspace, &adapter, COLORS[3_usize])?;
    click(&workspace, 0, &[])?;
    check_selection(&workspace, &[0])?;
    until(&receive, || {
        Ok(workspace.get_property("viewed-source-name")? == Value::String("0.png".into()))
    })?;
    check_view(&workspace, &adapter, COLORS[0_usize])?;
    exercise_live_stack(&workspace, &receive).map_err(|error| format!("Live stack: {error}"))?;
    exercise_close_during_stack(&workspace, &receive)
        .map_err(|error| format!("Closing a stack: {error}"))?;
    exercise_preview_resize(&workspace, &adapter, &receive, profile.path())?;
    let _reset = workspace
        .window()
        .dispatch_event_with_result(WindowEvent::ScaleFactorChanged { scale_factor: 1.0 })?;
    workspace.hide()?;
    drop(workspace);
    exercise_scrolled_strip(&adapter, &receive)
        .map_err(|error| format!("Scrolled filmstrip: {error}"))?;
    exercise_stable_filmstrip_target(&adapter, &receive)?;
    exercise_cpu_retry(&adapter, &receive).map_err(|error| format!("CPU retry: {error}"))?;
    exercise_delivery(&adapter, &receive).map_err(|error| format!("Delivery: {error}").into())
}

/// Step twice while the decoder's event deliveries are held.
/// # Errors
/// Returns a selection, rendering, or superseded-preview failure.
fn exercise_fast_source_navigation(
    workspace: &ComponentInstance,
    adapter: &MinimalSoftwareWindow,
    events: &Receiver<Event>,
) -> Result<(), Box<dyn Error>> {
    click_at(workspace, CANVAS, &[])?;
    let window = workspace.window();
    let key = Key::RightArrow;
    for index in [1_i32, 2_i32] {
        let _press =
            window.dispatch_event_with_result(WindowEvent::KeyPressed { text: key.into() })?;
        let _release =
            window.dispatch_event_with_result(WindowEvent::KeyReleased { text: key.into() })?;
        slint::platform::update_timers_and_animations();
        if workspace.get_property("selected-source")? != index.into() {
            return Err("The viewer stopped handling arrow keys during a preview request.".into());
        }
        check_view(workspace, adapter, COLORS[0_usize])?;
        check_filename(workspace, "0.png")?;
    }
    until(events, || {
        let name = workspace.get_property("viewed-source-name")?;
        if name == Value::String("1.png".into()) {
            return Err("A superseded arrow step replaced the visible preview.".into());
        }
        Ok(name == Value::String("2.png".into()))
    })?;
    check_view(workspace, adapter, COLORS[2_usize])?;
    click(workspace, 0, &[])?;
    check_view(workspace, adapter, COLORS[2_usize])?;
    check_filename(workspace, "2.png")?;
    until(events, || {
        Ok(workspace.get_property("viewed-source-name")? == Value::String("0.png".into()))
    })?;
    check_view(workspace, adapter, COLORS[0_usize])
}

/// Verify the inspector names the image actually painted by the viewer.
/// # Errors
/// Returns a binding error or a misleading filename.
fn check_filename(workspace: &ComponentInstance, expected: &str) -> Result<(), Box<dyn Error>> {
    let actual = workspace.get_property("viewed-source-name")?;
    if actual != Value::String(expected.into()) {
        return Err(format!("Expected the viewer filename {expected}, got {actual:?}.").into());
    }
    Ok(())
}

/// Move a file-backed preview to a 2× monitor without reselecting its source.
/// # Errors
/// Returns a PNG write, resize, or displayed raster mismatch.
fn exercise_preview_resize(
    workspace: &ComponentInstance,
    adapter: &MinimalSoftwareWindow,
    events: &Receiver<Event>,
    profile: &Path,
) -> Result<(), Box<dyn Error>> {
    let frame = RgbImage::new(2200, 1280, vec![0.25; 2200_usize * 1280 * 3])?;
    export(&profile.join("0.png"), &frame, BitDepth::Eight, 95, &[])?;
    click(workspace, 0, &[])?;
    let before = crate::preview::viewport(workspace)?;
    let expected = viewport_size(&frame, before)?;
    until(events, || {
        Ok(picture_size(&workspace.get_property("source-preview")?)? == expected)
    })?;

    let window = workspace.window();
    let _scaled =
        window.dispatch_event_with_result(WindowEvent::ScaleFactorChanged { scale_factor: 2.0 })?;
    let [width, height] = [WIDTH, HEIGHT].map(|axis| axis.saturating_mul(2));
    adapter.set_size(PhysicalSize::new(
        u32::try_from(width)?,
        u32::try_from(height)?,
    ));
    let mut pixels = vec![Rgb8Pixel::default(); width.saturating_mul(height)];
    window.request_redraw();
    let _painted = adapter.draw_if_needed(|renderer| {
        let _damage = renderer.render(&mut pixels, width);
    });
    slint::platform::update_timers_and_animations();
    let after = crate::preview::viewport(workspace)?;
    if before.contains(&0) || after != before.map(|axis| axis.saturating_mul(2)) {
        return Err(format!(
            "The viewer's physical extent should double, got {before:?} to {after:?}."
        )
        .into());
    }
    let larger = viewport_size(&frame, after)?;
    if larger == expected {
        return Err("The resize fixture must need more pixels on the 2× monitor.".into());
    }
    until(events, || {
        Ok(picture_size(&workspace.get_property("source-preview")?)? == larger)
    })?;
    check_selection(workspace, &[0])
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
#[track_caller]
fn until(
    events: &Receiver<Event>,
    ready: impl Fn() -> Result<bool, Box<dyn Error>>,
) -> Result<(), Box<dyn Error>> {
    let start = Instant::now();
    let caller = std::panic::Location::caller();
    // Use real time for worker callbacks. Hover transitions use the simulated clock.
    let timeout = Duration::from_secs(60);
    while !ready()? {
        let event = events
            .recv_timeout(timeout.saturating_sub(start.elapsed()))
            .map_err(|error| format!("Waiting at {caller}: {error}"))?;
        event();
    }
    Ok(())
}

/// Read the display raster width from the dynamic preview structure.
/// # Errors
/// Returns a mismatched property type.
fn picture_width(photo: &Value) -> Result<u32, &'static str> {
    let [width, _height] = picture_size(photo)?;
    Ok(width)
}

/// Read the actual display raster dimensions from the preview structure.
/// # Errors
/// Returns a mismatched property type.
fn picture_size(photo: &Value) -> Result<[u32; 2], &'static str> {
    let Value::Struct(photo) = photo else {
        return Err("Expected a source preview with native dimensions.");
    };
    let Some(Value::Image(image)) = photo.get_field("picture") else {
        return Err("Expected a source preview raster.");
    };
    let size = image.size();
    Ok([size.width, size.height])
}

/// Launch the actual workspace and configure it with uniquely colored PNGs.
/// # Errors
/// Returns a fixture or startup failure.
fn open(
    adapter: &MinimalSoftwareWindow,
    profile: &Path,
) -> Result<ComponentInstance, Box<dyn Error>> {
    open_with_options(adapter, profile, Options::default())
}

/// Open the real workspace with a specified compute policy.
/// # Errors
/// Returns an app, filesystem, or presentation error.
fn open_with_options(
    adapter: &MinimalSoftwareWindow,
    profile: &Path,
    options: Options,
) -> Result<ComponentInstance, Box<dyn Error>> {
    adapter.set_size(PhysicalSize::new(
        u32::try_from(WIDTH)?,
        u32::try_from(HEIGHT)?,
    ));
    crate::branding::register_fonts()?;
    let paths = fixtures(profile)?;
    let workspace = create_workspace()?;
    session::configure(&workspace, &paths, profile, options, false)?;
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
    click_at(workspace, position, keys)
}

/// Dispatch a click at an arbitrary point within the filmstrip.
/// # Errors
/// Returns a native event dispatch error.
fn click_at(
    workspace: &ComponentInstance,
    position: LogicalPosition,
    keys: &[Key],
) -> Result<(), Box<dyn Error>> {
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

/// Exercise collision, format validation, frozen identity, and leave continuation.
/// # Errors
/// Returns a callback, write, or observable export contract error.
fn exercise_delivery(
    adapter: &MinimalSoftwareWindow,
    receive: &Receiver<Event>,
) -> Result<(), Box<dyn Error>> {
    let profile = tempfile::tempdir()?;
    std::fs::write(
        profile.path().join("export-preferences.json"),
        serde_json::to_vec(&serde_json::json!({ "folder": profile.path() }))?,
    )?;
    let workspace = open(adapter, profile.path())?;
    workspace.set_property("device-index", 1_i32.into())?;
    workspace.set_property("alignment-enabled", false.into())?;
    for _iteration in 0_u8..2_u8 {
        drop(workspace.invoke("stack", &[])?);
        until(receive, || {
            Ok(workspace.get_property("stack-status")? == Value::String("Stack complete".into()))
        })?;
    }
    check_viewer_export_defaults(&workspace)?;
    exercise_retouch_export_routes(&workspace, receive, profile.path())?;
    click(&workspace, 1, &[])?;
    exercise_specialist_delivery(&workspace, receive, profile.path())?;
    request_close_with_results(&workspace)?;
    drop(workspace.invoke("export-before-transition", &[])?);
    if workspace.get_property("delivery-scope")? != Value::String("project".into()) {
        return Err("A dirty Retouch project must be saved before the image sequence.".into());
    }
    write_retouch_output(&workspace, 7_i32, "edited")?;
    until(receive, || {
        Ok(
            workspace.get_property("delivery-queue-label")?
                == Value::String("Result 1 of 2".into()),
        )
    })?;
    if !profile.path().join("edited.pancake").is_file() {
        return Err("The image sequence opened before the edited project was written.".into());
    }
    if workspace.get_property("delivery-queue-label")? != Value::String("Result 1 of 2".into()) {
        return Err("The leave action did not preserve its sequence.".into());
    }
    verify_blocked_delivery(&workspace, receive, profile.path())?;
    let wrong = profile.path().join("wrong.jpg");
    write_photo(&workspace, "wrong.jpg")?;
    if wrong.exists() || workspace.get_property("delivery-error")? == Value::String("".into()) {
        return Err("A TIFF request may not accept a JPEG filename.".into());
    }
    let existing = profile.path().join("result.tif");
    std::fs::write(&existing, b"prior result")?;
    write_photo(&workspace, "result")?;
    if workspace.get_property("delivery-conflict")? != Value::Bool(true) {
        return Err("An occupied name was not presented as a collision.".into());
    }
    drop(workspace.invoke("delivery-collision", &[false.into()])?);
    until(receive, || {
        Ok(workspace.get_property("delivery-busy")? == Value::Bool(false))
    })?;
    let sibling = profile.path().join("result (2).tif");
    let first = pancake::image_io::decode(&sibling)?;
    if std::fs::read(existing)? != b"prior result"
        || first.sample_encoding() != pancake::image_io::SampleEncoding::U16
        || workspace.get_property("delivery-queue-label")? != Value::String("Result 2 of 2".into())
    {
        return Err(
            "Keep both must write a 16-bit TIFF and advance without replacing the first file."
                .into(),
        );
    }
    write_photo(&workspace, "second")?;
    until(receive, || {
        Ok(workspace.get_property("delivery-visible")? == Value::Bool(false))
    })?;
    let Value::Model(results) = workspace.get_property("results")? else {
        return Err("Missing result collection.".into());
    };
    if results.row_count() != 0
        || !profile.path().join("second.tif").is_file()
        || workspace.get_property("stack-status")? != Value::String("".into())
    {
        return Err("New must complete only after the last confirmed export.".into());
    }
    workspace.hide()?;
    Ok(())
}

/// Verify a failed write leaves the original destination and delivery sequence available.
/// # Errors
/// Returns an invalid state transition or unexpected write.
fn verify_blocked_delivery(
    workspace: &ComponentInstance,
    receive: &Receiver<Event>,
    folder: &Path,
) -> Result<(), Box<dyn Error>> {
    let blocked = folder.join("blocked.tif");
    std::fs::create_dir(&blocked)?;
    write_photo(workspace, "blocked")?;
    drop(workspace.invoke("delivery-collision", &[true.into()])?);
    until(receive, || {
        Ok(workspace.get_property("delivery-busy")? == Value::Bool(false))
    })?;
    if !blocked.is_dir()
        || workspace.get_property("delivery-error")? == Value::String("".into())
        || workspace.get_property("delivery-queue-label")? != Value::String("Result 1 of 2".into())
    {
        return Err(
            "A failed write must preserve the destination and leave the queue open.".into(),
        );
    }
    Ok(())
}

/// Open the toolbar sheet from each result tab and check its suggested filename.
/// # Errors
/// Returns an invalid workspace binding or a draft that differs from the viewer.
fn check_viewer_export_defaults(workspace: &ComponentInstance) -> Result<(), Box<dyn Error>> {
    drop(workspace.invoke("open-export-options", &[])?);
    slint::platform::update_timers_and_animations();
    let Value::String(photo_name) = workspace.get_property("delivery-name")? else {
        return Err("The photo draft must have a suggested name.".into());
    };
    drop(workspace.invoke("delivery-dismiss", &[])?);
    slint::platform::update_timers_and_animations();
    for (mode, suffix) in [(1_i32, "-depth"), (2_i32, "-wiggle"), (0_i32, "")] {
        drop(workspace.invoke("select-result-view", &[mode.into()])?);
        drop(workspace.invoke("open-export-options", &[])?);
        slint::platform::update_timers_and_animations();
        let expected = Value::String(format!("{photo_name}{suffix}").into());
        if workspace.get_property("delivery-kind")? != mode.into()
            || workspace.get_property("delivery-name")? != expected
        {
            return Err(format!("The export draft must match viewer tab {mode}.").into());
        }
        drop(workspace.invoke("delivery-dismiss", &[])?);
        slint::platform::update_timers_and_animations();
    }
    Ok(())
}

/// Verify the affected results and preserve the close intent when another close is requested.
/// # Errors
/// Returns a missing close confirmation or workspace callback error.
fn request_close_with_results(workspace: &ComponentInstance) -> Result<(), Box<dyn Error>> {
    drop(workspace.invoke(
        "project-command",
        &[Value::String("close".into()), 1_i32.into()],
    )?);
    if workspace.get_property("prompt-unsaved-count")? != 2_i32.into() {
        return Err("Two unexported results must be reflected in the leave prompt.".into());
    }
    drop(workspace.invoke("close-request", &[])?);
    if workspace.get_property("prompt")? != Value::String("close-project".into()) {
        return Err("A window close must leave the open workspace confirmation in place.".into());
    }
    Ok(())
}

/// Preserve Retouch delivery while keeping a result-row export tied to the stack.
/// # Errors
/// Returns a routing or worker publication error.
fn exercise_retouch_export_routes(
    workspace: &ComponentInstance,
    receive: &Receiver<Event>,
    folder: &Path,
) -> Result<(), Box<dyn Error>> {
    drop(workspace.invoke("retouch-toggle", &[])?);
    until(receive, || {
        Ok(workspace.get_property("retouch-ready")? == Value::Bool(true))
    })?;
    check_project_options(workspace, receive, folder)?;
    drop(workspace.invoke(
        "retouch-input",
        &[
            Value::String("capture".into()),
            Value::String("".into()),
            1.0_f32.into(),
            0.0_f32.into(),
            0.0_f32.into(),
            1.0_f32.into(),
        ],
    )?);
    until(receive, || {
        Ok(workspace.get_property("retouch-pinned-donor")? != Value::String("".into()))
    })?;
    for action in ["down", "up"] {
        drop(workspace.invoke(
            "retouch-input",
            &[
                Value::String(action.into()),
                Value::String("".into()),
                64.0_f32.into(),
                64.0_f32.into(),
                1.0_f32.into(),
                1.0_f32.into(),
            ],
        )?);
    }
    until(receive, || {
        Ok(workspace.get_property("retouch-undo")? == Value::Bool(true))
    })?;
    drop(workspace.invoke("delivery-open", &[(-1_i32).into()])?);
    if workspace.get_property("delivery-scope")? != Value::String("retouch".into()) {
        return Err("Current export should address the active edited revision.".into());
    }
    let edited = result_name(workspace, 1)?;
    if workspace.get_property("delivery-title")?
        != Value::String(format!("{edited} · Revision 1").into())
    {
        return Err(
            "The edited export needs its original stack identity and exact revision.".into(),
        );
    }
    write_photo(workspace, "retouched")?;
    until(receive, || {
        Ok(workspace.get_property("delivery-busy")? == Value::Bool(false))
    })?;
    let photo = pancake::image_io::decode(&folder.join("retouched.tif"))?;
    let pixels = photo.samples().as_chunks::<3>().0;
    let edited = 64_usize
        .saturating_mul(photo.width())
        .saturating_add(64_usize);
    if photo.sample_encoding() != pancake::image_io::SampleEncoding::U16
        || pixels.get(edited) == pixels.first()
        || workspace.get_property("delivery-revealable")? != Value::Bool(true)
    {
        return Err(
            "The Retouch TIFF should contain the edited pixels at the selected precision.".into(),
        );
    }
    drop(workspace.invoke("delivery-dismiss", &[])?);
    select_retouch_region(workspace, receive)?;
    let kind = 6_i32;
    drop(workspace.invoke("delivery-open-retouch", &[kind.into()])?);
    if workspace.get_property("delivery-revealable")? != false.into() {
        return Err("A new sheet must clear the previous delivery receipt.".into());
    }
    write_retouch_output(workspace, kind, "selection")?;
    until(receive, || {
        Ok(workspace.get_property("delivery-busy")? == false.into())
    })?;
    drop(workspace.invoke("delivery-dismiss", &[])?);
    check_retouch_masks(folder, [photo.width(), photo.height()])?;
    check_retouch_workfile(workspace, receive, folder)?;
    drop(workspace.invoke("retouch-toggle", &[])?);
    drop(workspace.invoke("open-export-options", &[])?);
    if workspace.get_property("delivery-scope")? != Value::String("retouch".into())
        || workspace.get_property("retouch-dirty")? != true.into()
    {
        return Err("Back to Stack lost the edited export or the dirty badge.".into());
    }
    drop(workspace.invoke("delivery-dismiss", &[])?);
    drop(workspace.invoke("delivery-open", &[0_i32.into()])?);
    if workspace.get_property("delivery-title")? != result_name(workspace, 0)?.into() {
        return Err("An explicit result export should address its original stack.".into());
    }
    drop(workspace.invoke("delivery-dismiss", &[])?);
    Ok(())
}

/// Draw a small rectangular selection through the native edit dispatcher.
/// # Errors
/// Returns a callback or editor update error.
fn select_retouch_region(
    workspace: &ComponentInstance,
    receive: &Receiver<Event>,
) -> Result<(), Box<dyn Error>> {
    for (action, tool, coordinate) in [
        ("workspace-tool", "rectangle", 0.0_f32),
        ("down", "", 10.0),
        ("up", "", 13.0),
    ] {
        drop(workspace.invoke(
            "retouch-input",
            &[
                Value::String(action.into()),
                Value::String(tool.into()),
                coordinate.into(),
                coordinate.into(),
                1.0_f32.into(),
                1.0_f32.into(),
            ],
        )?);
    }
    until(receive, || {
        Ok(workspace.get_property("retouch-selection")? == true.into())
    })?;
    Ok(())
}

/// Verify Save updates the previously confirmed project and retains undo history.
/// # Errors
/// Returns a write failure or a mismatching reopened project.
fn check_retouch_workfile(
    workspace: &ComponentInstance,
    receive: &Receiver<Event>,
    folder: &Path,
) -> Result<(), Box<dyn Error>> {
    drop(workspace.invoke("retouch-file", &[Value::String("save-now".into())])?);
    if workspace.get_property("delivery-scope")? != Value::String("project".into()) {
        return Err("The first project save should let the photographer choose a path.".into());
    }
    write_retouch_output(workspace, 7, "editable")?;
    until(receive, || {
        Ok(workspace.get_property("delivery-busy")? == false.into()
            && workspace.get_property("retouch-dirty")? == false.into())
    })?;
    let path = folder.join("editable.pancake");
    let original = std::fs::read(&path)?;

    drop(workspace.invoke("delivery-dismiss", &[])?);
    drop(workspace.invoke(
        "retouch-input",
        &[
            Value::String("mask".into()),
            Value::String("clear".into()),
            0.0_f32.into(),
            0.0_f32.into(),
            0.0_f32.into(),
            1.0_f32.into(),
        ],
    )?);
    until(receive, || {
        Ok(workspace.get_property("retouch-selection")? == false.into())
    })?;
    drop(workspace.invoke("retouch-file", &[Value::String("save-now".into())])?);
    until(receive, || {
        Ok(workspace.get_property("delivery-busy")? == false.into()
            && workspace.get_property("retouch-dirty")? == false.into())
    })?;
    if workspace.get_property("delivery-visible")? != false.into()
        || std::fs::read(&path)? == original
    {
        return Err("An ordinary project save should update its confirmed path.".into());
    }
    let saved = pancake::retouch::Document::open_path_with_sources(&path, None, None)?;
    if saved.selection().is_some() || saved.undo_action() != Some("Clear selection") {
        return Err("The subsequent save did not write the cleared selection.".into());
    }
    drop(workspace.invoke(
        "retouch-input",
        &[
            Value::String("history".into()),
            Value::String("undo".into()),
            0.0_f32.into(),
            0.0_f32.into(),
            0.0_f32.into(),
            1.0_f32.into(),
        ],
    )?);
    until(receive, || {
        Ok(workspace.get_property("retouch-dirty")? == true.into())
    })?;
    Ok(())
}

/// Decode the selection-only PNG and check its original canvas placement.
/// # Errors
/// Returns invalid PNG data or incorrect coverage.
fn check_retouch_masks(folder: &Path, [width, height]: [usize; 2]) -> Result<(), Box<dyn Error>> {
    let crop = pancake::registration::Bounds::new(0, 0, width, height)?;
    let selection =
        pancake::retouch::Mask::read_png(&std::fs::read(folder.join("selection.png"))?, crop)?;
    if selection.at(11, 11) != u16::MAX || selection.at(64, 64) != 0 {
        return Err("Selection export used the wrong committed coverage.".into());
    }
    Ok(())
}

/// The retired portable output remains unavailable in a normal editor.
/// # Errors
/// Returns a callback or stale output option.
fn check_project_options(
    workspace: &ComponentInstance,
    receive: &Receiver<Event>,
    folder: &Path,
) -> Result<(), Box<dyn Error>> {
    drop(workspace.invoke("delivery-open-retouch", &[8_i32.into()])?);
    until(receive, || {
        Ok(workspace.get_property("delivery-busy")? == Value::Bool(false))
    })?;
    if folder.join("portable.pancake").exists()
        || workspace.get_property("delivery-visible")? != Value::Bool(false)
    {
        return Err("The removed portable option must not open a project sheet.".into());
    }
    Ok(())
}

/// Save a Retouch artifact whose encoder has no photo format options.
/// # Errors
/// Returns an invalid workspace callback binding.
fn write_retouch_output(
    workspace: &ComponentInstance,
    kind: i32,
    stem: &str,
) -> Result<(), Box<dyn Error>> {
    drop(workspace.invoke(
        "delivery-save",
        &[
            kind.into(),
            0_i32.into(),
            0_i32.into(),
            95_i32.into(),
            Value::String(stem.into()),
        ],
    )?);
    Ok(())
}

/// Deliver specialist files from a named result while the viewer shows a source.
/// # Errors
/// Returns a shifted result, incorrect diagnostic encoding, or an overwritten draft.
fn exercise_specialist_delivery(
    workspace: &ComponentInstance,
    receive: &Receiver<Event>,
    folder: &Path,
) -> Result<(), Box<dyn Error>> {
    drop(workspace.invoke("delivery-open", &[0_i32.into()])?);
    if workspace.get_property("delivery-title")? != result_name(workspace, 0)?.into() {
        return Err(
            "The export sheet must target the first row while viewing another source.".into(),
        );
    }
    let previous = folder.join("detail-depth.png");
    std::fs::write(&previous, b"prior depth")?;
    slint::platform::update_timers_and_animations();
    workspace.set_property("delivery-speed", 1.25_f32.into())?;
    workspace.set_property("delivery-magnitude", 5.0_f32.into())?;
    workspace.set_property("delivery-pivot", 40.0_f32.into())?;
    for (kind, name) in [
        (1_i32, "detail-depth"),
        (2_i32, "detail-wiggle.aPng"),
        (3_i32, "detail-sources"),
    ] {
        let draft = Value::String(name.into());
        workspace.set_property("delivery-kind", kind.into())?;
        workspace.set_property("delivery-name", draft.clone())?;
        drop(workspace.invoke(
            "delivery-save",
            &[
                kind.into(),
                0_i32.into(),
                0_i32.into(),
                95_i32.into(),
                draft.clone(),
            ],
        )?);
        if kind == 1_i32 {
            drop(workspace.invoke("delivery-collision", &[false.into()])?);
        }
        until(receive, || {
            Ok(workspace.get_property("delivery-busy")? == Value::Bool(false))
        })?;
        let error = workspace.get_property("delivery-error")?;
        if error != Value::String("".into()) {
            return Err(format!("Delivery of {name} failed: {error:?}").into());
        }
        if workspace.get_property("delivery-name")? != draft {
            return Err("A delivery receipt must preserve the editable filename stem.".into());
        }
    }
    let depth = pancake::image_io::decode(&folder.join("detail-depth (2).png"))
        .map_err(|error| format!("Could not decode the retained depth export: {error}"))?;
    let wiggle = std::fs::read(folder.join("detail-wiggle.aPng"))
        .map_err(|error| format!("Could not read the retained Wiggle export: {error}"))?;
    let attribution = pancake::image_io::decode(&folder.join("detail-sources.png"))
        .map_err(|error| format!("Could not decode the retained source attribution: {error}"))?;
    if std::fs::read(previous)? != b"prior depth"
        || depth.sample_encoding() != pancake::image_io::SampleEncoding::U16
        || !wiggle.windows(b"acTL".len()).any(|chunk| chunk == b"acTL")
        || attribution.sample_encoding() != pancake::image_io::SampleEncoding::U16
        || [attribution.width(), attribution.height()] != [depth.width(), depth.height()]
    {
        return Err(
            "Expected 16-bit depth and attribution at the crop size, and a PNG animation.".into(),
        );
    }
    drop(workspace.invoke("delivery-dismiss", &[])?);
    Ok(())
}

/// Confirm one TIFF through the same callback as the shared Slint sheet.
/// # Errors
/// Returns an invalid workspace callback binding.
fn write_photo(workspace: &ComponentInstance, stem: &str) -> Result<(), Box<dyn Error>> {
    let tiff = crate::contract::load()?
        .formats
        .iter()
        .position(|format| format.id == "tiff")
        .ok_or("No TIFF format.")?;
    drop(workspace.invoke(
        "delivery-save",
        &[
            0_i32.into(),
            i32::try_from(tiff)?.into(),
            1_i32.into(),
            95_i32.into(),
            Value::String(stem.into()),
        ],
    )?);
    Ok(())
}

/// A scenario that runs against the native worker and the Slint event loop.
type RetouchExercise =
    fn(&ComponentInstance, &Receiver<Event>, &Path) -> Result<(), Box<dyn Error>>;

/// Resolve the native quickstart path through the same worker and event loop as the app.
/// # Errors
/// Returns a failure from the native editor, export controller, or test harness.
fn retouch_case(exercise: RetouchExercise) -> Result<(), Box<dyn Error>> {
    let adapter = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let receive = preview_events(Offscreen(Rc::downgrade(&adapter), None))?;
    let profile = tempfile::tempdir()?;
    let workspace = open(&adapter, profile.path())?;
    workspace.set_property("device-index", 1_i32.into())?;
    workspace.set_property("alignment-enabled", false.into())?;
    exercise(&workspace, &receive, profile.path())?;
    workspace.hide()?;
    Ok(())
}

/// Start a fixture stack with the given settings and dispatch completion events.
/// # Errors
/// Returns a launch or completion error.
fn stack_for_retouch(
    workspace: &ComponentInstance,
    events: &Receiver<Event>,
) -> Result<(), Box<dyn Error>> {
    drop(workspace.invoke("stack", &[])?);
    until(events, || {
        Ok(workspace.get_property("stack-status")? == Value::String("Stack complete".into()))
    })
}

/// Choose a particular original through the shared Retouch command.
/// # Errors
/// Returns a worker or workspace binding error.
fn choose_retouch_original(
    workspace: &ComponentInstance,
    events: &Receiver<Event>,
) -> Result<(), Box<dyn Error>> {
    drop(workspace.invoke("retouch-toggle", &[])?);
    until(events, || {
        Ok(workspace.get_property("retouch-ready")? == true.into())
    })?;
    drop(workspace.invoke(
        "retouch-input",
        &[
            Value::String("capture".into()),
            Value::String("".into()),
            1.0_f32.into(),
            0.0_f32.into(),
            0.0_f32.into(),
            1.0_f32.into(),
        ],
    )?);
    until(events, || {
        Ok(workspace.get_property("retouch-pinned-donor")? == Value::String("1.png".into()))
    })
}

/// A native source picker must update the actual bitmap without any zoom or resize gesture.
/// # Errors
/// Returns a missing comparison image or stale comparison pixels.
#[test]
fn retouch_native_source_picker_refreshes_pixels() -> Result<(), Box<dyn Error>> {
    run_offscreen_test(|| {
        retouch_case(|window, events, _| {
            stack_for_retouch(window, events)?;
            choose_retouch_original(window, events)?;
            let Value::Image(comparison) = window.get_property("retouch-compare-picture")? else {
                return Err("The comparison pane has no native image.".into());
            };
            let pixels = comparison
                .to_rgba8()
                .ok_or("The comparison image has no pixels.")?;
            if pixels
                .as_slice()
                .first()
                .is_none_or(|pixel| [pixel.r, pixel.g, pixel.b] != [0, 255, 0])
            {
                return Err(
                    "The native caption changed without swapping the original pixels.".into(),
                );
            }
            Ok(())
        })
    })
}

/// Panning after a donor change must reveal the new frame between detail renders.
/// # Errors
/// Returns a missing comparison raster or pixels from the previous donor.
#[test]
fn retouch_native_source_picker_refreshes_the_zoom_fallback() -> Result<(), Box<dyn Error>> {
    run_offscreen_test(|| {
        retouch_case(|window, events, _| {
            stack_for_retouch(window, events)?;
            choose_retouch_original(window, events)?;
            window.set_property(
                "retouch-detail-request",
                Struct::from_iter([
                    ("x".into(), 20_i32.into()),
                    ("y".into(), 20_i32.into()),
                    ("width".into(), 100_i32.into()),
                    ("height".into(), 100_i32.into()),
                ])
                .into(),
            )?;
            drop(window.invoke(
                "retouch-input",
                &[
                    Value::String("capture".into()),
                    Value::String("".into()),
                    0.0_f32.into(),
                    0.0_f32.into(),
                    0.0_f32.into(),
                    2.0_f32.into(),
                ],
            )?);
            until(events, || {
                Ok(window.get_property("retouch-pinned-donor")? == Value::String("0.png".into()))
            })?;
            for slot in ["retouch-compare-picture", "retouch-compare-detail"] {
                let Value::Image(image) = window.get_property(slot)? else {
                    return Err(format!("Missing {slot}.").into());
                };
                let pixels = image.to_rgba8().ok_or("Missing comparison pixels.")?;
                if pixels
                    .as_slice()
                    .first()
                    .is_none_or(|pixel| [pixel.r, pixel.g, pixel.b] != [255, 0, 0])
                {
                    return Err(format!("{slot} shows the previous donor.").into());
                }
            }
            Ok(())
        })
    })
}

/// A deleted result cannot change which result identifies a Retouch export.
/// # Errors
/// Returns a stale export title or destination suggestion.
#[test]
fn retouch_native_export_keeps_its_identity_after_result_deletion() -> Result<(), Box<dyn Error>> {
    run_offscreen_test(|| {
        retouch_case(|window, events, _| {
            stack_for_retouch(window, events)?;
            stack_for_retouch(window, events)?;
            window.set_property("method-index", 1_i32.into())?;
            stack_for_retouch(window, events)?;
            let kept = result_name(window, 1)?;
            drop(window.invoke(
                "project-command",
                &[Value::String("delete-result".into()), 0_i32.into()],
            )?);
            drop(window.invoke("select-result", &[0_i32.into()])?);
            drop(window.invoke("retouch-toggle", &[])?);
            until(events, || {
                Ok(window.get_property("retouch-ready")? == true.into())
            })?;
            drop(window.invoke("delivery-open-retouch", &[0_i32.into()])?);
            let stem = pancake_workspace::delivery::render_stem(Path::new("0.png"), &kept);
            if window.get_property("delivery-title")?
                != Value::String(format!("{kept} · Revision 0").into())
                || window.get_property("delivery-name")?
                    != Value::String(format!("{stem}-retouched").into())
            {
                return Err(format!(
                    "Export named a different result: {:?}",
                    window.get_property("delivery-title")?
                )
                .into());
            }
            Ok(())
        })
    })
}

/// Read the recorded name of a retained render.
/// # Errors
/// Returns an invalid binding or a missing render.
fn result_name(window: &ComponentInstance, index: usize) -> Result<SharedString, Box<dyn Error>> {
    let results =
        pancake_workspace::presentation::value::<ModelRc<SharedString>>(window, "results")?;
    results
        .row_data(index)
        .ok_or_else(|| "Missing retained result.".into())
}
