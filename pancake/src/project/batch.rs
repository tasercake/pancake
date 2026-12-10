//! Persistent tab identities and an explicitly started, sequential stack queue.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

use serde::{Deserialize, Serialize};

use super::{Project, Recipe, decode, encode};

/// Keep tab and queue sizes bounded independently of image resolution.
const MAX_TABS: usize = 64;
/// Distinguish the session file from a standalone project.
const BATCH_FORMAT: &str = "pancake-stack-session/2";
/// Older sessions addressed a job by its project ID.
const LEGACY_FORMAT: &str = "pancake-stack-session/1";
/// Bound completed history and closed projects separately from visible tabs.
const MAX_JOBS: usize = 256;

/// A project open in the current window.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Tab {
    /// Stable queue and result cache key.
    pub id: u32,
    /// Current recipe and render history.
    pub document: Project,
    /// Location of the last successful project save, when available.
    pub location: Option<PathBuf>,
}

/// Persistent state of one submitted bracket.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Waiting for the next available processor.
    Waiting,
    /// Admitted to the single stack worker.
    Running,
    /// Completed and retained for review or delivery.
    Complete,
    /// Computed and retained, with rendered delivery held for explicit approval.
    NeedsReview,
    /// A human-readable problem that can be retried.
    Failed(String),
}

/// A sealed TIFF and the exact result it represents before final publication.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PendingDelivery {
    /// Absolute final path, resolved before encoding.
    pub path: PathBuf,
    /// Queue-owned staging path beside the destination.
    pub staged: PathBuf,
    /// SHA-256 of the exact complete encoded file.
    pub fingerprint: [u8; 32],
    /// Variant retained before the output can become visible.
    pub variant: usize,
}

impl PendingDelivery {
    /// Whether the sealed file is a queue-owned sibling of the final path.
    #[must_use]
    pub fn has_safe_paths(&self) -> bool {
        self.path.is_absolute()
            && self.path.file_name().is_some()
            && self.staged.parent() == self.path.parent()
            && self.path != self.staged
            && self
                .staged
                .file_name()
                .and_then(std::ffi::OsStr::to_str)
                .is_some_and(|name| name.starts_with(super::QUEUE_STAGE_PREFIX))
    }
}

/// Immutable scope of a queued operation.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// Durable submission identity, independent of tab order.
    #[serde(default)]
    pub id: u32,
    /// Project that receives the rendered result.
    pub project: u32,
    /// Exact settings and included source order at submission.
    pub recipe: Recipe,
    /// Waiting, running, completed, or actionable failure.
    pub phase: Phase,
    /// Exact immutable variant produced by this submission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<usize>,
    /// Confirmed rendered file for headless submissions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<PathBuf>,
    /// Sealed delivery that can be resumed without the original frames.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<PendingDelivery>,
    /// The previous process stopped before completing this job.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interrupted: bool,
    /// The failure needs a replacement original or permission to read it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_relink: bool,
}

/// Project tabs and queue state shared by the desktop, browser, and CLI.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    /// Versioned session format.
    format: String,
    /// Monotone identity allocated independently of visual order.
    next: u32,
    /// Monotone submission identity independent of new project allocation.
    #[serde(default)]
    next_job: u32,
    /// Open documents in visible tab order.
    tabs: Vec<Tab>,
    /// Projects still owned by submissions after their tabs are closed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    detached: Vec<Tab>,
    /// Selected document, if any.
    active: Option<u32>,
    /// Persistent submissions in the order they will be processed.
    jobs: Vec<Entry>,
}

impl Default for Batch {
    fn default() -> Self {
        Self {
            format: BATCH_FORMAT.into(),
            next: 0,
            next_job: 0,
            tabs: Vec::new(),
            detached: Vec::new(),
            active: None,
            jobs: Vec::new(),
        }
    }
}

impl Batch {
    /// Read project tab labels and identities in window order.
    #[must_use]
    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    /// Jobs in queue order, including results and failures.
    #[must_use]
    pub fn jobs(&self) -> &[Entry] {
        &self.jobs
    }

    /// Current project identity.
    #[must_use]
    pub const fn active(&self) -> Option<u32> {
        self.active
    }

