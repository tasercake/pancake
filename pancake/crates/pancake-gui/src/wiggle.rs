//! Render one full-size frame at a time away from the desktop event loop.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;

use pancake::image_io::RgbImage;
use pancake::job::StackResult;
use pancake::registration::Bounds;
use pancake::result_view::{Scene, Wiggle};
use slint::{ComponentHandle as _, Image, Rgba8Pixel, SharedPixelBuffer, Weak};
use slint_interpreter::ComponentInstance;

use super::{preview::effect_raster, show_error};

/// Requests are produced on the UI thread and completed through its event queue.
#[derive(Debug)]
pub(super) struct WiggleFrames {
    /// An empty request invalidates the worker's prepared color raster.
    requests: mpsc::Sender<Option<Frame>>,
    /// Shared delivery state for this workspace.
    delivery: Arc<Delivery>,
}

/// The result frame and crop remain alive until the active render completes.
#[derive(Debug)]
struct Frame {
    /// Current view revision at submission.
    revision: u64,
    /// Original result and its estimated depth.
    stack: Arc<StackResult>,
    /// Optional exact manual crop selected for display.
    crop: Option<(Bounds, Arc<RgbImage>)>,
    /// Phase, motion magnitude and pivot.
    view: Wiggle,
}

/// Prevent stale publication and limit expensive work to one frame in flight.
#[derive(Debug, Default)]
struct Delivery {
    /// Revision of the active animation.
    revision: AtomicU64,
    /// Holds until the UI consumes or discards the completed frame.
    busy: AtomicBool,
}

impl WiggleFrames {
    /// Attach a worker to the lifetime of the workspace.
    ///
    /// # Errors
    ///
    /// Returns a thread startup error.
    pub(super) fn new(window: &ComponentInstance) -> std::io::Result<Self> {
        let (requests, incoming) = mpsc::channel();
        let delivery = Arc::new(Delivery::default());
        let pending = Arc::clone(&delivery);
        let window = window.as_weak();
        let _worker = thread::Builder::new()
            .name("pancake-wiggle".into())
            .spawn(move || render_requests(&incoming, &pending, &window))?;
        Ok(Self { requests, delivery })
    }

    /// Stop publication from the previous view and release its prepared scene.
    pub(super) fn reset(&self) {
        let _previous = self.delivery.revision.fetch_add(1, Ordering::AcqRel);
        let _closed = self.requests.send(None);
    }

    /// Animation ticks skip work while a frame is already in flight.
    pub(super) fn busy(&self) -> bool {
        self.delivery.busy.load(Ordering::Acquire)
    }

    /// Request a frame only when the previous one has been consumed.
    ///
    /// # Errors
    ///
    /// Returns a disconnected renderer error.
    pub(super) fn request(
        &self,
        stack: Arc<StackResult>,
        crop: Option<(Bounds, Arc<RgbImage>)>,
        view: Wiggle,
    ) -> Result<(), String> {
        if self.delivery.busy.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        let frame = Frame {
            revision: self.delivery.revision.load(Ordering::Acquire),
            stack,
            crop,
            view,
        };
        if self.requests.send(Some(frame)).is_err() {
            self.delivery.busy.store(false, Ordering::Release);
            return Err("The wiggle renderer is unavailable.".into());
        }
        Ok(())
    }
}

/// Draw work in order and push each accepted raster to Slint.
fn render_requests(
    incoming: &mpsc::Receiver<Option<Frame>>,
    delivery: &Arc<Delivery>,
    window: &Weak<ComponentInstance>,
) {
    let mut scene = None;
    while let Ok(request) = incoming.recv() {
        let Some(frame) = request else {
            scene = None;
            continue;
        };
        if frame.revision != delivery.revision.load(Ordering::Acquire) {
            delivery.busy.store(false, Ordering::Release);
            continue;
        }
        let raster = render(&mut scene, &frame);
        let completion = Arc::clone(delivery);
        let posted = window.upgrade_in_event_loop(move |window| {
            completion.busy.store(false, Ordering::Release);
            if frame.revision == completion.revision.load(Ordering::Acquire) {
                publish(&window, raster);
            }
        });
        if posted.is_err() {
            delivery.busy.store(false, Ordering::Release);
            break;
        }
    }
}

/// Reuse native-size color for consecutive frames of the same animation.
///
/// # Errors
///
/// Returns unavailable depth, geometry or raster allocation errors.
fn render(
    cached: &mut Option<(u64, Scene)>,
    frame: &Frame,
) -> Result<SharedPixelBuffer<Rgba8Pixel>, String> {
    if cached
        .as_ref()
        .is_none_or(|(revision, _)| *revision != frame.revision)
    {
        let depth = frame
            .stack
            .depth()
            .ok_or("No depth estimate is available.")?;
        let (bounds, image) = frame.crop.as_ref().map_or_else(
            || (frame.stack.crop(), frame.stack.image()),
            |(bounds, image)| (*bounds, image.as_ref()),
        );
        *cached = Some((frame.revision, depth.scene(image, bounds)?));
    }
    let (_, scene) = cached.as_ref().ok_or("The wiggle scene is unavailable.")?;
    effect_raster(scene.dimensions(), &scene.wiggle(frame.view)?)
}

/// Update only the preview pixels, or restore the stack if rendering fails.
fn publish(window: &ComponentInstance, raster: Result<SharedPixelBuffer<Rgba8Pixel>, String>) {
    let result = raster.and_then(|raster| {
        window
            .set_property("preview", Image::from_rgba8(raster).into())
            .map_err(|error| error.to_string())
    });
    if let Err(error) = result {
        let _restored = window.invoke("select-result-view", &[0_i32.into()]);
        show_error(window, &error);
    }
}
