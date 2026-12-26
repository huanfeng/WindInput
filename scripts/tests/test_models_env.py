"""随包模型的钉死值（scripts/lib/models.env）与各处引用一致，不联网。
运行：python3 -m unittest discover -s scripts/tests -p 'test_*.py'
"""
import re
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent.parent
ENV = REPO / "scripts" / "lib" / "models.env"
DATA_NIX = REPO / "wind_linux" / "nix" / "data.nix"


def read_env():
    out = {}
    for line in ENV.read_text(encoding="utf-8").splitlines():
        m = re.fullmatch(r"\s*([A-Z0-9_]+)=(\S+)\s*", line)
        if m:
            out[m.group(1)] = m.group(2)
    return out


class ModelsEnvTest(unittest.TestCase):
    def setUp(self):
        self.env = read_env()

    def test_format(self):
        """纯 KEY=VALUE：dev.ps1 / Gradle 按行解析，带引号或空格会被它们读坏。"""
        for line in ENV.read_text(encoding="utf-8").splitlines():
            if line.strip() and not line.lstrip().startswith("#"):
                self.assertRegex(line, r"^[A-Z0-9_]+=\S+$", f"models.env 行格式不对：{line!r}")

    def test_assoc_nn_pinned(self):
        self.assertRegex(self.env["ASSOC_NN_URL"], r"^https://github\.com/huanfeng/WindInputModels/releases/download/[^/]+/assoc_nn\.bin$")
        self.assertRegex(self.env["ASSOC_NN_SHA256"], r"^[0-9a-f]{64}$")
        self.assertGreater(int(self.env["ASSOC_NN_SIZE"]), 30_000_000, "低于各脚本发版校验的下限")

    def test_data_nix_matches(self):
        """data.nix 的 fetchurl 抄的是同一对值（Nix 求值期读不了 env 文件）。"""
        nix = DATA_NIX.read_text(encoding="utf-8")
        m = re.search(r'assocNn = fetchurl \{\s*url = "([^"]+)";\s*sha256 = "([^"]+)";', nix)
        self.assertIsNotNone(m, "data.nix 里找不到 assocNn 的 fetchurl")
        self.assertEqual(m.group(1), self.env["ASSOC_NN_URL"])
        self.assertEqual(m.group(2), self.env["ASSOC_NN_SHA256"])

    def test_scripts_use_env(self):
        """三套构建脚本都从 models.env 取值，不各自写死地址。"""
        for rel in ("scripts/dev.sh", "scripts/mac/dev.sh", "scripts/dev.ps1"):
            text = (REPO / rel).read_text(encoding="utf-8")
            self.assertIn("ASSOC_NN_URL", text, rel)
            self.assertNotIn("WindInputModels/releases/download", text, f"{rel} 写死了下载地址")


if __name__ == "__main__":
    unittest.main()
