use super::*;

#[tokio::test]
async fn caches_downloads_and_normalizes_urls() {
    let harness = Harness::new("");
    let cache_dir = TempDir::new().unwrap();
    let cache = disk_cache(
        &cache_dir,
        Some(Duration::from_secs(3600)),
        Some(1024 * 1024),
    );
    let app = app(harness.config_with_cache(cache));

    let first = serde_json::json!({
        "url": "https://www.youtube.com/watch?v=abc&utm_source=share",
    })
    .to_string();
    let (status, headers, body) =
        request(app.clone(), Method::POST, "/download", Some(first)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"fake video data");
    assert_eq!(headers[header::CACHE_CONTROL], "private");
    assert!(headers[header::CONTENT_DISPOSITION]
        .to_str()
        .unwrap()
        .starts_with("attachment;"));

    let second = serde_json::json!({ "url": "https://youtu.be/abc" }).to_string();
    let (status, _, body) = request(app.clone(), Method::POST, "/download", Some(second)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"fake video data");
    assert_eq!(harness.runs(), 1, "second request should be a cache hit");

    let (status, headers, body) = request(
        app.clone(),
        Method::GET,
        "/download?url=https://youtu.be/abc&inline=1",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"fake video data");
    assert_eq!(headers[header::CACHE_CONTROL], "private");
    assert!(headers[header::CONTENT_DISPOSITION]
        .to_str()
        .unwrap()
        .starts_with("inline;"));
    assert_eq!(harness.runs(), 1);

    let (status, _, body) = request(app, Method::GET, "/cache/stats", None).await;
    assert_eq!(status, StatusCode::OK);
    let stats: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(stats["entries"], 1);
    assert_eq!(stats["misses"], 1);
    assert_eq!(stats["hits"], 2);
}

#[tokio::test]
async fn serves_range_head_and_conditional_requests_from_cache() {
    let harness = Harness::new("");
    let cache_dir = TempDir::new().unwrap();
    let cache = disk_cache(&cache_dir, None, Some(1024 * 1024));
    let app = app(harness.config_with_cache(cache));
    let uri = "/download?url=https://youtu.be/range";

    let (status, headers, body) = request_with_headers(
        app.clone(),
        Method::GET,
        uri,
        None,
        header_map(&[(header::RANGE.as_str(), "bytes=0-3")]),
    )
    .await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body, b"fake");
    assert_eq!(headers[header::CONTENT_RANGE], "bytes 0-3/15");
    assert_eq!(headers[header::ACCEPT_RANGES], "bytes");
    assert_eq!(harness.runs(), 1);

    let (status, headers, body) = request_with_headers(
        app.clone(),
        Method::GET,
        uri,
        None,
        header_map(&[(header::RANGE.as_str(), "bytes=5-9")]),
    )
    .await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body, b"video");
    assert_eq!(headers[header::CONTENT_RANGE], "bytes 5-9/15");
    assert_eq!(harness.runs(), 1);

    let (status, headers, body) = request(app.clone(), Method::HEAD, uri, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.is_empty());
    assert_eq!(headers[header::CONTENT_LENGTH], "15");
    assert_eq!(headers[header::ACCEPT_RANGES], "bytes");
    assert_eq!(harness.runs(), 1);
    let etag = headers[header::ETAG].to_str().unwrap().to_string();

    let (status, _, body) = request_with_headers(
        app,
        Method::GET,
        uri,
        None,
        header_map(&[(header::IF_NONE_MATCH.as_str(), etag.as_str())]),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    assert!(body.is_empty());
    assert_eq!(harness.runs(), 1);
}

#[tokio::test]
async fn dedupes_concurrent_same_key_downloads() {
    let harness = Harness::new("sleep 0.4");
    let cache_dir = TempDir::new().unwrap();
    let cache = disk_cache(&cache_dir, None, Some(1024 * 1024));
    let app = app(harness.config_with_cache(cache));
    let payload = serde_json::json!({ "url": "https://youtu.be/concurrent" }).to_string();

    let (first, second) = tokio::join!(
        request(
            app.clone(),
            Method::POST,
            "/download",
            Some(payload.clone())
        ),
        request(app, Method::POST, "/download", Some(payload))
    );

    assert_eq!(first.0, StatusCode::OK);
    assert_eq!(second.0, StatusCode::OK);
    assert_eq!(first.2, b"fake video data");
    assert_eq!(second.2, b"fake video data");
    assert_eq!(
        harness.runs(),
        1,
        "same-key requests must share one yt-dlp run"
    );
}

