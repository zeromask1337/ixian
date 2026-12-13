use super::*;

#[tokio::test]
async fn runs_jobs_reports_progress_and_serves_ranges() {
    let harness = Harness::new(
        r#"printf 'ixian-progress|5|10|NA|2|50.0%%\n'
sleep 1
printf 'ixian-progress|10|10|10|0|100.0%%\n'"#,
    );
    let app = app(harness.config(Duration::from_secs(30)));
    let payload = serde_json::json!({
        "url": "https://www.youtube.com/watch?v=abc",
        "format": "b[ext=mp4]",
    })
    .to_string();

    let (status, _, body) = request(app.clone(), Method::POST, "/jobs", Some(payload)).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let created: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(created["status"], "queued");
    assert_eq!(created["position"], 1);
    let id = created["id"].as_str().unwrap().to_string();

    let running = wait_for_job(&app, &id, |job| job["bytes"].as_u64().unwrap_or(0) >= 5).await;
    assert_eq!(running["status"], "running");
    assert_eq!(running["progress"], 50.0);
    assert_eq!(running["bytes"], 5);
    assert_eq!(running["total_bytes"], 10);
    assert_eq!(running["eta"], 2);
    assert!(running["error"].is_null());

    let done = wait_for_job(&app, &id, |job| job["status"] == "done").await;
    assert_eq!(done["progress"], 100.0);
    assert_eq!(done["bytes"], 15);
    assert_eq!(done["total_bytes"], 15);
    assert_eq!(done["eta"], 0);
    assert!(done["error"].is_null());

    let args = stdfs::read_to_string(harness.logs.path().join("args.txt")).unwrap();
    let lines: Vec<&str> = args.lines().collect();
    assert!(lines.contains(&"--newline"), "{args}");
    assert!(lines.contains(&"--progress-template"), "{args}");
    assert!(!lines.contains(&"--print"), "{args}");
    let index = lines
        .iter()
        .position(|arg| *arg == "--print-to-file")
        .unwrap();
    assert_eq!(lines[index + 1], "after_move:filepath");
    assert_eq!(lines[lines.len() - 2], "--");
    assert!(index + 2 < lines.len() - 2);
    assert!(args.contains("ixian-progress|%(progress.downloaded_bytes)s"));

    let path = format!("/jobs/{id}/file");
    let (status, headers, body) = request(app.clone(), Method::GET, &path, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"fake video data");
    assert_eq!(headers[header::CONTENT_LENGTH], "15");
    assert_eq!(headers[header::ACCEPT_RANGES], "bytes");
    assert_eq!(headers["x-ixian-platform"], "youtube");

    let (status, headers, body) = request_with_headers(
        app.clone(),
        Method::GET,
        &path,
        None,
        header_map(&[(header::RANGE.as_str(), "bytes=5-9")]),
    )
    .await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(headers[header::CONTENT_RANGE], "bytes 5-9/15");
    assert_eq!(headers[header::CONTENT_LENGTH], "5");
    assert_eq!(body, b"video");

    let (status, headers, body) = request_with_headers(
        app.clone(),
        Method::GET,
        &path,
        None,
        header_map(&[(header::RANGE.as_str(), "bytes=-4")]),
    )
    .await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(headers[header::CONTENT_RANGE], "bytes 11-14/15");
    assert_eq!(body, b"data");

    let (status, headers, body) = request(app.clone(), Method::HEAD, &path, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_LENGTH], "15");
    assert!(body.is_empty());

    let (status, headers, body) = request_with_headers(
        app.clone(),
        Method::GET,
        &path,
        None,
        header_map(&[(header::RANGE.as_str(), "bytes=99-")]),
    )
    .await;
    assert_eq!(status, StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(headers[header::CONTENT_RANGE], "bytes */15");
    assert!(body.is_empty());

    let (status, _, _) =
        request(app, Method::GET, &format!("/jobs/{}", Uuid::new_v4()), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn cancels_queued_and_running_jobs_and_bounds_the_queue() {
    let harness = Harness::new("sleep 5");
    let config = harness.config_with_job_limits(
        Duration::from_secs(30),
        None,
        1,
        1,
        Duration::from_secs(3_600),
    );
    let app = app(config);
    let payload = serde_json::json!({ "url": "https://youtu.be/abc" }).to_string();

    let (status, _, body) =
        request(app.clone(), Method::POST, "/jobs", Some(payload.clone())).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let first: Value = serde_json::from_slice(&body).unwrap();
    let first_id = first["id"].as_str().unwrap().to_string();
    wait_for_job(&app, &first_id, |job| job["status"] == "running").await;

    let (status, _, body) =
        request(app.clone(), Method::POST, "/jobs", Some(payload.clone())).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let second: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(second["status"], "queued");
    assert_eq!(second["position"], 1);
    let second_id = second["id"].as_str().unwrap().to_string();

    let (status, _, body) = request(app.clone(), Method::POST, "/jobs", Some(payload)).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let error: Value = serde_json::from_slice(&body).unwrap();
    assert!(error["error"].as_str().unwrap().contains("queue is full"));

    let (status, _, body) = request(
        app.clone(),
        Method::DELETE,
        &format!("/jobs/{second_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let cancelled: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(cancelled["status"], "cancelled");
    assert!(cancelled["error"].is_null());

    let second = wait_for_job(&app, &second_id, |job| job["status"] == "cancelled").await;
    assert_eq!(second["position"], 0);

    let (status, _, body) = request(
        app.clone(),
        Method::DELETE,
        &format!("/jobs/{first_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let cancelled: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(stdfs::read_dir(harness.tmp.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn cancel_kills_the_whole_process_group() {
    let harness = Harness::new(
        r#"( sleep 1; printf alive > "$LOG/alive" ) &
echo $! > "$LOG/child.pid"
wait"#,
    );
    let app = app(harness.config(Duration::from_secs(30)));
    let payload = serde_json::json!({ "url": "https://youtu.be/abc" }).to_string();

    let (status, _, body) = request(app.clone(), Method::POST, "/jobs", Some(payload)).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let id: Value = serde_json::from_slice(&body).unwrap();
    let id = id["id"].as_str().unwrap().to_string();
    wait_for_job(&app, &id, |job| job["status"] == "running").await;

    let child_file = harness.logs.path().join("child.pid");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !child_file.exists() {
        assert!(Instant::now() < deadline, "stub did not start its child");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let (status, _, body) =
        request(app.clone(), Method::DELETE, &format!("/jobs/{id}"), None).await;
    assert_eq!(status, StatusCode::OK);
    let cancelled: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(cancelled["status"], "cancelled");

    tokio::time::sleep(Duration::from_millis(1_300)).await;
    assert!(
        !harness.logs.path().join("alive").exists(),
        "child survived job cancellation"
    );
}

#[tokio::test]
async fn times_out_jobs_and_cleans_their_files() {
    let harness = Harness::new("sleep 5");
    let app = app(harness.config(Duration::from_secs(30)));
    let payload = serde_json::json!({
        "url": "https://youtu.be/abc",
        "timeoutMs": 100,
    })
    .to_string();

    let (status, _, body) = request(app.clone(), Method::POST, "/jobs", Some(payload)).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let created: Value = serde_json::from_slice(&body).unwrap();
    let id = created["id"].as_str().unwrap().to_string();

    let failed = wait_for_job(&app, &id, |job| job["status"] == "failed").await;
    assert!(failed["error"]["error"]
        .as_str()
        .unwrap()
        .contains("timed out"));
    assert_eq!(failed["error"]["code"], "timeout");
    assert!(failed["error"]["hint"].is_null());
    assert!(failed["eta"].is_null());
    assert_eq!(stdfs::read_dir(harness.tmp.path()).unwrap().count(), 0);

    let (status, _, _) = request(app, Method::GET, &format!("/jobs/{id}/file"), None).await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn cleans_up_expired_jobs() {
    let harness = Harness::new("");
    let config = harness.config_with_job_limits(
        Duration::from_secs(30),
        None,
        1,
        4,
        Duration::from_millis(0),
    );
    let jobs = Arc::new(Jobs::new(&config));
    let app = app_with_jobs(config, Arc::clone(&jobs));
    let payload = serde_json::json!({ "url": "https://youtu.be/abc" }).to_string();

    let (status, _, body) = request(app.clone(), Method::POST, "/jobs", Some(payload)).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let created: Value = serde_json::from_slice(&body).unwrap();
    let id = created["id"].as_str().unwrap().to_string();
    wait_for_job(&app, &id, |job| job["status"] == "done").await;
    assert_eq!(stdfs::read_dir(harness.tmp.path()).unwrap().count(), 1);

    jobs.cleanup_expired();

    let (status, _, _) = request(app, Method::GET, &format!("/jobs/{id}"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(stdfs::read_dir(harness.tmp.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn jobs_use_the_disk_cache() {
    let harness = Harness::new("");
    let cache_dir = TempDir::new().unwrap();
    let cache = disk_cache(&cache_dir, None, Some(1024 * 1024));
    let app = app(harness.config_with_cache(cache));
    let payload = serde_json::json!({ "url": "https://youtu.be/job-cache" }).to_string();

    let (status, _, body) =
        request(app.clone(), Method::POST, "/jobs", Some(payload.clone())).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let created: Value = serde_json::from_slice(&body).unwrap();
    let id = created["id"].as_str().unwrap().to_string();
    wait_for_job(&app, &id, |job| job["status"] == "done").await;
    assert_eq!(harness.runs(), 1);

    let (status, _, body) = request(app, Method::POST, "/download", Some(payload)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"fake video data");
    assert_eq!(
        harness.runs(),
        1,
        "the job result should populate the cache"
    );
}

fn blocking_converter(
    harness: &Harness,
    cache_dir: &TempDir,
    probe: bool,
) -> (Arc<Config>, PathBuf) {
    let mut config = harness.config_with_cache(disk_cache(cache_dir, None, None));
    let pid = harness.logs.path().join("converter.pid");
    let script = harness.logs.path().join("converter.sh");
    stdfs::write(
        &script,
        format!("#!/bin/sh\necho $$ > '{}'\nexec sleep 30\n", pid.display()),
    )
    .unwrap();
    stdfs::set_permissions(&script, stdfs::Permissions::from_mode(0o755)).unwrap();
    let cfg = Arc::get_mut(&mut config).unwrap();
    cfg.ffprobe = if probe {
        script.display().to_string()
    } else {
        "false".into()
    };
    cfg.ffmpeg = script.display().to_string();
    (config, pid)
}

#[tokio::test]
async fn job_cancellation_stops_probing_or_transcoding_without_publishing() {
    for probe in [true, false] {
        let harness = Harness::new("");
        let cache_dir = TempDir::new().unwrap();
        let (config, pid) = blocking_converter(&harness, &cache_dir, probe);
        let app = app(config.clone());
        let id = submit(
            &app,
            &json!({"url":"https://youtu.be/convert","compatibility":"quicktime"}).to_string(),
        )
        .await;
        wait_for_file(&pid).await;
        let (status, _, body) =
            request(app.clone(), Method::DELETE, &format!("/jobs/{id}"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap()["status"],
            "cancelled"
        );
        assert_process_dies(stdfs::read_to_string(pid).unwrap().trim().parse().unwrap()).await;
        assert_eq!(config.downloads.available_permits(), MAX_CONCURRENT);
        assert_eq!(config.cache.as_ref().unwrap().stats().entries, 0);
        assert_eq!(stdfs::read_dir(harness.tmp.path()).unwrap().count(), 0);
    }
}

#[tokio::test]
async fn quicktime_uses_request_deadline_for_sync_and_jobs() {
    let harness = Harness::new("");
    let cache_dir = TempDir::new().unwrap();
    let (config, pid) = blocking_converter(&harness, &cache_dir, false);
    let app = app(config);
    let payload =
        json!({"url":"https://youtu.be/convert","compatibility":"quicktime","timeout_ms":500})
            .to_string();
    let (status, _, _) = request(
        app.clone(),
        Method::POST,
        "/download",
        Some(payload.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
    assert_process_dies(stdfs::read_to_string(&pid).unwrap().trim().parse().unwrap()).await;
    let id = submit(&app, &payload).await;
    let failed = wait_for_job(&app, &id, |x| x["status"] == "failed").await;
    assert_eq!(failed["error"]["code"], "timeout");
    assert_process_dies(stdfs::read_to_string(pid).unwrap().trim().parse().unwrap()).await;
}

#[tokio::test]
async fn non_file_job_output_reports_no_output() {
    let harness = Harness::new(r#"dirname "$print_file" > "$print_file"; exit 0"#);
    let app = app(harness.config(Duration::from_secs(30)));
    let id = submit(&app, &json!({"url":"https://youtu.be/empty"}).to_string()).await;
    let failed = wait_for_job(&app, &id, |j| j["status"] == "failed").await;
    assert_eq!(failed["error"]["code"], "no_output");
    assert_eq!(stdfs::read_dir(harness.tmp.path()).unwrap().count(), 0);
}
