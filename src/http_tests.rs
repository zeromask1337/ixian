use crate::{
    api::{app, app_with_jobs},
    cache::Cache,
    config::{
        Config, DEFAULT_FORMAT, DEFAULT_JOB_TTL_MS, DEFAULT_MAX_QUEUE, MAX_CONCURRENT,
        MAX_FILESIZE, MAX_TIMEOUT_MS,
    },
    cookies::{COOKIE_HINT, MAX_COOKIE_BYTES},
    download::{process::MAX_STDERR_BYTES, ytdlp_version, RETRIES, SOCKET_TIMEOUT_SECS},
    jobs::Jobs,
    request::Platform,
};
use axum::{
    body::Body,
    http::{header, HeaderMap, HeaderValue, Method, Request, StatusCode},
    Router,
};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::{
    fs as stdfs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tempfile::TempDir;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use uuid::Uuid;

mod cache;
mod cookies;
mod errors;
mod jobs;
mod media;
mod metadata;

struct Harness {
    tmp: TempDir,
    logs: TempDir,
    script: PathBuf,
}

impl Harness {
    fn new(extra: &str) -> Self {
        let tmp = TempDir::new().unwrap();
        let logs = TempDir::new().unwrap();
        let script = logs.path().join("yt-dlp-stub.sh");
        let log_dir = logs.path().display();
        stdfs::write(
                &script,
                format!(
                    r#"#!/bin/sh
set -eu
if [ "$1" = "--version" ]; then
  printf 'v2026.10.26\n'
  exit 0
fi
LOG="{log_dir}"
printf '%s\n' "$@" > "$LOG/args.txt"
out=""
jar=""
ext="mp4"
print_file=""
while [ $# -gt 0 ]; do
  case "$1" in
    -o) out="$2"; shift 2 ;;
    --cookies) jar="$2"; shift 2 ;;
    --merge-output-format) ext="$2"; shift 2 ;;
    --audio-format) ext="$2"; shift 2 ;;
    --print-to-file) print_file="$3"; shift 3 ;;
    --) [ "$#" -eq 2 ] || exit 42; break ;;
    *) shift ;;
  esac
done
printf 'run\n' >> "$LOG/runs.txt"
if [ -n "$jar" ]; then cp -p "$jar" "$LOG/jar.txt"; fi
{extra}
prefix="${{out%%\%*}}"
dir="${{prefix%/}}"
mode=$(stat -c %a "$dir" 2>/dev/null || stat -f %Lp "$dir")
printf '%s\n' "$mode" > "$LOG/dirmode.txt"
printf 'partial' > "${{prefix}}partial.part"
if [ -f "$LOG/items" ]; then
  n=$(cat "$LOG/items")
  i=1
  while [ "$i" -le "$n" ]; do
    printf 'item %s' "$i" > "${{prefix}}item${{i}}.${{ext}}"
    if [ -n "$print_file" ]; then printf '%s\n' "${{prefix}}item${{i}}.${{ext}}" >> "$print_file"; fi
    printf '%s\n' "${{prefix}}item${{i}}.${{ext}}"
    i=$((i+1))
  done
  exit 0
