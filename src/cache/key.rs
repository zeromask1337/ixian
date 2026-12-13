use crate::request::Platform;
use sha2::{Digest, Sha256};
use url::Url;

fn hex_digest(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn sha256_hex(data: &[u8]) -> String {
    hex_digest(&Sha256::digest(data))
}

fn cookie_fingerprint(cookies: Option<&str>) -> String {
    match cookies.filter(|value| !value.is_empty()) {
        Some(cookies) => sha256_hex(cookies.as_bytes()),
        None => "anonymous".to_string(),
    }
}

fn is_tracking_param(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.starts_with("utm_")
        || matches!(
            name.as_str(),
            "fbclid"
                | "gclid"
                | "igshid"
                | "igsh"
                | "si"
                | "feature"
                | "ref"
                | "ref_src"
                | "ref_url"
                | "s"
                | "t"
                | "pp"
                | "ab_channel"
                | "twclid"
                | "mc_cid"
                | "mc_eid"
                | "is_from_webapp"
                | "sender_device"
                | "share_app_id"
                | "share_item_id"
                | "social_sharing"
                | "_r"
                | "_t"
        )
}

/// Canonical form used only for cache keys: tracking params dropped, queries
/// sorted, share hosts and short links folded onto one URL.
pub(crate) fn normalized_url(raw: &str) -> String {
    let cleaned = raw.replace('\\', "");
    let trimmed = cleaned.trim();
    let Ok(mut url) = Url::parse(trimmed) else {
        return trimmed.to_string();
    };
    url.set_fragment(None);

    let original_host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    let host = original_host
        .strip_prefix("www.")
        .unwrap_or(&original_host)
        .to_string();
    let canonical_host = match host.as_str() {
        "youtu.be" => Some("youtube.com"),
        value if value == "youtube.com" || value.ends_with(".youtube.com") => Some("youtube.com"),
        value if value == "twitter.com" || value.ends_with(".twitter.com") => Some("x.com"),
        value if value == "x.com" || value.ends_with(".x.com") => Some("x.com"),
        value if value == "instagram.com" || value.ends_with(".instagram.com") => {
            Some("instagram.com")
        }
        value if value == "tiktok.com" || value.ends_with(".tiktok.com") => Some("tiktok.com"),
        _ => None,
    };
    if let Some(host) = canonical_host {
        let _ = url.set_host(Some(host));
        if url.scheme() == "http" {
            let _ = url.set_scheme("https");
        }
    }

    let mut path = percent_encoding::percent_decode_str(url.path())
        .decode_utf8_lossy()
        .into_owned();
    while path.len() > 1 && path.ends_with('/') {
        path.pop();
    }
    if path.is_empty() {
        path.push('/');
    }

    let mut pairs: Vec<(String, String)> = url
        .query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();

    let youtube_id = if original_host == "youtu.be" || original_host.ends_with(".youtu.be") {
        path.trim_start_matches('/')
            .split('/')
            .next()
            .filter(|id| !id.is_empty())
            .map(str::to_string)
    } else if canonical_host == Some("youtube.com") {
        let segments: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
        if segments.len() >= 2 && matches!(segments[0], "shorts" | "embed" | "live") {
            Some(segments[1].to_string())
        } else {
            None
        }
    } else {
        None
    };
    if let Some(id) = youtube_id {
        path = "/watch".to_string();
        pairs.retain(|(key, _)| key != "v");
        pairs.push(("v".to_string(), id));
    }

    url.set_path(&path);
    pairs.retain(|(key, _)| !is_tracking_param(key));
    pairs.sort();
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in &pairs {
        serializer.append_pair(key, value);
    }
    let query = serializer.finish();
    url.set_query((!query.is_empty()).then_some(query.as_str()));
    url.to_string()
}

fn hash_component(hasher: &mut Sha256, value: &[u8]) {
    hasher.update((value.len() as u64).to_be_bytes());
    hasher.update(value);
}

pub(crate) fn cache_key(
    platform: Platform,
    url: &str,
    format: &str,
    variant: &str,
    cookies: Option<&str>,
) -> String {
    let mut hasher = Sha256::new();
    hash_component(&mut hasher, b"ixian-cache-v2");
    hash_component(&mut hasher, platform.name().as_bytes());
    hash_component(&mut hasher, normalized_url(url).as_bytes());
    hash_component(&mut hasher, format.as_bytes());
    // Output modes share a URL but not a file: mode/container/item
    // must not collide in the cache.
    hash_component(&mut hasher, b"download");
    hash_component(&mut hasher, variant.as_bytes());
    hash_component(&mut hasher, cookie_fingerprint(cookies).as_bytes());
    hex_digest(&hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DEFAULT_FORMAT;

    #[test]
    fn normalizes_urls_for_cache_keys() {
        assert_eq!(
            normalized_url("https://youtu.be/abc?si=share"),
            "https://youtube.com/watch?v=abc"
        );
        assert_eq!(
            normalized_url("https://www.youtube.com/shorts/abc/?utm_source=x"),
            "https://youtube.com/watch?v=abc"
        );
        assert_eq!(
            normalized_url("https://twitter.com/user/status/1?s=20"),
            "https://x.com/user/status/1"
        );
        assert_eq!(
            normalized_url("https://www.instagram.com/reel/abc/?igsh=x"),
            "https://instagram.com/reel/abc"
        );
        assert_eq!(
            normalized_url("https://example.com/v?b=2&a=1"),
            "https://example.com/v?a=1&b=2"
        );
        assert_eq!(
            normalized_url("https://vm.tiktok.com/ZMabc/?is_from_webapp=1&sender_device=pc"),
            "https://tiktok.com/ZMabc"
        );
    }

    #[test]
    fn cache_keys_cover_cookies_format_and_variant() {
        let base = cache_key(
            Platform::YouTube,
            "https://youtu.be/abc",
            DEFAULT_FORMAT,
            "video:mp4:1",
            None,
        );
        assert_eq!(
            base,
            cache_key(
                Platform::YouTube,
                "https://www.youtube.com/watch?v=abc&utm_source=share",
                DEFAULT_FORMAT,
                "video:mp4:1",
                Some("")
            )
        );
        assert_ne!(
            base,
            cache_key(
                Platform::YouTube,
                "https://youtu.be/abc",
                DEFAULT_FORMAT,
                "video:mp4:1",
                Some("auth_token=secret")
            )
        );
        assert_ne!(
            base,
            cache_key(
                Platform::YouTube,
                "https://youtu.be/abc",
                "bv*+ba/b",
                "video:mp4:1",
                None
            )
        );
        for variant in [
            "audio:m4a:1",
            "video:mp4:1:subs",
            "video:webm:1",
            "video:mp4:2",
        ] {
            assert_ne!(
                base,
                cache_key(
                    Platform::YouTube,
                    "https://youtu.be/abc",
                    DEFAULT_FORMAT,
                    variant,
                    None
                ),
                "{variant}"
            );
        }
    }
}
