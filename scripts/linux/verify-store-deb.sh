#!/usr/bin/env bash
# 核对 package-store-deb.sh 的产物是否符合 deepin / UOS 应用商店规范（打包规范 + 审核规范）。
#
#   scripts/linux/verify-store-deb.sh <store deb>
#
# 硬失败：包内有 maintainer 脚本、版本/appid/info 不一致、入口或图标不合规、文件权限不合规、
#         写了商店禁止的目录。
# 告警（不失败）：已知落在白名单之外、需要官方认可的路径（Fcitx5 addon 与 xkb 布局），
#         每次运行都列出来，避免被遗忘。
set -euo pipefail

DEB="${1:?用法: verify-store-deb.sh <store deb>}"
[[ -f "$DEB" ]] || { echo "找不到 $DEB" >&2; exit 1; }

fail=0
bad()  { echo "  ✗ $*" >&2; fail=1; }
ok()   { echo "  ✓ $*"; }
warn() { echo "  ! $*"; }

T="$(mktemp -d)"
trap 'rm -rf "$T"' EXIT
dpkg-deb -R "$DEB" "$T/r"
R="$T/r"

echo "== $DEB"
APPID="$(dpkg-deb -f "$DEB" Package)"
VER="$(dpkg-deb -f "$DEB" Version)"
ARCH="$(dpkg-deb -f "$DEB" Architecture)"

# 1. 标识与版本
[[ "$APPID" =~ ^[a-z][a-z0-9]*(\.[a-z][a-z0-9]*)+$ ]] && ok "appid = $APPID（小写倒置域名）" || bad "appid 不是小写倒置域名: $APPID"
[[ "$VER" =~ ^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$ ]] && ok "版本 $VER（四段纯数字）" || bad "版本须为 MAJOR.MINOR.PATCH.BUILD 纯数字: $VER"

# 2. 不得有 maintainer 脚本
scripts="$(find "$R/DEBIAN" -maxdepth 1 -type f \( -name preinst -o -name postinst -o -name prerm -o -name postrm \) -printf '%f ')"
[[ -z "$scripts" ]] && ok "无 maintainer 脚本" || bad "包内有 maintainer 脚本: $scripts"

# 3. info
INFO="$R/opt/apps/$APPID/info"
if [[ -f "$INFO" ]]; then
    python3 - "$INFO" "$APPID" "$VER" "$ARCH" <<'PY' && ok "info 合法且与 deb 一致" || bad "info 不合规（见上）"
import json, sys
path, appid, ver, arch = sys.argv[1:]
d = json.load(open(path, encoding="utf-8"))
errs = []
if d.get("appid") != appid: errs.append(f"appid {d.get('appid')} != {appid}")
if d.get("version") != ver: errs.append(f"version {d.get('version')} != {ver}")
if d.get("arch") != [arch]: errs.append(f"arch {d.get('arch')} != [{arch}]")
want = {"autostart","notification","trayicon","clipboard","account","bluetooth","camera","audio_record","installed_apps"}
p = d.get("permissions", {})
if set(p) != want: errs.append(f"permissions 字段集不对: {sorted(set(p) ^ want)}")
if not all(isinstance(v, bool) for v in p.values()): errs.append("permissions 取值须为 true/false")
if errs:
    print("\n".join("    " + e for e in errs), file=sys.stderr); sys.exit(1)
PY
else
    bad "缺 $INFO"
fi

# 4. 桌面入口：只有一个，名字 = appid，UTF-8，Exec / Icon 指向本应用
APPS="$R/opt/apps/$APPID/entries/applications"
n="$(find "$APPS" -name '*.desktop' 2>/dev/null | wc -l)"
[[ "$n" = 1 && -f "$APPS/$APPID.desktop" ]] && ok "唯一桌面入口 $APPID.desktop" || bad "桌面入口须恰好一个且名为 $APPID.desktop（现有 $n 个）"
if [[ -f "$APPS/$APPID.desktop" ]]; then
    D="$APPS/$APPID.desktop"
    iconv -f UTF-8 -t UTF-8 "$D" >/dev/null 2>&1 && ok "desktop 为 UTF-8" || bad "desktop 不是 UTF-8"
    grep -q "^Exec=/opt/apps/$APPID/files/" "$D" && ok "Exec 指向 /opt/apps/$APPID/files/" || bad "Exec 须指向 /opt/apps/$APPID/files/"
    grep -q "^Icon=$APPID\$" "$D" && ok "Icon = $APPID" || bad "Icon 须为 $APPID"
    for k in Name Type Terminal StartupNotify; do grep -q "^$k=" "$D" || bad "desktop 缺必填字段 $k"; done
