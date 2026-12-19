//! A controllable yt-dlp process for the tear host. Each invocation waits
//! for the next exit signal. Dropping its future drops the subscription.
use super::process::Output;
use std::{
    fs,
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
};
use tokio::sync::watch;

pub(crate) struct Downloader {
    pub starts: AtomicUsize,
    pub exit: watch::Sender<Option<Vec<u8>>>,
}

impl Downloader {
    pub(crate) fn new() -> Self {
        Self {
            starts: AtomicUsize::new(0),
            exit: watch::Sender::new(None),
        }
    }

    pub(super) async fn run(&self, dir: &Path, progress: bool) -> Output {
        self.starts.fetch_add(1, Ordering::Relaxed);
        let mut exit = self.exit.subscribe();
        exit.changed().await.unwrap();
        let data = exit.borrow().clone();
        let path = dir.join("video.mp4");
        if let Some(bytes) = &data {
            fs::write(&path, bytes).unwrap();
            if progress {
                fs::write(dir.join("path.txt"), path.to_str().unwrap()).unwrap();
            }
        }
        Output {
            success: data.is_some(),
            status_code: Some(if data.is_some() { 0 } else { 1 }),
            stdout: path.to_string_lossy().into_owned(),
            stderr: String::new(),
        }
    }
}