    /// Append one document and select it.
    /// # Errors
    /// Returns an invalid project, exhausted identity, or over-budget session.
    pub fn open(&mut self, document: Project) -> Result<u32, String> {
        document.validate()?;
        if self.tabs.len() >= MAX_TABS {
            return Err("Close a project before opening more tabs.".into());
        }
        let id = self
            .next
            .checked_add(1)
            .ok_or("Project identities are exhausted.")?;
        self.tabs.push(Tab {
            id,
            document,
            location: None,
        });
        self.active = Some(id);
        self.next = id;
        Ok(id)
    }

    /// Resolve a stable identity rather than a mutable visual ordinal.
    /// # Errors
    /// Returns a stale project identity error.
    pub fn tab(&self, id: u32) -> Result<&Tab, String> {
        self.tabs
            .iter()
            .chain(&self.detached)
            .find(|tab| tab.id == id)
            .ok_or_else(|| "That project is unavailable.".into())
    }

    /// Edit the project in an existing tab.
    /// # Errors
    /// Returns a stale project identity error.
    pub fn project_mut(&mut self, id: u32) -> Result<&mut Project, String> {
        Ok(&mut self.tab_mut(id)?.document)
    }

    /// Delete a render and repair ordinal references in the same catalog.
    /// # Errors
    /// Returns an unknown render or an exact delivery owned by the queue.
    pub fn remove_result(&mut self, project: u32, index: usize) -> Result<(), String> {
        if self.jobs.iter().any(|entry| {
            entry.project == project
                && (entry
                    .delivery
                    .as_ref()
                    .is_some_and(|delivery| delivery.variant == index)
                    || (entry.result == Some(index) && entry.output.is_some()))
        }) {
            return Err("The batch queue owns this render's delivery.".into());
        }
        self.project_mut(project)?.remove_result(index)?;
        for entry in self
            .jobs
            .iter_mut()
            .filter(|entry| entry.project == project)
        {
            match entry.result {
                Some(result) if result == index => {
                    entry.result = None;
                    entry.phase = Phase::Complete;
                }
                Some(result) if result > index => entry.result = result.checked_sub(1),
                _ => {}
            }
            if let Some(delivery) = &mut entry.delivery
                && delivery.variant > index
            {
                delivery.variant = delivery.variant.saturating_sub(1);
            }
        }
        Ok(())
    }

    /// Record where the selected document was saved or opened.
    /// # Errors
    /// Returns a stale project identity error.
    pub fn locate(&mut self, id: u32, path: PathBuf) -> Result<(), String> {
        self.tab_mut(id)?.location = Some(path);
        Ok(())
    }

    /// Focus a project and keep its processing queue intact.
    /// # Errors
    /// Returns a stale project identity error.
    pub fn select(&mut self, id: u32) -> Result<(), String> {
        if !self.tabs.iter().any(|tab| tab.id == id) {
            return Err("That project tab is closed.".into());
        }
        self.active = Some(id);
        Ok(())
    }

    /// Select a visible project or restore its tab from a batch submission.
    /// # Errors
    /// Returns a missing project or a full tab strip.
    pub fn reopen(&mut self, id: u32) -> Result<(), String> {
        if let Some(index) = self.detached.iter().position(|tab| tab.id == id) {
            if self.tabs.len() >= MAX_TABS {
                return Err("Close a project before opening more tabs.".into());
            }
            self.tabs.push(self.detached.remove(index));
        }
        self.select(id)
    }

    /// Close a tab after the caller resolves its unsaved work.
    /// # Errors
    /// Returns a stale project error.
    pub fn close(&mut self, id: u32) -> Result<(), String> {
        let index = self
            .tabs
            .iter()
            .position(|tab| tab.id == id)
            .ok_or("That project is closed.")?;
        let closed = self.tabs.remove(index);
        if self.jobs.iter().any(|entry| entry.project == id) {
            self.detached.push(closed);
        }
        if self.active == Some(id) {
            self.active = self
                .tabs
                .get(index)
                .or_else(|| self.tabs.last())
                .map(|tab| tab.id);
        }
        Ok(())
    }

    /// Submit the current bracket as a new durable operation.
    /// # Errors
    /// Returns a busy project, unusable recipe, or full batch.
    pub fn enqueue(&mut self, project: u32) -> Result<u32, String> {
        let recipe = self.tab(project)?.document.recipe.clone();
        recipe.validate_stack()?;
        if self.pending(project) {
            return Err("This project already has a stack waiting or running.".into());
        }
        if self.jobs.len() >= MAX_JOBS {
            return Err("Remove older batch entries before adding more stacks.".into());
        }
        let id = self
            .next_job
            .checked_add(1)
            .ok_or("Batch job identities are exhausted.")?;
        self.next_job = id;
        self.jobs.push(Entry {
            id,
            project,
            recipe,
            phase: Phase::Waiting,
            result: None,
            output: None,
            delivery: None,
            interrupted: false,
            needs_relink: false,
        });
        Ok(id)
    }

