"""Plan and publish a stable release. Only the publish command writes remotely."""

import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import subprocess
import sys
import tempfile
import tomllib

REPO = "zeromask-labs/ixian"
IMAGE = f"ghcr.io/{REPO}"
SHORTCUT_SOURCE = "src/bin/build-shortcut.rs"
VERSION = r"(?:0|[1-9][0-9]*)"
STABLE = re.compile(rf"{VERSION}\.{VERSION}\.{VERSION}")


def require(ok, message):
    if not ok:
        raise SystemExit(message)


def run(*args):
    return subprocess.check_output(args, text=True).strip()


def output(**values):
    with open(os.environ["GITHUB_OUTPUT"], "a") as out:
        for key, value in values.items():
            print(f"{key}={value}", file=out)


def summary(message):
    print(message)
    with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as out:
        print(message, file=out)


def api(path, *args):
    return json.loads(run("gh", "api", f"repos/{REPO}/{path}", *args))


def version_at(sha):
    version = tomllib.loads(run("git", "show", f"{sha}:Cargo.toml"))["package"]["version"]
    require(STABLE.fullmatch(version), "Expected stable Cargo version X.Y.Z")
    return version


def notes_path(version):
    return Path(f".github/releases/v{version}.md")


def notes(version):
    path = notes_path(version)
    require(path.is_file() and not path.is_symlink(), f"Missing {path}")
    body = path.read_text().strip()
    require(re.search(r"^- .*\w", body, re.M), f"Add release bullets in {path}")
    return body


def resolve_notes(version, prev_tag, sha):
    path = notes_path(version)
    if path.exists() or path.is_symlink():
        return notes(version)
    args = ["releases/generate-notes", "-f", f"tag_name=v{version}", "-f", f"target_commitish={sha}"]
    if prev_tag:
        args.extend(["-f", f"previous_tag_name={prev_tag}"])
    body = api(*args).get("body", "").strip()
    require(body, "Generated release notes were empty")
    return body


def number(version):
    return tuple(map(int, version.split(".")))


def latest_stable_tag(tags):
    stable = [t for t in tags if t.startswith("v") and STABLE.fullmatch(t[1:])]
    return max(stable, key=lambda t: number(t[1:]), default="")


def shortcut_changed(prev_tag, sha):
    if not prev_tag:
        return True
    diff = run("git", "diff", "--name-only", f"{prev_tag}..{sha}", "--", SHORTCUT_SOURCE)
    return bool(diff.strip())


def existing_image(version, tags):
    digests = {run("regctl", "image", "digest", f"{IMAGE}:{name}")
               for name in (version, f"v{version}") if name in tags}
    require(len(digests) <= 1, "Conflicting immutable image tags")
    return next(iter(digests), "")


def recovery_commit(tag):
    require(tag.startswith("v") and STABLE.fullmatch(tag[1:]), "Expected vX.Y.Z")
    release = api(f"releases/tags/{tag}")
    require(not release["draft"] and not release["prerelease"] and release["tag_name"] == tag,
            "Recovery needs a published stable release")
    sha = run("git", "rev-parse", f"refs/tags/{tag}^{{commit}}")
    run("git", "merge-base", "--is-ancestor", sha, os.environ["GITHUB_SHA"])
    require(tag == f"v{version_at(sha)}", "Tag and Cargo version differ")
    return sha


def plan():
    recovery = os.environ.get("RECOVER_TAG", "")
    live = os.environ.get("DRY_RUN") == "false"
    sha = recovery_commit(recovery) if recovery else os.environ["GITHUB_SHA"]
    version = version_at(sha)
    existing = ""
    if live or recovery:
        existing = existing_image(version, run("regctl", "tag", "ls", IMAGE).splitlines())
    summary(f"### v{version} at {sha}\n\nImage: {existing or 'new native builds'}")
    if not recovery:
        path = notes_path(version)
        if path.exists() or path.is_symlink():
            summary(notes(version))
        else:
            summary(f"Notes: auto-generated via GitHub (add `{path}` to override).")

        git_tags = run("git", "tag", "--list", "v*").splitlines()
        prev = latest_stable_tag([t for t in git_tags if t != f"v{version}"])
        changed = shortcut_changed(prev, sha)
        checksum = os.environ.get("SHORTCUT_SHA256", "").strip()
        if checksum:
            require(re.fullmatch("[0-9a-f]{64}", checksum),
                    "Supply the 64-character SHA-256 printed by scripts/stage-shortcut")
            summary(f"Shortcut: staged draft (`{checksum}`)")
        elif changed:
            message = (f"{SHORTCUT_SOURCE} changed since {prev or 'initial commit'}; "
                       "run scripts/stage-shortcut on a signed-in Mac and pass shortcut_sha256.")
            if live:
                require(False, message)
            summary(f"Shortcut: {message}")
        else:
            summary(f"Shortcut: carry forward verified `ixian.shortcut` from `{prev}`.")
    output(sha=sha, version=version, existing=existing)


