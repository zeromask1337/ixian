"""Plan and publish a stable release. Only the publish command writes remotely."""

import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import subprocess
import sys
import tomllib

REPO = "zeromask1337/ixian"
IMAGE = f"ghcr.io/{REPO}"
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


def notes(version):
    path = Path(f".github/releases/v{version}.md")
    require(path.is_file() and not path.is_symlink(), f"Missing {path}")
    body = path.read_text().strip()
    require(re.search(r"^- .*\w", body, re.M), f"Add release bullets in {path}")
    return body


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
        if live or Path(f".github/releases/v{version}.md").exists():
            summary(notes(version))
        else:
            summary(f"Add .github/releases/v{version}.md before publication.")
        if live:
            require(re.fullmatch("[0-9a-f]{64}", os.environ["SHORTCUT_SHA256"]),
                    "Supply the hash printed by scripts/stage-shortcut")
    output(sha=sha, version=version, existing=existing)


def validate_shortcut(data, expected):
    require(hashlib.sha256(data).hexdigest() == expected, "Shortcut checksum mismatch")
    # Apple's signed archive is opaque. The trusted Mac attests to its contents.
    require(data.startswith(b"AEA1") and data[4:8] == bytes(4), "Expected signed AEA archive")
    end = 12 + int.from_bytes(data[8:12], "little")
    require(end < len(data) and plistlib.loads(data[12:end])["SigningCertificateChain"],
            "Missing Shortcut certificate chain")


def draft(tag, sha, checksum):
    releases = api("releases?per_page=100", "--paginate", "--slurp")
    matches = [r for page in releases for r in page if r["tag_name"] == tag]
    require(len(matches) == 1, f"Expected one staged draft for {tag}")
    release = matches[0]
    require(release["draft"] and not release["prerelease"] and release["target_commitish"] == sha,
            "Wrong draft target or already published")
    asset, = release["assets"]
    require(asset["name"] == "ixian.shortcut" and asset["state"] == "uploaded"
            and asset["digest"] == f"sha256:{checksum}", "Unexpected draft asset")
    data = subprocess.check_output(["gh", "api", f"repos/{REPO}/releases/assets/{asset['id']}",
                                    "-H", "Accept: application/octet-stream"])
    validate_shortcut(data, checksum)
    return release["id"]


def number(version):
    return tuple(map(int, version.split(".")))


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
    if recovery:
        require(recovery == tag and recovery_commit(tag) == sha, "Recovery tag changed")
    else:
        require(sha == os.environ["GITHUB_SHA"], "Wrong release commit")
        body = notes(version)
        checksum = os.environ["SHORTCUT_SHA256"]
        release_id = draft(tag, sha, checksum)

    tags = run("regctl", "tag", "ls", IMAGE).splitlines()
    current = existing_image(version, tags)
    require(current == os.environ["EXISTING"] and (not current or current == digest),
            "Image changed since verification. Start a fresh run.")
    git_tags = run("git", "tag", "--list", "v*").splitlines()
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
        body += f"\n\nImage: `{pinned}`\n\nixian.shortcut SHA-256: `{checksum}`"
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
