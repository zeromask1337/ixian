use crate::{config::Config, error::ApiError, request::Platform};
use axum::http::StatusCode;
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncWriteExt},
};
use uuid::Uuid;

pub(crate) const COOKIE_HINT: &str =
    "cookies may be invalid or incomplete; public posts download without cookies";

const COOKIE_DIR_MODE: u32 = 0o700;
const COOKIE_FILE_MODE: u32 = 0o600;
pub(crate) const MAX_STORED_COOKIE_BYTES: usize = 1024 * 1024;

pub(crate) const MAX_COOKIE_BYTES: usize = 256 * 1024;

/// yt-dlp checks the root of www.instagram.com for sessionid. A CSRF cookie
/// alone also appears in signed-out exports. Presence cannot prove access.
#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum InstagramSession {
    Missing,
    Expired,
    Present,
}

impl InstagramSession {
    pub(crate) fn from_jar(jar: &str) -> Self {
        if !jar.starts_with("# Netscape HTTP Cookie File") && !jar.starts_with("# HTTP Cookie File")
        {
            return Self::Missing;
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let mut status = Self::Missing;
        for line in jar.lines().filter(|line| line.contains("\tsessionid\t")) {
            let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
            let fields: Vec<_> = line.splitn(8, '\t').collect();
            let [domain, subdomains, "/", "TRUE" | "FALSE", expiry, "sessionid", value] =
                fields.as_slice()
            else {
                continue;
            };
            if !matches!(
                (*domain, *subdomains),
                (".instagram.com" | ".www.instagram.com", "TRUE")
                    | ("instagram.com" | "www.instagram.com", "FALSE")
            ) || value.trim().is_empty()
            {
                continue;
            }
            // yt-dlp accepts fractional seconds and treats zero or an empty
            // expiry as a browser-session cookie.
            if expiry.is_empty() {
                return Self::Present;
            }
            let (seconds, fraction) = expiry.split_once('.').unwrap_or((expiry, "0"));
            let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
            if !digits(seconds) || !digits(fraction) {
                continue;
            }
            let Ok(seconds) = seconds.parse::<u64>() else {
                continue;
            };
            if seconds == 0 || seconds > now {
                return Self::Present;
            }
            status = Self::Expired;
        }
        status
    }

    pub(crate) fn hint(self) -> &'static str {
        match self {
            Self::Missing => "The Instagram sessionid cookie is missing. Export cookies including HttpOnly from a signed-in account that can view this post.",
            Self::Expired => "The Instagram sessionid cookie has expired. Sign in again and refresh the Instagram cookies in Ixian.",
            Self::Present => "Check that the signed-in Instagram account can view this post, then refresh its cookies in Ixian.",
        }
    }
}

/// Netscape cookie file from either a Netscape file (passed through) or a raw `Cookie:` header string.
pub(crate) fn cookie_file(cookies: &str, platform: Platform) -> String {
    if is_netscape_cookie_file(cookies) {
        return cookies.to_string();
    }

    let trimmed = cookies.trim_start();
    let header = strip_prefix_ignore_case(trimmed, "cookie:")
        .unwrap_or(trimmed)
        .trim_start();

    let mut lines = vec!["# Netscape HTTP Cookie File".to_string()];
    for pair in header.split(';') {
        let Some((name, value)) = pair.trim().split_once('=') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let value = value.trim().trim_matches('"');
        for domain in platform.domains() {
            lines.push(format!(
                "{domain}\tTRUE\t/\tTRUE\t2147483647\t{name}\t{value}"
            ));
        }
    }
    lines.push(String::new());
    lines.join("\n")
}

fn is_netscape_cookie_file(cookies: &str) -> bool {
    cookies.contains('\t')
}

pub(crate) fn strip_prefix_ignore_case<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    let head = value.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &value[prefix.len()..])
}

pub(crate) fn cookie_path(dir: &Path, platform: Platform) -> PathBuf {
    dir.join(format!("{}.txt", platform.name()))
}

