#!/usr/bin/env python3
"""把 ARM64 包的升级元数据并入 Windows 的 latest[-dev].json（新增 exes.arm64），不动 x64 顶层字段。

契约见 docs/design/windows-arm64.md「升级元数据」：x64 顶层 exeUrl / sha256 / size 不变，
新增可选映射 exes.<架构> = {url, sha256, size}（形状同 Linux latest-linux.json 的 debs.<架构>）。

两种用法（输出都默认写回 --base 指定的文件的另一个路径 -o，缺省打印到 stdout）：

  1. 并入 dev.ps1 -Arch arm64 产出的片段（本地 dev 流程）
       merge_update_manifest.py --base latest-dev.json --fragment latest-dev-arm64.json -o latest-dev.json
  2. 由安装包 + .sha256 直接生成（release-published.yml 用，不经片段）
       merge_update_manifest.py --base latest.json --arm64-exe WindInput-Setup-1.2.3-arm64.exe \\
           --arm64-url https://dl.windinput.com/WindInput-Setup-1.2.3-arm64.exe -o latest.json

硬约束（不满足就失败，宁可发不出也不发错校验值）：
  · 片段只允许 version / channel / exes 三个顶层键；版本与渠道必须与 base 一致
  · sha256 必须是 64 位十六进制，size 必须是正整数；由安装包生成时 sidecar 必须与实际哈希一致
  · base 必须已有 x64 的 exeUrl / sha256 / size（ARM64 包不能单独成清单）
"""

import argparse
import hashlib
import json
import re
import sys
from pathlib import Path

ALLOWED_FRAGMENT_KEYS = {"version", "channel", "exes"}
BASE_REQUIRED = ("version", "exeUrl", "sha256", "size")
SHA_RE = re.compile(r"^[0-9a-f]{64}$")
ARCH_RE = re.compile(r"^[a-z0-9_]+$")


class ManifestError(Exception):
    pass


def _check_entry(arch: str, e) -> dict:
    if not ARCH_RE.match(arch):
        raise ManifestError(f"exes 键名非法: {arch!r}")
    if not isinstance(e, dict) or set(e) != {"url", "sha256", "size"}:
        raise ManifestError(f"exes.{arch} 必须恰好含 url / sha256 / size")
    if not isinstance(e["url"], str) or not e["url"].startswith("https://"):
        raise ManifestError(f"exes.{arch}.url 必须是 https 地址")
    if not isinstance(e["sha256"], str) or not SHA_RE.match(e["sha256"]):
        raise ManifestError(f"exes.{arch}.sha256 必须是 64 位小写十六进制")
    if not isinstance(e["size"], int) or isinstance(e["size"], bool) or e["size"] <= 0:
        raise ManifestError(f"exes.{arch}.size 必须是正整数")
    return {"url": e["url"], "sha256": e["sha256"], "size": e["size"]}


def merge(base: dict, fragment: dict) -> dict:
    for k in BASE_REQUIRED:
        if k not in base:
            raise ManifestError(f"base 缺少 {k}：ARM64 片段只能并入已有的 x64 清单")
    extra = set(fragment) - ALLOWED_FRAGMENT_KEYS
    if extra:
        raise ManifestError(f"片段含不允许的顶层键 {sorted(extra)}（只能有 version / channel / exes）")
    if fragment.get("version") != base["version"]:
        raise ManifestError(f"版本不一致: base {base['version']} / 片段 {fragment.get('version')}")
    if "channel" in base and fragment.get("channel") != base["channel"]:
        raise ManifestError(f"渠道不一致: base {base['channel']} / 片段 {fragment.get('channel')}")
    exes = fragment.get("exes")
    if not isinstance(exes, dict) or not exes:
        raise ManifestError("片段没有 exes")
    new = {a: _check_entry(a, e) for a, e in exes.items()}

    out = {}
    for k, v in base.items():
        if k == "exes":
            continue
        out[k] = v
        if k == "size":  # exes 紧跟 x64 三件套，读起来成组
            out["exes"] = {**(base.get("exes") or {}), **new}
    if "exes" not in out:
        out["exes"] = {**(base.get("exes") or {}), **new}
    return out


def fragment_from_exe(version: str, channel: str, exe: Path, url: str, arch: str = "arm64") -> dict:
    data = exe.read_bytes()
    actual = hashlib.sha256(data).hexdigest()
    sidecar = Path(str(exe) + ".sha256")
    if not sidecar.is_file():
        raise ManifestError(f"缺少校验文件 {sidecar}")
    first = sidecar.read_text(encoding="utf-8").split()
    declared = first[0].lower() if first else ""
    if declared != actual:
        raise ManifestError(f"sha256 sidecar({declared}) 与安装包实际值({actual}) 不符")
    return {
        "version": version,
        "channel": channel,
        "exes": {arch: {"url": url, "sha256": actual, "size": len(data)}},
    }


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--base", required=True, help="x64 的 latest[-dev].json")
    src = ap.add_mutually_exclusive_group(required=True)
    src.add_argument("--fragment", help="dev.ps1 -Arch arm64 产出的 latest[-dev]-arm64.json")
    src.add_argument("--arm64-exe", help="ARM64 安装包（同目录需有 .sha256）")
    ap.add_argument("--arm64-url", help="与 --arm64-exe 配套：该安装包的公开下载地址")
    ap.add_argument("-o", "--output", help="输出文件，缺省打印到 stdout")
    a = ap.parse_args(argv)

    try:
        base = json.loads(Path(a.base).read_text(encoding="utf-8"))
        if a.fragment:
            frag = json.loads(Path(a.fragment).read_text(encoding="utf-8"))
        else:
            if not a.arm64_url:
                raise ManifestError("--arm64-exe 需要同时给 --arm64-url")
            frag = fragment_from_exe(base.get("version"), base.get("channel", "stable"), Path(a.arm64_exe), a.arm64_url)
        merged = merge(base, frag)
    except (ManifestError, OSError, ValueError) as e:
        print(f"ERROR: {e}", file=sys.stderr)
        return 1

    text = json.dumps(merged, ensure_ascii=False, indent=2) + "\n"
    if a.output:
        Path(a.output).write_text(text, encoding="utf-8")
    else:
        sys.stdout.write(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