    /// Whether the project already has an unfinished submission ready to run.
    #[must_use]
    pub fn pending(&self, project: u32) -> bool {
        self.jobs.iter().any(|entry| {
            entry.project == project && matches!(entry.phase, Phase::Waiting | Phase::Running)
        })
    }

    /// Look up the immutable submission record independently of its project tab.
    /// # Errors
    /// Returns a missing batch job.
    pub fn job(&self, id: u32) -> Result<&Entry, String> {
        self.jobs
            .iter()
            .find(|entry| entry.id == id)
            .ok_or_else(|| "This batch job was removed.".into())
    }

    /// Requeue one failed submission using its exact frozen recipe.
    /// # Errors
    /// Returns a missing job or a busy project.
    pub fn retry(&mut self, id: u32) -> Result<(), String> {
        let index = self
            .jobs
            .iter()
            .position(|entry| entry.id == id && matches!(entry.phase, Phase::Failed(_)))
            .ok_or("Choose a failed stack to retry.")?;
        if self.pending(self.job(id)?.project) {
            return Err("This project already has a stack waiting or running.".into());
        }
        let mut job = self.jobs.remove(index);
        job.phase = Phase::Waiting;
        self.jobs.push(job);
        Ok(())
    }

    /// Repair the links of one frozen, waiting or failed submission.
    /// # Errors
    /// Returns an invalid replacement, stale submission, or active job.
    pub fn relink_job(
        &mut self,
        id: u32,
        replacements: &BTreeMap<PathBuf, PathBuf>,
    ) -> Result<(), String> {
        let job = self
            .jobs
            .iter_mut()
            .find(|job| job.id == id)
            .ok_or("This batch job was removed.")?;
        if !matches!(job.phase, Phase::Waiting | Phase::Failed(_)) {
            return Err("Choose a waiting or failed stack to relink.".into());
        }
        let mut recipe = job.recipe.clone();
        for frame in &mut recipe.frames {
            if let Some(path) = replacements.get(&frame.path) {
                frame.path.clone_from(path);
            }
        }
        recipe.validate_stack()?;
        job.recipe = recipe;
        job.needs_relink = false;
        Ok(())
    }

    /// Repair paths in all waiting or failed submissions of the project.
    /// # Errors
    /// Returns invalid linked originals.
    pub fn relink(
        &mut self,
        project: u32,
        replacements: &BTreeMap<PathBuf, PathBuf>,
    ) -> Result<(), String> {
        let ids = self
            .jobs
            .iter()
            .filter(|job| {
                job.project == project && matches!(job.phase, Phase::Waiting | Phase::Failed(_))
            })
            .map(|job| job.id)
            .collect::<Vec<_>>();
        for id in ids {
            self.relink_job(id, replacements)?;
        }
        Ok(())
    }

    /// Clear one submission and release a closed project after its last job is removed.
    /// # Errors
    /// Returns a missing or currently running submission.
    pub fn remove_job(&mut self, id: u32) -> Result<(), String> {
        let job = self.job(id)?;
        if job.phase == Phase::Running {
            return Err("Wait for the running stack to finish before removing it.".into());
        }
        let project = job.project;
        self.jobs.retain(|entry| entry.id != id);
        if !self.jobs.iter().any(|job| job.project == project) {
            self.detached.retain(|tab| tab.id != project);
        }
        Ok(())
    }

    /// Admit the next waiting job while preserving the single-worker invariant.
    /// # Errors
    /// Returns an attempt to start two submissions.
    pub fn start_next(&mut self) -> Result<Option<Entry>, String> {
        if self.jobs.iter().any(|entry| entry.phase == Phase::Running) {
            return Err("The queue already has a running stack.".into());
        }
        Ok(self
            .jobs
            .iter_mut()
            .find(|entry| entry.phase == Phase::Waiting)
            .map(|entry| {
                entry.phase = Phase::Running;
                entry.interrupted = false;
                entry.needs_relink = false;
                entry.clone()
            }))
    }

