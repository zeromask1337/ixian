use crate::{
    config::Config,
    download::{self, Media},
    error::ApiError,
    request::{DownloadRequest, Platform},
};
use axum::http::StatusCode;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex as StdMutex},
    time::{Duration, Instant},
};
use tokio::{
    sync::watch,
    time::{interval, timeout},
};
use tokio_util::sync::CancellationToken;
use tracing::warn;
use uuid::Uuid;

#[cfg(test)]
mod tear;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JobStatus {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
}

impl JobStatus {
    fn name(self) -> &'static str {
        match self {
            JobStatus::Queued => "queued",
            JobStatus::Running => "running",
            JobStatus::Done => "done",
            JobStatus::Failed => "failed",
            JobStatus::Cancelled => "cancelled",
        }
    }
}

#[derive(Clone, Debug)]
struct JobFailure {
    error: String,
    code: &'static str,
    hint: Option<String>,
}

impl From<ApiError> for JobFailure {
    fn from(error: ApiError) -> Self {
        Self {
            code: error.job_code,
            hint: if error.job_code == "timeout" {
                None
            } else {
                error.hint
            },
            error: error.message,
        }
    }
}

struct JobState {
    status: JobStatus,
    progress: f64,
    bytes: u64,
    total_bytes: Option<u64>,
    eta: Option<u64>,
    error: Option<JobFailure>,
    media: Option<Arc<Media>>,
    finished_at: Option<Instant>,
}

impl JobState {
    fn new() -> Self {
        Self {
            status: JobStatus::Queued,
            progress: 0.0,
            bytes: 0,
            total_bytes: None,
            eta: None,
            error: None,
            media: None,
            finished_at: None,
        }
    }
}

pub(crate) struct Job {
    id: Uuid,
    platform: Platform,
    inline: bool,
    state: StdMutex<JobState>,
    cancel: CancellationToken,
    finished: watch::Sender<bool>,
}

impl Job {
    fn new(id: Uuid, request: &DownloadRequest) -> Self {
        let (finished, _) = watch::channel(false);
        Self {
            id,
            platform: request.platform,
            inline: request.inline,
            state: StdMutex::new(JobState::new()),
            cancel: CancellationToken::new(),
            finished,
        }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, JobState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn update_progress(&self, update: download::progress::ProgressUpdate) {
        let mut state = self.lock_state();
        if state.status != JobStatus::Running {
            return;
        }
        state.bytes = update.bytes;
        if let Some(total) = update.total {
            state.total_bytes = Some(total);
        }
        state.eta = update.eta;
        state.progress = update
            .percent
            .or_else(|| {
                update
                    .total
                    .filter(|total| *total > 0)
                    .map(|total| (update.bytes as f64 / total as f64 * 100.0).clamp(0.0, 100.0))
            })
            .unwrap_or(state.progress);
    }

    fn json(&self, position: usize) -> Value {
        let state = self.lock_state();
        json!({
            "id": self.id.to_string(),
            "status": state.status.name(),
            "progress": (state.progress * 10.0).round() / 10.0,
            "bytes": state.bytes,
            "total_bytes": state.total_bytes,
            "eta": state.eta,
            "position": position,
            "error": state.error.as_ref().map(|failure| json!({
                "error": failure.error,
                "code": failure.code,
                "hint": failure.hint,
            })),
        })
    }
}

#[derive(Clone, Copy)]
pub(crate) struct JobWorker<'a> {
    jobs: &'a Jobs,
    pub(crate) job: &'a Arc<Job>,
}

impl JobWorker<'_> {
    pub(crate) fn started(self) {
        let mut inner = self.jobs.lock_inner();
        inner.queue.retain(|id| *id != self.job.id);
        let mut state = self.job.lock_state();
        if state.status == JobStatus::Queued {
            state.status = JobStatus::Running;
        }
    }
}

struct JobsInner {
    jobs: HashMap<Uuid, Arc<Job>>,
    queue: VecDeque<Uuid>,
}

/// In-memory job registry. Jobs share the download semaphore with synchronous
/// requests, so `MAX_CONCURRENT` bounds both together; extra jobs wait in
/// `queue` instead of being rejected, up to `MAX_QUEUE`.
pub(crate) struct Jobs {
    inner: StdMutex<JobsInner>,
    max_queue: usize,
    ttl: Duration,
}

impl Jobs {
    pub(crate) fn submit(
        self: &Arc<Self>,
        config: Arc<Config>,
        request: DownloadRequest,
    ) -> Result<Value, ApiError> {
        let (job, position) = self.enqueue(&request)?;
        let response = json!({
            "id": job.id.to_string(),
            "status": job.lock_state().status.name(),
            "position": position,
        });

        self.start(config, job, request);
        Ok(response)
    }

