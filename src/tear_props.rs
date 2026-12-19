use crate::{
    cache::{cache_key, normalized_url},
    config::{parse_ms, Config, DEFAULT_MAX_QUEUE, MAX_CONCURRENT, MAX_TIMEOUT_MS},
    cookies::{cookie_file, stored_cookie_contents},
    request::{
        download_request_from_json, download_request_from_query, parse_platform, AudioFormat, Mode,
        Platform,
    },
};
use serde_json::json;
use std::time::Duration;
use tear_pbt::prelude::*;
use url::{form_urlencoded::Serializer, Url};

#[tear_pbt::test(seed = 42, runs = 200)]
fn query_order_does_not_change_cache_identity() {
    let pair = gens::tuple((
        gens::constant_from(["a", "b", "list"]),
        gens::u8_range(0..=9),
    ));
    property(gens::vec(pair, 0..=6), |_, pairs| {
        let mut pairs: Vec<_> = pairs
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let url = |pairs: &[(String, String)]| {
            let query = Serializer::new(String::new()).extend_pairs(pairs).finish();
            format!("https://x.com/u/status/1?{query}")
        };
        let original = url(&pairs);
        pairs.reverse();
        let reversed = url(&pairs);
        let key = |url| cache_key(Platform::X, url, "best", "video:mp4:1", None);
        let canonical = normalized_url(&original);
        assert_eq!(canonical, normalized_url(&reversed));
        assert_eq!(key(&original), key(&reversed));
        // Sorting must preserve duplicate names and values.
        let parsed = Url::parse(&canonical).unwrap();
        pairs.sort();
        assert_eq!(parsed.query_pairs().into_owned().collect::<Vec<_>>(), pairs);
    })
    .check();
}

#[tear_pbt::test(seed = 42, runs = 250)]
fn normalized_url_is_idempotent() {
    let host = gens::constant_from([
        "x.com",
        "www.twitter.com",
        "youtu.be",
        "m.youtube.com",
        "www.instagram.com",
        "vm.tiktok.com",
    ]);
    let segment = gens::constant_from([
        "clip", "shorts", "embed", "live", "watch", "é", "a b", "a/b", "",
    ]);
    property(
        (host, gens::vec(segment, 0..=4), gens::string().max_len(12)),
        |_, (host, segments, value)| {
            let mut url = Url::parse(&format!("http://{host}")).unwrap();
            url.path_segments_mut().unwrap().extend(segments);
            url.query_pairs_mut().append_pair("v", &value);
            let once = normalized_url(url.as_str());
            assert_eq!(normalized_url(&once), once, "{url}");
        },
    )
    .check();
}

// Known bug. A literal "%2F" in a path segment becomes a slash on the second pass.
#[tear_pbt::test(seed = 42, failure_dir = "none")]
#[should_panic(expected = "double-encoded slash: https://x.com/%252F")]
fn double_encoded_slash_is_stable() {
    property(gens::alphanumeric().max_len(8), |_, prefix| {
        let url = format!("https://x.com/{prefix}%252F");
        let once = normalized_url(&url);
        assert_eq!(normalized_url(&once), once, "double-encoded slash: {url}");
    })
    .check();
}

#[tear_pbt::test(seed = 42, runs = 200)]
fn share_links_and_tracking_parameters_preserve_the_video() {
    let path = gens::constant_from([
        "youtu.be",
        "www.youtube.com/shorts",
        "m.youtube.com/embed",
        "youtube.com/live",
    ]);
    let tracking = gens::constant_from([
        "utm_source",
        "UTM_any",
        "si",
        "Feature",
        "t",
        "ref_src",
        "fbclid",
        "igsh",
    ]);
    property(
        (
            path,
            gens::alphanumeric().min_len(1).max_len(12),
            tracking,
            gens::string().max_len(16),
        ),
        |_, (path, id, tracking, value)| {
            let mut url = Url::parse(&format!("http://{path}/{id}/?v=stale&list=1#share")).unwrap();
            url.query_pairs_mut().append_pair(tracking, &value);
            let canonical = format!("https://youtube.com/watch?list=1&v={id}");
            assert_eq!(normalized_url(url.as_str()), canonical);
            let key = |url| cache_key(Platform::YouTube, url, "b", "video:mp4:1", None);
            assert_eq!(key(url.as_str()), key(&canonical));
        },
    )
    .check();
}

