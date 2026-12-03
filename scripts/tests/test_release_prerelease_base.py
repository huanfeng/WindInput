"""release.sh 的「预发布基号必须大于最新正式版」检查。

release.sh 末尾无 main 守卫，source 会进菜单，所以按名字抽出函数体再在 bash 里跑。
"""
import re
import subprocess
import sys
import unittest
from pathlib import Path

RELEASE_SH = Path(__file__).resolve().parents[1] / "release.sh"
FUNCS = ("valid_version", "semver_sort", "check_prerelease_base")


def extract(src: str, name: str) -> str:
    m = re.search(rf"^{name}\(\) \{{.*?^\}}|^{name}\(\) \{{[^\n]*\}}$", src, re.S | re.M)
    assert m, name
    return m.group(0)


def check(version: str, stable: str):
    src = RELEASE_SH.read_text(encoding="utf-8")
    body = "\n".join(extract(src, f) for f in FUNCS)
    script = f'err() {{ printf "%s\\n" "$*" >&2; }}\n{body}\ncheck_prerelease_base "$1" "$2"'
    return subprocess.run(["bash", "-c", script, "bash", version, stable], capture_output=True, text=True)


@unittest.skipIf(sys.platform == "win32", "release.sh 只在 Linux 侧发版用，Windows runner 的 bash 环境不同")
class PrereleaseBaseTest(unittest.TestCase):
    def test_higher_base_passes(self):
        self.assertEqual(check("0.136.0-beta.1", "0.135.0").returncode, 0)

    def test_same_base_rejected(self):
        r = check("0.135.0-beta.1", "0.135.0")
        self.assertEqual(r.returncode, 1)
        self.assertIn("必须大于最新正式版", r.stderr)

    def test_lower_base_rejected(self):
        self.assertEqual(check("0.134.0-beta.2", "0.135.0").returncode, 1)

    def test_numeric_not_string_compare(self):
        self.assertEqual(check("0.100.0-beta.1", "0.99.0").returncode, 0)
        self.assertEqual(check("0.99.0-beta.1", "0.100.0").returncode, 1)

    def test_stable_and_promotion_unaffected(self):
        self.assertEqual(check("0.135.0", "0.135.0").returncode, 0)
        self.assertEqual(check("0.136.0", "0.135.0").returncode, 0)

    def test_no_stable_tag_unrestricted(self):
        self.assertEqual(check("0.1.0-beta.1", "").returncode, 0)


if __name__ == "__main__":
    unittest.main()
