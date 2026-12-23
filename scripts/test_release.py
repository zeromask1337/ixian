"""Offline release tests. Never call a registry, GitHub or the signing tool."""

import hashlib
import json
import os
from pathlib import Path
import plistlib
import tempfile
import unittest
from unittest.mock import patch

import images
import release

SHA = "a" * 40
DIGEST = "sha256:" + "b" * 64
CHECKSUM = "c" * 64


def signed_shortcut_bytes():
    header = plistlib.dumps({"SigningCertificateChain": [b"cert"]})
    return b"AEA1" + bytes(4) + len(header).to_bytes(4, "little") + header + b"payload"


class Safeguards(unittest.TestCase):
    def test_only_stable_versions(self):
        for version in ["1.0", "v1.0.0", "1.0.0-beta", "01.2.3", "1.0.0+build"]:
            with self.subTest(version=version), self.assertRaises(SystemExit):
                with patch("release.run", return_value=f'[package]\nversion="{version}"'):
                    release.version_at(SHA)

    def test_notes_validation_and_fallback(self):
        with patch.object(Path, "is_file", return_value=False), self.assertRaises(SystemExit):
            release.notes("1.2.0")
        with patch.object(Path, "is_file", return_value=True), patch.object(
            Path, "read_text", return_value="# Heading\n- "
        ), self.assertRaises(SystemExit):
            release.notes("1.2.0")
        with patch.object(Path, "exists", return_value=False), patch.object(
            Path, "is_symlink", return_value=False
        ), patch("release.api", return_value={"body": "## What's Changed\n* Fix"}) as api:
            self.assertEqual(release.resolve_notes("1.2.0", "v1.1.1", SHA), "## What's Changed\n* Fix")
            self.assertIn("previous_tag_name=v1.1.1", api.call_args.args)

    def test_wrong_shortcut_or_unsigned_plist(self):
        data = b"bplist00"
        for checksum in [CHECKSUM, hashlib.sha256(data).hexdigest()]:
            with self.assertRaises(SystemExit):
                release.validate_shortcut(data, checksum)

    def test_valid_signed_shortcut(self):
        data = signed_shortcut_bytes()
        release.validate_shortcut(data, hashlib.sha256(data).hexdigest())

    def test_wrong_draft(self):
        for draft, sha in [(False, SHA), (True, "wrong")]:
            record = dict(tag_name="v1.2.0", draft=draft, prerelease=False, target_commitish=sha)
            with patch("release.api", return_value=[[record]]), self.assertRaises(SystemExit):
                release.draft("v1.2.0", SHA, CHECKSUM)

    def test_missing_native_result_cannot_assemble(self):
        with tempfile.TemporaryDirectory() as tmp, patch.dict(os.environ, EXISTING=""):
            previous = os.getcwd()
            try:
                os.chdir(tmp)
                Path("amd64").mkdir()
                Path("amd64/verified.json").write_text("[]")
                with self.assertRaises(FileNotFoundError), patch("images.run") as run:
                    images.assemble()
                run.assert_not_called()
                self.assertFalse(Path("candidate").exists())
            finally:
                os.chdir(previous)

    def test_wrong_native_identity(self):
        info = dict(Id="other", Architecture="amd64", Os="linux", Config={"Labels": {}})
        with patch("images.run", return_value=json.dumps([info])) as run, self.assertRaises(SystemExit):
            images.smoke("amd64", [DIGEST], "1.2.0", SHA)
        self.assertEqual(run.call_count, 1)

    def test_mismatched_attestation(self):
        image = dict(platform=dict(os="linux", architecture="arm64"), digest=DIGEST)
        att = dict(platform=dict(os="unknown", architecture="unknown"),
                   annotations={"vnd.docker.reference.digest": "wrong"})
        with self.assertRaises(ValueError):
            images.descriptors({"manifests": [image, att]}, ["arm64"])

    def test_concurrent_higher_alias(self):
        with patch("release.run", return_value="v1.10.0"):
            self.assertEqual(release.aliases("1.9.9", ["latest"]), [])
        self.assertEqual(release.aliases("1.10.0", ["v1.9.9"]), ["1.10", "latest"])

    def test_conflicting_versions(self):
        with patch("release.run", side_effect=[DIGEST, "other"]), self.assertRaises(SystemExit):
            release.existing_image("1.2.0", ["v1.2.0", "1.2.0"])

    def test_latest_stable_tag(self):
        self.assertEqual(release.latest_stable_tag(["v1.2.0", "v1.10.0", "v1.9.9", "notes"]), "v1.10.0")
        self.assertEqual(release.latest_stable_tag([]), "")


