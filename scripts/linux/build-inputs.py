#!/usr/bin/env python3
"""Linux 发布输入的清单：记录本次打包实际用到的邻仓与词库 commit，并把它落到打包与 Nix 侧。

Linux 包里除了本仓源码，还带三样别处来的东西：wind-setting 与 wind-ui-rust 两个邻仓，以及
8 个词库仓。邻仓的 commit 由检出那一刻决定，词库在 scripts/dev.sh 的 download_dicts() 里从各
仓库 master 现拉。同一份核心源码换个日子重跑，拿到的邻仓与词库就可能不一样，产物也就对不上。

清单把「这一次用了什么」落成文件，之后：

  - 补跑（release-linux.yml 手动重发）按清单检出邻仓、按清单里的 commit 下词库；
  - Nix 打包的依赖同步（nix-sync.yml）按清单更新 flake.lock 与 wind_linux/nix/data.nix。

子命令（CI 里按这个顺序用）：

  emit            按工作区生成清单骨架（核心 tag/commit；邻仓与词库留空）
  resolve-repos   邻仓 commit 为空时按远端默认分支 HEAD 补上
  resolve-dicts   按 download_dicts() 里的分支名解析出每个词库仓的 commit
  stamp-downloads 把词库 commit 钉进 scripts/dev.sh 的下载地址（两个架构共用同一份词库）
  apply           按清单改写 data.nix 的 8 个 *Rev 与 flake.lock 的两个邻仓节点
  hash-upstream   按 data.nix 的下载规则重建上游词库目录并算 sha256（固定输出派生的 outputHash）
  set-hash        把算出来的 sha256 写回 data.nix
"""
from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
import urllib.parse
import urllib.request
from pathlib import Path

SCHEMA = 1

# data.nix 里的 rev 变量前缀。词库仓清单与下载规则都以它为索引。
DICT_KEYS = ("frost", "pinyin", "opencc", "wubi", "aux", "stroke", "emoji", "hanzi")

# 邻仓：wind-setting 以 path 依赖引用本仓 crate，Linux 包要按清单里的 commit 检出它。
# wind-ui-rust 不在此列——设置端的 `windui` 走 crates.io 版本号，构建时不需要它的源码；
# 它仍作为 flake input 存在（wind_linux/nix/setting.nix 用它做设置端的 Rust 依赖来源），
# 由 nix-sync.yml 从 `nix flake metadata` 的节点里一并同步。
REPOS = ("wind-setting",)

RAW_PREFIX = "https://raw.githubusercontent.com/"

# 用来把 data.nix 里的哈希替换掉的一处占位（sha256 全零，SRI 编码）。
ZERO_HASH = "sha256-" + "0" * 43 + "="


class Fail(Exception):
    """给调用方看的失败：消息直接进日志，不打栈。"""


# ─────────────────────────── git / 网络 ───────────────────────────


def run(cmd: list[str], env: dict | None = None) -> str:
    proc = subprocess.run(
        cmd,
        capture_output=True,
        text=True,
        check=False,
        env={**os.environ, "GIT_TERMINAL_PROMPT": "0", **(env or {})},
    )
    if proc.returncode != 0:
        raise Fail(f"{' '.join(cmd)} 失败：{proc.stderr.strip()}")
    return proc.stdout


def run_git(repo: Path, *args: str) -> str:
    return run(["git", "-C", str(repo), *args])


def remote_branch_commit(repo: str, branch: str) -> str:
    """远端某个分支的 commit。ls-remote 不占 GitHub 的匿名 API 额度。"""
    out = run(["git", "ls-remote", f"https://github.com/{repo}.git", f"refs/heads/{branch}"])
    if not out.strip():
        raise Fail(f"{repo} 没有分支 {branch}")
    return out.split()[0]


