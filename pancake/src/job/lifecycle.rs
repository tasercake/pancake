//! Cooperative lifecycle for one stack job.

use std::fmt::{self, Display};
use std::future::Future;
#[cfg(target_family = "wasm")]
use std::rc::Rc as SharedRef;
#[cfg(not(target_family = "wasm"))]
use std::sync::Arc as SharedRef;
use std::sync::{Mutex, MutexGuard};
#[cfg(target_family = "wasm")]
use std::{
    future::poll_fn,
    task::{Poll, Waker},
};
#[cfg(not(target_family = "wasm"))]
use std::{sync::Condvar, time::Instant};
#[cfg(target_family = "wasm")]
use web_time::Instant;

#[cfg(test)]
#[path = "lifecycle/tests.rs"]
mod tests;

/// Identity assigned when a worker accepts a stack request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Generation(u64);

impl Generation {
    /// Construct an identity from the owning worker's monotonic counter.
    #[must_use]
    pub const fn from_counter(counter: u64) -> Self {
        Self(counter)
    }
}

/// Last confirmed condition of the stack worker.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    /// The worker has released the previous job's resources.
    Idle,
    /// The worker can submit stack work.
    Running,
    /// Pause was requested and the active batch is still draining.
    Pausing,
    /// The worker reached a safe pause boundary.
    Paused,
    /// The worker stopped submission and is relinquishing job resources.
    Cancelling,
    /// The job finished with an error.
    Failed,
    /// The job produced a complete result.
    Completed,
}

/// Last stage admitted by the worker.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// Preparing the job and selecting an execution runtime.
    Prepare,
    /// Decoding an original input.
    Decode,
    /// Estimating alignment or warping one frame.
    Register,
    /// Accumulating or finishing focus or exposure fusion.
    Fuse,
    /// Collecting the finished raster, crop and diagnostics.
    Finalize,
    /// Preparing the encoded result in a temporary file.
    Encode,
    /// Publishing a result that has passed the final cancellation boundary.
    Publish,
}

/// Position of the currently admitted operation in the input stream.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Activity {
    /// Zero-based original index when processing a source.
    pub frame: Option<usize>,
    /// One-based group number and total when processing overlapping groups.
    pub slab: Option<[usize; 2]>,
}

/// Observable progress and acknowledged lifecycle timestamps for one job.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct JobSnapshot {
    /// Identity of the stack that produced this snapshot.
    pub generation: Generation,
    /// Last confirmed worker state.
    pub state: JobState,
    /// Stage last admitted for submission.
    pub stage: Stage,
    /// Current source and group, if this stage has one.
    pub activity: Activity,
    /// Number of original frames successfully accumulated.
    pub completed: usize,
    /// Monotone completed work in basis points, including preparation and publication.
    pub progress_bps: u16,
    /// Number of completed originals with a frame finding.
    pub frame_warnings: usize,
    /// Most recent affected frame, delivered with the same generation and progress.
    pub frame_finding: Option<FrameFinding>,
    /// Total original inputs requested.
    pub total: usize,
    /// Most recent instant at which a pause reached a safe boundary.
    pub pause_acknowledged: Option<Instant>,
    /// Instant at which cancellation stopped further submissions.
    pub cancel_acknowledged: Option<Instant>,
    /// Stop was requested, even if the worker is still draining a batch.
    pub stop_requested: bool,
    /// The result crossed the last safe boundary before publication.
    committed: bool,
}

/// A recoverable finding tied to one original in capture order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameFinding {
    /// Zero-based ordinal in the frozen request.
    pub frame: usize,
    /// Reason for a fallback placement, if the fit was rejected.
    pub issue: Option<crate::registration::AlignmentIssue>,
    /// Registration and placement used for this frame.
    pub status: super::RegistrationStatus,
    /// Image size differs from the canvas.
    pub mixed_size: bool,
    /// A preflight read could not obtain pixels from the source.
    pub unreadable: bool,
}

