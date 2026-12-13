mod admin;
mod health;
mod jobs;
mod media;

use crate::{config::Config, error::ApiError, jobs::Jobs, request::Platform};
use admin::{cache_clear, cache_stats, delete_cookie, list_cookies, put_cookie};
use axum::{
    body::Body,
    extract::DefaultBodyLimit,
    http::{header, Request, StatusCode},
    middleware::{self, Next},
    response::Response,
    routing::{delete, get, post, put},
    Json, Router,
};
use health::healthz;
use jobs::{job_delete, job_file, job_get, jobs_post};
use media::{download_get, download_post, info_get, info_post};
use serde_json::{json, Value};
use std::sync::Arc;
use tower_http::{
    request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer},
    trace::{DefaultOnResponse, TraceLayer},
};
use tracing::{info_span, Level};

const REQUEST_ID_HEADER: &str = "x-request-id";
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

async fn root() -> Json<Value> {
    Json(json!({
        "message": "Hello!",
        "platforms": Platform::ALL.map(Platform::name),
    }))
}

#[derive(Clone)]
struct AppState {
    config: Arc<Config>,
    jobs: Arc<Jobs>,
}

async fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "not found")
}

async fn method_not_allowed() -> ApiError {
    ApiError::new(StatusCode::METHOD_NOT_ALLOWED, "method not allowed")
}

/// Apple Shortcuts' "Get Contents of URL" drops the body of a non-2xx response,
/// so a failed download surfaces as an unrelated "server not responding" error
/// instead of the yt-dlp message. Shortcut clients (`Shortcuts/...`,
/// `BackgroundShortcutRunner/...`), requests carrying a Cloudflare Access
/// service token, and `?soft=1` get the same JSON error body with status 200.
async fn soft_errors(request: axum::extract::Request, next: Next) -> Response {
    let user_agent = request
        .headers()
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    // The shortcut runs as `Shortcuts/...` on iOS and `BackgroundShortcutRunner/...`
    // on macOS, so match the common "shortcut" part.
    let soft = user_agent.to_ascii_lowercase().contains("shortcut")
        || request.headers().contains_key("cf-access-client-id")
        || request
            .uri()
            .query()
            .is_some_and(|query| query.split('&').any(|pair| pair == "soft=1"));
    let response = next.run(request).await;
    if soft
        && (response.status().is_client_error() || response.status().is_server_error())
        && response
            .headers()
            .get(header::CONTENT_TYPE)
            .is_some_and(|t| t == "application/json")
    {
        let (mut parts, body) = response.into_parts();
        parts.status = StatusCode::OK;
        return Response::from_parts(parts, body);
    }
    response
}

pub(crate) fn app_with_jobs(config: Arc<Config>, jobs: Arc<Jobs>) -> Router {
    Router::new()
        .route("/", get(root))
        .route("/healthz", get(healthz))
        .route("/download", get(download_get).post(download_post))
        .route("/jobs", post(jobs_post))
        .route("/jobs/{id}", get(job_get).delete(job_delete))
        .route("/jobs/{id}/file", get(job_file))
        .route("/info", get(info_get).post(info_post))
        .route("/cache/stats", get(cache_stats))
        .route("/cache", delete(cache_clear))
        .route("/cookies", get(list_cookies))
        .route("/cookies/{platform}", put(put_cookie).delete(delete_cookie))
        .method_not_allowed_fallback(method_not_allowed)
        .fallback(not_found)
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(PropagateRequestIdLayer::x_request_id())
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(|request: &Request<Body>| {
                    let request_id = request
                        .headers()
                        .get(REQUEST_ID_HEADER)
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or("-");
                    info_span!(
                        "http",
                        method = %request.method(),
                        path = %request.uri().path(),
                        request_id = %request_id
                    )
                })
                .on_response(DefaultOnResponse::new().level(Level::INFO)),
        )
        .layer(SetRequestIdLayer::x_request_id(MakeRequestUuid))
        .layer(middleware::from_fn(soft_errors))
        .with_state(AppState { config, jobs })
}

#[cfg(test)]
pub(crate) fn app(config: Arc<Config>) -> Router {
    let jobs = Arc::new(Jobs::new(&config));
    jobs.clone().spawn_cleanup();
    app_with_jobs(config, jobs)
}
