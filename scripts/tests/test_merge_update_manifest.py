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


STABLE = {**BASE, "version": "0.135.0", "tag": "v0.135.0",
          "exeUrl": "https://dl.windinput.com/WindInput-Setup-0.135.0.exe"}


def _beta(version="0.136.0-beta.2", **kw):
    b = {"version": version, "tag": "v" + version,
         "exeUrl": f"https://dl.windinput.com/WindInput-Setup-{version}.exe",
         "sha256": "c" * 64, "size": 48000000,
         "releaseNotesUrl": f"https://dl.windinput.com/WindInput-{version}-Release.md",
         "publishedAt": "2026-12-03T00:00:00Z"}
    b.update(kw)
    return b


def _ent(sha="d" * 64):
    return {"url": "https://dl.windinput.com/x", "sha256": sha, "size": 123}


class BetaTest(unittest.TestCase):
    def test_set_beta_adds_sub_object_and_top_level_untouched(self):
        out = m.set_beta(STABLE, _beta())
        self.assertEqual(out["beta"]["version"], "0.136.0-beta.2")
        for k, v in STABLE.items():
            self.assertEqual(out[k], v, k)
        self.assertEqual(set(out) - set(STABLE), {"beta"})

    def test_inputs_not_mutated(self):
        s, b = copy.deepcopy(STABLE), _beta()
        m.set_beta(s, b)
        self.assertEqual((s, b), (STABLE, _beta()))

    def test_beta_must_be_prerelease(self):
        with self.assertRaises(m.ManifestError):
            m.set_beta(STABLE, _beta("0.136.0"))

    def test_beta_must_exceed_stable(self):
        with self.assertRaises(m.ManifestError):
            m.set_beta({**STABLE, "version": "0.136.0"}, _beta("0.136.0-beta.3"))
        with self.assertRaises(m.ManifestError):
            m.set_beta(STABLE, _beta("0.135.0-beta.1"))

    def test_beta_overwrites_previous_beta(self):
        base = m.set_beta(STABLE, _beta("0.136.0-beta.2"))
        self.assertEqual(m.set_beta(base, _beta("0.136.0-beta.10"))["beta"]["version"], "0.136.0-beta.10")
        self.assertEqual(m.set_beta(base, _beta("0.136.0-beta.1"))["beta"]["version"], "0.136.0-beta.1")
        with self.assertRaises(m.ManifestError):
            m.set_beta(base, _beta("0.135.0-beta.1"))

    def test_semver_numeric_prerelease(self):
        self.assertGreater(m.semver_key("0.136.0-beta.10"), m.semver_key("0.136.0-beta.2"))
        self.assertGreater(m.semver_key("0.136.0"), m.semver_key("0.136.0-beta.9"))
        self.assertGreater(m.semver_key("0.136.0-beta.2"), m.semver_key("0.135.9"))
        self.assertEqual(m.semver_key("0.136.0+build5"), m.semver_key("0.136.0"))
        self.assertTrue(m.is_prerelease("0.136.0-beta.2"))
        self.assertFalse(m.is_prerelease("0.136.0"))

    def test_drop_keeps_beta_when_newer_hotfix(self):
        base = m.set_beta(STABLE, _beta())
        self.assertIn("beta", m.drop_beta_if_le(base, "0.135.1"))

    def test_drop_removes_beta_on_promotion(self):
        base = m.set_beta(STABLE, _beta())
        self.assertNotIn("beta", m.drop_beta_if_le(base, "0.136.0"))
        self.assertNotIn("beta", m.drop_beta_if_le(base, "0.136.1"))
        self.assertIn("beta", base)  # 不改入参

    def test_beta_packages_validated(self):
        bad = [
            _beta(sha256="xyz"),
            _beta(size=0),
            _beta(exeUrl="http://dl.windinput.com/x.exe"),
            _beta(exes={"arm64": {"url": "https://x/y"}}),
        ]
        no_pkg = _beta()
        for k in ("exeUrl", "sha256", "size"):
            del no_pkg[k]
        bad.append(no_pkg)
        for b in bad:
            with self.assertRaises(m.ManifestError, msg=str(b)):
                m.set_beta(STABLE, b)

    def test_beta_platform_keys(self):
        mac = {k: v for k, v in _beta().items() if k not in ("exeUrl", "sha256", "size")}
        mac["pkgUrl"] = "https://dl.windinput.com/WindInput-0.136.0-beta.2.pkg"
        mac.update(sha256="c" * 64, size=1000)
        self.assertEqual(m.set_beta(STABLE, mac)["beta"]["pkgUrl"], mac["pkgUrl"])
        linux = {k: v for k, v in _beta().items() if k not in ("exeUrl", "sha256", "size")}
        linux["debs"] = {"amd64": _ent()}
        linux["rpms"] = {"x86_64": _ent()}
        self.assertIn("rpms", m.set_beta(STABLE, linux)["beta"])
        with self.assertRaises(m.ManifestError):
            m.set_beta(STABLE, {**_beta(), "channel": "dev", "evil": 1})
        with self.assertRaises(m.ManifestError):
            m.set_beta(STABLE, {**linux, "debs": {"amd64": {"url": "https://x"}}})

    def test_clear_beta_and_idempotent(self):
        base = m.set_beta(STABLE, _beta())
        cleared = m.clear_beta(base)
        self.assertNotIn("beta", cleared)
        self.assertEqual(cleared, STABLE)
        self.assertEqual(m.clear_beta(cleared), cleared)

    def test_carry_keeps_beta_newer_than_new_stable(self):
        old = m.set_beta(STABLE, _beta("0.136.0-beta.2"))
        new = {**STABLE, "version": "0.135.1", "tag": "v0.135.1"}
        self.assertEqual(m.carry_beta(new, old)["beta"]["version"], "0.136.0-beta.2")
        self.assertNotIn("beta", new)

    def test_carry_drops_beta_on_promotion(self):
        old = m.set_beta(STABLE, _beta("0.136.0-beta.2"))
        new = {**STABLE, "version": "0.136.0", "tag": "v0.136.0"}
        self.assertEqual(m.carry_beta(new, old), new)

    def test_carry_noop_without_old_beta(self):
        self.assertEqual(m.carry_beta(STABLE, STABLE), STABLE)

    def test_carry_drops_invalid_old_beta(self):
        old = {**STABLE, "beta": _beta(sha256="bad")}
        self.assertEqual(m.carry_beta(STABLE, old), STABLE)

    def _cli(self, d, *args):
        return subprocess.run([sys.executable, str(SCRIPT), "--base", str(d / "b.json"), *args], **_RUN_KW)

    def test_cli_beta_fragment(self):
        d = Path(tempfile.mkdtemp())
        (d / "b.json").write_text(json.dumps(STABLE))
        (d / "f.json").write_text(json.dumps({**_beta(), "channel": "stable"}))
        r = self._cli(d, "--beta-fragment", str(d / "f.json"), "-o", str(d / "out.json"))
        self.assertEqual(r.returncode, 0, r.stderr)
        out = json.loads((d / "out.json").read_text())
        self.assertEqual(out["beta"]["version"], "0.136.0-beta.2")
        self.assertNotIn("channel", out["beta"])

    def test_cli_drop_clear_carry_and_error(self):
        d = Path(tempfile.mkdtemp())
        with_beta = m.set_beta(STABLE, _beta())
        (d / "b.json").write_text(json.dumps(with_beta))
        r = self._cli(d, "--drop-beta-le", "0.136.0")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertNotIn("beta", json.loads(r.stdout))
        r = self._cli(d, "--clear-beta")
        self.assertNotIn("beta", json.loads(r.stdout))
        (d / "new.json").write_text(json.dumps({**STABLE, "version": "0.135.1"}))
        r = subprocess.run([sys.executable, str(SCRIPT), "--base", str(d / "new.json"),
                            "--carry-beta-from", str(d / "b.json")], **_RUN_KW)
        self.assertEqual(json.loads(r.stdout)["beta"]["version"], "0.136.0-beta.2")
        (d / "f.json").write_text(json.dumps(_beta("0.136.0")))
        r = self._cli(d, "--beta-fragment", str(d / "f.json"), "-o", str(d / "o.json"))
        self.assertEqual(r.returncode, 1)
        self.assertIn("ERROR", r.stderr)
        self.assertFalse((d / "o.json").exists())


if __name__ == "__main__":
    unittest.main()
