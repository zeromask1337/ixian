use super::*;

#[tokio::test]
async fn streams_download_and_cleans_temp_files() {
    let harness = Harness::new("");
    let app = app(harness.config(Duration::from_secs(30)));
    let payload =
        r#"{"url":"https://www.youtube.com/watch?v=abc","format":"b[ext=mp4]"}"#.to_string();

    let (status, headers, body) = request(app, Method::POST, "/download", Some(payload)).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE].to_str().unwrap(), "video/mp4");
    assert_eq!(headers["x-ixian-platform"].to_str().unwrap(), "youtube");
    let disposition = headers[header::CONTENT_DISPOSITION].to_str().unwrap();
    assert!(
        disposition.contains("filename*=UTF-8''fake.mp4"),
        "{disposition}"
    );
    assert!(!disposition.contains("ixian-"), "{disposition}");
    assert_eq!(body, b"fake video data");
    let dir_mode = stdfs::read_to_string(harness.logs.path().join("dirmode.txt")).unwrap();
    assert_eq!(dir_mode.trim(), "700");
    tokio::task::yield_now().await;
    assert_eq!(stdfs::read_dir(harness.tmp.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn passes_plugin_dir_when_configured() {
    let harness = Harness::new("");
    let plugins = harness.tmp.path().join("plugins");
    stdfs::create_dir(&plugins).unwrap();
    let app = app(harness.config_with_plugin_dir(Duration::from_secs(30), Some(plugins.clone())));
    let payload = serde_json::json!({ "url": "https://youtu.be/abc" }).to_string();

    let (status, _, _) = request(app, Method::POST, "/download", Some(payload)).await;

    assert_eq!(status, StatusCode::OK);
    let args = stdfs::read_to_string(harness.logs.path().join("args.txt")).unwrap();
    let lines: Vec<&str> = args.lines().collect();
    let index = lines
        .iter()
        .position(|arg| *arg == "--plugin-dirs")
        .unwrap();
    assert_eq!(lines[index + 1], plugins.to_string_lossy().as_ref());
}

#[tokio::test]
async fn limits_downloads_to_first_playlist_item() {
    let harness = Harness::new("");
    let app = app(harness.config(Duration::from_secs(30)));
    let payload = serde_json::json!({ "url": "https://x.com/user/status/1" }).to_string();

    let (status, _, _) = request(app, Method::POST, "/download", Some(payload)).await;

    assert_eq!(status, StatusCode::OK);
    let args = stdfs::read_to_string(harness.logs.path().join("args.txt")).unwrap();
    let lines: Vec<&str> = args.lines().collect();
    let index = lines
        .iter()
        .position(|arg| *arg == "--playlist-items")
        .unwrap();
    assert_eq!(lines[index + 1], "1");
}

#[tokio::test]
async fn picks_requested_playlist_item() {
    let harness = Harness::new("");
    stdfs::write(harness.logs.path().join("items"), "3").unwrap();
    let app = app(harness.config(Duration::from_secs(30)));
    let payload =
        serde_json::json!({ "url": "https://x.com/user/status/1", "item": 2 }).to_string();

    let (status, headers, body) = request(app, Method::POST, "/download", Some(payload)).await;

    assert_eq!(status, StatusCode::OK);
    let disposition = headers[header::CONTENT_DISPOSITION].to_str().unwrap();
    assert!(disposition.contains("item2.mp4"), "{disposition}");
    assert_eq!(body, b"item 2");
    let args = stdfs::read_to_string(harness.logs.path().join("args.txt")).unwrap();
    assert_eq!(arg_value(&args, "--playlist-items"), "2");
}

#[tokio::test]
async fn audio_mode_extracts_m4a() {
    let harness = Harness::new("");
    let app = app(harness.config(Duration::from_secs(30)));
    let payload = serde_json::json!({
        "url": "https://www.youtube.com/watch?v=abc",
        "mode": "audio",
    })
    .to_string();

    let (status, headers, body) = request(app, Method::POST, "/download", Some(payload)).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE].to_str().unwrap(), "audio/mp4");
    assert!(headers[header::CONTENT_DISPOSITION]
        .to_str()
        .unwrap()
        .contains("fake.m4a"));
    assert_eq!(body, b"fake video data");
    let args = stdfs::read_to_string(harness.logs.path().join("args.txt")).unwrap();
    assert_eq!(arg_value(&args, "-f"), "ba/b");
    assert!(args.lines().any(|arg| arg == "-x"), "{args}");
    assert_eq!(arg_value(&args, "--audio-format"), "m4a");
    assert_eq!(arg_value(&args, "--audio-quality"), "0");
    assert!(
        !args.lines().any(|arg| arg == "--merge-output-format"),
        "{args}"
    );
}

