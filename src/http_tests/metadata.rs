use super::*;

#[tokio::test]
async fn probes_info_and_trims_formats() {
    let info = serde_json::json!({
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
    });
    let harness = Harness::new(&format!("printf '%s' '{info}'\nexit 0"));
    let app = app(harness.config(Duration::from_secs(30)));

    let (status, headers, body) = request(
        app,
        Method::GET,
        "/info?url=https://www.youtube.com/watch?v=abc",
        None,
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers[header::CONTENT_TYPE].to_str().unwrap(),
        "application/json"
    );
    let info: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(info["title"], "Example");
    assert_eq!(info["duration"], 42.5);
    assert_eq!(info["thumbnail"], "https://img.example/x.jpg");
    assert_eq!(info["uploader"], "Channel");
    assert_eq!(info["is_live"], false);
    assert_eq!(info["formats"][0]["height"], 1080);
    assert_eq!(info["formats"][0]["filesize"], 123);
    assert!(info["formats"][0].get("url").is_none());
    assert!(info["formats"][0].get("format_id").is_none());

    let args = stdfs::read_to_string(harness.logs.path().join("args.txt")).unwrap();
    assert_eq!(args.lines().next(), Some("-J"));
    assert_eq!(arg_value(&args, "--playlist-items"), "1");
}

#[tokio::test]
async fn info_reads_first_playlist_entry() {
    let info = serde_json::json!({
        "_type": "playlist",
        "entries": [
            { "title": "First", "formats": [] },
            { "title": "Second", "formats": [] }
        ]
    });
    let harness = Harness::new(&format!("printf '%s' '{info}'\nexit 0"));
    let app = app(harness.config(Duration::from_secs(30)));
    let payload = serde_json::json!({ "url": "https://x.com/user/status/1" }).to_string();

    let (status, _, body) = request(app, Method::POST, "/info", Some(payload)).await;

    assert_eq!(status, StatusCode::OK);
    let info: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(info["title"], "First");
}

#[tokio::test]
async fn info_times_out_with_gateway_timeout() {
    let harness = Harness::new("sleep 5");
    let app =
        app(harness.config_with_info_timeout(Duration::from_secs(30), Duration::from_millis(100)));
    let payload = serde_json::json!({ "url": "https://youtu.be/abc" }).to_string();

    let started = std::time::Instant::now();
    let (status, _, body) = request(app, Method::POST, "/info", Some(payload)).await;

    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    let error: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(error["code"], 504);
    assert!(error["hint"].is_string());
}

#[tokio::test]
async fn reports_health_with_ytdlp_version() {
    let harness = Harness::new("");
    let mut config = harness.config(Duration::from_secs(30));
    Arc::get_mut(&mut config).unwrap().ytdlp_version = ytdlp_version(&config).await;
    stdfs::remove_file(&harness.script).unwrap();
    let app = app(config);

    let (status, headers, body) = request(app, Method::GET, "/healthz", None).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers[header::CONTENT_TYPE].to_str().unwrap(),
        "application/json"
    );
    assert!(headers.contains_key("x-request-id"));
    let health: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(health["status"], "ok");
    assert_eq!(health["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(health["ytdlp_version"], "v2026.10.26");
    assert_eq!(health["active_jobs"], 0);
    assert!(health["cache_bytes"].is_null());
    assert!(health["disk_free_bytes"].is_u64() || health["disk_free_bytes"].is_null());
    assert!(health["uptime_seconds"].is_u64());
}