impl FrameFinding {
    /// Describe the observed source finding for the live inspector.
    #[must_use]
    pub fn label(self) -> String {
        let number = self.frame.saturating_add(1);
        if self.unreadable {
            format!("Frame {number} · Source unavailable.")
        } else if let Some(issue) = self.issue {
            format!(
                "Frame {number} · {} {}",
                issue.description(),
                self.status.fallback_placement()
            )
        } else if self.mixed_size {
            format!("Frame {number} · Different source dimensions.")
        } else {
            format!("Frame {number} · Partial coverage.")
        }
    }
}

impl JobSnapshot {
    /// Stop is accepted only while the worker can still leave safely.
    #[must_use]
    pub const fn can_cancel(self) -> bool {
        !self.stop_requested
            && !self.committed
            && matches!(
                self.state,
                JobState::Running | JobState::Pausing | JobState::Paused
            )
    }

    /// Pause is accepted only during controllable execution.
    #[must_use]
    pub const fn can_pause(self) -> bool {
        self.can_cancel() && matches!(self.state, JobState::Running)
    }

    /// Resume is accepted after the worker acknowledges its pause boundary.
    #[must_use]
    pub const fn can_resume(self) -> bool {
        self.can_cancel() && matches!(self.state, JobState::Paused)
    }

    /// Continue showing finalization until the frontend has received the outcome.
    #[must_use]
    pub fn workspace_label(self) -> String {
        if self.state == JobState::Completed {
            "Finalizing stack…".to_owned()
        } else if self.state == JobState::Running && !self.stop_requested {
            match self.progress_bps {
                0..PREPARATION_COMPLETE => "Preparing stack…",
                PREPARATION_COMPLETE..PROCESSING_COMPLETE => "Stacking…",
                _ => "Finalizing stack…",
            }
            .to_owned()
        } else {
            self.progress_label()
        }
    }

    /// Source currently processing, excluding checkpoints with no active work.
    #[must_use]
    pub const fn active_frame(self) -> Option<usize> {
        if matches!(self.state, JobState::Running)
            && !self.stop_requested
            && matches!(self.stage, Stage::Decode | Stage::Register | Stage::Fuse)
        {
            self.activity.frame
        } else {
            None
        }
    }

    /// Describe acknowledged frame and group counts in the progress display.
    #[must_use]
    pub fn blend_count(self) -> String {
        let count = format!("{} of {} blended", self.completed, self.total);
        if let Some([number, total]) = self.activity.slab {
            format!("{count} · Group {number} of {total}")
        } else {
            count
        }
    }

    /// Report the same worker-confirmed state to both workspace hosts.
    #[must_use]
    pub fn presentation(self) -> serde_json::Value {
        serde_json::json!({
            "generation": format!("{:?}", self.generation),
            "state": format!("{:?}", self.state),
            "stage": format!("{:?}", self.stage),
            "completed": self.completed,
            "progress_bps": self.progress_bps,
            "frame_warnings": self.frame_warnings,
            "frame_finding": self.frame_finding.map(FrameFinding::label),
            "total": self.total,
            "frame": self.active_frame(),
            "slab": self.activity.slab,
            "pause_acknowledged": self.pause_acknowledged.is_some(),
            "cancel_acknowledged": self.cancel_acknowledged.is_some(),
            "stop_requested": self.stop_requested,
            "can_pause": self.can_pause(),
            "can_resume": self.can_resume(),
            "can_cancel": self.can_cancel(),
            "status": self.workspace_label(),
            "batch_status": self.batch_label(),
            "blend_count": self.blend_count(),
        })
    }

    /// Show the worker stage until the batch records the durable result.
    #[must_use]
    pub fn batch_label(self) -> String {
        if self.state == JobState::Completed {
            "Saving result…".into()
        } else {
            self.workspace_label()
        }
    }