#[tear_pbt::test(seed = 42)]
fn cache_keys_separate_effective_inputs() {
    property(
        (
            gens::constant_from(Platform::ALL),
            gens::alphanumeric().min_len(1).max_len(10),
            gens::usize_range(1..=5),
        ),
        |_, (platform, id, item)| {
            let url = format!("https://youtu.be/{id}");
            let cookies = format!("SID={id}");
            let mut request =
                download_request_from_json(&json!({"url": url, "item": item}).to_string()).unwrap();
            let variant = request.cache_variant();
            let key = |p, format: &str, variant: &str, jar: Option<&str>| {
                cache_key(p, &url, format, variant, jar)
            };
            let base = key(platform, "best", &variant, None);
            assert_eq!(key(platform, "best", &variant, Some("")), base);
            for other in Platform::ALL {
                if other != platform {
                    assert_ne!(key(other, "best", &variant, None), base);
                }
            }
            assert_ne!(key(platform, "ba/b", &variant, None), base);
            request.item += 1;
            assert_ne!(key(platform, "best", &request.cache_variant(), None), base);
            request.item = item;
            let mut variants = std::collections::BTreeSet::from([base.clone()]);
            for format in [AudioFormat::M4a, AudioFormat::Mp3] {
                request.mode = Mode::Audio(format);
                assert!(variants.insert(key(platform, "best", &request.cache_variant(), None)));
            }
            let private = key(platform, "best", &variant, Some(&cookies));
            assert_ne!(private, base);
            assert_ne!(
                private,
                key(platform, "best", &variant, Some(&format!("{cookies}x")))
            );
        },
    )
    .check();
}

#[tear_pbt::test(seed = 42, runs = 200)]
fn cookie_headers_round_trip_through_the_store() {
    // Instagram imports additionally require a live sessionid.
    let platform = gens::constant_from([Platform::YouTube, Platform::X, Platform::TikTok]);
    let name = gens::alphanumeric().min_len(1).max_len(8);
    let value = gens::string_of(gens::constant_from(['a', 'Z', '0', '=', '-', '_']), 0..=8);
    property(
        (platform, gens::vec(gens::tuple((name, value)), 1..=5)),
        |_, (platform, pairs)| {
            let raw = pairs
                .iter()
                .map(|(n, v)| format!("{n}=\"{v}\""))
                .collect::<Vec<_>>()
                .join("; ");
            let jar = stored_cookie_contents(&format!("cOoKiE: {raw}\r\n"), platform).unwrap();
            assert_eq!(cookie_file(&raw, platform), jar);
            assert_eq!(stored_cookie_contents(&jar, platform).unwrap(), jar);
            let mut rows = jar.lines();
            assert_eq!(rows.next(), Some("# Netscape HTTP Cookie File"));
            for (name, value) in pairs {
                for domain in platform.domains() {
                    let fields: Vec<_> = rows.next().unwrap().split('\t').collect();
                    assert_eq!(
                        fields,
                        [*domain, "TRUE", "/", "TRUE", "2147483647", &name, &value]
                    );
                }
            }
            assert_eq!(rows.next(), None);
        },
    )
    .check();
}

#[tear_pbt::test(seed = 42)]
fn platform_overrides_cannot_widen_the_allowlist() {
    let site = gens::constant_from([
        (Platform::YouTube, "youtube.com"),
        (Platform::YouTube, "youtu.be"),
        (Platform::X, "x.com"),
        (Platform::X, "twitter.com"),
        (Platform::Instagram, "instagram.com"),
        (Platform::TikTok, "tiktok.com"),
    ]);
    property(
        (site, gens::alphanumeric().min_len(1).max_len(10)),
        |_, ((platform, host), sub)| {
            let name = platform.name();
            assert_eq!(parse_platform(name).unwrap(), platform);
            assert!(parse_platform(&format!("{name}-{sub}")).is_err());
            let url = format!("https://{sub}.{host}/v");
            let parse = |body: serde_json::Value| download_request_from_json(&body.to_string());
            assert_eq!(parse(json!({"url":url})).unwrap().platform, platform);
            for p in Platform::ALL {
                let result = parse(json!({"url":url,"platform":p.name()}));
                assert_eq!(result.is_ok(), p == platform);
            }
            for bad in [
                format!("https://{host}.{sub}.invalid/v"),
                format!("https://{sub}{host}/v"),
                format!("ftp://{host}/v"),
            ] {
                assert!(parse(json!({"url":bad,"platform":name})).is_err());
            }
        },
    )
    .check();
}

#[tear_pbt::test(seed = 42, runs = 200)]
fn query_and_json_agree_on_download_options() {
    let output = gens::constant_from([
        ("video", "", Mode::Video),
        ("audio", "m4a", Mode::Audio(AudioFormat::M4a)),
        ("AUDIO", "MP3", Mode::Audio(AudioFormat::Mp3)),
    ]);
    let embeds = gens::vec(
        gens::constant_from(["subs", "metadata", "thumbnail"]),
        0..=4,
    );
    let inputs = (
        output,
        gens::usize_range(1..=8),
        gens::bool(),
        embeds,
        gens::constant_from(["mp4", "webm"]),
    );
    property(
        inputs,
        |_, ((mode, audio, expected), item, inline, embed, container)| {
            let url = "https://youtu.be/id?list=1&t=2";
            let body = json!({
                "url": url, "mode": mode, "audio_format": audio, "item": item,
                "inline": inline, "embed": embed, "container": container,
            });
            let query = Serializer::new(String::new())
                .extend_pairs([
                    ("url", url),
                    ("mode", mode),
                    ("audio_format", audio),
                    ("item", &item.to_string()),
                    ("inline", if inline { "yes" } else { "no" }),
                    ("embed", &embed.join(",")),
                    ("container", container),
                ])
                .finish();
            let uri = format!("/download?{query}").parse().unwrap();
            let get = download_request_from_query(&uri).unwrap();
            let post = download_request_from_json(&body.to_string()).unwrap();
            assert_eq!(get.cache_variant(), post.cache_variant());
            for req in [get, post] {
                assert_eq!(req.url, url);
                assert_eq!(req.item, item);
                assert_eq!(req.inline, inline);
                assert_eq!(req.container.name(), container);
                assert_eq!(req.mode, expected);
                assert_eq!(req.embed.subs, embed.contains(&"subs"));
                assert_eq!(req.embed.thumbnail, embed.contains(&"thumbnail"));
                assert_eq!(req.embed.metadata, embed.contains(&"metadata"));
            }
        },
    )
    .check();
}

