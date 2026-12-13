use super::AppState;
use crate::{
    config::Config,
    download::{self, Download},
    error::{ApiError, ApiResult},
    request::{
        download_request_from_json, download_request_from_query, info_request_from_json,
        info_request_from_query, DownloadRequest,
    },
};
use axum::{
    body::Body,
    extract::State,
    http::{header, HeaderMap, HeaderValue, Method, Request, StatusCode, Uri},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::Value;
use std::path::Path;
use tower::ServiceExt;
use tower_http::services::ServeFile;
use tracing::warn;

const FILENAME_ENCODE: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

async fn download(
    config: &Config,
    request: DownloadRequest,
    method: Method,
    headers: HeaderMap,
) -> ApiResult {
    let output = download::synchronous(config, &request)
        .await
        .inspect_err(|error| {
            warn!(
                platform = request.platform.name(),
                status = error.status.as_u16(),
                "download failed"
            );
        })?;
    // ServeFile opens the file before returning the body. The open handle
    // survives unlinking of scratch files and eviction of cache entries.
    let (path, name, mime) = match &output {
        Download::Cached(entry) => (&entry.path, &entry.meta.name, &entry.meta.content_type),
        Download::Local(media) => (&media.path, &media.name, &media.mime),
    };
    Ok(serve_file(
        path,
        name,
        mime,
        request.platform.name(),
        request.inline,
        method,
        headers,
    )
    .await)
}

/// Serves a finished file with `Range`/`HEAD`/conditional support. Used for
/// both disk-cache hits and finished async jobs.
pub(super) async fn serve_file(
    path: &Path,
    name: &str,
    mime: &str,
    platform: &str,
    inline: bool,
    method: Method,
    headers: HeaderMap,
) -> Response {
    let method = if method == Method::GET || method == Method::HEAD {
        method
    } else {
        Method::GET
    };
    let mut builder = Request::builder().method(method).uri("/");
    for name in [
        header::RANGE.as_str(),
        header::IF_NONE_MATCH.as_str(),
        header::IF_MODIFIED_SINCE.as_str(),
        header::IF_MATCH.as_str(),
        header::IF_UNMODIFIED_SINCE.as_str(),
    ] {
        if let Some(value) = headers.get(name) {
            builder = builder.header(name, value);
        }
    }
    let request = match builder.body(Body::empty()) {
        Ok(request) => request,
        Err(error) => return ApiError::internal(error.to_string()).into_response(),
    };
    let mut response = match ServeFile::new(path).oneshot(request).await {
        Ok(response) => response.map(Body::new),
        Err(never) => match never {},
    };
    add_media_headers(response.headers_mut(), name, platform, inline);
    if response.status() != StatusCode::NOT_MODIFIED {
        if let Ok(value) = HeaderValue::from_str(mime) {
            response.headers_mut().insert(header::CONTENT_TYPE, value);
        }
    }
    response
}

fn add_media_headers(headers: &mut HeaderMap, name: &str, platform: &str, inline: bool) {
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("private"));
    let kind = if inline { "inline" } else { "attachment" };
    let disposition = format!(
        "{kind}; filename*=UTF-8''{}",
        percent_encoding::utf8_percent_encode(name, FILENAME_ENCODE)
    );
    if let Ok(value) = HeaderValue::from_str(&disposition) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    if let Ok(value) = HeaderValue::from_str(platform) {
        headers.insert("x-ixian-platform", value);
    }
}

pub(super) async fn download_get(
    State(state): State<AppState>,
    method: Method,
    headers: HeaderMap,
    uri: Uri,
) -> ApiResult {
    let request = download_request_from_query(&uri)?;
    download(&state.config, request, method, headers).await
}

pub(super) async fn download_post(
    State(state): State<AppState>,
    method: Method,
    headers: HeaderMap,
    body: String,
) -> ApiResult {
    let request = download_request_from_json(&body)?;
    download(&state.config, request, method, headers).await
}

pub(super) async fn info_get(
    State(state): State<AppState>,
    uri: Uri,
) -> Result<Json<Value>, ApiError> {
    download::info(&state.config, info_request_from_query(&uri)?).await
}

pub(super) async fn info_post(
    State(state): State<AppState>,
    body: String,
) -> Result<Json<Value>, ApiError> {
    download::info(&state.config, info_request_from_json(&body)?).await
}
