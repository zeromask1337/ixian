//! A caller owns its execution future. Waiting for another producer of the
//! same cache key consumes no download slot. The permit only covers media work.
mod info;
pub(crate) mod process;
pub(crate) mod progress;
#[cfg(test)]
pub(crate) mod stub;
mod transcode;

use crate::{
    cache::{cache_key, CacheEntry},
    config::Config,
    cookies::{resolve_cookies, write_cookie_jar, InstagramSession, COOKIE_HINT},
    error::{ytdlp_failure, ApiError},
    jobs::{Job, JobWorker},
    request::{Compatibility, DownloadRequest, Mode, Platform, SponsorBlock},
    scratch::Scratch,
};
use axum::http::StatusCode;
pub(crate) use info::info;
use progress::JOB_PROGRESS_TEMPLATE;
use std::{
    future::Future,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{fs, process::Command, sync::SemaphorePermit, time::timeout};
use transcode::ensure_quicktime;

pub(crate) const SOCKET_TIMEOUT_SECS: u64 = 10;
pub(crate) const RETRIES: u64 = 3;

fn extraction_error(output: &process::Output, platform: Platform, jar: Option<&str>) -> ApiError {
    let mut error = ytdlp_failure(
        &output.stderr,
        output.status_code,
        jar.is_some().then_some(COOKIE_HINT),
    );
    if platform == Platform::YouTube
        && matches!(
            error.status,
            StatusCode::FORBIDDEN | StatusCode::BAD_GATEWAY
        )
        && output.stderr.contains("[youtube] [jsc] Error solving")
    {
        // The JavaScript stack trace otherwise fills the entire Shortcuts alert.
        error.message = "YouTube player verification failed.".into();
        error.hint = Some(
            "Retry the download. If it keeps failing, update yt-dlp and yt-dlp-ejs on the server."
                .into(),
        );
    }
    if platform == Platform::Instagram && error.status == StatusCode::UNAUTHORIZED {
        // Inspect the exact jar used by this request, even if the store rotated.
        let session = InstagramSession::from_jar(jar.unwrap_or_default());
        // yt-dlp diagnostics may include private URLs and rejected cookie rows.
        error.message = "Instagram requires a login to access this post.".into();
        error.hint = Some(session.hint().into());
    }
    error
}

pub(crate) async fn ytdlp_version(config: &Config) -> Option<String> {
    let mut command = Command::new(&config.ytdlp);
    command.arg("--version");
    let output = timeout(
        Duration::from_secs(5),
        process::run(command, "yt-dlp", None),
    )
    .await
    .ok()?
    .ok()?;
    let version = output.stdout.trim();
    (output.success && !version.is_empty()).then(|| version.to_owned())
}

/// yt-dlp prints one filepath per downloaded item. A tweet that quotes another
/// tweet (or carries several videos) is a playlist: the linked tweet's own
/// media comes first, the referenced tweet's video after it. `item` is 1-based.
fn nth_filepath(stdout: &str, item: usize) -> Option<PathBuf> {
    stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .nth(item.saturating_sub(1))
        .map(PathBuf::from)
}

/// Counts in-flight downloads for `/healthz`.
struct ActiveGuard<'a>(&'a AtomicU64);

impl<'a> ActiveGuard<'a> {
    fn new(counter: &'a AtomicU64) -> Self {
        counter.fetch_add(1, Ordering::Relaxed);
        Self(counter)
    }
}

impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

// Hash the very same snapshot we'll hand to yt-dlp, even if the cookie store
// rotates while this download is waiting for its turn.
struct PreparedDownload {
    cookies: Option<String>,
    selector: String,
}

impl PreparedDownload {
    async fn resolve(config: &Config, request: &DownloadRequest) -> Result<Self, ApiError> {
        let cookies = resolve_cookies(config, request.platform, request.cookies.as_deref()).await?;
        let selector = request.format.clone().unwrap_or_else(|| {
            if request.mode.is_audio() {
                "ba/b".to_string()
            } else {
                request.quality.selector(request.container, &config.format)
            }
        });
        Ok(Self { cookies, selector })
    }

