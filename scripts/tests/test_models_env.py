"""随包模型的钉死值（scripts/lib/models.env，安卓构建读取）格式正确，且桌面打包不带模型。不联网。
运行：python3 -m unittest discover -s scripts/tests -p 'test_*.py'
"""
import re
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent.parent
ENV = REPO / "scripts" / "lib" / "models.env"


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
        """纯 KEY=VALUE：安卓的 Gradle 按行解析，带引号或空格会读坏。"""
        for line in ENV.read_text(encoding="utf-8").splitlines():
            if line.strip() and not line.lstrip().startswith("#"):
                self.assertRegex(line, r"^[A-Z0-9_]+=\S+$", f"models.env 行格式不对：{line!r}")

    def test_assoc_nn_pinned(self):
        self.assertRegex(self.env["ASSOC_NN_URL"], r"^https://github\.com/huanfeng/WindInputModels/releases/download/[^/]+/assoc_nn\.bin$")
        self.assertRegex(self.env["ASSOC_NN_SHA256"], r"^[0-9a-f]{64}$")
        self.assertGreater(int(self.env["ASSOC_NN_SIZE"]), 30_000_000, "大小不像完整的模型文件")

    def test_desktop_does_not_bundle(self):
        """桌面各端的数据组装都不带模型：只有一端带上时，各平台安装包的内容就不一致了。"""
        for rel in ("scripts/dev.sh", "scripts/mac/dev.sh", "scripts/dev.ps1", "wind_linux/nix/data.nix"):
            text = (REPO / rel).read_text(encoding="utf-8")
            self.assertNotIn("assoc_nn.bin", text, rel)


if __name__ == "__main__":
    unittest.main()
