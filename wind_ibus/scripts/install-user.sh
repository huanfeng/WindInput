#!/usr/bin/env bash
# 用户级安装：把 windinput-ibus 二进制放到 PREFIX/lib/ibus/，
# 生成 component XML，让 ibus 下次重启能扫到。
#
# 用法：./install-user.sh [--prefix /usr/local]   （用户级不需要 sudo）
set -euo pipefail

# 先解析参数，再派生路径——--prefix 必须影响所有下游变量。
PREFIX="${PREFIX:-$HOME/.local}"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --prefix) PREFIX="$2"; shift 2 ;;
    *) echo "unknown arg: $1" >&2; exit 1 ;;
  esac
done

IBUS_LIB="$PREFIX/lib/ibus"
EXEC_BIN="${EXEC_BIN:-$IBUS_LIB/windinput-ibus}"
IBUS_COMPONENT_XML="$PREFIX/share/ibus/component/windinput.xml"

# 确认二进制存在或构建
if [ ! -f "$EXEC_BIN" ]; then
  echo "EXEC_BIN=$EXEC_BIN 不存在，尝试本目录 target/release/windinput-ibus"
  HERE="$(cd "$(dirname "$0")/.." && pwd)"
  if [ -f "$HERE/target/release/windinput-ibus" ]; then
    EXEC_BIN="$HERE/target/release/windinput-ibus"
  else
    echo "找不到 windinput-ibus 二进制，请先 cargo build --release" >&2
    exit 1
  fi
fi

# 设置程序路径（WIND_INPUT_SETTING env > 几个候选位置）
SETUP_BIN=""
if [ -n "${WIND_INPUT_SETTING:-}" ] && [ -x "$WIND_INPUT_SETTING" ]; then
  SETUP_BIN="$WIND_INPUT_SETTING"
elif [ -x "$PREFIX/lib/windinput/wind_setting" ]; then
  SETUP_BIN="$PREFIX/lib/windinput/wind_setting"
elif [ -x "/usr/lib/windinput/wind_setting" ]; then
  SETUP_BIN="/usr/lib/windinput/wind_setting"
elif [ -x "/usr/local/lib/windinput/wind_setting" ]; then
  SETUP_BIN="/usr/local/lib/windinput/wind_setting"
else
  echo "⚠ 没找到 wind_setting，设置入口将不可用。可通过 WIND_INPUT_SETTING 指定。" >&2
fi

mkdir -p "$IBUS_LIB" "$(dirname "$IBUS_COMPONENT_XML")"
if [ "$EXEC_BIN" != "$IBUS_LIB/windinput-ibus" ]; then
  install -m755 "$EXEC_BIN" "$IBUS_LIB/windinput-ibus"
fi

# 生成 XML（替换 @EXEC@ / @SETUP@ / @ICON@ / @VERSION@）
REPO="$(cd "$(dirname "$0")/.." && pwd)"
sed \
  -e "s|@EXEC@|$IBUS_LIB/windinput-ibus|g" \
  -e "s|@SETUP@|${SETUP_BIN:-/bin/true}|g" \
  -e "s|@ICON@|windinput|g" \
  -e "s|@VERSION@|$(tr -d '[:space:]' <"$REPO/../docs/VERSION" 2>/dev/null || echo 0.1.0)|g" \
  "$REPO/data/windinput.xml.in" > "$IBUS_COMPONENT_XML"

echo "✅ 安装完成："
echo "   二进制: $IBUS_LIB/windinput-ibus"
echo "   XML:    $IBUS_COMPONENT_XML"
echo "重启 IBus / 重新登录生效。"