/// Normalizes a `PUT /cookies/{platform}` body (raw `Cookie:` header or Netscape file).
pub(crate) fn stored_cookie_contents(input: &str, platform: Platform) -> Result<String, ApiError> {
    if input.len() > MAX_STORED_COOKIE_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("cookie file too large (max {MAX_STORED_COOKIE_BYTES} bytes)"),
        ));
    }
    if input.trim().is_empty() {
        return Err(ApiError::bad_request("empty cookie body"));
    }

    let input = input.trim_end_matches(['\r', '\n']);
    let contents = if is_netscape_cookie_file(input) {
        let has_entry = input.lines().any(|line| {
            let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
            !line.trim_start().starts_with('#') && line.split('\t').count() >= 7
        });
        if !has_entry {
            return Err(ApiError::bad_request(
                "cookie file has no entries (expected a Netscape cookie file)",
            ));
        }
        format!("{input}\n")
    } else {
        let file = cookie_file(input, platform);
        if file.lines().count() <= 1 {
            return Err(ApiError::bad_request(
                "no cookies found (send a Cookie header or a Netscape cookie file)",
            ));
        }
        file
    };
    // Expansion of a raw header (one line per domain) can outgrow the input.
    if contents.len() > MAX_STORED_COOKIE_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("cookie file too large (max {MAX_STORED_COOKIE_BYTES} bytes)"),
        ));
    }
    if platform == Platform::Instagram {
        let session = InstagramSession::from_jar(&contents);
        if session != InstagramSession::Present {
            return Err(ApiError::bad_request_with_hint(
                "Instagram cookies were not saved",
                session.hint(),
            ));
        }
    }
    Ok(contents)
}

async fn stored_cookies(config: &Config, platform: Platform) -> Result<Option<String>, ApiError> {
    let Some(dir) = &config.cookie_dir else {
        return Ok(None);
    };
    let read_error = |error: io::Error| {
        ApiError::internal(format!(
            "cannot read stored cookies for {}: {error}",
            platform.name()
        ))
    };
    let file = match fs::File::open(cookie_path(dir, platform)).await {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(read_error(e)),
    };
    let mut bytes = Vec::new();
    file.take(MAX_STORED_COOKIE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(read_error)?;
    if bytes.len() > MAX_STORED_COOKIE_BYTES {
        return Err(ApiError::too_large(format!(
            "cookies exceed the {MAX_STORED_COOKIE_BYTES} byte limit"
        )));
    }
    let contents =
        String::from_utf8(bytes).map_err(|_| ApiError::internal("stored cookies must be UTF-8"))?;
    Ok((!contents.trim().is_empty()).then_some(contents))
}

async fn ensure_cookie_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, std::fs::Permissions::from_mode(COOKIE_DIR_MODE)).await?;
    }
    Ok(())
}

pub(crate) async fn write_cookie_file(path: &Path, contents: &str) -> io::Result<()> {
    let dir = path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "cookie path has no parent directory",
        )
    })?;
    ensure_cookie_dir(dir).await?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("cookies");
    let tmp = dir.join(format!(".{file_name}.{}.tmp", Uuid::new_v4()));
    let result = write_cookie_tmp(&tmp, path, contents).await;
    if result.is_err() {
        let _ = fs::remove_file(&tmp).await;
    }
    result
}

async fn write_cookie_tmp(tmp: &Path, path: &Path, contents: &str) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(COOKIE_FILE_MODE);
    let mut file = options.open(tmp).await?;
    file.write_all(contents.as_bytes()).await?;
    file.sync_all().await?;
    drop(file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(tmp, std::fs::Permissions::from_mode(COOKIE_FILE_MODE)).await?;
    }
    fs::rename(tmp, path).await
}

/// Creates the cookie jar with `0600` atomically (`create_new`), so it is never
/// readable by other users, not even for an instant.
pub(crate) fn write_cookie_jar(path: &Path, contents: &str) -> io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(contents.as_bytes())
}

pub(crate) fn validate_request_cookies(cookies: Option<&str>) -> Result<(), ApiError> {
    if cookies.is_some_and(|value| value.len() > MAX_COOKIE_BYTES) {
        return Err(ApiError::too_large(format!(
            "cookies exceed the {MAX_COOKIE_BYTES} byte limit"
        )));
    }
    Ok(())
}

