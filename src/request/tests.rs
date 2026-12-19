use super::*;
use crate::config::DEFAULT_FORMAT;
use axum::http::StatusCode;
use serde_json::json;

#[test]
fn detects_supported_hosts() {
    assert_eq!(
        detect_platform("https://www.youtube.com/watch?v=abc"),
        Some(Platform::YouTube)
    );
    assert_eq!(
        detect_platform("https://youtu.be/abc"),
        Some(Platform::YouTube)
    );
    assert_eq!(
        detect_platform("https://m.youtube.com/watch?v=abc"),
        Some(Platform::YouTube)
    );
    assert_eq!(
        detect_platform("https://x.com/user/status/1"),
        Some(Platform::X)
    );
    assert_eq!(
        detect_platform("https://twitter.com/user/status/1"),
        Some(Platform::X)
    );
    assert_eq!(
        detect_platform("https://www.instagram.com/reel/abc/"),
        Some(Platform::Instagram)
    );
    for url in [
        "https://www.tiktok.com/@user/video/123",
        "https://tiktok.com/@user/video/123",
        "https://vm.tiktok.com/ZMabc/",
        "https://vt.tiktok.com/ZMabc/",
    ] {
        assert_eq!(detect_platform(url), Some(Platform::TikTok), "{url}");
    }
    assert_eq!(detect_platform("https://example.com/video"), None);
    assert_eq!(detect_platform("not a url"), None);
}

#[test]
fn platform_override_still_enforces_the_host_allowlist() {
    assert_eq!(
        validate_url("https://www.instagram.com/reel/abc/", Some("instagram"))
            .unwrap()
            .1,
        Platform::Instagram
    );
    assert_eq!(
        validate_url("https://vm.tiktok.com/ZMabc/", Some("tiktok"))
            .unwrap()
            .1,
        Platform::TikTok
    );
    assert!(validate_url("https://example.com/v", Some("vimeo")).is_err());
    assert_eq!(
        validate_url("http://127.0.0.1/video", Some("youtube"))
            .unwrap_err()
            .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        validate_url("https://x.com/user/status/1", Some("youtube"))
            .unwrap_err()
            .status,
        StatusCode::BAD_REQUEST
    );
    assert!(validate_url("https://example.com/v", Some("tiktok")).is_err());
    assert_eq!(
        validate_url("https://example.com/v", Some(""))
            .unwrap_err()
            .status,
        StatusCode::BAD_REQUEST
    );
}

#[test]
fn rejects_non_http_urls_and_cleans_backslashes() {
    for url in [
        "file:///etc/passwd",
        "ftp://youtu.be/abc",
        "javascript:alert(1)",
        "--exec=rm -rf /",
    ] {
        assert_eq!(
            validate_url(url, Some("youtube")).unwrap_err().status,
            StatusCode::BAD_REQUEST,
            "{url}"
        );
    }
    assert_eq!(
        validate_url(r"https://www.youtube.com/watch\?v\=abc", None)
            .unwrap()
            .0,
        "https://www.youtube.com/watch?v=abc"
    );
}

