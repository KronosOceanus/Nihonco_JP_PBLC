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

fn next_job(
    status: &MemoryWorkStatus,
    idle_since: Option<Instant>,
    retry: &Retry,
    now: Instant,
) -> Next {
    let Some(idle_since) = idle_since else {
        return Next::WaitForChange;
    };
    let auto_pending = if status.extraction_in_flight {
        0
    } else {
        status.auto_extract_pending
    };
    let idle_at = idle_since + IDLE_DELAY;
    let (job, ready_at) = if status.prefix_summary_due {
        (Job::Prefix, now)
    } else if auto_pending >= AUTO_BATCH_THRESHOLD {
        (Job::AutoExtract, now)
    } else if status.restart_summary_due {
        (Job::Restart, idle_at)
    } else if auto_pending > 0 {
        (Job::AutoExtract, idle_at)
    } else {
        return Next::WaitForChange;
    };
    match retry.until.map_or(ready_at, |until| ready_at.max(until)) {
        at if at > now => Next::WaitUntil(at),
        _ => Next::Run(job),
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
        let mut retry = Retry::default();
        let mut generation = None;
        let mut logged_drops = 0;
        while !*self.stopped.borrow() {
            let status = match core.memory_work_status() {
                Ok(status) => status,
                Err(error) => {
                    retry.fail(Instant::now());
                    tracing::warn!(category = %ApiError::from(error).code, retries = retry.failures, "memory status failed");
                    tokio::select! {
                        _ = self.cancelled() => {},
                        _ = tokio::time::sleep_until(retry.until.expect("retry deadline")) => {},
                    }
                    continue;
                }
            };
            let version = (status.generation, status.auto_extract_epoch);
            if generation != Some(version) {
                generation = Some(version);
                retry = Retry::default();
            }
            if status.dropped_memory_turns != logged_drops {
                logged_drops = status.dropped_memory_turns;
                tracing::warn!(dropped_turns = logged_drops, "memory buffer overflow");
            }
            let idle_since = self.idle_since();
            let job = match next_job(&status, idle_since, &retry, Instant::now()) {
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
            match result {
                Ok(Outcome::Applied) => retry = Retry::default(),
                Ok(Outcome::Invalidated | Outcome::Deferred) if *self.stopped.borrow() => break,
                Ok(_) => {}
                Err(error) => {
                    retry.fail(Instant::now());
                    tracing::warn!(job = job.label(), category = %error.code, retries = retry.failures,
                        elapsed_ms = started.elapsed().as_millis() as u64, "background memory task failed");
                }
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
