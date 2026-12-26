<div align="center">

# ixian

Self-hosted yt-dlp server in Rust — one HTTP API for video, audio and metadata from YouTube, X, Instagram and TikTok.

```sh
docker run -d --init --name ixian -p 127.0.0.1:3000:3000 --restart unless-stopped \
  ghcr.io/zeromask-labs/ixian:latest
```

[API](docs/api.md) · [Cookies](docs/cookies.md) · [Deployment](docs/deployment.md) · [iPhone Shortcut](docs/apple-shortcut.md) · [Development](docs/development.md)

</div>

Prefer source? Install Rust, yt-dlp and ffmpeg ([requirements](docs/deployment.md#requirements)), then run `cargo run --release`. Or `docker compose up -d` with [`compose.yaml`](compose.yaml).

## Let an agent set it up

Copy this into your coding agent:

```text
Set up ixian on this machine for me. Prefer Docker Compose with compose.yaml in this repo; if anything fails, fall back to Docker, then build from source. Keep it bound to 127.0.0.1:3000, start it detached, and wait until GET /healthz returns status ok. If I need downloads from private or login-restricted posts, do not ask me to paste cookies or tokens in chat: tell me which platform to log into in my browser, how to export cookies, and show the curl -X PUT http://127.0.0.1:3000/cookies/{platform} command for me to run myself. If I need remote access, tell me to set IXIAN_TOKEN locally; never print it. Finish by reporting the server URL, the health check, how to view logs, and where the cookie volume lives.
```

## Features

**Downloads**

- YouTube, x.com/twitter.com, Instagram and TikTok URLs, with per-platform cookies.
- Video (MP4/WebM, capped quality) or audio-only M4A/MP3, from `GET /download`, `POST /download` or async jobs.
- One URL yields one file; `item=N` picks a playlist entry.
- Optional `format` escape hatch for codecs outside the default H.264/AAC choice.

**Media finishing**

- Embed subtitles, thumbnails and metadata tags.
- SponsorBlock `remove` or `mark` (chapters).
- `compatibility=quicktime` remuxes or re-encodes to H.264/AAC MP4.
- `GET/POST /info` probes title, duration, thumbnail and formats without downloading.

**Automation**

- Async jobs with progress, queue position, cancellation, ranged/HEAD file reads and TTL cleanup.
- Disk cache with single-flight request deduplication, TTL/LRU eviction and `Range`/`ETag` support.
- Signed Apple Shortcut for menu-bar video/audio downloads on iPhone.
- `inline=1` browser playback and JSON errors for Shortcuts/Cloudflare Access clients.

**Self-hosting**

- Multi-arch Docker image with pinned yt-dlp, bundled yt-dlp plugins, healthcheck and graceful shutdown.
- Per-request cookies or a persistent, atomically updated cookie store with Instagram session validation.
- URL host allowlist, localhost default, optional bearer token on cookie writes and cache admin.
- Bounded concurrency, queue, timeouts, cookie sizes, output size and scratch cleanup.

## Use cases

| I want to… | Start with |
| --- | --- |
| Download a video as MP4 | `curl -G http://127.0.0.1:3000/download --data-urlencode 'url=<url>' -o video.mp4` — [GET /download](docs/api.md#get-download) |
| Extract audio as M4A or MP3 | `curl -G http://127.0.0.1:3000/download --data-urlencode 'url=<url>' --data-urlencode 'mode=audio' --data-urlencode 'audio_format=mp3' -o audio.mp3` — [Audio only](docs/api.md#audio-only) |
| Queue a long download without holding a connection | `POST /jobs`, then fetch `GET /jobs/{id}` and `GET /jobs/{id}/file` — [Async jobs](docs/api.md#async-jobs) |
| Check formats and duration before downloading | `POST /info` with `{"url":"<url>"}` — [Info probe](docs/api.md#getpost-info) |
| Download a private Instagram or TikTok post | Export cookies from a logged-in browser, then `curl -X PUT http://127.0.0.1:3000/cookies/instagram --data-binary @instagram.txt` — [Cookie store](docs/cookies.md#cookie-store) |
| Save downloads from my iPhone | Install the signed Shortcut and enter server URL + optional Access token — [Apple Shortcut](docs/apple-shortcut.md) |
| Run it on a server with persistent cookies and cache | Use the image with a `/data/cookies` volume and see env vars — [Docker](docs/deployment.md#docker) · [Config](docs/deployment.md#config-env) |

## Docs & help

- [API reference](docs/api.md) — endpoints, parameters, jobs, cache, response codes, limits.
- [Cookies & platform notes](docs/cookies.md) — formats, store, Instagram/TikTok quirks.
- [Deployment & configuration](docs/deployment.md) — Docker, requirements, env vars, operations, CI.
- [Apple Shortcut](docs/apple-shortcut.md) — install, usage, signing and release.
- [Development & testing](docs/development.md) — architecture, Rust/Python/tear tests, benchmarks.
- [Releases](https://github.com/zeromask-labs/ixian/releases) · [Issues](https://github.com/zeromask-labs/ixian/issues) · [yt-dlp docs](https://github.com/yt-dlp/yt-dlp#readme)

## Safety

ixian listens on `127.0.0.1` by default and only accepts `http(s)` URLs on its platform allowlist. Cookies are rejected on `GET` so they stay out of access logs; stored cookies are sensitive, so keep exports private and rotate them when expired. `IXIAN_TOKEN` protects only cookie writes and cache admin routes—keep the server localhost-only or behind Cloudflare Access/reverse proxy otherwise. Respect each platform's terms of service and only download content you have the right to.
