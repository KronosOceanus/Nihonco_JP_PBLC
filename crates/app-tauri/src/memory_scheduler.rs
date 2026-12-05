//! Desktop scheduling for conversation summaries and long-term memory extraction.

use std::future::pending;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nihonco_core::{
    ApiError, CoreError, CoreResult, MemoryExtractionKind, MemoryExtractionStart, MemoryWorkStatus,
    SessionSummaryKind,
};
use tauri::{AppHandle, Manager};
use tokio::sync::{oneshot, watch, Notify};
use tokio::time::Instant;

use crate::{commands::database_worker, AppState};

const IDLE_DELAY: Duration = Duration::from_secs(60);
const AUTO_BATCH_THRESHOLD: usize = 4;
const RETRY_DELAYS: [Duration; 3] = [
    Duration::from_secs(30),
    Duration::from_secs(120),
    Duration::from_secs(300),
];

pub(crate) struct MemoryScheduler {
    wake: Notify,
    stopped: watch::Sender<bool>,
    activity: Mutex<ChatActivity>,
    extraction: Mutex<Option<watch::Receiver<Option<ExtractionResult>>>>,
}

struct ChatActivity {
    active: usize,
    idle_since: Instant,
}

impl Default for MemoryScheduler {
    fn default() -> Self {
        Self {
            wake: Notify::new(),
            stopped: watch::channel(false).0,
            activity: Mutex::new(ChatActivity {
                active: 0,
                idle_since: Instant::now(),
            }),
            extraction: Mutex::new(None),
        }
    }
}

pub(crate) struct ForegroundChat(Arc<MemoryScheduler>);