#[tear_pbt::test(seed = 42)]
fn config_limits_and_defaults_match_the_semaphore() {
    let limit = gens::usize_range(1..=16);
    let invalid = gens::constant_from(["0", "-1", "", "off", "1.5"]);
    property(
        (
            limit.clone(),
            limit,
            invalid,
            gens::constant_from([" OFF ", "0", "None", "false"]),
        ),
        |_, (slots, queue, invalid, disabled)| {
            let config = |slots: &str, queue: &str| {
                Config::from_vars(|key| match key {
                    "MAX_CONCURRENT" => Some(slots.to_owned()),
                    "MAX_QUEUE" => Some(queue.to_owned()),
                    "IXIAN_CACHE_DIR" => Some(disabled.to_owned()),
                    _ => None,
                })
            };
            let valid = config(&format!(" {slots} "), &queue.to_string());
            assert!(valid.cache.is_none());
            assert_eq!(valid.max_concurrent, slots);
            assert_eq!(valid.downloads.available_permits(), slots);
            assert_eq!(valid.max_queue, queue);
            let fallback = config(invalid, invalid);
            assert_eq!(fallback.downloads.available_permits(), MAX_CONCURRENT);
            assert_eq!(fallback.max_queue, DEFAULT_MAX_QUEUE);
        },
    )
    .check();
}

#[tear_pbt::test(seed = 42, runs = 200)]
fn duration_limits_agree_across_config_and_requests() {
    let ms = gens::u64_range(1..=MAX_TIMEOUT_MS * 2);
    property(ms, |_, ms| {
        let duration = Duration::from_millis(ms);
        assert_eq!(parse_ms(&format!(" {ms}.5 ")), Some(duration));
        assert_eq!(parse_ms(&format!("-{ms}")), None);
        let cfg = Config::from_vars(|key| match key {
            "IXIAN_CACHE_DIR" => Some("off".into()),
            "YTDLP_TIMEOUT_MS" | "YTDLP_INFO_TIMEOUT_MS" | "JOB_TTL_MS" => Some(ms.to_string()),
            _ => None,
        });
        assert_eq!(cfg.job_ttl, duration);
        assert_eq!(
            cfg.timeout,
            duration.min(Duration::from_millis(MAX_TIMEOUT_MS))
        );
        assert_eq!(cfg.info_timeout, cfg.timeout);
        let url = "https://youtu.be/id";
        let uri = format!("/download?url={url}&timeoutMs={ms}")
            .parse()
            .unwrap();
        let body = json!({"url":url,"timeout_ms":ms}).to_string();
        for parsed in [
            download_request_from_query(&uri),
            download_request_from_json(&body),
        ] {
            if ms <= MAX_TIMEOUT_MS {
                assert_eq!(parsed.unwrap().timeout, Some(duration));
            } else {
                assert!(parsed.is_err());
            }
        }
    })
    .example(MAX_TIMEOUT_MS)
    .example(MAX_TIMEOUT_MS + 1)
    .check();
}

#[tear_pbt::test(seed = 42)]
fn invalid_durations_fall_back_in_config_and_fail_in_requests() {
    let invalid = gens::one_of([
        gens::constant_from(["", "0", "NaN", "inf", "-inf", "1e999"]).map(str::to_owned),
        gens::u32_range(0..=999).map(|n| format!("{n}ms")),
        gens::u32_range(1..=999).map(|n| format!("-{n}")),
    ]);
    property(invalid, |_, value| {
        assert_eq!(parse_ms(&value), None);
        let config = Config::from_vars(|key| match key {
            "IXIAN_CACHE_DIR" => Some("off".into()),
            "YTDLP_TIMEOUT_MS" => Some(value.clone()),
            _ => None,
        });
        assert_eq!(config.timeout, Duration::from_millis(MAX_TIMEOUT_MS));
        let url = "https://youtu.be/id";
        let body = json!({"url": url, "timeoutMs": value});
        let uri = format!("/download?url={url}&timeout_ms={value}")
            .parse()
            .unwrap();
        assert!(download_request_from_json(&body.to_string()).is_err());
        assert!(download_request_from_query(&uri).is_err());
    })
    .check();
}