#[test]
fn sanitizes_only_stray_backslashes() {
    let sanitized = sanitize_json_escapes(r#"{"url":"https:\/\/x.com\/a\?b\=c"}"#);
    let value: Value = serde_json::from_str(&sanitized).unwrap();
    assert_eq!(value["url"], "https://x.com/a?b=c");
    assert_eq!(
        sanitize_json_escapes(r#"{"url":"https://x.com/a\\b"}"#),
        r#"{"url":"https://x.com/a\\b"}"#
    );
}

#[test]
fn maps_quality_presets_to_selectors() {
    let selector = |quality: Quality| quality.selector(Container::Mp4, DEFAULT_FORMAT);
    assert_eq!(selector(Quality::Best), DEFAULT_FORMAT);
    assert!(selector(Quality::P1080).contains("height<=1080"));
    assert!(selector(Quality::P720).contains("height<=720"));
    assert!(selector(Quality::P480).contains("height<=480"));
    assert!(selector(Quality::Data).contains("height<=480"));
    assert!(Quality::Best
        .selector(Container::Webm, DEFAULT_FORMAT)
        .contains("webm"));
}

#[test]
fn parses_modes_qualities_containers_and_items() {
    assert_eq!(Mode::parse(None, None).unwrap(), Mode::Video);
    assert_eq!(
        Mode::parse(Some("audio"), None).unwrap(),
        Mode::Audio(AudioFormat::M4a)
    );
    assert!(Mode::parse(Some("video "), None).is_err());

    assert_eq!(Quality::parse(Some("720")).unwrap(), Quality::P720);
    assert_eq!(Quality::parse(Some("data")).unwrap(), Quality::Data);
    assert!(Quality::parse(Some("144")).is_err());

    assert_eq!(Container::parse(Some("webm")).unwrap(), Container::Webm);
    assert!(Container::parse(Some("mkv")).is_err());

    assert_eq!(parse_item(None).unwrap(), 1);
    assert_eq!(parse_item(Some("2")).unwrap(), 2);
    assert!(parse_item(Some("0")).is_err());
    assert!(parse_item(Some("x")).is_err());
    assert_eq!(item_from_json(Some(&json!(3))).unwrap(), 3);
    assert!(item_from_json(Some(&json!(0))).is_err());
}

#[test]
fn parses_timeouts() {
    assert_eq!(parse_ms("1500"), Some(Duration::from_millis(1500)));
    assert_eq!(parse_ms("0"), None);
    assert_eq!(parse_ms("-5"), None);
    assert_eq!(parse_ms("nope"), None);
}

#[test]
fn caps_timeouts() {
    assert_eq!(
        checked_timeout(Duration::from_millis(MAX_TIMEOUT_MS)).unwrap(),
        Duration::from_millis(MAX_TIMEOUT_MS)
    );
    assert!(checked_timeout(Duration::from_millis(MAX_TIMEOUT_MS + 1)).is_err());

    let params = HashMap::from([("timeoutMs".to_string(), "1500".to_string())]);
    assert_eq!(
        query_timeout(&params).unwrap(),
        Some(Duration::from_millis(1500))
    );
    let params = HashMap::from([("timeout_ms".to_string(), "nope".to_string())]);
    assert!(query_timeout(&params).is_err());
}

#[test]
fn parses_inline_flags() {
    assert!(parse_bool("1"));
    assert!(parse_bool("true"));
    assert!(parse_bool("yes"));
    assert!(!parse_bool("0"));
    assert!(!parse_bool("false"));
}

#[test]
fn parses_embed_options() {
    assert_eq!(EmbedOptions::parse("").unwrap(), EmbedOptions::default());
    assert_eq!(
        EmbedOptions::parse("subs, thumbnail ,metadata").unwrap(),
        EmbedOptions {
            subs: true,
            thumbnail: true,
            metadata: true,
        }
    );
    assert_eq!(
        EmbedOptions::parse("metadata").unwrap(),
        EmbedOptions {
            metadata: true,
            ..EmbedOptions::default()
        }
    );
    let error = EmbedOptions::parse("chapters").unwrap_err();
    assert_eq!(error.status, StatusCode::BAD_REQUEST);
    assert!(error.message.contains("unknown embed"));

    let json = json!(["subs", "metadata"]);
    assert_eq!(
        EmbedOptions::from_json(Some(&json)).unwrap(),
        EmbedOptions {
            subs: true,
            metadata: true,
            ..EmbedOptions::default()
        }
    );
    assert!(EmbedOptions::from_json(Some(&json!(true))).is_err());
}

#[test]
fn parses_sponsorblock_and_compatibility() {
    assert_eq!(SponsorBlock::parse("").unwrap(), SponsorBlock::Off);
    assert_eq!(SponsorBlock::parse("off").unwrap(), SponsorBlock::Off);
    assert_eq!(SponsorBlock::parse("remove").unwrap(), SponsorBlock::Remove);
    assert_eq!(SponsorBlock::parse("mark").unwrap(), SponsorBlock::Mark);
    let error = SponsorBlock::parse("delete").unwrap_err();
    assert_eq!(error.status, StatusCode::BAD_REQUEST);
    assert!(error.message.contains("unknown sponsorblock"));

    assert_eq!(
        Compatibility::parse("quicktime").unwrap(),
        Compatibility::Quicktime
    );
    assert_eq!(Compatibility::parse("none").unwrap(), Compatibility::Off);
    let error = Compatibility::parse("windows").unwrap_err();
    assert_eq!(error.status, StatusCode::BAD_REQUEST);
    assert!(error.message.contains("unknown compatibility"));

    assert_eq!(
        SponsorBlock::from_json(Some(&json!("mark"))).unwrap(),
        SponsorBlock::Mark
    );
    assert_eq!(
        Compatibility::from_json(Some(&json!("quicktime"))).unwrap(),
        Compatibility::Quicktime
    );
    assert!(Compatibility::from_json(Some(&json!(1))).is_err());
}

#[test]
fn every_quality_fallback_respects_the_height_limit() {
    for (quality, height) in [
        (Quality::Data, 480),
        (Quality::P480, 480),
        (Quality::P720, 720),
        (Quality::P1080, 1080),
    ] {
        for container in [Container::Mp4, Container::Webm] {
            let selector = quality.selector(container, DEFAULT_FORMAT);
            assert!(
                selector
                    .split('/')
                    .all(|f| f.contains(&format!("height<={height}"))),
                "{selector}"
            );
        }
    }
}
