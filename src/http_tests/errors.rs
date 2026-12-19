use super::*;

#[tokio::test]
async fn classifies_download_errors_with_code_and_hint() {
    let harness = Harness::new("echo 'ERROR: [youtube] abc: Video unavailable' >&2; exit 1");
    let app = app(harness.config(Duration::from_secs(30)));
    let payload = serde_json::json!({ "url": "https://youtu.be/abc" }).to_string();

    let (status, _, body) = request(app, Method::POST, "/download", Some(payload)).await;

    assert_eq!(status, StatusCode::NOT_FOUND);
    let error: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(error["code"], 404);
    assert!(error["hint"].is_string());
}

#[tokio::test]
async fn shortcut_clients_get_error_json_with_200() {
    let harness = Harness::new("echo 'ERROR: [youtube] abc: Video unavailable' >&2; exit 1");
    let app = app(harness.config(Duration::from_secs(30)));
    let payload = serde_json::json!({ "url": "https://youtu.be/abc" }).to_string();
    let mut headers = HeaderMap::new();
    headers.insert(
        header::USER_AGENT,
        HeaderValue::from_static("Shortcuts/1 CFNetwork/1 Darwin/1"),
    );

    let (status, _, body) =
        request_with_headers(app, Method::POST, "/download", Some(payload), headers).await;

    // Shortcuts drops non-2xx bodies, so it must see the real error as JSON.
    assert_eq!(status, StatusCode::OK);
    let error: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(error["code"], 404);
    assert!(error["hint"].is_string());
}

