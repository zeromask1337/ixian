"""Smoke test a native OCI image, then assemble only the tested descriptors."""

import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import time

from release import IMAGE, output, require, run, summary

ARCHES = ("amd64", "arm64")


def manifest(ref):
    return json.loads(run("regctl", "manifest", "get", ref, "--format", "raw-body"))


def descriptors(index, arches):
    entries = index["manifests"]
    require(len(entries) == 2 * len(arches), "Unexpected manifest count")
    result = {}
    for arch in arches:
        image, = [e for e in entries if e["platform"]["os"] == "linux"
                  and e["platform"]["architecture"] == arch]
        attestation, = [e for e in entries
                        if e.get("annotations", {}).get("vnd.docker.reference.digest") == image["digest"]
                        and e["annotations"]["vnd.docker.reference.type"] == "attestation-manifest"]
        result[arch] = [image, attestation]
    return result


def smoke(arch, image_id, version, sha):
    info, = json.loads(run("docker", "image", "inspect", "ixian:smoke"))
    labels = info["Config"]["Labels"]
    require(info["Id"] in image_id and info["Architecture"] == arch and info["Os"] == "linux"
            and labels["org.opencontainers.image.revision"] == sha
            and labels["org.opencontainers.image.version"] == f"v{version}", "Wrong image identity")
    container = run("docker", "run", "-d", "--pull=never", "-p", "127.0.0.1::3000", info["Id"])
    try:
        address = run("docker", "port", container, "3000/tcp")
        for _ in range(30):
            response = subprocess.run(["curl", "-fsS", "--max-time", "2",
                                       f"http://{address}/healthz"], capture_output=True)
            if response.returncode == 0:
                health = json.loads(response.stdout)
                require(health["status"] == "ok" and health["version"] == version
                        and health["ytdlp_version"], "Unexpected health response")
                return
            time.sleep(1)
        subprocess.run(["docker", "logs", container])
        raise SystemExit("Image did not become healthy")
    finally:
        run("docker", "rm", "-f", container)


def verify(arch):
    require({"x86_64": "amd64", "aarch64": "arm64", "arm64": "arm64"}[os.uname().machine] == arch,
            "Expected native runner")
    existing = os.environ["EXISTING"]
    repo = IMAGE if existing else "ocidir://native"
    digest = existing or run("regctl", "image", "digest", f"{repo}:latest")
    index = manifest(f"{repo}@{digest}")
    image, attestation = descriptors(index, ARCHES if existing else [arch])[arch]
    layers = manifest(f"{repo}@{attestation['digest']}")["layers"]
    predicates = [layer["annotations"]["in-toto.io/predicate-type"] for layer in layers]
    require("https://spdx.dev/Document" in predicates and
            any(p.startswith("https://slsa.dev/provenance/") for p in predicates),
            "Missing SBOM or provenance")
    ref = f"{repo}@{image['digest']}"
    config = manifest(ref)["config"]["digest"]
    run("regctl", "image", "export", ref, "smoke.tar", "--name", "ixian:smoke")
    run("docker", "load", "-i", "smoke.tar")
    # Docker's containerd store reports the manifest ID, classic reports the config ID.
    smoke(arch, (image["digest"], config), os.environ["VERSION"], os.environ["SHA"])
    Path("native").mkdir(exist_ok=True)
    Path("native/verified.json").write_text(json.dumps([image, attestation]))
    summary(f"Verified linux/{arch} `{ref}`")


def assemble():
    existing = os.environ["EXISTING"]
    tested = {arch: json.loads(Path(arch, "verified.json").read_text()) for arch in ARCHES}
    if existing:
        require(descriptors(manifest(f"{IMAGE}@{existing}"), ARCHES) == tested,
                "Published index differs from tested descriptors")
        digest = existing
    else:
        entries = [item for arch in ARCHES for item in tested[arch]]
        index = {"schemaVersion": 2, "mediaType": "application/vnd.oci.image.index.v1+json",
                 "manifests": entries}
        require(descriptors(index, ARCHES) == tested, "Wrong native image pair")
        blobs = Path("candidate/blobs/sha256")
        blobs.mkdir(parents=True)
        for arch in ARCHES:
            for blob in Path(arch, "blobs/sha256").iterdir():
                with blob.open("rb") as f:
                    require(hashlib.file_digest(f, "sha256").hexdigest() == blob.name, "Corrupt OCI blob")
                if not (blobs / blob.name).exists():
                    os.link(blob, blobs / blob.name)
        Path("candidate/oci-layout").write_text('{"imageLayoutVersion":"1.0.0"}')
        Path("candidate/index.json").write_text('{"schemaVersion":2,"manifests":[]}')
        subprocess.run(["regctl", "manifest", "put", "ocidir://candidate:verified"],
                       input=json.dumps(index), text=True, check=True)
        digest = run("regctl", "image", "digest", "ocidir://candidate:verified")
        require(manifest(f"ocidir://candidate@{digest}") == index, "Unexpected combined index")
    summary(f"Verified multi-arch index `{digest}`")
    output(digest=digest)


if __name__ == "__main__":
    {"verify": verify, "assemble": assemble}[sys.argv[1]](*sys.argv[2:])
