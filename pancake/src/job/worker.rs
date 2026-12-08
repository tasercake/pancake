//! One persistent stack worker with bounded request and result queues.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use crate::config::{DevicePreference, JobConfig};

use super::{
    Generation, JobControl, JobError, JobSnapshot, JobState, LivePreview, Options, StackResult,
    run_observed,
};

/// One accepted request and its unique job controller.
#[derive(Debug)]
struct Work {
    /// Already validated ordered input paths and settings.
    config: JobConfig,
    /// Observable worker state for this request only.
    control: JobControl,
    /// This explicit CPU retry bypasses the default GPU runtime overrides.
    cpu_retry: bool,
    /// Whether the foreground viewer requested partial composite rasters.
    live_preview: bool,
}

/// One finished stack or failure, keyed by the job that produced it.
#[derive(Debug)]
struct Outcome {
    /// Identity accepted before the worker was contacted.
    generation: Generation,
    /// Owned successful result or recoverable error.
    result: Result<StackResult, JobError>,
}

/// Latest state and any owned deliveries behind a graphical wake.
#[derive(Debug)]
pub struct StackUpdate {
    /// Current job state, independent of how quickly images can be displayed.
    pub snapshot: JobSnapshot,
    /// Newest available partial image, if one was produced since the last wake.
    pub preview: Option<LivePreview>,
    /// Full result or error, transferred once on terminal delivery.
    pub result: Option<Result<StackResult, JobError>>,
}

/// At most one queued frontend wake and one undisplayed preview.
struct UpdateSink {
    /// Callback posts an event to the frontend owner.
    notify: Box<dyn Fn() + Send + Sync>,
    /// The queued callback may drain several transitions together.
    queued: AtomicBool,
    /// Newer previews replace any image still awaiting delivery.
    preview: Mutex<Option<LivePreview>>,
}

impl fmt::Debug for UpdateSink {
    /// Avoid reporting callback internals and pixel data.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("UpdateSink").finish_non_exhaustive()
    }
}

impl UpdateSink {
    /// Schedule delivery after publishing state or a payload.
    fn wake(&self) {
        if !self.queued.swap(true, Ordering::AcqRel) {
            (self.notify)();
        }
    }

    /// Replace a stale preview before waking the owner.
    fn publish(&self, preview: LivePreview) {
        if let Ok(mut slot) = self.preview.lock() {
            *slot = Some(preview);
        }
        self.wake();
    }
}

/// The UI thread's retained handle for the single worker.
#[derive(Debug)]
pub struct StackWorker {
    /// Current generation, strictly growing across accepted requests.
    counter: u64,
    /// Controller of the last accepted request, kept for final observations.
    current: Option<JobControl>,
    /// Whether the caller consumed the latest terminal outcome.
    delivered: bool,
    /// Bounded work queue, closed explicitly before joining.
    requests: Option<SyncSender<Work>>,
    /// Bounded transfer of the most recent completed result.
    outcomes: Receiver<Outcome>,
    /// Join handle owned by the initiating frontend.
    thread: Option<JoinHandle<()>>,
    /// Optional graphical subscriber for the worker's lifetime.
    updates: Option<Arc<UpdateSink>>,
}

impl StackWorker {
    /// Start one dedicated compute worker for the lifetime of the session.
    ///
    /// # Errors
    ///
    /// Returns a thread startup error.
    pub fn new(options: Options) -> Result<Self, String> {
        Self::spawn(options, None)
    }

