//! Frozen result selection and confirmed browser delivery state.

use std::collections::VecDeque;
use std::path::Path;

use js_sys::Function;
use pancake::config::BitDepth;
use pancake::result_export::Artifact;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use slint::SharedString;
use slint_interpreter::{ComponentInstance, Value};

use super::{Jobs, Retained, send};
use crate::contract;
use crate::delivery::{self as shared, Draft};
use crate::presentation::{self as view, UiResult, text};

/// Browser disposition of a specific destination request.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(in crate::browser::session) enum DeliveryOutcome {
    /// The writable stream closed successfully.
    Saved,
    /// A download was requested through the browser.
    Download,
    /// The picker or export was cancelled before committing.
    Cancelled,
    /// The destination or encoder returned an error.
    Failed,
}

/// Independent receipt slots within a retained result.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Kind {
    /// Fused photograph or exposure-fused image.
    Image,
    /// Relative focus depth in result crop coordinates.
    Depth,
    /// Looping Wiggle animation.
    Wiggle,
    /// Original frame identity for each attributable pixel.
    SourceAttribution,
}

impl Kind {
    /// Address the slot associated with this immutable encoder recipe.
    const fn of(artifact: Artifact) -> Self {
        match artifact {
            Artifact::Image { .. } => Self::Image,
            Artifact::Depth => Self::Depth,
            Artifact::Wiggle { .. } => Self::Wiggle,
            Artifact::SourceAttribution => Self::SourceAttribution,
        }
    }

    /// Name this artifact in the result's receipt model.
    const fn label(self) -> &'static str {
        match self {
            Self::Image => "Fused image",
            Self::Depth => "Depth map",
            Self::Wiggle => "Wiggle animation",
            Self::SourceAttribution => "Source attribution",
        }
    }
}

/// The result row distinguishes closed streams from browser download requests.
#[derive(Debug)]
pub(super) enum Receipt {
    /// A file with this name was confirmed by the writable stream.
    Saved(String),
    /// The browser received a download request with this name.
    Requested(String),
}

impl Receipt {
    /// Present a written destination or an explicitly unconfirmed request.
    pub(super) fn label(&self) -> String {
        match self {
            Self::Saved(name) => format!("Saved {name}"),
            Self::Requested(name) => format!("Download requested for {name}"),
        }
    }
}

/// Remember only the last successful fused image recipe.
#[derive(Clone, Debug, Deserialize, Serialize)]
struct PhotoRecipe {
    /// Canonical suffix identifies the format across option reordering.
    suffix: String,
    /// Remember whether this image used 16-bit integer precision.
    sixteen_bit: bool,
    /// Last confirmed JPEG quality, or the chosen lossless draft quality.
    quality: u8,
}

impl PhotoRecipe {
    /// Load a remembered recipe or capture the initial shared defaults.
    /// # Errors
    /// Returns a workspace contract or Slint binding error.
    fn read(window: &ComponentInstance, stored: &str) -> UiResult<Self> {
        let contract = contract::load()?;
        if let Ok(recipe) = serde_json::from_str::<Self>(stored)
            && (1..=100).contains(&recipe.quality)
            && contract
                .formats
                .iter()
                .any(|format| format.extension == recipe.suffix)
        {
            return Ok(recipe);
        }
        let index = usize::try_from(view::value::<i32>(window, "delivery-format")?)?;
        let format = contract
            .formats
            .get(index)
            .ok_or("Invalid default export format.")?;
        Ok(Self {
            suffix: format.extension.clone(),
            sixteen_bit: view::value::<i32>(window, "delivery-depth")? == 1,
            quality: u8::try_from(view::value::<i32>(window, "delivery-quality")?)?,
        })
    }

    /// Freeze a successful photo recipe without saving specialist settings.
    fn from_artifact(artifact: Artifact) -> Option<Self> {
        let Artifact::Image { depth, quality, .. } = artifact else {
            return None;
        };
        Some(Self {
            suffix: artifact.suffix().to_owned(),
            sixteen_bit: depth == BitDepth::Sixteen,
            quality,
        })
    }

