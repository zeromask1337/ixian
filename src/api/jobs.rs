use super::{media::serve_file, AppState};
use crate::{
    error::{ApiError, ApiResult},
    jobs::job_not_found,
    request::download_request_from_json,
};
use axum::{
    extract::{Path as UrlPath, State},
    http::{HeaderMap, Method, StatusCode},
    response::IntoResponse,
    Json,
};
use std::sync::Arc;
use uuid::Uuid;

fn parse_job_id(raw: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw).map_err(|_| ApiError::bad_request("invalid job id"))
}

pub(super) async fn jobs_post(State(state): State<AppState>, body: String) -> ApiResult {
    let request = download_request_from_json(&body)?;
    let response = state.jobs.submit(Arc::clone(&state.config), request)?;
    Ok((StatusCode::ACCEPTED, Json(response)).into_response())
}

pub(super) async fn job_get(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
) -> ApiResult {
    let id = parse_job_id(&id)?;
    let snapshot = state.jobs.snapshot(id).ok_or_else(job_not_found)?;
    Ok(Json(snapshot).into_response())
}

pub(super) async fn job_delete(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
) -> ApiResult {
    let id = parse_job_id(&id)?;
    let snapshot = state.jobs.cancel(id).await?;
    Ok(Json(snapshot).into_response())
}

pub(super) async fn job_file(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
    method: Method,
    headers: HeaderMap,
) -> ApiResult {
    let id = parse_job_id(&id)?;
    let (media, platform, inline) = state.jobs.ready_file(id)?;
    Ok(serve_file(
        &media.path,
        &media.name,
        &media.mime,
        platform.name(),
        inline,
        method,
        headers,
    )
    .await)
}