#[tokio::test]
async fn evicts_least_recently_used_entries() {
    let harness = Harness::new("");
    let cache_dir = TempDir::new().unwrap();
    let cache = disk_cache(&cache_dir, None, Some(20));
    let app = app(harness.config_with_cache(cache));

    for url in ["https://youtu.be/first", "https://youtu.be/second"] {
        let payload = serde_json::json!({ "url": url }).to_string();
        let (status, _, body) =
            request(app.clone(), Method::POST, "/download", Some(payload)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, b"fake video data");
    }

    assert_eq!(harness.runs(), 2);
    let (status, _, body) = request(app, Method::GET, "/cache/stats", None).await;
    assert_eq!(status, StatusCode::OK);
    let stats: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(stats["entries"], 1);
    assert_eq!(stats["bytes"], 15);
    assert_eq!(stats["evictions"], 1);
    assert_eq!(
        stdfs::read_dir(cache_dir.path().join("objects"))
            .unwrap()
            .count(),
        1
    );
}

#[tokio::test]
async fn protects_cache_admin_routes_and_clears_entries() {
    let harness = Harness::new("");
    let cache_dir = TempDir::new().unwrap();
    let cache = disk_cache(&cache_dir, None, Some(1024 * 1024));
    let app = app(harness.config_with(
        Duration::from_secs(30),
        None,
        Some(cache),
        Some("secret".into()),
    ));

    let payload = serde_json::json!({ "url": "https://youtu.be/protected" }).to_string();
    let (status, _, _) = request(app.clone(), Method::POST, "/download", Some(payload)).await;
    assert_eq!(status, StatusCode::OK);

    let (status, _, _) = request(app.clone(), Method::GET, "/cache/stats", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let auth = header_map(&[(header::AUTHORIZATION.as_str(), "Bearer secret")]);
    let (status, _, body) =
        request_with_headers(app.clone(), Method::GET, "/cache/stats", None, auth.clone()).await;
    assert_eq!(status, StatusCode::OK);
    let stats: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(stats["entries"], 1);

    let (status, _, _) = request(app.clone(), Method::DELETE, "/cache", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _, body) =
        request_with_headers(app.clone(), Method::DELETE, "/cache", None, auth.clone()).await;
    assert_eq!(status, StatusCode::OK);
    let cleared: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(cleared["cleared"], 1);

    let (status, _, body) =
        request_with_headers(app, Method::GET, "/cache/stats", None, auth).await;
    assert_eq!(status, StatusCode::OK);
    let stats: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(stats["entries"], 0);
    assert_eq!(harness.runs(), 1);
}

#[tokio::test]
async fn stored_cookies_partition_the_cache() {
    let harness = Harness::new("");
    let cookies = TempDir::new().unwrap();
    let dir = cookies.path().join("store");
    stdfs::create_dir(&dir).unwrap();
    let cache_dir = TempDir::new().unwrap();
    let cache = disk_cache(&cache_dir, None, Some(1024 * 1024));
    let app = app(harness.config_full(
        Duration::from_secs(30),
        Duration::from_secs(30),
        None,
        Some(dir.clone()),
        Some(cache),
        None,
        MAX_CONCURRENT,
        MAX_FILESIZE,
    ));

    stdfs::write(
        dir.join("youtube.txt"),
        "# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t0\tSID\tone\n",
    )
    .unwrap();
    let payload = serde_json::json!({ "url": "https://youtu.be/stored" }).to_string();
    let (status, _, _) = request(
        app.clone(),
        Method::POST,
        "/download",
        Some(payload.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(harness.runs(), 1);

    stdfs::write(
        dir.join("youtube.txt"),
        "# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t0\tSID\ttwo\n",
    )
    .unwrap();
    let (status, _, _) = request(app, Method::POST, "/download", Some(payload)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        harness.runs(),
        2,
        "changed stored cookies must not reuse the cache entry"
    );
}

#[tokio::test]
async fn cache_uses_the_effective_selector_and_soft_preserves_conditional_responses() {
    let harness = Harness::new("");
    let cache_dir = TempDir::new().unwrap();
    let app = app(harness.config_with_cache(disk_cache(&cache_dir, None, None)));
    let url = "https://youtu.be/selector";
    let uri = query(&[("url", url), ("quality", "720")]);
    let (status, headers, _) = request(app.clone(), Method::GET, &uri, None).await;
    assert_eq!(status, StatusCode::OK);
    let explicit = json!({"url":url, "quality":"720","format":DEFAULT_FORMAT});
    let (status, _, _) = request(
        app.clone(),
        Method::POST,
        "/download",
        Some(explicit.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(harness.runs(), 2);
    let (status, _, _) = request_with_headers(
        app,
        Method::GET,
        &format!("{uri}&soft=1"),
        None,
        header_map(&[("if-none-match", headers[header::ETAG].to_str().unwrap())]),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
}

#[tokio::test]
async fn synchronous_requests_and_jobs_share_a_single_producer() {
    let harness = Harness::new(r#"while [ ! -f "$LOG/release" ]; do sleep 0.01; done"#);
    let dir = TempDir::new().unwrap();
    let config = harness.config_full(
        Duration::from_secs(10),
        Duration::from_secs(10),
        None,
        None,
        Some(disk_cache(&dir, None, None)),
        None,
        1,
        MAX_FILESIZE,
    );
    let app = app(config.clone());
    let payload = json!({"url":"https://youtu.be/shared"}).to_string();
    let first = submit(&app, &payload).await;
    wait_for_file(&harness.logs.path().join("runs.txt")).await;
    let second = submit(&app, &payload).await;
    let other = submit(&app, &payload).await;
    let sync = tokio::spawn(request(
        app.clone(),
        Method::POST,
        "/download",
        Some(payload),
    ));
    let (status, _, _) =
        request(app.clone(), Method::DELETE, &format!("/jobs/{other}"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(config.active.load(Ordering::Relaxed), 1);
    stdfs::write(harness.logs.path().join("release"), b"").unwrap();
    assert_eq!(sync.await.unwrap().2, b"fake video data");
    for id in [&first, &second] {
        wait_for_job(&app, id, |v| v["status"] == "done").await;
    }
    request(app.clone(), Method::DELETE, "/cache", None).await;
    for id in [&first, &second] {
        let response = request(app.clone(), Method::GET, &format!("/jobs/{id}/file"), None).await;
        assert_eq!(response.2, b"fake video data");
    }
    assert_eq!(harness.runs(), 1);
}

#[tokio::test]
async fn audio_ignores_video_conversion_and_reuses_the_file_for_jobs() {
    let harness = Harness::new("");
    let dir = TempDir::new().unwrap();
    let app = app(harness.config_with_cache(disk_cache(&dir, None, None)));
    let url = "https://youtu.be/audio";
    let uri = query(&[
        ("url", url),
        ("mode", "audio"),
        ("compatibility", "quicktime"),
        ("container", "webm"),
        ("quality", "720"),
    ]);
    let (status, headers, body) = request(app.clone(), Method::GET, &uri, None).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(headers[header::CONTENT_TYPE], "audio/mp4");
    assert!(headers[header::CONTENT_DISPOSITION]
        .to_str()
        .unwrap()
        .ends_with(".m4a"));

    let id = submit(&app, &json!({"url":url,"mode":"audio"}).to_string()).await;
    wait_for_job(&app, &id, |job| job["status"] == "done").await;
    let (status, job_headers, file) =
        request(app, Method::GET, &format!("/jobs/{id}/file"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(job_headers[header::CONTENT_TYPE], "audio/mp4");
    assert_eq!(
        job_headers[header::CONTENT_DISPOSITION],
        headers[header::CONTENT_DISPOSITION]
    );
    assert_eq!(file, body);
    assert_eq!(harness.runs(), 1);
}

#[tokio::test]
async fn effective_inputs_share_cache_entries_even_with_redundant_presets() {
    let harness = Harness::new("");
    let dir = TempDir::new().unwrap();
    let app = app(harness.config_with_cache(disk_cache(&dir, None, None)));
    let url = "https://youtu.be/overrides";
    for payload in [
        json!({"url":url,"format":"b","quality":"720","youtube_cookies":"SID=one"}),
        json!({"url":url,"format":"b","quality":"480","cookies":{"youtube":"Cookie: SID=one"}}),
        json!({"url":url,"mode":"audio","quality":"720","container":"webm"}),
        json!({"url":url,"mode":"audio"}),
    ] {
        let response = request(
            app.clone(),
            Method::POST,
            "/download",
            Some(payload.to_string()),
        )
        .await;
        assert_eq!(response.0, StatusCode::OK);
    }
    assert_eq!(harness.runs(), 2);
}

#[tokio::test]
async fn a_short_sync_deadline_does_not_cancel_the_shared_producer() {
    let harness = Harness::new(r#"while [ ! -f "$LOG/release" ]; do sleep 0.01; done"#);
    let dir = TempDir::new().unwrap();
    let app = app(harness.config_with_cache(disk_cache(&dir, None, None)));
    let url = "https://youtu.be/short";
    let id = submit(&app, &json!({"url":url}).to_string()).await;
    wait_for_file(&harness.logs.path().join("runs.txt")).await;
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        request(
            app.clone(),
            Method::POST,
            "/download",
            Some(json!({"url":url,"timeout_ms":100}).to_string()),
        ),
    )
    .await;
    stdfs::write(harness.logs.path().join("release"), b"").unwrap();
    assert_eq!(result.unwrap().0, StatusCode::GATEWAY_TIMEOUT);
    wait_for_job(&app, &id, |j| j["status"] == "done").await;
    assert_eq!(harness.runs(), 1);
}
