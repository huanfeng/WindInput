"""包管理器清单源稿的结构自检（Scoop：x64 + arm64 两个架构与 autoupdate 模板成对）。"""
import json
import re
import unittest
from pathlib import Path

SCOOP = Path(__file__).resolve().parents[1] / "pkg-managers" / "scoop" / "windinput-np.json"


class ScoopManifestTest(unittest.TestCase):
    def setUp(self):
        self.m = json.loads(SCOOP.read_text(encoding="utf-8"))

    def test_architectures_paired_with_autoupdate(self):
        self.assertEqual(set(self.m["architecture"]), {"64bit", "arm64"})
        self.assertEqual(set(self.m["autoupdate"]["architecture"]), set(self.m["architecture"]))

    def test_arm64_url_naming(self):
        ver = self.m["version"]
        self.assertEqual(self.m["architecture"]["64bit"]["url"], f"https://dl.windinput.com/WindInput-Setup-{ver}.exe")
        self.assertEqual(self.m["architecture"]["arm64"]["url"], f"https://dl.windinput.com/WindInput-Setup-{ver}-arm64.exe")
        au = self.m["autoupdate"]["architecture"]
        self.assertEqual(au["arm64"]["url"], "https://dl.windinput.com/WindInput-Setup-$version-arm64.exe")
        self.assertNotIn("arm64", au["64bit"]["url"])

    def test_hash_template_covers_both_via_sidecar(self):
        self.assertEqual(self.m["autoupdate"]["hash"]["url"], "$url.sha256")

    def test_64bit_hash_is_real(self):
        self.assertTrue(re.fullmatch(r"[0-9a-f]{64}", self.m["architecture"]["64bit"]["hash"]))
        self.assertNotEqual(self.m["architecture"]["64bit"]["hash"], "0" * 64)


if __name__ == "__main__":
    unittest.main()
