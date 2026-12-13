use super::*;

#[tokio::test]
async fn writes_cookie_jar_and_passes_it_to_ytdlp() {
    let harness = Harness::new("");
    let app = app(harness.config(Duration::from_secs(30)));
    let payload = serde_json::json!({
        "url": "https://x.com/user/status/1",
        "cookies": { "x": "auth_token=abc; ct0=d=ef" },
    })
    .to_string();

    let (status, headers, _) = request(app, Method::POST, "/download", Some(payload)).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["x-ixian-platform"].to_str().unwrap(), "x");
    let args = stdfs::read_to_string(harness.logs.path().join("args.txt")).unwrap();
    assert!(args.lines().any(|arg| arg == "--cookies"), "{args}");
    let jar_path = harness.logs.path().join("jar.txt");
    let jar = stdfs::read_to_string(&jar_path).unwrap();
    assert!(jar.contains(".x.com\tTRUE\t/\tTRUE\t2147483647\tauth_token\tabc"));
    assert!(jar.contains(".twitter.com\tTRUE\t/\tTRUE\t2147483647\tct0\td=ef"));
    let mode = stdfs::metadata(&jar_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
}

#[tokio::test]
async fn auto_loads_stored_cookies_and_request_cookies_win() {
    let harness = Harness::new("");
    let cookies = TempDir::new().unwrap();
    let dir = cookies.path().join("store");
    stdfs::create_dir(&dir).unwrap();
    stdfs::write(
        dir.join("youtube.txt"),
        "# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t0\tSID\tfrom-file\n",
    )
    .unwrap();
    let app = app(harness.config_with_cookie_store(Duration::from_secs(30), dir, None));

    let payload = serde_json::json!({ "url": "https://youtu.be/abc" }).to_string();
    let (status, _, _) = request(app.clone(), Method::POST, "/download", Some(payload)).await;
    assert_eq!(status, StatusCode::OK);
    let jar = stdfs::read_to_string(harness.logs.path().join("jar.txt")).unwrap();
    assert!(jar.contains("SID\tfrom-file"), "{jar}");

    let payload = serde_json::json!({
        "url": "https://youtu.be/abc",
        "youtube_cookies": "SID=from-request",
    })
    .to_string();
    let (status, _, _) = request(app, Method::POST, "/download", Some(payload)).await;
    assert_eq!(status, StatusCode::OK);
    let jar = stdfs::read_to_string(harness.logs.path().join("jar.txt")).unwrap();
    assert!(jar.contains("SID\tfrom-request"), "{jar}");
    assert!(!jar.contains("from-file"), "{jar}");
}