impl Drop for ForegroundChat {
    fn drop(&mut self) {
        let mut activity = self.0.activity.lock().unwrap_or_else(|e| e.into_inner());
        activity.active -= 1;
        if activity.active == 0 {
            activity.idle_since = Instant::now();
            self.0.notify();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Job {
    Prefix,
    Restart,
    AutoExtract,
}

impl Job {
    fn label(self) -> &'static str {
        match self {
            Self::Prefix => "prefix_summary",
            Self::Restart => "restart_summary",
            Self::AutoExtract => "auto_extract",
        }
    }
}

#[derive(Default)]
struct Retry {
    failures: u32,
    until: Option<Instant>,
}

impl Retry {
    fn fail(&mut self, now: Instant) {
        let index = (self.failures as usize).min(RETRY_DELAYS.len() - 1);
        self.failures = self.failures.saturating_add(1);
        self.until = Some(now + RETRY_DELAYS[index]);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Next {
    Run(Job),
    WaitUntil(Instant),
    WaitForChange,
}

#[derive(Default)]
struct JobState {
    retry: Retry,
    invalidated: bool,
    last_served: u64,
}

#[derive(Default)]
struct Schedule {
    jobs: [JobState; 3],
    version: Option<(u64, u64)>,
    sequence: u64,
}

impl Schedule {
    fn next(
        &mut self,
        status: &MemoryWorkStatus,
        idle_since: Option<Instant>,
        now: Instant,
    ) -> Next {
        let version = (status.generation, status.auto_extract_epoch);
        match self.version {
            Some((generation, _)) if generation != version.0 => *self = Self::default(),
            Some((_, epoch)) if epoch != version.1 => {
                self.jobs[Job::AutoExtract as usize] = JobState::default();
            }
            _ => {}
        }
        self.version = Some(version);
        let Some(idle_since) = idle_since else {
            return Next::WaitForChange;
        };
        let idle_at = idle_since + IDLE_DELAY;
        let auto = if status.extraction_in_flight {
            0
        } else {
            status.auto_extract_pending
        };
        let mut ready: Option<(Job, u64)> = None;
        let mut deadline: Option<Instant> = None;
        // Ties use the original threshold priority. A previously eligible job gets a
        // turn even when a slow model lets another job's backoff expire in the meantime.
        for (job, due) in [
            (Job::Prefix, status.prefix_summary_due.then_some(now)),
            (
                Job::AutoExtract,
                (auto >= AUTO_BATCH_THRESHOLD).then_some(now),
            ),
            (Job::Restart, status.restart_summary_due.then_some(idle_at)),
            (
                Job::AutoExtract,
                (0 < auto && auto < AUTO_BATCH_THRESHOLD).then_some(idle_at),
            ),
        ] {
            let Some(at) = due else { continue };
            let state = &self.jobs[job as usize];
            if state.invalidated {
                continue;
            }
            let at = state.retry.until.map_or(at, |until| at.max(until));
            if at > now {
                deadline = Some(deadline.map_or(at, |old| old.min(at)));
            } else if ready.is_none_or(|(_, last)| state.last_served < last) {
                ready = Some((job, state.last_served));
            }
        }
        match ready {
            Some((job, _)) => Next::Run(job),
            None => deadline.map_or(Next::WaitForChange, Next::WaitUntil),
        }
    }

    fn finish(&mut self, job: Job, result: &ExtractionResult, now: Instant) {
        let state = &mut self.jobs[job as usize];
        self.sequence += 1;
        state.last_served = self.sequence;
        match result {
            Ok(Outcome::Applied) => state.retry = Retry::default(),
            Ok(Outcome::Invalidated) => state.invalidated = true,
            Ok(Outcome::Deferred) => {}
            Err(_) => state.retry.fail(now),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Applied,
    Invalidated,
    Deferred,
}

type ExtractionResult = Result<Outcome, ApiError>;

#[derive(Clone, Copy)]
struct IdleInterval {
    generation: u64,
    auto_extract_epoch: u64,
    since: Instant,
}

#[derive(Clone, Copy)]
enum ExtractionRequest {
    Auto(IdleInterval),
    Manual { generation: u64 },
}

struct ExtractionLeader<'a> {
    scheduler: &'a MemoryScheduler,
    result: watch::Sender<Option<ExtractionResult>>,
}

impl Drop for ExtractionLeader<'_> {
    fn drop(&mut self) {
        self.scheduler
            .extraction
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        self.scheduler.notify();
    }
}

impl MemoryScheduler {
    pub(crate) fn start(self: &Arc<Self>, app: AppHandle) {
        let scheduler = self.clone();
        tauri::async_runtime::spawn(async move { scheduler.run(app).await });
    }

    pub(crate) fn notify(&self) {
        self.wake.notify_one();
    }

    pub(crate) fn shutdown(&self) {
        self.stopped.send_replace(true);
    }

    pub(crate) fn foreground_chat(self: &Arc<Self>) -> ForegroundChat {
        self.activity
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active += 1;
        ForegroundChat(self.clone())
    }

    fn idle_since(&self) -> Option<Instant> {
        let activity = self.activity.lock().unwrap_or_else(|e| e.into_inner());
        (activity.active == 0).then_some(activity.idle_since)
    }

    fn admits_request(&self, background_since: Option<Instant>) -> bool {
        // A foreground chat or a newer idle interval invalidates the admission decision.
        !*self.stopped.borrow()
            && background_since.is_none_or(|since| self.idle_since() == Some(since))
    }

    async fn cancelled(&self) {
        let _ = self.stopped.subscribe().wait_for(|stopped| *stopped).await;
    }

    async fn wait(&self, until: Option<Instant>) {
        tokio::select! {
            _ = self.cancelled() => {},
            _ = self.wake.notified() => {},
            _ = async { match until {
                Some(at) => tokio::time::sleep_until(at).await,
                None => pending().await,
            }} => {},
        }
    }

    async fn run(self: Arc<Self>, app: AppHandle) {
        let core = app.state::<AppState>().core.clone();
        let mut schedule = Schedule::default();
        let mut status_retry = Retry::default();
        let mut logged_drops = 0;
        while !*self.stopped.borrow() {
            let status = match core.memory_work_status() {
                Ok(status) => status,
                Err(error) => {
                    status_retry.fail(Instant::now());
                    tracing::warn!(category = %ApiError::from(error).code, retries = status_retry.failures, "memory status failed");
                    tokio::select! {
                        _ = self.cancelled() => {},
                        _ = tokio::time::sleep_until(status_retry.until.expect("retry deadline")) => {},
                    }
                    continue;
                }
            };
            status_retry = Retry::default();
            if status.dropped_memory_turns != logged_drops {
                logged_drops = status.dropped_memory_turns;
                tracing::warn!(dropped_turns = logged_drops, "memory buffer overflow");
            }
            let idle_since = self.idle_since();
            let job = match schedule.next(&status, idle_since, Instant::now()) {
                Next::Run(job) => job,
                Next::WaitUntil(at) => {
                    self.wait(Some(at)).await;
                    continue;
                }
                Next::WaitForChange => {
                    self.wait(None).await;
                    continue;
                }
            };
            let idle = IdleInterval {
                since: idle_since.expect("background admission requires an idle interval"),
                generation: status.generation,
                auto_extract_epoch: status.auto_extract_epoch,
            };
            let started = Instant::now();
            let result = match job {
                Job::Prefix | Job::Restart => self.summarize(&app, job, idle).await,
                Job::AutoExtract => self.extract(&app, ExtractionRequest::Auto(idle)).await,
            };
            if *self.stopped.borrow() {
                break;
            }
            schedule.finish(job, &result, Instant::now());
            match result {
                Err(error) => {
                    tracing::warn!(job = job.label(), category = %error.code,
                        retries = schedule.jobs[job as usize].retry.failures,
                        elapsed_ms = started.elapsed().as_millis() as u64, "background memory task failed");
                }
                Ok(Outcome::Invalidated) => {
                    tracing::debug!(
                        job = job.label(),
                        "background memory job paused after stale write"
                    );
                }
                _ => {}
            }
        }
    }

    async fn summarize(
        self: &Arc<Self>,
        app: &AppHandle,
        job: Job,
        idle: IdleInterval,
    ) -> ExtractionResult {
        let core = app.state::<AppState>().core.clone();
        let scheduler = self.clone();
        let kind = if job == Job::Prefix {
            SessionSummaryKind::Prefix
        } else {
            SessionSummaryKind::Restart
        };
        let Some(update) = self
            .network_worker(move || {
                let Some(snapshot) = core.snapshot_session_summary(kind) else {
                    return Ok(None);
                };
                let config = core.get_config()?.llm;
                if core.memory_work_status()?.generation != idle.generation
                    || !scheduler.admits_request(Some(idle.since))
                {
                    return Ok(None);
                }
                tracing::debug!(
                    job = job.label(),
                    batch_size = snapshot.batch_size(),
                    "background memory request"
                );
                snapshot.generate(config).map(Some)
            })
            .await?
        else {
            return Ok(Outcome::Deferred);
        };
        let scheduler = self.clone();
        let applied = database_worker(app.clone(), move |state| {
            if *scheduler.stopped.borrow() {
                return Ok(false);
            }
            state.core.apply_session_summary(update)
        })
        .await?;
        Ok(if applied {
            Outcome::Applied
        } else {
            Outcome::Invalidated
        })
    }

    pub(crate) async fn extract_manually(
        self: &Arc<Self>,
        app: &AppHandle,
    ) -> Result<(), ApiError> {
        let generation = app
            .state::<AppState>()
            .core
            .memory_work_status()?
            .generation;
        self.extract(app, ExtractionRequest::Manual { generation })
            .await
            .map(|_| ())
    }

    async fn extract(
        self: &Arc<Self>,
        app: &AppHandle,
        request: ExtractionRequest,
    ) -> ExtractionResult {
        loop {
            if *self.stopped.borrow() {
                return Ok(Outcome::Deferred);
            }
            if let ExtractionRequest::Manual { generation } = request {
                if app
                    .state::<AppState>()
                    .core
                    .memory_work_status()?
                    .generation
                    != generation
                {
                    return Ok(Outcome::Invalidated);
                }
            }
            let flight = {
                let mut slot = self.extraction.lock().unwrap_or_else(|e| e.into_inner());
                match slot.as_ref() {
                    Some(flight) => Err(flight.clone()),
                    None => {
                        let (result, receiver) = watch::channel(None);
                        *slot = Some(receiver);
                        Ok(ExtractionLeader {
                            scheduler: self,
                            result,
                        })
                    }
                }
            };
            match flight {
                Ok(leader) => {
                    let result = self.run_extraction(app, request).await;
                    leader.result.send_replace(Some(result.clone()));
                    return result;
                }
                Err(_) if matches!(request, ExtractionRequest::Auto(_)) => {
                    // A manually requested extraction owns this batch. Let it finish before
                    // taking another background scheduling decision.
                    self.wait(None).await;
                    return Ok(Outcome::Deferred);
                }
                Err(mut flight) => {
                    let joined = tokio::select! {
                        biased;
                        _ = self.cancelled() => return Ok(Outcome::Deferred),
                        result = flight.wait_for(Option::is_some) => result.ok().and_then(|result| result.clone()),
                    };
                    match joined {
                        Some(Ok(Outcome::Applied)) => return Ok(Outcome::Applied),
                        Some(Err(error)) => return Err(error),
                        // A disabled or deferred automatic request does not take away a manual request's authorization.
                        _ => continue,
                    }
                }
            }
        }
    }

    async fn run_extraction(
        self: &Arc<Self>,
        app: &AppHandle,
        request: ExtractionRequest,
    ) -> ExtractionResult {
        let core = app.state::<AppState>().core.clone();
        let scheduler = self.clone();
        let Some(update) = self
            .network_worker(move || {
                let kind = match request {
                    ExtractionRequest::Auto(_) => MemoryExtractionKind::Auto,
                    ExtractionRequest::Manual { .. } => MemoryExtractionKind::Manual,
                };
                let MemoryExtractionStart::Ready(snapshot) =
                    core.snapshot_memory_extraction(kind)?
                else {
                    return Ok(None);
                };
                let status = core.memory_work_status()?;
                match request {
                    ExtractionRequest::Auto(idle) => {
                        if (status.generation, status.auto_extract_epoch)
                            != (idle.generation, idle.auto_extract_epoch)
                            || !scheduler.admits_request(Some(idle.since))
                        {
                            return Ok(None);
                        }
                        tracing::debug!(
                            job = Job::AutoExtract.label(),
                            batch_size = snapshot.batch_size(),
                            "background memory request"
                        );
                    }
                    ExtractionRequest::Manual { generation } => {
                        if status.generation != generation || !scheduler.admits_request(None) {
                            return Ok(None);
                        }
                    }
                }
                snapshot.generate().map(Some)
            })
            .await?
        else {
            return Ok(Outcome::Deferred);
        };
        let scheduler = self.clone();
        let applied = database_worker(app.clone(), move |state| {
            if *scheduler.stopped.borrow() {
                return Ok(false);
            }
            state.core.apply_memory_extraction(update)
        })
        .await?;
        Ok(if applied {
            Outcome::Applied
        } else {
            Outcome::Invalidated
        })
    }

    async fn network_worker<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> CoreResult<Option<T>> + Send + 'static,
    ) -> Result<Option<T>, ApiError> {
        if *self.stopped.borrow() {
            return Ok(None);
        }
        let (send, receive) = oneshot::channel();
        // LlmClient is blocking. A detached OS worker lets shutdown discard the response
        // and exit without joining the HTTP request or holding any database lock.
        std::thread::Builder::new()
            .name("memory-model".into())
            .spawn(move || {
                let _ = send.send(work());
            })
            .map_err(CoreError::from)?;
        tokio::select! {
            biased;
            _ = self.cancelled() => Ok(None),
            result = receive => Ok(result.map_err(|_| CoreError::Llm("memory model worker stopped".into()))??),
        }
    }
}

#[cfg(test)]
mod tests;
