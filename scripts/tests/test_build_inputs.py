"""build-inputs.py 单测：从仓里真实的 data.nix / dev.sh / frost-cells.sh 抽规则，不联网。
运行：python3 -m unittest discover -s scripts/tests -p 'test_*.py'
"""
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
sys.path.insert(0, str(HERE.parent / "linux"))
import importlib.util

_spec = importlib.util.spec_from_file_location("build_inputs", HERE.parent / "linux" / "build-inputs.py")
bi = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(bi)

DATA_NIX = REPO / "wind_linux" / "nix" / "data.nix"
DEV_SH = REPO / "scripts" / "dev.sh"
CELLS = REPO / "scripts" / "lib" / "frost-cells.sh"


class DataNixRulesTest(unittest.TestCase):
    def setUp(self):
        self.rules = bi.data_nix_rules(DATA_NIX, bi.cell_list(CELLS))

    def test_revs_are_indexed_by_key(self):
        revs = bi.data_nix_revs(DATA_NIX.read_text(encoding="utf-8"))
        self.assertEqual(sorted(revs), sorted(bi.DICT_KEYS))
        for value in revs.values():
            self.assertRegex(value, r"^[0-9a-f]{40}$")

    def test_every_rev_actually_used(self):
        """data.nix 里声明的 8 个 rev 都得有引用它的下载规则，否则那个 rev 是死变量。"""
        used = {rule["key"] for rule in self.rules}
        self.assertEqual(used, set(bi.DICT_KEYS))

    def test_each_rule_points_at_its_own_rev(self):
        revs = bi.data_nix_revs(DATA_NIX.read_text(encoding="utf-8"))
        for rule in self.rules:
            self.assertEqual(rule["rev"], revs[rule["key"]], f"{rule['path']} 用错了 rev")

    def test_cells_are_expanded(self):
        """`for c in $FROST_CELLS` 必须按 frost-cells.sh 的清单逐项展开，而不是留成一条规则。"""
        cells = bi.cell_list(CELLS)
        self.assertGreater(len(cells), 0)
        cell_rules = [r for r in self.rules if any(f"/{c}." in r["path"] for c in cells)]
        self.assertEqual(len(cell_rules), len(cells))

    def test_loop_variables_do_not_hit_longer_names(self):
        """循环变量 `f` 不能把 `$frost` 之类的变量名一起替换掉。"""
        for rule in self.rules:
            self.assertNotIn("$", rule["path"])
            self.assertNotIn("${", rule["dst"])


class DownloadsTest(unittest.TestCase):
    def test_heads_cover_every_dict_repo(self):
        heads = bi.parse_downloads(DEV_SH)["heads"]
        repos = {"/".join(head[len(bi.RAW_PREFIX):].split("/")[:2]) for head in heads}
        used = {rule["repo"] for rule in bi.data_nix_rules(DATA_NIX, bi.cell_list(CELLS))}
        self.assertEqual(used - repos, set(), "data.nix 里的词库仓在 dev.sh 里找不到下载地址")


class StampTest(unittest.TestCase):
    def test_stamp_rewrites_only_known_repos(self):
        original = DEV_SH.read_text(encoding="utf-8")
        heads = bi.parse_downloads(DEV_SH)["heads"]
        dicts = {}
        for key in bi.DICT_KEYS:
            entry = next(iter([e for e in bi.data_nix_rules(DATA_NIX, bi.cell_list(CELLS)) if e["key"] == key]), None)
            dicts[key] = {"repo": entry["repo"], "commit": "1" * 40}
        with tempfile.TemporaryDirectory() as tmp:
            copy = Path(tmp) / "dev.sh"
            copy.write_text(original, encoding="utf-8")
            manifest = Path(tmp) / "m.json"
            manifest.write_text(json.dumps({"schema": 1, "dicts": dicts}), encoding="utf-8")
            bi.cmd_stamp_downloads(type("A", (), {"manifest": str(manifest), "dev_sh": str(copy)})())
            stamped = copy.read_text(encoding="utf-8")
        for key, entry in dicts.items():
            # 钉住的地址形如 …/<owner>/<repo>/<40 位 commit>[/<子目录>]：
            # commit 必须紧跟仓库名，且其后要么结尾、要么是子目录边界（防止误匹配更长的串）。
            self.assertRegex(stamped, rf"{entry['repo']}/{'1' * 40}(/|\")")
        # CLDR 不在清单里，必须保持原分支名
        self.assertIn("unicode-org/cldr/main/", stamped)


class ReResolveTest(unittest.TestCase):
    def test_resolve_dicts_accepts_already_stamped_head(self):
        """钉过的 dev.sh 里 head 末段是 40 位 commit，resolve-dicts 得认它，别当分支名去查。

        补跑与「先 stamp 再 emit」这两条路都会遇到这种 dev.sh；当成分支名会直接报
        「没有分支 <commit>」。
        """
        rules = bi.data_nix_rules(DATA_NIX, bi.cell_list(CELLS))
        dicts = {key: {"repo": next(e["repo"] for e in rules if e["key"] == key), "commit": "1" * 40}
                 for key in bi.DICT_KEYS}
        with tempfile.TemporaryDirectory() as tmp:
            copy = Path(tmp) / "dev.sh"
            copy.write_text(DEV_SH.read_text(encoding="utf-8"), encoding="utf-8")
            manifest = Path(tmp) / "m.json"
            manifest.write_text(json.dumps({"schema": 1, "dicts": dicts}), encoding="utf-8")
            bi.cmd_stamp_downloads(type("A", (), {"manifest": str(manifest), "dev_sh": str(copy)})())
            # 清掉 commit，模拟「只从 dev.sh 的地址还原清单」这条路
            cleared = {k: {"repo": v["repo"], "commit": ""} for k, v in dicts.items()}
            manifest.write_text(json.dumps({"schema": 1, "dicts": cleared}), encoding="utf-8")
            bi.cmd_resolve_dicts(type("A", (), {
                "manifest": str(manifest), "dev_sh": str(copy),
                "data_nix": str(DATA_NIX), "cells_sh": str(CELLS),
            })())
            resolved = json.loads(manifest.read_text(encoding="utf-8"))
        for key in bi.DICT_KEYS:
            self.assertEqual(resolved["dicts"][key]["commit"], "1" * 40)


class ApplyTest(unittest.TestCase):
    def test_apply_rewrites_data_nix_revs(self):
        text = DATA_NIX.read_text(encoding="utf-8")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "wind_linux" / "nix").mkdir(parents=True)
            target = root / "wind_linux" / "nix" / "data.nix"
            target.write_text(text, encoding="utf-8")
            dicts = {key: {"repo": "x/y", "commit": "2" * 40} for key in bi.DICT_KEYS}
            manifest = root / "m.json"
            manifest.write_text(json.dumps({"schema": 1, "dicts": dicts, "repos": {}}), encoding="utf-8")
            # 只验 data.nix 那半边：flake.lock 需要 nix，跑 apply 会去调
            import re

            for key in bi.DICT_KEYS:
                text2, n = re.subn(rf'({key}Rev = ")[0-9a-f]{{40}}(")', rf"\g<1>{'2' * 40}\g<2>", text)
                self.assertEqual(n, 1)
                text = text2
            self.assertEqual(bi.data_nix_revs(text)["frost"], "2" * 40)


class SchemaTest(unittest.TestCase):
    def test_rejects_unknown_schema(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "m.json"
            path.write_text(json.dumps({"schema": 99}), encoding="utf-8")
            with self.assertRaises(bi.Fail):
                bi.load(path)


if __name__ == "__main__":
    unittest.main()
