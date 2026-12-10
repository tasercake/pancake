//! Presentation and retention of worker-owned stacks.

use std::collections::BTreeMap;
use std::time::Duration;

use js_sys::Function;
use pancake::config::{AlignmentCorrection, DevicePreference, JobSettings};
use pancake::job::StackReview;
use serde::Deserialize;
use serde_json::{Value as Json, json};
use slint::{Image, SharedString};
use slint_interpreter::ComponentInstance;
use web_time::Instant;

use super::super::previews::{Picture, Sample, rgba};
use super::super::send;
use super::Source;
use crate::alignment_review::{self, Review, Source as ReviewSource};
use crate::contract;
use crate::delivery::result_label;
use crate::live::{Frame, LiveView, Navigation, PreviousView};
use crate::presentation::{self as view, Geometry, UiResult, text, value, viewport};

mod delivery;
use delivery::{Delivery, Kind, Receipt};
pub(super) use delivery::{DeliveryOutcome, Next};

/// Bind a browser raster reply to the exact current alignment request.
/// # Errors
/// Returns a workspace binding error while reporting a failed dispatch.
fn dispatch_alignment(
    window: &ComponentInstance,
    host: &Function,
    request: &alignment_review::Request<'_, u32>,
) -> UiResult {
    if let Err(error) = send(
        host,
        &json!({
            "type": "alignment-preview", "id": request.id,
            "file": request.file, "sample": request.sample,
        }),
    ) {
        alignment_review::deliver(window, request.id, Err(error.to_string()))?;
    }
    Ok(())
}

/// A generation admitted by the shared job engine.
#[derive(Debug)]
struct Generation {
    /// Identity announced by the browser worker.
    id: u32,
    /// Display name of the selected method.
    label: SharedString,
    /// Immutable original metadata in processing order.
    originals: Vec<Source>,
    /// Current catalog ordinals for the sources included in this request.
    indices: Vec<usize>,
    /// Describes the actual mode if this generation was an alignment preview.
    review_mode: Option<&'static str>,
    /// Delivery policy fixed when the render was submitted.
    review_policy: pancake::config::ReviewPolicy,
}

/// The exact destination of a confirmed manual shift.
#[derive(Debug)]
pub(super) enum ShiftAction {
    /// Update the visible bracket before making its first render.
    Next(AlignmentCorrection),
    /// Reuse another result's applied geometry in a new variant.
    Render {
        /// Worker generation of the compared result.
        id: u32,
        /// Maps for the new variant.
        report: Box<StackReview>,
    },
}

/// A stack whose linear pixels and source geometry remain in the worker.
#[derive(Debug)]
pub(super) struct Retained {
    /// The request that produced the result.
    generation: Generation,
    /// Crop and canvas coordinates.
    geometry: Geometry,
    /// Whether the retained source color space has an embedded profile.
    embedded_profile: bool,
    /// Registration evidence of this retained result.
    review: Option<StackReview>,
    /// Confirmed destinations and the latest unconfirmed request for each artifact.
    receipts: BTreeMap<Kind, Vec<Receipt>>,
}

/// Browser results and in-flight request identities.
#[derive(Debug, Default)]
pub(super) struct Jobs {
    /// Monotone sequence shared by this session's operations.
    next: u32,
    /// The outstanding numerical stack.
    active: Option<Generation>,
    /// Active or pinned live preview.
    live: Option<LiveView>,
    /// Exact report behind the optional alignment comparison.
    review: Option<Review<u32>>,
    /// Immutable retained results in insertion order.
    results: Vec<Retained>,
    /// Most recently obtained stacked display image.
    display: Option<(usize, Picture)>,
    /// Pending stack preview and physical viewport.
    preview: Option<(u32, usize, [u32; 2])>,
    /// Pending diagnostic raster, its result index, and its mode.
    effect: Option<(u32, usize, i32)>,
    /// Time and phase of the previous Wiggle frame.
    orbit: Option<(Instant, f32)>,
    /// Most recent result viewed, even when a source is now selected.
    preferred_result: Option<usize>,
    /// Pending export requests and profile preferences.
    delivery: Delivery,
}