    /// Describe the actual active operation for graphical frontends.
    #[must_use]
    pub fn progress_label(self) -> String {
        if self.stop_requested
            && matches!(
                self.state,
                JobState::Running | JobState::Pausing | JobState::Paused | JobState::Cancelling
            )
        {
            return "Stopping…".to_owned();
        }
        let state_label = match self.state {
            JobState::Running => None,
            JobState::Pausing => Some("Pausing…"),
            JobState::Paused => Some("Paused"),
            JobState::Cancelling => Some("Stopping…"),
            JobState::Completed => Some("Stack complete"),
            JobState::Failed => Some("Stack failed"),
            JobState::Idle => Some("Stack cancelled"),
        };
        if let Some(label) = state_label {
            return label.to_owned();
        }
        let action = match self.stage {
            Stage::Decode => "Reading",
            Stage::Register => "Aligning",
            Stage::Fuse => "Blending",
            Stage::Prepare => "Preparing stack…",
            Stage::Finalize | Stage::Encode | Stage::Publish => "Finalizing stack…",
        };
        if let Some(frame) = self.activity.frame {
            return format!(
                "{action} frame {} of {}",
                frame.saturating_add(1),
                self.total
            );
        }
        match (self.stage, self.activity.slab) {
            (Stage::Fuse, Some([group, total])) => format!("Merging group {group} of {total}"),
            (Stage::Fuse, None) => "Finalizing stack…".to_owned(),
            _ => action.to_owned(),
        }
    }
}

/// Reason a worker cannot submit through a lifecycle boundary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stop {
    /// User cancellation was acknowledged at a safe boundary.
    Cancelled,
    /// The job reached an irreversible or terminal state.
    Closed,
    /// A progress or synchronization invariant failed.
    InvalidState,
}

impl Display for Stop {
    /// Format a human-readable worker diagnostic.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Cancelled => "stack cancelled",
            Self::Closed => "stack cannot admit further work",
            Self::InvalidState => "invalid or poisoned stack lifecycle state",
        })
    }
}

impl std::error::Error for Stop {}

/// Each synchronized transition updates the same observable job state.
#[derive(Debug)]
struct State {
    /// Externally observable state protected by the lifecycle mutex.
    snapshot: JobSnapshot,
    /// Work items in the current plan, including repeated frames and slab merges.
    work: Option<PlannedWork>,
    /// Whether one executor has acquired this one-use job controller.
    claimed: bool,
    /// Browser execution suspended at an acknowledged pause boundary.
    #[cfg(target_family = "wasm")]
    execution: Option<Waker>,
    /// Browser observer waiting for acknowledgement or a terminal state.
    #[cfg(target_family = "wasm")]
    pause_observer: Option<Waker>,
}

/// The first ten percent covers identities, reference selection, and planning.
const PREPARATION_COMPLETE: u16 = 1_000;
/// Reserve progress for raster finalization and successful publication.
const PROCESSING_COMPLETE: u16 = 9_400;

/// Ordered accumulation work across every pass of the accepted job.
#[derive(Debug)]
struct PlannedWork {
    /// Frame and slab-merge operations in the frozen plan.
    total: usize,
    /// Operations confirmed so far, including repeated sources.
    completed: usize,
}

impl PlannedWork {
    /// Map the current operation's observed stage to its share of the work meter.
    fn progress(&self, operation_percent: usize) -> u16 {
        let units = self
            .completed
            .saturating_mul(100)
            .saturating_add(operation_percent);
        PREPARATION_COMPLETE.saturating_add(progress_ratio(
            units,
            self.total.saturating_mul(100),
            PROCESSING_COMPLETE.saturating_sub(PREPARATION_COMPLETE),
        ))
    }
}

/// Scale acknowledged work into an interval, including on 32-bit browser workers.
fn progress_ratio(completed: usize, total: usize, limit: u16) -> u16 {
    let completed = u64::try_from(completed.min(total)).unwrap_or(u64::MAX);
    let total = u64::try_from(total).unwrap_or(u64::MAX);
    let scaled = completed
        .saturating_mul(u64::from(limit))
        .checked_div(total)
        .unwrap_or_default();
    u16::try_from(scaled).unwrap_or(limit)
}

