//! Child and pipe lifetimes are tied to the caller's future. Dropping it
//! (deadline, shutdown, job cancellation or disconnect) kills the group.
use super::progress;
use crate::{error::ApiError, jobs::Job};
use std::{io, process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
    time::timeout,
};
use tokio_util::task::AbortOnDropHandle;

pub(crate) const MAX_STDERR_BYTES: usize = 64 * 1024;
const PIPE_DRAIN_TIMEOUT: Duration = Duration::from_secs(1);

/// Kills the whole process group led by `pid` (yt-dlp and its ffmpeg children).
#[cfg(unix)]
fn signal_process_group(pid: u32) {
    if let Ok(pid) = i32::try_from(pid) {
        // SAFETY: a negative pid signals the process group led by `pid`.
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
}

#[cfg(not(unix))]
fn signal_process_group(_pid: u32) {}

/// Kills the child's process group if the download future is dropped (client
/// disconnect) or if it was not disarmed after a normal exit.
struct ProcessGroup {
    pid: u32,
    armed: bool,
}

impl ProcessGroup {
    fn new(pid: Option<u32>) -> Self {
        Self {
            pid: pid.unwrap_or(0),
            armed: pid.is_some_and(|pid| pid > 0),
        }
    }

    fn kill(&self) {
        if self.armed {
            signal_process_group(self.pid);
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Keeps lossy UTF-8 conversion from growing past the byte cap.
fn truncate_to_bytes(mut text: String, max_bytes: usize) -> String {
    if text.len() > max_bytes {
        let mut end = max_bytes;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    text
}

pub(super) struct Output {
    pub success: bool,
    pub status_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

// Continue draining excess bytes so a noisy child doesn't block or receive
// SIGPIPE just because its diagnostic buffer is full.
async fn capture(mut pipe: impl AsyncRead + Unpin, limit: usize) -> io::Result<String> {
    let mut buf = Vec::new();
    (&mut pipe).take(limit as u64).read_to_end(&mut buf).await?;
    if buf.len() == limit {
        tokio::io::copy(&mut pipe, &mut tokio::io::sink()).await?;
    }
    Ok(truncate_to_bytes(
        String::from_utf8_lossy(&buf).into_owned(),
        limit,
    ))
}

async fn drain(handle: AbortOnDropHandle<io::Result<String>>) -> (String, bool) {
    match timeout(PIPE_DRAIN_TIMEOUT, handle).await {
        Ok(Ok(Ok(text))) => (text, false),
        Ok(_) => (String::new(), false),
        Err(_) => (String::new(), true),
    }
}

pub(super) async fn run(
    mut command: Command,
    program: &str,
    progress_job: Option<Arc<Job>>,
) -> Result<Output, ApiError> {
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| {
            ApiError::bad_gateway(format!("failed to run {program}: {error}"), None)
                .job_code("spawn_failed")
        })?;
    let mut group = ProcessGroup::new(child.id());
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let out = AbortOnDropHandle::new(tokio::spawn(async move {
        if let Some(job) = progress_job {
            progress::read(stdout, job).await?;
            Ok(String::new())
        } else {
            // Includes metadata for /info.
            capture(stdout, 16 * 1024 * 1024).await
        }
    }));
    let err = AbortOnDropHandle::new(tokio::spawn(capture(stderr, MAX_STDERR_BYTES)));
    let status = child
        .wait()
        .await
        .map_err(|e| ApiError::internal(format!("failed waiting for {program}: {e}")))?;
    let ((stdout, out_stalled), (stderr, err_stalled)) = tokio::join!(drain(out), drain(err));
    if out_stalled || err_stalled {
        group.kill();
    }
    group.disarm();
    Ok(Output {
        success: status.success(),
        status_code: status.code(),
        stdout,
        stderr,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_stderr_on_a_char_boundary() {
        assert_eq!(truncate_to_bytes("abcdef".into(), 3), "abc");
        assert_eq!(truncate_to_bytes("é".into(), 1), "");
        assert_eq!(truncate_to_bytes("ok".into(), 10), "ok");
    }
}
