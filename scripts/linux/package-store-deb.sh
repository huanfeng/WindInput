#!/usr/bin/env bash
# 把已构建的通用 .deb 重打成 deepin / UOS 应用商店布局（只重排文件，不重新编译）。
#
#   scripts/linux/package-store-deb.sh [通用 deb]        # 缺省取 dist/linux 里最新的 $DEB_ARCH 包
#
# 环境变量：
#   DEB_ARCH 缺省取哪个架构的通用包：amd64（默认）| arm64。只在不给 [通用 deb] 时用到；
#            商店包的架构一律以源 deb 的 Architecture 为准
#   APPID    商店包名 / 应用 ID（默认 com.windinput.ime；上架后不可再改，否则用户无法覆盖升级）
#   OUT_DIR  产物目录（默认 <仓库>/dist/linux-store）
#
# 商店规范要点（设计与取舍见 docs/design/deepin-store.md）：
#   - 应用文件统一放 /opt/apps/<appid>/{info,files,entries}，entries 下的目录由商店映射到 /usr/share；
#   - 包内不带任何 maintainer 脚本（preinst/postinst/prerm/postrm）；
#   - 版本号四段纯数字（0.136.0 → 0.136.0.0），info 与 deb 的 Version 一致；
#   - 只有一个桌面入口 <appid>.desktop，图标按 <appid> 命名且只用商店支持的分辨率。
#
# 包内布局：
#   /opt/apps/<appid>/info
#   /opt/apps/<appid>/files/{wind_input,wind_input_sync,wind_setting,data/,lib/libwindinput.so}
#   /opt/apps/<appid>/entries/{applications,icons,mime,doc}/…      商店映射到 /usr/share/…
#   /usr/lib/windinput -> /opt/apps/<appid>/files                  addon 里写死了服务/设置程序的路径
#   /usr/lib/<multiarch>/fcitx5/libwindinput.so -> files/lib/…     Fcitx5 只扫描这个目录
#   /usr/share/fcitx5/{addon,inputmethod}/windinput.conf           Fcitx5 只读这里（entries 无映射）
#   /usr/share/X11/xkb/symbols/windinput                           Deepin 把输入法条目当键盘布局名（见该文件注释）
# 后三项在商店白名单之外，需官方认可；链接都在包内（dpkg 管理）。
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
APPID="${APPID:-com.windinput.ime}"
OUT_DIR="${OUT_DIR:-$REPO/dist/linux-store}"
DEB_ARCH="${DEB_ARCH:-amd64}"
SRC="${1:-$(ls -t "$REPO"/dist/linux/windinput_*_"$DEB_ARCH".deb 2>/dev/null | head -1)}"
[[ -f "$SRC" ]] || { echo "用法: package-store-deb.sh <通用 deb>（缺省取 dist/linux 最新 $DEB_ARCH 包，DEB_ARCH=arm64 取 arm64）" >&2; exit 1; }
[[ "$APPID" =~ ^[a-z][a-z0-9]*(\.[a-z][a-z0-9]*)+$ ]] || { echo "APPID 须为小写倒置域名: $APPID" >&2; exit 1; }

ARCH="$(dpkg-deb -f "$SRC" Architecture)"
case "$ARCH" in
    amd64) MULTIARCH=x86_64-linux-gnu ;;
    arm64) MULTIARCH=aarch64-linux-gnu ;;
    *) echo "不认识的架构: $ARCH" >&2; exit 2 ;;
esac