class Publication(unittest.TestCase):
    def setUp(self):
        self.tags = {}
        self.writes = []
        self.git_tags = ["v1.1.1"]
        self.shortcut_diff = ""
        self.enterContext(patch.dict(os.environ, VERSION="1.2.0", SHA=SHA, GITHUB_SHA=SHA,
                                     DIGEST=DIGEST, EXISTING="", RECOVER_TAG="", SHORTCUT_SHA256=CHECKSUM))
        self.enterContext(patch("release.version_at", return_value="1.2.0"))
        self.enterContext(patch("release.recovery_commit", return_value=SHA))
        self.enterContext(patch("release.resolve_notes", return_value="- Notes"))
        self.enterContext(patch("release.summary"))
        self.enterContext(patch("release.draft", return_value=42))
        self.enterContext(patch("release.run", side_effect=self.command))
        self.api = self.enterContext(patch("release.api"))

    def command(self, *args):
        if args[:2] == ("git", "tag"):
            return "\n".join(self.git_tags)
        if args[:2] == ("git", "diff"):
            return self.shortcut_diff
        if args[1:3] == ("tag", "ls"):
            return "\n".join(self.tags)
        tag = args[-1].split(":")[-1]
        if args[1:3] == ("image", "digest"):
            return DIGEST if tag == "verified" else self.tags[tag]
        if args[1:3] == ("image", "copy"):
            self.tags[tag] = DIGEST
            self.writes.append(tag)
            return ""
        self.fail(args)

    def test_backfill_only_repairs_missing_version(self):
        os.environ.update(RECOVER_TAG="v1.2.0", EXISTING=DIGEST)
        self.tags.update({"1.2.0": DIGEST, "1.2.1": "new", "latest": "new", "1.2": "new"})
        release.publish()
        self.assertEqual(self.writes, ["v1.2.0"])
        self.api.assert_not_called()

    def test_new_version_appeared_during_build(self):
        self.tags["1.2.0"] = "other"
        with self.assertRaises(SystemExit):
            release.publish()
        self.assertFalse(self.writes)
        self.api.assert_not_called()

    def test_failed_release_leaves_aliases_alone(self):
        self.api.side_effect = RuntimeError("tag failed")
        with self.assertRaises(RuntimeError):
            release.publish()
        self.assertEqual(self.writes, ["1.2.0", "v1.2.0"])

    def test_publish_pins_commit_and_only_then_promotes(self):
        self.api.side_effect = [{}, {"sha": SHA}, {"draft": False, "tag_name": "v1.2.0",
                                                   "assets": [{"digest": f"sha256:{CHECKSUM}"}]}]
        release.publish()
        self.assertIn(f"sha={SHA}", self.api.call_args_list[0].args)
        self.assertIn(DIGEST, str(self.api.call_args_list[-1]))
        self.assertEqual(self.writes, ["1.2.0", "v1.2.0", "1.2", "latest"])

    def test_carry_forward_shortcut_when_unchanged(self):
        data = signed_shortcut_bytes()
        carried = hashlib.sha256(data).hexdigest()
        os.environ["SHORTCUT_SHA256"] = ""
        with patch("release.carry_forward_shortcut", return_value=(data, carried)) as cf, \
             patch("release.stage_carry_forward_draft", return_value=42) as stage:
            self.api.side_effect = [{}, {"sha": SHA}, {"draft": False, "tag_name": "v1.2.0",
                                                       "assets": [{"digest": f"sha256:{carried}"}]}]
            release.publish()
        cf.assert_called_once_with("v1.1.1")
        stage.assert_called_once_with("v1.2.0", SHA, data, carried)
        self.assertIn("unchanged from v1.1.1", str(self.api.call_args_list[-1]))
        self.assertEqual(self.writes, ["1.2.0", "v1.2.0", "1.2", "latest"])

    def test_changed_shortcut_requires_mac_handoff(self):
        os.environ["SHORTCUT_SHA256"] = ""
        self.shortcut_diff = "src/bin/build-shortcut.rs"
        with self.assertRaisesRegex(SystemExit, "stage-shortcut"):
            release.publish()
        self.assertFalse(self.writes)

    def test_carry_forward_shortcut_validates_asset(self):
        data = signed_shortcut_bytes()
        digest = hashlib.sha256(data).hexdigest()
        rel = {
            "draft": False,
            "prerelease": False,
            "tag_name": "v1.1.1",
            "assets": [{"id": 9, "name": "ixian.shortcut", "state": "uploaded", "digest": f"sha256:{digest}"}],
        }
        with patch("release.api", return_value=rel), patch("release.download_asset", return_value=data):
            got_data, got_sum = release.carry_forward_shortcut("v1.1.1")
        self.assertEqual((got_data, got_sum), (data, digest))


if __name__ == "__main__":
    unittest.main()
