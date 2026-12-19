# ixian

Minimal yt-dlp wrapper server written in Rust.
Downloads video or audio from **YouTube**, **x.com/twitter.com**, **Instagram** and **TikTok**, with per-platform cookie support.

## Requirements

- [Rust](https://rustup.rs) (edition 2021)
- [yt-dlp](https://github.com/yt-dlp/yt-dlp) (`brew install yt-dlp`)
- [ffmpeg](https://ffmpeg.org) and ffprobe for merging video and extracting audio (`brew install ffmpeg`)

## Run

```sh
cargo run --release
```

Listens on `http://127.0.0.1:3000` by default.

### Docker

Every GitHub release publishes a multi-arch (`linux/amd64`, `linux/arm64`) image to GitHub Container Registry:

```sh
docker run -d --init --name ixian -p 127.0.0.1:3000:3000 --restart unless-stopped \
  ghcr.io/zeromask1337/ixian:latest
```

`--init` reaps zombies left by yt-dlp/ffmpeg and forwards `SIGTERM` to the server. Or use the sample [`compose.yaml`](compose.yaml) (already sets `init: true`, a temp volume and a shutdown grace period):

```sh
docker compose up -d
```

Each stable release publishes `latest`, the full version (`1.1.1`), the minor version (`1.1`) and the release tag (`v1.1.1`). For immutable deploys, pin the digest.

```sh
docker pull ghcr.io/zeromask1337/ixian@sha256:<digest>
```

The digest for each release is in the **Publish image** workflow run summary (Actions -> Publish image).

To build locally instead:

```sh
docker build -t ixian .
docker run -d --init --name ixian -p 127.0.0.1:3000:3000 --restart unless-stopped ixian
```

Multi-stage build: `rust:1.99` compiles the binary, `node:24-bookworm-slim` runs it with Node
(yt-dlp's JS runtime for YouTube challenges), yt-dlp (PyPI + EJS) and ffmpeg. `HOST=0.0.0.0`,
`YTDLP_PATH`, `YTDLP_PLUGIN_DIR`, `IXIAN_COOKIE_DIR=/data/cookies` and the yt-dlp config
(`--js-runtimes node`) are preset. Any [config](#config-env) var can be overridden with `-e`,
e.g. `-e YTDLP_FORMAT='bv*+ba/b'`.
yt-dlp is pinned with the `YTDLP_VERSION` build arg so extractor behavior does not change between
builds of the same source. The
[`Bump yt-dlp`](.github/workflows/bump-ytdlp.yml) workflow checks PyPI daily and opens a PR when a
new release appears; merge it and cut a release so **Publish image** builds the new pin.

Mount a volume at `/data/cookies` to persist the [cookie store](#cookie-store) across restarts:

```sh
docker run -d --init --name ixian -p 127.0.0.1:3000:3000 --restart unless-stopped \
  -v ixian-cookies:/data/cookies \
  -e IXIAN_TOKEN='change-me' \
  ghcr.io/zeromask1337/ixian:latest
```

For a bind mount, make it writable by the container user (uid/gid `1000`):
`mkdir -p ./cookies && sudo chown 1000:1000 ./cookies && chmod 700 ./cookies`, then
`-v "$PWD/cookies:/data/cookies"`.

The image healthcheck polls `/healthz`, and `SIGTERM` triggers a graceful shutdown: stop accepting,
kill yt-dlp/ffmpeg process groups, then remove temp dirs.

## API

### `GET /download`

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
Stored cookies from the [cookie store](#cookie-store) are still used automatically.

```sh
curl -G http://127.0.0.1:3000/download \
  --data-urlencode 'url=https://www.youtube.com/watch?v=dQw4w9WgXcQ' \
  -o video.mp4
```

### Audio only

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

### `POST /download`

Same params in a JSON body (`timeout_ms`, canonical; `timeoutMs` also accepted). Prefer this for cookies (query strings have length limits). Cookies go in `cookies: { "<platform>": "..." }` or `<platform>_cookies`.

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

### Async jobs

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

### `GET/POST /info`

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

### Cookie formats

The cookie parameter accepts either:

1. A Netscape cookie file (`# Netscape HTTP Cookie File ...`), passed through as-is.
2. A raw `Cookie` header string: `"auth_token=abc; ct0=def"` — expanded to Netscape format for the platform's domain(s).

For Playwright exports, join the cookie array into a header string:
``cookies.map(c => `${c.name}=${c.value}`).join("; ")``.

ixian resolves cookies from the request or [store](#cookie-store) once, writes the selected jar to a private `0600` file and passes it to yt-dlp via `--cookies`. The temporary jar is removed when yt-dlp finishes. Completed jobs retain the media and status, without the request body or cookie jar.

### Cookie store

Set `IXIAN_COOKIE_DIR` to keep cookies on the server instead of sending them with every request. The server auto-loads `<platform>.txt` (`youtube.txt`, `x.txt`, `instagram.txt`, `tiktok.txt`) per download — a Netscape export or a raw `Cookie:` header — and cookies in the request JSON body take precedence over the file.

Export cookies for a logged-in session as a Netscape file, for example with the [Get cookies.txt LOCALLY](https://chromewebstore.google.com/detail/get-cookiestxt-locally/cclelndahbckbenkjhflpdbgdldlbecc) browser extension, then either drop the file into the directory or upload it:

```sh
mkdir -p ~/.ixian-cookies && chmod 700 ~/.ixian-cookies
IXIAN_COOKIE_DIR=~/.ixian-cookies cargo run --release

# copy an export into place, or upload it (atomic replace)
cp ~/Downloads/www.youtube.com_cookies.txt ~/.ixian-cookies/youtube.txt
curl -X PUT http://127.0.0.1:3000/cookies/youtube \
  --data-binary @www.youtube.com_cookies.txt

# raw Cookie header works too
curl -X PUT http://127.0.0.1:3000/cookies/x \
  --data-binary 'auth_token=...; ct0=...'

curl http://127.0.0.1:3000/cookies          # status only, never cookie values
curl -X DELETE http://127.0.0.1:3000/cookies/youtube
```

- `PUT` accepts a raw `Cookie:` header or a Netscape file and normalizes it to Netscape format. `DELETE` is idempotent (`{"deleted":false}` when nothing was stored).
- Files are written atomically (`0600`) in a `0700` directory, so a crash or concurrent `PUT` never leaves a partial jar. Each download gets a private copy, so rotating cookies does not affect downloads already running.
- Set `IXIAN_TOKEN` to require `Authorization: Bearer <token>` on cookie writes (`PUT`/`DELETE /cookies/{platform}`). If it is unset, writes are open like the rest of the API — keep the server on localhost or behind Cloudflare Access, and set `IXIAN_TOKEN` whenever others can reach it.
- `GET /cookies` stays open and returns `platform`, `present` and `mtime` (Unix seconds). If an Instagram file exists, `session_cookie` reports `missing`, `expired`, `present` or `unreadable`.
- Rotate by repeating `PUT`; the replacement is atomic. Re-export after a login/password change or extractor `401`/login failures, and before cookies expire. Expired cookies are worse than none for some platforms.
- Docker: the image sets `IXIAN_COOKIE_DIR=/data/cookies`; see [Docker](#docker) for the volume mount. For a bind mount, make the host directory writable by uid `1000` (the `node` user).

#### Private Instagram videos

Sign in to Instagram with an account that can play the video. Export Instagram cookies
including HttpOnly cookies. A signed-out browser can still have a `csrftoken`, so check
that the export includes `sessionid`. Keep the file private.

```sh
curl --fail-with-body -X PUT http://127.0.0.1:3000/cookies/instagram \
  --data-binary @instagram.txt
```

Ixian rejects uploads with a missing or expired Instagram session cookie and keeps
the previous file. A `present` status only checks the local cookie. If a download
still returns `401`, verify access in the browser and export a fresh session.
Public videos still work without cookies.

### Cache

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

### `GET /healthz`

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

### Response

- Success: the media file itself (`content-disposition: attachment`, `x-ixian-platform`, `Cache-Control: private`, `ETag`, `Accept-Ranges: bytes`); cache hits also answer `Range`, `HEAD` and `If-None-Match` (`304`). `inline=1` (or `"inline": true` in JSON) switches to `content-disposition: inline` for browser playback. M4A files use `audio/mp4` and MP3 files use `audio/mpeg`. The server opens the finished file before streaming and releases the download slot, so a slow client can keep reading while another download runs.
- Errors: JSON `{ "error": "...", "code": 404, "hint": "..." }`; `code` mirrors the HTTP status. Request validation uses `400` (bad request, including cookies on `GET` and URLs outside the platform allowlist), `401` (cookie write or cache admin without a valid `IXIAN_TOKEN`), `404`, `405`, `413` (cookie too large), `429` (too many concurrent downloads), `500`, `503` (shutting down). yt-dlp stderr is classified into `400` (bad URL/format), `401` (login/cookies), `403` (private/members-only), `404` (deleted/unavailable), `429` (rate limited by the platform), `451` (geo-blocked), `504` (timeout), with `502` for unclassified failures.

### Limits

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

## Apple Shortcut

Install the latest signed build from [GitHub Releases](https://github.com/zeromask1337/ixian/releases/latest):

1. Open the [latest `ixian.shortcut`](https://github.com/zeromask1337/ixian/releases/latest/download/ixian.shortcut) on your iPhone.
2. Tap the download, then open it from **Files -> Downloads**.
3. Tap **Add Shortcut**.

By default it asks for the server URL and the Cloudflare Access service token (`CF-Access-Client-Id` / `CF-Access-Client-Secret`) on import, so no secrets live in the file. Keep the token in a password manager or keychain, not in git.

Shortcuts drops the body of non-2xx responses. Shortcut clients, requests with a
`CF-Access-Client-Id` header and requests with `?soft=1` receive JSON errors with
status `200` and the original status in `code`. File responses preserve conditional
and range statuses such as `304` and `416`.

`src/bin/build-shortcut.rs` builds and signs the shortcut on macOS using `plutil` and `shortcuts sign`. Public signing also requires an iCloud login.

```sh
cargo run --bin build-shortcut        # -> target/ixian.shortcut
open target/ixian.shortcut
```

Pass `--server URL --id ID --secret S` to bake values in instead of asking on import. To publish a release:

```sh
cargo run --bin build-shortcut
gh release create v1.1.1 target/ixian.shortcut -t v1.1.1 --generate-notes
```

Publishing the release also triggers the `Publish image` workflow, which builds `linux/amd64` + `linux/arm64` and pushes `ghcr.io/zeromask1337/ixian` (see [Docker](#docker)). To backfill an existing tag:

```sh
gh workflow run publish-image.yml -f tag=v1.1.1
```

Share a link or copy one and run ixian from the menu bar. Choose what to download.

- Choose **Audio**, then **M4A** or **MP3**. After downloading, choose **Save to Files** or **Share**.
- Choose **Video**, then **Best video**, **720p video** or **Data saver**. You can also **Save to Photos**.

The shortcut sends the selection to `POST /download`. Server errors show the error and its hint. Cloudflare Access pages show as alerts.

## Config (env)

| var | default | description |
| --- | --- | --- |
| `PORT` | `3000` | listen port |
| `HOST` | `127.0.0.1` | listen host (only local by default) |
| `YTDLP_PATH` | `yt-dlp` | yt-dlp binary |
| `YTDLP_PLUGIN_DIR` | `<repo>/yt-dlp-plugins` | yt-dlp plugin directory (skipped when missing) |
| `YTDLP_FORMAT` | best playable mp4 (H.264/AAC) | selector for `quality=best` when `format` is not passed |
| `YTDLP_TIMEOUT_MS` | `600000` | default per-download timeout (capped at `MAX_TIMEOUT_MS`) |
| `YTDLP_INFO_TIMEOUT_MS` | `15000` | default `/info` probe timeout |
| `MAX_CONCURRENT` | `4` | maximum downloads running at once, sync and async jobs combined |
| `MAX_QUEUE` | `32` | maximum async jobs waiting for a download slot |
| `JOB_TTL_MS` | `3600000` | how long finished jobs/files are kept |
| `TMPDIR` | `/tmp` | parent of the private `ixian-work` directory and the default cache |
| `FFMPEG_PATH` | `ffmpeg` | ffmpeg binary for `compatibility=quicktime` |
| `FFPROBE_PATH` | `ffprobe` | ffprobe binary used to detect codecs |
| `IXIAN_SHUTDOWN_GRACE_MS` | `15000` | hard limit for draining connections after `SIGTERM` |
| `RUST_LOG` | `ixian=info,tower_http=info` | tracing filter |
| `IXIAN_SNI` | `example.com` | decoy TLS SNI for Meta hosts (empty/`off` disables); see below |
| `IXIAN_IG_CDN_HOST` | `scontent.cdninstagram.com` | shared Instagram CDN host (empty disables the rewrite) |
| `IXIAN_COOKIE_DIR` | unset | cookie store directory (Docker: `/data/cookies`); auto-loads `<platform>.txt` and enables cookie writes |
| `IXIAN_CACHE_DIR` | `<tmp>/ixian-cache` | disk cache directory (`off` disables caching) |
| `CACHE_TTL` | `604800` | entry lifetime in seconds (`0` never expires) |
| `CACHE_MAX_BYTES` | `10737418240` | LRU byte budget (`0` unlimited) |
| `IXIAN_TOKEN` | unset | require `Authorization: Bearer <token>` on cookie writes and cache admin routes; unset leaves them open |

## Notes

- `src/main.rs` starts the service and coordinates shutdown. HTTP routes live in `src/api/`. The request, cookies and jobs modules handle validation, credential resolution and queueing. Both download paths use the executor in `src/download/`, the disk index in `src/cache/` and scratch leases in `src/scratch.rs`.
- The default format prefers H.264/AAC so files play in QuickTime. Instagram's 1080p DASH formats are VP9 (and YouTube's 4K is VP9/AV1) which QuickTime cannot decode — pass `"format": "bv*+ba/b"` to fetch those (playable in VLC/ffmpeg) and `"compatibility": "quicktime"` to get an H.264/AAC MP4 back. `quality` caps height server-side; `format` is the advanced escape hatch and wins over `quality`.
- Playlists are disabled (`--no-playlist` plus `--playlist-items N`): one URL yields one file. `item=N` picks the Nth video; by default the linked post's first video is returned, not the quoted/original one.
- Jobs retain a private file for `JOB_TTL_MS`. ixian uses hard links when possible and copies across filesystems.
- On `SIGTERM` or `SIGINT` the server stops accepting requests and cancels in-flight work. Connections get up to `IXIAN_SHUTDOWN_GRACE_MS` to drain.
- Instagram: some networks drop TLS for `*.instagram.com` and geo-picked CDN edges. Two bundled yt-dlp plugins work around that:
  - `ixian_net` connects to Meta with a decoy SNI (`IXIAN_SNI`) while verifying the certificate against the real host.
  - `ixian_ig` rewrites media URLs to the shared `scontent.cdninstagram.com` endpoint (`IXIAN_IG_CDN_HOST`).
  The plugins are loaded with `--plugin-dirs` (`YTDLP_PLUGIN_DIR`; the default `yt-dlp-plugins` next to `src/` is skipped when missing); no global yt-dlp config is touched.
- TikTok: `tiktok.com`, `vm.tiktok.com` and `vt.tiktok.com` links are detected; cookies are written for `.tiktok.com`. TikTok rotates session cookies (`ttwid`, `msToken`, `tt_chain_token`, `sessionid`), so a stale export can cause empty formats or login errors — re-export from a logged-in browser session and `PUT` again. Region- and age-gated posts need cookies from an account allowed to view them; photo/slideshow posts are not videos. TikTok uses the default format selector (H.264/AAC preferred) and returns whatever yt-dlp extracts (watermark availability depends on the extractor).
- Respect each platform's terms of service and only download content you have the right to.

## CI

[CI](.github/workflows/ci.yml) runs Rust formatting, Clippy, unit, HTTP and tear tests, then
the bundled plugin and loopback tests with the Dockerfile's yt-dlp pin on pushes and pull
requests. [Publish image](.github/workflows/publish-image.yml) handles multi-arch GHCR publishing.

[`bump-ytdlp.yml`](.github/workflows/bump-ytdlp.yml) runs daily, compares the Dockerfile's pinned
`YTDLP_VERSION` with PyPI, and opens a PR when a newer yt-dlp exists.

## Tests

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

The Rust suite uses local process stubs to cover the HTTP contract, subprocess cleanup,
queueing, shared downloads, cache recovery and eviction, and scratch ownership.

### Deterministic tests with tear

`cargo test` includes the [properties](src/tear_props.rs) for URL normalization, cache
keys, cookies, requests and configuration. They use seed 42 by default. To run just
these tests or explore more inputs, use

```sh
cargo test --locked --bin ixian tear_props
PBT_SEED=11 PBT_MAX_RUNS=1000 cargo test --locked --bin ixian tear_props
```

For a failure, copy the printed `PBT_REPLAY=...` command to replay that property alone.
tear saves failures in `.tear-failures/`. One expected failure tracks a literal
`%2F` in a path segment. Normalizing `https://x.com/%252F` twice changes the path
again. Remove the `#[should_panic]` on `double_encoded_slash_is_stable` when fixed.

The [Rust host](src/jobs/tear.rs) runs separately through the [tear CLI](https://github.com/anomalyco/tear).
Install the version pinned in Cargo and run both models as CI does.

```sh
cargo install --locked --git https://github.com/anomalyco/tear --tag v0.4.0 tear-cli
./scripts/test-tear
```

The script builds the test binary and selects its ignored host entry. By default it
runs 200 trials per model with seed 42 and `--schedule random`. Arguments replace
those defaults. To explore other schedules or replay a reported token, use

```sh
./scripts/test-tear --test jobs --seeds 3..5 --runs 200 --max-steps 25 --schedule pct
./scripts/test-tear --test single-flight --replay '<tpbt1_token>' --twice
```

- `jobs` checks queue positions, progress, completion notifications, cancellation,
  deadlines and the shared download limit.
- `single-flight` adds a temporary disk cache and a spare slot. It checks that one
  producer serves matching jobs and synchronous callers, and that a waiter retries
  after failure, cancellation, timeout or an oversized result.

tear orders up to three actions per round. Workers run on a single Tokio thread with
paused time. The host identifies jobs by submission order and controls yt-dlp at the
process boundary. Neither model launches media tools or contacts a platform.

### Loopback and plugin tests

Run the Python tests with the pinned yt-dlp version in an isolated environment using [uv](https://docs.astral.sh/uv/).

```sh
cargo build --locked --bin ixian
version=$(sed -n 's/^ARG YTDLP_VERSION=//p' Dockerfile)
uv run --no-project --isolated --with "yt-dlp==$version" python -m unittest discover -s tests -v
```

The integration tests substitute a loopback URL after validation, run yt-dlp with the
server's real arguments, pause a transfer to verify progress, and compare the returned
bytes for jobs and synchronous requests. They also use ffmpeg to generate a short video
and ffprobe to verify each audio download contains only the requested audio track.
The plugin tests use local URL and certificate fixtures. No platform access or
credentials are required.

### Cache benchmark

```sh
cargo build --release --locked --bin ixian
python3 tests/bench_cache.py --samples 9 --entries 0 250 1000 3000
```

The script seeds a temporary cache before each startup and reports median loopback times
in milliseconds for health, stats, misses, hits and hits started 5 ms after a health
request. The one-byte downloader stub isolates server overhead. Startup time, real network
transfers and transcoding are excluded. Compare release builds on the same machine using
the same arguments.

### Earlier live smoke tests

These public media results were recorded on 2026-10-27.

| platform | URL | result |
| --- | --- | --- |
| YouTube | `https://youtu.be/aqz-KE-bpKQ` | 28,864,389-byte MP4, H.264/AAC 640×360, 634.6 s |
| x.com | `https://x.com/i/web/status/910031516746514432` | 7,761,912-byte MP4 |
| Instagram | `https://www.instagram.com/reel/Chunk8-jurw/` | 1,949,801-byte MP4 |

Public URLs can disappear or become login-gated; use cookies when a platform asks for authentication.