#[tokio::test]
async fn stores_lists_and_deletes_cookies_without_returning_values() {
    let harness = Harness::new("");
    let cookies = TempDir::new().unwrap();
    let dir = cookies.path().join("store");
    let app = app(harness.config_with_cookie_store(Duration::from_secs(30), dir.clone(), None));

    let (status, _, _) = request(
        app.clone(),
        Method::PUT,
        "/cookies/tiktok",
        Some("# Netscape HTTP Cookie File\n".into()),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(!dir.exists());

    let (status, _, body) = request(
        app.clone(),
        Method::PUT,
        "/cookies/tiktok",
        Some("Cookie: sessionid=secret-value; tt_chain_token=chain".into()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let stored: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(stored["platform"], "tiktok");
    assert_eq!(stored["stored"], true);
    assert!(stored["mtime"].is_u64());

    let file = dir.join("tiktok.txt");
    let contents = stdfs::read_to_string(&file).unwrap();
    assert!(contents.contains(".tiktok.com\tTRUE\t/\tTRUE\t2147483647\tsessionid\tsecret-value"));
    assert_eq!(
        stdfs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        stdfs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(stdfs::read_dir(&dir).unwrap().count(), 1);

    let (status, _, body) = request(app.clone(), Method::GET, "/cookies", None).await;
    assert_eq!(status, StatusCode::OK);
    let text = String::from_utf8(body.clone()).unwrap();
    assert!(!text.contains("secret-value"), "{text}");
    assert!(!text.contains("chain"), "{text}");
    let listed: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(listed["enabled"], true);
    assert_eq!(
        listed["cookies"].as_array().unwrap().len(),
        Platform::ALL.len()
    );
    let tiktok = listed["cookies"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["platform"] == "tiktok")
        .unwrap();
    assert_eq!(tiktok["present"], true);
    assert!(tiktok["mtime"].is_u64());
    assert_eq!(
        listed["cookies"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["platform"] == "youtube")
            .unwrap()["present"],
        false
    );

    let (status, _, body) = request(app.clone(), Method::DELETE, "/cookies/tiktok", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["deleted"],
        true
    );
    assert!(!file.exists());

    let (status, _, body) = request(app.clone(), Method::DELETE, "/cookies/tiktok", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["deleted"],
        false
    );

    let (status, _, body) = request(app, Method::PUT, "/cookies/vimeo", Some("a=b".into())).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(String::from_utf8_lossy(&body).contains("unknown platform"));
}

#[tokio::test]
async fn requires_bearer_token_for_cookie_writes_when_configured() {
    let harness = Harness::new("");
    let cookies = TempDir::new().unwrap();
    let dir = cookies.path().join("store");
    let app =
        app(harness.config_with_cookie_store(Duration::from_secs(30), dir.clone(), Some("s3cret")));

    let (status, _, _) = request(
        app.clone(),
        Method::PUT,
        "/cookies/x",
        Some("auth_token=abc".into()),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let mut headers = HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        HeaderValue::from_static("Bearer wrong"),
    );
    let (status, _, _) = request_with_headers(
        app.clone(),
        Method::PUT,
        "/cookies/x",
        Some("auth_token=abc".into()),
        headers,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let mut headers = HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        HeaderValue::from_static("bearer s3cret"),
    );
    let (status, _, _) = request_with_headers(
        app.clone(),
        Method::PUT,
        "/cookies/x",
        Some("auth_token=abc".into()),
        headers,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(dir.join("x.txt").exists());

    let (status, _, _) = request(app.clone(), Method::GET, "/cookies", None).await;
    assert_eq!(status, StatusCode::OK);

    let (status, _, _) = request(app, Method::DELETE, "/cookies/x", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(dir.join("x.txt").exists());
}

#[tokio::test]
async fn cookie_writes_require_a_cookie_dir() {
    let harness = Harness::new("");
    let app = app(harness.config(Duration::from_secs(30)));

    let (status, _, body) = request(
        app.clone(),
        Method::PUT,
        "/cookies/youtube",
        Some("SID=a".into()),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(String::from_utf8_lossy(&body).contains("IXIAN_COOKIE_DIR"));

    let (status, _, body) = request(app.clone(), Method::GET, "/cookies", None).await;
    assert_eq!(status, StatusCode::OK);
    let listed: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(listed["enabled"], false);
    assert!(listed["cookies"]
        .as_array()
        .unwrap()
        .iter()
        .all(|entry| entry["present"] == false));

    let (status, _, _) = request(app, Method::DELETE, "/cookies/youtube", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn rejects_cookies_on_get() {
    let harness = Harness::new("");
    let app = app(harness.config(Duration::from_secs(30)));
    let uri = query(&[
        ("url", "https://x.com/user/status/1"),
        ("x_cookies", "auth_token=secret"),
    ]);

    let (status, _, body) = request(app, Method::GET, &uri, None).await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    let error: Value = serde_json::from_slice(&body).unwrap();
    assert!(error["hint"].as_str().unwrap().contains("POST"), "{error}");
    assert_eq!(stdfs::read_dir(harness.tmp.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn rejects_oversized_cookies() {
    let harness = Harness::new("");
    let app = app(harness.config(Duration::from_secs(30)));
    let payload = serde_json::json!({
        "url": "https://x.com/user/status/1",
        "cookies": { "x": "a".repeat(MAX_COOKIE_BYTES + 1) },
    })
    .to_string();

    let (status, _, body) = request(app, Method::POST, "/download", Some(payload)).await;

    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    let error: Value = serde_json::from_slice(&body).unwrap();
    assert!(
        error["error"].as_str().unwrap().contains("cookie"),
        "{error}"
    );
    assert_eq!(stdfs::read_dir(harness.tmp.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn rejects_large_job_cookies_before_enqueue() {
    let harness = Harness::new("");
    let app = app(harness.config(Duration::from_secs(30)));
    let body =
        json!({"url":"https://youtu.be/abc","youtube_cookies":"x".repeat(MAX_COOKIE_BYTES+1)});
    let (status, _, _) = request(app, Method::POST, "/jobs", Some(body.to_string())).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(harness.runs(), 0);
}

#[tokio::test]
async fn done_job_does_not_keep_its_cookie_jar() {
    let harness = Harness::new("");
    let app = app(harness.config(Duration::from_secs(30)));
    let body = json!({"url":"https://youtu.be/private", "youtube_cookies":"SID=private-value"});
    let id = submit(&app, &body.to_string()).await;
    let snapshot = wait_for_job(&app, &id, |j| j["status"] == "done").await;
    assert!(!snapshot.to_string().contains("private-value"));
    let args = stdfs::read_to_string(harness.logs.path().join("args.txt")).unwrap();
    let jar = PathBuf::from(arg_value(&args, "--cookies"));
    assert!(jar.parent().unwrap().is_dir());
    assert!(!jar.exists());
    assert_eq!(
        request(app, Method::GET, &format!("/jobs/{id}/file"), None)
            .await
            .2,
        b"fake video data"
    );
}

#[tokio::test]
async fn enforces_the_file_limit_on_manually_installed_cookies() {
    let harness = Harness::new("");
    let dir = TempDir::new().unwrap();
    stdfs::write(
        dir.path().join("youtube.txt"),
        vec![b'a'; crate::cookies::MAX_STORED_COOKIE_BYTES + 1],
    )
    .unwrap();
    let app =
        app(harness.config_with_cookie_store(Duration::from_secs(30), dir.path().to_owned(), None));
    for path in ["/download", "/info"] {
        let response = request(
            app.clone(),
            Method::GET,
            &format!("{path}?url=https://youtu.be/private"),
            None,
        )
        .await;
        assert_eq!(response.0, StatusCode::PAYLOAD_TOO_LARGE);
    }
    assert_eq!(harness.runs(), 0);
}