    /// Reapply the saved format and its supported controls to a new draft.
    /// # Errors
    /// Returns a workspace contract or Slint binding error.
    fn apply(&self, window: &ComponentInstance) -> UiResult {
        if let Some(index) = contract::load()?
            .formats
            .iter()
            .position(|format| format.extension == self.suffix)
        {
            window.set_property("delivery-format", i32::try_from(index)?.into())?;
            window.set_property("delivery-depth", i32::from(self.sixteen_bit).into())?;
            window.set_property("delivery-quality", i32::from(self.quality).into())?;
        }
        Ok(())
    }
}

/// What should happen after this export sequence settles.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Scope {
    /// Keep the same result available for another artifact.
    Selected,
    /// Walk the snapshot of retained results selected by Export all.
    All,
    /// Export the affected fused images before resuming the requested action.
    Leave,
}

/// All result indices are valid until a workspace reset or the draft is closed.
#[derive(Debug)]
struct Sequence {
    /// Frozen result ordinals in save order.
    results: VecDeque<usize>,
    /// Original count shown while moving between destination requests.
    total: usize,
    /// Whether a transition is waiting for the fused images.
    scope: Scope,
    /// Pending explicit consent to advance after an unconfirmed download.
    awaiting_download: bool,
}

/// Commit knowledge tied to the worker request that owns the bytes.
#[derive(Debug)]
struct Publication {
    /// Browser file chooser and worker message identity.
    id: u32,
    /// Frozen retained result ordinal.
    index: usize,
    /// Artifact snapshot, independent of sheet edits.
    artifact: Artifact,
}

/// Export data separate from rendering and import state.
#[derive(Debug, Default)]
pub(super) struct Delivery {
    /// Open sheet and the results it will work through.
    sequence: Option<Sequence>,
    /// File picker, worker and publication for at most one result.
    publication: Option<Publication>,
    /// Local profile value changed only after a confirmed write.
    recipe: Option<PhotoRecipe>,
    /// Browser permission capability from the host adapter.
    can_pick: bool,
}

impl Delivery {
    /// Is a picker, encoder, or file commit still in flight?
    pub(super) const fn busy(&self) -> bool {
        self.publication.is_some()
    }

    /// Reset only the per-workspace draft and requests.
    pub(super) fn clear(&mut self) {
        self.sequence = None;
        self.publication = None;
    }

    /// Display the destination class without claiming access to its path.
    const fn destination(&self) -> &'static str {
        if self.can_pick {
            "System save picker"
        } else {
            "Browser downloads"
        }
    }
}

impl Jobs {
    /// Set the profile and host capability advertised by the file adapter.
    /// # Errors
    /// Returns an invalid default or unavailable workspace binding.
    pub(in crate::browser::session) fn configure_delivery(
        &mut self,
        window: &ComponentInstance,
        stored: &str,
        can_pick: bool,
    ) -> UiResult {
        self.delivery.recipe = Some(PhotoRecipe::read(window, stored)?);
        self.delivery.can_pick = can_pick;
        Ok(())
    }

    /// Open a result snapshot, or all the results present on invocation.
    /// # Errors
    /// Returns an invalid result selection or Slint binding failure.
    pub(in crate::browser::session) fn open_delivery(
        &mut self,
        window: &ComponentInstance,
        ordinal: i32,
    ) -> UiResult {
        if self.delivery.busy() || view::value::<bool>(window, "host-busy")? {
            return Ok(());
        }
        if ordinal == -2_i32 {
            return self.open_sequence(window, (0..self.results.len()).collect(), Scope::All);
        }
        let selected = if ordinal == -1_i32 {
            Self::selection(window, "selected-result")?
                .or(self.preferred_result)
                .or_else(|| self.results.len().checked_sub(1))
        } else {
            Some(usize::try_from(ordinal)?)
        };
        if let Some(index) = selected {
            return self.open_sequence(window, VecDeque::from([index]), Scope::Selected);
        }
        Ok(())
    }