impl State {
    /// Admit a stage and count work drained at its boundary.
    fn enter_stage(&mut self, stage: Stage, activity: Option<Activity>) {
        self.snapshot.stage = stage;
        if let Some(activity) = activity {
            self.snapshot.activity = activity;
        }
        if stage == Stage::Encode {
            self.advance_progress(9_700);
        } else if let Some(work) = &self.work
            && self.snapshot.activity.frame.is_some()
        {
            let operation_percent = match stage {
                Stage::Register => 25,
                Stage::Fuse => 65,
                _ => 0,
            };
            self.advance_progress(work.progress(operation_percent));
        }
    }

    /// Keep the current generation's meter monotone across repeated checkpoints.
    fn advance_progress(&mut self, observed: u16) {
        self.snapshot.progress_bps = self.snapshot.progress_bps.max(observed);
    }

    /// Count a confirmed frame or merge in the work plan.
    /// # Errors
    /// Returns an over-counted plan.
    fn complete_operation(&mut self) -> Result<(), String> {
        if let Some(work) = &mut self.work {
            work.completed = work
                .completed
                .checked_add(1)
                .filter(|&completed| completed <= work.total)
                .ok_or("Completed work exceeds the stack plan.")?;
            let observed = work.progress(0);
            self.advance_progress(observed);
        }
        Ok(())
    }
}

/// State and notification for the UI controller and the job worker.
struct Shared {
    /// Protects both requests and worker acknowledgements.
    state: Mutex<State>,
    /// Wakes a paused worker after resume or cancellation.
    #[cfg(not(target_family = "wasm"))]
    changed: Condvar,
    /// A frontend can subscribe before starting the one-use controller.
    observer: Option<SnapshotObserver>,
}

/// Nonblocking progress callback invoked after a synchronized state change.
#[cfg(not(target_family = "wasm"))]
pub type SnapshotObserver = SharedRef<dyn Fn(JobSnapshot) + Send + Sync>;
/// Worker-local progress callback invoked after a synchronized state change.
#[cfg(target_family = "wasm")]
pub type SnapshotObserver = SharedRef<dyn Fn(JobSnapshot)>;

/// A single-use, shareable controller for a stack job.
///
/// The worker calls a checkpoint only with its previous bounded batch drained.
/// The requester sends control updates without waiting for work to finish.
#[derive(Clone)]
pub struct JobControl {
    /// One shared state owned by this generation only.
    shared: SharedRef<Shared>,
}

impl fmt::Debug for JobControl {
    /// Keep internal synchronization and callbacks out of debug output.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("JobControl").finish_non_exhaustive()
    }
}

impl JobControl {
    /// Start a controller for the accepted job's original input count.
    ///
    /// # Errors
    ///
    /// Rejects requests without inputs.
    pub fn new(generation: Generation, total: usize) -> Result<Self, String> {
        Self::create(generation, total, None)
    }

    /// Create a controller that publishes state changes to an owning frontend.
    ///
    /// # Errors
    ///
    /// Rejects requests without inputs.
    pub fn observed(
        generation: Generation,
        total: usize,
        observer: SnapshotObserver,
    ) -> Result<Self, String> {
        Self::create(generation, total, Some(observer))
    }

    /// Allocate the shared state before either frontend can schedule work.
    ///
    /// # Errors
    /// Rejects requests without inputs.
    fn create(
        generation: Generation,
        total: usize,
        observer: Option<SnapshotObserver>,
    ) -> Result<Self, String> {
        if total == 0 {
            return Err("stack job requires an input count".to_owned());
        }
        Ok(Self {
            shared: SharedRef::new(Shared {
                state: Mutex::new(State {
                    snapshot: JobSnapshot {
                        generation,
                        state: JobState::Running,
                        stage: Stage::Prepare,
                        activity: Activity::default(),
                        completed: 0,
                        progress_bps: 0,
                        frame_warnings: 0,
                        frame_finding: None,
                        total,
                        pause_acknowledged: None,
                        cancel_acknowledged: None,
                        stop_requested: false,
                        committed: false,
                    },
                    work: None,
                    claimed: false,
                    #[cfg(target_family = "wasm")]
                    execution: None,
                    #[cfg(target_family = "wasm")]
                    pause_observer: None,
                }),
                #[cfg(not(target_family = "wasm"))]
                changed: Condvar::new(),
                observer,
            }),
        })
    }