fi
printf 'fake video data' > "${{prefix}}fake.${{ext}}"
if [ -n "$print_file" ]; then printf '%s\n' "${{prefix}}fake.${{ext}}" > "$print_file"; fi
printf '%s\n' "${{prefix}}fake.${{ext}}"
"#
                ),
            )
            .unwrap();
        stdfs::set_permissions(&script, stdfs::Permissions::from_mode(0o755)).unwrap();
        Self { tmp, logs, script }
    }

    fn config(&self, timeout: Duration) -> Arc<Config> {
        self.config_full(
            timeout,
            timeout,
            None,
            None,
            None,
            None,
            MAX_CONCURRENT,
            MAX_FILESIZE,
        )
    }

    fn config_with_info_timeout(&self, timeout: Duration, info_timeout: Duration) -> Arc<Config> {
        self.config_full(
            timeout,
            info_timeout,
            None,
            None,
            None,
            None,
            MAX_CONCURRENT,
            MAX_FILESIZE,
        )
    }

    fn config_with_plugin_dir(
        &self,
        timeout: Duration,
        plugin_dir: Option<PathBuf>,
    ) -> Arc<Config> {
        self.config_full(
            timeout,
            timeout,
            plugin_dir,
            None,
            None,
            None,
            MAX_CONCURRENT,
            MAX_FILESIZE,
        )
    }

    fn config_with_cookie_store(
        &self,
        timeout: Duration,
        cookie_dir: PathBuf,
        token: Option<&str>,
    ) -> Arc<Config> {
        self.config_full(
            timeout,
            timeout,
            None,
            Some(cookie_dir),
            None,
            token.map(str::to_string),
            MAX_CONCURRENT,
            MAX_FILESIZE,
        )
    }

    fn config_with_limits(
        &self,
        plugin_dir: Option<PathBuf>,
        timeout: Duration,
        concurrency: usize,
        max_filesize: u64,
    ) -> Arc<Config> {
        self.config_full(
            timeout,
            timeout,
            plugin_dir,
            None,
            None,
            None,
            concurrency,
            max_filesize,
        )
    }

    fn config_with_cache(&self, cache: Cache) -> Arc<Config> {
        self.config_full(
            Duration::from_secs(30),
            Duration::from_secs(30),
            None,
            None,
            Some(cache),
            None,
            MAX_CONCURRENT,
            MAX_FILESIZE,
        )
    }

    fn config_with(
        &self,
        timeout: Duration,
        plugin_dir: Option<PathBuf>,
        cache: Option<Cache>,
        token: Option<String>,
    ) -> Arc<Config> {
        self.config_full(
            timeout,
            timeout,
            plugin_dir,
            None,
            cache,
            token,
            MAX_CONCURRENT,
            MAX_FILESIZE,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn config_full(
        &self,
        timeout: Duration,
        info_timeout: Duration,
        plugin_dir: Option<PathBuf>,
        cookie_dir: Option<PathBuf>,
        cache: Option<Cache>,
        token: Option<String>,
        concurrency: usize,
        max_filesize: u64,
    ) -> Arc<Config> {
        self.config_full_jobs(
            timeout,
            info_timeout,
            plugin_dir,
            cookie_dir,
            cache,
            token,
            concurrency,
            max_filesize,
            DEFAULT_MAX_QUEUE,
            Duration::from_millis(DEFAULT_JOB_TTL_MS),
        )
    }

    fn config_with_job_limits(
        &self,
        timeout: Duration,
        plugin_dir: Option<PathBuf>,
        concurrency: usize,
        max_queue: usize,
        job_ttl: Duration,
    ) -> Arc<Config> {
        self.config_full_jobs(
            timeout,
            timeout,
            plugin_dir,
            None,
            None,
            None,
            concurrency,
            MAX_FILESIZE,
            max_queue,
            job_ttl,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn config_full_jobs(
        &self,
        timeout: Duration,
        info_timeout: Duration,
        plugin_dir: Option<PathBuf>,
        cookie_dir: Option<PathBuf>,
        cache: Option<Cache>,
        token: Option<String>,
        concurrency: usize,
        max_filesize: u64,
        max_queue: usize,
        job_ttl: Duration,
    ) -> Arc<Config> {
        Arc::new(Config {
            host: "127.0.0.1".into(),
            port: 0,
            ytdlp: self.script.to_string_lossy().into_owned(),
            ytdlp_stub: None,
            ytdlp_version: None,
            plugin_dir,
            format: DEFAULT_FORMAT.into(),
            timeout,
            info_timeout,
            tmp: self.tmp.path().to_path_buf(),
            cache,
            cookie_dir,
            token,
            downloads: Semaphore::new(concurrency),
            max_concurrent: concurrency,
            max_filesize,
            max_queue,
            job_ttl,
            ffmpeg: "ffmpeg".into(),
            ffprobe: "ffprobe".into(),
            shutdown_grace: Duration::from_secs(1),
            started: Instant::now(),
            shutdown: CancellationToken::new(),
            active: AtomicU64::new(0),
        })
    }

    fn runs(&self) -> usize {
        stdfs::read_to_string(self.logs.path().join("runs.txt"))
            .map(|runs| runs.lines().count())
            .unwrap_or(0)
    }
}

fn query(params: &[(&str, &str)]) -> String {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (name, value) in params {
        serializer.append_pair(name, value);
    }
    format!("/download?{}", serializer.finish())
}

fn arg_value(args: &str, flag: &str) -> String {
    let lines: Vec<&str> = args.lines().collect();
    let index = lines
        .iter()
        .position(|arg| *arg == flag)
        .unwrap_or_else(|| panic!("missing {flag} in {args}"));
    lines[index + 1].to_string()
}

fn process_alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .arg("-0")
        .arg(pid.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

async fn assert_process_dies(pid: u32) {
    for _ in 0..100 {
        if !process_alive(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("process {pid} survived");
}

async fn wait_for_file(path: &Path) {
    for _ in 0..100 {
        if path.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{} was not created", path.display());
}

async fn request(
    app: Router,
    method: Method,
    uri: &str,
    body: Option<String>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    request_with_headers(app, method, uri, body, HeaderMap::new()).await
}

async fn request_with_headers(
    app: Router,
    method: Method,
    uri: &str,
    body: Option<String>,
    headers: HeaderMap,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(uri);
    if body.is_some() {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
    }
    for (name, value) in &headers {
        builder = builder.header(name, value);
    }
    let request = builder.body(Body::from(body.unwrap_or_default())).unwrap();
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = response
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    (status, headers, body)
}

async fn job(app: &Router, id: &str) -> Value {
    let (status, _, body) = request(app.clone(), Method::GET, &format!("/jobs/{id}"), None).await;
    assert_eq!(status, StatusCode::OK);
    serde_json::from_slice(&body).unwrap()
}

async fn wait_for_job(app: &Router, id: &str, predicate: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let value = job(app, id).await;
        if predicate(&value) {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "job {id} did not reach expected state: {value}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn header_map(pairs: &[(&str, &str)]) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (name, value) in pairs {
        headers.insert(
            axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
            HeaderValue::from_str(value).unwrap(),
        );
    }
    headers
}

fn disk_cache(dir: &TempDir, ttl: Option<Duration>, max_bytes: Option<u64>) -> Cache {
    Cache::open(dir.path().to_path_buf(), ttl, max_bytes).unwrap()
}

async fn submit(app: &Router, payload: &str) -> String {
    let (status, _, body) = request(app.clone(), Method::POST, "/jobs", Some(payload.into())).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    serde_json::from_slice::<Value>(&body).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned()
}