    /// Capture unsaved results for the pending workspace transition.
    /// # Errors
    /// Returns a Slint binding failure.
    pub(in crate::browser::session) fn open_delivery_before_leave(
        &mut self,
        window: &ComponentInstance,
    ) -> UiResult {
        let unsaved = self
            .results
            .iter()
            .enumerate()
            .filter_map(|(index, retained)| (!retained.saved).then_some(index))
            .collect();
        self.open_sequence(window, unsaved, Scope::Leave)
    }

    /// Initialize the visible draft once, preserving it through failed attempts.
    /// # Errors
    /// Returns a stale result or invalid sheet binding.
    fn open_sequence(
        &mut self,
        window: &ComponentInstance,
        results: VecDeque<usize>,
        scope: Scope,
    ) -> UiResult {
        if results.is_empty() {
            return Ok(());
        }
        window.set_property("delivery-kind", 0_i32.into())?;
        if let Some(recipe) = self.delivery.recipe.as_ref() {
            recipe.apply(window)?;
        }
        text(window, "delivery-status", "")?;
        text(window, "delivery-error", "")?;
        text(window, "delivery-destination", self.delivery.destination())?;
        window.set_property("delivery-can-acknowledge", false.into())?;
        self.delivery.sequence = Some(Sequence {
            total: results.len(),
            results,
            scope,
            awaiting_download: false,
        });
        self.show_delivery_result(window)?;
        window.set_property("delivery-visible", true.into())?;
        Ok(())
    }

    /// Describe the exact result backing the next file, independent of the viewer.
    /// # Errors
    /// Returns a missing result or Slint binding failure.
    fn show_delivery_result(&self, window: &ComponentInstance) -> UiResult {
        let sequence = self
            .delivery
            .sequence
            .as_ref()
            .ok_or("No export is open.")?;
        let index = *sequence
            .results
            .front()
            .ok_or("Select a retained result first.")?;
        let result = self.results.get(index).ok_or("Result no longer exists.")?;
        let label = result.generation.label.as_str();
        let source = result
            .generation
            .originals
            .first()
            .map_or_else(|| Path::new("pancake"), |source| source.path.as_path());
        text(
            window,
            "delivery-title",
            &shared::result_label(label, index),
        )?;
        let geometry = result.geometry;
        let crop =
            if geometry.width == geometry.base_width && geometry.height == geometry.base_height {
                ""
            } else {
                " · Cropped"
            };
        text(
            window,
            "delivery-summary",
            &format!("{} × {} px{crop}", geometry.width, geometry.height),
        )?;
        text(
            window,
            "delivery-name",
            &shared::suggest_stem(source, label, index),
        )?;
        window.set_property("delivery-has-profile", result.embedded_profile.into())?;
        let queue = if sequence.total > 1 {
            let position = sequence
                .total
                .saturating_sub(sequence.results.len())
                .saturating_add(1);
            format!("Result {position} of {}", sequence.total)
        } else {
            String::new()
        };
        text(window, "delivery-queue-label", &queue)?;
        // A queue keeps one fused image recipe for every remaining result.
        window.set_property(
            "delivery-has-depth",
            (sequence.scope == Scope::Selected && geometry.depth_bytes != 0).into(),
        )?;
        Ok(())
    }

