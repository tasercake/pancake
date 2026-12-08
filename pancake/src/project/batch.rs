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
const BATCH_FORMAT: &str = "pancake-stack-session/1";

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
    /// A human-readable problem that can be retried.
    Failed(String),
}

/// Immutable scope of a queued operation.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// Project that receives the rendered result.
    pub project: u32,
    /// Exact settings and included source order at submission.
    pub recipe: Recipe,
    /// Waiting, running, completed, or actionable failure.
    pub phase: Phase,
}

/// Project tabs and queue state shared by the desktop, browser, and CLI.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    /// Versioned session format.
    format: String,
    /// Monotone identity allocated independently of visual order.
    next: u32,
    /// Open documents in visible tab order.
    tabs: Vec<Tab>,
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
            tabs: Vec::new(),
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
            .find(|tab| tab.id == id)
            .ok_or_else(|| "That project is closed.".into())
    }

    /// Edit the project in an existing tab.
    /// # Errors
    /// Returns a stale project identity error.
    pub fn project_mut(&mut self, id: u32) -> Result<&mut Project, String> {
        Ok(&mut self.tab_mut(id)?.document)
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
        let _existing = self.tab(id)?;
        self.active = Some(id);
        Ok(())
    }

    /// Close a project after the caller has resolved its unsaved work.
    /// # Errors
    /// Returns an active job or stale project error.
    pub fn close(&mut self, id: u32) -> Result<(), String> {
        let index = self
            .tabs
            .iter()
            .position(|tab| tab.id == id)
            .ok_or("That project is closed.")?;
        self.remove_job(id)?;
        let _closed = self.tabs.remove(index);
        if self.active == Some(id) {
            self.active = self
                .tabs
                .get(index)
                .or_else(|| self.tabs.last())
                .map(|tab| tab.id);
        }
        Ok(())
    }

    /// Submit the current bracket. Resubmission moves a finished job to the back.
    /// # Errors
    /// Returns a busy project or unusable recipe.
    pub fn enqueue(&mut self, id: u32) -> Result<(), String> {
        let recipe = self.tab(id)?.document.recipe.clone();
        recipe.validate_stack()?;
        if self
            .jobs
            .iter()
            .any(|job| job.project == id && matches!(job.phase, Phase::Waiting | Phase::Running))
        {
            return Err("This project is already in the queue.".into());
        }
        self.remove_job(id)?;
        self.jobs.push(Entry {
            project: id,
            recipe,
            phase: Phase::Waiting,
        });
        Ok(())
    }

    /// Requeue one failed submission using its exact frozen recipe.
    /// # Errors
    /// Returns a job that no longer exists or cannot be retried.
    pub fn retry(&mut self, id: u32) -> Result<(), String> {
        let index = self
            .jobs
            .iter()
            .position(|entry| entry.project == id && matches!(entry.phase, Phase::Failed(_)))
            .ok_or("Choose a failed stack to retry.")?;
        let mut job = self.jobs.remove(index);
        job.phase = Phase::Waiting;
        self.jobs.push(job);
        Ok(())
    }

    /// Repair paths in a waiting or failed entry after an explicit original relink.
    /// # Errors
    /// Returns busy work or a recipe containing duplicate replacement paths.
    pub fn relink(
        &mut self,
        id: u32,
        replacements: &BTreeMap<PathBuf, PathBuf>,
    ) -> Result<(), String> {
        let Some(entry) = self.jobs.iter_mut().find(|entry| entry.project == id) else {
            return Ok(());
        };
        if entry.phase == Phase::Running {
            return Err("Stop the stack before changing its original links.".into());
        }
        let mut recipe = entry.recipe.clone();
        for frame in &mut recipe.frames {
            if let Some(path) = replacements.get(&frame.path) {
                frame.path.clone_from(path);
            }
        }
        recipe.validate_stack()?;
        entry.recipe = recipe;
        Ok(())
    }

    /// Clear one submission without removing its project or finished renders.
    /// # Errors
    /// Returns an active job that must first be stopped.
    pub fn remove_job(&mut self, id: u32) -> Result<(), String> {
        if self
            .jobs
            .iter()
            .any(|entry| entry.project == id && entry.phase == Phase::Running)
        {
            return Err("Stop the running stack before removing it from the queue.".into());
        }
        self.jobs.retain(|entry| entry.project != id);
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
            .find(|entry| entry.project == id && entry.phase == Phase::Running)
            .ok_or("The queue no longer owns the running stack.")?;
        entry.phase = phase;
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
        session.validate()?;
        for entry in &mut session.jobs {
            if entry.phase == Phase::Running {
                entry.phase = Phase::Waiting;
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
            .find(|tab| tab.id == id)
            .ok_or_else(|| "That project is closed.".into())
    }

    /// Validate persisted references and bound the number of active tickets.
    /// # Errors
    /// Returns an inconsistent document or queue entry.
    fn validate(&self) -> Result<(), String> {
        if self.format != BATCH_FORMAT
            || self.tabs.len() > MAX_TABS
            || self.jobs.len() > self.tabs.len()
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
        let mut jobs = BTreeSet::new();
        let mut running = false;
        for entry in &self.jobs {
            entry.recipe.validate_stack()?;
            if !tabs.contains(&entry.project)
                || !jobs.insert(entry.project)
                || (entry.phase == Phase::Running && std::mem::replace(&mut running, true))
            {
                return Err("The session contains an invalid queue entry.".into());
            }
        }
        Ok(())
    }
}
