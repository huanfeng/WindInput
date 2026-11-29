#!/usr/bin/env python3
"""PE 架构 / 签名完整性检查，供 ARM64 包的构建与发布流程使用。纯标准库，Linux / Windows 都能跑。

为什么需要它：ARM64 包里的转发器 wind_tsf.dll 是 ARM64X（COFF Machine 0xAA64 + .a64xrm 节），
x64 宿主加载它走的是 ARM64X 的动态重定位。若「签名」或「打包」把它变成了普通 ARM64 DLL，
x64 进程会静默加载失败（无日志无报错）。signtool verify 与 Authenticode 证书表检查都看不出来，
所以单独把「签名只动了证书与校验和」这件事做成可执行的判据。

子命令：
  inspect FILE                     打印机器类型 / 是否 ARM64X / 是否带证书表
  check-package DIR [--require-signed]
                                   按文件名约定校验 DIR 根层每个 exe/dll 的架构：
                                     wind_tsf[_dev].dll          必须 ARM64X
                                     wind_tsf_arm64[_dev].dll    必须 ARM64（不能是 ARM64X）
                                     wind_tsf_x64[_dev].dll      必须 x64
                                     wind_tsf_x86[_dev].dll      必须 x86
                                     其余 exe / dll              必须 ARM64（--other any 可放宽）
  snapshot DIR -o OUT.json         签名前：记下每个 PE 的「去掉校验和与证书目录项」的指纹
  verify-signed DIR SNAP.json [--allow-unsigned]
                                   签名后：指纹不变（含 .a64xrm 节、动态重定位原样）、证书表非空
                                   （--allow-unsigned：签名会话不可用而跳过签名时，只查指纹不查证书）
退出码：0 通过；1 不通过；2 用法错误。

指纹口径：签名只会 ① 改 Optional Header 的 CheckSum，② 改 Security 数据目录项，③ 在文件末尾追加证书
（8 字节对齐，可能补零）。故对「原文件长度」那一段、把 ① ② 清零后算 sha256，签名前后必须相等；
不相等就说明签名之外还动了别的字节（ARM64X 头、重定位…）。
"""

import hashlib
import json
import re
import struct
import sys
from pathlib import Path

for _s in (sys.stdout, sys.stderr):
    try:
        _s.reconfigure(encoding="utf-8")
    except (AttributeError, OSError):
        pass

MACHINE = {0x14C: "x86", 0x8664: "x64", 0xAA64: "arm64"}
DD_OFFSET = {0x10B: 96, 0x20B: 112}  # 数据目录相对可选头起点
SECURITY_INDEX = 4
CHECKSUM_OFF = 64  # 可选头内 CheckSum 偏移（PE32 / PE32+ 相同）


class PeError(Exception):
    pass


def parse_pe(data: bytes) -> dict:
    if len(data) < 0x40 or data[:2] != b"MZ":
        raise PeError("不是 PE（缺 MZ）")
    (pe_off,) = struct.unpack_from("<I", data, 0x3C)
    if pe_off + 24 > len(data) or data[pe_off : pe_off + 4] != b"PE\0\0":
        raise PeError("不是 PE（缺 PE 签名）")
    machine, nsec = struct.unpack_from("<HH", data, pe_off + 4)
    (opt_size,) = struct.unpack_from("<H", data, pe_off + 20)
    opt_off = pe_off + 24
    (magic,) = struct.unpack_from("<H", data, opt_off)
    if magic not in DD_OFFSET:
        raise PeError(f"未知可选头魔数 {magic:#x}")
    dd_off = opt_off + DD_OFFSET[magic]
    (num_rva,) = struct.unpack_from("<I", data, dd_off - 4)
    sec_dir_off = dd_off + SECURITY_INDEX * 8 if num_rva > SECURITY_INDEX else None
    cert = (0, 0)
    if sec_dir_off is not None:
        cert = struct.unpack_from("<II", data, sec_dir_off)
    sections = []
    sec_off = opt_off + opt_size
    for i in range(nsec):
        raw = data[sec_off + i * 40 : sec_off + i * 40 + 8]
        sections.append(raw.rstrip(b"\0").decode("ascii", "replace"))
    arm64x = machine == 0xAA64 and ".a64xrm" in sections
    kind = MACHINE.get(machine, f"unknown({machine:#x})")
    if arm64x:
        kind = "arm64x"
    return {
        "machine": machine,
        "kind": kind,
        "sections": sections,
        "cert_off": cert[0],
        "cert_size": cert[1],
        "signed": bool(cert[0] and cert[1]),
        "checksum_off": opt_off + CHECKSUM_OFF,
        "sec_dir_off": sec_dir_off,
    }


def fingerprint(data: bytes, info: dict, n: int | None = None) -> tuple[int, str]:
    """返回 (参与指纹的长度 n, sha256)。n 缺省 = 证书之前的部分（无证书则整个文件）。"""
    if n is None:
        n = info["cert_off"] if info["signed"] else len(data)
    buf = bytearray(data[:n])
    buf[info["checksum_off"] : info["checksum_off"] + 4] = b"\0\0\0\0"
    if info["sec_dir_off"] is not None:
        buf[info["sec_dir_off"] : info["sec_dir_off"] + 8] = b"\0" * 8
    return n, hashlib.sha256(bytes(buf)).hexdigest()


