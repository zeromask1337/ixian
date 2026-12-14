use super::AppState;
use crate::{
    config::Config,
    cookies::{
        cookie_path, resolve_cookies, stored_cookie_contents, strip_prefix_ignore_case,
        write_cookie_file, InstagramSession,
    },
    error::{ApiError, ApiResult},
    request::{parse_platform, Platform},
};
use axum::{
    extract::{Path as UrlPath, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};
use std::{
    io,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::fs;

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right)
        .fold(0u8, |acc, (a, b)| acc | (a ^ b))
        == 0
}

fn authorize(config: &Config, headers: &HeaderMap) -> Result<(), ApiError> {
    let Some(token) = config.token.as_deref() else {
        return Ok(());
    };
    let provided = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| strip_prefix_ignore_case(value.trim(), "bearer "))
        .map(str::trim)
        .or_else(|| {
            headers
                .get("x-ixian-token")
                .and_then(|value| value.to_str().ok())
                .map(str::trim)
        });
    let authorized =
        provided.is_some_and(|provided| constant_time_eq(provided.as_bytes(), token.as_bytes()));
    if authorized {
        Ok(())
    } else {
        Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "missing or invalid bearer token (IXIAN_TOKEN)",
        ))
    }
}

fn system_time_secs(time: SystemTime) -> Option<u64> {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_secs())
}

pub(super) async fn cache_stats(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let config = &state.config;
    authorize(config, &headers)?;
    match &config.cache {
        Some(cache) => Ok(Json(cache.stats()).into_response()),
        None => Ok(Json(json!({ "enabled": false })).into_response()),
    }
}

pub(super) async fn cache_clear(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let config = &state.config;
    authorize(config, &headers)?;
    match &config.cache {
        Some(cache) => {
            let (cleared, bytes) = cache.clear().await;
            Ok(Json(json!({
                "enabled": true,
                "cleared": cleared,
                "bytes": bytes,
            }))
            .into_response())
        }
        None => Ok(Json(json!({ "enabled": false, "cleared": 0 })).into_response()),
    }
}

fn cookie_store_dir(config: &Config) -> Result<&Path, ApiError> {
    config
        .cookie_dir
        .as_deref()
        .ok_or_else(|| ApiError::bad_request("cookie store disabled; set IXIAN_COOKIE_DIR"))
}

pub(super) async fn list_cookies(State(state): State<AppState>) -> Json<Value> {
    let config = &state.config;
    let mut cookies = Vec::with_capacity(Platform::ALL.len());
    for platform in Platform::ALL {
        let metadata = match &config.cookie_dir {
            Some(dir) => fs::metadata(cookie_path(dir, platform))
                .await
                .ok()
                .filter(|metadata| metadata.is_file()),
            None => None,
        };
        let mut entry = json!({
            "platform": platform.name(),
            "present": metadata.is_some(),
        });
        let mtime = metadata
            .as_ref()
            .and_then(|metadata| metadata.modified().ok())
            .and_then(system_time_secs);
        if let Some(mtime) = mtime {
            entry["mtime"] = json!(mtime);
        }
        if platform == Platform::Instagram && metadata.is_some() {
            entry["session_cookie"] = match resolve_cookies(config, platform, None).await {
                Ok(jar) => json!(InstagramSession::from_jar(
                    jar.as_deref().unwrap_or_default()
                )),
                Err(_) => json!("unreadable"),
            };
        }
        cookies.push(entry);
    }

    Json(json!({
        "enabled": config.cookie_dir.is_some(),
        "cookies": cookies,
    }))
}

pub(super) async fn put_cookie(
    State(state): State<AppState>,
    UrlPath(platform): UrlPath<String>,
    headers: HeaderMap,
    body: String,
) -> ApiResult {
    let config = &state.config;
    authorize(config, &headers)?;
    let platform = parse_platform(&platform)?;
    let dir = cookie_store_dir(config)?;
    let contents = stored_cookie_contents(&body, platform)?;
    let path = cookie_path(dir, platform);
    write_cookie_file(&path, &contents)
        .await
        .map_err(|error| ApiError::internal(format!("cannot store cookies: {error}")))?;
    let mtime = fs::metadata(&path)
        .await
        .ok()
        .and_then(|metadata| metadata.modified().ok())
        .and_then(system_time_secs);

    Ok(Json(json!({
        "platform": platform.name(),
        "stored": true,
        "mtime": mtime,
    }))
    .into_response())
}

pub(super) async fn delete_cookie(
    State(state): State<AppState>,
    UrlPath(platform): UrlPath<String>,
    headers: HeaderMap,
) -> ApiResult {
    let config = &state.config;
    authorize(config, &headers)?;
    let platform = parse_platform(&platform)?;
    let dir = cookie_store_dir(config)?;
    let deleted = match fs::remove_file(cookie_path(dir, platform)).await {
        Ok(()) => true,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => {
            return Err(ApiError::internal(format!(
                "cannot delete stored cookies: {error}"
            )));
        }
    };

    Ok(Json(json!({
        "platform": platform.name(),
        "deleted": deleted,
    }))
    .into_response())
}
