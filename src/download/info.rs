use super::{process, try_slot, with_deadline, RETRIES, SOCKET_TIMEOUT_SECS};
use crate::{
    config::Config,
    cookies::{resolve_cookies, write_cookie_jar, COOKIE_HINT},
    error::{ytdlp_failure, ApiError},
    request::InfoRequest,
    scratch::Scratch,
};
use axum::Json;
use serde_json::{json, Value};
use tokio::process::Command;

pub(crate) async fn info(config: &Config, request: InfoRequest) -> Result<Json<Value>, ApiError> {
    let InfoRequest {
        url,
        platform,
        cookies,
        timeout: request_timeout,
    } = request;
    let url = url.replace('\\', "");
    let cookies = resolve_cookies(config, platform, cookies.as_deref()).await?;
    let has_cookies = cookies.is_some();
    let hint = has_cookies.then_some(COOKIE_HINT);
    let _permit = try_slot(config)?;
    let cleanup = Scratch::new(&config.tmp)
        .map_err(|error| ApiError::internal(format!("cannot create temp directory: {error}")))?;
    let dir = cleanup.path.clone();
    let jar = dir.join("cookies.txt");
    if let Some(contents) = cookies.as_deref() {
        write_cookie_jar(&jar, contents)
            .map_err(|error| ApiError::internal(format!("cannot write cookie jar: {error}")))?;
    }

    let mut cmd = Command::new(&config.ytdlp);
    cmd.arg("-J")
        .arg("--no-playlist")
        .arg("--playlist-items")
        .arg("1")
        .arg("--no-progress")
        .arg("--socket-timeout")
        .arg(SOCKET_TIMEOUT_SECS.to_string())
        .arg("--retries")
        .arg(RETRIES.to_string());
    if let Some(plugin_dir) = &config.plugin_dir {
        cmd.arg("--plugin-dirs").arg(plugin_dir);
    }
    if has_cookies {
        cmd.arg("--cookies").arg(&jar);
    }
    // `--` terminates option parsing so a leading dash can never become a flag.
    cmd.arg("--").arg(&url);

    let limit = request_timeout.unwrap_or(config.info_timeout);
    let output = with_deadline(config, limit, process::run(cmd, "yt-dlp", None)).await?;
    if !output.success {
        return Err(ytdlp_failure(&output.stderr, output.status_code, hint));
    }

    let parsed: Value = serde_json::from_str(output.stdout.trim()).map_err(|_| {
        ApiError::bad_gateway(
            "yt-dlp returned invalid JSON",
            Some("the url may not be a single video; try the full post link"),
        )
    })?;
    Ok(Json(trim_info(&parsed)))
}

fn field(value: &Value, key: &str) -> Value {
    value.get(key).cloned().unwrap_or(Value::Null)
}

fn info_entry(value: &Value) -> &Value {
    value
        .get("entries")
        .and_then(Value::as_array)
        .and_then(|entries| entries.iter().find(|entry| entry.is_object()))
        .unwrap_or(value)
}

fn trim_formats(entry: &Value) -> Vec<Value> {
    entry
        .get("formats")
        .and_then(Value::as_array)
        .map(|formats| {
            formats
                .iter()
                .map(|format| {
                    json!({
                        "height": field(format, "height"),
                        "ext": field(format, "ext"),
                        "vcodec": field(format, "vcodec"),
                        "acodec": field(format, "acodec"),
                        "filesize": field(format, "filesize"),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn trim_info(value: &Value) -> Value {
    let entry = info_entry(value);
    json!({
        "title": field(entry, "title"),
        "duration": field(entry, "duration"),
        "thumbnail": field(entry, "thumbnail"),
        "uploader": field(entry, "uploader"),
        "is_live": entry.get("is_live").cloned().unwrap_or(Value::Bool(false)),
        "formats": trim_formats(entry),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_info_metadata_and_formats() {
        let info = json!({
            "_type": "playlist",
            "entries": [{
                "title": "Example",
                "duration": 42.5,
                "thumbnail": "https://img.example/x.jpg",
                "uploader": "Channel",
                "is_live": false,
                "formats": [{
                    "format_id": "137",
                    "height": 1080,
                    "ext": "mp4",
                    "vcodec": "avc1.640028",
                    "acodec": "none",
                    "filesize": 123,
                    "url": "https://secret.example/video"
                }]
            }]
        });

        let trimmed = trim_info(&info);
        assert_eq!(trimmed["title"], "Example");
        assert_eq!(trimmed["duration"], 42.5);
        assert_eq!(trimmed["thumbnail"], "https://img.example/x.jpg");
        assert_eq!(trimmed["uploader"], "Channel");
        assert_eq!(trimmed["is_live"], false);
        assert_eq!(trimmed["formats"][0]["height"], 1080);
        assert_eq!(trimmed["formats"][0]["ext"], "mp4");
        assert_eq!(trimmed["formats"][0]["filesize"], 123);
        assert!(trimmed["formats"][0].get("url").is_none());
        assert!(trimmed["formats"][0].get("format_id").is_none());
    }
}
