use crate::cache::Cache;
use std::{
    env,
    path::{Path, PathBuf},
    sync::atomic::AtomicU64,
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use tracing::warn;

pub(crate) const DEFAULT_FORMAT: &str = "bv*[vcodec^=avc1]+ba[acodec^=mp4a]/b[ext=mp4]/bv*+ba/b";
const DEFAULT_INFO_TIMEOUT_MS: u64 = 15_000;
const DEFAULT_CACHE_MAX_BYTES: u64 = 10 * 1024 * 1024 * 1024;
const DEFAULT_CACHE_TTL_SECS: u64 = 7 * 24 * 60 * 60;
pub(crate) const MAX_CONCURRENT: usize = 4;
pub(crate) const DEFAULT_MAX_QUEUE: usize = 32;
pub(crate) const DEFAULT_JOB_TTL_MS: u64 = 3_600_000;
pub(crate) const MAX_TIMEOUT_MS: u64 = 10 * 60 * 1000;
pub(crate) const MAX_FILESIZE: u64 = 2 * 1024 * 1024 * 1024;

pub(crate) struct Config {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) ytdlp: String,
    pub(crate) ytdlp_version: Option<String>,
    pub(crate) plugin_dir: Option<PathBuf>,
    pub(crate) format: String,
    pub(crate) timeout: Duration,
    pub(crate) info_timeout: Duration,
    pub(crate) tmp: PathBuf,
    pub(crate) cache: Option<Cache>,
    pub(crate) cookie_dir: Option<PathBuf>,
    pub(crate) token: Option<String>,
    pub(crate) downloads: Semaphore,
    pub(crate) max_concurrent: usize,
    pub(crate) max_filesize: u64,
    pub(crate) max_queue: usize,
    pub(crate) job_ttl: Duration,
    pub(crate) ffmpeg: String,
    pub(crate) ffprobe: String,
    pub(crate) shutdown_grace: Duration,
    pub(crate) started: Instant,
    pub(crate) shutdown: CancellationToken,
    pub(crate) active: AtomicU64,
}

impl Config {
    pub(crate) fn from_env() -> Self {
        let port = env::var("PORT")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(3000);
        let host = non_empty(env::var("HOST").ok()).unwrap_or_else(|| "127.0.0.1".into());
        let ytdlp = non_empty(env::var("YTDLP_PATH").ok()).unwrap_or_else(|| "yt-dlp".into());
        let plugin_dir = non_empty(env::var("YTDLP_PLUGIN_DIR").ok())
            .map(PathBuf::from)
            .or_else(|| Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("yt-dlp-plugins")))
            .filter(|dir| dir.is_dir());
        let format =
            non_empty(env::var("YTDLP_FORMAT").ok()).unwrap_or_else(|| DEFAULT_FORMAT.to_string());
        let timeout_ms = env::var("YTDLP_TIMEOUT_MS")
            .ok()
            .and_then(|v| parse_ms(&v))
            .unwrap_or_else(|| Duration::from_millis(MAX_TIMEOUT_MS))
            .min(Duration::from_millis(MAX_TIMEOUT_MS));
        let info_timeout = env::var("YTDLP_INFO_TIMEOUT_MS")
            .ok()
            .and_then(|v| parse_ms(&v))
            .unwrap_or_else(|| Duration::from_millis(DEFAULT_INFO_TIMEOUT_MS))
            .min(Duration::from_millis(MAX_TIMEOUT_MS));
        let max_concurrent = env::var("MAX_CONCURRENT")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .filter(|value| *value > 0)
            .unwrap_or(MAX_CONCURRENT);
        let max_queue = env::var("MAX_QUEUE")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .filter(|value| *value > 0)
            .unwrap_or(DEFAULT_MAX_QUEUE);
        let job_ttl = env::var("JOB_TTL_MS")
            .ok()
            .and_then(|value| parse_ms(&value))
            .unwrap_or_else(|| Duration::from_millis(DEFAULT_JOB_TTL_MS));
        let tmp = non_empty(env::var("TMPDIR").ok())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        let cache_dir_env = env::var("IXIAN_CACHE_DIR").ok();
        let cache_enabled = cache_dir_env
            .as_deref()
            .map(|value| {
                !matches!(
                    value.trim().to_ascii_lowercase().as_str(),
                    "off" | "0" | "none" | "false"
                )
            })
            .unwrap_or(true);
        let cache = if cache_enabled {
            let dir = non_empty(cache_dir_env)
                .map(PathBuf::from)
                .unwrap_or_else(|| tmp.join("ixian-cache"));
            let ttl_secs = env::var("CACHE_TTL")
                .ok()
                .and_then(|v| v.trim().parse::<u64>().ok())
                .unwrap_or(DEFAULT_CACHE_TTL_SECS);
            let ttl = (ttl_secs > 0).then(|| Duration::from_secs(ttl_secs));
            let max_bytes = env::var("CACHE_MAX_BYTES")
                .ok()
                .and_then(|v| v.trim().parse::<u64>().ok())
                .unwrap_or(DEFAULT_CACHE_MAX_BYTES);
            let max_bytes = (max_bytes > 0).then_some(max_bytes);
            match Cache::open(dir, ttl, max_bytes) {
                Ok(cache) => Some(cache),
                Err(error) => {
                    warn!(%error, "cannot open disk cache, continuing without caching");
                    None
                }
            }
        } else {
            None
        };
        let cookie_dir = non_empty(env::var("IXIAN_COOKIE_DIR").ok()).map(PathBuf::from);
        let token = env::var("IXIAN_TOKEN")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        let ffmpeg = non_empty(env::var("FFMPEG_PATH").ok()).unwrap_or_else(|| "ffmpeg".into());
        let ffprobe = non_empty(env::var("FFPROBE_PATH").ok()).unwrap_or_else(|| "ffprobe".into());
        let shutdown_grace = env::var("IXIAN_SHUTDOWN_GRACE_MS")
            .ok()
            .and_then(|v| parse_ms(&v))
            .unwrap_or_else(|| Duration::from_secs(15));

        Self {
            host,
            port,
            ytdlp,
            ytdlp_version: None,
            plugin_dir,
            format,
            timeout: timeout_ms,
            info_timeout,
            tmp: tmp.join("ixian-work"),
            cache,
            cookie_dir,
            token,
            downloads: Semaphore::new(max_concurrent),
            max_concurrent,
            max_filesize: MAX_FILESIZE,
            max_queue,
            job_ttl,
            ffmpeg,
            ffprobe,
            shutdown_grace,
            started: Instant::now(),
            shutdown: CancellationToken::new(),
            active: AtomicU64::new(0),
        }
    }
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|v| !v.is_empty())
}

pub(crate) fn parse_ms(value: &str) -> Option<Duration> {
    let ms = value.trim().parse::<f64>().ok()?;
    (ms.is_finite() && ms > 0.0).then(|| Duration::from_millis(ms.min(u64::MAX as f64) as u64))
}