/// Recognized worker replies. Browser capability events use a separate receiver.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
enum Reply {
    /// Acknowledged numerical job status and control availability.
    JobState {
        /// Identity of the worker request or generation.
        id: u32,
        /// The job engine's current workspace presentation.
        snapshot: Json,
    },
    /// Viewport-size image computed during a blend.
    #[serde(rename_all = "camelCase")]
    LivePreview {
        /// Identity of the worker request or generation.
        id: u32,
        /// Original geometry associated with these samples.
        geometry: Geometry,
        /// Width of the transferred RGBA raster.
        preview_width: u32,
        /// Height of the transferred RGBA raster.
        preview_height: u32,
        /// Text calculated by the shared job engine.
        caption: String,
    },
    /// The worker retained a newly finished full-precision stack.
    Result {
        /// Identity of the worker request or generation.
        id: u32,
        /// Original and sampled dimensions for these display pixels.
        #[serde(flatten)]
        sample: Sample,
        /// Whether compatible fused-image encoders preserve an embedded profile.
        #[serde(default, rename = "embeddedProfile")]
        embedded_profile: bool,
        /// Registration of the exact result, if reported by the worker.
        #[serde(default)]
        review: Option<StackReview>,
    },
    /// Preflight completed without retaining a fused image.
    FrameReview {
        /// Identity of the reviewing generation.
        id: u32,
        /// Registration findings in processing order.
        review: StackReview,
    },
    /// Two display rasters for the exact latest comparison request.
    AlignmentPreview {
        /// Workspace preview request serial.
        id: i32,
        /// Sample raster width.
        #[serde(rename = "previewWidth")]
        width: u32,
        /// Sample raster height.
        #[serde(rename = "previewHeight")]
        height: u32,
    },
    /// The original could not be used to build the comparison.
    AlignmentPreviewError {
        /// Workspace preview request serial.
        id: i32,
        /// Filename or decoder diagnostic.
        message: String,
    },
    /// An updated display sample for an already retained stack.
    ResultPreview {
        /// Identity of the worker request or generation.
        id: u32,
        /// Original and sampled dimensions for these display pixels.
        #[serde(flatten)]
        sample: Sample,
    },
    /// Depth or Wiggle samples in original crop coordinates.
    ResultEffect {
        /// Identity of the worker request or generation.
        id: u32,
        /// Width of the diagnostic raster.
        width: u32,
        /// Height of the diagnostic raster.
        height: u32,
    },
    /// The worker could not resample a retained stack.
    ResultPreviewError {
        /// Identity of the worker request or generation.
        id: u32,
        /// Operation status or diagnostic.
        message: String,
    },
    /// A diagnostic raster could not be constructed.
    ResultEffectError {
        /// Identity of the worker request or generation.
        id: u32,
        /// Operation status or diagnostic.
        message: String,
    },
    /// The worker cleaned up the cancelled generation.
    Cancelled {
        /// Identity of the worker request or generation.
        id: u32,
    },
    /// The worker could not complete or retain the stack.
    StackError {
        /// Identity of the worker request or generation.
        id: u32,
        /// Operation status or diagnostic.
        message: String,
        /// A device or browser input limit can be avoided through desktop CPU processing.
        #[serde(default, rename = "needsDesktop")]
        needs_desktop: bool,
    },
    /// An attempted job control failed.
    ControlError {
        /// Identity of the worker request or generation.
        id: u32,
        /// Operation status or diagnostic.
        message: String,
    },
    /// Capability or protocol event handled outside stack presentation.
    #[serde(other)]
    Ignore,
}