# 版本取自源 deb（去掉 +linux.<时间戳> 后缀），补成四段：MAJOR.MINOR.PATCH.BUILD
UPSTREAM="$(dpkg-deb -f "$SRC" Version)"
UPSTREAM="${UPSTREAM%%+linux.*}"
[[ "$UPSTREAM" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "商店只收正式版（x.y.z），当前是: $UPSTREAM" >&2; exit 1; }
VERSION="$UPSTREAM.0"

T="$(mktemp -d)"
trap 'rm -rf "$T"' EXIT
dpkg-deb -R "$SRC" "$T/old"
O="$T/old"
N="$T/new"
APP="$N/opt/apps/$APPID"
ENT="$APP/entries"
mkdir -p "$APP/files/lib" "$ENT"/{applications,icons/hicolor,mime/packages,doc/"$APPID"} \
    "$N/usr/lib/$MULTIARCH/fcitx5" "$N/usr/share/fcitx5"/{addon,inputmethod} "$N/usr/share/X11/xkb/symbols" "$N/DEBIAN"

# 1. 服务 / 设置程序 / 词库 → files/
cp -a "$O/usr/lib/windinput/." "$APP/files/"
# 2. addon → files/lib/，系统目录里留一条包内符号链接；addon 写死的 /usr/lib/windinput/… 同样用链接接回
mv "$O/usr/lib/$MULTIARCH/fcitx5/libwindinput.so" "$APP/files/lib/libwindinput.so"
ln -s "/opt/apps/$APPID/files/lib/libwindinput.so" "$N/usr/lib/$MULTIARCH/fcitx5/libwindinput.so"
ln -s "/opt/apps/$APPID/files" "$N/usr/lib/windinput"

# 3. 桌面入口：商店要求只有一个 <appid>.desktop。导入入口（包文件 / 主题包 / windinput:// 协议）
#    并进设置入口的 MimeType；%U 传来的 file:// 由设置程序还原成路径。
sed -e "s#^Exec=.*#Exec=/opt/apps/$APPID/files/wind_setting %U#" \
    -e "s#^Icon=.*#Icon=$APPID#" \
    -e "s#^Categories=.*#Categories=System;Settings;#" \
    -e "s#^MimeType=.*#MimeType=x-scheme-handler/windinput;application/x-windinput-package;application/x-windinput-theme;#" \
    "$O/usr/share/applications/windinput-setting.desktop" >"$ENT/applications/$APPID.desktop"

# 4. 图标：应用图标改以 appid 命名；商店只支持 16/24/32/48/128/256/512，其余尺寸（22、64）不带
ICONS="$O/usr/share/icons/hicolor"
for size in 16 24 32 48 128 256 512; do
    d="${size}x${size}"
    [[ -f "$ICONS/$d/apps/windinput.png" ]] && install -Dm644 "$ICONS/$d/apps/windinput.png" "$ENT/icons/hicolor/$d/apps/$APPID.png"
    # 托盘状态图标与 mime 图标：名字由 Fcitx5 / mime 数据库引用，保持原名
    for f in "$ICONS/$d"/apps/windinput-{zh,en,caps}.png "$ICONS/$d"/mimetypes/application-x-windinput-*.png; do
        [[ -f "$f" ]] || continue
        install -Dm644 "$f" "$ENT/icons/hicolor/$d/$(basename "$(dirname "$f")")/$(basename "$f")"
    done
done
for f in "$ICONS"/scalable/apps/windinput-*.svg "$ICONS"/scalable/mimetypes/*.svg; do
    [[ -f "$f" ]] && install -Dm644 "$f" "$ENT/icons/hicolor/scalable/$(basename "$(dirname "$f")")/$(basename "$f")"
done
[[ -f "$ENT/icons/hicolor/256x256/apps/$APPID.png" ]] || { echo "缺 256x256 应用图标" >&2; exit 1; }

# 5. mime / doc → entries（商店映射到 /usr/share/mime、/usr/share/doc）
install -Dm644 "$O/usr/share/mime/packages/windinput.xml" "$ENT/mime/packages/windinput.xml"
install -Dm644 "$O/usr/share/doc/windinput/README.md" "$ENT/doc/$APPID/README.md"

# 6. Fcitx5 配置与 xkb 布局：entries 没有这两处的映射，只能放系统目录
install -Dm644 "$O/usr/share/fcitx5/addon/windinput.conf" "$N/usr/share/fcitx5/addon/windinput.conf"
sed "s#^Icon=.*#Icon=$APPID#" "$O/usr/share/fcitx5/inputmethod/windinput.conf" >"$N/usr/share/fcitx5/inputmethod/windinput.conf"
install -Dm644 "$O/usr/share/X11/xkb/symbols/windinput" "$N/usr/share/X11/xkb/symbols/windinput"
# GNOME Shell 扩展只服务 GNOME，deepin 用不到，商店包不带

# 7. info
cat >"$APP/info" <<INFO
{
    "appid": "$APPID",
    "name": "清风输入法",
    "version": "$VERSION",
    "arch": ["$ARCH"],
    "permissions": {
        "autostart": false,
        "notification": false,
        "trayicon": true,
        "clipboard": true,
        "account": false,
        "bluetooth": false,
        "camera": false,
        "audio_record": false,
        "installed_apps": false
    }
}
INFO

# 8. control：包名 = appid；与通用 windinput 包互斥（文件重叠）。不带任何 maintainer 脚本
{
    echo "Package: $APPID"
    echo "Version: $VERSION"
    echo "Architecture: $ARCH"
    echo "Maintainer: $(dpkg-deb -f "$SRC" Maintainer)"
    echo "Section: utils"
    echo "Priority: optional"
    echo "Installed-Size: $(du -sk --apparent-size "$N" | cut -f1)"
    echo "Depends: $(dpkg-deb -f "$SRC" Depends)"
    echo "Recommends: $(dpkg-deb -f "$SRC" Recommends)"
    echo "Conflicts: windinput"
    echo "Replaces: windinput"
    echo "Homepage: https://windinput.com"
    echo "Description: 清风输入法 —— Fcitx5 输入法引擎"
    echo " 清风输入法的 Linux 版：Rust 服务负责输入逻辑与候选窗渲染，Fcitx5 addon 负责与应用对接，"
    echo " 另带图形设置程序（应用菜单「清风输入法设置」）。安装后在 Fcitx5 配置里添加「清风输入法」即可使用。"
} >"$N/DEBIAN/control"

# 商店解析器按传统 gzip 读 control/data，dpkg 默认的 zstd 会报「没有解析到 control 文件」
chmod -R go-w "$N"
mkdir -p "$OUT_DIR"
OUT="$OUT_DIR/${APPID}_${VERSION}_${ARCH}.deb"
dpkg-deb -Zgzip --root-owner-group --build "$N" "$OUT" >/dev/null
echo "[store-deb] $OUT"