def validate_shortcut(data, expected):
    require(hashlib.sha256(data).hexdigest() == expected, "Shortcut checksum mismatch")
    # Apple's signed archive is opaque. The trusted Mac attests to its contents.
    require(data.startswith(b"AEA1") and data[4:8] == bytes(4), "Expected signed AEA archive")
    end = 12 + int.from_bytes(data[8:12], "little")
    require(end < len(data) and plistlib.loads(data[12:end])["SigningCertificateChain"],
            "Missing Shortcut certificate chain")


def download_asset(asset_id):
    return subprocess.check_output(["gh", "api", f"repos/{REPO}/releases/assets/{asset_id}",
                                    "-H", "Accept: application/octet-stream"])


def carry_forward_shortcut(prev_tag):
    require(prev_tag, "No previous stable release to carry forward ixian.shortcut from")
    release = api(f"releases/tags/{prev_tag}")
    require(not release["draft"] and not release["prerelease"] and release["tag_name"] == prev_tag,
            f"Previous release {prev_tag} is not a published stable release")
    assets = [a for a in release.get("assets", []) if a["name"] == "ixian.shortcut"]
    require(len(assets) == 1, f"Expected ixian.shortcut on {prev_tag}")
    asset = assets[0]
    digest = asset.get("digest", "")
    require(asset["state"] == "uploaded" and digest.startswith("sha256:"),
            f"Unexpected ixian.shortcut metadata on {prev_tag}")
    checksum = digest.removeprefix("sha256:")
    data = download_asset(asset["id"])
    validate_shortcut(data, checksum)
    return data, checksum


def find_releases(tag):
    releases = api("releases?per_page=100", "--paginate", "--slurp")
    return [r for page in releases for r in page if r["tag_name"] == tag]


def draft(tag, sha, checksum):
    matches = find_releases(tag)
    require(len(matches) == 1, f"Expected one staged draft for {tag}")
    release = matches[0]
    require(release["draft"] and not release["prerelease"] and release["target_commitish"] == sha,
            "Wrong draft target or already published")
    asset, = release["assets"]
    require(asset["name"] == "ixian.shortcut" and asset["state"] == "uploaded"
            and asset["digest"] == f"sha256:{checksum}", "Unexpected draft asset")
    validate_shortcut(download_asset(asset["id"]), checksum)
    return release["id"]


def stage_carry_forward_draft(tag, sha, data, checksum):
    matches = find_releases(tag)
    if matches:
        require(len(matches) == 1, f"Expected at most one draft for {tag}")
        release = matches[0]
        require(release["draft"] and not release["prerelease"] and release["target_commitish"] == sha,
                "Wrong draft target or already published")
        assets = release.get("assets", [])
        if assets:
            return draft(tag, sha, checksum)
    else:
        api("releases", "-f", f"tag_name={tag}", "-f", f"name={tag}",
            "-f", f"target_commitish={sha}", "-F", "draft=true")
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp, "ixian.shortcut")
        path.write_bytes(data)
        subprocess.run(["gh", "release", "upload", tag, str(path), "--repo", REPO], check=True)
    return draft(tag, sha, checksum)


