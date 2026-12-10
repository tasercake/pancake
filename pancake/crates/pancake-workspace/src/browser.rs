//! Bind the shared Slint window to Chromium's canvas and event loop.

use std::{cell::RefCell, fmt, rc::Rc};

use crate::presentation::UiResult;
use i_slint_core::window::WindowInner;
use js_sys::Function;
use slint::platform::{Key, WindowEvent, WindowEventDispatchResult};
use slint::{ComponentHandle, LogicalSize};
use slint_interpreter::{ComponentInstance, Value};
use wasm_bindgen::prelude::*;
// The async BrowserView::open export uses this crate through the wasm-bindgen macro.
use wasm_bindgen_futures as _;
use web_sys::KeyboardEvent;

use crate::shortcuts::{self, Modifiers, interactive_popups};

mod accessibility;
mod previews;
mod session;

/// The live workspace held by the browser host for the lifetime of the page.
#[wasm_bindgen]
pub struct BrowserView {
    /// The same component instance displayed by the desktop.
    window: ComponentInstance,
    /// The browser projects these Slint items into its accessibility tree.
    access: Rc<accessibility::Bridge>,
    /// Session state controlled through the same Slint callbacks as desktop.
    session: Rc<RefCell<session::Session>>,
}

impl fmt::Debug for BrowserView {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("BrowserView")
            .finish_non_exhaustive()
    }
}