def remote_default_branch(repo: str) -> str:
    """远端默认分支名。`ls-remote --symref HEAD` 的头一行带 `ref: refs/heads/<名>`。"""
    out = run(["git", "ls-remote", "--symref", f"https://github.com/{repo}.git", "HEAD"])
    m = re.search(r"ref: refs/heads/(\S+)", out)
    if not m:
        return "main"
    return m.group(1)


def remote_head(repo: str) -> str:
    out = run(["git", "ls-remote", f"https://github.com/{repo}.git", "HEAD"])
    if not out.strip():
        raise Fail(f"读不到 {repo} 的 HEAD")
    return out.split()[0]


# ─────────────────────────── 清单 ───────────────────────────


def load(path: Path) -> dict:
    data = json.loads(path.read_text(encoding="utf-8"))
    if data.get("schema") != SCHEMA:
        raise Fail(f"{path} 的 schema 是 {data.get('schema')}，本工具只认 {SCHEMA}")
    return data


def save(path: Path, data: dict) -> None:
    path.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


def flake_input_repos(root: Path) -> dict[str, str]:
    """flake.lock 里 `REPOS` 指向的 `owner/repo`，按节点名（= 输入名）索引。"""
    data = json.loads((root / "flake.lock").read_text(encoding="utf-8"))
    found: dict[str, str] = {}
    for node in data.get("nodes", {}).values():
        if node.get("flake") is True:
            continue
        locked = node.get("locked") or {}
        if locked.get("type") == "github" and locked.get("repo"):
            found[locked["repo"]] = f"{locked.get('owner')}/{locked['repo']}"
    missing = [name for name in REPOS if name not in found]
    if missing:
        raise Fail(f"flake.lock 里找不到 {', '.join(missing)}")
    return {name: found[name] for name in REPOS}


def cmd_emit(args: argparse.Namespace) -> None:
    root = Path(args.root).resolve()
    version = (root / "docs" / "VERSION").read_text(encoding="utf-8").strip()
    commit = run_git(root, "rev-parse", "HEAD").strip()
    tag = ""
    try:
        tag = run_git(root, "describe", "--tags", "--exact-match").strip()
    except Fail:
        pass
    data = {
        "schema": SCHEMA,
        "core": {"version": version, "tag": tag, "commit": commit, "ref": os.environ.get("BUILD_INPUTS_REF", "")},
        "repos": {name: {"repo": repo, "commit": ""} for name, repo in flake_input_repos(root).items()},
        "dicts": {key: {"repo": "", "commit": ""} for key in DICT_KEYS},
    }
    save(Path(args.out), data)
    print(f"写出 {args.out}：版本 {version}，核心 {commit[:12]}")


def cmd_resolve_repos(args: argparse.Namespace) -> None:
    path = Path(args.manifest)
    data = load(path)
    for name, entry in data["repos"].items():
        if entry.get("commit"):
            continue
        # 手动指定了 setting_ref（分支或标签）时按它解析，否则按默认分支。
        ref = args.setting_ref if (name == "wind-setting" and args.setting_ref) else remote_default_branch(entry["repo"])
        commit = remote_branch_commit(entry["repo"], ref) if not re.fullmatch(r"[0-9a-f]{40}", ref) else ref
        entry["commit"] = commit
        entry["ref"] = ref
        print(f"{name} = {commit}（{entry['repo']} {ref}）")
    save(path, data)