    fn key(&self, request: &DownloadRequest) -> String {
        cache_key(
            request.platform,
            &request.url,
            &self.selector,
            &request.cache_variant(),
            self.cookies.as_deref(),
        )
    }

    fn write_jar(&self, dir: &Path) -> Result<Option<&'static str>, ApiError> {
        if let Some(contents) = &self.cookies {
            write_cookie_jar(&dir.join("cookies.txt"), contents)
                .map_err(|error| ApiError::internal(format!("cannot write cookie jar: {error}")))?;
            Ok(Some(COOKIE_HINT))
        } else {
            Ok(None)
        }
    }
}

fn download_command(
    config: &Config,
    request: &DownloadRequest,
    prepared: &PreparedDownload,
    dir: &Path,
    progress: bool,
) -> Command {
    let mut cmd = Command::new(&config.ytdlp);
    cmd.arg("--no-playlist")
        // `--no-playlist` does not collapse tweets that reference other tweets
        // (yt-dlp returns them as a playlist), so pin the requested item explicitly.
        .arg("--playlist-items")
        .arg(request.item.to_string());
    if progress {
        // yt-dlp writes progress to stdout. Keep the final path separate.
        cmd.args(["--print-to-file", "after_move:filepath"])
            .arg(dir.join("path.txt"))
            .arg("--progress")
            .arg("--newline")
            .arg("--progress-template")
            .arg(JOB_PROGRESS_TEMPLATE);
    } else {
        cmd.args(["--no-progress", "--print", "after_move:filepath"]);
    }
    cmd.arg("--no-simulate")
        .arg("--socket-timeout")
        .arg(SOCKET_TIMEOUT_SECS.to_string())
        .arg("--retries")
        .arg(RETRIES.to_string())
        .arg("--max-filesize")
        .arg(config.max_filesize.to_string())
        .arg("-f")
        .arg(&prepared.selector)
        .arg("-o")
        .arg(dir.join("%(title)s [%(id)s].%(ext)s"));
    if let Mode::Audio(format) = request.mode {
        cmd.arg("-x")
            .arg("--audio-format")
            .arg(format.extension())
            .arg("--audio-quality")
            .arg("0");
    } else {
        cmd.arg("--merge-output-format")
            .arg(request.container.name());
    }
    if let Some(plugin_dir) = &config.plugin_dir {
        cmd.arg("--plugin-dirs").arg(plugin_dir);
    }
    if request.embed.subs {
        cmd.arg("--embed-subs");
    }
    if request.embed.thumbnail {
        cmd.arg("--embed-thumbnail");
    }
    if request.embed.metadata {
        cmd.arg("--embed-metadata");
    }
    match request.sponsorblock {
        SponsorBlock::Off => {}
        SponsorBlock::Remove => {
            cmd.args(["--sponsorblock-remove", "all"]);
        }
        SponsorBlock::Mark => {
            cmd.args(["--sponsorblock-mark", "all"]);
        }
    }
    if prepared.cookies.is_some() {
        cmd.arg("--cookies").arg(dir.join("cookies.txt"));
    }
    // `--` terminates option parsing so a leading dash can never become a flag.
    cmd.arg("--").arg(request.url.replace('\\', ""));
    cmd
}

pub(crate) struct Media {
    pub path: PathBuf,
    pub name: String,
    pub mime: String,
    pub size: u64,
    _scratch: Scratch,
}

pub(crate) enum Download {
    Cached(CacheEntry),
    Local(Media),
}

