"""Exercise the bundled plugins against the image's yt-dlp release."""

import importlib.util
import os
import ssl
import unittest
from types import SimpleNamespace
from unittest.mock import patch

from server import ROOT


def load_plugin(package, name, **settings):
    path = ROOT / "yt-dlp-plugins" / package / "yt_dlp_plugins" / "extractor" / f"{name}.py"
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    with patch.dict(os.environ, settings):
        spec.loader.exec_module(module)
    return module


class InstagramMedia(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.plugin = load_plugin("ixian_ig", "ixian_ig", IXIAN_IG_CDN_HOST="media.example")

    def test_nested_playlist_preserves_signed_paths(self):
        suffix = "/video%2Fclip.mp4?token=abc%2Bdef&ts=123#part"
        entry = {
            "url": "https://edge.fbcdn.net" + suffix,
            "formats": [{"url": "https://Edge.CDNInstagram.com" + suffix}],
        }
        playlist = {"entries": [None, {"entries": [entry]}]}
        self.assertIs(self.plugin._patch(playlist), playlist)
        self.assertEqual(entry["url"], "https://media.example" + suffix)
        self.assertEqual(entry["formats"][0]["url"], entry["url"])

    def test_disabled_and_unrelated_hosts_are_unchanged(self):
        for url in (None, "/local", "https://notfbcdn.net/x", "https://fbcdn.net.example/x"):
            self.assertEqual(self.plugin._rewrite(url), url)
        with patch.object(self.plugin, "CDN_HOST", ""):
            url = "https://edge.fbcdn.net/clip"
            self.assertEqual(self.plugin._rewrite(url), url)


class NetworkPlugin(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        # Keep the interpreter's networking handlers unchanged.
        cls.plugin = load_plugin("ixian_net", "ixian_sni", IXIAN_SNI="off")

    def test_host_boundaries_and_transport_selection(self):
        self.assertFalse(self.plugin._ENABLED)
        for host in ("Instagram.com.", "cdninstagram.com", "video.fbcdn.net"):
            self.assertTrue(self.plugin._is_meta(host))
        for host in (None, "notinstagram.com", "instagram.com.example"):
            self.assertFalse(self.plugin._is_meta(host))
        meta = SimpleNamespace(url="https://www.instagram.com/post")
        other = SimpleNamespace(url="https://example.net/post")
        for name in ("requests", "curl_cffi"):
            handler = SimpleNamespace(RH_NAME=name)
            self.assertLess(self.plugin._prefer_urllib(handler, meta), 0)
            self.assertEqual(self.plugin._prefer_urllib(handler, other), 0)
        self.assertEqual(self.plugin._prefer_urllib(SimpleNamespace(RH_NAME="urllib"), meta), 0)

    def test_certificate_names_and_wildcard_depth(self):
        cert = {
            "subjectAltName": (("DNS", "*.instagram.com"), ("DNS", "fbcdn.net")),
            "subject": ((("commonName", "other.example"),),),
        }
        for host in ("WWW.INSTAGRAM.COM.", "fbcdn.net"):
            self.plugin._match_hostname(cert, host)
        for host in ("instagram.com", "a.b.instagram.com", "other.example"):
            with self.subTest(host=host), self.assertRaises(ssl.SSLCertVerificationError):
                self.plugin._match_hostname(cert, host)
        with self.assertRaises(ssl.SSLCertVerificationError):
            self.plugin._match_hostname({}, "www.instagram.com")
