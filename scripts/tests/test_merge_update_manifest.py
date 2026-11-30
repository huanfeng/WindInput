"""merge_update_manifest.py 单测（fixture 驱动）。
运行：python3 -m unittest discover -s scripts/tests -p 'test_*.py'
"""
import copy
import hashlib
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

# Windows 管道默认 cp1252，中文错误信息会被 backslashreplace 成 \uXXXX；子进程与解码都钉 utf-8。
_RUN_KW = dict(capture_output=True, text=True, encoding="utf-8",
               env={**os.environ, "PYTHONIOENCODING": "utf-8"})

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
import merge_update_manifest as m  # noqa: E402

SCRIPT = HERE.parent / "merge_update_manifest.py"
SHA_X64 = "a" * 64
SHA_ARM = "b" * 64

BASE = {
    "version": "0.134.0",
    "tag": "v0.134.0",
    "channel": "stable",
    "exeUrl": "https://dl.windinput.com/WindInput-Setup-0.134.0.exe",
    "sha256": SHA_X64,
    "size": 48234496,
    "releaseNotesUrl": "https://dl.windinput.com/WindInput-0.134.0-Release.md",
    "publishedAt": "2026-12-01T00:00:00Z",
}
FRAG = {
    "version": "0.134.0",
    "channel": "stable",
    "exes": {"arm64": {"url": "https://dl.windinput.com/WindInput-Setup-0.134.0-arm64.exe", "sha256": SHA_ARM, "size": 47000000}},
}


class MergeTest(unittest.TestCase):
    def test_top_level_untouched_and_exes_added(self):
        out = m.merge(BASE, FRAG)
        for k, v in BASE.items():
            self.assertEqual(out[k], v, k)
        self.assertEqual(out["exes"]["arm64"], FRAG["exes"]["arm64"])
        self.assertEqual(list(out)[:7], ["version", "tag", "channel", "exeUrl", "sha256", "size", "exes"])

    def test_inputs_not_mutated(self):
        b, f = copy.deepcopy(BASE), copy.deepcopy(FRAG)
        m.merge(b, f)
        self.assertEqual((b, f), (BASE, FRAG))

    def test_idempotent(self):
        once = m.merge(BASE, FRAG)
        self.assertEqual(m.merge(once, FRAG), once)

    def test_other_archs_preserved(self):
        base = m.merge(BASE, FRAG)
        frag2 = {"version": "0.134.0", "channel": "stable",
                 "exes": {"arm64": {**FRAG["exes"]["arm64"], "sha256": "c" * 64}}}
        out = m.merge(base, frag2)
        self.assertEqual(out["exes"]["arm64"]["sha256"], "c" * 64)
        self.assertEqual(out["sha256"], SHA_X64)

    def test_fragment_cannot_override_top_level(self):
        bad = {**FRAG, "exeUrl": "https://evil/x.exe"}
        with self.assertRaises(m.ManifestError):
            m.merge(BASE, bad)
        bad = {**FRAG, "sha256": SHA_ARM}
        with self.assertRaises(m.ManifestError):
            m.merge(BASE, bad)

    def test_version_channel_mismatch(self):
        with self.assertRaises(m.ManifestError):
            m.merge(BASE, {**FRAG, "version": "0.133.0"})
        with self.assertRaises(m.ManifestError):
            m.merge(BASE, {**FRAG, "channel": "dev"})

    def test_base_without_x64_rejected(self):
        b = {k: v for k, v in BASE.items() if k != "exeUrl"}
        with self.assertRaises(m.ManifestError):
            m.merge(b, FRAG)

    def test_bad_entries(self):
        for patch in ({"sha256": "XYZ"}, {"size": 0}, {"size": "9"}, {"url": "http://x/y.exe"}):
            frag = copy.deepcopy(FRAG)
            frag["exes"]["arm64"].update(patch)
            with self.assertRaises(m.ManifestError, msg=str(patch)):
                m.merge(BASE, frag)
        frag = copy.deepcopy(FRAG)
        frag["exes"]["arm64"]["extra"] = 1
        with self.assertRaises(m.ManifestError):
            m.merge(BASE, frag)

    def test_dev_channel_without_channel_field_in_base(self):
        base = {k: v for k, v in BASE.items() if k != "channel"}
        out = m.merge(base, FRAG)
        self.assertNotIn("channel", out)

    def _exe(self, content=b"installer-bytes", sidecar=None):
        d = Path(tempfile.mkdtemp())
        exe = d / "WindInput-Setup-0.134.0-arm64.exe"
        exe.write_bytes(content)
        sha = sidecar or hashlib.sha256(content).hexdigest()
        (d / (exe.name + ".sha256")).write_text(f"{sha}  {exe.name}\n")
        return d, exe

    def test_fragment_from_exe(self):
        _, exe = self._exe()
        f = m.fragment_from_exe("0.134.0", "stable", exe, "https://dl.windinput.com/x-arm64.exe")
        self.assertEqual(f["exes"]["arm64"]["size"], len(b"installer-bytes"))
        self.assertEqual(f["exes"]["arm64"]["sha256"], hashlib.sha256(b"installer-bytes").hexdigest())

    def test_sidecar_mismatch_fails(self):
        _, exe = self._exe(sidecar="d" * 64)
        with self.assertRaises(m.ManifestError):
            m.fragment_from_exe("0.134.0", "stable", exe, "https://x/y.exe")

    def test_cli_roundtrip_and_failure_exit_code(self):
        d, exe = self._exe()
        (d / "latest.json").write_text(json.dumps(BASE))
        r = subprocess.run([sys.executable, str(SCRIPT), "--base", str(d / "latest.json"), "--arm64-exe", str(exe),
                            "--arm64-url", "https://dl.windinput.com/a-arm64.exe", "-o", str(d / "out.json")],
                           **_RUN_KW)
        self.assertEqual(r.returncode, 0, r.stderr)
        out = json.loads((d / "out.json").read_text())
        self.assertEqual(out["exeUrl"], BASE["exeUrl"])
        self.assertIn("arm64", out["exes"])
        (d / "frag.json").write_text(json.dumps({**FRAG, "version": "9.9.9"}))
        r = subprocess.run([sys.executable, str(SCRIPT), "--base", str(d / "latest.json"), "--fragment", str(d / "frag.json")],
                           **_RUN_KW)
        self.assertEqual(r.returncode, 1)
        self.assertIn("版本不一致", r.stderr)


if __name__ == "__main__":
    unittest.main()