def cmd_resolve_dicts(args: argparse.Namespace) -> None:
    """按 download_dicts() 里写的分支名，把每个词库仓解析成 commit。

    分支名从 dev.sh 现读而不是写死 master：那几个仓里 rime-lua-aux-code 与 hanzi-chars 用的是
    main，换了名字这里跟着变。
    """
    path = Path(args.manifest)
    data = load(path)
    heads = parse_downloads(Path(args.dev_sh))["heads"]
    key_of = {rule["repo"]: rule["key"] for rule in data_nix_rules(Path(args.data_nix), cell_list(Path(args.cells_sh)))}
    for head, repo in heads.items():
        key = key_of.get(repo)
        if not key:
            continue  # CLDR 之类不在 data.nix 里的源：不参与 Nix 打包，也不进清单
        branch = head.rsplit("/", 1)[1]
        entry = data["dicts"].setdefault(key, {})
        entry["repo"] = repo
        # 钉过之后 head 里是 40 位 commit 而不是分支名（stamp-downloads 改的就是这处），
        # 直接认它，别拿 commit 去当分支名查。
        if re.fullmatch(r"[0-9a-f]{40}", branch):
            entry["commit"] = branch
            print(f"{key} = {branch}（{repo} 已在 dev.sh 里钉住）")
            continue
        entry.setdefault("ref", branch)
        if not entry.get("commit"):
            entry["commit"] = remote_branch_commit(repo, branch)
            print(f"{key} = {entry['commit']}（{repo} {branch}）")
    missing = [key for key in DICT_KEYS if not data["dicts"].get(key, {}).get("commit")]
    if missing:
        raise Fail(f"清单里这些词库没有 commit：{', '.join(missing)}")
    save(path, data)


def cmd_stamp_downloads(args: argparse.Namespace) -> None:
    """把清单里的 commit 写进 scripts/dev.sh 的下载地址。

    只在 Linux 的数据任务里用：两个架构共用同一份词库，那一步可能因缓存跳过下载，自己解析不出
    真实 commit，所以先钉住再下载。
    """
    path = Path(args.manifest)
    data = load(path)
    dev_sh = Path(args.dev_sh)
    text = dev_sh.read_text(encoding="utf-8")
    heads = parse_downloads(dev_sh)["heads"]
    commits = {key: entry.get("commit", "") for key, entry in data["dicts"].items()}
    by_repo = {entry["repo"]: commits[key] for key, entry in data["dicts"].items() if entry.get("repo")}

    changed = 0
    for head, repo in heads.items():
        commit = by_repo.get(repo)
        if not commit:
            continue  # 清单外的源（CLDR 等）保持原样
        if head.rsplit("/", 1)[1] == commit:
            continue
        # 各源都是 `local X_BASE="https://raw.githubusercontent.com/<owner>/<repo>/<分支>"`，
        # 下载处只写 `$X_BASE/路径`，所以改的是那处赋值本身。
        pinned = head.rsplit("/", 1)[0] + "/" + commit
        # 有的源在分支之后还带子目录（OpenCC 的 /data/dictionary），那处赋值就以 head 开头。
        if f'"{head}"' in text:
            text = text.replace(f'"{head}"', f'"{pinned}"')
        elif f"{head}/" in text:
            text = text.replace(f"{head}/", f"{pinned}/")
        else:
            raise Fail(f"dev.sh 里找不到下载地址 {head}")
        changed += 1
    dev_sh.write_text(text, encoding="utf-8")
    print(f"钉住 {changed} 个词库地址")


# ─────────────────────────── data.nix ───────────────────────────


def _join_continuations(body: str) -> str:
    """把行尾反斜杠的续行并成一行（`get "…" \\` 之后换行再写目标路径的那两处）。"""
    joined: list[str] = []
    for line in body.split("\n"):
        if joined and joined[-1].rstrip().endswith("\\"):
            joined[-1] = joined[-1].rstrip()[:-1] + " " + line.strip()
        else:
            joined.append(line)
    return "\n".join(joined)


def cell_list(cells_sh: Path) -> list[str]:
    for line in cells_sh.read_text(encoding="utf-8").splitlines():
        m = re.match(r'FROST_CELLS="([^"]*)"', line.strip())
        if m:
            return m.group(1).split()
    raise Fail(f"{cells_sh} 里没有 FROST_CELLS")