    /// Settle the acknowledged running entry. A stopped job can wait again.
    /// # Errors
    /// Returns a stale ticket or invalid target phase.
    pub fn finish(&mut self, id: u32, phase: Phase) -> Result<(), String> {
        if phase == Phase::Running {
            return Err(
                "A running job must be completed, returned to the queue, or marked failed.".into(),
            );
        }
        let entry = self
            .jobs
            .iter_mut()
            .find(|entry| entry.id == id && entry.phase == Phase::Running)
            .ok_or("The queue no longer owns the running stack.")?;
        entry.interrupted = phase == Phase::Waiting;
        entry.phase = phase;
        Ok(())
    }

    /// Settle a failed stack and provide the right recovery action.
    /// # Errors
    /// Returns a job the worker no longer owns.
    pub fn fail(&mut self, id: u32, message: String, needs_relink: bool) -> Result<(), String> {
        self.finish(id, Phase::Failed(message))?;
        self.jobs
            .iter_mut()
            .find(|entry| entry.id == id)
            .ok_or("This batch job was removed.")?
            .needs_relink = needs_relink;
        Ok(())
    }

    /// Journal a complete encoded file before publishing it.
    /// # Errors
    /// Returns an invalid pending file or an unowned submission.
    pub fn prepare_delivery(&mut self, id: u32, delivery: PendingDelivery) -> Result<(), String> {
        let entry = self.job(id)?;
        let tab = self.tab(entry.project)?;
        if entry.phase != Phase::Running
            || entry.delivery.is_some()
            || !valid_delivery(&delivery, &tab.document)
        {
            return Err("The queue cannot prepare this delivery.".into());
        }
        self.job_mut(id)?.delivery = Some(delivery);
        Ok(())
    }

    /// Hold a completed result for inspection while retaining its exact variant.
    /// # Errors
    /// Returns an unknown result or an unowned submission.
    pub fn hold_for_review(&mut self, id: u32, result: usize) -> Result<(), String> {
        let tab = self.tab(self.job(id)?.project)?;
        if !tab.document.variants.get(result).is_some_and(|variant| {
            variant.geometry.as_ref().is_some_and(|geometry| {
                geometry
                    .review
                    .blocks_delivery(variant.recipe.settings.review_policy)
            })
        }) {
            return Err("The retained result does not require review.".into());
        }
        self.finish(id, Phase::NeedsReview)?;
        self.job_mut(id)?.result = Some(result);
        Ok(())
    }

    /// Read a mutable entry only after taking the queue's operation lock.
    /// # Errors
    /// Returns a missing job.
    fn job_mut(&mut self, id: u32) -> Result<&mut Entry, String> {
        self.jobs
            .iter_mut()
            .find(|entry| entry.id == id)
            .ok_or_else(|| "This batch job was removed.".into())
    }

    /// Link a successful job to the exact retained variant and optional delivery.
    /// # Errors
    /// Returns missing result metadata or an unowned job.
    pub fn complete(
        &mut self,
        id: u32,
        result: usize,
        output: Option<PathBuf>,
    ) -> Result<(), String> {
        let project = self.job(id)?.project;
        if self.tab(project)?.document.variants.get(result).is_none() {
            return Err("The completed batch result is missing.".into());
        }
        if output.is_none()
            && self
                .tab(project)?
                .document
                .variants
                .get(result)
                .is_some_and(|variant| {
                    variant.geometry.as_ref().is_some_and(|geometry| {
                        geometry
                            .review
                            .blocks_delivery(variant.recipe.settings.review_policy)
                    })
                })
        {
            return self.hold_for_review(id, result);
        }
        if self.job(id)?.phase == Phase::NeedsReview {
            let job = self.job_mut(id)?;
            if job.result != Some(result) || job.delivery.is_none() || output.is_none() {
                return Err("Approve the exact held file before recording delivery.".into());
            }
            job.phase = Phase::Complete;
        } else {
            self.finish(id, Phase::Complete)?;
        }
        let job = self.job_mut(id)?;
        job.result = Some(result);
        job.output = output;
        job.delivery = None;
        Ok(())
    }