    /// Begin publication in the original gesture that can open the save picker.
    /// # Errors
    /// Returns an invalid draft or host dispatch failure.
    pub(in crate::browser::session) fn export_delivery(
        &mut self,
        window: &ComponentInstance,
        host: &Function,
        args: &[Value],
    ) -> UiResult {
        if self.delivery.busy() {
            return Ok(());
        }
        let Draft {
            artifact,
            file_name,
        } = shared::request(window, args)?;
        let sequence = self
            .delivery
            .sequence
            .as_mut()
            .ok_or("Open export for a retained result first.")?;
        let index = *sequence
            .results
            .front()
            .ok_or("Select a retained result first.")?;
        let result = self.results.get(index).ok_or("Result no longer exists.")?;
        if Kind::of(artifact) != Kind::Image
            && (sequence.scope != Scope::Selected || result.geometry.depth_bytes == 0)
        {
            return Err("This result does not have the selected artifact.".into());
        }
        let result_id = result.generation.id;
        sequence.awaiting_download = false;
        let id = self.request_id()?;
        window.set_property("delivery-can-acknowledge", false.into())?;
        window.set_property("delivery-busy", true.into())?;
        window.set_property("host-busy", true.into())?;
        text(
            window,
            "delivery-status",
            if self.delivery.can_pick {
                "Choosing a file…"
            } else {
                "Preparing export…"
            },
        )?;
        text(window, "delivery-error", "")?;
        text(window, "delivery-destination", self.delivery.destination())?;
        self.delivery.publication = Some(Publication {
            id,
            index,
            artifact,
        });
        let dispatch = send(
            host,
            &json!({
                "type": "export", "id": id, "result": result_id, "name": file_name,
                "mime": artifact.mime(), "suffixes": artifact.suffixes(), "artifact": wire_artifact(artifact),
            }),
        );
        if let Err(error) = dispatch {
            let _next = self.settle_delivery(
                window,
                host,
                id,
                DeliveryOutcome::Failed,
                &error.to_string(),
            )?;
        }
        Ok(())
    }

    /// Report progress only for the currently owned request.
    /// # Errors
    /// Returns an invalid status binding.
    pub(in crate::browser::session) fn delivery_status(
        &self,
        window: &ComponentInstance,
        id: u32,
        message: &str,
    ) -> UiResult {
        if self
            .delivery
            .publication
            .as_ref()
            .is_some_and(|flight| flight.id == id)
        {
            text(window, "delivery-status", message)?;
        }
        Ok(())
    }

    /// Settle a file action. True means the original leave action can now resume.
    /// # Errors
    /// Returns an invalid receipt binding or browser notification failure.
    pub(in crate::browser::session) fn settle_delivery(
        &mut self,
        window: &ComponentInstance,
        host: &Function,
        id: u32,
        outcome: DeliveryOutcome,
        detail: &str,
    ) -> UiResult<bool> {
        if self
            .delivery
            .publication
            .as_ref()
            .is_none_or(|request| request.id != id)
        {
            return Ok(false);
        }
        let Some(request) = self.delivery.publication.take() else {
            return Ok(false);
        };
        window.set_property("delivery-busy", false.into())?;
        window.set_property("host-busy", false.into())?;
        match outcome {
            DeliveryOutcome::Cancelled => text(window, "delivery-status", "Export cancelled.")?,
            DeliveryOutcome::Failed => {
                text(window, "delivery-status", "Export failed.")?;
                text(window, "delivery-error", detail)?;
            }
            DeliveryOutcome::Saved | DeliveryOutcome::Download => {
                let kind = Kind::of(request.artifact);
                let confirmed = matches!(outcome, DeliveryOutcome::Saved);
                let receipt = if confirmed {
                    Receipt::Saved(detail.to_owned())
                } else {
                    Receipt::Requested(detail.to_owned())
                };
                text(window, "delivery-status", &receipt.label())?;
                text(
                    window,
                    "delivery-destination",
                    if confirmed {
                        detail
                    } else {
                        self.delivery.destination()
                    },
                )?;
                if let Some(result) = self.results.get_mut(request.index) {
                    if confirmed && kind == Kind::Image {
                        result.saved = true;
                    }
                    let _previous = result.receipts.insert(kind, receipt);
                }
                self.refresh_delivery_receipts(window)?;
                self.notify_unsaved(host)?;
                if confirmed {
                    if let Some(recipe) = PhotoRecipe::from_artifact(request.artifact) {
                        send(
                            host,
                            &json!({ "type": "store-export-recipe", "value": &recipe }),
                        )?;
                        self.delivery.recipe = Some(recipe);
                    }
                    return self.advance_delivery(window);
                }
                if let Some(sequence) = self.delivery.sequence.as_mut()
                    && sequence.scope != Scope::Selected
                {
                    sequence.awaiting_download = true;
                    window.set_property("delivery-can-acknowledge", true.into())?;
                }
            }
        }
        Ok(false)
    }

