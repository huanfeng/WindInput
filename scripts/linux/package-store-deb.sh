#!/usr/bin/env bash
# 把已构建的通用 .deb 重打成 deepin / UOS 应用商店布局（只重排文件，不重新编译）。
#
#   scripts/linux/package-store-deb.sh [通用 deb]        # 缺省取 dist/linux 里最新的 amd64 包
#
# 环境变量：
#   APPID    商店包名 / 应用 ID（默认 com.windinput.ime；上架后不可再改，否则用户无法覆盖升级）
#   OUT_DIR  产物目录（默认 <仓库>/dist/linux-store）
#
# 商店布局（指引要求应用文件统一放 /opt/apps/<appid>/）：
#   /opt/apps/<appid>/info                       应用描述（JSON）
#   /opt/apps/<appid>/files/                     服务、设置程序、词库、addon（原 /usr/lib/windinput/ 与 fcitx5 addon）
#   /opt/apps/<appid>/entries/{applications,icons}/  桌面入口与应用图标
#   /usr/lib/windinput -> /opt/apps/<appid>/files    addon 里写死了服务/设置程序的路径，用 dpkg 自带的符号链接接回
#   /usr/lib/<multiarch>/fcitx5/libwindinput.so -> files/lib/…   Fcitx5 只扫描这个目录
#   /usr/share/{fcitx5,mime,icons,X11/xkb}/…     必须在系统目录的集成文件，保持原位（搜狗输入法同样如此）
# 链接都在包内（dpkg 管理），maintainer 脚本不创建/删除任何系统文件。
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
APPID="${APPID:-com.windinput.ime}"
OUT_DIR="${OUT_DIR:-$REPO/dist/linux-store}"
SRC="${1:-$(ls -t "$REPO"/dist/linux/windinput_*_amd64.deb 2>/dev/null | head -1)}"
[[ -f "$SRC" ]] || { echo "用法: package-store-deb.sh <通用 deb>（缺省取 dist/linux 最新 amd64 包）" >&2; exit 1; }

ARCH="$(dpkg-deb -f "$SRC" Architecture)"
# 版本取自源 deb（去掉 +linux.<时间戳> 后缀），与里面的二进制一致，而不是工作区的 docs/VERSION
VERSION="$(dpkg-deb -f "$SRC" Version)"
VERSION="${VERSION%%+linux.*}"
case "$ARCH" in
    amd64) MULTIARCH=x86_64-linux-gnu ;;
    arm64) MULTIARCH=aarch64-linux-gnu ;;
    *) echo "不认识的架构: $ARCH" >&2; exit 2 ;;
esac

T="$(mktemp -d)"
trap 'rm -rf "$T"' EXIT
dpkg-deb -R "$SRC" "$T/old"
O="$T/old"
N="$T/new"
APP="$N/opt/apps/$APPID"
mkdir -p "$APP/files/lib" "$APP/entries/applications" "$APP/entries/icons/hicolor" "$N/usr/lib/$MULTIARCH/fcitx5" "$N/DEBIAN"

# 1. 服务 / 设置程序 / 词库 → files/
cp -a "$O/usr/lib/windinput/." "$APP/files/"
# 2. addon → files/lib/，系统目录里留一条包内符号链接
mv "$O/usr/lib/$MULTIARCH/fcitx5/libwindinput.so" "$APP/files/lib/libwindinput.so"
ln -s "/opt/apps/$APPID/files/lib/libwindinput.so" "$N/usr/lib/$MULTIARCH/fcitx5/libwindinput.so"
# 3. addon 写死的 /usr/lib/windinput/… 路径
ln -s "/opt/apps/$APPID/files" "$N/usr/lib/windinput"

# 4. 桌面入口与应用图标 → entries/（Exec 改指向 /opt/apps）
for d in windinput-setting windinput-import; do
    sed "s#^Exec=/usr/lib/windinput/#Exec=/opt/apps/$APPID/files/#" \
        "$O/usr/share/applications/$d.desktop" >"$APP/entries/applications/$d.desktop"
done
for s in "$O"/usr/share/icons/hicolor/*/apps/windinput.png; do
    size="$(basename "$(dirname "$(dirname "$s")")")"
    install -Dm644 "$s" "$APP/entries/icons/hicolor/$size/apps/windinput.png"
done

# 5. 必须留在系统目录的集成文件：原样搬过去（排除已处理的桌面入口与应用图标）
mkdir -p "$N/usr/share"
tar -C "$O/usr/share" --exclude='./applications' --exclude='./icons/hicolor/*/apps/windinput.png' -cf - . \
    | tar -C "$N/usr/share" -xf -

# 6. info
cat >"$APP/info" <<INFO
{
    "appid": "$APPID",
    "name": "清风输入法",
    "version": "$VERSION",
    "arch": ["$ARCH"],
    "permissions": {
        "autostart": false,
        "notification": false,
        "trayicon": false,
        "clipboard": true,
        "account": false,
        "bluetooth": false,
        "camera": false,
        "audio_record": false,
        "installed_apps": false
    }
}
INFO

# 7. control：包名 = appid；与通用 windinput 包互斥（文件重叠）
{
    echo "Package: $APPID"
    echo "Version: $VERSION"
    echo "Architecture: $ARCH"
    dpkg-deb -f "$SRC" Maintainer | sed 's/^/Maintainer: /'
    echo "Section: utils"
    echo "Priority: optional"
    echo "Installed-Size: $(du -sk --apparent-size "$N" | cut -f1)"
    dpkg-deb -f "$SRC" Depends | sed 's/^/Depends: /'
    dpkg-deb -f "$SRC" Recommends | sed 's/^/Recommends: /'
    echo "Conflicts: windinput"
    echo "Replaces: windinput"
    echo "Homepage: https://windinput.com"
    echo "Description: 清风输入法 —— Fcitx5 输入法引擎"
    echo " 清风输入法的 Linux 版：Rust 服务负责输入逻辑与候选窗渲染，Fcitx5 addon 负责与应用对接，"
    echo " 另带图形设置程序（应用菜单「清风输入法设置」）。安装后在 Fcitx5 配置里添加「清风输入法」即可使用。"
} >"$N/DEBIAN/control"
cp -a "$O/DEBIAN/postinst" "$O/DEBIAN/postrm" "$N/DEBIAN/"

chmod -R go-w "$N"
mkdir -p "$OUT_DIR"
OUT="$OUT_DIR/${APPID}_${VERSION}_${ARCH}.deb"
dpkg-deb --root-owner-group --build "$N" "$OUT" >/dev/null
echo "[store-deb] $OUT"
