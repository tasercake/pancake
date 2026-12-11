//! Browser delivery of completed submissions without activating their projects.

use std::collections::VecDeque;

use js_sys::Function;
use pancake::result_export::Artifact;
use serde_json::{Value as Json, json};
use slint_interpreter::ComponentInstance;

use super::{Jobs, Kind, Next, Output, Receipt, Target, send, shared, wire_artifact};
use crate::presentation::{UiResult, text};

/// A completed job with the worker identity of its retained pixels.
#[derive(Debug)]
pub(in crate::browser::session) struct Item {
    /// Stable identity and named project variant.
    pub photo: shared::BatchPhoto,
    /// Worker identity of the immutable result.
    pub result: u32,
}

/// One batch photo delivered to a handle or handed to Downloads.
#[derive(Debug)]
pub(in crate::browser::session) struct Settled {
    /// Job variant and immutable worker result being delivered.
    pub item: Item,
    /// A physical handle receipt only after the browser closed its writable stream.
    pub confirmed: Option<(u32, String)>,
    /// Continue with the same destination and encoder settings.
    pub next: Option<Artifact>,
}

/// Frozen cross-project delivery sequence owned by one export sheet.
#[derive(Debug)]
pub(super) struct Sequence {
    /// Identity of authorization for this sequence alone.
    pub(super) id: u32,
    /// Ordered photos remaining, including an in-flight export.
    items: VecDeque<Item>,
    /// Confirmed files delivered during this sequence.
    saved: usize,
    /// Exact render identities handed to Downloads without a confirmed output path.
    pub(super) requested: Vec<u32>,
}

impl Sequence {
    /// Freeze one file request using the same artifact as the settings sheet.
    /// # Errors
    /// Returns an exhausted batch.
    pub(super) fn command(
        &self,
        id: u32,
        artifact: Artifact,
        can_pick_folder: bool,
    ) -> UiResult<Json> {
        let current = self
            .items
            .front()
            .ok_or("These batch files have already been delivered.")?;
        let name = format!("{}.{}", current.photo.stem, artifact.suffix());
        Ok(
            json!({ "type": "export", "id": id, "result": current.result, "name": name,
                "mime": artifact.mime(), "suffixes": artifact.suffixes(), "artifact": wire_artifact(artifact),
                "batch": can_pick_folder.then_some(self.id), "download_batch": !can_pick_folder,
            }),
        )
    }

    /// Publish the remaining names and progress through the frozen sequence.
    /// # Errors
    /// Returns a dynamic Slint binding error.
    fn present(&self, window: &ComponentInstance) -> UiResult {
        shared::batch_names(
            window,
            self.items.iter().map(|item| item.photo.stem.clone()),
        )?;
        let total = self
            .items
            .len()
            .saturating_add(self.saved)
            .saturating_add(self.requested.len());
        text(
            window,
            "delivery-queue-label",
            &format!("{} of {total} remaining", self.items.len()),
        )
    }
}

impl Jobs {
    /// Open the common sheet for all available finished jobs in queue order.
    /// # Errors
    /// Returns an unavailable result or invalid workspace binding.
    pub(in crate::browser::session) fn open_batch_delivery(
        &mut self,
        window: &ComponentInstance,
        items: Vec<Item>,
    ) -> UiResult {
        if items.is_empty() {
            return Err("There are no finished stacks available to export.".into());
        }
        if self.delivery.busy() {
            return Ok(());
        }
        self.prepare_draft(window, "batch", 0_i32)?;
        let id = self.request_id()?;
        let current = items.first().is_some_and(|item| item.photo.job.is_none());
        let sequence = Sequence {
            id,
            items: items.into(),
            saved: 0,
            requested: Vec::new(),
        };
        sequence.present(window)?;
        text(
            window,
            "delivery-title",
            if current {
                "Export all results"
            } else {
                "Export finished stacks"
            },
        )?;
        text(window, "delivery-name", "")?;
        let (summary, destination) = if self.delivery.can_pick_folder {
            (
                "Export the fused images together. Existing files are kept.",
                "Choose one folder when you export",
            )
        } else {
            (
                "Download the fused images together using these settings.",
                self.delivery.destination(),
            )
        };
        text(window, "delivery-summary", summary)?;
        text(window, "delivery-destination", destination)?;
        self.delivery.target = Some(Target::Batch(sequence));
        window.set_property("delivery-visible", true.into())?;
        Ok(())
    }

    /// Attach the exact browser receipt and unqueue the delivered job.
    /// # Errors
    /// Returns a mismatched receipt or invalid browser binding.
    pub(super) fn finish_batch_file(
        &mut self,
        window: &ComponentInstance,
        host: &Function,
        artifact: Artifact,
        receipt: &Receipt,
    ) -> UiResult<Next> {
        let Some(Target::Batch(sequence)) = self.delivery.target.as_mut() else {
            return Err("This batch export is no longer available.".into());
        };
        let item = sequence
            .items
            .pop_front()
            .ok_or("This batch has no outstanding export.")?;
        let confirmed = if let Receipt::Saved { id, name } = receipt {
            sequence.saved = sequence.saved.saturating_add(1);
            Some((*id, name.clone()))
        } else {
            sequence.requested.push(item.result);
            None
        };
        sequence.present(window)?;
        if sequence.items.is_empty() {
            if sequence.requested.is_empty() {
                text(
                    window,
                    "delivery-status",
                    &format!("Saved {} files.", sequence.saved),
                )?;
            } else {
                text(
                    window,
                    "delivery-status",
                    &format!(
                        "Saved {} files. Requested {} downloads.",
                        sequence.saved,
                        sequence.requested.len()
                    ),
                )?;
                window.set_property("delivery-can-acknowledge", true.into())?;
            }
            send(
                host,
                &json!({ "type": "forget-batch-folder", "id": sequence.id }),
            )?;
        }
        let next = (!sequence.items.is_empty()).then_some(artifact);
        if let Some(result) = self
            .results
            .iter_mut()
            .find(|result| result.generation.id == item.result)
        {
            result.record(Kind::Image, receipt.clone());
        }
        self.refresh_delivery_receipts(window)?;
        self.notify_unsaved(host)?;
        if confirmed.is_some() {
            self.remember_recipe(host, artifact)?;
        }
        Ok(Next::Batch(Box::new(Settled {
            item,
            confirmed,
            next,
        })))
    }

    /// Continue with the same authorized directory and frozen encoder options.
    /// # Errors
    /// Returns an exhausted job queue or failed browser dispatch.
    pub(in crate::browser::session) fn continue_batch_delivery(
        &mut self,
        window: &ComponentInstance,
        host: &Function,
        artifact: Artifact,
    ) -> UiResult {
        let id = self.request_id()?;
        let Some(Target::Batch(sequence)) = self.delivery.target.as_ref() else {
            return Ok(());
        };
        let command = sequence.command(id, artifact, self.delivery.can_pick_folder)?;
        self.publish_delivery(window, host, id, Output::Batch(artifact), &command)
    }
}
