//! Shared Batch inspector controls for the graphical hosts.

use std::collections::BTreeSet;

use pancake::project::{Batch, Phase, SkippedBracket, Tab};
use serde_json::Value as Json;
use slint::{ModelRc, SharedString, VecModel};
use slint_interpreter::ComponentInstance;

use super::row;
use crate::{
    contract,
    presentation::{self as view, UiResult},
};

/// Projects currently offered for a deliberate submission.
#[derive(Debug)]
struct Draft {
    /// Visible tab identities in their presented order.
    candidates: Vec<u32>,
    /// The subset the user intends to submit.
    selected: BTreeSet<u32>,
    /// Folders that could not be opened as projects.
    skipped: Vec<SkippedBracket>,
}

/// Window-local batch controls. The shared Batch stores the actual admitted jobs.
#[derive(Debug, Default)]
pub struct BatchView {
    /// Whether to start another stack after the current one.
    pub continuing: bool,
    /// Optional import review or selection of open projects.
    draft: Option<Draft>,
}

impl BatchView {
    /// Start with newly imported brackets selected and expose any skips.
    pub fn imported(&mut self, projects: Vec<u32>, skipped: Vec<SkippedBracket>) {
        self.draft = Some(Draft {
            selected: projects.iter().copied().collect(),
            candidates: projects,
            skipped,
        });
    }

    /// Offer the open projects for manual selection.
    pub fn choose(&mut self, batch: &Batch) {
        self.draft = Some(Draft {
            candidates: batch
                .tabs()
                .iter()
                .filter(|tab| !tab.document.recipe.frames.is_empty())
                .map(|tab| tab.id)
                .collect(),
            selected: BTreeSet::new(),
            skipped: Vec::new(),
        });
    }

    /// Toggle a valid draft row.
    pub fn toggle(&mut self, batch: &Batch, id: u32) {
        if let Some(draft) = &mut self.draft
            && draft.candidates.contains(&id)
            && batch
                .tabs()
                .iter()
                .any(|tab| tab.id == id && available(tab, batch))
            && !draft.selected.remove(&id)
        {
            let _selected = draft.selected.insert(id);
        }
    }

    /// Leave the review without submitting it.
    pub fn dismiss(&mut self) {
        self.draft = None;
    }

    /// Freeze the chosen projects as one catalog mutation.
    /// # Errors
    /// Returns an unavailable selection or a full batch.
    pub fn submit(&mut self, batch: &mut Batch) -> Result<(), String> {
        let draft = self.draft.as_ref().ok_or("Choose the projects to stack.")?;
        let mut staged = batch.clone();
        let mut count = 0_usize;
        for id in &draft.candidates {
            if draft.selected.contains(id)
                && batch
                    .tabs()
                    .iter()
                    .any(|tab| tab.id == *id && available(tab, batch))
            {
                let _job = staged.enqueue(*id)?;
                count = count.saturating_add(1);
            }
        }
        if count == 0 {
            return Err("Choose at least one project to stack.".into());
        }
        *batch = staged;
        self.dismiss();
        Ok(())
    }

    /// Show selection, job statuses and available controls in one place.
    /// # Errors
    /// Returns an invalid batch or workspace binding.
    pub(super) fn show(&self, window: &ComponentInstance, batch: &Batch) -> UiResult {
        self.show_draft(window, batch)?;
        self.show_jobs(window, batch)
    }

    /// Present the new or existing brackets offered for review.
    /// # Errors
    /// Returns an invalid tab or workspace binding.
    fn show_draft(&self, window: &ComponentInstance, batch: &Batch) -> UiResult {
        let mut candidates = Vec::new();
        let mut skipped = Vec::new();
        let mut selected = 0_i32;
        if let Some(draft) = &self.draft {
            let contract = contract::load()?;
            for id in &draft.candidates {
                let Some(tab) = batch.tabs().iter().find(|tab| tab.id == *id) else {
                    continue;
                };
                let pending = batch.pending(*id);
                let recipe = &tab.document.recipe;
                let error = recipe.validate_stack().err();
                let enabled = !pending && error.is_none();
                let checked = enabled && draft.selected.contains(id);
                selected = selected.saturating_add(i32::from(checked));
                let method = contract.method(recipe.settings.method)?;
                let label = if pending {
                    "Already waiting or running".to_owned()
                } else {
                    error.unwrap_or_else(|| {
                        format!(
                            "{} frames · {}",
                            recipe.included_paths().count(),
                            method.label
                        )
                    })
                };
                candidates.push(row([
                    ("id", i32::try_from(*id)?.into()),
                    (
                        "title",
                        SharedString::from(tab.document.name.as_str()).into(),
                    ),
                    ("detail", SharedString::from(label).into()),
                    ("checked", checked.into()),
                    ("enabled", enabled.into()),
                ]));
            }
            skipped.extend(draft.skipped.iter().map(|entry| {
                SharedString::from(format!("{} · {}", entry.folder.display(), entry.reason))
            }));
        }
        window.set_property("batch-choosing", self.draft.is_some().into())?;
        window.set_property("batch-selected", selected.into())?;
        window.set_property(
            "batch-candidates",
            ModelRc::new(VecModel::from(candidates)).into(),
        )?;
        view::names(window, "batch-skipped", skipped)
    }