def data_nix_revs(text: str) -> dict[str, str]:
    """data.nix 里的 `frostRev = "…" 等 8 个 rev 变量，按 key（frost/pinyin/…）索引。"""
    revs = {}
    for match in re.finditer(r'(?m)^\s*(\w+Rev) = "([0-9a-f]{40})"', text):
        revs[match.group(1)[:-len("Rev")]] = match.group(2)
    missing = [key for key in DICT_KEYS if key not in revs]
    if missing:
        raise Fail(f"data.nix 里缺少 {', '.join(m + 'Rev' for m in missing)}")
    return revs


def data_nix_hash(text: str) -> str:
    m = re.search(r'outputHash = "(sha256-[^"]+)"', text)
    if not m:
        raise Fail("data.nix 里找不到 outputHash")
    return m.group(1)


def data_nix_rules(data_nix: Path, cells: list[str]) -> list[dict]:
    """按 data.nix 的下载规则展开出「哪个文件从哪仓哪个 commit 下、落到哪个相对路径」。

    直接解析 data.nix 而不是另抄一份文件清单：改打包用的文件时两边一起变，不会出现清单里少
    一项、哈希算出来对不上却看不出为什么。
    """
    text = data_nix.read_text(encoding="utf-8")
    revs = data_nix_revs(text)
    # `frost=${raw "gaboolic/rime-frost" frostRev}` 或带子目录后缀的
    # `opencc=${raw "BYVoid/OpenCC" openccRev}/data/dictionary`：
    # 变量名 → (仓库, rev 变量名, 子目录前缀)
    defs = {name: (repo, rev, sub) for name, repo, rev, sub
            in re.findall(r'(\w+)=\$\{raw "([^"]+)" (\w+)\}(?:/([\w%./-]*))?', text)}

    start = text.find("buildCommand = ''")
    end = text.find("'';", start)
    if start < 0 or end < 0:
        raise Fail(f"{data_nix} 里找不到 buildCommand")
    body = _join_continuations(text[start:end])

    pat_var = re.compile(r'get "\$(\w+)/([^"]*)"\s+"\$out/([^"]*)"')
    pat_raw = re.compile(r'get "\$\{raw "([^"]+)" (\w+)\}' + r'/([^"]*)"\s+"\$out/([^"]*)"')
    pat_for = re.compile(r"for (\w+) in ([^;]+); do")

    rules: list[dict] = []
    lines = body.split("\n")
    i = 0
    while i < len(lines):
        stripped = lines[i].strip()
        loop = pat_for.match(stripped)
        if loop:
            var, items = loop.group(1), re.split(r"\s+", loop.group(2).strip())
            if "$FROST_CELLS" in items:
                items = cells
            j = i + 1
            while j < len(lines) and not lines[j].strip():
                j += 1
            body_line = lines[j].strip() if j < len(lines) else ""
            for item in items:
                # 只替换 `${var}` 后紧跟分隔符的位置：循环变量常是 `f`，裸 str.replace 会把
                # `$frost` 一起改掉。
                rules.extend(_statements(re.sub(rf"\${var}(?=[./])", item, body_line), pat_var, pat_raw, defs, revs))
            i = j + 1
            continue
        rules.extend(_statements(stripped, pat_var, pat_raw, defs, revs))
        i += 1
    return rules


def _statements(line: str, pat_var, pat_raw, defs, revs) -> list[dict]:
    out: list[dict] = []
    for m in pat_raw.finditer(line):
        repo, rev_var, path, dst = m.groups()
        out.append({"key": rev_var[: -len("Rev")], "repo": repo, "rev": revs[rev_var[: -len("Rev")]], "path": path, "dst": dst})
    for m in pat_var.finditer(line):
        var, path, dst = m.groups()
        if var not in defs:
            raise Fail(f"data.nix 里 ${var} 没有 raw 定义")
        repo, rev_var, sub = defs[var]
        p = f"{sub}/{path}" if sub else path
        out.append({"key": var, "repo": repo, "rev": revs[rev_var[: -len("Rev")]], "path": p, "dst": dst})
    return out