impl Download {
    // A job needs a file that remains available after eviction or cache clear.
    async fn into_job(self, root: &Path) -> Result<Media, ApiError> {
        let entry = match self {
            Self::Local(media) => return Ok(media),
            Self::Cached(entry) => entry,
        };
        let dir = scratch(root)?;
        let name = &entry.meta.name;
        if Path::new(name).file_name().and_then(|s| s.to_str()) != Some(name) {
            return Err(ApiError::internal("invalid cached filename"));
        }
        let target = dir.path.join(name);
        let meta = entry
            .keep(&target)
            .await
            .map_err(|e| ApiError::internal(format!("cannot keep job file: {e}")))?;
        Ok(Media {
            path: target,
            name: meta.name,
            mime: meta.content_type,
            size: meta.size,
            _scratch: dir,
        })
    }
}

fn scratch(root: &Path) -> Result<Scratch, ApiError> {
    Scratch::new(root).map_err(|e| ApiError::internal(format!("cannot create temp directory: {e}")))
}

fn try_slot(config: &Config) -> Result<SemaphorePermit<'_>, ApiError> {
    config.downloads.try_acquire().map_err(|_| {
        ApiError::too_many_requests(format!(
            "too many concurrent downloads (limit: {})",
            config.max_concurrent
        ))
    })
}

async fn with_deadline<T>(
    config: &Config,
    limit: Duration,
    work: impl Future<Output = Result<T, ApiError>>,
) -> Result<T, ApiError> {
    tokio::select! {
        biased;
        _ = config.shutdown.cancelled() => {
            Err(ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "server shutting down"))
        }
        result = timeout(limit, work) => result.map_err(|_| {
            let message = format!("download timed out after {}ms", limit.as_millis());
            ApiError::classified(StatusCode::GATEWAY_TIMEOUT, message).job_code("timeout")
        })?,
    }
}

// A synchronous caller has its own budget even while another request
// produces this key. Timing out the waiter leaves the producer untouched.
pub(crate) async fn synchronous(
    config: &Config,
    request: &DownloadRequest,
) -> Result<Download, ApiError> {
    with_deadline(
        config,
        request.timeout.unwrap_or(config.timeout),
        execute(config, request, None),
    )
    .await
}

pub(crate) async fn for_job(
    config: &Config,
    request: &DownloadRequest,
    worker: JobWorker<'_>,
) -> Result<Media, ApiError> {
    execute(config, request, Some(worker))
        .await?
        .into_job(&config.tmp)
        .await
}

async fn execute(
    config: &Config,
    request: &DownloadRequest,
    worker: Option<JobWorker<'_>>,
) -> Result<Download, ApiError> {
    let prepared = PreparedDownload::resolve(config, request).await?;
    let key = config
        .cache
        .as_ref()
        .map(|cache| (cache, prepared.key(request)));
    let _producer = if let Some((cache, key)) = &key {
        let guard = cache.key_lock(key).lock_owned().await;
        if let Some(entry) = cache.lookup(key).await {
            if let Some(worker) = worker {
                worker.started();
            }
            return Ok(Download::Cached(entry));
        }
        Some(guard)
    } else {
        None
    };

    let media = {
        let _slot = if let Some(worker) = worker {
            let permit = config
                .downloads
                .acquire()
                .await
                .map_err(|_| ApiError::internal("download queue closed"))?;
            worker.started();
            permit
        } else {
            try_slot(config)?
        };
        let _active = ActiveGuard::new(&config.active);
        let job = worker.map(|worker| Arc::clone(worker.job));
        let work = fetch(config, request, &prepared, job);
        if worker.is_some() {
            // Queueing time is separate from the job's execution budget.
            with_deadline(config, request.timeout.unwrap_or(config.timeout), work).await?
        } else {
            work.await?
        }
    };
    if let Some((cache, key)) = key {
        let entry = cache
            .insert(
                &key,
                &media.path,
                &media.name,
                &media.mime,
                media.size,
                request.platform,
            )
            .await;
        if worker.is_none() {
            if let Some(entry) = entry {
                return Ok(Download::Cached(entry));
            }
        }
    }
    Ok(Download::Local(media))
}

