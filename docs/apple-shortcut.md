# Apple Shortcut

Install the latest signed build from [GitHub Releases](https://github.com/zeromask-labs/ixian/releases/latest):

1. Open the [latest `ixian.shortcut`](https://github.com/zeromask-labs/ixian/releases/latest/download/ixian.shortcut) on your iPhone.
2. Tap the download, then open it from **Files -> Downloads**.
3. Tap **Add Shortcut**.

By default it asks for the server URL and the Cloudflare Access service token (`CF-Access-Client-Id` / `CF-Access-Client-Secret`) on import, so no secrets live in the file. Keep the token in a password manager or keychain, not in git.

Shortcuts drops the body of non-2xx responses. Shortcut clients, requests with a
`CF-Access-Client-Id` header and requests with `?soft=1` receive JSON errors with
status `200` and the original status in `code`. File responses preserve conditional
and range statuses such as `304` and `416`.

Share a link or copy one and run ixian from the menu bar. Choose what to download.

- Choose **Audio**, then **M4A** or **MP3**. After downloading, choose **Save to Files** or **Share**.
- Choose **Video**, then **Best video**, **720p video** or **Data saver**. You can also **Save to Photos**.

The shortcut sends the selection to `POST /download`. Server errors show the error and its hint. Cloudflare Access pages show as alerts.

## Build and sign

`src/bin/build-shortcut.rs` builds and signs the shortcut on macOS using `plutil` and `shortcuts sign`. Public signing also requires an iCloud login.

```sh
cargo run --bin build-shortcut        # -> target/ixian.shortcut
open target/ixian.shortcut
```

Pass `--server URL --id ID --secret S` to bake values in instead of asking on import.

Keep personalized builds private. For public distribution, follow the
[release handoff](releases.md). The Mac helper signs a fresh generic build
with all three import questions and stages it in a GitHub draft.
