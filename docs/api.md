# API

Base URL in local development: `http://127.0.0.1:3000`.

## `GET /download`

| param | description |
| --- | --- |
| `url` | **required** video URL; must be `http(s)` and match a supported platform host |
| `platform` | optional override: `youtube`, `x`, `instagram`, `tiktok` (otherwise detected from the URL). The URL must still belong to that platform |
| `mode` | `video` (default) or `audio` for the audio track alone |
| `audio_format` | For `mode=audio`, choose `m4a` (default, `audio/mp4`) or `mp3` (`audio/mpeg`) |
| `quality` | `best` (default), `1080`, `720`, `480`, or `data` (single stream up to 480p). Every fallback honors the chosen cap. The request fails if no format qualifies |
| `container` | `mp4` (default) or `webm`; sets `--merge-output-format` |
| `item` | playlist item to return, 1-based (default `1`) |
| `format` | optional yt-dlp format selector; overrides `quality` (advanced escape hatch) |
| `timeout_ms` | optional download timeout in milliseconds (default `600000`, or `YTDLP_TIMEOUT_MS`); `timeoutMs` is accepted as an alias |
| `inline` | `1` serves `content-disposition: inline` for browser playback (default: attachment) |
| `embed` | comma-separated `subs`, `thumbnail`, `metadata` (JSON array also accepted in POST) |
| `sponsorblock` | `remove` or `mark` SponsorBlock segments (default: off) |
| `compatibility` | `quicktime` remuxes/re-encodes to H.264/AAC MP4 (default: off) |

