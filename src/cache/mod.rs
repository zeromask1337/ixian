//! Cache metadata is rebuilt once on startup. A per-key mutex coordinates
//! producers. A shared file lease lasts until a reader opens or links the
//! object, preventing concurrent clear/eviction from invalidating that path.
mod index;
mod key;
#[cfg(test)]
mod tests;

use crate::request::Platform;
use index::Index;
pub(crate) use key::cache_key;
#[cfg(test)]
pub(crate) use key::normalized_url;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, MutexGuard, Weak,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{Mutex as AsyncMutex, OwnedRwLockReadGuard, RwLock};
use tracing::warn;
use uuid::Uuid;

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CacheMeta {
    key: String,
    file: String,
    pub name: String,
    pub size: u64,
    pub content_type: String,
    platform: String,
    created: u64,
    last_used: u64,
}

pub(crate) struct CacheEntry {
    pub path: PathBuf,
    pub meta: CacheMeta,
    _lease: OwnedRwLockReadGuard<()>,
}

impl CacheEntry {
    /// Keep a job result independently of cache eviction. For cross-volume
    /// copies, release the lease as soon as the source handle is open.
    pub(crate) async fn keep(self, target: &Path) -> io::Result<CacheMeta> {
        if tokio::fs::hard_link(&self.path, target).await.is_err() {
            use tokio::io::AsyncWriteExt;
            let mut source = tokio::fs::File::open(&self.path).await?;
            drop(self._lease);
            let mut dest = tokio::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(target)
                .await?;
            let bytes = tokio::io::copy(&mut source, &mut dest).await?;
            dest.flush().await?;
            if bytes != self.meta.size {
                return Err(io::Error::other("cached file changed while copying"));
            }
        }
        Ok(self.meta)
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct CacheStats {
    enabled: bool,
    pub entries: usize,
    pub bytes: u64,
    max_bytes: Option<u64>,
    ttl_seconds: Option<u64>,
    hits: u64,
    misses: u64,
    evictions: u64,
}

pub(crate) struct Cache {
    pub dir: PathBuf,
    ttl: Option<Duration>,
    max_bytes: Option<u64>,
    locks: Mutex<HashMap<String, Weak<AsyncMutex<()>>>>,
    index: Mutex<Index>,
    files: Arc<RwLock<()>>,
    owner: File,
    hits: AtomicU64,
    misses: AtomicU64,
    evictions: AtomicU64,
}

impl Drop for Cache {
    fn drop(&mut self) {
        // A concurrent fork may briefly retain the descriptor until exec.
        // Release ownership immediately so a restart can reopen the cache.
        let _ = self.owner.unlock();
    }
}

fn safe_cache_file_name(name: &str) -> bool {
    !name.is_empty()
        && name != "meta.json"
        && !name.contains('/')
        && !name.contains('\\')
        && Path::new(name).file_name().and_then(|value| value.to_str()) == Some(name)
}

impl Cache {
    fn objects_dir(&self) -> PathBuf {
        self.dir.join("objects")
    }

    pub(crate) fn key_lock(&self, key: &str) -> Arc<AsyncMutex<()>> {
        let mut locks = self.locks.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(lock) = locks.get(key).and_then(Weak::upgrade) {
            return lock;
        }
        if locks.len() > 1024 {
            locks.retain(|_, lock| lock.strong_count() > 0);
        }
        let lock = Arc::new(AsyncMutex::new(()));
        locks.insert(key.to_string(), Arc::downgrade(&lock));
        lock
    }

    fn index(&self) -> MutexGuard<'_, Index> {
        self.index.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Called once, before accepting requests. An independent index must not
    /// mutate the same object store behind our back.
    pub(crate) fn open(
        dir: PathBuf,
        ttl: Option<Duration>,
        max_bytes: Option<u64>,
    ) -> io::Result<Self> {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.recursive(true).create(&dir)?;
        let owner = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join(".ixian-lock"))?;
        owner.try_lock().map_err(io::Error::from)?;
        for name in ["objects", "staging"] {
            let path = dir.join(name);
            builder.create(&path)?;
            if !fs::symlink_metadata(&path)?.is_dir() {
                return Err(io::Error::other("expected cache subdirectory"));
            }
        }
        let cache = Self {
            dir,
            ttl,
            max_bytes,
            owner,
            locks: Mutex::default(),
            index: Mutex::default(),
            files: Arc::new(RwLock::new(())),
            hits: AtomicU64::default(),
            misses: AtomicU64::default(),
            evictions: AtomicU64::default(),
        };
        cache.rebuild()?;
        Ok(cache)
    }

    fn rebuild(&self) -> io::Result<()> {
        for entry in fs::read_dir(self.dir.join("staging"))? {
            let entry = entry?;
            let name = entry.file_name();
            if name
                .to_str()
                .and_then(|s| s.strip_prefix("ixian-"))
                .is_some_and(|s| {
                    Uuid::parse_str(s)
                        .is_ok_and(|id| id.get_version_num() == 4 && id.to_string() == s)
                })
                && entry.file_type().is_ok_and(|ty| ty.is_dir())
            {
                purge(vec![entry.path()]);
            }
        }
        for entry in fs::read_dir(self.objects_dir())? {
            let entry = entry?;
            let key = entry.file_name();
            let Some(key) = key.to_str() else { continue };
            if !entry.file_type()?.is_dir()
                || key.len() != 64
                || !key.bytes().all(|b| b.is_ascii_hexdigit())
            {
                continue;
            }
            let dir = entry.path();
            let Ok(bytes) = fs::read(dir.join("meta.json")) else {
                continue;
            };
            let Ok(mut meta) = serde_json::from_slice::<CacheMeta>(&bytes) else {
                continue;
            };
            if key != meta.key
                || !safe_cache_file_name(&meta.file)
                || !safe_cache_file_name(&meta.name)
            {
                continue;
            }
            if !fs::symlink_metadata(dir.join(&meta.file))
                .is_ok_and(|f| f.is_file() && f.len() == meta.size)
            {
                continue;
            }
            // Pre-index versions used epoch seconds. The index persists a
            // finer-grained ordering so rapid hits survive restarts.
            if meta.last_used < 1_000_000_000_000 {
                meta.last_used *= 1_000_000;
            }
            self.index().insert(meta);
        }
        let mut retired = Vec::new();
        self.trim(&mut retired);
        purge(retired);
        Ok(())
    }

    fn expired(&self, meta: &CacheMeta) -> bool {
        self.ttl
            .is_some_and(|ttl| now_secs().saturating_sub(meta.created) > ttl.as_secs())
    }

    pub(crate) async fn lookup(&self, key: &str) -> Option<CacheEntry> {
        let lease = self.files.clone().read_owned().await;
        let meta = self.index().get(key).cloned();
        if let Some(meta) = meta {
            let path = self.objects_dir().join(key).join(&meta.file);
            if !self.expired(&meta)
                && tokio::fs::symlink_metadata(&path)
                    .await
                    .is_ok_and(|f| f.is_file() && f.len() == meta.size)
            {
                self.index().touch(key, now_secs());
                self.hits.fetch_add(1, Ordering::Relaxed);
                return Some(CacheEntry {
                    path,
                    meta,
                    _lease: lease,
                });
            }
            // The producer mutex excludes another publication of this key.
            drop(lease);
            let mut retired = Vec::new();
            {
                let _write = self.files.write().await;
                self.detach(key, &mut retired);
            }
            purge_async(retired).await;
        }
        self.misses.fetch_add(1, Ordering::Relaxed);
        None
    }

    pub(crate) async fn insert(
        &self,
        key: &str,
        path: &Path,
        name: &str,
        mime: &str,
        size: u64,
        platform: Platform,
    ) -> Option<CacheEntry> {
        if self.max_bytes.is_some_and(|budget| size > budget) {
            return None;
        }
        match self.publish(key, path, name, mime, size, platform).await {
            Ok(entry) => Some(entry),
            Err(error) => {
                warn!(%error, "cache publication failed, serving the local file");
                None
            }
        }
    }

    async fn publish(
        &self,
        key: &str,
        path: &Path,
        name: &str,
        mime: &str,
        size: u64,
        platform: Platform,
    ) -> io::Result<CacheEntry> {
        let extension = path
            .extension()
            .and_then(|s| s.to_str())
            .filter(|s| {
                !s.is_empty() && s.len() <= 16 && s.bytes().all(|b| b.is_ascii_alphanumeric())
            })
            .unwrap_or("bin");
        let file = format!("data.{extension}");
        let staging = Staging(self.staging_path());
        tokio::fs::create_dir(&staging.0).await?;
        let staged = staging.0.join(&file);
        if tokio::fs::hard_link(path, &staged).await.is_err() {
            tokio::fs::copy(path, &staged).await?;
        }
        let now = now_secs();
        let meta = CacheMeta {
            key: key.to_owned(),
            file: file.clone(),
            name: name.to_owned(),
            size,
            content_type: mime.to_owned(),
            platform: platform.name().to_owned(),
            created: now,
            last_used: self.index().timestamp(now),
        };
        Self::write_meta(&staging.0, &meta).await?;
        // Everything expensive (notably a potential cross-volume copy) was staged
        // outside the write lease. Keep rename and index publication indivisible.
        let write = self.files.clone().write_owned().await;
        let target = self.objects_dir().join(key);
        let mut retired = Vec::new();
        if target.try_exists()? && !self.detach(key, &mut retired) {
            return Err(io::Error::other("cannot replace stale cache entry"));
        }
        fs::rename(&staging.0, &target)?;
        self.index().publish(meta.clone());
        self.trim(&mut retired);
        let entry = CacheEntry {
            path: target.join(file),
            meta,
            _lease: write.downgrade(),
        };
        // Deleting retired files must not delay opening the new file.
        if !retired.is_empty() {
            tokio::task::spawn_blocking(move || purge(retired));
        }
        Ok(entry)
    }

    async fn write_meta(dir: &Path, meta: &CacheMeta) -> io::Result<()> {
        let tmp = dir.join("meta.json.tmp");
        tokio::fs::write(&tmp, serde_json::to_vec(meta)?).await?;
        tokio::fs::rename(tmp, dir.join("meta.json")).await
    }

    fn staging_path(&self) -> PathBuf {
        self.dir
            .join("staging")
            .join(format!("ixian-{}", Uuid::new_v4()))
    }

    // The short rename and index change happen together, without a cancellation
    // point. Recursive deletion then runs outside the file lease. Startup
    // recovers any staged directories left by an interrupted purge.
    fn detach(&self, key: &str, retired: &mut Vec<PathBuf>) -> bool {
        let path = self.staging_path();
        match fs::rename(self.objects_dir().join(key), &path) {
            Ok(()) => retired.push(path),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                warn!(%error, "cache object removal failed");
                return false;
            }
        }
        self.index().remove(key);
        true
    }