    /// Encode a consistent session before publishing it to profile storage.
    /// # Errors
    /// Returns inconsistent or oversized session data.
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        self.validate()?;
        encode(self)
    }

    /// Restore the tabs and queue. Work interrupted by closure is waiting again.
    /// # Errors
    /// Returns invalid, unsupported or oversized session data.
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        let mut session: Self = decode(bytes)?;
        if session.format == LEGACY_FORMAT {
            session.migrate();
        }
        session.validate()?;
        for entry in &mut session.jobs {
            if entry.phase == Phase::Running {
                entry.phase = Phase::Waiting;
                entry.interrupted = true;
            }
        }
        Ok(session)
    }

    /// Access a mutable tab with the same stale identity handling.
    /// # Errors
    /// Returns a stale project identity error.
    fn tab_mut(&mut self, id: u32) -> Result<&mut Tab, String> {
        self.tabs
            .iter_mut()
            .chain(&mut self.detached)
            .find(|tab| tab.id == id)
            .ok_or_else(|| "That project is unavailable.".into())
    }

    /// Preserve the old numerical IDs and infer results only when the recipe is unambiguous.
    fn migrate(&mut self) {
        self.format = BATCH_FORMAT.into();
        self.next_job = self.next;
        for entry in &mut self.jobs {
            entry.id = entry.project;
            if entry.phase != Phase::Complete {
                continue;
            }
            if let Some(tab) = self.tabs.iter().find(|tab| tab.id == entry.project) {
                let mut matching =
                    tab.document
                        .variants
                        .iter()
                        .enumerate()
                        .filter(|(_, variant)| {
                            variant.recipe == entry.recipe && variant.geometry.is_some()
                        });
                if let (Some((index, _)), None) = (matching.next(), matching.next()) {
                    entry.result = Some(index);
                }
            }
        }
    }

    /// Validate persisted references and bound the number of active tickets.
    /// # Errors
    /// Returns an inconsistent document or queue entry.
    fn validate(&self) -> Result<(), String> {
        if self.format != BATCH_FORMAT
            || self.tabs.len() > MAX_TABS
            || self.jobs.len() > MAX_JOBS
            || self.detached.len() > self.jobs.len()
        {
            return Err("Unsupported stack session format or too many entries.".into());
        }
        let mut tabs = BTreeSet::new();
        for tab in &self.tabs {
            tab.document.validate()?;
            if tab.id == 0 || tab.id > self.next || !tabs.insert(tab.id) {
                return Err("The session contains an invalid project identity.".into());
            }
        }
        if self
            .active
            .map_or(!tabs.is_empty(), |id| !tabs.contains(&id))
        {
            return Err("The selected project is missing.".into());
        }
        for tab in &self.detached {
            tab.document.validate()?;
            if tab.id == 0
                || tab.id > self.next
                || !tabs.insert(tab.id)
                || !self.jobs.iter().any(|job| job.project == tab.id)
            {
                return Err("The session contains an invalid closed project.".into());
            }
        }
        let mut jobs = BTreeSet::new();
        let mut pending = BTreeSet::new();
        let mut running = false;
        for entry in &self.jobs {
            entry.recipe.validate_stack()?;
            let tab = self.tab(entry.project)?;
            if entry.id == 0
                || entry.id > self.next_job
                || !jobs.insert(entry.id)
                || (matches!(entry.phase, Phase::Running | Phase::Waiting)
                    && !pending.insert(entry.project))
                || (entry.phase == Phase::Running && std::mem::replace(&mut running, true))
                || (entry.result.is_some()
                    && !matches!(entry.phase, Phase::Complete | Phase::NeedsReview))
                || (entry.phase == Phase::NeedsReview
                    && (entry.result.is_none() || entry.output.is_some()))
                || entry.delivery.as_ref().is_some_and(|delivery| {
                    entry.phase == Phase::Complete
                        || entry
                            .result
                            .is_some_and(|variant| variant != delivery.variant)
                        || !valid_delivery(delivery, &tab.document)
                })
                || entry
                    .result
                    .is_some_and(|index| tab.document.variants.get(index).is_none())
                || (entry.output.is_some() && entry.result.is_none())
            {
                return Err("The session contains an invalid batch job.".into());
            }
        }
        Ok(())
    }
}

/// Admit only a queue-owned sibling file and a verified variant in the same journal.
fn valid_delivery(delivery: &PendingDelivery, project: &Project) -> bool {
    delivery.has_safe_paths()
        && project
            .variants
            .get(delivery.variant)
            .is_some_and(|variant| variant.geometry.is_some())
}