    /// Publish terminal rows and the controls for acknowledged work.
    /// # Errors
    /// Returns a missing project or workspace binding.
    fn show_jobs(&self, window: &ComponentInstance, batch: &Batch) -> UiResult {
        let mut counts = [0_u32; 4];
        let mut rows = Vec::new();
        for job in batch.jobs() {
            let tab = batch.tab(job.project)?;
            let (status, mut detail, bucket) = match &job.phase {
                Phase::Waiting if job.interrupted => (
                    "Interrupted",
                    "Starts again when you resume.".into(),
                    1_usize,
                ),
                Phase::Waiting => ("Waiting", String::new(), 1_usize),
                Phase::Running => ("Stacking", String::new(), 0_usize),
                Phase::Complete if job.result.is_some() => {
                    let detail = job
                        .result
                        .and_then(|index| tab.document.variants.get(index))
                        .and_then(|variant| variant.geometry.as_ref())
                        .map_or_else(String::new, |geometry| {
                            let review = &geometry.review;
                            let mut detail = findings(review.frame_warning_count());
                            if review.crop_limited {
                                if !detail.is_empty() {
                                    detail.push_str(" · ");
                                }
                                detail.push_str("Crop limited");
                            }
                            detail
                        });
                    ("Finished", detail, 2_usize)
                }
                Phase::Complete => (
                    "Finished",
                    "The render is unavailable on this device.".into(),
                    2_usize,
                ),
                Phase::Failed(message) => ("Needs attention", message.clone(), 3_usize),
            };
            if let Some(count) = counts.get_mut(bucket) {
                *count = count.saturating_add(1);
            }
            if let Some(path) = &job.output {
                if !detail.is_empty() {
                    detail.push_str(" · ");
                }
                let name = path
                    .file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy();
                detail.push_str("Saved ");
                detail.push_str(&name);
            }
            rows.push(row([
                ("id", i32::try_from(job.id)?.into()),
                (
                    "title",
                    SharedString::from(format!("{} · Job {}", tab.document.name, job.id)).into(),
                ),
                ("status", SharedString::from(status).into()),
                ("detail", SharedString::from(detail).into()),
                ("running", (job.phase == Phase::Running).into()),
                ("review", job.result.is_some().into()),
                ("retry", matches!(job.phase, Phase::Failed(_)).into()),
                ("relink", job.needs_relink.into()),
            ]));
        }
        let [running, waiting, ready, failed] = counts;
        let summary = [
            (running, "running"),
            (waiting, "waiting"),
            (ready, "finished"),
            (failed, "need attention"),
        ]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, label)| format!("{count} {label}"))
        .collect::<Vec<_>>()
        .join(" · ");
        window.set_property("batch-jobs", ModelRc::new(VecModel::from(rows)).into())?;
        window.set_property(
            "batch-deliverable",
            i32::try_from(crate::delivery::batch_photos(batch).len())?.into(),
        )?;
        window.set_property("batch-waiting", i32::try_from(waiting)?.into())?;
        window.set_property("batch-busy", (running > 0).into())?;
        window.set_property("batch-finishing", (running > 0 && !self.continuing).into())?;
        view::text(window, "batch-summary", &summary)
    }
}

/// Clear the previous job's meter before a new background job begins.
/// # Errors
/// Returns a workspace binding error.
pub fn begin_progress(window: &ComponentInstance) -> UiResult {
    window.set_property("batch-progress-value", 0_i32.into())?;
    view::text(window, "batch-progress", "Preparing stack…")
}

/// Surface the stable phase and acknowledged work of the owned background job.
/// # Errors
/// Returns a workspace binding error.
pub fn show_progress(window: &ComponentInstance, snapshot: &Json) -> UiResult {
    let stage = snapshot
        .get("batch_status")
        .and_then(Json::as_str)
        .unwrap_or("Stacking…");
    let completed = snapshot
        .get("progress_bps")
        .and_then(Json::as_u64)
        .unwrap_or_default()
        .min(10_000);
    let previous: i32 = view::value(window, "batch-progress-value")?;
    window.set_property(
        "batch-progress-value",
        previous.max(i32::try_from(completed)?).into(),
    )?;
    view::text(window, "batch-progress", stage)
}

/// Summarize the affected frames at most once per source.
fn findings(count: usize) -> String {
    match count {
        0 => String::new(),
        1 => "1 frame with warnings".into(),
        _ => format!("{count} frames with warnings"),
    }
}

/// Admit only a valid project without another waiting or running stack.
fn available(tab: &Tab, batch: &Batch) -> bool {
    !batch.pending(tab.id) && tab.document.recipe.validate_stack().is_ok()
}