def aliases(version, tags):
    versions = {tag.removeprefix("v") for tag in tags if STABLE.fullmatch(tag.removeprefix("v"))}
    minor = version.rsplit(".", 1)[0]
    if any(number(v) > number(version) for v in versions):
        return []
    for alias in (minor, "latest"):
        if alias in tags:
            label = run("regctl", "image", "inspect", f"{IMAGE}:{alias}", "--platform", "linux/amd64",
                        "--format", '{{index .Config.Labels "org.opencontainers.image.version"}}')
            current = label.removeprefix("v")
            require(STABLE.fullmatch(current), f"Cannot determine current {alias} version")
            if number(current) > number(version):
                return []
    return [minor, "latest"]


def publish():
    sha, version = os.environ["SHA"], os.environ["VERSION"]
    tag = f"v{version}"
    digest = os.environ["DIGEST"]
    recovery = os.environ.get("RECOVER_TAG")
    require(version_at(sha) == version and re.fullmatch("sha256:[a-f0-9]{64}", digest),
            "Invalid release plan")
    if not os.environ["EXISTING"]:
        require(run("regctl", "image", "digest", "ocidir://candidate:verified") == digest,
                "Unexpected candidate digest")

    git_tags = run("git", "tag", "--list", "v*").splitlines()
    prev = latest_stable_tag([t for t in git_tags if t != tag])
    carried_from = ""
    if recovery:
        require(recovery == tag and recovery_commit(tag) == sha, "Recovery tag changed")
    else:
        require(sha == os.environ["GITHUB_SHA"], "Wrong release commit")
        body = resolve_notes(version, prev, sha)
        checksum = os.environ.get("SHORTCUT_SHA256", "").strip()
        if checksum:
            release_id = draft(tag, sha, checksum)
        else:
            require(not shortcut_changed(prev, sha),
                    f"{SHORTCUT_SOURCE} changed since {prev or 'initial commit'}; "
                    "run scripts/stage-shortcut on a signed-in Mac and pass shortcut_sha256.")
            shortcut_data, checksum = carry_forward_shortcut(prev)
            carried_from = prev
            release_id = stage_carry_forward_draft(tag, sha, shortcut_data, checksum)

    tags = run("regctl", "tag", "ls", IMAGE).splitlines()
    current = existing_image(version, tags)
    require(current == os.environ["EXISTING"] and (not current or current == digest),
            "Image changed since verification. Start a fresh run.")
    floating = aliases(version, tags + git_tags)
    if not recovery:
        require(floating, "New releases must be newer than previous versions")
        if tag in git_tags:
            require(run("git", "rev-parse", f"refs/tags/{tag}^{{commit}}") == sha,
                    "Refusing to move an existing tag")

    pinned = f"{IMAGE}@{digest}"
    for name in (version, tag):
        if name not in tags:
            source = pinned if current else f"ocidir://candidate@{digest}"
            run("regctl", "image", "copy", source, f"{IMAGE}:{name}")
            current = digest
        require(run("regctl", "image", "digest", f"{IMAGE}:{name}") == digest,
                f"Wrong image digest for {name}")
    summary(f"Verified `{pinned}` for {tag} at {sha}")

    if not recovery:
        require(draft(tag, sha, checksum) == release_id, "Draft changed")
        if tag not in git_tags:
            api("git/refs", "-f", f"ref=refs/tags/{tag}", "-f", f"sha={sha}")
        require(api(f"commits/{tag}")["sha"] == sha, "Git tag changed")
        shortcut_note = f" (unchanged from {carried_from})" if carried_from else ""
        body += f"\n\nImage: `{pinned}`\n\nixian.shortcut SHA-256: `{checksum}`{shortcut_note}"
        published = api(f"releases/{release_id}", "-X", "PATCH", "-F", "draft=false",
                        "-f", f"name={tag}", "-f", f"body={body}", "-f", "make_latest=true")
        require(not published["draft"] and published["tag_name"] == tag
                and published["assets"][0]["digest"] == f"sha256:{checksum}", "Check published release")

    for name in floating:
        run("regctl", "image", "copy", pinned, f"{IMAGE}:{name}")
        require(run("regctl", "image", "digest", f"{IMAGE}:{name}") == digest,
                f"Wrong image digest for {name}")
    summary(f"Updated {', '.join(floating)}" if floating else "Backfill left floating tags unchanged.")


if __name__ == "__main__":
    {"plan": plan, "publish": publish}[sys.argv[1]]()