    fn victim(&self) -> Option<String> {
        self.index()
            .victim(now_secs(), self.ttl.map(|v| v.as_secs()), self.max_bytes)
    }

    fn trim(&self, retired: &mut Vec<PathBuf>) {
        while let Some(key) = self.victim() {
            if !self.detach(&key, retired) {
                break;
            }
            self.evictions.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(crate) fn stats(&self) -> CacheStats {
        let (entries, bytes) = self.index().totals();
        CacheStats {
            enabled: true,
            entries,
            bytes,
            max_bytes: self.max_bytes,
            ttl_seconds: self.ttl.map(|v| v.as_secs()),
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            evictions: self.evictions.load(Ordering::Relaxed),
        }
    }

    pub(crate) async fn clear(&self) -> (usize, u64) {
        let mut retired = Vec::new();
        let mut cleared = 0;
        let mut bytes = 0;
        let keys = self.index().keys();
        for key in keys {
            let _write = self.files.write().await;
            let size = self.index().get(&key).map(|meta| meta.size);
            if let Some(size) = size {
                if self.detach(&key, &mut retired) {
                    cleared += 1;
                    bytes += size;
                }
            }
        }
        purge_async(retired).await;
        (cleared, bytes)
    }

    async fn flush(&self) {
        let mut retired = Vec::new();
        if self.victim().is_some() {
            let _write = self.files.write().await;
            self.trim(&mut retired);
        }
        purge_async(retired).await;
        let dirty = self.index().take_dirty();
        for key in dirty {
            let _lease = self.files.read().await;
            let meta = self.index().get(&key).cloned();
            if let Some(meta) = meta {
                if let Err(error) = Self::write_meta(&self.objects_dir().join(&key), &meta).await {
                    warn!(%error, "cannot persist cache access time");
                    self.index().retry(key);
                }
            }
        }
    }
}

fn purge(retired: Vec<PathBuf>) {
    for path in retired {
        if let Err(error) = fs::remove_dir_all(path) {
            if error.kind() != io::ErrorKind::NotFound {
                warn!(%error, "cannot remove retired cache object");
            }
        }
    }
}

async fn purge_async(retired: Vec<PathBuf>) {
    if !retired.is_empty() {
        let _ = tokio::task::spawn_blocking(move || purge(retired)).await;
    }
}

struct Staging(PathBuf);

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(crate) async fn maintain(config: Arc<crate::config::Config>) {
    let Some(cache) = &config.cache else { return };
    loop {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(30)) => cache.flush().await,
            _ = config.shutdown.cancelled() => {
                cache.flush().await;
                return;
            }
        }
    }
}