#[tokio::test]
async fn audio_requests_do_not_serve_unconverted_video() {
    let harness = Harness::new("ext=mp4");
    let app = app(harness.config(Duration::from_secs(30)));
    let uri = "/download?url=https://youtu.be/abc&mode=audio";
    let (status, headers, body) = request(app, Method::GET, uri, None).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    let error: Value = serde_json::from_slice(&body).unwrap();
    assert!(error["error"].as_str().unwrap().contains("m4a"));
}

#[tokio::test]
async fn mp3_download_uses_the_requested_selector_and_audio_headers() {
    let harness = Harness::new("");
    let app = app(harness.config(Duration::from_secs(30)));
    let payload = json!({
        "url": "https://youtu.be/abc",
        "mode": "audio",
        "audio_format": "mp3",
        "format": "b[ext=mp4]",
        "inline": true,
    });
    let (status, headers, _) =
        request(app, Method::POST, "/download", Some(payload.to_string())).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "audio/mpeg");
    assert_eq!(
        headers[header::CONTENT_DISPOSITION],
        "inline; filename*=UTF-8''fake.mp3"
    );
    let args = stdfs::read_to_string(harness.logs.path().join("args.txt")).unwrap();
    assert_eq!(arg_value(&args, "-f"), "b[ext=mp4]");
    assert_eq!(arg_value(&args, "--audio-format"), "mp3");
}

#[tokio::test]
async fn maps_quality_and_container_args() {
    let harness = Harness::new("");
    let app = app(harness.config(Duration::from_secs(30)));

    let payload = serde_json::json!({
        "url": "https://youtu.be/abc",
        "quality": "720",
    })
    .to_string();
    let (status, _, _) = request(app.clone(), Method::POST, "/download", Some(payload)).await;
    assert_eq!(status, StatusCode::OK);
    let args = stdfs::read_to_string(harness.logs.path().join("args.txt")).unwrap();
    let selector = arg_value(&args, "-f");
    assert!(selector.contains("height<=720"), "{selector}");
    assert_eq!(arg_value(&args, "--merge-output-format"), "mp4");

    let payload = serde_json::json!({
        "url": "https://youtu.be/abc",
        "container": "webm",
    })
    .to_string();
    let (status, headers, _) = request(app.clone(), Method::POST, "/download", Some(payload)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers[header::CONTENT_TYPE].to_str().unwrap(),
        "video/webm"
    );
    let args = stdfs::read_to_string(harness.logs.path().join("args.txt")).unwrap();
    assert_eq!(arg_value(&args, "--merge-output-format"), "webm");

    let payload = serde_json::json!({
        "url": "https://youtu.be/abc",
        "quality": "720",
        "format": "b[ext=webm]",
    })
    .to_string();
    let (status, _, _) = request(app, Method::POST, "/download", Some(payload)).await;
    assert_eq!(status, StatusCode::OK);
    let args = stdfs::read_to_string(harness.logs.path().join("args.txt")).unwrap();
    assert_eq!(arg_value(&args, "-f"), "b[ext=webm]");
}

