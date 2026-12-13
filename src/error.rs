use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Map, Value};

#[derive(Debug)]
pub(crate) struct ApiError {
    pub(crate) job_code: &'static str,
    pub(crate) status: StatusCode,
    pub(crate) message: String,
    pub(crate) hint: Option<String>,
}

impl ApiError {
    pub(crate) fn job_code(mut self, code: &'static str) -> Self {
        self.job_code = code;
        self
    }

    pub(crate) fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            job_code: "download_failed",
            status,
            message: message.into(),
            hint: None,
        }
    }

    pub(crate) fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }

    pub(crate) fn classified(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            job_code: "download_failed",
            status,
            message: message.into(),
            hint: Some(hint_for(status).to_string()),
        }
    }

    pub(crate) fn bad_request_with_hint(
        message: impl Into<String>,
        hint: impl Into<String>,
    ) -> Self {
        Self {
            job_code: "download_failed",
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
            hint: Some(hint.into()),
        }
    }

    pub(crate) fn too_large(message: impl Into<String>) -> Self {
        Self::new(StatusCode::PAYLOAD_TOO_LARGE, message)
    }

    pub(crate) fn too_many_requests(message: impl Into<String>) -> Self {
        Self::new(StatusCode::TOO_MANY_REQUESTS, message)
    }

    pub(crate) fn bad_gateway(message: impl Into<String>, hint: Option<&str>) -> Self {
        Self {
            job_code: "download_failed",
            status: StatusCode::BAD_GATEWAY,
            message: message.into(),
            hint: hint.map(str::to_string),
        }
    }

    pub(crate) fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, message).job_code("internal")
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut body = Map::new();
        body.insert("error".into(), Value::String(self.message));
        body.insert("code".into(), json!(self.status.as_u16()));
        if let Some(hint) = self.hint {
            body.insert("hint".into(), Value::String(hint));
        }
        (self.status, Json(Value::Object(body))).into_response()
    }
}

pub(crate) type ApiResult = Result<Response, ApiError>;

fn hint_for(status: StatusCode) -> &'static str {
    match status {
        StatusCode::BAD_REQUEST => "check the url; pass the full post or video link",
        StatusCode::UNAUTHORIZED => "sign in or pass cookies for this platform",
        StatusCode::FORBIDDEN => {
            "the post may be private or members-only; pass cookies with access"
        }
        StatusCode::NOT_FOUND => "the post or video may have been deleted or made private",
        StatusCode::TOO_MANY_REQUESTS => "rate limited by the platform; wait and retry",
        StatusCode::UNAVAILABLE_FOR_LEGAL_REASONS => {
            "not available in this region; try a different network"
        }
        StatusCode::GATEWAY_TIMEOUT => "yt-dlp timed out; retry or raise the timeout",
        _ => "yt-dlp failed; check the url and try again",
    }
}

fn classify_ytdlp_error(stderr: &str) -> Option<StatusCode> {
    let text = stderr.to_ascii_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|needle| text.contains(needle));

    for (code, status) in [
        ("429", StatusCode::TOO_MANY_REQUESTS),
        ("451", StatusCode::UNAVAILABLE_FOR_LEGAL_REASONS),
        ("401", StatusCode::UNAUTHORIZED),
        ("403", StatusCode::FORBIDDEN),
        ("404", StatusCode::NOT_FOUND),
        ("504", StatusCode::GATEWAY_TIMEOUT),
        ("400", StatusCode::BAD_REQUEST),
    ] {
        if text.contains(&format!("http error {code}"))
            || text.contains(&format!("status code {code}"))
        {
            return Some(status);
        }
    }

    if has(&[
        "too many requests",
        "rate limit",
        "rate-limit",
        "rate limited",
    ]) {
        return Some(StatusCode::TOO_MANY_REQUESTS);
    }
    if has(&[
        "not available in your country",
        "not available in your region",
        "geo-restrict",
        "geo restrict",
        "geo-block",
        "geo blocked",
        "blocked in your country",
        "unavailable for legal reasons",
    ]) {
        return Some(StatusCode::UNAVAILABLE_FOR_LEGAL_REASONS);
    }
    if has(&[
        "login required",
        "sign in to",
        "sign in required",
        "authentication required",
        "requires authentication",
        "confirm your age",
        "age-restricted",
        "age restricted",
        "cookies",
        "logged-in",
        "logged in",
    ]) {
        return Some(StatusCode::UNAUTHORIZED);
    }
    if has(&[
        "private video",
        "this video is private",
        "members-only",
        "members only",
        "join this channel",
        "subscriber",
        "paid",
        "purchase",
    ]) {
        return Some(StatusCode::FORBIDDEN);
    }
    if has(&[
        "video unavailable",
        "this video is unavailable",
        "does not exist",
        "no longer available",
        "has been removed",
        "removed by the uploader",
        "not found",
        "unable to find",
        "no video",
        "no media",
    ]) {
        return Some(StatusCode::NOT_FOUND);
    }
    if has(&["timed out", "timeout", "read timeout"]) {
        return Some(StatusCode::GATEWAY_TIMEOUT);
    }
    if has(&[
        "unsupported url",
        "is not a valid url",
        "invalid url",
        "invalid request",
        "no suitable format",
        "requested format is not available",
    ]) {
        return Some(StatusCode::BAD_REQUEST);
    }
    None
}

pub(crate) fn ytdlp_failure(
    stderr: &str,
    status_code: Option<i32>,
    fallback_hint: Option<&str>,
) -> ApiError {
    let detail = if !stderr.trim().is_empty() {
        stderr.trim().to_string()
    } else {
        match status_code {
            Some(code) => format!("yt-dlp exited with code {code}"),
            None => "yt-dlp was terminated by a signal".to_string(),
        }
    };
    match classify_ytdlp_error(&detail) {
        Some(status) => ApiError::classified(status, detail),
        None => ApiError::bad_gateway(
            detail,
            Some(fallback_hint.unwrap_or_else(|| hint_for(StatusCode::BAD_GATEWAY))),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_ytdlp_errors() {
        let cases = [
            (
                "ERROR: HTTP Error 400: Bad Request",
                StatusCode::BAD_REQUEST,
            ),
            (
                "ERROR: Sign in to confirm your age",
                StatusCode::UNAUTHORIZED,
            ),
            ("ERROR: This video is private", StatusCode::FORBIDDEN),
            ("ERROR: Video unavailable", StatusCode::NOT_FOUND),
            (
                "ERROR: HTTP Error 429: Too Many Requests",
                StatusCode::TOO_MANY_REQUESTS,
            ),
            (
                "ERROR: not available in your country",
                StatusCode::UNAVAILABLE_FOR_LEGAL_REASONS,
            ),
            (
                "ERROR: HTTP Error 504: Gateway Timeout",
                StatusCode::GATEWAY_TIMEOUT,
            ),
        ];
        for (stderr, status) in cases {
            let error = ytdlp_failure(stderr, Some(1), None);
            assert_eq!(error.status, status, "{stderr}");
            assert!(error.hint.is_some(), "{stderr}");
        }

        let error = ytdlp_failure("extractor exploded", Some(1), None);
        assert_eq!(error.status, StatusCode::BAD_GATEWAY);
        assert!(error.hint.is_some());
    }
}
