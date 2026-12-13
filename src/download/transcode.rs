use super::process;
use crate::{config::Config, error::ApiError};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{process::Command, time::timeout};
use tracing::info;

#[derive(Debug, Default, PartialEq, Eq)]
struct Codecs {
    video: Option<String>,
    audio: Option<String>,
}

/// Reads the first video/audio codec names. `None` means ffprobe is unavailable or the output is unreadable.
async fn probe_codecs(config: &Config, media: &Path) -> Option<Codecs> {
    let mut cmd = Command::new(&config.ffprobe);
    cmd.args([
        "-v",
        "error",
        "-show_entries",
        "stream=codec_type,codec_name",
        "-of",
        "json",
    ])
    .arg(media);
    let output = timeout(Duration::from_secs(30), process::run(cmd, "ffprobe", None))
        .await
        .ok()?
        .ok()?;
    if !output.success {
        return None;
    }
    let parsed: Value = serde_json::from_str(&output.stdout).ok()?;
    let mut codecs = Codecs::default();
    for stream in parsed.get("streams")?.as_array()? {
        let kind = stream.get("codec_type").and_then(Value::as_str);
        let name = stream
            .get("codec_name")
            .and_then(Value::as_str)
            .map(str::to_ascii_lowercase);
        match kind {
            Some("video") if codecs.video.is_none() => codecs.video = name,
            Some("audio") if codecs.audio.is_none() => codecs.audio = name,
            _ => {}
        }
    }
    Some(codecs)
}

/// Guarantees an H.264/AAC MP4: remuxes when the codecs already qualify, otherwise re-encodes.
pub(super) async fn ensure_quicktime(config: &Config, media: &Path) -> Result<PathBuf, ApiError> {
    let codecs = probe_codecs(config, media).await;
    let video = codecs.as_ref().and_then(|codecs| codecs.video.as_deref());
    let audio = codecs.as_ref().and_then(|codecs| codecs.audio.as_deref());
    let compatible = video == Some("h264") && audio.is_none_or(|codec| codec == "aac");
    let extension = media
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if compatible && matches!(extension.as_str(), "mp4" | "m4v") {
        return Ok(media.to_path_buf());
    }

    let output = quicktime_output(media);
    let mut cmd = Command::new(&config.ffmpeg);
    cmd.args(["-nostdin", "-y", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(media);
    if compatible {
        cmd.args(["-c", "copy"]);
    } else {
        cmd.args([
            "-c:v", "libx264", "-preset", "veryfast", "-crf", "20", "-pix_fmt", "yuv420p", "-c:a",
            "aac", "-b:a", "192k",
        ]);
    }
    cmd.args(["-movflags", "+faststart"]).arg(&output);
    let result = process::run(cmd, "ffmpeg", None)
        .await
        .map_err(|error| error.job_code("download_failed"))?;
    if !result.success {
        let detail = if result.stderr.trim().is_empty() {
            format!("ffmpeg exited with code {:?}", result.status_code)
        } else {
            result.stderr.trim().to_owned()
        };
        return Err(ApiError::bad_gateway(
            format!("quicktime conversion failed: {detail}"),
            None,
        ));
    }
    info!(
        from = %media.display(),
        to = %output.display(),
        remux = compatible,
        "converted for QuickTime"
    );
    Ok(output)
}

fn quicktime_output(media: &Path) -> PathBuf {
    let stem = media
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("video");
    let candidate = media.with_file_name(format!("{stem}.mp4"));
    if candidate == media {
        media.with_file_name(format!("{stem} [quicktime].mp4"))
    } else {
        candidate
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_quicktime_outputs() {
        assert_eq!(
            quicktime_output(Path::new("/tmp/clip [id].webm")),
            PathBuf::from("/tmp/clip [id].mp4")
        );
        assert_eq!(
            quicktime_output(Path::new("/tmp/clip [id].mp4")),
            PathBuf::from("/tmp/clip [id] [quicktime].mp4")
        );
    }
}
