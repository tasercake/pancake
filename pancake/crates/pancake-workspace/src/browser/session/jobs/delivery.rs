//! Frozen result selection and confirmed browser delivery state.

use std::collections::{BTreeSet, VecDeque};
use std::path::Path;

use js_sys::Function;
use pancake::config::BitDepth;
use pancake::result_export::Artifact;
use pancake::retouch::delivery::Artifact as EditorArtifact;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use slint::{Image, SharedString};
use slint_interpreter::{ComponentInstance, Value};

use super::super::retouch::Snapshot;
use super::{Jobs, Retained, send};
use crate::contract;
use crate::delivery::{self as shared, Draft};
use crate::presentation::{self as view, UiResult, text};

mod batch;
pub(in crate::browser::session) use batch::{
    Item as BatchDeliveryItem, Settled as BatchDeliverySettled,
};

/// Browser disposition of a specific destination request.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(in crate::browser::session) enum DeliveryOutcome {
    /// The writable stream closed successfully.
    Saved,
    /// A durable editable project in the browser profile.
    SavedLocal,
    /// A download was requested through the browser.
    Download,
    /// The picker or export was cancelled before committing.
    Cancelled,
    /// The destination or encoder returned an error.
    Failed,
}

/// Actions that the browser session applies after a file settles.
#[derive(Debug)]
pub(in crate::browser::session) enum Next {
    /// The current workspace and draft stay open.
    Stay,
    /// Resume the workspace action carried by a complete stack queue.
    Leave,
    /// One batch photo settled, allowing the catalog to record its exact job.
    Batch(Box<BatchDeliverySettled>),
    /// Mark the captured project save point and, if requested, resume leaving.
    Project {
        /// Editor state acknowledged by the file publication.
        snapshot: Snapshot,
        /// Physical receipt identity, available only after a confirmed file close.
        receipt: Option<u32>,
        /// A workspace transition is waiting for the project.
        continuing: bool,
    },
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
    /// Original frame identity and registration for each attributable pixel.
    SourceAttribution,
    /// Flattened photo of the edited revision.
    EditedImage,
    /// Temporary area selection in the edit canvas.
    Selection,
    /// Editable project with external capture references.
    Project,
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

    /// Address the receipt slot for the exported editor artifact.
    const fn edited(artifact: EditorArtifact) -> Self {
        match artifact {
            EditorArtifact::Image { .. } => Self::EditedImage,
            EditorArtifact::SelectionMask => Self::Selection,
            EditorArtifact::Project => Self::Project,
        }
    }

    /// Name this artifact in the result's receipt model.
    const fn label(self) -> &'static str {
        match self {
            Self::Image => "Fused image",
            Self::Depth => "Depth map",
            Self::Wiggle => "Wiggle animation",
            Self::SourceAttribution => "Source attribution",
            Self::EditedImage => "Retouched image",
            Self::Selection => "Selection mask",
            Self::Project => "Editable project",
        }
    }
}

/// The result row distinguishes closed streams from browser download requests.
#[derive(Clone, Debug)]
pub(super) enum Receipt {
    /// A file with this name was confirmed by the writable stream.
    Saved {
        /// Browser-owned identity of the destination request.
        id: u32,
        /// Actual name returned from the browser picker.
        name: String,
    },
    /// The browser received a download request with this name.
    Requested(String),
    /// The photographer verified completion in the Downloads list.
    Downloaded(String),
}

