use super::*;
use tempfile::TempDir;

fn key(id: usize) -> String {
    format!("{id:064x}")
}

async fn insert(cache: &Cache, id: usize) {
    let source = cache.dir.join("fixture.mp4");
    if !source.exists() {
        fs::write(&source, b"abc").unwrap();
    }
    let entry = cache
        .insert(
            &key(id),
            &source,
            "fixture.mp4",
            "video/mp4",
            3,
            Platform::YouTube,
        )
        .await
        .unwrap();
    assert_eq!(fs::read(entry.path).unwrap(), b"abc");
}

#[tokio::test]
async fn writes_hits_in_batches_and_rebuilds_lru_across_restart() {
    let root = TempDir::new().unwrap();
    let open = || Cache::open(root.path().to_owned(), None, Some(6)).unwrap();
    let cache = open();
    insert(&cache, 1).await;
    insert(&cache, 2).await;
    let meta = cache.objects_dir().join(key(1)).join("meta.json");
    let before = fs::read(&meta).unwrap();
    for _ in 0..5 {
        assert!(cache.lookup(&key(1)).await.is_some());
    }
    assert_eq!(cache.stats().hits, 5);
    assert_eq!(fs::read(&meta).unwrap(), before);
    cache.flush().await;
    assert_ne!(fs::read(&meta).unwrap(), before);
    drop(cache);

    let cache = open();
    assert_eq!(cache.index().totals(), (2, 6));
    insert(&cache, 3).await;
    assert_eq!(cache.index().totals(), (2, 6));
    assert!(cache.lookup(&key(1)).await.is_some());
    assert!(cache.lookup(&key(2)).await.is_none());
    assert!(cache.lookup(&key(3)).await.is_some());
    assert_eq!(cache.stats().evictions, 1);
    assert_eq!(cache.clear().await, (2, 6));
    assert_eq!(cache.index().totals(), (0, 0));
}

#[tokio::test]
async fn reader_lease_protects_files_without_blocking_other_hits_or_stats() {
    let root = TempDir::new().unwrap();
    let cache = Cache::open(root.path().to_owned(), None, None).unwrap();
    insert(&cache, 1).await;
    insert(&cache, 2).await;
    let first = cache.lookup(&key(1)).await.unwrap();
    assert!(cache.files.try_write().is_err());
    let second = cache.lookup(&key(2)).await.unwrap();
    assert_eq!(cache.stats().bytes, 6);
    drop((first, second));
    let _exclusive = cache.files.try_write().unwrap();
    assert_eq!(cache.stats().entries, 2);
}

#[tokio::test]
async fn reconciles_expired_missing_and_malformed_objects() {
    let root = TempDir::new().unwrap();
    let cache = Cache::open(root.path().to_owned(), None, None).unwrap();
    assert!(Cache::open(root.path().to_owned(), None, None).is_err());
    for id in 1..=4 {
        insert(&cache, id).await;
    }
    let dir = cache.objects_dir();
    fs::remove_file(dir.join(key(4)).join("data.mp4")).unwrap();
    assert!(cache.lookup(&key(4)).await.is_none());
    assert_eq!(cache.stats().bytes, 9);
    drop(cache);
    let expired = dir.join(key(1)).join("meta.json");
    let mut meta: CacheMeta = serde_json::from_slice(&fs::read(&expired).unwrap()).unwrap();
    meta.created = 1;
    fs::write(&expired, serde_json::to_vec(&meta).unwrap()).unwrap();
    fs::write(dir.join(key(2)).join("meta.json"), b"broken").unwrap();
    let cache = Cache::open(root.path().to_owned(), Some(Duration::from_secs(60)), None).unwrap();
    assert_eq!(cache.index().totals(), (1, 3));
    assert!(!dir.join(key(1)).exists());
    assert!(cache.lookup(&key(3)).await.is_some());
}

#[tokio::test]
async fn maintenance_prunes_expired_entries_and_startup_recovers_staging() {
    let root = TempDir::new().unwrap();
    let open = || Cache::open(root.path().to_owned(), Some(Duration::from_secs(60)), None).unwrap();
    let cache = open();
    insert(&cache, 1).await;
    insert(&cache, 2).await;
    let mut stale = cache.index().get(&key(1)).unwrap().clone();
    stale.created = 1;
    cache.index().insert(stale);
    cache.flush().await;
    assert_eq!(cache.index().totals(), (1, 3));
    assert!(!cache.objects_dir().join(key(1)).exists());
    let mut retired = Vec::new();
    assert!(cache.detach(&key(2), &mut retired));
    let unrelated = cache.dir.join("staging").join("local");
    fs::create_dir(&unrelated).unwrap();
    assert!(retired[0].is_dir());
    drop(cache);
    let cache = open();
    assert_eq!(cache.index().totals(), (0, 0));
    assert!(!retired[0].exists());
    assert!(unrelated.is_dir());
}