#[tokio::test]
async fn youtube_solver_failure_shows_a_short_message_in_shortcuts() {
    let harness = Harness::new(
        r#"echo 'WARNING: [youtube] [jsc] Error solving 2 challenge requests using "node" provider
TypeError: a.addOnDisposeCallback is not a function
    at eval (anonymous_script:4265:7)
ERROR: unable to download video data: HTTP Error 403: Forbidden' >&2; exit 1"#,
    );
    let app = app(harness.config(Duration::from_secs(30)));
    let (status, _, body) = request(
        app,
        Method::GET,
        "/download?url=https://youtu.be/abc&mode=audio&soft=1",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let error: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(error["code"], 403);
    assert_eq!(error["error"], "YouTube player verification failed.");
    assert!(error["hint"].as_str().unwrap().contains("yt-dlp"));
}

#[tokio::test]
async fn soft_query_asks_for_error_json_with_200() {
    let harness = Harness::new("echo 'extractor exploded' >&2; exit 1");
    let app = app(harness.config(Duration::from_secs(30)));
    let payload = serde_json::json!({ "url": "https://youtu.be/abc" }).to_string();

    let (status, _, body) = request(app, Method::POST, "/download?soft=1", Some(payload)).await;

    assert_eq!(status, StatusCode::OK);
    let error: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(error["code"], 502);
}

#[tokio::test]
async fn reports_ytdlp_failures_as_bad_gateway() {
    let harness = Harness::new("echo 'extractor exploded' >&2; exit 1");
    let app = app(harness.config(Duration::from_secs(30)));
    let payload = serde_json::json!({
        "url": "https://www.instagram.com/reel/abc/",
        "cookies": { "instagram": "sessionid=bad" },
    })
    .to_string();

    let (status, _, body) = request(app, Method::POST, "/download", Some(payload)).await;

    assert_eq!(status, StatusCode::BAD_GATEWAY);
    let error: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(error["error"], "extractor exploded");
    assert_eq!(error["hint"], COOKIE_HINT);
    tokio::task::yield_now().await;
    assert_eq!(stdfs::read_dir(harness.tmp.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn times_out_without_waiting_for_child_pipes() {
    let harness = Harness::new("sleep 5");
    let app = app(harness.config(Duration::from_secs(30)));
    let payload = serde_json::json!({
        "url": "https://youtu.be/abc",
        "timeoutMs": 100,
    })
    .to_string();

    let started = std::time::Instant::now();
    let (status, _, body) = request(app, Method::POST, "/download", Some(payload)).await;

    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    let error: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(error["code"], 504);
    assert!(
        error["error"].as_str().unwrap().contains("timed out"),
        "{error}"
    );
    assert_eq!(stdfs::read_dir(harness.tmp.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn validates_requests() {
    let harness = Harness::new("");
    let app = app(harness.config(Duration::from_secs(30)));

    let (status, _, body) = request(app.clone(), Method::GET, "/download", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let error: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(error["error"], "missing 'url' query parameter");

    let payload = r#"{"url":"https://example.com/video","platform":"vimeo"}"#.to_string();
    let (status, _, body) = request(app.clone(), Method::POST, "/download", Some(payload)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let error: Value = serde_json::from_slice(&body).unwrap();
    assert!(error["error"]
        .as_str()
        .unwrap()
        .contains("unknown platform"));

    let payload = r#"{"url":"https://example.com/video"}"#.to_string();
    let (status, _, body) = request(app.clone(), Method::POST, "/download", Some(payload)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let error: Value = serde_json::from_slice(&body).unwrap();
    assert!(error["error"]
        .as_str()
        .unwrap()
        .contains("cannot detect platform"));

    let payload = r#"{"url":"https://www.youtube.com/watch\?v\=abc"}"#.to_string();
    let (status, _, _) = request(app.clone(), Method::POST, "/download", Some(payload)).await;
    assert_eq!(status, StatusCode::OK);

    let (status, _, body) = request(app, Method::PUT, "/download", None).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    let error: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(error["error"], "method not allowed");
}

#[tokio::test]
async fn rejects_urls_outside_the_platform_allowlist() {
    let harness = Harness::new("");
    let app = app(harness.config(Duration::from_secs(30)));

    let uri = query(&[("url", "http://127.0.0.1/video"), ("platform", "youtube")]);
    let (status, _, body) = request(app.clone(), Method::GET, &uri, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let error: Value = serde_json::from_slice(&body).unwrap();
    assert!(
        error["error"].as_str().unwrap().contains("not allowed"),
        "{error}"
    );

    for (url, platform) in [
        ("https://x.com/user/status/1", "youtube"),
        ("file:///etc/passwd", "youtube"),
        ("ftp://youtu.be/abc", "youtube"),
        ("--exec=rm -rf /", "youtube"),
    ] {
        let payload = serde_json::json!({ "url": url, "platform": platform }).to_string();
        let (status, _, _) = request(app.clone(), Method::POST, "/download", Some(payload)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{url}");
    }
    assert_eq!(stdfs::read_dir(harness.tmp.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn accepts_both_timeout_names() {
    let harness = Harness::new("sleep 5");
    let app = app(harness.config(Duration::from_secs(30)));

    for name in ["timeout_ms", "timeoutMs"] {
        let uri = query(&[("url", "https://youtu.be/abc"), (name, "100")]);
        let started = std::time::Instant::now();
        let (status, _, _) = request(app.clone(), Method::GET, &uri, None).await;
        assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "GET {name}");
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    for name in ["timeout_ms", "timeoutMs"] {
        let payload = if name == "timeout_ms" {
            serde_json::json!({ "url": "https://youtu.be/abc", "timeout_ms": 100 }).to_string()
        } else {
            serde_json::json!({ "url": "https://youtu.be/abc", "timeoutMs": 100 }).to_string()
        };
        let started = std::time::Instant::now();
        let (status, _, _) = request(app.clone(), Method::POST, "/download", Some(payload)).await;
        assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "POST {name}");
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}

#[tokio::test]
async fn rejects_invalid_and_oversized_timeouts() {
    let harness = Harness::new("");
    let app = app(harness.config(Duration::from_secs(30)));

    for payload in [
        serde_json::json!({ "url": "https://youtu.be/abc", "timeout_ms": "nope" }),
        serde_json::json!({ "url": "https://youtu.be/abc", "timeoutMs": 0 }),
        serde_json::json!({ "url": "https://youtu.be/abc", "timeout_ms": MAX_TIMEOUT_MS + 1 }),
    ] {
        let (status, _, _) = request(
            app.clone(),
            Method::POST,
            "/download",
            Some(payload.to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{payload}");
    }
    assert_eq!(stdfs::read_dir(harness.tmp.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn bounds_stderr_capture() {
    let harness = Harness::new("yes x | head -c 100000 >&2; exit 1");
    let app = app(harness.config(Duration::from_secs(30)));
    let payload = serde_json::json!({ "url": "https://youtu.be/abc" }).to_string();

    let (status, _, body) = request(app, Method::POST, "/download", Some(payload)).await;

    assert_eq!(status, StatusCode::BAD_GATEWAY);
    let error: Value = serde_json::from_slice(&body).unwrap();
    let message = error["error"].as_str().unwrap();
    assert!(!message.is_empty());
    assert!(
        message.len() <= MAX_STDERR_BYTES,
        "stderr was {} bytes",
        message.len()
    );
}

#[tokio::test]
async fn rejects_output_over_max_filesize() {
    let harness = Harness::new("");
    let app = app(harness.config_with_limits(None, Duration::from_secs(30), MAX_CONCURRENT, 4));
    let payload = serde_json::json!({ "url": "https://youtu.be/abc" }).to_string();

    let (status, _, body) = request(app, Method::POST, "/download", Some(payload)).await;

    assert_eq!(status, StatusCode::BAD_GATEWAY);
    let error: Value = serde_json::from_slice(&body).unwrap();
    assert!(
        error["error"].as_str().unwrap().contains("limit"),
        "{error}"
    );
}

#[tokio::test]
async fn returns_429_when_concurrency_is_exhausted() {
    let harness = Harness::new("sleep 30");
    let app = app(harness.config_with_limits(None, Duration::from_secs(60), 1, MAX_FILESIZE));
    let payload = serde_json::json!({ "url": "https://youtu.be/abc" }).to_string();
    let first = tokio::spawn(request(
        app.clone(),
        Method::POST,
        "/download",
        Some(payload.clone()),
    ));
    wait_for_file(&harness.logs.path().join("args.txt")).await;

    let (status, _, body) = request(app, Method::POST, "/download", Some(payload)).await;

    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let error: Value = serde_json::from_slice(&body).unwrap();
    assert!(
        error["error"].as_str().unwrap().contains("concurrent"),
        "{error}"
    );
    first.abort();
    let _ = first.await;
}

#[tokio::test]
async fn kills_process_group_on_timeout() {
    let harness = Harness::new("sleep 30 & echo $! > \"$LOG/grandchild.pid\"; sleep 30");
    let app = app(harness.config(Duration::from_secs(30)));
    let payload =
        serde_json::json!({ "url": "https://youtu.be/abc", "timeout_ms": 1000 }).to_string();

    let started = std::time::Instant::now();
    let (status, _, body) = request(app, Method::POST, "/download", Some(payload)).await;

    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
    assert!(started.elapsed() < Duration::from_secs(3));
    let error: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(error["code"], 504);
    assert!(
        error["error"].as_str().unwrap().contains("timed out"),
        "{error}"
    );
    let pid = stdfs::read_to_string(harness.logs.path().join("grandchild.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_process_dies(pid).await;
}

#[tokio::test]
async fn kills_process_group_when_request_is_cancelled() {
    let harness = Harness::new("sleep 30 & echo $! > \"$LOG/grandchild.pid\"; sleep 30");
    let app = app(harness.config(Duration::from_secs(60)));
    let payload = serde_json::json!({ "url": "https://youtu.be/abc" }).to_string();
    let task = tokio::spawn(request(app, Method::POST, "/download", Some(payload)));
    wait_for_file(&harness.logs.path().join("grandchild.pid")).await;

    task.abort();
    let _ = task.await;

    let pid = stdfs::read_to_string(harness.logs.path().join("grandchild.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_process_dies(pid).await;
}

#[tokio::test]
async fn bounds_post_exit_pipe_drain() {
    let harness = Harness::new("sleep 30 1>/dev/null & echo $! > \"$LOG/grandchild.pid\"");
    let app = app(harness.config(Duration::from_secs(30)));
    let payload = serde_json::json!({ "url": "https://youtu.be/abc" }).to_string();

    let started = std::time::Instant::now();
    let (status, _, body) = request(app, Method::POST, "/download", Some(payload)).await;

    assert_eq!(status, StatusCode::OK);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(body, b"fake video data");
    let pid = stdfs::read_to_string(harness.logs.path().join("grandchild.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_process_dies(pid).await;
}