    /// Start the worker and wake its owner on state changes and image delivery.
    ///
    /// Call `take_update` in response to the wake, or when attaching a view.
    ///
    /// # Errors
    ///
    /// Returns a thread startup error.
    pub fn with_updates(
        options: Options,
        notify: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, String> {
        Self::spawn(
            options,
            Some(Arc::new(UpdateSink {
                notify: Box::new(notify),
                queued: AtomicBool::new(false),
                preview: Mutex::new(None),
            })),
        )
    }

    /// Start the worker with a fixed notification path.
    ///
    /// # Errors
    /// Returns a thread startup error.
    fn spawn(options: Options, updates: Option<Arc<UpdateSink>>) -> Result<Self, String> {
        let (requests, work) = mpsc::sync_channel(1);
        let (done, outcomes) = mpsc::sync_channel(1);
        let thread_updates = updates.clone();
        let thread = thread::Builder::new()
            .name("pancake-stack".to_owned())
            .spawn(move || serve(&options, &work, &done, thread_updates.as_deref()))
            .map_err(|error| error.to_string())?;
        Ok(Self {
            counter: 0,
            current: None,
            delivered: false,
            requests: Some(requests),
            outcomes,
            thread: Some(thread),
            updates,
        })
    }

    /// Accept a validated immutable request while the worker is reusable.
    ///
    /// Consume any completed or failed outcome before starting the next stack.
    /// A cancelled request needs no result acknowledgement after it reaches Idle.
    ///
    /// # Errors
    ///
    /// Returns unavailable worker, active stack, outstanding result or overflow.
    pub fn start(&mut self, config: JobConfig) -> Result<Generation, String> {
        self.enqueue(config, false, true)
    }

    /// Start a stack with state updates and a final result, without live preview rasters.
    /// # Errors
    /// Returns unavailable worker, active stack, outstanding result or overflow.
    pub fn start_background(&mut self, config: JobConfig) -> Result<Generation, String> {
        self.enqueue(config, false, false)
    }

    /// Retry on the CPU for one request even when a runtime override was configured.
    /// # Errors
    /// Returns a non-CPU configuration or a worker submission error.
    pub fn retry_on_cpu(&mut self, config: JobConfig) -> Result<Generation, String> {
        if config.settings().device != DevicePreference::Cpu {
            return Err("A CPU retry requires CPU processing settings.".to_owned());
        }
        self.enqueue(config, true, true)
    }

    /// Submit an immutable request with its selected runtime policy.
    /// # Errors
    /// Returns an unavailable worker, active stack, outstanding result or overflow.
    fn enqueue(
        &mut self,
        config: JobConfig,
        cpu_retry: bool,
        live_preview: bool,
    ) -> Result<Generation, String> {
        if let Some(last) = self.snapshot()?
            && !(last.state == JobState::Idle || self.delivered)
        {
            return Err("stack worker still owns an active or unread result".to_owned());
        }
        let counter = self
            .counter
            .checked_add(1)
            .ok_or("stack generation overflow")?;
        let generation = Generation::from_counter(counter);
        let count = config.inputs().len();
        let control = if let Some(updates) = &self.updates {
            let observer = Arc::clone(updates);
            JobControl::observed(generation, count, Arc::new(move |_| observer.wake()))?
        } else {
            JobControl::new(generation, count)?
        };
        self.requests
            .as_ref()
            .ok_or("stack worker is shut down")?
            .try_send(Work {
                config,
                control: control.clone(),
                cpu_retry,
                live_preview,
            })
            .map_err(|error| error.to_string())?;
        self.counter = counter;
        self.current = Some(control);
        self.delivered = false;
        if let Some(updates) = &self.updates {
            updates.wake();
        }
        Ok(generation)
    }

    /// Read real progress of the most recent accepted job.
    ///
    /// # Errors
    ///
    /// Returns a state synchronization error.
    pub fn snapshot(&self) -> Result<Option<JobSnapshot>, String> {
        self.current.as_ref().map(JobControl::snapshot).transpose()
    }

    /// Consume a wake and return the current state and any ready payloads.
    ///
    /// # Errors
    ///
    /// Returns a synchronization or result transfer error.
    pub fn take_update(&mut self) -> Result<Option<StackUpdate>, String> {
        if let Some(updates) = &self.updates {
            // A concurrent publication can always schedule the next wake.
            updates.queued.store(false, Ordering::Release);
        }
        // Read terminal delivery before the preview slot, then read status.
        // This pairs a ready result with all payloads published ahead of it.
        let result = self.take_outcome(Generation::from_counter(self.counter))?;
        let preview = if let Some(updates) = &self.updates {
            updates
                .preview
                .lock()
                .map_err(|_| "preview delivery lock poisoned")?
                .take()
        } else {
            None
        };
        let Some(snapshot) = self.snapshot()? else {
            return Ok(None);
        };
        Ok(Some(StackUpdate {
            snapshot,
            preview: preview.filter(|image| image.snapshot.generation == snapshot.generation),
            result,
        }))
    }

    /// Pause the active generation. Stale requests are ignored.
    ///
    /// # Errors
    ///
    /// Returns a state synchronization error.
    pub fn pause(&self, generation: Generation) -> Result<bool, String> {
        self.act(generation, JobControl::pause)
    }

    /// Resume the active generation. Stale requests are ignored.
    ///
    /// # Errors
    ///
    /// Returns a state synchronization error.
    pub fn resume(&self, generation: Generation) -> Result<bool, String> {
        self.act(generation, JobControl::resume)
    }

    /// Cancel the active generation. Stale requests are ignored.
    ///
    /// # Errors
    ///
    /// Returns a state synchronization error.
    pub fn cancel(&self, generation: Generation) -> Result<bool, String> {
        self.act(generation, JobControl::cancel)
    }

    /// Transfer the current final result or failure exactly once.
    ///
    /// # Errors
    ///
    /// Returns worker disconnection, synchronization or stale message errors.
    pub fn take_result(
        &mut self,
        generation: Generation,
    ) -> Result<Option<Result<StackResult, String>>, String> {
        Ok(self
            .take_outcome(generation)?
            .map(|outcome| outcome.map_err(|error| error.to_string())))
    }

    /// Transfer a typed outcome to graphical callers for recoverable setup errors.
    /// # Errors
    /// Returns worker disconnection, synchronization or stale message errors.
    fn take_outcome(
        &mut self,
        generation: Generation,
    ) -> Result<Option<Result<StackResult, JobError>>, String> {
        if self.delivered || !self.is_current(generation)? {
            return Ok(None);
        }
        match self.outcomes.try_recv() {
            Ok(outcome) if outcome.generation == generation => {
                self.delivered = true;
                Ok(Some(outcome.result))
            }
            Ok(_) => Err("stack worker returned a stale result".to_owned()),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err("stack worker disconnected".to_owned()),
        }
    }

    /// Cancel outstanding work, release queued messages, and join the worker.
    ///
    /// # Errors
    ///
    /// Returns closed/poisoned state or abnormal thread termination diagnostics.
    pub fn shutdown(&mut self) -> Result<(), String> {
        let cancel = self.current.as_ref().map(JobControl::cancel).transpose();
        drop(self.requests.take());
        if let Some(thread) = self.thread.take() {
            thread
                .join()
                .map_err(|_| "stack worker stopped unexpectedly")?;
        }
        cancel.map(|_| ())
    }

    /// Apply a user action only to the currently displayed generation.
    ///
    /// # Errors
    ///
    /// Returns a state synchronization error.
    fn act(
        &self,
        generation: Generation,
        operation: impl FnOnce(&JobControl) -> Result<bool, String>,
    ) -> Result<bool, String> {
        if let Some(control) = &self.current
            && control.snapshot()?.generation == generation
        {
            return operation(control);
        }
        Ok(false)
    }

    /// Check the generation before polling the bounded result channel.
    ///
    /// # Errors
    ///
    /// Returns a state synchronization error.
    fn is_current(&self, generation: Generation) -> Result<bool, String> {
        Ok(self
            .snapshot()?
            .is_some_and(|snapshot| snapshot.generation == generation))
    }
}

impl Drop for StackWorker {
    /// Do not strand a paused worker if the frontend tears down unexpectedly.
    fn drop(&mut self) {
        drop(self.shutdown());
    }
}

/// The dedicated thread consumes frames until the owning frontend closes it.
fn serve(
    options: &Options,
    work: &Receiver<Work>,
    done: &SyncSender<Outcome>,
    updates: Option<&UpdateSink>,
) {
    while let Ok(request) = work.recv() {
        let Ok(initial) = request.control.snapshot() else {
            return;
        };
        let mut publish = |preview| {
            if let Some(updates) = updates {
                updates.publish(preview);
            }
        };
        let callback: &mut dyn FnMut(LivePreview) = &mut publish;
        let preview = updates.filter(|_| request.live_preview).map(|_| callback);
        let retry_options = request.cpu_retry.then(|| Options {
            runtime: None,
            prepared_wgpu: None,
            ..options.clone()
        });
        let result = run_observed(
            request.config,
            retry_options.as_ref().unwrap_or(options),
            &request.control,
            |_| {},
            preview,
        );
        if matches!(result, Err(JobError::Cancelled)) {
            continue;
        }
        let outcome = Outcome {
            generation: initial.generation,
            result,
        };
        if done.send(outcome).is_err() {
            return;
        }
        if let Some(updates) = updates {
            updates.wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Generation, JobControl, JobError, Outcome, StackWorker, mpsc};

    /// A stale message cannot take ownership of a current generation's outcome.
    ///
    /// # Errors
    ///
    /// Returns a channel, control, or outcome protocol failure.
    #[test]
    fn stale_worker_outcome_leaves_current_result_available() -> Result<(), String> {
        let stale = Generation::from_counter(1);
        let current = Generation::from_counter(2);
        let (sender, outcomes) = mpsc::sync_channel(1);
        let mut worker = StackWorker {
            counter: 2,
            current: Some(JobControl::new(current, 2)?),
            delivered: false,
            requests: None,
            outcomes,
            thread: None,
            updates: None,
        };
        sender
            .try_send(Outcome {
                generation: stale,
                result: Err(JobError::from("older request failure")),
            })
            .map_err(|error| error.to_string())?;
        if worker.take_result(stale)?.is_some() {
            return Err("a stale caller received an outcome".to_owned());
        }
        let observed = worker.take_result(current);
        if !matches!(&observed, Err(message) if message == "stack worker returned a stale result") {
            return Err(format!(
                "current caller did not reject the stale outcome: {observed:?}"
            ));
        }
        let expected = "current request failure";
        sender
            .try_send(Outcome {
                generation: current,
                result: Err(JobError::from(expected)),
            })
            .map_err(|error| error.to_string())?;
        let observed = worker.take_result(current)?;
        if !matches!(&observed, Some(Err(message)) if message == expected) {
            return Err(format!(
                "current outcome was lost or replaced: {observed:?}"
            ));
        }
        Ok(())
    }
}
