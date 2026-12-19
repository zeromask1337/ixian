//! Serve the models from the unit test binary so they can observe real job
//! notifications without exporting the registry or adding a production target.
use super::*;
use crate::{
    cache::Cache,
    download::{stub::Downloader, Download},
    request::download_request_from_json,
};
use serde::{Deserialize, Serialize};
use std::{
    future::Future,
    sync::atomic::Ordering,
    task::{Context, Poll, Waker},
};
use tear_host::{
    expect_eq, Choice, Failure, Host, HostCtx, Hosts, StepScheduler, Task, Test, TestInfo, World,
};
use tempfile::TempDir;
use tokio::{
    runtime::{Builder, Runtime},
    task::JoinHandle,
};

#[test]
#[ignore = "host started by ./scripts/test-tear"]
fn serve() {
    tear_host::serve_tests(vec![Box::new(Model::Jobs), Box::new(Model::SingleFlight)]).unwrap();
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
enum Action {
    Submit,
    Cancel(usize),
    Succeed,
    Fail,
    Timeout,
    Progress,
    ProbeSync,
    Oversize,
    Clear,
}

// Record only what we told the worker to do, never infer a successful
// delivery from the job's own status.
enum Outcome {
    File(Vec<u8>),
    Error(&'static str),
    Cancelled,
}

struct Submitted {
    job: Arc<Job>,
    finished: watch::Receiver<bool>,
    outcome: Option<Outcome>,
}

struct App {
    rt: Runtime,
    scheduler: StdMutex<StepScheduler>,
    published: Option<Vec<u8>>,
    // The effect of this round on callers already waiting for the key.
    delivery: Option<&'static str>,
    config: Arc<Config>,
    jobs: Arc<Jobs>,
    // Only the submission index crosses the wire, never a UUID or temp path.
    submitted: Vec<Submitted>,
    _dir: TempDir,
}

impl App {
    fn stub(&self) -> &Downloader {
        self.config.ytdlp_stub.as_ref().unwrap()
    }

    fn settle(&self) {
        // With time paused, Tokio advances to this timer only when all
        // runnable workers and blocking filesystem operations have drained.
        self.rt
            .block_on(async { tokio::time::sleep(Duration::from_millis(1)).await });
    }

    fn pending(&self) -> impl Iterator<Item = usize> + '_ {
        self.submitted
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.outcome.is_none().then_some(i))
    }

    fn probe_sync(&self) -> Result<(), Failure> {
        let request =
            download_request_from_json(r#"{"url":"https://youtu.be/clip","timeout_ms":20}"#)
                .unwrap();
        let result = self
            .rt
            .block_on(download::synchronous(&self.config, &request));
        // An occupied slot rejects uncached requests. A same-key waiter
        // can instead reach its own deadline without stopping the producer.
        let expected = if self.config.cache.is_some() {
            504
        } else {
            429
        };
        expect_eq!(
            "sync-deadline-or-limit",
            result.err().map(|e| e.status.as_u16()),
            Some(expected)
        );
        Ok(())
    }

    fn submit(&mut self, position: usize) -> Result<(), Failure> {
        let request = download_request_from_json(r#"{"url":"https://youtu.be/clip"}"#).unwrap();
        let _guard = self.rt.enter();
        let result = self.jobs.submit(self.config.clone(), request);
        if position > self.config.max_queue {
            expect_eq!(
                "queue-full",
                result.err().map(|e| e.status.as_u16()),
                Some(429)
            );
            return Ok(());
        }
        let created = result.map_err(|e| Failure::assert("enqueue", e.message))?;
        expect_eq!("initial-status", created["status"], "queued");
        expect_eq!("initial-position", created["position"], position);
        let id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
        let job = self.jobs.get(id).unwrap();
        self.submitted.push(Submitted {
            finished: job.finished.subscribe(),
            job,
            outcome: None,
        });
        Ok(())
    }

    fn cancel(&mut self, i: usize) -> Result<Option<JoinHandle<Result<Value, ApiError>>>, Failure> {
        let s = &mut self.submitted[i];
        let jobs = self.jobs.clone();
        let id = s.job.id;
        // Start DELETE on this thread without yielding to the worker. A
        // repeated DELETE may also subscribe before the first one returns.
        let _guard = self.rt.enter();
        let mut cancel = Box::pin(async move { jobs.cancel(id).await });
        let first = cancel
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()));
        if *s.finished.borrow() {
            let code = match first {
                Poll::Ready(Ok(_)) => 200,
                Poll::Ready(Err(e)) => e.status.as_u16(),
                Poll::Pending => return Err(Failure::assert("terminal-cancel", "blocked")),
            };
            let cancelled = matches!(s.outcome, Some(Outcome::Cancelled));
            expect_eq!("terminal-cancel", code, if cancelled { 200 } else { 409 });
            return Ok(None);
        }

        expect_eq!("wait-for-worker", first.is_pending(), true);
        expect_eq!("cancel-signalled", s.job.cancel.is_cancelled(), true);
        s.outcome = Some(Outcome::Cancelled);
        Ok(Some(tokio::spawn(cancel)))
    }

    fn publish(&mut self, bytes: Vec<u8>) -> Result<(), Failure> {
        // Join the blocked producer via /download and an equivalent URL.
        let config = self.config.clone();
        let waiter = self.rt.spawn(async move {
            let request =
                download_request_from_json(r#"{"url":"https://youtube.com/watch?v=clip&si=test"}"#)
                    .unwrap();
            download::synchronous(&config, &request).await
        });
        self.settle();
        expect_eq!("sync-joined", waiter.is_finished(), false);
        self.stub().exit.send_replace(Some(bytes.clone()));
        self.settle();
        expect_eq!("sync-woken", waiter.is_finished(), true);
        let Ok(Download::Cached(entry)) = self.rt.block_on(waiter).unwrap() else {
            return Err(Failure::assert(
                "sync-hit",
                "expected the producer's cache entry",
            ));
        };
        expect_eq!("sync-bytes", std::fs::read(entry.path).ok(), Some(&bytes));
        self.published = Some(bytes);
        Ok(())
    }

    fn finish(&mut self, i: usize, reason: Action) -> Result<(), Failure> {
        let outcome = match reason {
            Action::Succeed | Action::Oversize => {
                let mut bytes = (i as u32).to_le_bytes().to_vec();
                if matches!(reason, Action::Oversize) {
                    bytes.push(0); // Over the four-byte cache budget, still valid media.
                }
                if matches!(reason, Action::Succeed)
                    && self.config.cache.is_some()
                    && self.submitted[i].outcome.is_none()
                {
                    self.publish(bytes.clone())?;
                } else {
                    self.stub().exit.send_replace(Some(bytes.clone()));
                }
                Outcome::File(bytes)
            }
            Action::Fail => {
                self.stub().exit.send_replace(None);
                Outcome::Error("download_failed")
            }
            Action::Timeout => {
                self.rt.block_on(tokio::time::advance(
                    self.config.timeout + Duration::from_millis(1),
                ));
                Outcome::Error("timeout")
            }
            _ => unreachable!(),
        };
        // When cancellation and process exit are both ready, the job
        // worker explicitly gives cancellation priority.
        self.submitted[i].outcome.get_or_insert(outcome);
        Ok(())
    }

    fn run(&mut self, actions: &[Action]) -> Result<(), Failure> {
        self.delivery = None;
        let producer = self.pending().next();
        let first_new_id = self.submitted.len();
        let starts = self.stub().starts.load(Ordering::Relaxed);
        if actions.iter().any(|a| matches!(a, Action::ProbeSync)) {
            self.probe_sync()?;
        }
        if actions.iter().any(|a| matches!(a, Action::Clear)) {
            let removed = self
                .rt
                .block_on(self.config.cache.as_ref().unwrap().clear());
            expect_eq!("clear-publication", removed, (1, 4));
            self.published = None;
        }
        let mut cancellations = Vec::new();
        let mut exit = None;
        // Issue the entire batch before letting workers run.
        for &action in actions {
            match action {
                Action::ProbeSync | Action::Clear => {}
                Action::Submit => {
                    let queued = self.pending().filter(|&i| Some(i) != producer).count();
                    self.submit(queued + 1)?;
                }
                Action::Cancel(i) => cancellations.extend(self.cancel(i)?),
                Action::Progress => {
                    let job = &self.submitted[producer.unwrap()].job;
                    job.update_progress(download::progress::ProgressUpdate {
                        bytes: 1,
                        total: Some(4),
                        eta: Some(3),
                        percent: None,
                    });
                    if !job.cancel.is_cancelled() {
                        expect_eq!("partial-progress", job.json(0)["progress"], 25.0);
                    }
                }
                // A process can exit only once, even if a round offers two results.
                reason => {
                    exit.get_or_insert(reason);
                }
            }
        }

        if let (Some(i), Some(reason)) = (producer, exit) {
            self.finish(i, reason)?;
        }
        self.settle();
        if let Some(bytes) = &self.published {
            if producer.is_some() && self.pending().any(|i| i < first_new_id) {
                self.delivery = Some("shared-success");
            }
            for s in &mut self.submitted {
                if s.outcome.is_none() {
                    s.outcome = Some(Outcome::File(bytes.clone()));
                }
            }
        }
        let next = self.pending().next();
        let new_producer = next.is_some() && next != producer;
        expect_eq!(
            "producer-starts",
            self.stub().starts.load(Ordering::Relaxed),
            starts + usize::from(new_producer)
        );
        if let Some(i) = producer.filter(|_| self.config.cache.is_some()) {
            if new_producer && next.is_some_and(|j| j < first_new_id) {
                self.delivery = Some(match self.submitted[i].outcome {
                    Some(Outcome::Cancelled) => "retry-cancelled",
                    Some(Outcome::Error("timeout")) => "retry-timeout",
                    Some(Outcome::Error(_)) => "retry-failed",
                    Some(Outcome::File(_)) => "retry-oversize",
                    None => unreachable!(),
                });
            }
        }
        for cancel in cancellations {
            expect_eq!("worker-finished", cancel.is_finished(), true);
            let result = self
                .rt
                .block_on(cancel)
                .unwrap()
                .map_err(|e| Failure::assert("cancel", e.message))?;
            expect_eq!("cancelled", result["status"], "cancelled");
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Model {
    Jobs,
    SingleFlight,
}

impl Host for Model {
    type App = App;
    type Action = Action;
    type Reply = ();
    type Snap = Value;

    fn open(&self, _: &HostCtx) -> Result<App, Failure> {
        let dir = tempfile::tempdir().unwrap();
        // A spare permit in the cache model exposes duplicate producers.
        let cache = matches!(self, Model::SingleFlight);
        let mut config = Config::from_vars(|key| match key {
            "IXIAN_CACHE_DIR" => Some("off".into()),
            "MAX_CONCURRENT" => Some(if cache { "2" } else { "1" }.into()),
            "MAX_QUEUE" => Some("3".into()),
            _ => None,
        });
        if cache {
            config.cache = Some(Cache::open(dir.path().join("cache"), None, Some(4)).unwrap());
        }
        config.tmp = dir.path().to_owned();
        config.ytdlp_stub = Some(Downloader::new());
        Ok(App {
            rt: Builder::new_current_thread()
                .enable_time()
                .start_paused(true)
                .build()
                .unwrap(),
            jobs: Arc::new(Jobs::new(&config)),
            config: Arc::new(config),
            submitted: Vec::new(),
            scheduler: StdMutex::new(StepScheduler::new(Default::default())),
            published: None,
            delivery: None,
            _dir: dir,
        })
    }

    fn act(&self, app: &mut App, action: Action, _: &HostCtx) -> Result<(), Failure> {
        app.run(&[action])
    }

    fn round(
        &self,
        app: &mut App,
        mut actions: Vec<Action>,
        _: &HostCtx,
    ) -> Result<Vec<()>, Failure> {
        // Let tear choose which ready caller goes first. Workers cannot
        // run until the whole batch has reached its first wait.
        let mut ready: Vec<_> = actions
            .iter()
            .enumerate()
            .map(|(i, a)| Task::new(i.to_string()).labeled(format!("{a:?}")))
            .collect();
        let mut ordered = Vec::new();
        while !ready.is_empty() {
            let index = app.scheduler.get_mut().unwrap().pick(&ready);
            ready.remove(index);
            ordered.push(actions.remove(index));
        }
        app.run(&ordered)?;
        Ok(vec![(); ordered.len()])
    }

    fn scheduler<'a>(&'a self, app: &'a App) -> Option<&'a StdMutex<StepScheduler>> {
        Some(&app.scheduler)
    }

    fn observe(&self, app: &App, _: &HostCtx) -> Option<Value> {
        let jobs: Vec<_> = app
            .submitted
            .iter()
            .map(|s| {
                let mut snapshot = app.jobs.snapshot(s.job.id).unwrap();
                snapshot.as_object_mut().unwrap().remove("id");
                snapshot
            })
            .collect();
        Some(json!({
            "jobs": jobs,
            "starts": app.stub().starts.load(Ordering::Relaxed),
            "free": app.config.downloads.available_permits(),
            "cache": app.config.cache.as_ref().map(Cache::stats),
        }))
    }
}

impl Test for Model {
    type Action = Action;
    type State = ();

    fn info(&self) -> TestInfo {
        TestInfo {
            id: match self {
                Self::Jobs => "jobs",
                Self::SingleFlight => "single-flight",
            }
            .into(),
            max_steps: Some(12),
            concurrency: Some(3),
            hosts: vec!["ixian".into()],
            ..Default::default()
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("ixian", *self)
    }

    fn state(&self) {}

    fn choices(&self, w: &World<'_, ()>) -> Vec<Choice<Action>> {
        let app = w.app::<App>("ixian");
        let mut choices = vec![Choice::exact(Action::Submit).weight(5)];
        for i in app.pending() {
            choices.push(Choice::exact(Action::Cancel(i)));
        }
        if app.pending().next().is_some() {
            choices.extend(
                [
                    Action::Succeed,
                    Action::Fail,
                    Action::Timeout,
                    Action::Progress,
                    Action::ProbeSync,
                ]
                .map(Choice::exact),
            );
        }
        if matches!(self, Self::SingleFlight) {
            if app.published.is_some() {
                choices.push(Choice::exact(Action::Clear).weight(4));
            } else if app.pending().next().is_some() {
                choices.push(Choice::exact(Action::Oversize));
            }
        }
        if let Some(i) = app.submitted.iter().rposition(|s| s.outcome.is_some()) {
            choices.push(Choice::exact(Action::Cancel(i)));
        }
        choices
    }

    fn act(&self, w: &mut World<'_, ()>, action: Action) -> Result<(), Failure> {
        w.send("ixian", action);
        Ok(())
    }

    fn check(&self, w: &World<'_, ()>) -> Result<(), Failure> {
        let app = w.app::<App>("ixian");
        if let Some(tag) = app.delivery {
            w.collect(tag);
        }
        let mut pending = 0;
        for s in &app.submitted {
            let snap = app.jobs.snapshot(s.job.id).unwrap();
            let terminal = s.outcome.is_some();
            expect_eq!("completion-watch", *s.finished.borrow(), terminal);
            expect_eq!(
                "completion-signal",
                s.finished.has_changed().ok(),
                Some(terminal)
            );
            expect_eq!(
                "token",
                s.job.cancel.is_cancelled(),
                matches!(s.outcome, Some(Outcome::Cancelled))
            );
            let position = if terminal { 0 } else { pending };
            expect_eq!("queue-position", snap["position"], position);
            let status = match &s.outcome {
                None => {
                    pending += 1;
                    if pending == 1 {
                        "running"
                    } else {
                        "queued"
                    }
                }
                Some(Outcome::Cancelled) => "cancelled",
                Some(Outcome::Error(code)) => {
                    expect_eq!("failure-code", snap["error"]["code"], code);
                    "failed"
                }
                Some(Outcome::File(bytes)) => {
                    expect_eq!("progress", snap["progress"], 100.0);
                    expect_eq!("bytes", snap["bytes"], bytes.len());
                    expect_eq!("total", snap["total_bytes"], bytes.len());
                    "done"
                }
            };
            expect_eq!("job-status", snap["status"], status);
            expect_eq!(
                "error-only-on-failure",
                snap["error"].is_null(),
                status != "failed"
            );
            let file = app.jobs.ready_file(s.job.id);
            if let Some(Outcome::File(bytes)) = &s.outcome {
                let (media, _, _) = file.map_err(|e| Failure::assert("ready-file", e.message))?;
                expect_eq!(
                    "file-contents",
                    std::fs::read(&media.path).ok(),
                    Some(bytes)
                );
            } else {
                expect_eq!("no-file", file.err().map(|e| e.status.as_u16()), Some(409));
            }
        }
        if let Some(cache) = &app.config.cache {
            expect_eq!(
                "published",
                cache.stats().entries,
                usize::from(app.published.is_some())
            );
        }
        if pending >= 3 {
            w.collect("multiple-waiters");
        }
        let active = pending.min(1);
        expect_eq!("active", app.config.active.load(Ordering::Relaxed), active);
        expect_eq!("producer-count", app.stub().exit.receiver_count(), active);
        expect_eq!(
            "free-slots",
            app.config.downloads.available_permits(),
            app.config.max_concurrent - active
        );
        Ok(())
    }
}