pub(crate) async fn resolve_cookies(
    config: &Config,
    platform: Platform,
    supplied: Option<&str>,
) -> Result<Option<String>, ApiError> {
    validate_request_cookies(supplied)?;
    let contents = match supplied.filter(|s| !s.trim().is_empty()) {
        Some(value) => cookie_file(value, platform),
        None => match stored_cookies(config, platform).await? {
            Some(value) => cookie_file(&value, platform),
            None => return Ok(None),
        },
    };
    if contents.len() > MAX_STORED_COOKIE_BYTES {
        return Err(ApiError::too_large(format!(
            "cookies exceed the {MAX_STORED_COOKIE_BYTES} byte limit"
        )));
    }
    Ok(Some(contents))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch;

    #[test]
    fn builds_netscape_cookie_file_from_header() {
        let file = cookie_file("Cookie: auth_token=abc; ct0=d=ef", Platform::X);
        let lines: Vec<_> = file.lines().collect();
        assert_eq!(lines[0], "# Netscape HTTP Cookie File");
        assert!(file.contains(".x.com\tTRUE\t/\tTRUE\t2147483647\tauth_token\tabc"));
        assert!(file.contains(".twitter.com\tTRUE\t/\tTRUE\t2147483647\tauth_token\tabc"));
        assert!(file.contains(".x.com\tTRUE\t/\tTRUE\t2147483647\tct0\td=ef"));
        assert_eq!(lines.len(), 5);
    }

    #[test]
    fn passes_through_netscape_cookie_files() {
        let netscape =
            "# Netscape HTTP Cookie File\n.instagram.com\tTRUE\t/\tTRUE\t0\tsessionid\tx\n";
        assert_eq!(cookie_file(netscape, Platform::Instagram), netscape);
    }

    #[test]
    fn builds_tiktok_cookie_file_from_header() {
        let file = cookie_file(
            "Cookie: sessionid=abc; tt_chain_token=d=ef",
            Platform::TikTok,
        );
        assert!(file.contains(".tiktok.com\tTRUE\t/\tTRUE\t2147483647\tsessionid\tabc"));
        assert!(file.contains(".tiktok.com\tTRUE\t/\tTRUE\t2147483647\ttt_chain_token\td=ef"));
        assert!(!file.contains(".instagram.com"));
    }

    #[test]
    fn normalizes_cookie_store_inputs() {
        let file = stored_cookie_contents("Cookie: sessionid=abc", Platform::TikTok).unwrap();
        assert!(file.contains(".tiktok.com\tTRUE\t/\tTRUE\t2147483647\tsessionid\tabc"));

        let netscape = "# Netscape HTTP Cookie File\n\
                    #HttpOnly_.tiktok.com\tTRUE\t/\tTRUE\t0\tsessionid\tx\n";
        assert_eq!(
            stored_cookie_contents(netscape, Platform::TikTok).unwrap(),
            netscape
        );
        assert_eq!(
            stored_cookie_contents(netscape.trim_end(), Platform::TikTok).unwrap(),
            netscape
        );
        assert!(stored_cookie_contents("  \n", Platform::TikTok).is_err());
        assert!(stored_cookie_contents("# Netscape HTTP Cookie File\n", Platform::TikTok).is_err());
        assert!(
            stored_cookie_contents(&"a".repeat(MAX_STORED_COOKIE_BYTES + 1), Platform::TikTok)
                .is_err()
        );
    }

    #[test]
    fn creates_temp_dir_0700_and_cookie_jar_0600_atomically() {
        use std::os::unix::fs::PermissionsExt;

        let parent = tempfile::TempDir::new().unwrap();
        let dir = parent.path().join("ixian-test");
        scratch::create_private_dir(&dir).unwrap();
        let dir_mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);

        let jar = dir.join("cookies.txt");
        write_cookie_jar(&jar, "cookie data").unwrap();
        let jar_mode = std::fs::metadata(&jar).unwrap().permissions().mode() & 0o777;
        assert_eq!(jar_mode, 0o600);
        // `create_new` refuses to reuse an existing file.
        assert!(write_cookie_jar(&jar, "other").is_err());
        assert_eq!(std::fs::read_to_string(&jar).unwrap(), "cookie data");
    }
}