impl Jobs {
    /// Start the original job from the same settings model used on desktop.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    pub(super) fn start(
        &mut self,
        window: &ComponentInstance,
        host: &Function,
        sources: &[Source],
        check_frames: bool,
    ) -> UiResult {
        self.start_with(window, host, sources, check_frames, None)
    }

    /// Submit an immutable recipe through the normal browser worker.
    /// # Errors
    /// Returns a rejected setting, unavailable worker or Slint binding error.
    pub(super) fn start_with(
        &mut self,
        window: &ComponentInstance,
        host: &Function,
        sources: &[Source],
        check_frames: bool,
        frozen: Option<(JobSettings, Option<&pancake::project::RenderReplay>)>,
    ) -> UiResult {
        if self.active.is_some()
            || value::<bool>(window, "batch-busy")?
            || self.delivery.busy()
            || sources
                .iter()
                .filter(|source| !source.excluded)
                .take(2)
                .count()
                < 2
            || !value::<bool>(window, "compute-ready")?
            || value::<bool>(window, "host-busy")?
        {
            return Ok(());
        }
        let (mut settings, replay) = frozen.map_or_else(
            || view::settings(window, DevicePreference::Gpu).map(|settings| (settings, None)),
            Ok,
        )?;
        settings.check_frames = check_frames;
        if check_frames {
            settings.alignment_correction = None;
        }
        settings.validate()?;
        let contract = contract::load()?;
        let method = contract.method(settings.method)?;
        if let Some(finished) = self.live.as_ref().and_then(|live| live.finished) {
            let _previous = self.leave_live(window)?;
            self.show_result(window, host, finished)?;
        }
        let id = self.request_id()?;
        let (indices, originals): (Vec<_>, Vec<_>) = sources
            .iter()
            .enumerate()
            .filter(|(_, source)| !source.excluded)
            .map(|(index, source)| (index, source.clone()))
            .unzip();
        let files: Vec<_> = originals.iter().map(|source| source.id).collect();
        let previous = if let Some(index) = Self::selection(window, "selected-result")? {
            PreviousView::Result(index)
        } else {
            Self::selection(window, "selected-source")?
                .map_or(PreviousView::Empty, PreviousView::Source)
        };
        self.clear_effect(host)?;
        self.review = None;
        window.set_property("review-open", false.into())?;
        text(window, "desktop-handoff-note", "")?;
        Self::dispatch_stack(host, id, &files, settings, false, replay)?;
        self.active = Some(Generation {
            id,
            label: method.label.as_str().into(),
            originals,
            indices,
            review_mode: check_frames.then_some(view::review_mode(settings.alignment)),
            review_policy: settings.review_policy,
        });
        window.set_property("review-running", check_frames.into())?;
        if !check_frames {
            self.live = Some(LiveView::begin(window, previous, settings)?);
        }
        view::job_status(
            window,
            &json!({"status": "Preparing stack…", "total": sources.len(), "can_cancel": true}),
            Duration::ZERO,
        )?;
        text(window, "error-message", "")?;
        window.set_property("running", true.into())?;
        Ok(())
    }

    /// Submit one immutable stack, with live viewer pixels only for foreground work.
    /// # Errors
    /// Returns a worker dispatch error.
    pub(super) fn dispatch_stack(
        host: &Function,
        id: u32,
        files: &[u32],
        settings: JobSettings,
        background: bool,
        replay: Option<&pancake::project::RenderReplay>,
    ) -> UiResult {
        send(
            host,
            &json!({
                "type": "stack", "id": id, "files": files, "background": background,
                "settings": settings, "replay": replay,
            }),
        )
    }

    /// Send an engine control without predicting the worker's response.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    pub(super) fn control(&self, host: &Function, action: &str) -> UiResult {
        if let Some(job) = &self.active {
            send(host, &json!({ "type": action, "id": job.id }))?;
        }
        Ok(())
    }

    /// Apply replies only to the operation and view that requested them.
    /// # Errors
    /// Returns an invalid worker reply, raster, or Slint binding.
    pub(super) fn receive(
        &mut self,
        window: &ComponentInstance,
        host: &Function,
        event: &str,
        bytes: &[u8],
    ) -> UiResult<Option<PreviousView>> {
        match serde_json::from_str(event)? {
            Reply::JobState { id, snapshot } if self.is_active(id) => {
                let elapsed = self.live.as_ref().map_or(Duration::ZERO, LiveView::elapsed);
                view::job_status(window, &snapshot, elapsed)?;
                let ordinal: i32 = value(window, "working-frame")?;
                if let Some(index) = self
                    .active
                    .as_ref()
                    .and_then(|job| job.indices.get(usize::try_from(ordinal).ok()?))
                {
                    window.set_property("working-frame", i32::try_from(*index)?.into())?;
                }
            }
            Reply::LivePreview {
                id,
                geometry,
                preview_width,
                preview_height,
                caption,
            } if self.is_active(id) => {
                send(host, &json!({ "type": "live-preview-received", "id": id }))?;
                if let Some(live) = &mut self.live {
                    live.update(
                        window,
                        Frame {
                            image: rgba(bytes, preview_width, preview_height)?,
                            size: [geometry.width, geometry.height],
                            caption,
                        },
                    )?;
                }
            }
            Reply::Result {
                id,
                sample,
                embedded_profile,
                review,
            } if self.is_active(id) => {
                let outcome = Picture::decode(bytes, sample);
                match outcome {
                    Ok(picture) => {
                        self.complete(
                            window,
                            host,
                            sample.geometry,
                            embedded_profile,
                            picture,
                            review,
                        )?;
                    }
                    Err(error) => return self.stack_failed(window, &error.to_string()),
                }
            }
            Reply::FrameReview { id, review } if self.is_active(id) => {
                self.show_frame_review(window, host, review)?;
            }
            Reply::Cancelled { id } if self.is_active(id) => {
                let label = if value::<bool>(window, "review-running")? {
                    "Alignment preview cancelled"
                } else {
                    "Stack cancelled"
                };
                text(window, "stack-status", label)?;
                return self.abort(window);
            }
            Reply::StackError {
                id,
                message,
                needs_desktop,
            } if self.is_active(id) => {
                if needs_desktop {
                    text(window, "stack-status", "Desktop needed for this stack")?;
                    text(window, "desktop-handoff-note", &message)?;
                    return self.abort(window);
                }
                return self.stack_failed(window, &message);
            }
            Reply::ControlError { id, message } if self.is_active(id) => {
                text(window, "error-message", &message)?;
            }
            reply => self.receive_display(window, host, reply, bytes)?,
        }
        Ok(None)
    }

    /// Commit display-only replies independently of the running stack.
    /// # Errors
    /// Returns malformed raster bytes or a workspace binding error.
    fn receive_display(
        &mut self,
        window: &ComponentInstance,
        host: &Function,
        reply: Reply,
        bytes: &[u8],
    ) -> UiResult {
        match reply {
            Reply::AlignmentPreview { id, width, height }
                if alignment_review::accepts(window, id)? =>
            {
                let pictures = bytes
                    .split_at_checked(bytes.len() / 2)
                    .ok_or("Missing alignment preview.")
                    .map_err(Into::into)
                    .and_then(|(before, aligned)| -> UiResult<_> {
                        Ok([rgba(before, width, height)?, rgba(aligned, width, height)?])
                    });
                alignment_review::deliver(window, id, pictures.map_err(|error| error.to_string()))?;
            }
            Reply::AlignmentPreviewError { id, message } => {
                alignment_review::deliver(window, id, Err(message))?;
            }
            Reply::ResultPreview { id, sample }
                if self.preview.is_some_and(|request| request.0 == id) =>
            {
                self.receive_preview(window, host, Picture::decode(bytes, sample)?)?;
            }
            Reply::ResultPreviewError { id, message }
                if self.preview.is_some_and(|request| request.0 == id) =>
            {
                self.preview = None;
                text(window, "error-message", &message)?;
            }
            Reply::ResultEffect { id, width, height }
                if self.effect.is_some_and(|request| request.0 == id) =>
            {
                self.receive_effect(window, bytes, width, height)?;
            }
            Reply::ResultEffectError { id, message }
                if self.effect.is_some_and(|request| request.0 == id) =>
            {
                self.effect = None;
                if let Some(index) = Self::selection(window, "selected-result")? {
                    self.show_result(window, host, index)?;
                }
                text(window, "error-message", &message)?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Match a reply against the active worker generation.
    fn is_active(&self, id: u32) -> bool {
        self.active
            .as_ref()
            .is_some_and(|generation| generation.id == id)
    }

    /// Present the reviewed bracket and request its first comparison.
    /// # Errors
    /// Returns a missing source, invalid raster, or Slint binding error.
    fn show_frame_review(
        &mut self,
        window: &ComponentInstance,
        host: &Function,
        review: StackReview,
    ) -> UiResult {
        let generation = self.active.take().ok_or("Missing reviewed bracket.")?;
        let selected = Self::selection(window, "selected-source")?;
        let preferred = generation
            .indices
            .iter()
            .position(|&index| Some(index) == selected)
            .unwrap_or(1);
        let sources = generation
            .originals
            .into_iter()
            .zip(generation.indices)
            .map(|(source, visible)| ReviewSource {
                name: source.name,
                file: source.id,
                visible: Some(visible),
            })
            .collect();
        view::settle(window)?;
        self.review = Some(Review::open(
            window,
            review,
            sources,
            generation.review_mode.unwrap_or("Alignment preview"),
            None,
        )?);
        self.compare_frame(window, host, preferred)?;
        text(window, "stack-status", "Alignment preview ready")
    }

    /// Resolve a filmstrip click by original identity.
    /// # Errors
    /// Returns a preview request or workspace error.
    pub(super) fn compare_visible(
        &self,
        window: &ComponentInstance,
        host: &Function,
        visible: usize,
    ) -> UiResult {
        if let Some(index) = self
            .review
            .as_ref()
            .and_then(|review| review.position(visible))
        {
            self.compare_frame(window, host, index)?;
        }
        Ok(())
    }

    /// Coalesce preview requests on the browser worker, applying only their matching reply.
    /// # Errors
    /// Returns an invalid frame or failed worker dispatch.
    pub(super) fn compare_frame(
        &self,
        window: &ComponentInstance,
        host: &Function,
        index: usize,
    ) -> UiResult {
        if let Some(review) = &self.review
            && value::<bool>(window, "review-open")?
            && let Some(request) = review.select(window, index)?
        {
            dispatch_alignment(window, host, &request)?;
        }
        Ok(())
    }

    /// Show a corrected frame without changing the retained result.
    /// # Errors
    /// Returns an invalid draft or a preview dispatch error.
    pub(super) fn preview_correction(
        &self,
        window: &ComponentInstance,
        host: &Function,
    ) -> UiResult {
        let review = self
            .review
            .as_ref()
            .ok_or("Open an alignment comparison first.")?;
        if let Some(request) = review.preview_correction(window)? {
            dispatch_alignment(window, host, &request)?;
        }
        Ok(())
    }

    /// Confirm a corrected report while the reviewed generation still owns the selection.
    /// # Errors
    /// Returns a stale selection, changed source list, or unconfirmed preview error.
    pub(super) fn confirmed_alignment(
        &self,
        window: &ComponentInstance,
        sources: &[Source],
    ) -> UiResult<ShiftAction> {
        let review = self
            .review
            .as_ref()
            .ok_or("Open an alignment comparison first.")?;
        let correction = review.confirmed_correction(window)?;
        if let Some(id) = review.result() {
            let result = Self::selection(window, "selected-result")?
                .and_then(|index| self.results.get(index))
                .ok_or("Select the result used for this comparison.")?;
            if result.generation.id != id {
                return Err(
                    "Select the result used for this comparison and preview its shift again."
                        .into(),
                );
            }
            return Ok(ShiftAction::Render {
                id,
                report: Box::new(review.report().with_alignment_correction(correction)?),
            });
        }
        if !review.matches_files(
            sources
                .iter()
                .filter(|source| !source.excluded)
                .map(|source| &source.id),
        ) {
            return Err(
                "The included frames changed. Preview alignment again before applying a shift."
                    .into(),
            );
        }
        Ok(ShiftAction::Next(correction))
    }

    /// Use the retained result's applied maps and original files for the comparison.
    /// # Errors
    /// Returns an unavailable result or a failed preview request.
    pub(super) fn compare_result(
        &mut self,
        window: &ComponentInstance,
        host: &Function,
        originals: &[Source],
        frame: usize,
    ) -> UiResult {
        let result = Self::selection(window, "selected-result")?
            .and_then(|index| self.results.get(index))
            .ok_or("Choose a stack result.")?;
        let report = result
            .review
            .clone()
            .ok_or("This result has no alignment report.")?;
        let sources = result
            .generation
            .originals
            .iter()
            .map(|source| ReviewSource {
                file: source.id,
                name: source.name.clone(),
                visible: originals.iter().position(|current| current.id == source.id),
            })
            .collect();
        self.review = Some(Review::open(
            window,
            report,
            sources,
            "Applied alignment",
            Some(result.generation.id),
        )?);
        self.compare_frame(window, host, frame)
    }

    /// Retain a completed result and update the shared viewer.
    /// # Errors
    /// Returns a Slint binding or browser notification error.
    fn complete(
        &mut self,
        window: &ComponentInstance,
        host: &Function,
        geometry: Geometry,
        embedded_profile: bool,
        picture: Picture,
        review: Option<StackReview>,
    ) -> UiResult {
        let Some(generation) = self.active.take() else {
            return Ok(());
        };
        if let Some(review) = &review {
            view::frame_review(window, review, &generation.indices)?;
        }
        view::settle(window)?;
        let index = self.results.len();
        self.results.push(Retained {
            generation,
            geometry,
            embedded_profile,
            review,
            receipts: BTreeMap::new(),
        });
        self.display = Some((index, picture));
        view::names(
            window,
            "results",
            self.results
                .iter()
                .enumerate()
                .map(|(index, entry)| {
                    SharedString::from(result_label(entry.generation.label.as_str(), index))
                })
                .collect(),
        )?;
        view::names(
            window,
            "result-identities",
            self.results
                .iter()
                .map(|entry| entry.generation.id.to_string().into())
                .collect(),
        )?;
        self.refresh_delivery_receipts(window)?;
        if !self
            .live
            .as_mut()
            .map_or(Ok(false), |live| live.defer_finished(window, index))?
        {
            let _previous = self.leave_live(window)?;
            self.show_result(window, host, index)?;
        }
        text(window, "stack-status", "Stack complete")?;
        self.notify_unsaved(host)?;
        send(host, &json!({ "type": "stack-completed" }))
    }

    /// Publish a numerical failure and restore the earlier selection.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn stack_failed(
        &mut self,
        window: &ComponentInstance,
        message: &str,
    ) -> UiResult<Option<PreviousView>> {
        let label = if value::<bool>(window, "review-running")? {
            "Alignment preview failed"
        } else {
            "Stack failed"
        };
        text(window, "stack-status", label)?;
        text(window, "error-message", message)?;
        self.abort(window)
    }

    /// Restore the pre-job selection after cancellation or device failure.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    pub(super) fn abort(&mut self, window: &ComponentInstance) -> UiResult<Option<PreviousView>> {
        self.active = None;
        view::settle(window)?;
        self.leave_live(window)
    }

    /// Choose an original as a view independent of the running computation.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    pub(super) fn inspect_source(&mut self, window: &ComponentInstance, name: &str) -> UiResult {
        if let Some(live) = &mut self.live {
            live.inspect_source(window, name)?;
        }
        Ok(())
    }

    /// Choose a prior result while the latest job keeps running.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    pub(super) fn choose_result(
        &mut self,
        window: &ComponentInstance,
        host: &Function,
        index: usize,
    ) -> UiResult {
        if self.active.is_none() {
            let _previous = self.leave_live(window)?;
        } else if let Some(live) = &mut self.live {
            live.inspect_result(window)?;
        }
        self.show_result(window, host, index)
    }

    /// Freeze, follow, or reveal the finished result with the desktop policy.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    pub(super) fn live_action(
        &mut self,
        window: &ComponentInstance,
        host: &Function,
    ) -> UiResult<Option<PreviousView>> {
        let Some(live) = &mut self.live else {
            return Ok(None);
        };
        match live.action(window)? {
            Navigation::Stay => Ok(None),
            Navigation::Restore(previous) => Ok(Some(previous)),
            Navigation::Finish(index) => {
                let _previous = self.leave_live(window)?;
                self.show_result(window, host, index)?;
                Ok(None)
            }
        }
    }

    /// Release live pixels and return the last user selection.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn leave_live(&mut self, window: &ComponentInstance) -> UiResult<Option<PreviousView>> {
        view::live_mode(window, None)?;
        Ok(self.live.take().map(|live| live.previous))
    }

    /// Show a retained result, requesting fresh pixels if its preview is unavailable.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    pub(super) fn show_result(
        &mut self,
        window: &ComponentInstance,
        host: &Function,
        index: usize,
    ) -> UiResult {
        window.set_property("review-open", false.into())?;
        let result = self.results.get(index).ok_or("Result no longer exists.")?;
        view::result(window, index, &result.generation.label, result.geometry)?;
        view::alignment(window, result.review.as_ref(), |frame| {
            result
                .generation
                .originals
                .get(frame)
                .map(|source| source.name.clone())
        })?;
        self.preferred_result = Some(index);
        self.clear_effect(host)?;
        if let Some((_, picture)) = self.display.as_ref().filter(|(shown, _)| *shown == index) {
            window.set_property("preview", picture.image.clone().into())?;
        } else {
            window.set_property("preview", Image::default().into())?;
        }
        self.refresh_preview(window, host, index)
    }

    /// Request a new raster if the browser viewport needs additional samples.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn refresh_preview(
        &mut self,
        window: &ComponentInstance,
        host: &Function,
        index: usize,
    ) -> UiResult {
        let size = viewport(window)?;
        if size.contains(&0)
            || self
                .display
                .as_ref()
                .is_some_and(|(shown, picture)| *shown == index && picture.covers(size))
            || self
                .preview
                .is_some_and(|(_, shown, requested)| shown == index && requested == size)
        {
            return Ok(());
        }
        let result = self
            .results
            .get(index)
            .ok_or("Result no longer exists.")?
            .generation
            .id;
        let id = self.request_id()?;
        send(
            host,
            &json!({ "type": "result-preview", "id": id, "result": result, "viewport": size }),
        )?;
        self.preview = Some((id, index, size));
        Ok(())
    }

    /// Replace the image only when its request still belongs to the visible result.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn receive_preview(
        &mut self,
        window: &ComponentInstance,
        host: &Function,
        picture: Picture,
    ) -> UiResult {
        if let Some((_, index, _)) = self.preview.take()
            && Self::selection(window, "selected-result")? == Some(index)
        {
            if value::<i32>(window, "result-view")? == 0_i32 {
                window.set_property("preview", picture.image.clone().into())?;
            }
            self.display = Some((index, picture));
            self.refresh_preview(window, host, index)?;
        }
        Ok(())
    }

    /// Refresh current rasters only when the physical viewport requires them.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    pub(super) fn resize(&mut self, window: &ComponentInstance, host: &Function) -> UiResult {
        if let Some(index) = Self::selection(window, "selected-result")? {
            if value::<i32>(window, "result-view")? == 1_i32 {
                self.effect(window, host)?;
            } else {
                self.refresh_preview(window, host, index)?;
            }
        }
        Ok(())
    }

    /// Find the exact source that owns a frame ordinal in the visible result.
    /// # Errors
    /// Returns a missing result or original frame.
    pub(super) fn alignment_source(
        &self,
        window: &ComponentInstance,
        frame: usize,
    ) -> UiResult<u32> {
        let id = Self::selection(window, "selected-result")?
            .and_then(|index| self.results.get(index))
            .and_then(|result| result.generation.originals.get(frame))
            .map(|source| source.id)
            .ok_or("The original is no longer available.")?;
        Ok(id)
    }

    /// Worker identity of the selected finished stack.
    ///
    /// # Errors
    /// Returns an invalid workspace selection.
    pub(super) fn retained_id(&self, window: &ComponentInstance) -> UiResult<Option<u32>> {
        Ok(Self::selection(window, "selected-result")?
            .and_then(|index| self.results.get(index))
            .map(|result| result.generation.id))
    }

    /// Resolve a result row to its stable worker identity.
    pub(super) fn id_at(&self, index: usize) -> Option<u32> {
        self.results.get(index).map(|result| result.generation.id)
    }

    /// Whether a worker event still belongs to one of this tab's results.
    pub(super) fn has_result(&self, id: u32) -> bool {
        self.results.iter().any(|result| result.generation.id == id)
    }

    /// Resolve one result to its immutable worker image, first capture and geometry.
    pub(super) fn proof_target(&self, index: usize) -> Option<(u32, u32, Geometry)> {
        let result = self.results.get(index)?;
        Some((
            result.generation.id,
            result.generation.originals.first()?.id,
            result.geometry,
        ))
    }

    /// Resolve the rectangle and worker identity under the same visible retained result.
    /// # Errors
    /// Returns a stale selection or missing report.
    pub(super) fn quality_area(
        &self,
        window: &ComponentInstance,
        index: usize,
        region: usize,
    ) -> UiResult<(u32, [usize; 4])> {
        if Self::selection(window, "selected-result")? != Some(index) {
            return Err("The quality report is for a different result.".into());
        }
        let result = self.results.get(index).ok_or("Choose a retained result.")?;
        let area = crate::quality_review::area(result.review.as_ref(), region)?;
        Ok((result.generation.id, area))
    }

    /// Numerical generation currently attached to the shared browser view.
    pub(super) fn active_id(&self) -> Option<u32> {
        self.active.as_ref().map(|generation| generation.id)
    }

    /// Move result metadata away from the active tab without deleting worker data.
    pub(super) fn take_project(&mut self) -> Vec<Retained> {
        self.display = None;
        self.live = None;
        self.preview = None;
        self.preferred_result = None;
        self.delivery.clear();
        std::mem::take(&mut self.results)
    }

    /// Install prior immutable results while preserving the monotone request identity.
    /// # Errors
    /// Returns a binding or browser dispatch error.
    pub(super) fn install_project(
        &mut self,
        window: &ComponentInstance,
        host: &Function,
        results: Vec<Retained>,
    ) -> UiResult {
        self.clear_effect(host)?;
        self.results = results;
        view::live_mode(window, None)?;
        self.publish_results(window, host)?;
        if let Some(index) = self.results.len().checked_sub(1) {
            self.show_result(window, host, index)?;
        }
        Ok(())
    }

    /// Append a durable batch result while retaining the current viewer selection.
    /// # Errors
    /// Returns an invalid result-list binding or a browser notification error.
    pub(super) fn append_stored(
        &mut self,
        window: &ComponentInstance,
        host: &Function,
        result: Retained,
    ) -> UiResult {
        self.results.push(result);
        self.publish_results(window, host)
    }

    /// Close the removed result's preview and rebind the remaining rows.
    /// # Errors
    /// Returns a stale result, invalid view binding, or failed worker dispatch.
    pub(super) fn remove_result(
        &mut self,
        window: &ComponentInstance,
        host: &Function,
        index: usize,
    ) -> UiResult {
        if self.results.get(index).is_none() {
            return Err("The stack result was removed.".into());
        }
        let selected = Self::selection(window, "selected-result")?;
        let _removed = self.results.remove(index);
        self.preferred_result = self
            .preferred_result
            .and_then(|preferred| crate::projects::result_after_delete(preferred, index));
        self.preview = None;
        self.display = None;
        self.live = None;
        self.clear_effect(host)?;
        view::live_mode(window, None)?;
        self.publish_results(window, host)?;
        if let Some(selected) = selected {
            if let Some(next) =
                crate::projects::selection_after_delete(selected, index, self.results.len())
            {
                self.show_result(window, host, next)?;
            } else {
                view::clear_image(window)?;
            }
        }
        Ok(())
    }

    /// Publish exact output choices and receipts without changing the viewer.
    /// # Errors
    /// Returns a binding or browser notification error.
    fn publish_results(&self, window: &ComponentInstance, host: &Function) -> UiResult {
        view::names(
            window,
            "results",
            self.results
                .iter()
                .enumerate()
                .map(|(index, entry)| {
                    SharedString::from(result_label(entry.generation.label.as_str(), index))
                })
                .collect(),
        )?;
        self.refresh_delivery_receipts(window)?;
        self.notify_unsaved(host)
    }

    /// Register metadata of a stored image without loading its full-resolution arrays.
    /// # Errors
    /// Returns an invalid recipe, exhausted identity or browser dispatch error.
    pub(super) fn stored(
        &mut self,
        host: &Function,
        variant: &pancake::project::Variant,
        originals: Vec<Source>,
    ) -> UiResult<Option<Retained>> {
        let Some((key, record)) = variant.backing.as_ref().zip(variant.geometry.as_ref()) else {
            return Ok(None);
        };
        let [x, y, width, height] = record.crop.map(u32::try_from);
        let [base_width, base_height] = record.review.canvas.map(u32::try_from);
        let geometry = Geometry {
            width: width?,
            height: height?,
            x: x?,
            y: y?,
            base_width: base_width?,
            base_height: base_height?,
            depth_bytes: u64::try_from(record.depth_bytes)?,
            inspection_bytes: u64::try_from(record.attribution_bytes)?,
        };
        let method = contract::load()?.method(variant.recipe.settings.method)?;
        let id = self.request_id()?;
        let size = u64::from(geometry.width)
            .saturating_mul(u64::from(geometry.height))
            .saturating_mul(12)
            .saturating_add(geometry.depth_bytes)
            .saturating_add(geometry.inspection_bytes);
        send(
            host,
            &json!({
                "type": "restore-result", "result": id, "backing": key, "size": size,
                "files": originals.iter().map(|source| source.id).collect::<Vec<_>>(),
                "names": variant.recipe.included_paths().map(|path| path.file_name().unwrap_or(path.as_os_str()).to_string_lossy()).collect::<Vec<_>>(),
            }),
        )?;
        Ok(Some(Retained {
            generation: Generation {
                review_mode: None,
                review_policy: variant.recipe.settings.review_policy,
                id,
                label: method.label.as_str().into(),
                originals,
                indices: Vec::new(),
            },
            geometry,
            embedded_profile: record.embedded_profile,
            review: Some(record.review.clone()),
            receipts: BTreeMap::new(),
        }))
    }

    /// Worker IDs retained away from the current project.
    pub(super) fn project_ids(results: &[Retained]) -> impl Iterator<Item = u32> + '_ {
        results.iter().map(|entry| entry.generation.id)
    }

    /// Worker file handles associated with cached results in inactive projects.
    pub(super) fn project_files(results: &[Retained]) -> impl Iterator<Item = u32> + '_ {
        results
            .iter()
            .flat_map(|entry| entry.generation.originals.iter().map(|source| source.id))
    }

    /// Get the active inspector's worker-owned result.
    /// # Errors
    /// Returns invalid mode or selected result bindings.
    pub(super) fn inspection_result(&self, window: &ComponentInstance) -> UiResult<Option<u32>> {
        if !value::<bool>(window, "inspecting-source")? {
            return Ok(None);
        }
        Ok(Self::selection(window, "selected-result")?
            .and_then(|index| self.results.get(index))
            .filter(|result| result.geometry.inspection_bytes > 0)
            .map(|result| result.generation.id))
    }

    /// Resolve an attribution using the original order of the completed run.
    pub(super) fn inspection_source(&self, result: u32, frame: usize) -> Option<&Source> {
        self.results
            .iter()
            .find(|entry| entry.generation.id == result)?
            .generation
            .originals
            .get(frame)
    }

    /// Enable a depth diagnostic only for results with a retained depth map.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    pub(super) fn select_effect(
        &mut self,
        window: &ComponentInstance,
        host: &Function,
        mode: usize,
    ) -> UiResult {
        let index = Self::selection(window, "selected-result")?.ok_or("No result is selected.")?;
        if mode == 0_usize {
            return self.show_result(window, host, index);
        }
        if mode > 2_usize
            || self
                .results
                .get(index)
                .is_none_or(|result| result.geometry.depth_bytes == 0)
        {
            return Err("No depth estimate is available.".into());
        }
        let mode = i32::try_from(mode)?;
        if value::<i32>(window, "result-view")? != mode {
            self.clear_effect(host)?;
            window.set_property("result-view", mode.into())?;
            self.effect(window, host)?;
        }
        Ok(())
    }

    /// Request diagnostic pixels on Slint's presentation cadence.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    pub(super) fn effect(&mut self, window: &ComponentInstance, host: &Function) -> UiResult {
        let mode = value::<i32>(window, "result-view")?;
        let Some(index) = Self::selection(window, "selected-result")? else {
            return Ok(());
        };
        if self.effect.is_some() || mode == 0_i32 {
            return Ok(());
        }
        let result = self
            .results
            .get(index)
            .ok_or("Result no longer exists.")?
            .generation
            .id;
        let id = self.request_id()?;
        let size = viewport(window)?;
        if size.contains(&0) {
            return Ok(());
        }
        let event = if mode == 1_i32 {
            json!({ "type": "result-effect", "id": id, "result": result, "mode": "depth", "viewport": size })
        } else {
            let now = Instant::now();
            let speed: f32 = value(window, "wiggle-speed")?;
            let magnitude: f32 = value(window, "wiggle-magnitude")?;
            let pivot: f32 = value(window, "wiggle-pivot")?;
            let turn = self.orbit.map_or(0.0, |(previous, turn)| {
                let elapsed = now
                    .saturating_duration_since(previous)
                    .as_secs_f32()
                    .min(0.2);
                elapsed.mul_add(speed, turn).fract()
            });
            self.orbit = Some((now, turn));
            json!({
                "type": "result-effect", "id": id, "result": result, "mode": "wiggle", "viewport": size,
                "turn": turn, "magnitude": magnitude / 100.0, "pivot": pivot / 100.0,
            })
        };
        send(host, &event)?;
        self.effect = Some((id, index, mode));
        Ok(())
    }

    /// Paint a diagnostic raster only in the result view that requested it.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    fn receive_effect(
        &mut self,
        window: &ComponentInstance,
        bytes: &[u8],
        width: u32,
        height: u32,
    ) -> UiResult {
        if let Some((_, index, mode)) = self.effect.take()
            && Self::selection(window, "selected-result")? == Some(index)
            && value::<i32>(window, "result-view")? == mode
        {
            window.set_property("preview", rgba(bytes, width, height)?.into())?;
        }
        Ok(())
    }

    /// Release an obsolete diagnostic without disposing of a retained stack.
    /// # Errors
    /// Returns a Slint binding or browser operation error.
    pub(super) fn clear_effect(&mut self, host: &Function) -> UiResult {
        let active = self.effect.take().is_some() || self.orbit.is_some();
        self.orbit = None;
        if active {
            send(host, &json!({ "type": "clear-result-effect" }))?;
        }
        Ok(())
    }

    /// Update the browser's unload guard after retained results change.
    /// # Errors
    /// Returns a browser notification error.
    fn notify_unsaved(&self, host: &Function) -> UiResult {
        send(
            host,
            &json!({ "type": "unsaved", "value": self.undelivered_count() > 0 }),
        )
    }

    /// Original file handles used by active and retained stacks.
    pub(super) fn files(&self) -> impl Iterator<Item = u32> + '_ {
        self.results
            .iter()
            .map(|entry| &entry.generation)
            .chain(self.active.iter())
            .flat_map(|generation| generation.originals.iter().map(|source| source.id))
    }

    /// Clear jobs and previews without allowing stale worker replies to change the view.
    /// # Errors
    /// Returns a worker dispatch or workspace binding error.
    pub(super) fn reset(
        &mut self,
        window: &ComponentInstance,
        host: &Function,
        other_tabs: bool,
    ) -> UiResult {
        if other_tabs {
            let ids = Self::project_ids(&self.results).collect::<Vec<_>>();
            send(host, &json!({ "type": "drop-results", "ids": ids }))?;
        } else {
            send(host, &json!({ "type": "clear" }))?;
        }
        let next = self.next;
        let mut delivery = std::mem::take(&mut self.delivery);
        delivery.clear();
        *self = Self {
            next,
            delivery,
            ..Self::default()
        };
        view::live_mode(window, None)?;
        view::names(window, "results", Vec::new())?;
        view::names(window, "result-identities", Vec::new())?;
        self.refresh_delivery_receipts(window)?;
        self.notify_unsaved(host)
    }

    /// Allocate a token for the next worker request.
    /// # Errors
    /// Returns exhaustion of worker request identities.
    pub(super) fn request_id(&mut self) -> UiResult<u32> {
        self.next = self
            .next
            .checked_add(1)
            .ok_or("Too many worker requests in this workspace.")?;
        Ok(self.next)
    }

    /// Read a finite nonnegative view ordinal, if selected.
    /// # Errors
    /// Returns a mismatched Slint selection binding.
    fn selection(window: &ComponentInstance, property: &str) -> UiResult<Option<usize>> {
        Ok(usize::try_from(value::<i32>(window, property)?).ok())
    }
}