impl Receipt {
    /// Present a written destination or an explicitly unconfirmed request.
    pub(super) fn label(&self) -> String {
        match self {
            Self::Saved { name, .. } => format!("Saved {name}"),
            Self::Requested(name) => format!("Download requested for {name}"),
            Self::Downloaded(name) => format!("Download confirmed · {name}"),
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
    awaiting_download: Option<Kind>,
    /// Downloads the user has acknowledged during this sequence.
    acknowledged: BTreeSet<usize>,
}

/// Open draft rooted in either an immutable result or a frozen editor revision.
#[derive(Debug)]
enum Target {
    /// One or more retained stacks sharing the current photo recipe.
    Stack(Sequence),
    /// Completed submissions from various projects sharing one photo recipe.
    Batch(batch::Sequence),
    /// Retouch output for one captured editor state.
    Edit {
        /// Exact document and save point captured when opening.
        snapshot: Snapshot,
        /// A pending workspace action is waiting for a project save.
        continuing: bool,
        /// Whether the user opened the separate project action.
        project: bool,
        /// True while asking the user to acknowledge a requested project download.
        awaiting_download: bool,
    },
}

/// Output captured by a single destination request.
#[derive(Clone, Copy, Debug)]
enum Output {
    /// One retained result and its chosen recipe.
    Stack {
        /// Retained result ordinal.
        index: usize,
        /// Immutable result export options.
        artifact: Artifact,
    },
    /// The front job's photographic encoding options.
    Batch(Artifact),
    /// Artifact addressed to the editor snapshot in the current draft.
    Edit(EditorArtifact),
}

/// Commit knowledge tied to the worker request that owns the bytes.
#[derive(Debug)]
struct Publication {
    /// Browser file chooser and worker message identity.
    id: u32,
    /// Frozen output, independent of sheet edits.
    output: Output,
}

/// Export data separate from rendering and import state.
#[derive(Debug, Default)]
pub(super) struct Delivery {
    /// Worker identity and UI serial of the single export preview in flight.
    preview: Option<(u32, i32)>,
    /// Open sheet and the results it will work through.
    target: Option<Target>,
    /// File picker, worker and publication for at most one result.
    publication: Option<Publication>,
    /// Local profile value changed only after a confirmed write.
    recipe: Option<PhotoRecipe>,
    /// Browser permission capability from the host adapter.
    can_pick: bool,
    /// A writable directory can be authorized for the whole batch.
    can_pick_folder: bool,
}

impl Delivery {
    /// Is a picker, encoder, or file commit still in flight?
    pub(super) const fn busy(&self) -> bool {
        self.publication.is_some()
    }

    /// Reset only the per-workspace draft and requests.
    pub(super) fn clear(&mut self) {
        self.target = None;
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
        can_pick_folder: bool,
    ) -> UiResult {
        self.delivery.recipe = Some(PhotoRecipe::read(window, stored)?);
        self.delivery.can_pick = can_pick;
        self.delivery.can_pick_folder = can_pick_folder;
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
            let items = self
                .results
                .iter()
                .enumerate()
                .map(|(index, entry)| batch::Item {
                    photo: shared::project_photo(0, index, &entry.name, &entry.first_source),
                    result: entry.generation.id,
                })
                .collect();
            return self.open_batch_delivery(window, items);
        }
        let selected = if ordinal == -1_i32 {
            Self::selection(window, "selected-result")?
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
            .filter_map(|(index, retained)| (!retained.has_fused_copy()).then_some(index))
            .collect();
        self.open_sequence(window, unsaved, Scope::Leave)
    }

    /// Identify the exact edited revision and open its output or workfile choices.
    /// # Errors
    /// Returns a rejected binding or unavailable selection.
    pub(in crate::browser::session) fn open_retouch_delivery(
        &mut self,
        window: &ComponentInstance,
        snapshot: Snapshot,
        kind: i32,
        continuing: bool,
    ) -> UiResult {
        if self.delivery.busy() {
            return Ok(());
        }
        if !matches!(kind, 0_i32 | 6_i32 | 7_i32) {
            return Err("Choose an available Retouch output.".into());
        }
        let project = kind == 7_i32;
        self.prepare_draft(window, if project { "project" } else { "retouch" }, kind)?;
        let label = format!("Retouch revision {}", snapshot.revision);
        let [width, height] = snapshot.dimensions;
        let base = self
            .results
            .iter()
            .find(|result| result.generation.id == snapshot.document);
        let (title, stem) = base.map_or_else(
            || {
                snapshot.project_name.as_ref().map_or_else(
                    || (label.clone(), format!("retouch-r{}", snapshot.revision)),
                    |name| {
                        let suggestion = shared::suggest_stem(Path::new(name), "retouch", 0);
                        let base = suggestion.strip_suffix("-01").unwrap_or(&suggestion);
                        (
                            format!("{name} · {label}"),
                            format!("{base}-r{}", snapshot.revision),
                        )
                    },
                )
            },
            |result| {
                (
                    format!("{} · {label}", result.name),
                    format!(
                        "{}-retouch-r{}",
                        shared::render_stem(&result.first_source, &result.name),
                        snapshot.revision
                    ),
                )
            },
        );
        let (heading, summary) = if project {
            ("Save project", format!("{title} · {width} × {height} px"))
        } else {
            (title.as_str(), format!("{width} × {height} px"))
        };
        text(window, "delivery-title", heading)?;
        text(window, "delivery-summary", &summary)?;
        text(window, "delivery-name", &stem)?;
        text(window, "delivery-queue-label", "")?;
        window.set_property("delivery-has-depth", false.into())?;
        window.set_property("delivery-has-attribution", false.into())?;
        window.set_property("delivery-has-profile", false.into())?;
        window.set_property("delivery-has-selection", snapshot.has_selection.into())?;
        text(
            window,
            "delivery-preview-target",
            &format!("retouch/{}:{}", snapshot.document, snapshot.revision),
        )?;
        self.delivery.target = Some(Target::Edit {
            snapshot,
            continuing,
            project,
            awaiting_download: false,
        });
        window.set_property("delivery-visible", true.into())?;
        Ok(())
    }

    /// Update the current workfile directly, using the browser's project storage when needed.
    /// # Errors
    /// Returns a workspace binding or browser publication error.
    pub(in crate::browser::session) fn save_current_retouch(
        &mut self,
        window: &ComponentInstance,
        host: &Function,
        snapshot: Snapshot,
        download: bool,
    ) -> UiResult {
        if self.delivery.busy() {
            return Ok(());
        }
        let id = self.request_id()?;
        let name = snapshot
            .project_name
            .clone()
            .filter(|name| name.ends_with(".pancake"))
            .unwrap_or_else(|| format!("retouch-r{}.pancake", snapshot.revision));
        let artifact = EditorArtifact::Project;
        let command = json!({
            "type": "export", "id": id, "result": snapshot.document, "document": snapshot.document,
            "savePoint": snapshot.save_point, "name": name, "mime": artifact.mime(), "suffixes": artifact.suffixes(),
            "artifact": wire_retouch(artifact), "quickProject": true, "downloadProject": download,
        });
        self.delivery.target = Some(Target::Edit {
            snapshot,
            project: true,
            continuing: false,
            awaiting_download: false,
        });
        self.publish_delivery(window, host, id, Output::Edit(artifact), &command)?;
        let label = if download {
            "Preparing project download…"
        } else {
            "Saving project…"
        };
        text(window, "retouch-status", label)?;
        text(window, "stack-status", label)
    }

    /// Restore remembered image choices and clear prior delivery messages.
    /// # Errors
    /// Returns a Slint binding or settings error.
    fn prepare_draft(&self, window: &ComponentInstance, scope: &str, kind: i32) -> UiResult {
        text(window, "delivery-scope", scope)?;
        window.set_property("delivery-kind", kind.into())?;
        if let Some(recipe) = self.delivery.recipe.as_ref() {
            recipe.apply(window)?;
        }
        text(window, "delivery-status", "")?;
        text(window, "delivery-error", "")?;
        text(window, "delivery-destination", self.delivery.destination())?;
        window.set_property("delivery-can-acknowledge", false.into())?;
        Ok(())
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
        self.prepare_draft(window, "result", 0_i32)?;
        window.set_property("delivery-has-selection", false.into())?;
        self.delivery.target = Some(Target::Stack(Sequence {
            total: results.len(),
            results,
            scope,
            awaiting_download: None,
            acknowledged: BTreeSet::new(),
        }));
        self.show_delivery_result(window)?;
        window.set_property("delivery-visible", true.into())?;
        Ok(())
    }

    /// Describe the exact result backing the next file, independent of the viewer.
    /// # Errors
    /// Returns a missing result or Slint binding failure.
    fn show_delivery_result(&self, window: &ComponentInstance) -> UiResult {
        let Some(Target::Stack(sequence)) = self.delivery.target.as_ref() else {
            return Err("No stack export is open.".into());
        };
        let index = *sequence
            .results
            .front()
            .ok_or("Select a retained result first.")?;
        let result = self.results.get(index).ok_or("Result no longer exists.")?;
        text(
            window,
            "delivery-preview-target",
            &result.generation.id.to_string(),
        )?;
        text(window, "delivery-title", &result.name)?;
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
            &shared::render_stem(&result.first_source, &result.name),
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
        let specialists = sequence.scope == Scope::Selected;
        window.set_property(
            "delivery-has-depth",
            (specialists && geometry.depth_bytes != 0).into(),
        )?;
        window.set_property(
            "delivery-has-attribution",
            (specialists && geometry.inspection_bytes != 0).into(),
        )?;
        Ok(())
    }

    /// Request the frozen result's delivery artifact without touching the workspace viewer.
    /// # Errors
    /// Returns a missing result or an invalid worker or preview binding.
    pub(in crate::browser::session) fn request_export_preview(
        &mut self,
        window: &ComponentInstance,
        host: &Function,
    ) -> UiResult {
        if !view::value::<bool>(window, "delivery-visible")? {
            return Ok(());
        }
        window.set_property("delivery-preview-image", Image::default().into())?;
        text(window, "delivery-preview-status", "Preparing preview…")?;
        if self.delivery.preview.is_some() {
            return Ok(());
        }
        let serial = view::value(window, "delivery-preview-serial")?;
        let id = self.request_id()?;
        let command = match self.delivery.target.as_ref() {
            Some(Target::Stack(sequence)) => {
                let result = sequence
                    .results
                    .front()
                    .and_then(|index| self.results.get(*index))
                    .ok_or("The export result is unavailable.")?
                    .generation
                    .id;
                let artifact = shared::preview_artifact(window)?;
                json!({"type": "export-preview", "id": id, "result": result, "artifact": wire_artifact(artifact)})
            }
            Some(Target::Edit {
                snapshot,
                project: false,
                ..
            }) => {
                let artifact = shared::retouch_preview_artifact(window)?;
                json!({"type": "retouch-export-preview", "id": id, "document": snapshot.document,
                    "result": snapshot.document, "revision": snapshot.revision, "artifact": wire_retouch(artifact)})
            }
            _ => return Ok(()),
        };
        send(host, &command)?;
        self.delivery.preview = Some((id, serial));
        Ok(())
    }

    /// Accept one matching export preview or request the newer draft queued behind it.
    /// # Errors
    /// Returns a display binding failure or an unavailable preview request.
    pub(super) fn receive_export_preview(
        &mut self,
        window: &ComponentInstance,
        host: &Function,
        id: u32,
        picture: UiResult<Image>,
    ) -> UiResult {
        let Some((pending, serial)) = self.delivery.preview else {
            return Ok(());
        };
        if pending != id {
            return Ok(());
        }
        self.delivery.preview = None;
        if !view::value::<bool>(window, "delivery-visible")? {
            return Ok(());
        }
        if serial != view::value::<i32>(window, "delivery-preview-serial")? {
            return self.request_export_preview(window, host);
        }
        match picture {
            Ok(image) => {
                window.set_property("delivery-preview-image", image.into())?;
                text(window, "delivery-preview-status", "")
            }
            Err(error) => text(window, "delivery-preview-status", &error.to_string()),
        }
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
        let id = self.request_id()?;
        let (output, command) = self.publication_request(window, args, id)?;
        self.publish_delivery(window, host, id, output, &command)
    }

    /// Send one frozen file through the common browser publication path.
    /// # Errors
    /// Returns a dynamic state binding or an unavailable host.
    fn publish_delivery(
        &mut self,
        window: &ComponentInstance,
        host: &Function,
        id: u32,
        output: Output,
        command: &Json,
    ) -> UiResult {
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
        if !matches!(output, Output::Batch(_)) {
            text(window, "delivery-destination", self.delivery.destination())?;
        }
        self.delivery.publication = Some(Publication { id, output });
        let dispatch = send(host, command);
        if let Err(error) = dispatch {
            let _next = self.settle_delivery(
                window,
                host,
                id,
                DeliveryOutcome::Failed,
                &error.to_string(),
                &[],
            )?;
        }
        Ok(())
    }

    /// Resolve the shared controls against the frozen result or editor.
    /// # Errors
    /// Returns an invalid artifact or a stale draft.
    fn publication_request(
        &mut self,
        window: &ComponentInstance,
        args: &[Value],
        id: u32,
    ) -> UiResult<(Output, Json)> {
        match self.delivery.target.as_mut().ok_or("Open Export first.")? {
            Target::Batch(sequence) => {
                let artifact = shared::batch_artifact(window, args)?;
                Ok((
                    Output::Batch(artifact),
                    sequence.command(id, artifact, self.delivery.can_pick_folder)?,
                ))
            }
            Target::Stack(sequence) => {
                let Draft {
                    artifact,
                    file_name,
                } = shared::request(window, args)?;
                let index = *sequence
                    .results
                    .front()
                    .ok_or("Select a retained result first.")?;
                let result = self.results.get(index).ok_or("Result no longer exists.")?;
                let specialists = sequence.scope == Scope::Selected;
                let available = match artifact {
                    Artifact::Image { .. } => true,
                    Artifact::Depth | Artifact::Wiggle { .. } => {
                        specialists && result.geometry.depth_bytes != 0
                    }
                    Artifact::SourceAttribution => {
                        specialists && result.geometry.inspection_bytes != 0
                    }
                };
                if !available {
                    return Err("This result does not have the selected artifact.".into());
                }
                sequence.awaiting_download = None;
                Ok((
                    Output::Stack { index, artifact },
                    json!({
                        "type": "export", "id": id, "result": result.generation.id, "name": file_name,
                        "mime": artifact.mime(), "suffixes": artifact.suffixes(), "artifact": wire_artifact(artifact),
                    }),
                ))
            }
            Target::Edit {
                snapshot,
                project,
                awaiting_download,
                ..
            } => {
                let shared::RetouchDraft {
                    artifact,
                    file_name,
                } = shared::request_retouch(window, args)?;
                if (artifact == EditorArtifact::Project) != *project
                    || (artifact == EditorArtifact::SelectionMask && !snapshot.has_selection)
                {
                    return Err("This Retouch revision has no matching output.".into());
                }
                *awaiting_download = false;
                Ok((
                    Output::Edit(artifact),
                    json!({
                        "type": "export", "id": id, "result": snapshot.document, "document": snapshot.document,
                        "savePoint": snapshot.save_point, "name": file_name, "mime": artifact.mime(),
                        "suffixes": artifact.suffixes(), "artifact": wire_retouch(artifact),
                    }),
                ))
            }
        }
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

    /// Advance only the exact draft whose catalog the worker prepared.
    pub(in crate::browser::session) fn retouch_prepared(
        &mut self,
        document: u32,
        before: &[u32],
        after: Vec<u32>,
    ) {
        if let Some(Target::Edit { snapshot, .. }) = self.delivery.target.as_mut()
            && snapshot.document == document
            && snapshot.save_point == before
        {
            snapshot.save_point = after;
        }
    }

    /// Settle a file action and report the next step for the browser session.
    /// # Errors
    /// Returns an invalid receipt binding or browser notification failure.
    pub(in crate::browser::session) fn settle_delivery(
        &mut self,
        window: &ComponentInstance,
        host: &Function,
        id: u32,
        outcome: DeliveryOutcome,
        detail: &str,
        replaced: &[u32],
    ) -> UiResult<Next> {
        if self
            .delivery
            .publication
            .as_ref()
            .is_none_or(|request| request.id != id)
        {
            return Ok(Next::Stay);
        }
        let Some(request) = self.delivery.publication.take() else {
            return Ok(Next::Stay);
        };
        window.set_property("delivery-busy", false.into())?;
        window.set_property("host-busy", false.into())?;
        let quick_project = matches!(request.output, Output::Edit(EditorArtifact::Project))
            && !view::value::<bool>(window, "delivery-visible")?;
        if quick_project {
            let message = match outcome {
                DeliveryOutcome::Cancelled => "Save cancelled.".into(),
                DeliveryOutcome::Failed => {
                    crate::recovery::save_failed(window, detail, true)?;
                    "Project save failed".into()
                }
                DeliveryOutcome::Saved => format!("Saved {detail}"),
                DeliveryOutcome::SavedLocal => {
                    "Saved in this browser. Use Save As for a copy.".into()
                }
                DeliveryOutcome::Download => format!("Download requested for {detail}"),
            };
            text(window, "retouch-status", &message)?;
            text(window, "stack-status", &message)?;
        }
        match outcome {
            DeliveryOutcome::Cancelled => text(window, "delivery-status", "Export cancelled.")?,
            DeliveryOutcome::Failed => {
                text(window, "delivery-status", "Export failed.")?;
                text(window, "delivery-error", detail)?;
            }
            DeliveryOutcome::Saved | DeliveryOutcome::SavedLocal | DeliveryOutcome::Download => {
                let confirmed = matches!(
                    outcome,
                    DeliveryOutcome::Saved | DeliveryOutcome::SavedLocal
                );
                let receipt = if confirmed {
                    Receipt::Saved {
                        id,
                        name: detail.to_owned(),
                    }
                } else {
                    Receipt::Requested(detail.to_owned())
                };
                text(window, "delivery-status", &receipt.label())?;
                if !matches!(request.output, Output::Batch(_)) {
                    text(
                        window,
                        "delivery-destination",
                        if confirmed {
                            detail
                        } else {
                            self.delivery.destination()
                        },
                    )?;
                }
                if !replaced.is_empty() {
                    for result in &mut self.results {
                        result.remove_replaced(replaced);
                    }
                }
                return self.record_delivery(window, host, request.output, receipt);
            }
        }
        Ok(Next::Stay)
    }

    /// Update the appropriate receipt while guarding edited and fused work independently.
    /// # Errors
    /// Returns an invalid receipt binding or browser host dispatch error.
    fn record_delivery(
        &mut self,
        window: &ComponentInstance,
        host: &Function,
        output: Output,
        receipt: Receipt,
    ) -> UiResult<Next> {
        let confirmed = match receipt {
            Receipt::Saved { id, .. } => Some(id),
            Receipt::Requested(_) | Receipt::Downloaded(_) => None,
        };
        match output {
            Output::Batch(artifact) => {
                return self.finish_batch_file(window, host, artifact, &receipt);
            }
            Output::Stack { index, artifact } => {
                let kind = Kind::of(artifact);
                if let Some(result) = self.results.get_mut(index) {
                    result.record(kind, receipt);
                }
                self.refresh_delivery_receipts(window)?;
                self.notify_unsaved(host)?;
                if confirmed.is_some() {
                    self.remember_recipe(host, artifact)?;
                    return self.advance_delivery(window);
                }
                if let Some(Target::Stack(sequence)) = self.delivery.target.as_mut() {
                    sequence.awaiting_download = Some(kind);
                    window.set_property("delivery-can-acknowledge", true.into())?;
                }
            }
            Output::Edit(artifact) => {
                if let Some(Target::Edit {
                    snapshot,
                    awaiting_download,
                    ..
                }) = self.delivery.target.as_mut()
                {
                    if let Some(result) = self
                        .results
                        .iter_mut()
                        .find(|result| result.generation.id == snapshot.document)
                    {
                        result.record(Kind::edited(artifact), receipt);
                    }
                    if confirmed.is_none() && artifact == EditorArtifact::Project {
                        *awaiting_download = true;
                        window.set_property("delivery-can-acknowledge", true.into())?;
                    }
                }
                self.refresh_delivery_receipts(window)?;
                self.notify_unsaved(host)?;
                if confirmed.is_some() {
                    match artifact {
                        EditorArtifact::Project => {
                            return self.accept_project(window, confirmed);
                        }
                        EditorArtifact::Image {
                            format,
                            depth,
                            quality,
                        } => {
                            self.remember_recipe(
                                host,
                                Artifact::Image {
                                    format,
                                    depth,
                                    quality,
                                },
                            )?;
                        }
                        EditorArtifact::SelectionMask => {}
                    }
                }
            }
        }
        Ok(Next::Stay)
    }

    /// Persist a successfully delivered fused or edited photo recipe.
    /// # Errors
    /// Returns a browser host dispatch failure.
    fn remember_recipe(&mut self, host: &Function, artifact: Artifact) -> UiResult {
        if let Some(recipe) = PhotoRecipe::from_artifact(artifact) {
            send(
                host,
                &json!({ "type": "store-export-recipe", "value": &recipe }),
            )?;
            self.delivery.recipe = Some(recipe);
        }
        Ok(())
    }

    /// Leave the current request unconfirmed but allow the user to advance explicitly.
    /// # Errors
    /// Returns a stale result or a Slint binding failure.
    pub(in crate::browser::session) fn acknowledge_delivery(
        &mut self,
        window: &ComponentInstance,
        host: &Function,
    ) -> UiResult<Next> {
        match self.delivery.target.as_mut() {
            Some(Target::Stack(sequence)) if sequence.awaiting_download.is_some() => {
                let kind = sequence
                    .awaiting_download
                    .take()
                    .ok_or("No requested download.")?;
                if let Some(index) = sequence.results.front() {
                    let _new = sequence.acknowledged.insert(*index);
                    if let Some(result) = self.results.get_mut(*index) {
                        result.confirm_download(kind);
                    }
                }
                window.set_property("delivery-can-acknowledge", false.into())?;
                self.refresh_delivery_receipts(window)?;
                self.notify_unsaved(host)?;
                self.advance_delivery(window)
            }
            Some(Target::Batch(sequence)) if !sequence.requested.is_empty() => {
                let requested = std::mem::take(&mut sequence.requested);
                for result in &mut self.results {
                    if requested.contains(&result.generation.id) {
                        result.confirm_download(Kind::Image);
                    }
                }
                window.set_property("delivery-can-acknowledge", false.into())?;
                text(
                    window,
                    "delivery-status",
                    &format!("Confirmed {} downloads.", requested.len()),
                )?;
                self.refresh_delivery_receipts(window)?;
                self.notify_unsaved(host)?;
                Ok(Next::Stay)
            }
            Some(Target::Edit {
                awaiting_download, ..
            }) if *awaiting_download => {
                *awaiting_download = false;
                window.set_property("delivery-can-acknowledge", false.into())?;
                self.accept_project(window, None)
            }
            _ => Ok(Next::Stay),
        }
    }

    /// Acknowledge the written or explicitly confirmed download of the frozen save point.
    /// # Errors
    /// Returns an invalid Slint binding.
    fn accept_project(
        &mut self,
        window: &ComponentInstance,
        receipt: Option<u32>,
    ) -> UiResult<Next> {
        let Some(Target::Edit {
            snapshot,
            continuing,
            ..
        }) = self.delivery.target.as_ref()
        else {
            return Ok(Next::Stay);
        };
        let next = Next::Project {
            snapshot: snapshot.clone(),
            receipt,
            continuing: *continuing,
        };
        if *continuing {
            self.delivery.target = None;
            window.set_property("delivery-visible", false.into())?;
        }
        Ok(next)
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
        if let Some(Target::Batch(sequence)) = self.delivery.target.as_ref() {
            send(
                host,
                &json!({ "type": "forget-batch-folder", "id": sequence.id }),
            )?;
        }
        let leaving = matches!(
            self.delivery.target.take(),
            Some(
                Target::Stack(Sequence {
                    scope: Scope::Leave,
                    ..
                }) | Target::Edit {
                    continuing: true,
                    ..
                }
            ),
        );
        window.set_property("delivery-visible", false.into())?;
        Ok(leaving)
    }

    /// Prepare the next user-activated picker or complete the leave action.
    /// # Errors
    /// Returns a stale queued result or Slint binding error.
    fn advance_delivery(&mut self, window: &ComponentInstance) -> UiResult<Next> {
        let Some(Target::Stack(sequence)) = self.delivery.target.as_mut() else {
            return Ok(Next::Stay);
        };
        if sequence.scope == Scope::Selected {
            return Ok(Next::Stay);
        }
        let _completed = sequence.results.pop_front();
        if sequence.results.is_empty() && sequence.scope == Scope::Leave {
            sequence.results = self
                .results
                .iter()
                .enumerate()
                .filter_map(|(index, result)| {
                    (!result.has_fused_copy() && !sequence.acknowledged.contains(&index))
                        .then_some(index)
                })
                .collect();
            if !sequence.results.is_empty() {
                sequence.total = sequence.results.len();
                text(
                    window,
                    "delivery-status",
                    "A previous export needs its own file. Choose another destination.",
                )?;
            }
        }
        if sequence.results.is_empty() {
            let leaving = sequence.scope == Scope::Leave;
            self.delivery.target = None;
            window.set_property("delivery-visible", false.into())?;
            return Ok(if leaving { Next::Leave } else { Next::Stay });
        }
        text(window, "delivery-destination", self.delivery.destination())?;
        self.show_delivery_result(window)?;
        Ok(Next::Stay)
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
            .filter(|retained| !retained.has_fused_copy())
            .count()
    }

    /// Browser handles still associated with a confirmed result artifact.
    pub(in crate::browser::session) fn delivery_receipt_ids(
        &self,
    ) -> impl Iterator<Item = u32> + '_ {
        self.results
            .iter()
            .flat_map(|result| result.receipts.values().flatten())
            .filter_map(|receipt| match receipt {
                Receipt::Saved { id, .. } => Some(*id),
                Receipt::Requested(_) | Receipt::Downloaded(_) => None,
            })
    }
}

impl Retained {
    /// Keep known good copies even when another file is requested or replaced.
    pub(in crate::browser::session) fn has_fused_copy(&self) -> bool {
        self.receipts.get(&Kind::Image).is_some_and(|receipts| {
            receipts
                .iter()
                .any(|receipt| matches!(receipt, Receipt::Saved { .. } | Receipt::Downloaded(_)))
        })
    }

    /// Retain actual copies and one pending download receipt per artifact.
    fn record(&mut self, artifact: Kind, receipt: Receipt) {
        let receipts = self.receipts.entry(artifact).or_default();
        receipts.retain(|prior| matches!(prior, Receipt::Saved { .. } | Receipt::Downloaded(_)));
        receipts.push(receipt);
    }

    /// Keep a photographer-confirmed download on the exact requested artifact.
    fn confirm_download(&mut self, artifact: Kind) {
        if let Some(receipt) = self
            .receipts
            .get_mut(&artifact)
            .and_then(|copies| copies.last_mut())
            && let Receipt::Requested(name) = receipt
        {
            *receipt = Receipt::Downloaded(std::mem::take(name));
        }
    }

    /// A confirmed replacement retires only matching physical-file receipts.
    fn remove_replaced(&mut self, replaced: &[u32]) {
        self.receipts.retain(|_, receipts| {
            receipts.retain(
                |receipt| !matches!(receipt, Receipt::Saved { id, .. } if replaced.contains(id)),
            );
            !receipts.is_empty()
        });
    }

    /// Each description conveys the actual known outcome of its artifact.
    fn receipt_label(&self) -> SharedString {
        self.receipts
            .iter()
            .filter_map(|(artifact, receipts)| {
                receipts
                    .last()
                    .map(|receipt| format!("{} · {}", artifact.label(), receipt.label()))
            })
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

/// Copy the typed Retouch request to the dedicated worker.
fn wire_retouch(artifact: EditorArtifact) -> Json {
    match artifact {
        EditorArtifact::Image {
            format,
            depth,
            quality,
        } => wire_artifact(Artifact::Image {
            format,
            depth,
            quality,
        }),
        EditorArtifact::SelectionMask => json!({ "kind": "selection-mask" }),
        EditorArtifact::Project => json!({ "kind": "project" }),
    }
}
