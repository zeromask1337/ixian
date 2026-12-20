# Cookies & platform notes

Cookies are only needed for login-, age- or region-restricted content. Use real cookies
from a logged-in session, never placeholders: bad cookies make yt-dlp fail where an
anonymous download would have worked. Keep cookie files private.

## Cookie formats

The cookie parameter accepts either:

1. A Netscape cookie file (`# Netscape HTTP Cookie File ...`), passed through as-is.
2. A raw `Cookie` header string: `"auth_token=abc; ct0=def"` — expanded to Netscape format for the platform's domain(s).

For Playwright exports, join the cookie array into a header string:
``cookies.map(c => `${c.name}=${c.value}`).join("; ")``.

ixian resolves cookies from the request or [store](#cookie-store) once, writes the selected jar to a private `0600` file and passes it to yt-dlp via `--cookies`. The temporary jar is removed when yt-dlp finishes. Completed jobs retain the media and status, without the request body or cookie jar.

## Cookie store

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
- Docker: the image sets `IXIAN_COOKIE_DIR=/data/cookies`; see [Docker](deployment.md#docker) for the volume mount. For a bind mount, make the host directory writable by uid `1000` (the `node` user).

### Private Instagram videos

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

## Platform notes

- **Instagram:** some networks drop TLS for `*.instagram.com` and geo-picked CDN edges. Two bundled yt-dlp plugins work around that:
  - `ixian_net` connects to Meta with a decoy SNI (`IXIAN_SNI`) while verifying the certificate against the real host.
  - `ixian_ig` rewrites media URLs to the shared `scontent.cdninstagram.com` endpoint (`IXIAN_IG_CDN_HOST`).
  The plugins are loaded with `--plugin-dirs` (`YTDLP_PLUGIN_DIR`; the default `yt-dlp-plugins` next to `src/` is skipped when missing); no global yt-dlp config is touched.
- **TikTok:** `tiktok.com`, `vm.tiktok.com` and `vt.tiktok.com` links are detected; cookies are written for `.tiktok.com`. TikTok rotates session cookies (`ttwid`, `msToken`, `tt_chain_token`, `sessionid`), so a stale export can cause empty formats or login errors — re-export from a logged-in browser session and `PUT` again. Region- and age-gated posts need cookies from an account allowed to view them; photo/slideshow posts are not videos. TikTok uses the default format selector (H.264/AAC preferred) and returns whatever yt-dlp extracts (watermark availability depends on the extractor).

Provider settings live in [Deployment & configuration](deployment.md#config-env).