_TSF = re.compile(r"^wind_tsf(_arm64|_x64|_x86)?(_dev)?\.dll$", re.IGNORECASE)
_TSF_EXPECT = {None: "arm64x", "_arm64": "arm64", "_x64": "x64", "_x86": "x86"}


def expected_kind(name: str, other: str = "arm64") -> str:
    m = _TSF.match(name)
    if m:
        return _TSF_EXPECT[m.group(1).lower() if m.group(1) else None]
    return other


def root_pes(directory: Path):
    for p in sorted(directory.iterdir()):
        if p.is_file() and p.suffix.lower() in (".exe", ".dll"):
            yield p


def cmd_inspect(args) -> int:
    info = parse_pe(Path(args[0]).read_bytes())
    print(
        json.dumps(
            {k: info[k] for k in ("kind", "sections", "signed")}, ensure_ascii=False
        )
    )
    return 0


def check_package(directory: Path, require_signed: bool, other: str = "arm64") -> list[str]:
    problems = []
    files = list(root_pes(directory))
    if not files:
        return [f"{directory} 根层没有任何 exe/dll"]
    for p in files:
        try:
            info = parse_pe(p.read_bytes())
        except PeError as e:
            problems.append(f"{p.name}: {e}")
            continue
        want = expected_kind(p.name, other)
        if want != "any" and info["kind"] != want:
            problems.append(f"{p.name}: 架构 {info['kind']}，应为 {want}")
        if require_signed and not info["signed"]:
            problems.append(f"{p.name}: 证书表为空（未签名）")
    return problems


def cmd_check_package(args) -> int:
    require_signed = "--require-signed" in args
    other = "arm64"
    if "--other" in args:
        other = args[args.index("--other") + 1]
    d = Path(args[0])
    problems = check_package(d, require_signed, other)
    if problems:
        for s in problems:
            print(f"  ✗ {s}")
        print(f"\n{len(problems)} 项不符")
        return 1
    print(f"  ✓ {d}: {len(list(root_pes(d)))} 个 PE 架构{'与签名' if require_signed else ''}均符合约定")
    return 0


def snapshot(directory: Path) -> dict:
    snap = {}
    for p in root_pes(directory):
        data = p.read_bytes()
        info = parse_pe(data)
        n, fp = fingerprint(data, info)
        snap[p.name] = {"n": n, "fp": fp, "kind": info["kind"]}
    return snap


def verify_signed(directory: Path, snap: dict, allow_unsigned: bool = False) -> list[str]:
    problems = []
    for name, rec in snap.items():
        p = directory / name
        if not p.is_file():
            problems.append(f"{name}: 签名后文件不见了")
            continue
        data = p.read_bytes()
        try:
            info = parse_pe(data)
        except PeError as e:
            problems.append(f"{name}: {e}")
            continue
        if info["kind"] != rec["kind"]:
            problems.append(f"{name}: 架构由 {rec['kind']} 变成 {info['kind']}")
        if len(data) < rec["n"]:
            problems.append(f"{name}: 文件比签名前还短")
            continue
        _, fp = fingerprint(data, info, rec["n"])
        if fp != rec["fp"]:
            problems.append(f"{name}: 签名改动了证书与校验和之外的字节（ARM64X 头 / 重定位可能被破坏）")
        if not info["signed"]:
            if not allow_unsigned:
                problems.append(f"{name}: 证书表为空（没签上）")
        elif info["cert_off"] < rec["n"]:
            problems.append(f"{name}: 证书表与原内容重叠")
    return problems


def cmd_snapshot(args) -> int:
    out = args[args.index("-o") + 1]
    snap = snapshot(Path(args[0]))
    Path(out).write_text(json.dumps(snap, ensure_ascii=False, indent=2), encoding="utf-8")
    print(f"  已记录 {len(snap)} 个 PE 的签名前指纹 → {out}")
    return 0


def cmd_verify_signed(args) -> int:
    snap = json.loads(Path(args[1]).read_text(encoding="utf-8"))
    problems = verify_signed(Path(args[0]), snap, "--allow-unsigned" in args)
    if problems:
        for s in problems:
            print(f"  ✗ {s}")
        return 1
    print(f"  ✓ {len(snap)} 个 PE：签名只动了证书与校验和，架构 / ARM64X 结构未变")
    return 0


def main(argv) -> int:
    cmds = {
        "inspect": (cmd_inspect, 1),
        "check-package": (cmd_check_package, 1),
        "snapshot": (cmd_snapshot, 3),
        "verify-signed": (cmd_verify_signed, 2),
    }
    if len(argv) < 2 or argv[1] not in cmds:
        print(__doc__)
        return 2
    fn, nmin = cmds[argv[1]]
    if len(argv) - 2 < nmin:
        print(__doc__)
        return 2
    try:
        return fn(argv[2:])
    except (PeError, OSError, ValueError, KeyError) as e:
        print(f"  ✗ {e}")
        return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))
