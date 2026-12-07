//! Shared live preview and inspection behavior, independent of worker transport.

use std::time::Duration;
#[cfg(not(target_family = "wasm"))]
use std::time::Instant;
#[cfg(target_family = "wasm")]
use web_time::Instant;

use pancake::config::JobSettings;
use pancake_ui::{LiveAction, LiveMode, live_action, live_preview_ready};
use slint::Image;
use slint_interpreter::ComponentInstance;

use crate::contract;
use crate::presentation::{self, UiResult, text};

/// Workspace selection to restore after a cancelled or failed stack.
#[derive(Clone, Copy, Debug)]
pub enum PreviousView {
    /// An original source.
    Source(usize),
    /// A retained result.
    Result(usize),
    /// The viewer had no selection.
    Empty,
}

/// Selection changes that require the host to supply another raster.
#[derive(Clone, Copy, Debug)]
pub enum Navigation {
    /// The current raster is sufficient.
    Stay,
    /// Restore the previously displayed source or result.
    Restore(PreviousView),
    /// Reveal the finished result and leave live preview.
    Finish(usize),
}

/// One bounded image from the renderer-independent stack job.
#[derive(Debug)]
pub struct Frame {
    /// Renderer image already sampled for the current viewport.
    pub image: Image,
    /// Original canvas size in pixels.
    pub size: [u32; 2],
    /// Caption calculated by the shared pipeline.
    pub caption: String,
}

/// One live session, including the image held during inspection.
#[derive(Debug)]
pub struct LiveView {
    /// Monotone start time read only when a worker publishes progress.
    started: Instant,
    /// Settings admitted by the host for this job generation.
    pub settings: JobSettings,
    /// Controls presentation independently of the active job.
    pub mode: LiveMode,
    /// Original selection restored on failure.
    pub previous: PreviousView,
    /// Result ready to show when an inspection ends.
    pub finished: Option<usize>,
    /// Most recently delivered display sample.
    latest: Option<Frame>,
    /// Caption belonging to the image currently painted.
    shown: Option<String>,
}

impl LiveView {
    /// Begin following the stack, clearing a prior comparison.
    /// # Errors
    /// Returns an invalid workspace binding.
    pub fn begin(
        window: &ComponentInstance,
        previous: PreviousView,
        settings: JobSettings,
    ) -> UiResult<Self> {
        presentation::live_mode(window, Some(LiveMode::Follow))?;
        presentation::close_inspection(window)?;
        window.set_property("compare", false.into())?;
        text(
            window,
            "live-caption",
            contract::load()?.label("waiting_preview")?,
        )?;
        Ok(Self {
            started: Instant::now(),
            settings,
            previous,
            mode: LiveMode::Follow,
            latest: None,
            shown: None,
            finished: None,
        })
    }

    /// Time elapsed when the current worker update arrived.
    #[must_use]
    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    /// Publish a frame while following, keeping one pending image when held.
    /// # Errors
    /// Returns a Slint binding or viewer dimension error.
    pub fn update(&mut self, window: &ComponentInstance, frame: Frame) -> UiResult {
        self.latest = Some(frame);
        self.refresh(window)
    }

    /// Present a complete, bounded composite, allowing the same fit-only view on both hosts.
    /// # Errors
    /// Returns a raster or workspace binding error.
    fn refresh(&mut self, window: &ComponentInstance) -> UiResult {
        if self.mode != LiveMode::Follow {
            return Ok(());
        }
        if let Some(frame) = &self.latest {
            let sample = frame.image.size();
            let [width, height] = frame.size;
            if live_preview_ready(sample.width, sample.height, width, height) {
                window.set_property("live-picture", frame.image.clone().into())?;
                window.set_property("live-width", width.into())?;
                window.set_property("live-height", height.into())?;
                text(window, "live-caption", &frame.caption)?;
                self.shown = Some(frame.caption.clone());
            }
        }
        Ok(())
    }

    /// Keep held pixels visible after the final result arrives.
    /// # Errors
    /// Returns an invalid finished-state binding.
    pub fn defer_finished(&mut self, window: &ComponentInstance, index: usize) -> UiResult<bool> {
        if self.mode == LiveMode::Follow {
            return Ok(false);
        }
        self.finished = Some(index);
        self.latest = None;
        window.set_property("live-finished", true.into())?;
        Ok(true)
    }

    /// Pin an original while the numerical job continues.
    /// # Errors
    /// Returns an invalid view binding.
    pub fn inspect_source(&mut self, window: &ComponentInstance, name: &str) -> UiResult {
        self.set_mode(window, LiveMode::Inspect)?;
        text(window, "live-caption", &format!("Pinned · {name}"))
    }

    /// View an earlier result without affecting the active generation.
    /// # Errors
    /// Returns an invalid copy or view binding.
    pub fn inspect_result(&mut self, window: &ComponentInstance) -> UiResult {
        self.set_mode(window, LiveMode::Inspect)?;
        text(
            window,
            "live-caption",
            contract::load()?.label("viewing_retained")?,
        )
    }

    /// Freeze the displayed frame, resume following, or reveal the finished result.
    /// # Errors
    /// Returns an invalid live state or workspace binding.
    pub fn action(&mut self, window: &ComponentInstance) -> UiResult<Navigation> {
        match live_action(self.mode, self.shown.is_some(), self.finished.is_some()) {
            LiveAction::Wait => {}
            LiveAction::Hold => {
                let shown = self.shown.as_deref().ok_or("No live frame is available.")?;
                text(window, "live-caption", &format!("Held · {shown}"))?;
                self.set_mode(window, LiveMode::Hold)?;
            }
            LiveAction::Follow => {
                self.set_mode(window, LiveMode::Follow)?;
                if self.latest.is_some() {
                    self.refresh(window)?;
                } else {
                    text(
                        window,
                        "live-caption",
                        contract::load()?.label("waiting_preview")?,
                    )?;
                    return Ok(Navigation::Restore(self.previous));
                }
            }
            LiveAction::Finish => {
                return Ok(Navigation::Finish(
                    self.finished.ok_or("No finished stack is available.")?,
                ));
            }
        }
        Ok(Navigation::Stay)
    }

    /// Observe a new presentation mode while the job continues independently.
    /// # Errors
    /// Returns an invalid Slint binding.
    fn set_mode(&mut self, window: &ComponentInstance, mode: LiveMode) -> UiResult {
        self.mode = mode;
        presentation::live_mode(window, Some(mode))
    }
}
