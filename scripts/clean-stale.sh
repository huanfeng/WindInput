#!/usr/bin/env bash
# 清理本机陈旧的编译缓存与临时目录。默认只列出（dry-run），加 --apply 才真删。
#
#   scripts/clean-stale.sh [--days N] [--apply]
#
# 清理对象（均可重新生成）：
#   1. $HOME/tmp/*、$HOME/build-cache/* 下超过 N 天没改动的一级条目
#   2. 本仓与邻仓 target/debug/build/<包>/<哈希> 里超过 N 天没改动的测试产物目录
# 只报告不删除：已合入 main 的 worktree（需人工 git worktree remove，见 AGENTS.md）。
set -euo pipefail

DAYS=7
APPLY=0
while [ $# -gt 0 ]; do
  case "$1" in
    --days) DAYS="$2"; shift 2 ;;
    --apply) APPLY=1; shift ;;
    -h | --help) sed -n '2,11p' "$0"; exit 0 ;;
    *) echo "未知参数: $1" >&2; exit 2 ;;
  esac
done

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SIBLING="$(cd "$ROOT/.." && pwd)"

stale_paths=()

# 一级条目：mtime 超过 N 天
collect_top() {
  local base="$1"
  [ -d "$base" ] || return 0
  while IFS= read -r -d '' p; do stale_paths+=("$p"); done \
    < <(find "$base" -mindepth 1 -maxdepth 1 -mtime +"$DAYS" -print0)
}

# cargo 新布局下 build/<包>/<哈希>：每个哈希目录是一份测试二进制，改源码就多一份
collect_build_hashes() {
  local build="$1/debug/build"
  [ -d "$build" ] || return 0
  # 只动本工作区的 wind-* / wind_* 包：第三方依赖的哈希目录是正常产物，不会堆积，删了只会白重编
  while IFS= read -r -d '' p; do stale_paths+=("$p"); done \
    < <(find "$build" -mindepth 2 -maxdepth 2 -type d -path "$build/wind[-_]*/*" -mtime +"$DAYS" -print0)
}

collect_top "$HOME/tmp"
collect_top "$HOME/build-cache"
for t in "$ROOT/wind_input/target" "$SIBLING/wind-setting/target"; do
  collect_build_hashes "$t"
done

if [ ${#stale_paths[@]} -eq 0 ]; then
  echo "没有超过 ${DAYS} 天未动的条目。"
else
  total=$(printf '%s\0' "${stale_paths[@]}" | du -xsch --files0-from=- 2>/dev/null | tail -1 | cut -f1)
  echo "超过 ${DAYS} 天未动的条目：${#stale_paths[@]} 个，合计 ${total}"
  if [ "$APPLY" -eq 1 ]; then
    for p in "${stale_paths[@]}"; do rm -rf -- "$p" || echo "删除失败（属主/权限）: $p" >&2; done
    echo "已删除。"
  else
    printf '%s\n' "${stale_paths[@]:0:20}"
    if [ ${#stale_paths[@]} -gt 20 ]; then echo "...（其余省略）"; fi
    echo "以上仅为预览；确认后加 --apply 执行。"
  fi
fi

echo
echo "== 已合入 main 的 worktree（手工清理：git worktree remove <路径>，并删它的 target）=="
git -C "$ROOT" worktree list --porcelain | awk '/^worktree /{p=$2} /^branch /{print p, $2}' |
  while read -r path ref; do
    br="${ref#refs/heads/}"
    [ "$br" = "main" ] && continue
    if git -C "$ROOT" merge-base --is-ancestor "$br" main 2>/dev/null; then
      echo "  $path  [$br]"
    fi
  done