def locked_node(repo: str, commit: str, input_name: str) -> dict:
    """让 nix 自己把 `github:owner/repo/rev` 锁一遍，返回它算出的 locked 节点。

    narHash 是解包后的 NAR 哈希，量纲弄错会写出一个 nix 不认的锁；所以不自己算，而是造一个只含
    该输入的最小 flake 让 `nix flake metadata` 锁它。目标仓有没有 flake.nix 都不影响——输入声明
    成 `flake = false`。
    """
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "flake.nix"
        path.write_text(
            "{\n"
            '  description = "build-inputs: 只为锁一个邻仓";\n'
            f'  inputs.{input_name} = {{ url = "github:{repo}/{commit}"; flake = false; }};\n'
            f"  outputs = {{ self, {input_name} }}: {{ inherit {input_name}; }};\n"
            "}\n",
            encoding="utf-8",
        )
        meta = json.loads(run(["nix", "flake", "metadata", "--json", tmp]))
    locked = ((meta.get("locks") or {}).get("nodes") or {}).get(input_name, {}).get("locked") or {}
    if not locked.get("narHash"):
        raise Fail(f"nix 没能为 {repo}@{commit} 算出 narHash")
    return locked


def cmd_apply(args: argparse.Namespace) -> None:
    """按清单改写 data.nix 的 8 个 *Rev，并把 flake.lock 里对应的邻仓节点换到清单上的 commit。

    flake.lock 只动清单里出现过的仓库：`wind-ui-rust` 不在清单里（设置端走 crates.io），
    它由 nix-sync.yml 按 `nix flake update` 单独跟进。
    """
    root = Path(args.root).resolve()
    data = load(Path(args.manifest))

    data_nix = root / "wind_linux" / "nix" / "data.nix"
    text = data_nix.read_text(encoding="utf-8")
    for key in DICT_KEYS:
        commit = data["dicts"][key]["commit"]
        text, n = re.subn(rf'({key}Rev = ")[0-9a-f]{{40}}(")', rf"\g<1>{commit}\g<2>", text)
        if n != 1:
            raise Fail(f"data.nix 里 {key}Rev 替换了 {n} 处")
    data_nix.write_text(text, encoding="utf-8")
    print("data.nix 的 8 个 *Rev 已更新")

    lock_path = root / "flake.lock"
    lock = json.loads(lock_path.read_text(encoding="utf-8"))
    for name in REPOS:
        entry = data["repos"][name]
        if not entry.get("commit"):
            raise Fail(f"清单里 {name} 没有 commit")
        node = lock["nodes"].get(name)
        if node is None:
            raise Fail(f"flake.lock 里没有节点 {name}")
        locked = locked_node(entry["repo"], entry["commit"], name)
        # original 保持 `github:owner/repo`（不钉 rev），节点里只换 rev / narHash / lastModified
        for field in ("rev", "narHash", "lastModified"):
            if field in locked:
                node["locked"][field] = locked[field]
        print(f"flake.lock {name} = {entry['commit'][:12]}")
    lock_path.write_text(json.dumps(lock, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


def cmd_hash_upstream(args: argparse.Namespace) -> None:
    """按 data.nix 的规则下载上游词库到临时目录，打印它的 NAR sha256（= outputHash）。"""
    rules = data_nix_rules(Path(args.data_nix), cell_list(Path(args.cells_sh)))
    out = Path(args.out_dir)
    if out.exists():
        raise Fail(f"{out} 已存在，先删掉")
    for rule in rules:
        url = f"{RAW_PREFIX}{rule['repo']}/{rule['rev']}/{rule['path']}"
        dst = out / urllib.parse.unquote(rule["dst"])
        dst.parent.mkdir(parents=True, exist_ok=True)
        try:
            with urllib.request.urlopen(url, timeout=120) as res:  # noqa: S310 - 地址由本仓 data.nix 生成
                dst.write_bytes(res.read())
        except OSError as exc:
            raise Fail(f"下载 {url} 失败：{exc}") from exc
    print(run(["nix", "hash", "path", "--type", "sha256", "--sri", str(out)]).strip())


def cmd_set_hash(args: argparse.Namespace) -> None:
    path = Path(args.data_nix)
    text = path.read_text(encoding="utf-8")
    new, n = re.subn(r'(outputHash = ")(sha256-[^"]+)(")', rf"\g<1>{args.hash}\g<3>", text)
    if n != 1:
        raise Fail(f"data.nix 的 outputHash 替换了 {n} 处")
    path.write_text(new, encoding="utf-8")
    print(f"outputHash = {args.hash}")


def parse_downloads(dev_sh: Path) -> dict:
    """download_dicts() 里每个词库仓当前的 URL head（`…/<owner>/<repo>/<分支>`）。"""
    text = dev_sh.read_text(encoding="utf-8")
    start = text.find("download_dicts() {")
    if start < 0:
        raise Fail(f"{dev_sh} 里找不到 download_dicts()")
    end = text.find("\n}\n", start)
    if end < 0:
        raise Fail("download_dicts() 的结尾没找到")
    heads: dict[str, str] = {}
    for m in re.finditer(r'(https://raw\.githubusercontent\.com/[^/]+/[^/]+/[^/"]+)', text[start:end]):
        head = m.group(1).rstrip("/")
        owner_repo = "/".join(head[len(RAW_PREFIX):].split("/")[:2])
        heads[head] = owner_repo
    return {"heads": heads}


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="cmd", required=True)

    p = sub.add_parser("emit", help="生成清单骨架")
    p.add_argument("--root", default=".")
    p.add_argument("--out", required=True)
    p.set_defaults(func=cmd_emit)

    p = sub.add_parser("resolve-repos", help="解析两个邻仓的 commit")
    p.add_argument("--manifest", required=True)
    p.add_argument("--setting-ref", default="", help="wind-setting 要用的分支或标签（留空 = 默认分支）")
    p.set_defaults(func=cmd_resolve_repos)

    p = sub.add_parser("resolve-dicts", help="解析 8 个词库仓的 commit")
    p.add_argument("--manifest", required=True)
    p.add_argument("--dev-sh", default="scripts/dev.sh")
    p.add_argument("--data-nix", default="wind_linux/nix/data.nix")
    p.add_argument("--cells-sh", default="scripts/lib/frost-cells.sh")
    p.set_defaults(func=cmd_resolve_dicts)

    p = sub.add_parser("stamp-downloads", help="把词库 commit 钉进 dev.sh")
    p.add_argument("--manifest", required=True)
    p.add_argument("--dev-sh", default="scripts/dev.sh")
    p.set_defaults(func=cmd_stamp_downloads)

    p = sub.add_parser("apply", help="按清单改写 data.nix 与 flake.lock")
    p.add_argument("--manifest", required=True)
    p.add_argument("--root", default=".")
    p.set_defaults(func=cmd_apply)

    p = sub.add_parser("hash-upstream", help="重建上游词库目录并算 sha256")
    p.add_argument("--data-nix", default="wind_linux/nix/data.nix")
    p.add_argument("--cells-sh", default="scripts/lib/frost-cells.sh")
    p.add_argument("--out-dir", required=True)
    p.set_defaults(func=cmd_hash_upstream)

    p = sub.add_parser("set-hash", help="把 sha256 写回 data.nix")
    p.add_argument("--data-nix", default="wind_linux/nix/data.nix")
    p.add_argument("--hash", required=True)
    p.set_defaults(func=cmd_set_hash)

    args = parser.parse_args(argv)
    try:
        args.func(args)
    except Fail as exc:
        print(f"错误：{exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
