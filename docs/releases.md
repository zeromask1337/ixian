# Releasing Ixian

[Release](../.github/workflows/release.yml) builds, verifies, and publishes both
multi-arch GHCR images and the signed `ixian.shortcut` release asset. Only a
manual dispatch on `zeromask-labs/ixian` `master` with `dry_run=false` (guarded
by the master-only `release` GitHub environment) can publish.

## Routine server / yt-dlp release (no Mac required)

When `src/bin/build-shortcut.rs` has not changed since the previous stable tag,
CI automatically carries forward and re-verifies the signed `ixian.shortcut`
from the latest published release.

1. In a PR, bump `version` in `Cargo.toml` and `Cargo.lock` to a new stable
   `X.Y.Z`. Optionally add curated Markdown bullets in
   `.github/releases/vX.Y.Z.md` — if omitted, GitHub auto-generates release
   notes from merged PRs.
2. PR CI runs Rust, Tear, release safeguards, and loopback tests; `Release`
   also builds and smoke-tests the native `linux/amd64` image.
3. After squash-merging to `master`, rehearse the full dual-arch (`amd64` +
   `arm64`) build and OCI assembly:

   ```sh
   gh workflow run release.yml --ref master
   ```

4. Publish when ready (leaving `shortcut_sha256` and `recover_tag` empty):

   ```sh
   gh workflow run release.yml --ref master -f dry_run=false
   ```

## When `src/bin/build-shortcut.rs` changed (Mac signing handoff)

If `src/bin/build-shortcut.rs` changed since the previous stable tag, live
publication refuses to proceed without a freshly signed Shortcut from a
signed-in Mac:

1. Check out the exact `origin/master` commit on a clean Mac with Python 3.11+,
   Rust, `gh` CLI, and an iCloud login, then run:

   ```sh
   scripts/stage-shortcut
   ```

2. The helper signs the generic build (`shortcuts sign --mode anyone`), prints
   `shortcut_sha256`, and stages a GitHub draft containing `ixian.shortcut`.
   Download the draft asset on the Mac to verify Shortcuts shows the three
   import prompts, then cancel before importing.
3. Dispatch **Release** on `master` with `dry_run=false` and the printed
   `shortcut_sha256`.

## What the release pipeline guarantees

- Both native runners (`ubuntu-latest` for `amd64`, `ubuntu-24.04-arm` for
  `arm64`) verify image labels, SBOM, provenance attestations, and `/healthz`
  before assembling the OCI index.
- Immutable GHCR tags (`X.Y.Z` and `vX.Y.Z`) are pushed and verified by digest
  before tagging Git and publishing the GitHub Release; floating aliases
  (`X.Y` and `latest`) move only after GitHub publication succeeds and never
  move backwards.
- Live runs are serialized via concurrency group and isolated behind the
  master-only `release` environment.

## Recovery

- **Before GitHub publication:** rerun **all jobs** on the original workflow
  run (or dispatch again if `master` has not moved). Existing verified drafts
  and GHCR tags are reused idempotently without overwriting published assets.
- **After GitHub publication (image-only repair):** rehearse, then publish with
  `recover_tag`:

  ```sh
  gh workflow run release.yml --ref master -f recover_tag=v1.1.1
  gh workflow run release.yml --ref master -f recover_tag=v1.1.1 -f dry_run=false
  ```

  Recovery verifies the published stable tag and Cargo version, retests any
  existing digest (or rebuilds from the tagged commit), repairs missing full
  tags, and never rolls back `latest` or minor aliases for older versions.

Run `python3 scripts/test_release.py -v` for offline safeguard tests.
