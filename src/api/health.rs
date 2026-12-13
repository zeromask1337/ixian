use super::AppState;
use axum::{extract::State, Json};
use serde_json::{json, Value};
use std::{path::Path, sync::atomic::Ordering};

pub(super) async fn healthz(State(state): State<AppState>) -> Json<Value> {
    let config = &state.config;
    let cache_bytes = config.cache.as_ref().map(|cache| cache.stats().bytes);
    Json(json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
        "ytdlp_version": config.ytdlp_version,
        "active_jobs": config.active.load(Ordering::Relaxed),
        "cache_bytes": cache_bytes,
        "disk_free_bytes": disk_free_bytes(&config.tmp),
        "uptime_seconds": config.started.elapsed().as_secs(),
    }))
}

#[cfg(unix)]
fn disk_free_bytes(path: &Path) -> Option<u64> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) } != 0 {
        return None;
    }
    let stats = unsafe { stats.assume_init() };
    // statvfs field widths differ between macOS and Linux.
    #[allow(clippy::unnecessary_cast)]
    let total = (stats.f_bavail as u64).saturating_mul(stats.f_frsize as u64);
    Some(total)
}

#[cfg(not(unix))]
fn disk_free_bytes(_path: &Path) -> Option<u64> {
    None
}
