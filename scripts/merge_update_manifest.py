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

beta 子对象（docs/design/beta-channel.md §3.1）：顶层始终描述最新正式版，测试版只写在 `beta` 键里。
  3. 写入 / 清除 / 随正式版保留 beta（互斥，输出规则同上）
       merge_update_manifest.py --base latest.json --beta-fragment beta.json -o latest.json
       merge_update_manifest.py --base latest.json --drop-beta-le 0.136.0 -o latest.json
       merge_update_manifest.py --base latest.json --clear-beta -o latest.json
       merge_update_manifest.py --base new-latest.json --carry-beta-from old-latest.json -o new-latest.json
不变量：beta.version 必须带预发布后缀且严格大于顶层 version；正式版 V 发布时 beta.version <= V 才删；顶层字段不动。
"""

import argparse
import copy
import hashlib
import json
import re
import sys
from pathlib import Path

ALLOWED_FRAGMENT_KEYS = {"version", "channel", "exes"}
BASE_REQUIRED = ("version", "exeUrl", "sha256", "size")
SHA_RE = re.compile(r"^[0-9a-f]{64}$")
ARCH_RE = re.compile(r"^[a-z0-9_]+$")
BETA_ALLOWED_KEYS = {"version", "tag", "exeUrl", "pkgUrl", "sha256", "size", "exes", "debs", "rpms",
                     "releaseNotesUrl", "publishedAt", "minUpgradableFrom"}
BETA_PACKAGE_KEYS = ("exeUrl", "pkgUrl", "debs", "rpms")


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


def semver_key(v: str) -> tuple:
    """semver 排序键：预发布段按 `.` 分，数字段按数值比；正式版大于同号预发布；`+build` 忽略。"""
    if not isinstance(v, str):
        raise ManifestError(f"版本号必须是字符串: {v!r}")
    core, _, pre = v.split("+", 1)[0].partition("-")
    try:
        nums = tuple(int(x) for x in core.split("."))
    except ValueError:
        raise ManifestError(f"版本号非法: {v!r}") from None
    if not pre:
        return (nums, (1,))
    ids = tuple((0, int(x), "") if x.isdigit() else (1, 0, x) for x in pre.split("."))
    return (nums, (0, ids))


def is_prerelease(v: str) -> bool:
    return "-" in v.split("+", 1)[0]


def _check_pkg_fields(sha, size, what: str):
    if not isinstance(sha, str) or not SHA_RE.match(sha):
        raise ManifestError(f"{what}.sha256 必须是 64 位小写十六进制")
    if not isinstance(size, int) or isinstance(size, bool) or size <= 0:
        raise ManifestError(f"{what}.size 必须是正整数")


def _validate_beta(base: dict, beta) -> dict:
    if not isinstance(beta, dict):
        raise ManifestError("beta 必须是对象")
    extra = set(beta) - BETA_ALLOWED_KEYS
    if extra:
        raise ManifestError(f"beta 含不允许的键 {sorted(extra)}")
    ver = beta.get("version")
    if not isinstance(ver, str) or not ver:
        raise ManifestError("beta 缺少 version")
    if not is_prerelease(ver):
        raise ManifestError(f"beta.version {ver} 必须带预发布后缀")
    if "version" not in base:
        raise ManifestError("base 缺少 version")
    if semver_key(ver) <= semver_key(base["version"]):
        raise ManifestError(f"beta.version {ver} 必须大于正式版 {base['version']}")
    if not any(k in beta for k in BETA_PACKAGE_KEYS):
        raise ManifestError("beta 没有任何包字段（exeUrl / pkgUrl / debs / rpms）")
    for k in ("exeUrl", "pkgUrl"):
        if k in beta:
            if not isinstance(beta[k], str) or not beta[k].startswith("https://"):
                raise ManifestError(f"beta.{k} 必须是 https 地址")
            _check_pkg_fields(beta.get("sha256"), beta.get("size"), "beta")
    for k in ("exes", "debs", "rpms"):
        if k in beta:
            if not isinstance(beta[k], dict) or not beta[k]:
                raise ManifestError(f"beta.{k} 必须是非空对象")
            for arch, e in beta[k].items():
                _check_entry(arch, e)
    return beta


def set_beta(base: dict, beta: dict) -> dict:
    out = dict(base)
    out["beta"] = _validate_beta(base, copy.deepcopy(beta))
    return out


def drop_beta_if_le(base: dict, version: str) -> dict:
    out = dict(base)
    b = out.get("beta")
    if isinstance(b, dict) and semver_key(b.get("version")) <= semver_key(version):
        del out["beta"]
    return out


def clear_beta(base: dict) -> dict:
    return {k: v for k, v in base.items() if k != "beta"}


def carry_beta(new_base: dict, old_base: dict) -> dict:
    """新正式版清单沿用旧清单里仍有效的 beta；无效（已转正 / 校验不过）就丢掉，不报错。"""
    out = clear_beta(new_base)
    old = old_base.get("beta")
    if old is None:
        return out
    try:
        return set_beta(out, old)
    except ManifestError:
        return out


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
    src.add_argument("--beta-fragment", help="beta 片段 JSON（可带 channel，写入前剥掉）")
    src.add_argument("--drop-beta-le", metavar="VERSION", help="beta.version <= VERSION 时删除 beta")
    src.add_argument("--clear-beta", action="store_true", help="无条件删除 beta")
    src.add_argument("--carry-beta-from", metavar="OLD_MANIFEST", help="把旧清单里仍有效的 beta 带入 --base")
    src.add_argument("--fragment", help="dev.ps1 -Arch arm64 产出的 latest[-dev]-arm64.json")
    src.add_argument("--arm64-exe", help="ARM64 安装包（同目录需有 .sha256）")
    ap.add_argument("--arm64-url", help="与 --arm64-exe 配套：该安装包的公开下载地址")
    ap.add_argument("-o", "--output", help="输出文件，缺省打印到 stdout")
    a = ap.parse_args(argv)

    try:
        base = json.loads(Path(a.base).read_text(encoding="utf-8"))
        if a.beta_fragment:
            beta = json.loads(Path(a.beta_fragment).read_text(encoding="utf-8"))
            if isinstance(beta, dict):
                beta.pop("channel", None)
            merged = set_beta(base, beta)
        elif a.drop_beta_le:
            merged = drop_beta_if_le(base, a.drop_beta_le)
        elif a.clear_beta:
            merged = clear_beta(base)
        elif a.carry_beta_from:
            old = json.loads(Path(a.carry_beta_from).read_text(encoding="utf-8"))
            merged = carry_beta(base, old)
        elif a.fragment:
            merged = merge(base, json.loads(Path(a.fragment).read_text(encoding="utf-8")))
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