async fn fetch(
    config: &Config,
    request: &DownloadRequest,
    prepared: &PreparedDownload,
    job: Option<Arc<Job>>,
) -> Result<Media, ApiError> {
    let cleanup = scratch(&config.tmp)?;
    let dir = &cleanup.path;
    let hint = prepared.write_jar(dir)?;
    let progress = job.is_some();
    let cmd = download_command(config, request, prepared, dir, progress);
    let run = process::run(cmd, "yt-dlp", job);
    #[cfg(test)]
    let run = async {
        match &config.ytdlp_stub {
            Some(stub) => Ok(stub.run(dir, progress).await),
            None => run.await,
        }
    };
    let output = run.await?;
    if hint.is_some() {
        match fs::remove_file(dir.join("cookies.txt")).await {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(ApiError::internal(format!("cannot remove cookie jar: {e}"))),
        }
    }
    if !output.success {
        return Err(extraction_error(
            &output,
            request.platform,
            prepared.cookies.as_deref(),
        ));
    }
    let paths = if progress {
        fs::read_to_string(dir.join("path.txt"))
            .await
            .unwrap_or_default()
    } else {
        output.stdout
    };
    let media = nth_filepath(&paths, request.item)
        .or_else(|| nth_filepath(&paths, 1))
        .ok_or_else(|| {
            ApiError::bad_gateway(
                format!("yt-dlp did not produce item {}", request.item),
                hint,
            )
            .job_code("no_output")
        })?;
    let media = if request.compatibility() == Compatibility::Quicktime {
        let converted = ensure_quicktime(config, &media).await?;
        if converted != media && media.parent() == Some(dir.as_path()) {
            let _ = fs::remove_file(media).await;
        }
        converted
    } else {
        media
    };
    let metadata = fs::symlink_metadata(&media)
        .await
        .ok()
        .filter(|metadata| metadata.is_file())
        .ok_or_else(|| {
            ApiError::bad_gateway("yt-dlp did not produce an output file", hint)
                .job_code("no_output")
        })?;
    if metadata.len() > config.max_filesize {
        return Err(ApiError::bad_gateway(
            format!(
                "output file is {} bytes, over the {} byte limit",
                metadata.len(),
                config.max_filesize
            ),
            hint,
        ));
    }

    let name = media
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(request.mode.name())
        .to_string();
    let mime = match request.mode {
        Mode::Audio(format) => {
            // Don't label or cache a source video as audio if extraction was skipped.
            if !media
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case(format.extension()))
            {
                return Err(ApiError::bad_gateway(
                    format!(
                        "yt-dlp did not produce the requested .{} audio file",
                        format.extension()
                    ),
                    Some("Check that ffmpeg and ffprobe are available to yt-dlp."),
                )
                .job_code("no_output"));
            }
            format.mime().to_string()
        }
        Mode::Video => mime_guess::from_path(&media)
            .first_or_octet_stream()
            .to_string(),
    };

    Ok(Media {
        path: media,
        name,
        mime,
        size: metadata.len(),
        _scratch: cleanup,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_nth_output_filepath() {
        assert_eq!(
            nth_filepath("/tmp/a.mp4\n/tmp/b.mp4\n", 1),
            Some(PathBuf::from("/tmp/a.mp4"))
        );
        assert_eq!(
            nth_filepath("\n  /tmp/a.mp4  \n", 1),
            Some(PathBuf::from("/tmp/a.mp4"))
        );
        assert_eq!(
            nth_filepath("/tmp/a.mp4\n/tmp/b.mp4\n", 2),
            Some(PathBuf::from("/tmp/b.mp4"))
        );
        assert_eq!(nth_filepath("/tmp/a.mp4\n", 2), None);
        assert_eq!(nth_filepath(" \n\n", 1), None);
    }

    #[test]
    fn maps_output_extensions_to_mime_types() {
        assert_eq!(
            mime_guess::from_path("/tmp/a.mp4")
                .first_or_octet_stream()
                .as_ref(),
            "video/mp4"
        );
        assert_eq!(
            mime_guess::from_path("/tmp/a.webm")
                .first_or_octet_stream()
                .as_ref(),
            "video/webm"
        );
    }
}