    /// Publish a copied snapshot after the lifecycle lock is released.
    fn publish(&self, snapshot: JobSnapshot) {
        if let Some(observer) = &self.shared.observer {
            observer(snapshot);
        }
    }

    /// Admit exactly one executor for the original request count.
    ///
    /// # Errors
    ///
    /// Reports mismatched input counts, duplicate admission or lock failure.
    pub(super) fn claim(&self, total: usize) -> Result<(), String> {
        let mut state = self.lock()?;
        if state.claimed {
            return Err("stack controller already owns an execution".to_owned());
        }
        if state.snapshot.total != total {
            return Err("stack controller does not match the configured input count".to_owned());
        }
        state.claimed = true;
        drop(state);
        Ok(())
    }

    /// Read a consistent worker snapshot.
    ///
    /// # Errors
    ///
    /// Returns an error if the lifecycle lock is poisoned.
    pub fn snapshot(&self) -> Result<JobSnapshot, String> {
        Ok(self.lock()?.snapshot)
    }

    /// Request a pause. Returns true only when a new request was accepted.
    ///
    /// # Errors
    ///
    /// Returns an error if the lifecycle lock is poisoned.
    pub fn pause(&self) -> Result<bool, String> {
        let mut state = self.lock()?;
        if !state.snapshot.can_pause() {
            return Ok(false);
        }
        state.snapshot.state = JobState::Pausing;
        state.snapshot.pause_acknowledged = None;
        let snapshot = state.snapshot;
        drop(state);
        self.publish(snapshot);
        Ok(true)
    }

    /// Resume a worker that has acknowledged a pause.
    ///
    /// # Errors
    ///
    /// Returns an error if the lifecycle lock is poisoned.
    pub fn resume(&self) -> Result<bool, String> {
        let mut state = self.lock()?;
        if !state.snapshot.can_resume() {
            return Ok(false);
        }
        state.snapshot.state = JobState::Running;
        let snapshot = state.snapshot;
        #[cfg(target_family = "wasm")]
        let execution = state.execution.take();
        drop(state);
        #[cfg(not(target_family = "wasm"))]
        self.shared.changed.notify_all();
        #[cfg(target_family = "wasm")]
        wake(execution);
        self.publish(snapshot);
        Ok(true)
    }

    /// Request cancellation and release a paused worker to acknowledge it.
    ///
    /// # Errors
    ///
    /// Returns an error if the lifecycle lock is poisoned.
    pub fn cancel(&self) -> Result<bool, String> {
        let mut state = self.lock()?;
        if !state.snapshot.can_cancel() {
            return Ok(false);
        }
        state.snapshot.stop_requested = true;
        let snapshot = state.snapshot;
        #[cfg(target_family = "wasm")]
        let (execution, observer) = (state.execution.take(), state.pause_observer.take());
        drop(state);
        #[cfg(not(target_family = "wasm"))]
        self.shared.changed.notify_all();
        #[cfg(target_family = "wasm")]
        {
            wake(execution);
            wake(observer);
        }
        self.publish(snapshot);
        Ok(true)
    }

    /// Observe controls at a safe boundary before entering the requested stage.
    ///
    /// Acknowledges a pause only here and waits for a resume or cancel. Once
    /// cancellation is accepted, future checkpoints refuse further work.
    ///
    /// # Errors
    ///
    /// Reports cancellation, a closed job or a synchronization failure.
    #[cfg(not(target_family = "wasm"))]
    pub fn checkpoint(&self, stage: Stage) -> Result<(), Stop> {
        self.checkpoint_position(stage, None)
    }

    /// Admit a native stage and replace any explicit source position.
    ///
    /// # Errors
    /// Returns a cancellation, terminal state, or synchronization error.
    #[cfg(not(target_family = "wasm"))]
    pub(super) fn checkpoint_position(
        &self,
        stage: Stage,
        activity: Option<Activity>,
    ) -> Result<(), Stop> {
        let mut locked = self.admit()?;
        let before = locked.snapshot;
        locked.enter_stage(stage, activity);
        let snapshot = locked.snapshot;
        drop(locked);
        if snapshot != before {
            self.publish(snapshot);
        }
        Ok(())
    }

