//! Only directories created and marked here are eligible for automatic removal.
use crate::config::Config;
use std::{
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
    time::Duration,
};
use tracing::{info, warn};
use uuid::Uuid;

const LEASE: &str = ".ixian-lease";
const PREFIX: &str = "ixian-";
const HOUR: Duration = Duration::from_secs(3600);

pub(crate) fn create_private_dir(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

pub(crate) fn init_root(root: &Path) -> io::Result<()> {
    match create_private_dir(root) {
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let metadata = fs::symlink_metadata(root)?;
    if !metadata.is_dir() {
        return Err(io::Error::other("expected a private scratch directory"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no preconditions.
        if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o077 != 0 {
            return Err(io::Error::other(
                "scratch directory must be private and owned by this user",
            ));
        }
    }
    Ok(())
}

pub(crate) struct Scratch {
    pub(crate) path: PathBuf,
    lease: File,
}

impl Scratch {
    pub(crate) fn new(root: &Path) -> io::Result<Self> {
        let path = root.join(format!("{PREFIX}{}", Uuid::new_v4()));
        create_private_dir(&path)?;
        // Publish the marker only after taking the lock. A second instance
        // starting during creation cannot mistake this directory for an orphan.
        let lease = (|| {
            let tmp = path.join(".initializing");
            let file = OpenOptions::new().create_new(true).write(true).open(&tmp)?;
            file.lock()?;
            fs::rename(tmp, path.join(LEASE))?;
            io::Result::Ok(file)
        })();
        match lease {
            Ok(file) => Ok(Self { path, lease: file }),
            Err(e) => {
                let _ = fs::remove_dir_all(&path);
                Err(e)
            }
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
        let _ = self.lease.unlock();
    }
}

fn reap(root: &Path, protected: &[PathBuf], min_age: Option<Duration>) -> io::Result<usize> {
    let mut removed = 0;
    for entry in fs::read_dir(root)?.flatten() {
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|n| n.strip_prefix(PREFIX)) else {
            continue;
        };
        if !Uuid::parse_str(id)
            .is_ok_and(|uuid| uuid.get_version_num() == 4 && uuid.to_string() == id)
            || !entry.file_type().is_ok_and(|ty| ty.is_dir())
        {
            continue;
        }
        let path = entry.path();
        if protected.iter().any(|p| p.starts_with(&path)) {
            continue;
        }
        if let Some(age) = min_age {
            if !entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|elapsed| elapsed >= age)
            {
                continue;
            }
        }
        let marker = path.join(LEASE);
        if !fs::symlink_metadata(&marker).is_ok_and(|m| m.is_file()) {
            continue;
        }
        let Ok(file) = OpenOptions::new().write(true).open(marker) else {
            continue;
        };
        if file.try_lock().is_ok() && fs::remove_dir_all(path).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

pub(crate) async fn sweep(config: &Config, boot: bool) {
    let root = config.tmp.clone();
    let paths = [
        config.cookie_dir.clone(),
        config.cache.as_ref().map(|c| c.dir.clone()),
    ];
    let task = tokio::task::spawn_blocking(move || {
        let root = root.canonicalize()?;
        let protected = paths
            .into_iter()
            .flatten()
            .map(|p| p.canonicalize().unwrap_or(p))
            .collect::<Vec<_>>();
        reap(&root, &protected, (!boot).then_some(HOUR))
    });
    match task.await {
        Ok(Ok(0)) => {}
        Ok(Ok(removed)) => info!(removed, "reaped orphan scratch directories"),
        result => warn!(?result, "scratch cleanup failed"),
    }
}

pub(crate) async fn run_reaper(config: std::sync::Arc<Config>) {
    loop {
        tokio::select! {
            _ = tokio::time::sleep(HOUR) => sweep(&config, false).await,
            _ = config.shutdown.cancelled() => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn orphan(root: &Path) -> PathBuf {
        let Scratch { ref path, .. } = Scratch::new(root).unwrap();
        // Simulate process exit without running Scratch::drop.
        let dir = root.join(format!("{PREFIX}{}", Uuid::new_v4()));
        fs::rename(path, &dir).unwrap();
        dir
    }

    #[test]
    fn only_removes_marked_unlocked_orphans() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("ixian-work");
        init_root(&root).unwrap();
        init_root(&root).unwrap();
        let active = Scratch::new(&root).unwrap();
        let stale = orphan(&root);
        let protected = orphan(&root);
        let cookie = protected.join("cookies");
        fs::create_dir(&cookie).unwrap();
        let unmarked = root.join(format!("ixian-{}", Uuid::new_v4()));
        let unrelated = root.join("ixian-cookies");
        for dir in [&unmarked, &unrelated] {
            fs::create_dir(dir).unwrap();
        }
        File::create(unrelated.join(LEASE)).unwrap();
        let keep = [cookie];
        assert_eq!(reap(&root, &keep, None).unwrap(), 1);
        assert!(!stale.exists());
        for dir in [&active.path, &unmarked, &unrelated, &keep[0]] {
            assert!(dir.exists());
        }
    }

    #[test]
    fn hourly_reap_spares_fresh_directories() {
        let root = tempfile::tempdir().unwrap();
        let old = orphan(root.path());
        let fresh = orphan(root.path());
        File::open(&old)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - HOUR * 2)
            .unwrap();
        assert_eq!(reap(root.path(), &[], Some(HOUR)).unwrap(), 1);
        assert!(!old.exists());
        assert!(fresh.exists());
    }
}
