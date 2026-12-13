use crate::jobs::Job;
use std::{io, sync::Arc};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

const PROGRESS_PREFIX: &str = "ixian-progress|";
pub(super) const JOB_PROGRESS_TEMPLATE: &str = "download:ixian-progress|%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(progress.eta)s|%(progress._percent_str)s";

pub(crate) struct ProgressUpdate {
    pub bytes: u64,
    pub total: Option<u64>,
    pub eta: Option<u64>,
    pub percent: Option<f64>,
}

pub(super) async fn read(pipe: tokio::process::ChildStdout, job: Arc<Job>) -> io::Result<()> {
    let mut reader = BufReader::new(pipe);
    let mut line = Vec::new();
    let mut skipping = false;
    loop {
        line.clear();
        let n = (&mut reader)
            .take(4096)
            .read_until(b'\n', &mut line)
            .await?;
        if n == 0 {
            break;
        }
        let skip = skipping;
        skipping = n == 4096 && !line.ends_with(b"\n");
        if skip || skipping {
            continue;
        }
        if let Some(update) = parse_progress_line(&String::from_utf8_lossy(&line)) {
            job.update_progress(update);
        }
    }
    Ok(())
}

fn parse_progress_line(line: &str) -> Option<ProgressUpdate> {
    let rest = line.trim().strip_prefix(PROGRESS_PREFIX)?;
    let mut parts = rest.split('|');
    let bytes = parse_amount(parts.next()?)?;
    let total_bytes = parts.next().unwrap_or("");
    let estimate_bytes = parts.next().unwrap_or("");
    let eta = parse_amount(parts.next().unwrap_or(""));
    let percent = parse_percent(parts.next().unwrap_or(""));
    let total = parse_amount(total_bytes).or_else(|| parse_amount(estimate_bytes));
    Some(ProgressUpdate {
        bytes,
        total: total.filter(|total| *total > 0),
        eta,
        percent,
    })
}

fn parse_amount(value: &str) -> Option<u64> {
    let value: f64 = value.trim().parse().ok()?;
    (value.is_finite() && value >= 0.0).then_some(value as u64)
}

fn parse_percent(value: &str) -> Option<f64> {
    let value = value.trim().trim_end_matches('%').trim();
    let value: f64 = value.parse().ok()?;
    value.is_finite().then_some(value.clamp(0.0, 100.0))
}
