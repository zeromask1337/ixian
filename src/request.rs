use crate::{
    config::{parse_ms, MAX_TIMEOUT_MS},
    cookies::validate_request_cookies,
    error::ApiError,
};
use axum::http::Uri;
use serde_json::{Map, Value};
use std::{collections::HashMap, time::Duration};
use url::Url;

const GET_COOKIE_HINT: &str = "send cookies in a POST /download JSON body instead";
const GET_COOKIE_PARAMS: [&str; 4] = [
    "youtube_cookies",
    "x_cookies",
    "instagram_cookies",
    "tiktok_cookies",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Platform {
    YouTube,
    X,
    Instagram,
    TikTok,
}

impl Platform {
    pub(crate) const ALL: [Platform; 4] = [
        Platform::YouTube,
        Platform::X,
        Platform::Instagram,
        Platform::TikTok,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Platform::YouTube => "youtube",
            Platform::X => "x",
            Platform::Instagram => "instagram",
            Platform::TikTok => "tiktok",
        }
    }

    fn hosts(self) -> &'static [&'static str] {
        match self {
            Platform::YouTube => &["youtube.com", "youtu.be"],
            Platform::X => &["x.com", "twitter.com"],
            Platform::Instagram => &["instagram.com"],
            Platform::TikTok => &["tiktok.com", "vm.tiktok.com", "vt.tiktok.com"],
        }
    }

    pub(crate) fn domains(self) -> &'static [&'static str] {
        match self {
            Platform::YouTube => &[".youtube.com"],
            Platform::X => &[".x.com", ".twitter.com"],
            Platform::Instagram => &[".instagram.com"],
            Platform::TikTok => &[".tiktok.com"],
        }
    }

    fn from_name(name: &str) -> Option<Platform> {
        Platform::ALL.into_iter().find(|p| p.name() == name)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct EmbedOptions {
    pub(crate) subs: bool,
    pub(crate) thumbnail: bool,
    pub(crate) metadata: bool,
}

impl EmbedOptions {
    /// Parses `subs,thumbnail,metadata`; an empty value means no embeds.
    fn parse(value: &str) -> Result<Self, ApiError> {
        let mut options = Self::default();
        for item in value
            .split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
        {
            match item {
                "subs" => options.subs = true,
                "thumbnail" => options.thumbnail = true,
                "metadata" => options.metadata = true,
                other => {
                    return Err(ApiError::bad_request(format!(
                        "unknown embed '{other}' (expected: subs, thumbnail, metadata)"
                    )))
                }
            }
        }
        Ok(options)
    }

    fn from_json(value: Option<&Value>) -> Result<Self, ApiError> {
        match value {
            None | Some(Value::Null) => Ok(Self::default()),
            Some(Value::String(text)) => Self::parse(text),
            Some(Value::Array(items)) => {
                let mut options = Self::default();
                for item in items {
                    let text = item.as_str().ok_or_else(|| {
                        ApiError::bad_request("'embed' array entries must be strings")
                    })?;
                    options = options.merge(Self::parse(text)?);
                }
                Ok(options)
            }
            Some(_) => Err(ApiError::bad_request(
                "'embed' must be a string or an array of strings",
            )),
        }
    }

    fn merge(self, other: Self) -> Self {
        Self {
            subs: self.subs || other.subs,
            thumbnail: self.thumbnail || other.thumbnail,
            metadata: self.metadata || other.metadata,
        }
    }

    fn tag(self) -> String {
        let mut tag = String::new();
        if self.subs {
            tag.push('s');
        }
        if self.thumbnail {
            tag.push('t');
        }
        if self.metadata {
            tag.push('m');
        }
        if tag.is_empty() {
            tag.push('-');
        }
        tag
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SponsorBlock {
    #[default]
    Off,
    Remove,
    Mark,
}

impl SponsorBlock {
    fn parse(value: &str) -> Result<Self, ApiError> {
        match value.trim() {
            "" | "off" | "none" => Ok(Self::Off),
            "remove" => Ok(Self::Remove),
            "mark" => Ok(Self::Mark),
            other => Err(ApiError::bad_request(format!(
                "unknown sponsorblock '{other}' (expected: remove, mark)"
            ))),
        }
    }

    fn from_json(value: Option<&Value>) -> Result<Self, ApiError> {
        match value {
            None | Some(Value::Null) => Ok(Self::Off),
            Some(Value::String(text)) => Self::parse(text),
            Some(_) => Err(ApiError::bad_request(
                "'sponsorblock' must be a string (remove or mark)",
            )),
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Remove => "remove",
            Self::Mark => "mark",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Compatibility {
    #[default]
    Off,
    Quicktime,
}

impl Compatibility {
    fn parse(value: &str) -> Result<Self, ApiError> {
        match value.trim() {
            "" | "off" | "none" => Ok(Self::Off),
            "quicktime" => Ok(Self::Quicktime),
            other => Err(ApiError::bad_request(format!(
                "unknown compatibility '{other}' (expected: quicktime)"
            ))),
        }
    }

    fn from_json(value: Option<&Value>) -> Result<Self, ApiError> {
        match value {
            None | Some(Value::Null) => Ok(Self::Off),
            Some(Value::String(text)) => Self::parse(text),
            Some(_) => Err(ApiError::bad_request(
                "'compatibility' must be a string (quicktime)",
            )),
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Quicktime => "quicktime",
        }
    }
}

fn supported_names() -> String {
    Platform::ALL
        .iter()
        .map(|platform| platform.name())
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) fn parse_platform(name: &str) -> Result<Platform, ApiError> {
    Platform::from_name(name).ok_or_else(|| {
        ApiError::bad_request(format!(
            "unknown platform '{name}' (expected: {})",
            supported_names()
        ))
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AudioFormat {
    M4a,
    Mp3,
}

impl AudioFormat {
    pub(crate) fn extension(self) -> &'static str {
        match self {
            Self::M4a => "m4a",
            Self::Mp3 => "mp3",
        }
    }

    pub(crate) fn mime(self) -> &'static str {
        match self {
            Self::M4a => "audio/mp4",
            Self::Mp3 => "audio/mpeg",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Video,
    Audio(AudioFormat),
}

impl Mode {
    fn from_json(object: &Value) -> Result<Self, ApiError> {
        let field = |key: &str| match object.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.as_str())),
            Some(_) => Err(ApiError::bad_request(format!("'{key}' must be a string"))),
        };
        Self::parse(field("mode")?, field("audio_format")?)
    }

    fn parse(value: Option<&str>, audio_format: Option<&str>) -> Result<Self, ApiError> {
        let mode = value.filter(|s| !s.is_empty()).unwrap_or("video");
        let audio_format = audio_format.filter(|s| !s.is_empty());
        if mode.eq_ignore_ascii_case("video") {
            if audio_format.is_some() {
                return Err(ApiError::bad_request("'audio_format' requires mode=audio"));
            }
            return Ok(Self::Video);
        }
        if !mode.eq_ignore_ascii_case("audio") {
            return Err(ApiError::bad_request(format!(
                "unknown mode '{mode}' (expected: video, audio)"
            )));
        }
        match audio_format.unwrap_or("m4a") {
            s if s.eq_ignore_ascii_case("m4a") => Ok(Self::Audio(AudioFormat::M4a)),
            s if s.eq_ignore_ascii_case("mp3") => Ok(Self::Audio(AudioFormat::Mp3)),
            other => Err(ApiError::bad_request(format!(
                "unknown audio_format '{other}' (expected: m4a, mp3)"
            ))),
        }
    }

    pub(crate) fn is_audio(self) -> bool {
        matches!(self, Mode::Audio(_))
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Mode::Video => "video",
            Mode::Audio(_) => "audio",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Quality {
    Best,
    P1080,
    P720,
    P480,
    Data,
}

impl Quality {
    fn parse(value: Option<&str>) -> Result<Self, ApiError> {
        match value.filter(|value| !value.is_empty()) {
            None => Ok(Quality::Best),
            Some(value) if value.eq_ignore_ascii_case("best") => Ok(Quality::Best),
            Some("1080") => Ok(Quality::P1080),
            Some("720") => Ok(Quality::P720),
            Some("480") => Ok(Quality::P480),
            Some(value) if value.eq_ignore_ascii_case("data") => Ok(Quality::Data),
            Some(value) => Err(ApiError::bad_request(format!(
                "unknown quality '{value}' (expected: best, 1080, 720, 480, data)"
            ))),
        }
    }

    pub(crate) fn selector(self, container: Container, default_format: &str) -> String {
        let webm = container == Container::Webm;
        match self {
            Quality::Best if webm => concat!(
                "bv*[vcodec^=vp9]+ba[acodec=opus]/",
                "bv*[ext=webm]+ba/b[ext=webm]/bv*+ba/b"
            )
            .to_string(),
            Quality::Best => default_format.to_string(),
            Quality::P1080 => capped_selector(1080, webm),
            Quality::P720 => capped_selector(720, webm),
            Quality::P480 => capped_selector(480, webm),
            Quality::Data if webm => "b[height<=480][ext=webm]/b[height<=480]".to_string(),
            Quality::Data => "b[height<=480]".to_string(),
        }
    }
}

fn capped_selector(height: u16, webm: bool) -> String {
    if webm {
        format!(
            "bv*[height<={height}][vcodec^=vp9]+ba[acodec=opus]/\
             bv*[height<={height}]+ba/b[height<={height}]"
        )
    } else {
        format!(
            "bv*[height<={height}][vcodec^=avc1]+ba[acodec^=mp4a]/\
             bv*[height<={height}]+ba/b[height<={height}]"
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Container {
    Mp4,
    Webm,
}

impl Container {
    fn parse(value: Option<&str>) -> Result<Self, ApiError> {
        match value.filter(|value| !value.is_empty()) {
            None => Ok(Container::Mp4),
            Some(value) if value.eq_ignore_ascii_case("mp4") => Ok(Container::Mp4),
            Some(value) if value.eq_ignore_ascii_case("webm") => Ok(Container::Webm),
            Some(value) => Err(ApiError::bad_request(format!(
                "unknown container '{value}' (expected: mp4, webm)"
            ))),
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Container::Mp4 => "mp4",
            Container::Webm => "webm",
        }
    }
}

fn parse_item(value: Option<&str>) -> Result<usize, ApiError> {
    match value.filter(|value| !value.is_empty()) {
        None => Ok(1),
        Some(value) => value
            .trim()
            .parse::<usize>()
            .ok()
            .filter(|item| *item > 0)
            .ok_or_else(|| {
                ApiError::bad_request(format!("invalid item '{value}' (expected a number >= 1)"))
            }),
    }
}

fn item_from_json(value: Option<&Value>) -> Result<usize, ApiError> {
    match value {
        None | Some(Value::Null) => Ok(1),
        Some(Value::Number(number)) => number
            .as_u64()
            .and_then(|item| usize::try_from(item).ok())
            .filter(|item| *item > 0)
            .ok_or_else(|| ApiError::bad_request("invalid 'item' (expected a number >= 1)")),
        Some(Value::String(value)) => parse_item(Some(value)),
        Some(_) => Err(ApiError::bad_request(
            "invalid 'item' (expected a number >= 1)",
        )),
    }
}

fn parse_bool(value: &str) -> bool {
    let value = value.trim().to_ascii_lowercase();
    value.is_empty() || matches!(value.as_str(), "1" | "true" | "yes" | "on")
}

fn parse_bool_value(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(value)) => *value,
        Some(Value::String(value)) => parse_bool(value),
        Some(Value::Number(value)) => value.as_u64() == Some(1),
        _ => false,
    }
}

/// Parses and validates a request URL, returning the cleaned URL (stray
/// backslashes removed) and the platform it belongs to. A `platform` override
/// still has to match the URL host: it never widens the allowlist.
fn validate_url(raw_url: &str, requested: Option<&str>) -> Result<(String, Platform), ApiError> {
    let platform = match requested.filter(|name| !name.is_empty()) {
        Some(requested) => parse_platform(requested)?,
        None => detect_platform(raw_url).ok_or_else(|| {
            ApiError::bad_request(format!(
                "cannot detect platform (supported: {}); pass 'platform' to override",
                supported_names()
            ))
        })?,
    };

    let cleaned = raw_url.replace('\\', "");
    let url = Url::parse(&cleaned)
        .map_err(|_| ApiError::bad_request("invalid url (expected an absolute http(s) URL)"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(ApiError::bad_request("url must use http or https"));
    }
    let host = url
        .host_str()
        .ok_or_else(|| ApiError::bad_request("url has no host"))?;
    if !host_allowed(platform, host) {
        return Err(ApiError::bad_request(format!(
            "url host '{host}' is not allowed for platform '{}'",
            platform.name()
        )));
    }

    Ok((cleaned, platform))
}

fn detect_platform(raw_url: &str) -> Option<Platform> {
    let url = Url::parse(&raw_url.replace('\\', "")).ok()?;
    let host = url.host_str()?;
    Platform::ALL
        .into_iter()
        .find(|platform| host_allowed(*platform, host))
}

fn host_allowed(platform: Platform, host: &str) -> bool {
    let host = host.strip_prefix("www.").unwrap_or(host);
    platform
        .hosts()
        .iter()
        .any(|candidate| host == *candidate || host.ends_with(&format!(".{candidate}")))
}

fn parse_ms_value(value: Option<&Value>) -> Option<Duration> {
    match value? {
        Value::String(text) => parse_ms(text),
        Value::Number(number) => {
            let ms = number.as_f64()?;
            (ms.is_finite() && ms > 0.0)
                .then(|| Duration::from_millis(ms.min(u64::MAX as f64) as u64))
        }
        _ => None,
    }
}

/// `timeout_ms` is canonical; `timeoutMs` is accepted as an alias.
fn checked_timeout(duration: Duration) -> Result<Duration, ApiError> {
    if duration.as_millis() > u128::from(MAX_TIMEOUT_MS) {
        return Err(ApiError::bad_request(format!(
            "'timeout_ms' must be at most {MAX_TIMEOUT_MS} milliseconds"
        )));
    }
    Ok(duration)
}

fn query_timeout(params: &HashMap<String, String>) -> Result<Option<Duration>, ApiError> {
    let Some(value) = params.get("timeout_ms").or_else(|| params.get("timeoutMs")) else {
        return Ok(None);
    };
    let duration = parse_ms(value).ok_or_else(|| {
        ApiError::bad_request("'timeout_ms' must be a positive number of milliseconds")
    })?;
    checked_timeout(duration).map(Some)
}

fn json_timeout(object: &Map<String, Value>) -> Result<Option<Duration>, ApiError> {
    let Some(value) = object.get("timeout_ms").or_else(|| object.get("timeoutMs")) else {
        return Ok(None);
    };
    let duration = parse_ms_value(Some(value)).ok_or_else(|| {
        ApiError::bad_request("'timeout_ms' must be a positive number of milliseconds")
    })?;
    checked_timeout(duration).map(Some)
}

/// Removes stray backslashes (e.g. from copy-pasted urls like `\?utm_source\=x`) while keeping valid JSON escapes.
fn sanitize_json_escapes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.peek().copied() {
                Some(next)
                    if matches!(next, '\\' | '/' | '"' | 'b' | 'f' | 'n' | 'r' | 't' | 'u') =>
                {
                    out.push(ch);
                    out.push(next);
                    chars.next();
                }
                _ => {}
            }
        } else {
            out.push(ch);
        }
    }
    out
}

pub(crate) struct DownloadRequest {
    pub(crate) url: String,
    pub(crate) platform: Platform,
    pub(crate) cookies: Option<String>,
    pub(crate) format: Option<String>,
    pub(crate) mode: Mode,
    pub(crate) quality: Quality,
    pub(crate) container: Container,
    pub(crate) item: usize,
    pub(crate) timeout: Option<Duration>,
    pub(crate) inline: bool,
    pub(crate) embed: EmbedOptions,
    pub(crate) sponsorblock: SponsorBlock,
    compatibility: Compatibility,
}

impl DownloadRequest {
    /// QuickTime conversion targets video MP4 and would replace the extracted audio.
    pub(crate) fn compatibility(&self) -> Compatibility {
        if self.mode.is_audio() {
            Compatibility::Off
        } else {
            self.compatibility
        }
    }

    /// The resolved selector already accounts for quality and overrides.
    /// Audio extraction uses its own format regardless of the video container.
    pub(crate) fn cache_variant(&self) -> String {
        format!(
            "{}:{}:{}:{}:{}:{}",
            self.mode.name(),
            match self.mode {
                Mode::Video => self.container.name(),
                Mode::Audio(format) => format.extension(),
            },
            self.item,
            self.embed.tag(),
            self.sponsorblock.name(),
            self.compatibility().name(),
        )
    }
}

pub(crate) struct InfoRequest {
    pub(crate) url: String,
    pub(crate) platform: Platform,
    pub(crate) cookies: Option<String>,
    pub(crate) timeout: Option<Duration>,
}

type Params = HashMap<String, String>;

fn parse_query(uri: &Uri, hint: &str) -> Result<(InfoRequest, Params), ApiError> {
    let params: HashMap<String, String> =
        url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
            .into_owned()
            .collect();
    if let Some((name, _)) = params
        .iter()
        .find(|(name, _)| GET_COOKIE_PARAMS.contains(&name.as_str()))
    {
        return Err(ApiError::bad_request_with_hint(
            format!("'{name}' is not accepted in GET query strings"),
            hint,
        ));
    }

    let url = params
        .get("url")
        .map(String::as_str)
        .filter(|url| !url.is_empty())
        .ok_or_else(|| ApiError::bad_request("missing 'url' query parameter"))?;
    let (url, platform) = validate_url(url, params.get("platform").map(String::as_str))?;
    let timeout = query_timeout(&params)?;

    Ok((
        InfoRequest {
            url,
            platform,
            cookies: None,
            timeout,
        },
        params,
    ))
}

pub(crate) fn info_request_from_query(uri: &Uri) -> Result<InfoRequest, ApiError> {
    parse_query(uri, "send cookies in a POST /info JSON body instead").map(|(request, _)| request)
}

pub(crate) fn download_request_from_query(uri: &Uri) -> Result<DownloadRequest, ApiError> {
    let (
        InfoRequest {
            url,
            platform,
            cookies,
            timeout,
        },
        params,
    ) = parse_query(uri, GET_COOKIE_HINT)?;
    Ok(DownloadRequest {
        url,
        platform,
        cookies,
        format: params
            .get("format")
            .filter(|format| !format.is_empty())
            .cloned(),
        mode: Mode::parse(
            params.get("mode").map(String::as_str),
            params.get("audio_format").map(String::as_str),
        )?,
        quality: Quality::parse(params.get("quality").map(String::as_str))?,
        container: Container::parse(params.get("container").map(String::as_str))?,
        item: parse_item(params.get("item").map(String::as_str))?,
        timeout,
        inline: params.get("inline").is_some_and(|value| parse_bool(value)),
        embed: params
            .get("embed")
            .map(|value| EmbedOptions::parse(value))
            .transpose()?
            .unwrap_or_default(),
        sponsorblock: params
            .get("sponsorblock")
            .map(|value| SponsorBlock::parse(value))
            .transpose()?
            .unwrap_or_default(),
        compatibility: params
            .get("compatibility")
            .map(|value| Compatibility::parse(value))
            .transpose()?
            .unwrap_or_default(),
    })
}

fn parse_json(body: &str) -> Result<(InfoRequest, Value), ApiError> {
    let parsed: Value = match serde_json::from_str(body) {
        Ok(value) => value,
        Err(_) => serde_json::from_str(&sanitize_json_escapes(body)).map_err(|_| {
            ApiError::bad_request("invalid JSON body (check for stray escapes in the url)")
        })?,
    };
    let object = parsed.as_object().ok_or_else(|| {
        ApiError::bad_request("invalid JSON body (expected an object with a 'url' field)")
    })?;

    let url = object
        .get("url")
        .and_then(Value::as_str)
        .filter(|url| !url.is_empty())
        .ok_or_else(|| ApiError::bad_request("missing 'url' in JSON body"))?;
    let (url, platform) = validate_url(url, object.get("platform").and_then(Value::as_str))?;
    let timeout = json_timeout(object)?;

    let cookies = object
        .get("cookies")
        .and_then(Value::as_object)
        .and_then(|cookies| cookies.get(platform.name()))
        .and_then(Value::as_str)
        .or_else(|| {
            object
                .get(&format!("{}_cookies", platform.name()))
                .and_then(Value::as_str)
        })
        .map(str::to_string);

    validate_request_cookies(cookies.as_deref())?;

    Ok((
        InfoRequest {
            url,
            platform,
            cookies,
            timeout,
        },
        parsed,
    ))
}

pub(crate) fn info_request_from_json(body: &str) -> Result<InfoRequest, ApiError> {
    parse_json(body).map(|(request, _)| request)
}

pub(crate) fn download_request_from_json(body: &str) -> Result<DownloadRequest, ApiError> {
    let (
        InfoRequest {
            url,
            platform,
            cookies,
            timeout,
        },
        object,
    ) = parse_json(body)?;
    Ok(DownloadRequest {
        url,
        platform,
        cookies,
        format: object
            .get("format")
            .and_then(Value::as_str)
            .filter(|format| !format.is_empty())
            .map(str::to_string),
        mode: Mode::from_json(&object)?,
        quality: Quality::parse(object.get("quality").and_then(Value::as_str))?,
        container: Container::parse(object.get("container").and_then(Value::as_str))?,
        item: item_from_json(object.get("item"))?,
        timeout,
        inline: parse_bool_value(object.get("inline")),
        embed: EmbedOptions::from_json(object.get("embed"))?,
        sponsorblock: SponsorBlock::from_json(object.get("sponsorblock"))?,
        compatibility: Compatibility::from_json(object.get("compatibility"))?,
    })
}

#[cfg(test)]
mod tests;