    pub(crate) fn ready_file(&self, id: Uuid) -> Result<(Arc<Media>, Platform, bool), ApiError> {
        let job = self.get(id).ok_or_else(job_not_found)?;
        let media = {
            let state = job.lock_state();
            if state.status != JobStatus::Done {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    format!("job is {}", state.status.name()),
                ));
            }
            state
                .media
                .clone()
                .ok_or_else(|| ApiError::internal("job file is missing"))?
        };
        Ok((media, job.platform, job.inline))
    }

    pub(crate) fn new(config: &Config) -> Self {
        Self {
            inner: StdMutex::new(JobsInner {
                jobs: HashMap::new(),
                queue: VecDeque::new(),
            }),
            max_queue: config.max_queue.max(1),
            ttl: config.job_ttl,
        }
    }

    fn lock_inner(&self) -> std::sync::MutexGuard<'_, JobsInner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn enqueue(self: &Arc<Self>, request: &DownloadRequest) -> Result<(Arc<Job>, usize), ApiError> {
        let mut inner = self.lock_inner();
        if inner.queue.len() >= self.max_queue {
            let mut error = ApiError::too_many_requests(format!(
                "job queue is full (MAX_QUEUE={})",
                self.max_queue
            ));
            error.hint = Some("wait for queued jobs to finish or raise MAX_QUEUE".into());
            return Err(error);
        }

        let job = Arc::new(Job::new(Uuid::new_v4(), request));
        inner.jobs.insert(job.id, Arc::clone(&job));
        inner.queue.push_back(job.id);
        Ok((job, inner.queue.len()))
    }

    fn start(self: &Arc<Self>, config: Arc<Config>, job: Arc<Job>, request: DownloadRequest) {
        let jobs = Arc::clone(self);
        tokio::spawn(async move {
            let worker = JobWorker {
                jobs: &jobs,
                job: &job,
            };
            // The request (including credentials) belongs to this task alone.
            // Dropping the executor also drops its child group and scratch lease.
            let outcome = tokio::select! {
                biased;
                _ = job.cancel.cancelled() => None,
                _ = config.shutdown.cancelled() => None,
                result = download::for_job(&config, &request, worker) => Some(result),
            };
            jobs.finish(&job, outcome);
        });
    }

    fn finish(&self, job: &Job, outcome: Option<Result<Media, ApiError>>) {
        {
            let mut inner = self.lock_inner();
            inner.queue.retain(|queued| *queued != job.id);
            let mut state = job.lock_state();
            state.eta = None;
            state.finished_at = Some(Instant::now());
            match outcome {
                _ if state.status == JobStatus::Cancelled => {}
                None => state.status = JobStatus::Cancelled,
                Some(Ok(media)) => {
                    state.status = JobStatus::Done;
                    state.progress = 100.0;
                    state.bytes = media.size;
                    state.total_bytes = Some(media.size);
                    state.eta = Some(0);
                    state.media = Some(Arc::new(media));
                }
                Some(Err(error)) => {
                    warn!(
                        platform = job.platform.name(),
                        code = error.job_code,
                        "job failed"
                    );
                    state.status = JobStatus::Failed;
                    state.error = Some(error.into());
                }
            }
        }
        job.finished.send_replace(true);
    }

    fn get(&self, id: Uuid) -> Option<Arc<Job>> {
        self.lock_inner().jobs.get(&id).cloned()
    }

    pub(crate) fn snapshot(&self, id: Uuid) -> Option<Value> {
        let inner = self.lock_inner();
        let job = inner.jobs.get(&id)?;
        let position = inner
            .queue
            .iter()
            .position(|queued| *queued == id)
            .map_or(0, |index| index + 1);
        Some(job.json(position))
    }

    pub(crate) async fn cancel(&self, id: Uuid) -> Result<Value, ApiError> {
        let job = {
            let mut inner = self.lock_inner();
            let job = inner.jobs.get(&id).cloned().ok_or_else(job_not_found)?;
            let status = job.lock_state().status;
            match status {
                JobStatus::Queued | JobStatus::Running => {
                    inner.queue.retain(|queued| *queued != id);
                    let mut state = job.lock_state();
                    state.status = JobStatus::Cancelled;
                    state.eta = None;
                    state.error = None;
                    state.media = None;
                    drop(state);
                    job.cancel.cancel();
                    job
                }
                JobStatus::Cancelled => job,
                JobStatus::Done | JobStatus::Failed => {
                    return Err(ApiError::new(
                        StatusCode::CONFLICT,
                        format!("job is already {}", status.name()),
                    ));
                }
            }
        };

        let mut finished = job.finished.subscribe();
        if !*finished.borrow() {
            let _ = timeout(Duration::from_secs(5), async {
                loop {
                    if *finished.borrow() || finished.changed().await.is_err() {
                        break;
                    }
                }
            })
            .await;
        }

        self.snapshot(id).ok_or_else(job_not_found)
    }

    pub(crate) fn cleanup_expired(&self) {
        let now = Instant::now();
        let mut removed = Vec::new();
        {
            let mut inner = self.lock_inner();
            let expired: Vec<Uuid> = inner
                .jobs
                .iter()
                .filter_map(|(id, job)| {
                    let state = job.lock_state();
                    state
                        .finished_at
                        .is_some_and(|finished| now.duration_since(finished) >= self.ttl)
                        .then_some(*id)
                })
                .collect();
            for id in expired {
                if let Some(job) = inner.jobs.remove(&id) {
                    inner.queue.retain(|queued| *queued != id);
                    removed.push(job);
                }
            }
        }
        drop(removed);
    }

    pub(crate) fn spawn_cleanup(self: Arc<Self>) {
        let period = (self.ttl / 4).clamp(Duration::from_millis(100), Duration::from_secs(60));
        tokio::spawn(async move {
            let mut ticker = interval(period);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                self.cleanup_expired();
            }
        });
    }
}

pub(crate) fn job_not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "job not found")
}
