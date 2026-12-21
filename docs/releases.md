# Releasing Ixian

[Release](../.github/workflows/release.yml) replaces **Publish image**. Let any
old runs finish before switching. Stop using the release editor to publish,
and retire any calls to the old workflow. Publishing a GitHub release no
longer starts an image build. Only a manual run on this repository's
`master` with `dry_run=false` can publish. Keep this workflow the sole writer
of stable GHCR tags.

## Prepare and rehearse

1. In a PR, update the package version in Cargo.toml and the corresponding
   Cargo.lock entry. Use a new stable X.Y.Z. Add reviewed user-facing Markdown
   bullets to `.github/releases/vX.Y.Z.md`. The current 1.1.1 is already released.
2. CI checks every PR. Changes to the image, source, release scripts, notes
   or workflows also build both native images and assemble a local OCI index.
   A failed builder or smoke test blocks assembly. The release workflow's
   duplicate CI job and privileged job skip on PRs. For automated yt-dlp PRs
   see the token caveat in [Bump yt-dlp](../.github/workflows/bump-ytdlp.yml).
3. After merge, run `gh workflow run release.yml --ref master` and check the
   summary for the commit and version. Dispatch runs CI too. Rehearsals need
   no draft, signing credentials or registry write access. They create no
   tags and retain temporary Actions artifacts for one day.

## Stage on a signed-in Mac

Use a clean checkout of that same master commit, Python 3.11+, Rust, GitHub
CLI with release access and an iCloud login for public Shortcut signing.
Review the commit and run from the repository root.

```sh
scripts/stage-shortcut
```

The helper signs only the generic build with `shortcuts sign --mode anyone`.
It prints the version, commit and SHA-256 and creates a draft targeting that
commit with only `ixian.shortcut`. Keep the printed checksum. Never substitute
a personalized Shortcut or put Apple credentials on a runner. Download the
draft asset on the Mac and check that Shortcuts accepts it and shows the
server, client ID and secret import questions. Cancel before importing.

## Publish

Confirm the draft target and master still match the rehearsed SHA. In
**Actions → Release → Run workflow**, select master, paste the helper's
`shortcut_sha256`, leave `recover_tag` empty and uncheck `dry_run`.

The job verifies the draft, asset name, bytes, GitHub checksum and signed
archive header. The trusted Mac and operator verify the Apple signature and
generic contents. CI cannot inspect the encrypted workflow. The only write
job uses the repository token with contents and packages write permissions.
No additional release secrets are needed.

Both native runners exercise the actual image manifest by digest and check
its labels and health response. The index includes both tested manifests and
their SBOM and provenance attestations. The job verifies the full GHCR tags,
tags the tested commit, publishes the draft with the reviewed notes, image
digest and Shortcut checksum, then promotes the minor alias and `latest`.
The live concurrency group covers the entire run across versions. Check
the run summary, release asset link and image digest after publication.

## Recovery

- Before GitHub publication, retry the same workflow run with the same
  draft and checksum. Rerun **all jobs** to refresh expired artifacts and
  registry state. A new dispatch also works if master still matches.
  If master advanced, the original run retains its SHA. Never move a tag
  or replace a published asset. Conflicting digests, stale drafts and
  mismatched commits need investigation.
- After GitHub publication, use image-only recovery on master. Rehearse
  first, then repeat with `-f dry_run=false` to repair missing tags.

  ```sh
  gh workflow run release.yml --ref master -f recover_tag=v1.1.1
  ```

  Recovery requires a published stable release, a tag in master's history
  and a matching Cargo version. It leaves GitHub releases and Shortcuts alone.
  If either full image tag exists, both runners retest that exact index.
  Only missing full tags are added. If both are missing, the builders use
  the tagged commit. A backfill below the newest version leaves **all**
  floating aliases untouched. The newest version can repair aliases after
  partial publication. Legacy releases that lack matching Cargo metadata,
  labels, attestations or versioned health checks fail closed.

Run `python3 scripts/test_release.py -v` for offline failure tests.