    /// Continue a source's stage from the asynchronous shared compute stream.
    #[cfg_attr(
        target_family = "wasm",
        expect(
            clippy::future_not_send,
            reason = "The browser observer belongs to the Web Worker"
        )
    )]
    pub(super) fn checkpoint_async(&self, stage: Stage) -> impl Future<Output = Result<(), Stop>> {
        self.checkpoint_at_async(stage, None)
    }

    /// Admit a native stage, blocking only at the worker's cooperative pause.
    #[cfg(not(target_family = "wasm"))]
    pub(super) fn checkpoint_at_async(
        &self,
        stage: Stage,
        activity: Option<Activity>,
    ) -> impl Future<Output = Result<(), Stop>> {
        std::future::ready(self.checkpoint_position(stage, activity))
    }

    /// Admit a browser stage, yielding the worker event loop while paused.
    ///
    /// A stop or resume wakes the suspended operation without a timer.
    #[cfg(target_family = "wasm")]
    #[expect(
        clippy::future_not_send,
        reason = "The browser observer belongs to the Web Worker"
    )]
    pub(super) fn checkpoint_at_async(
        &self,
        stage: Stage,
        activity: Option<Activity>,
    ) -> impl Future<Output = Result<(), Stop>> {
        poll_fn(move |context| {
            let mut locked = self.shared.state.lock().map_err(|_| Stop::InvalidState)?;
            let before = locked.snapshot;
            let mut observer = None;
            let result = match Self::running(&mut locked) {
                Ok(true) => {
                    locked.enter_stage(stage, activity);
                    Poll::Ready(Ok(()))
                }
                Ok(false) => {
                    if locked.snapshot.state == JobState::Pausing {
                        locked.snapshot.state = JobState::Paused;
                        locked.snapshot.pause_acknowledged = Some(Instant::now());
                        observer = locked.pause_observer.take();
                    }
                    locked.execution = Some(context.waker().clone());
                    Poll::Pending
                }
                Err(error) => Poll::Ready(Err(error)),
            };
            let snapshot = locked.snapshot;
            drop(locked);
            if snapshot != before {
                self.publish(snapshot);
            }
            wake(observer);
            result
        })
    }

    /// Wait for the browser job to reach its next safe pause boundary.
    ///
    /// Returns false if the job finishes or is cancelled first. The sole
    /// observer is the controller that requested the pause.
    ///
    /// # Errors
    ///
    /// Returns a poisoned lifecycle lock error.
    #[cfg(target_family = "wasm")]
    #[expect(
        clippy::future_not_send,
        reason = "The browser controller belongs to the Web Worker"
    )]
    pub fn pause_acknowledgement(&self) -> impl Future<Output = Result<bool, String>> {
        poll_fn(|context| {
            let mut state = self.lock()?;
            if state.snapshot.stop_requested || state.snapshot.state != JobState::Pausing {
                return Poll::Ready(Ok(
                    !state.snapshot.stop_requested && state.snapshot.state == JobState::Paused
                ));
            }
            state.pause_observer = Some(context.waker().clone());
            Poll::Pending
        })
    }

    /// Count one original frame that finished accumulation.
    ///
    /// # Errors
    ///
    /// Returns a progress error if an inactive or fully counted job advances.
    pub fn complete_frame(&self) -> Result<(), String> {
        self.complete_checked_frame(None)
    }

    /// Count one original and its frame finding in the same publication.
    /// # Errors
    /// Returns a progress error if an inactive or fully counted job advances.
    pub(super) fn complete_checked_frame(
        &self,
        finding: Option<FrameFinding>,
    ) -> Result<(), String> {
        self.record_progress(|state| {
            let completed = state
                .snapshot
                .completed
                .checked_add(1)
                .filter(|&completed| completed <= state.snapshot.total)
                .ok_or("completed frames exceed the stack total")?;
            state.complete_operation()?;
            state.snapshot.completed = completed;
            state.snapshot.frame_warnings = state
                .snapshot
                .frame_warnings
                .saturating_add(usize::from(finding.is_some()));
            if finding.is_some() {
                state.snapshot.frame_finding = finding;
            }
            Ok(())
        })
    }

    /// Advance the meter as source identities are verified before the first decode.
    /// # Errors
    /// Returns a closed job or synchronization error.
    #[cfg(not(target_family = "wasm"))]
    pub(super) fn record_identified_sources(
        &self,
        completed: usize,
        total: usize,
    ) -> Result<(), String> {
        self.record_progress(|state| {
            state.advance_progress(progress_ratio(completed, total, 500));
            Ok(())
        })
    }

    /// The first original is available and establishes the working canvas.
    /// # Errors
    /// Returns a closed job or synchronization error.
    pub(super) fn record_canvas(&self) -> Result<(), String> {
        self.record_progress(|state| {
            state.advance_progress(700);
            Ok(())
        })
    }

    /// Use the actual frame-pass and merge counts from the accepted plan.
    /// # Errors
    /// Returns a duplicate, empty, or inactive plan.
    pub(super) fn plan_work(&self, total: usize) -> Result<(), String> {
        self.record_progress(|state| {
            if state.work.is_some() || total == 0 {
                return Err("Cannot replace the accepted stack work plan.".to_owned());
            }
            state.work = Some(PlannedWork {
                total,
                completed: 0,
            });
            state.advance_progress(PREPARATION_COMPLETE);
            Ok(())
        })
    }

    /// Count repeated originals and slab merges without incrementing unique frames blended.
    /// # Errors
    /// Returns a closed job or an over-counted plan.
    pub(super) fn complete_work(&self) -> Result<(), String> {
        self.record_progress(State::complete_operation)
    }

    /// Publish confirmed work only when something has advanced.
    /// # Errors
    /// Returns a closed job, synchronization error, or invalid progress transition.
    fn record_progress(
        &self,
        change: impl FnOnce(&mut State) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut state = self.lock()?;
        if !matches!(state.snapshot.state, JobState::Running | JobState::Pausing)
            || state.snapshot.committed
        {
            return Err("stack cannot report frames in the current state".to_owned());
        }
        let before = state.snapshot;
        change(&mut state)?;
        let snapshot = state.snapshot;
        drop(state);
        if snapshot != before {
            self.publish(snapshot);
        }
        Ok(())
    }

    /// Reserve final publication after all active work and pause/cancel requests.
    ///
    /// Encode any file into temporary storage before this call. Only publication
    /// of the staged export and completed result may follow a successful claim.
    ///
    /// # Errors
    ///
    /// Reports cancellation, a closed job, an incomplete frame count or a
    /// synchronization failure.
    pub fn commit(&self) -> Result<(), Stop> {
        let mut state = self.admit()?;
        if state.snapshot.completed != state.snapshot.total {
            return Err(Stop::InvalidState);
        }
        if state
            .work
            .as_ref()
            .is_some_and(|work| work.completed != work.total)
        {
            return Err(Stop::InvalidState);
        }
        state.enter_stage(Stage::Publish, Some(Activity::default()));
        state.advance_progress(9_900);
        state.snapshot.committed = true;
        let snapshot = state.snapshot;
        drop(state);
        self.publish(snapshot);
        Ok(())
    }

    /// Publish the final condition after successful publication or job failure.
    ///
    /// # Errors
    ///
    /// Rejects invalid transitions or a poisoned state lock.
    pub fn finish(&self, success: bool) -> Result<(), String> {
        let mut state = self.lock()?;
        if success && state.snapshot.committed {
            state.snapshot.state = JobState::Completed;
            state.snapshot.committed = false;
            state.advance_progress(10_000);
        } else if !success
            && matches!(
                state.snapshot.state,
                JobState::Running | JobState::Pausing | JobState::Cancelling
            )
        {
            state.snapshot.state = JobState::Failed;
            state.snapshot.committed = false;
        } else {
            return Err("invalid stack completion transition".to_owned());
        }
        #[cfg(target_family = "wasm")]
        let observer = state.pause_observer.take();
        let snapshot = state.snapshot;
        drop(state);
        self.publish(snapshot);
        #[cfg(target_family = "wasm")]
        wake(observer);
        Ok(())
    }

    /// Restore reusable idle status after the cancelled job's resources are freed.
    ///
    /// # Errors
    ///
    /// Rejects unacknowledged cancellation or a poisoned state lock.
    pub fn settle_cancelled(&self) -> Result<(), String> {
        let mut state = self.lock()?;
        if state.snapshot.state != JobState::Cancelling {
            return Err("stack cancellation has not been acknowledged".to_owned());
        }
        state.snapshot.state = JobState::Idle;
        let snapshot = state.snapshot;
        drop(state);
        self.publish(snapshot);
        Ok(())
    }

    /// Lock shared state without panicking if the owner failed.
    ///
    /// # Errors
    ///
    /// Returns the lock poisoning error.
    fn lock(&self) -> Result<MutexGuard<'_, State>, String> {
        self.shared
            .state
            .lock()
            .map_err(|_| "stack lifecycle lock poisoned".to_owned())
    }

    /// Admit work only after processing outstanding controls at a safe boundary.
    ///
    /// # Errors
    ///
    /// Reports a closed or cancelled job, or lock failure.
    fn admit(&self) -> Result<MutexGuard<'_, State>, Stop> {
        let mut state = self.shared.state.lock().map_err(|_| Stop::InvalidState)?;
        #[cfg(target_family = "wasm")]
        {
            let before = state.snapshot;
            let running = Self::running(&mut state);
            if !matches!(running, Ok(true)) {
                let snapshot = state.snapshot;
                drop(state);
                if snapshot != before {
                    self.publish(snapshot);
                }
                return Err(running.err().unwrap_or(Stop::InvalidState));
            }
        }
        #[cfg(not(target_family = "wasm"))]
        loop {
            let before = state.snapshot;
            match Self::running(&mut state) {
                Ok(true) => break,
                Ok(false) if state.snapshot.state == JobState::Pausing => {
                    state.snapshot.state = JobState::Paused;
                    state.snapshot.pause_acknowledged = Some(Instant::now());
                    let snapshot = state.snapshot;
                    self.shared.changed.notify_all();
                    drop(state);
                    self.publish(snapshot);
                    state = self.shared.state.lock().map_err(|_| Stop::InvalidState)?;
                }
                Ok(false) => {
                    state = self
                        .shared
                        .changed
                        .wait(state)
                        .map_err(|_| Stop::InvalidState)?;
                }
                Err(error) => {
                    let snapshot = state.snapshot;
                    drop(state);
                    if snapshot != before {
                        self.publish(snapshot);
                    }
                    return Err(error);
                }
            }
        }
        Ok(state)
    }

    /// Check for completion and acknowledge a cancellation at a safe boundary.
    ///
    /// # Errors
    /// Returns the closed or cancelled condition before new work is admitted.
    fn running(state: &mut State) -> Result<bool, Stop> {
        match state.snapshot.state {
            JobState::Idle | JobState::Failed | JobState::Completed => return Err(Stop::Closed),
            JobState::Cancelling => return Err(Stop::Cancelled),
            JobState::Running | JobState::Pausing | JobState::Paused => {}
        }
        if state.snapshot.committed {
            return Err(Stop::Closed);
        }
        if state.snapshot.stop_requested {
            state.snapshot.state = JobState::Cancelling;
            state.snapshot.cancel_acknowledged = Some(Instant::now());
            return Err(Stop::Cancelled);
        }
        Ok(state.snapshot.state == JobState::Running)
    }
}

/// Notify a browser future after the lifecycle mutex has been released.
#[cfg(target_family = "wasm")]
fn wake(waiter: Option<Waker>) {
    if let Some(waiter) = waiter {
        waiter.wake();
    }
}