Cookies are **not** accepted on `GET`: they would leak into access logs and browser
history. A `*_cookies` parameter returns `400` with a hint to use `POST /download`.
Stored cookies from the [cookie store](cookies.md#cookie-store) are still used automatically.

```sh
curl -G http://127.0.0.1:3000/download \
  --data-urlencode 'url=https://www.youtube.com/watch?v=dQw4w9WgXcQ' \
  -o video.mp4
```

## Audio only

Set `mode=audio` on `GET /download` or send `"mode": "audio"` in the JSON body of
`POST /download` or `POST /jobs`. The server requests the best audio stream and
extracts audio from a combined video when no separate stream is available.
Use `audio_format` only with `mode=audio`. Supplying it for video returns `400`.
`format` overrides the source selector. Video `quality`, `container` and
`compatibility` settings have no effect on audio.

```sh
curl -G http://127.0.0.1:3000/download \
  --data-urlencode 'url=https://www.youtube.com/watch?v=dQw4w9WgXcQ' \
  --data-urlencode 'mode=audio' -o audio.m4a

curl http://127.0.0.1:3000/download \
  -H 'content-type: application/json' \
  -d '{"url":"https://www.youtube.com/watch?v=dQw4w9WgXcQ","mode":"audio","audio_format":"mp3"}' \
  -o audio.mp3
```

## `POST /download`

Same params in a JSON body (`timeout_ms`, canonical; `timeoutMs` also accepted). Prefer this for cookies (query strings have length limits). Cookies go in `cookies: { "<platform>": "..." }` or `<platform>_cookies`; see [cookie formats](cookies.md#cookie-formats).

```sh
# public posts work without cookies
curl -X POST http://127.0.0.1:3000/download \
  -H 'content-type: application/json' \
  -d '{"url":"https://www.instagram.com/reel/xxxx/"}' \
  -o video.mp4
```

Media-library options map to yt-dlp:

```sh
curl -X POST http://127.0.0.1:3000/download \
  -H 'content-type: application/json' \
  -d '{
    "url": "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
    "embed": ["subs", "thumbnail", "metadata"],
    "sponsorblock": "remove",
    "compatibility": "quicktime"
  }' -o video.mp4
```

- `embed=subs,thumbnail,metadata` adds `--embed-subs`, `--embed-thumbnail` and `--embed-metadata` (tags).
- `sponsorblock=remove` trims sponsor segments (`--sponsorblock-remove all`); `mark` keeps them and adds chapters (`--sponsorblock-mark all`).
- `compatibility=quicktime` probes the result with `ffprobe`. H.264/AAC in MP4 passes through, matching codecs in another container are remuxed, and anything else is re-encoded to H.264/AAC (`libx264`, `aac`, `+faststart`). Requires `ffmpeg`/`ffprobe` (bundled in the image).
- Unknown values return `400`; an empty value disables the option.

Cookies are only needed for login/age-restricted content — use real ones from a logged-in session, never placeholders (bad cookies make yt-dlp fail where an anonymous download would have worked).

To send a real cookie file, JSON-encode it:

```sh
jq -n --rawfile c cookies.txt \
  '{url:"https://x.com/user/status/123", cookies:{x:$c}}' |
  curl -X POST http://127.0.0.1:3000/download \
    -H 'content-type: application/json' --data-binary @- -o video.mp4
```

## Async jobs

Use jobs when a request may outlive a mobile connection. `POST /jobs` takes the same JSON body as `POST /download` and returns `202 Accepted` immediately:

```sh
id=$(curl -s -X POST http://127.0.0.1:3000/jobs \
  -H 'content-type: application/json' \
  -d '{"url":"https://www.youtube.com/watch?v=dQw4w9WgXcQ"}' |
  jq -r .id)
```

| endpoint | description |
| --- | --- |
| `POST /jobs` | enqueue a download; returns `{id, status, position}` |
| `GET /jobs/{id}` | returns `{id, status, progress, bytes, total_bytes, eta, position, error}` |
| `GET /jobs/{id}/file` | streams the finished file; supports single `Range` and `HEAD` |
| `DELETE /jobs/{id}` | cancels a queued or running job and kills its process group |

Status moves `queued -> running -> done`, or ends as `failed` / `cancelled`. `progress` is a percentage (`0`-`100`), `bytes` is downloaded bytes, `eta` is best-effort seconds, and `position` is 1-based while queued (`0` otherwise). Failures carry `error: {error, code, hint}`. Jobs accept the same `mode`, `quality`, `container`, `item` and cookie options as `/download`, and use the same disk cache (a finished job populates it; a cache hit completes the job without running yt-dlp).

```sh
curl -s http://127.0.0.1:3000/jobs/$id
curl -L http://127.0.0.1:3000/jobs/$id/file -o video.mp4
curl -X DELETE http://127.0.0.1:3000/jobs/$id
```

Jobs are held in memory (a restart loses history). At most `MAX_CONCURRENT` downloads (sync or jobs) run at once, with up to `MAX_QUEUE` jobs waiting for a slot; extra job requests get `429`. Finished jobs and their files are deleted after `JOB_TTL_MS`.

## `GET/POST /info`

Probes a URL with `yt-dlp -J --no-playlist --playlist-items 1` and returns trimmed
metadata without downloading. Accepts the same `url`, `platform` and `timeout_ms`
params as `/download`; cookies go in the `POST` body like `/download` and stored
cookies are used automatically. The probe uses a shorter default timeout
(`YTDLP_INFO_TIMEOUT_MS`, 15 s).

```json
{
  "title": "Example",
  "duration": 42.5,
  "thumbnail": "https://…/maxresdefault.jpg",
  "uploader": "Channel",
  "is_live": false,
  "formats": [
    { "height": 1080, "ext": "mp4", "vcodec": "avc1.640028", "acodec": "none", "filesize": 123456 }
  ]
}
```

Only the fields above are exposed; format URLs and IDs are dropped. `/info` is
not cached and does not count toward the download cache size.

## Cache

Downloads use a disk cache by default. The SHA-256 key covers the platform, normalized URL,
resolved yt-dlp selector, output mode and container, playlist item, embeds, SponsorBlock,
QuickTime compatibility and a fingerprint of the exact cookie jar passed to yt-dlp. An
explicit `format` replaces `quality`. Audio extraction ignores video presets and caches
M4A and MP3 separately. The key format has changed to v2. Earlier entries still count
towards the byte budget and age out
through TTL or LRU eviction. The first request for each v2 key downloads a fresh copy.

With caching enabled, matching synchronous requests and jobs wait for the same producer
without occupying download slots. A successful cache publication satisfies all waiters.
If the producer fails, is cancelled or cannot cache the file, the next waiter can retry.
`Range`, `HEAD`, `ETag` and `If-None-Match` work for downloads and completed job files.
Clearing the cache leaves completed jobs available until their own expiry.

Each process needs its own `IXIAN_CACHE_DIR`. If the directory is locked by another
instance or cannot be opened, ixian logs a warning and continues with caching disabled.
At startup it scans valid objects once and builds the size, creation time and LRU indexes.
Hits update recency in memory. A background task persists changes every 30 seconds and
on graceful shutdown. A crash can lose recent touches. `CACHE_TTL` is measured from
creation. Expired objects are rejected on lookup and pruned during maintenance.
`CACHE_MAX_BYTES` limits indexed media bytes. Oversized files bypass the cache.

```sh
curl 'http://127.0.0.1:3000/cache/stats'
curl -X DELETE 'http://127.0.0.1:3000/cache'
```

`GET /cache/stats` and `DELETE /cache` are open by default. Set `IXIAN_TOKEN` to
require `Authorization: Bearer <token>` (or `x-ixian-token: <token>`).

## `GET /healthz`

Always returns `200` while the process is serving; use it for container healthchecks, not for deep
platform checks.

```json
{
  "status": "ok",
  "version": "1.1.1",
  "ytdlp_version": "2026.12.12",
  "active_jobs": 0,
  "cache_bytes": null,
  "disk_free_bytes": 41234567890,
  "uptime_seconds": 1234
}
```

`ytdlp_version` is checked once at startup with a five-second timeout. It stays `null`
if the probe fails. Restart the server to refresh it after upgrading yt-dlp.
`cache_bytes` comes from the in-memory index and is `null` when the cache is disabled.
`disk_free_bytes` is `null` where the OS does not expose it. Every response carries an
`x-request-id` header (an incoming one is preserved) and logs include it.

## Response

- Success: the media file itself (`content-disposition: attachment`, `x-ixian-platform`, `Cache-Control: private`, `ETag`, `Accept-Ranges: bytes`); cache hits also answer `Range`, `HEAD` and `If-None-Match` (`304`). `inline=1` (or `"inline": true` in JSON) switches to `content-disposition: inline` for browser playback. M4A files use `audio/mp4` and MP3 files use `audio/mpeg`. The server opens the finished file before streaming and releases the download slot, so a slow client can keep reading while another download runs.
- Errors: JSON `{ "error": "...", "code": 404, "hint": "..." }`; `code` mirrors the HTTP status. Request validation uses `400` (bad request, including cookies on `GET` and URLs outside the platform allowlist), `401` (cookie write or cache admin without a valid `IXIAN_TOKEN`), `404`, `405`, `413` (cookie too large), `429` (too many concurrent downloads), `500`, `503` (shutting down). yt-dlp stderr is classified into `400` (bad URL/format), `401` (login/cookies), `403` (private/members-only), `404` (deleted/unavailable), `429` (rate limited by the platform), `451` (geo-blocked), `504` (timeout), with `502` for unclassified failures.

## Limits

| limit | value |
| --- | --- |
| concurrent downloads | `4` (`MAX_CONCURRENT`, sync and jobs combined; excess sync requests return `429`, extra jobs wait) |
| job queue | `32` (`MAX_QUEUE`; extra `POST /jobs` requests return `429`) |
| request timeout | `600000` ms (`MAX_TIMEOUT_MS`; larger values return `400`) |
| cookie parameter | `256 KiB` (`MAX_COOKIE_BYTES`) |
| stored cookie file | `1 MiB` (`MAX_STORED_COOKIE_BYTES`) |
| captured stderr | `64 KiB` (`MAX_STDERR_BYTES`) |
| output file | `2 GiB` (`MAX_FILESIZE`, also passed to yt-dlp as `--max-filesize`) |
| request body | `16 MiB` |

yt-dlp runs with `--socket-timeout 10` and `--retries 3`. The URL is passed after
`--`, so a leading dash can never be parsed as a yt-dlp option. A `platform`
override never bypasses the host allowlist, and the URL must use `http` or `https`.

`timeout_ms` covers yt-dlp and any QuickTime probing and conversion together.
For synchronous requests it also covers waiting for the same cache key.
Jobs begin their execution budget after queueing. Streaming the response uses no
download slot or execution budget. On Unix, cancellation, timeout, shutdown or
a disconnected synchronous client terminates the current child process group.

Each download uses a private `0700` directory under `$TMPDIR/ixian-work`. A lock on
a marker file protects it during downloads and while a job owns the file. At startup
ixian removes unlocked, marked orphans. Hourly cleanup requires an age of at least
one hour. Other directories, including unmarked temporary directories left by older
versions, are left alone. Review any legacy leftovers manually before removing them.

## Behavior notes

- The default format prefers H.264/AAC so files play in QuickTime. Instagram's 1080p DASH formats are VP9 (and YouTube's 4K is VP9/AV1) which QuickTime cannot decode — pass `"format": "bv*+ba/b"` to fetch those (playable in VLC/ffmpeg) and `"compatibility": "quicktime"` to get an H.264/AAC MP4 back. `quality` caps height server-side; `format` is the advanced escape hatch and wins over `quality`.
- Playlists are disabled (`--no-playlist` plus `--playlist-items N`): one URL yields one file. `item=N` picks the Nth video; by default the linked post's first video is returned, not the quoted/original one.
- Jobs retain a private file for `JOB_TTL_MS`. ixian uses hard links when possible and copies across filesystems.