    /// Leave the current request unconfirmed but allow the user to advance explicitly.
    /// # Errors
    /// Returns a stale result or a Slint binding failure.
    pub(in crate::browser::session) fn acknowledge_delivery(
        &mut self,
        window: &ComponentInstance,
    ) -> UiResult<bool> {
        let Some(sequence) = self.delivery.sequence.as_mut() else {
            return Ok(false);
        };
        if !std::mem::take(&mut sequence.awaiting_download) {
            return Ok(false);
        }
        window.set_property("delivery-can-acknowledge", false.into())?;
        self.advance_delivery(window)
    }

    /// Cancel publication or dismiss the sheet, preserving previously saved results.
    /// # Errors
    /// Returns a browser cancellation dispatch or a Slint binding failure.
    pub(in crate::browser::session) fn dismiss_delivery(
        &mut self,
        window: &ComponentInstance,
        host: &Function,
    ) -> UiResult<bool> {
        if let Some(request) = self.delivery.publication.as_ref() {
            send(host, &json!({ "type": "cancel-export", "id": request.id }))?;
            return Ok(false);
        }
        let leaving = self
            .delivery
            .sequence
            .take()
            .is_some_and(|sequence| sequence.scope == Scope::Leave);
        window.set_property("delivery-visible", false.into())?;
        Ok(leaving)
    }

    /// Prepare the next user-activated picker or complete the leave action.
    /// # Errors
    /// Returns a stale queued result or Slint binding error.
    fn advance_delivery(&mut self, window: &ComponentInstance) -> UiResult<bool> {
        let Some(sequence) = self.delivery.sequence.as_mut() else {
            return Ok(false);
        };
        if sequence.scope == Scope::Selected {
            return Ok(false);
        }
        let _completed = sequence.results.pop_front();
        if sequence.results.is_empty() {
            let leaving = sequence.scope == Scope::Leave;
            self.delivery.sequence = None;
            window.set_property("delivery-visible", false.into())?;
            return Ok(leaving);
        }
        text(window, "delivery-destination", self.delivery.destination())?;
        self.show_delivery_result(window)?;
        Ok(false)
    }

    /// Feed each result's current artifact receipts into the shared rows.
    /// # Errors
    /// Returns an invalid Slint model property.
    pub(super) fn refresh_delivery_receipts(&self, window: &ComponentInstance) -> UiResult {
        view::names(
            window,
            "delivery-receipts",
            self.results.iter().map(Retained::receipt_label).collect(),
        )
    }

    /// Count fused images affected by the pending workspace transition.
    pub(in crate::browser::session) fn undelivered_count(&self) -> usize {
        self.results
            .iter()
            .filter(|retained| !retained.saved)
            .count()
    }
}

impl Retained {
    /// Each description conveys the actual known outcome of its artifact.
    fn receipt_label(&self) -> SharedString {
        self.receipts
            .iter()
            .map(|(artifact, receipt)| format!("{} · {}", artifact.label(), receipt.label()))
            .collect::<Vec<_>>()
            .join("  |  ")
            .into()
    }
}

/// Serialize the validated artifact separately from its destination and progress.
fn wire_artifact(artifact: Artifact) -> Json {
    match artifact {
        Artifact::Image { depth, quality, .. } => json!({
            "kind": "image", "suffix": artifact.suffix(), "quality": quality,
            "depth": if depth == BitDepth::Sixteen { "16" } else { "8" },
        }),
        Artifact::Depth => json!({ "kind": "depth" }),
        Artifact::SourceAttribution => json!({ "kind": "source-attribution" }),
        Artifact::Wiggle {
            magnitude,
            speed,
            pivot,
        } => json!({ "kind": "wiggle", "magnitude": magnitude, "speed": speed, "pivot": pivot }),
    }
}
