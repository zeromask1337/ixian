# Deployment & configuration

## Requirements

For running from source:

- [Rust](https://rustup.rs) (edition 2021)
- [yt-dlp](https://github.com/yt-dlp/yt-dlp) (`brew install yt-dlp`)
- [ffmpeg](https://ffmpeg.org) and ffprobe for merging video and extracting audio (`brew install ffmpeg`)

Docker deployments need none of these on the host; the image bundles them.

## Run

```sh
cargo run --release
```

Listens on `http://127.0.0.1:3000` by default.

## Docker

The [Release workflow](releases.md) publishes a multi-arch (`linux/amd64`, `linux/arm64`) image to GitHub Container Registry:

```sh
docker run -d --init --name ixian -p 127.0.0.1:3000:3000 --restart unless-stopped \
  ghcr.io/zeromask-labs/ixian:latest
```

`--init` reaps zombies left by yt-dlp/ffmpeg and forwards `SIGTERM` to the server. Or use the sample [`compose.yaml`](../compose.yaml) (already sets `init: true`, a temp volume and a shutdown grace period):

```sh
docker compose up -d
```

Each stable release publishes `latest`, the full version (`1.1.1`), the minor version (`1.1`) and the release tag (`v1.1.1`). For immutable deploys, pin the digest.

```sh
docker pull ghcr.io/zeromask-labs/ixian@sha256:<digest>
```

Find the verified digest in the **Release** run summary and in new GitHub release notes.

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
[`Bump yt-dlp`](../.github/workflows/bump-ytdlp.yml) workflow checks PyPI daily and opens a PR when a
new release appears. After merging, include the new pin in the next [release](releases.md).

Mount a volume at `/data/cookies` to persist the [cookie store](cookies.md#cookie-store) across restarts:

```sh
docker run -d --init --name ixian -p 127.0.0.1:3000:3000 --restart unless-stopped \
  -v ixian-cookies:/data/cookies \
  -e IXIAN_TOKEN='change-me' \
  ghcr.io/zeromask-labs/ixian:latest
```

For a bind mount, make it writable by the container user (uid/gid `1000`):
`mkdir -p ./cookies && sudo chown 1000:1000 ./cookies && chmod 700 ./cookies`, then
`-v "$PWD/cookies:/data/cookies"`.

The image healthcheck polls `/healthz`, and `SIGTERM` triggers a graceful shutdown: stop accepting,
kill yt-dlp/ffmpeg process groups, then remove temp dirs.

## Operations

- On `SIGTERM` or `SIGINT` the server stops accepting requests and cancels in-flight work. Connections get up to `IXIAN_SHUTDOWN_GRACE_MS` to drain.
- Jobs are held in memory (a restart loses history) but finished media is kept on disk for `JOB_TTL_MS`. See [async jobs](api.md#async-jobs).
- Each download uses a private scratch directory under `$TMPDIR/ixian-work`; startup and hourly cleanup remove marked orphans. See [limits and scratch handling](api.md#limits).
- The cache lives under `IXIAN_CACHE_DIR` (one process per directory); see [cache behavior](api.md#cache).
- Health and version info are at `GET /healthz`; see [healthz](api.md#get-healthz).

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
| `IXIAN_SNI` | `example.com` | decoy TLS SNI for Meta hosts (empty/`off` disables); see [Instagram notes](cookies.md#platform-notes) |
| `IXIAN_IG_CDN_HOST` | `scontent.cdninstagram.com` | shared Instagram CDN host (empty disables the rewrite) |
| `IXIAN_COOKIE_DIR` | unset | cookie store directory (Docker: `/data/cookies`); auto-loads `<platform>.txt` and enables cookie writes |
| `IXIAN_CACHE_DIR` | `<tmp>/ixian-cache` | disk cache directory (`off` disables caching) |
| `CACHE_TTL` | `604800` | entry lifetime in seconds (`0` never expires) |
| `CACHE_MAX_BYTES` | `10737418240` | LRU byte budget (`0` unlimited) |
| `IXIAN_TOKEN` | unset | require `Authorization: Bearer <token>` on cookie writes and cache admin routes; unset leaves them open |

## CI

[CI](../.github/workflows/ci.yml) runs Rust formatting, Clippy, unit, HTTP and tear tests, then
the bundled plugin and loopback tests with the Dockerfile's yt-dlp pin on master pushes and pull
requests. [Release](../.github/workflows/release.yml) rehearses packaging on relevant PRs
and repeats CI on manual dispatch.

[`bump-ytdlp.yml`](../.github/workflows/bump-ytdlp.yml) runs daily, compares the Dockerfile's pinned
`YTDLP_VERSION` with PyPI, and opens a PR when a newer yt-dlp exists.