#[tokio::test]
async fn rejects_invalid_presets() {
    let harness = Harness::new("");
    let app = app(harness.config(Duration::from_secs(30)));

    for payload in [
        json!({ "url": "https://youtu.be/abc", "mode": "radio" }),
        json!({ "url": "https://youtu.be/abc", "mode": true }),
        json!({ "url": "https://youtu.be/abc", "mode": "audio", "audio_format": 1 }),
        json!({ "url": "https://youtu.be/abc", "mode": "audio", "audio_format": "mp4" }),
        json!({ "url": "https://youtu.be/abc", "mode": "video", "audio_format": "mp3" }),
        json!({ "url": "https://youtu.be/abc", "quality": "144" }),
        json!({ "url": "https://youtu.be/abc", "container": "mkv" }),
        json!({ "url": "https://youtu.be/abc", "item": 0 }),
    ] {
        let (status, _, body) = request(
            app.clone(),
            Method::POST,
            "/download",
            Some(payload.to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{payload}");
        let error: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(error["code"], 400, "{payload}");
    }
}

#[tokio::test]
async fn downloads_tiktok_with_default_format() {
    let harness = Harness::new("");
    let app = app(harness.config(Duration::from_secs(30)));
    let payload = serde_json::json!({ "url": "https://vm.tiktok.com/ZMabc/" }).to_string();

    let (status, headers, _) = request(app, Method::POST, "/download", Some(payload)).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["x-ixian-platform"].to_str().unwrap(), "tiktok");
    let args = stdfs::read_to_string(harness.logs.path().join("args.txt")).unwrap();
    let lines: Vec<&str> = args.lines().collect();
    let index = lines.iter().position(|arg| *arg == "-f").unwrap();
    assert_eq!(lines[index + 1], DEFAULT_FORMAT);
}

#[tokio::test]
async fn passes_hardening_flags_and_double_dash() {
    let harness = Harness::new("");
    let app = app(harness.config(Duration::from_secs(30)));
    let payload = serde_json::json!({ "url": "https://www.youtube.com/watch?v=abc" }).to_string();

    let (status, _, _) = request(app, Method::POST, "/download", Some(payload)).await;

    assert_eq!(status, StatusCode::OK);
    let args = stdfs::read_to_string(harness.logs.path().join("args.txt")).unwrap();
    let lines: Vec<&str> = args.lines().collect();
    assert_eq!(lines[lines.len() - 2], "--");
    assert_eq!(
        lines[lines.len() - 1],
        "https://www.youtube.com/watch?v=abc"
    );
    let value_of = |flag: &str| {
        let index = lines.iter().position(|arg| *arg == flag).unwrap();
        lines[index + 1]
    };
    assert_eq!(
        value_of("--socket-timeout"),
        SOCKET_TIMEOUT_SECS.to_string()
    );
    assert_eq!(value_of("--retries"), RETRIES.to_string());
    assert_eq!(value_of("--max-filesize"), MAX_FILESIZE.to_string());
}

#[tokio::test]
async fn passes_embed_and_sponsorblock_options_to_ytdlp() {
    let harness = Harness::new("");
    let app = app(harness.config(Duration::from_secs(30)));
    let payload = serde_json::json!({
        "url": "https://youtu.be/abc",
        "embed": ["subs", "thumbnail", "metadata"],
        "sponsorblock": "remove",
    })
    .to_string();

    let (status, _, _) = request(app, Method::POST, "/download", Some(payload)).await;

    assert_eq!(status, StatusCode::OK);
    let args = stdfs::read_to_string(harness.logs.path().join("args.txt")).unwrap();
    let lines: Vec<&str> = args.lines().collect();
    for flag in ["--embed-subs", "--embed-thumbnail", "--embed-metadata"] {
        assert!(lines.contains(&flag), "{args}");
    }
    let index = lines
        .iter()
        .position(|arg| *arg == "--sponsorblock-remove")
        .unwrap();
    assert_eq!(lines[index + 1], "all");
    assert!(!lines.contains(&"--sponsorblock-mark"));
}

#[tokio::test]
async fn unconsumed_body_releases_execution_slot_and_still_streams() {
    let harness = Harness::new("");
    let config = harness.config_with_limits(None, Duration::from_secs(30), 1, MAX_FILESIZE);
    let app = app(config.clone());
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/download?url=https://youtu.be/one")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(config.downloads.available_permits(), 1);
    let other = request(app, Method::GET, "/download?url=https://youtu.be/two", None).await;
    assert_eq!(other.0, StatusCode::OK);
    assert_eq!(
        response.into_body().collect().await.unwrap().to_bytes(),
        b"fake video data".as_slice()
    );
}

#[tokio::test]
async fn soft_errors_preserve_unsatisfiable_range_statuses() {
    let harness = Harness::new("");
    let app = app(harness.config(Duration::from_secs(30)));
    let (status, headers, _) = request_with_headers(
        app,
        Method::GET,
        "/download?url=https://youtu.be/test&soft=1",
        None,
        header_map(&[("range", "bytes=9999-")]),
    )
    .await;
    assert_eq!(status, StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(headers[header::CONTENT_RANGE], "bytes */15");
}