#[wasm_bindgen]
impl BrowserView {
    /// Create the workspace, show it in the canvas, and start receiving window events.
    /// # Errors
    /// Returns a renderer, compiler, binding, or event loop failure.
    #[expect(
        clippy::unused_async,
        reason = "keep the promise-returning browser binding"
    )]
    #[expect(
        clippy::unused_async_trait_impl,
        reason = "wasm-bindgen uses the async signature for the existing JS promise API"
    )]
    pub async fn open(
        publish_accessibility: Function,
        dispatch: Function,
        stored_theme: &str,
        stored_accent: &str,
        width: f32,
        height: f32,
        wordmark_url: String,
    ) -> Result<Self, JsValue> {
        let platform = i_slint_backend_winit::Backend::builder()
            .with_renderer_name("femtovg")
            .with_spawn_event_loop(true)
            .build()
            .map_err(js_error)?;
        slint::platform::set_platform(Box::new(platform)).map_err(js_error)?;
        crate::branding::register_fonts().map_err(js_error)?;
        let window = crate::create().map_err(js_error)?;
        window
            .set_property("native-menu-bar", false.into())
            .map_err(js_error)?;
        let view = window.as_weak();
        window
            .set_callback("load-about-wordmark", move |_| {
                if let Some(window) = view.upgrade()
                    && let Ok(image) = i_slint_core::graphics::load_as_html_image(&wordmark_url)
                {
                    let _installed = window.set_property("wordmark", image.into());
                }
                Value::Void
            })
            .map_err(js_error)?;
        let session = session::Session::attach(&window, dispatch, stored_theme, stored_accent)
            .map_err(js_error)?;
        let access =
            accessibility::Bridge::attach(&window, publish_accessibility).map_err(js_error)?;
        window.window().set_size(LogicalSize::new(width, height));
        window.show().map_err(js_error)?;
        slint::run_event_loop().map_err(js_error)?;
        Ok(Self {
            window,
            access,
            session,
        })
    }

    /// Give Slint the current dimensions of its browser container.
    pub fn resize(&self, width: f32, height: f32) {
        self.window
            .window()
            .set_size(LogicalSize::new(width, height));
    }

    /// Request a frame and notify the host once its commands have been submitted.
    ///
    /// The browser host calls this once after sizing and restoring the workspace.
    pub fn notify_first_frame(&self, notify: Function) {
        self.access.notify_after_frame(notify);
        self.window.window().request_redraw();
    }

    /// Forward an assistive-technology action to its current Slint item.
    #[must_use]
    pub fn accessibility_action(&self, node: u32, action: &str, value: &str) -> bool {
        self.access
            .action(self.window.window(), node, action, value)
    }

    /// Pass the browser's actual pen pressure and distinguish touch from painting.
    pub fn retouch_pointer(&self, pressure: f32, touch: bool) {
        let _pressure = self
            .window
            .set_property("retouch-pressure", pressure.clamp(0.0, 1.0).into());
        let _touch = self.window.set_property("retouch-touch-pan", touch.into());
    }

    /// Send browser key presses to the same app-wide bindings as the native window.
    #[must_use]
    pub fn shortcut_key(&self, event: &KeyboardEvent, editing: Option<bool>) -> bool {
        if event.is_composing() {
            return false;
        }
        let mut modifiers = Modifiers::empty();
        modifiers.set(Modifiers::CONTROL, event.ctrl_key());
        modifiers.set(Modifiers::META, event.meta_key());
        modifiers.set(Modifiers::ALT, event.alt_key());
        modifiers.set(Modifiers::SHIFT, event.shift_key());
        shortcuts::pressed(
            &self.window,
            &event.key(),
            modifiers,
            event.repeat(),
            editing,
        )
    }

    /// Route keys requiring Slint-specific behavior through its own handlers.
    #[must_use]
    pub fn accessibility_key(&self, key: &str) -> bool {
        let key = match key {
            "Escape" => Key::Escape,
            "Enter" => Key::Return,
            " " => Key::Space,
            "Home" => Key::Home,
            "End" => Key::End,
            "ArrowLeft" => Key::LeftArrow,
            "ArrowRight" => Key::RightArrow,
            "ArrowUp" => Key::UpArrow,
            "ArrowDown" => Key::DownArrow,
            "PageUp" => Key::PageUp,
            "PageDown" => Key::PageDown,
            _ => return false,
        };
        let window = self.window.window();
        if key == Key::Escape
            && interactive_popups(&WindowInner::from_pub(window).active_popups())
                .next()
                .is_none()
        {
            return self
                .window
                .invoke("dismiss-active", &[])
                .ok()
                .and_then(|result| bool::try_from(result).ok())
                .unwrap_or(false);
        }
        let pressed =
            window.dispatch_event_with_result(WindowEvent::KeyPressed { text: key.into() });
        let _released =
            window.dispatch_event_with_result(WindowEvent::KeyReleased { text: key.into() });
        matches!(pressed, Ok(WindowEventDispatchResult::Accepted))
    }

    /// Deliver a worker or file-adapter event and its optional transferred raster.
    /// # Errors
    /// Returns an invalid event or an unavailable workspace binding.
    pub fn receive(&self, event: &str, pixels: &[u8]) -> Result<bool, JsValue> {
        let result =
            self.session
                .try_borrow_mut()
                .map_err(js_error)?
                .receive(&self.window, event, pixels);
        match result {
            Ok(value) => Ok(value),
            Err(error) => {
                crate::presentation::text(&self.window, "error-message", &error.to_string())
                    .map_err(js_error)?;
                Ok(false)
            }
        }
    }
}

/// Advance the funding prompt's counter while the browser holds its profile lock.
/// # Errors
/// Returns a malformed persisted counter.
#[wasm_bindgen]
pub fn sponsor_completion(previous: &str) -> Result<u8, JsValue> {
    let threshold = crate::contract::load().map_err(js_error)?.sponsor.threshold;
    pancake_ui::sponsor_next(previous, threshold).map_err(js_error)
}

/// Send a recoverable Slint failure to the browser.
fn js_error(error: impl fmt::Display) -> JsValue {
    let message = error.to_string();
    drop(error);
    JsValue::from_str(&message)
}

/// Request one browser capability or worker operation.
///
/// # Errors
/// Returns a host-side dispatch failure.
fn send(host: &Function, message: &serde_json::Value) -> UiResult {
    let _sent = host
        .call1(&JsValue::NULL, &JsValue::from_str(&message.to_string()))
        .map_err(|error| error.as_string().unwrap_or_else(|| format!("{error:?}")))?;
    Ok(())
}