fi

# 5. 图标：应用图标按 appid 命名，位图只用商店支持的分辨率
ICO="$R/opt/apps/$APPID/entries/icons/hicolor"
[[ -f "$ICO/256x256/apps/$APPID.png" ]] && ok "有 256x256 应用图标" || bad "缺 256x256 应用图标"
badsz="$(find "$ICO" -mindepth 1 -maxdepth 1 -type d ! -name scalable -printf '%f\n' | grep -v -x -E '(16x16|24x24|32x32|48x48|128x128|256x256|512x512)' || true)"
[[ -z "$badsz" ]] && ok "位图分辨率都在支持范围" || bad "不支持的图标分辨率: $(echo "$badsz" | tr '\n' ' ')"

# 6. 文件权限：root:root、无 suid/sgid、其他人不可写
bits="$(find "$R" -path "$R/DEBIAN" -prune -o \( -perm /6000 -o -perm /022 \) ! -type l -print | head -5)"
[[ -z "$bits" ]] && ok "无 suid/sgid，无 group/other 可写" || bad "权限不合规: $bits"
nonroot="$(dpkg-deb -c "$DEB" | awk '{print $2}' | grep -v -x 'root/root' | head -1 || true)"
[[ -z "$nonroot" ]] && ok "属主属组均为 root:root" || bad "存在非 root:root 的文件"

# 7. 安装目录：只能在 /opt/apps/<appid>、白名单的 /usr/share/{applications,icons}，以及下面登记的待认可项
unexpected=0
while IFS= read -r p; do
    case "$p" in
        opt/apps/"$APPID"|opt/apps/"$APPID"/*|opt|opt/apps) ;;
        usr|usr/lib|usr/share) ;;
        usr/lib/windinput|usr/lib/*/fcitx5|usr/lib/*/fcitx5/libwindinput.so|usr/lib/*-linux-gnu) ;;
        usr/share/fcitx5|usr/share/fcitx5/*) ;;
        usr/share/X11|usr/share/X11/xkb|usr/share/X11/xkb/symbols|usr/share/X11/xkb/symbols/windinput) ;;
        etc/*|var/*|usr/local/*|usr/share/ca-certificates/*) bad "禁止写入: $p"; unexpected=1 ;;
        *) bad "白名单之外的路径: $p"; unexpected=1 ;;
    esac
done < <(find "$R" -path "$R/DEBIAN" -prune -o -mindepth 1 -print | sed "s#^$R/##")
[[ "$unexpected" = 0 ]] && ok "安装路径均在已知范围内"
warn "待官方认可（不在商店白名单内，搜狗输入法同样如此）："
warn "  /usr/lib/<multiarch>/fcitx5/libwindinput.so   Fcitx5 只扫描此目录"
warn "  /usr/lib/windinput                            addon 写死的服务/设置程序路径"
warn "  /usr/share/fcitx5/{addon,inputmethod}         Fcitx5 只读此处，entries 无映射"
warn "  /usr/share/X11/xkb/symbols/windinput          Deepin 把输入法条目当键盘布局名"

# 8. 链接必须是包内链接且指向 /opt/apps/<appid>
while IFS= read -r l; do
    t="$(readlink "$l")"
    [[ "$t" == /opt/apps/"$APPID"/* ]] || bad "链接 ${l#"$R"} 指向包外: $t"
done < <(find "$R" -type l)

[[ "$fail" = 0 ]] && echo "通过" || { echo "未通过" >&2; exit 1; }
