#!/usr/bin/env bash
# WindInput 发版编排 (Linux 侧) —— docs/design/release-from-linux.md 第 4~8 节的固化。
#
#   ./scripts/release.sh status                  只读: 四仓状态一览
#   ./scripts/release.sh check                   预检: 四仓 / gh / 编译机 / 签名会话
#   ./scripts/release.sh push <版本|patch|minor> [--force]
#                                             四仓按序打 tag 并推送 (主仓最后)
#                                             --force 覆盖同名 tag (仅限草稿 Release)
#   ./scripts/release.sh wait [版本]             等 release.yml 跑完
#   ./scripts/release.sh sign-draft [版本]       拉 CI 中转产物 → 编译机签名 → 回传 → 上传
#   ./scripts/release.sh auto-sign [版本]        等 CI 跑完再自动接 sign-draft (挂机, 不用守着)
#   ./scripts/release.sh upload [版本]           只做上传+摘横幅+校验 (签名产物已在 dist/ 时)
#   ./scripts/release.sh withdraw-beta <版本>    撤回坏 beta (预发布改回草稿 → 清 R2 清单与包 → 等文档仓 PR)
#
# ── 为什么签名段要「拆开跑」, 而不是在编译机上直接调 release.ps1 sign-draft ──────────
# release.ps1 的 Invoke-SignDraft 已经把「拉产物 → unstage → sign → 上传 → 摘横幅」串成
# 了一条, 可它每一步都要 gh, 而编译机上没有 gh (实测 `Get-Command gh.exe` 为空)。给编译机
# 装 gh 就得在那台机器上再放一份 GitHub 登录凭据, 故这边按能力把流程劈成两侧:
#     Linux 侧 (有 gh):     拉 CI 产物、上传 Release、改正文、端到端校验
#     编译机   (有 signtool): 只做 unstage + sign 8s/9s + verify-sign + 时间戳验证
#
# ⚠️ 代价: 签名段的编排因此在 release.ps1 与本文件各有一份。改动 release.ps1 的
#    Invoke-SignDraft 时请同步本文件的 do_sign_draft —— 尤其是「签名夹在打包中间」
#    (不能对成品补签外壳) 与「摘横幅认特征串」这两条, 错了都不报错。
#
# ── 本机不编译任何东西 ──────────────────────────────────────────────────────────
# 发布产物一律来自 CI 的中转产物。Linux 上的 cargo-xwin/clang 产物在加固宿主里 COM 激活
# 失败 (6dbc8595), dev.sh stage 的 check_native_msvc 闸门也会在出口拦下它们。

set -o pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PRODUCT_ROOT="$(dirname "$SCRIPT_DIR")"
WORK_ROOT="$(dirname "$PRODUCT_ROOT")"
DIST_DIR="$PRODUCT_ROOT/dist"
VERSION_FILE="$PRODUCT_ROOT/docs/VERSION"
GH_REPO="huanfeng/WindInput"

# ⚠️ 关掉 gh 的 pager。gh 在 stdout 是 tty 时会把长输出塞进 $PAGER(本机是 less), 于是菜单里
#    跑到 `gh run view --json jobs` 这类多行输出的地方会停下来等人按 q —— 脚本看着像卡死,
#    而 auto-sign 挂机时根本没人按, 整条链就停在那里。
#    ★ 这个坑只在【交互菜单】里露头: 用管道或后台跑时 stdout 不是 tty, gh 不启用 pager,
#      所以先前那些测试一次都没碰到。实测判据: 伪终端下不设它, gh 输出里会出现 \e[?1049h
#      (less 切到备用屏幕) 且进程挂住不退; 设 cat 后退出码 0、内容直接打全。
export GH_PAGER=cat

# ---------- 颜色 / 输出 (与 dev.sh 逐字一致) ----------
# 刻意不抽成 lib/ui.sh: dev.sh 是本仓改动最频繁的文件之一, 为四个 printf 去动它,
# 换来的合并冲突风险大于这点重复的代价。
if [ -t 1 ]; then
    C_CYAN='\033[36m'; C_YELLOW='\033[33m'; C_GREEN='\033[32m'
    C_RED='\033[31m'; C_GRAY='\033[90m'; C_RESET='\033[0m'
else
    C_CYAN=''; C_YELLOW=''; C_GREEN=''; C_RED=''; C_GRAY=''; C_RESET=''
fi
say()  { printf '%b%b%b\n' "$C_GREEN" "$1" "$C_RESET"; }
warn() { printf '%b%b%b\n' "$C_YELLOW" "$1" "$C_RESET"; }
err()  { printf '%b%b%b\n' "$C_RED" "$1" "$C_RESET"; }
gray() { printf '%b%b%b\n' "$C_GRAY" "$1" "$C_RESET"; }
cyan() { printf '%b%b%b\n' "$C_CYAN" "$1" "$C_RESET"; }
fsize() { ls -lh "$1" 2>/dev/null | awk '{print $5}'; }

# ---------- 编译机通道 ----------
# rbuild_ps / rbuild_scp / rbuild_lock 全部复用 dev.sh 那条路: 脚本经 UTF-16LE+base64
# 以 -EncodedCommand 传入, 从根上消掉 bash/ssh/PowerShell 三层引号 —— 正是
# release-from-linux.md 第 7 节「实测连踩两次转义坑」说的那个坑。
# 锁与 remote-build.ps1 用同一个锁文件, 所以签名期间编译机上的构建会排队而不是对撞。
[ -f "$SCRIPT_DIR/build.local" ] && . "$SCRIPT_DIR/build.local"
. "$SCRIPT_DIR/lib/remote-build.sh"

# ---------- 参与发布的仓库 ----------
# 顺序即执行顺序: 依赖在前, 主仓最后。第二列 = 是否打版本 tag。
#
# ★ 主仓为什么必须最后: 推 WindInput 的 v* tag 会【立刻】触发 release.yml, 而该 workflow
#   用 actions/checkout 拉附属仓时没有指定 ref, 取的是各自默认分支的最新提交。附属仓没先
#   到位, CI 就会拿旧代码构建出错误的发布包 —— 且全程不报错。
#
# ★ wind-ui-rust 不在此列: 四个下游都按 crates.io 版本号依赖 windui, 它自有版本线与发布流程
#   (见 AGENTS.md「windui 按 crates.io 版本号依赖」), 产品发版不再碰它。
#
# ⚠️ 与 release.ps1 的 $Repos 逐条对齐, 改一处要改两处。
RELEASE_REPOS=(
    "wind-setting:tag"
    "wind-portable:tag"
    "wind-installer:tag"
    "WindInput:tag"
)
MAIN_REPO="WindInput"

# ---------- 目标分支: 从 repo manifest 读 default revision ----------
manifest_branch() {
    local m="$WORK_ROOT/.repo/manifests/default.xml" rev
    [ -f "$m" ] || { echo main; return 0; }
    rev="$(sed -n 's#.*<default[^>]*revision="\([^"]*\)".*#\1#p' "$m" | head -1)"
    rev="${rev#refs/heads/}"
    echo "${rev:-main}"
}

# ---------- 版本号 ----------
# tag 是版本的唯一真源 (CI 用 GITHUB_REF_NAME 覆盖 docs/VERSION), 所以「当前版本」要问
# 远端的 tag; docs/VERSION 由 push 在打 tag 前提交为同一版本 (Nix 打包读它), 别手改。
latest_remote_version() {
    git -C "$PRODUCT_ROOT" ls-remote --tags --refs origin 'v*' 2>/dev/null \
        | sed 's#.*refs/tags/v##' \
        | while read -r v; do if valid_version "$v"; then printf '%s\n' "$v"; fi; done \
        | semver_sort | tail -1
}

# 最新正式版 (不含预发布), 取远端 tag; 没有则输出空。
latest_remote_stable_version() {
    git -C "$PRODUCT_ROOT" ls-remote --tags --refs origin 'v*' 2>/dev/null \
        | sed 's#.*refs/tags/v##' \
        | while read -r v; do if valid_version "$v" && [[ "$v" != *-* ]]; then printf '%s\n' "$v"; fi; done \
        | semver_sort | tail -1
}

# 预发布 x.y.z-<pre> 的基号 x.y.z 必须严格大于最新正式版 (stable 为空则不限制)。
# 否则 beta 通道会把低于 / 等于正式版的 beta 推给用户。正式版与转正不经此检查。
check_prerelease_base() {
    local v="$1" stable="$2" base
    [[ "$v" == *-* ]] || return 0
    [ -n "$stable" ] || return 0
    base="${v%%-*}"
    if [ "$base" = "$stable" ] || [ "$(printf '%s\n%s\n' "$stable" "$base" | semver_sort | tail -1)" != "$base" ]; then
        err "预发布 $v 的基号 $base 必须大于最新正式版 $stable (例如 beta 应发 ${stable%.*}.$(( ${stable##*.} + 1 ))-beta.N 或更高)"
        return 1
    fi
}

# 版本号升序 (每行一个)。预发布排在同号正式版之前: 0.127.0-beta.2 < 0.127.0-beta.10 < 0.127.0。
semver_sort() {
    awk '{ core = $0; pre = ""; i = index($0, "-")
           if (i) { core = substr($0, 1, i - 1); pre = substr($0, i + 1) }
           split(core, n, ".")
           printf "%s\t%s\t%s\t%d\t%s\t%s\n", n[1], n[2], n[3], (pre == "" ? 1 : 0), pre, $0 }' \
        | sort -t "$(printf '\t')" -k1,1n -k2,2n -k3,3n -k4,4n -k5,5V | cut -f6
}

# 预发布 (x.y.z-…) 的下一个版本是它的正式版 x.y.z, patch / minor 都一样——beta 之后要发的
# 就是那个号。⚠️ 与 release.ps1 的 Step-Version 同算法。
bump_version() {
    local cur="$1" kind="$2" a b c
    case "$kind" in patch|minor) ;; *) err "未知的 bump 方式: $kind"; return 1 ;; esac
    if [[ "$cur" == *-* ]]; then
        printf '%s\n' "${cur%%-*}"
        return 0
    fi
    IFS=. read -r a b c <<<"$cur"
    case "$kind" in
        patch) c=$((c + 1)) ;;
        minor) b=$((b + 1)); c=0 ;;
    esac
    printf '%s.%s.%s\n' "$a" "$b" "$c"
}

valid_version() { [[ "$1" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z]+(\.[0-9A-Za-z]+)*)?$ ]]; }

# bump 的基准版本。以远端最新 tag 为准 (tag 是版本真源); 但本机 docs/VERSION 更大时取它
# —— 那说明有人手工提前 bump 过, 拿远端 tag 做基准会让版本号往回退。
#
# ⚠️ 与 release.ps1 的 Show-Menu 是同一套算法, 必须保持一致: 同一个仓库在 Linux 和 Windows
#    上点「发布 Patch」要得出同一个版本号, 否则两台机器发出来的号会岔开。
bump_base() {
    local remote file
    remote="$(latest_remote_version)"
    file="$(tr -d '[:space:]' < "$VERSION_FILE" 2>/dev/null)"
    valid_version "$file" || file=""
    [ -n "$remote" ] || { printf '%s\n' "${file:-0.0.0}"; return 0; }
    [ -n "$file" ]   || { printf '%s\n' "$remote"; return 0; }
    printf '%s\n%s\n' "$remote" "$file" | semver_sort | tail -1
}

# 解析「版本参数」: 显式版本号 / patch / minor / 留空(取远端最新, 用于 wait 等只读场景)。
resolve_version() {
    local arg="${1:-}" cur
    case "$arg" in
        "")            latest_remote_version ;;
        patch|minor)   cur="$(bump_base)"
                       [ -n "$cur" ] || { err "取不到基准版本, 无法 $arg bump"; return 1; }
                       bump_version "$cur" "$arg" ;;
        *)             valid_version "$arg" || { err "版本号格式应为 x.y.z 或 x.y.z-beta.N (不带 v): $arg"; return 1; }
                       printf '%s\n' "$arg" ;;
    esac
}

# 确认点。AUTO_YES=1 (auto-sign 挂机模式) 时自动通过。
# ⚠️ 只有「继续做下去」这类确认走这里。涉及会白扣云签名配额、需要人判断的岔路不要塞进来
#    —— 那种在 do_sign_draft 里按 AUTO_YES 单独选了一条更省的路, 而不是闷头 yes。
AUTO_YES=0
confirm() {
    local prompt="$1" default="${2:-n}" ans hint
    if [ "$default" = y ]; then hint="[Y/n]"; else hint="[y/N]"; fi
    if [ "$AUTO_YES" = 1 ]; then
        gray "  $prompt $hint  → (挂机模式) 自动确认"
        return 0
    fi
    if [ ! -t 0 ]; then
        err "  当前不是交互式终端, 无法确认: $prompt"
        return 1
    fi
    read -r -p "  $prompt $hint " ans
    ans="$(printf '%s' "$ans" | tr '[:upper:]' '[:lower:]' | tr -d '[:space:]')"
    case "$ans" in
        "")    [ "$default" = y ] ;;
        y|yes) return 0 ;;
        *)     return 1 ;;
    esac
}

require_gh() {
    command -v gh >/dev/null 2>&1 || { err "未安装 gh (GitHub CLI)"; return 1; }
    gh auth status >/dev/null 2>&1 || { err "gh 未登录: 先跑 gh auth login"; return 1; }
    return 0
}

# ============================================================================
# status / check —— 第 4 节: 发版前置检查
# ============================================================================
# 逐仓返回: 0=就绪 1=硬失败(游离 HEAD / 分支不对 / 仓不存在) 2=有需人工判断的情况
repo_state() {
    local name="$1" br="$2" d="$WORK_ROOT/$1" cur dirty ahead behind soft=0
    if [ ! -e "$d/.git" ]; then
        err "  ✗ $name  仓库不存在: $d"; return 1
    fi
    # ⛔ 游离 HEAD: repo sync 之后的常态。此时推送等同盲推, 绝不能发版。
    cur="$(git -C "$d" symbolic-ref --short -q HEAD)"
    if [ -z "$cur" ]; then
        err "  ✗ $name  处于游离 HEAD —— 此状态下不能发版"
        gray "      git -C $d checkout $br"
        return 1
    fi
    if [ "$cur" != "$br" ]; then
        err "  ✗ $name  在 $cur, 目标分支是 $br"
        return 1
    fi
    ahead="$(git -C "$d" rev-list --count "origin/$br..HEAD" 2>/dev/null || echo '?')"
    behind="$(git -C "$d" rev-list --count "HEAD..origin/$br" 2>/dev/null || echo '?')"
    dirty="$(git -C "$d" status --porcelain 2>/dev/null | wc -l)"

    printf '  %b%-16s%b %s' "$C_CYAN" "$name" "$C_RESET" "$cur"
    [ "$ahead"  != 0 ] && printf ' %bahead %s%b'  "$C_YELLOW" "$ahead" "$C_RESET"
    [ "$behind" != 0 ] && printf ' %bbehind %s%b' "$C_YELLOW" "$behind" "$C_RESET"
    [ "$dirty"  != 0 ] && printf ' %b未提交 %s 个文件%b' "$C_YELLOW" "$dirty" "$C_RESET"
    [ "$ahead" = 0 ] && [ "$behind" = 0 ] && [ "$dirty" = 0 ] && printf ' %b干净%b' "$C_GRAY" "$C_RESET"
    printf '\n'

    # ★ 本工作区常有并发会话。ahead 的提交未必是你的, 把别人未完成的工作 tag 进发版
    #   是不可逆的 —— 所以这里只提示, 由人来判断, 不自动放行也不自动拦死。
    if [ "$ahead" != 0 ] && [ "$ahead" != '?' ]; then
        warn "      ⚠️ 有 $ahead 个未推送提交 —— 先确认它们是不是你的 (本工作区常有并发会话)"
        gray "         git -C $d log --oneline origin/$br..HEAD"
        soft=1
    fi
    if [ "$dirty" != 0 ]; then
        warn "      ⚠️ 工作区有未提交改动 —— 它们不会进入本次发版"
        soft=1
    fi
    [ "$soft" = 1 ] && return 2
    return 0
}

do_status() {
    local br r name rc=0 st
    br="$(manifest_branch)"
    cyan "\n四仓状态 (目标分支: $br)"
    for r in "${RELEASE_REPOS[@]}"; do
        name="${r%%:*}"
        repo_state "$name" "$br"; st=$?
        [ "$st" = 1 ] && rc=1
    done
    gray "\n  本机 docs/VERSION: $(tr -d '[:space:]' < "$VERSION_FILE" 2>/dev/null || echo '?')  (开发占位, 不是发版真源)"
    gray "  远端最新 tag:      v$(latest_remote_version)"
    return $rc
}

do_check() {
    local rc=0 soft=0 br r name st out
    br="$(manifest_branch)"

    cyan "\n[1/4] 四仓状态 (目标分支: $br)"
    gray "  先 fetch 一遍, 否则 ahead/behind 是拿过期的 remote-tracking ref 算的"
    for r in "${RELEASE_REPOS[@]}"; do
        name="${r%%:*}"
        [ -e "$WORK_ROOT/$name/.git" ] && git -C "$WORK_ROOT/$name" fetch --quiet origin 2>/dev/null
    done
    for r in "${RELEASE_REPOS[@]}"; do
        name="${r%%:*}"
        repo_state "$name" "$br"; st=$?
        [ "$st" = 1 ] && rc=1
        [ "$st" = 2 ] && soft=1
    done

    cyan "\n[2/4] gh 登录"
    if require_gh; then
        gray "  $(gh auth status 2>&1 | grep -i 'Logged in' | head -1 | sed 's/^ *//')"
        say  "  ✓ 可用"
    else
        rc=1
    fi

    cyan "\n[3/4] 编译机可达 ($WIND_BUILD_REMOTE)"
    if rbuild_require_ready "release.sh check" >/dev/null 2>&1; then
        out="$(rbuild_ps "hostname" 2>&1 | tr -d '\r' | tail -1)"
        if [ -n "$out" ]; then say "  ✓ $out"; else err "  ✗ 连不上"; rc=1; fi
    else
        err "  ✗ 未配置 scripts/build.local (WIND_BUILD_REMOTE / WIND_BUILD_ROOT)"
        rc=1
    fi

    cyan "\n[4/4] 云签名会话"
    gray "  ★ 时序: 签名会话只活 2 小时, CI 约 20 分钟 —— 先在编译机桌面登录会话再触发发版,"
    gray "    这样 CI 跑完时会话仍有效。"
    gray "  ⚠️ HasPrivateKey=True 不是判据 (会话没建立时它照样为 True), 只认下面这段的结论。"
    if [ -n "$WIND_BUILD_ROOT" ]; then
        rbuild_ps "Set-Location '$WIND_BUILD_ROOT'; .\\scripts\\dev.ps1 sign-status" 2>&1 | tr -d '\r'
        if [ "${PIPESTATUS[0]}" != 0 ]; then
            warn "  ⚠️ 签名会话不可用 —— 打 tag 前先去编译机桌面登录 (手机二次验证)"
            soft=1
        fi
    fi

    printf '\n'
    if [ "$rc" != 0 ]; then
        err "预检未通过 —— 上面标 ✗ 的项必须先解决。"
        return 1
    fi
    if [ "$soft" = 1 ]; then
        warn "预检通过, 但有需要你亲自判断的项 (见上面 ⚠️)。"
        return 0
    fi
    say "预检全部通过。下一步: ./scripts/release.sh push <版本|patch|minor>"
    return 0
}

# ============================================================================
# push —— 第 5 节: 四仓按序打 tag 并推送
# ============================================================================

# `--force` 重发前的把关: 目标版本的 Release 必须还是草稿, 或者根本还没有。
#
# ⛔ 覆盖【已发布】版本的 tag = 同一个版本号先后指向两份不同的代码。这比覆盖资产更狠 ——
#    已下载的用户手上那份与仓库对不上, R2 的 latest.json 仍按旧 hash 分发, 而且事后连
#    「这个版本到底是哪份代码」都无从追溯。要改就换个号, tag 是廉价的。
release_overwritable() {
    local tag="$1" out
    if out="$(gh release view "$tag" -R "$GH_REPO" --json isDraft -q .isDraft 2>/dev/null)"; then
        if [ "$out" = true ]; then
            gray "  $tag 的 Release 还是草稿, 可以覆盖"
            return 0
        fi
        err "  ✗ $tag 已经【发布】, 拒绝 --force 重发。"
        err "     同一个版本号会指向两份代码: 已下载用户的包与仓库对不上, R2 的"
        err "     latest.json 也仍按旧 hash 分发。请改用新版本号。"
        return 1
    fi
    gray "  远端还没有 $tag 的 Release (首次发这个号)"
    return 0
}

# 打 tag 前把主仓 docs/VERSION 提交为目标版本, 让 tag 落在这个提交上。
# CI 以 tag 名为准, 但 Nix 打包 (flake.nix) 直接读 docs/VERSION, 不提交就会永远落后。
# --only 只收这一个文件, 暂存区里别人的改动原样不动。
commit_version_file() {
    local v="$1" cur
    cur="$(tr -d '[:space:]' < "$VERSION_FILE" 2>/dev/null)"
    [ "$cur" = "$v" ] && { gray "  docs/VERSION 已是 $v, 无需提交"; return 0; }
    printf '%s\n' "$v" > "$VERSION_FILE"
    git -C "$PRODUCT_ROOT" commit -q --only -m "chore(version): docs/VERSION 置为 $v" -- docs/VERSION \
        || { err "  ✗ 提交 docs/VERSION 失败"; return 1; }
    say "  ✓ docs/VERSION $cur → $v 已提交"
}

# $2 = 1 时 --force: 覆盖已存在的同名 tag (本地 -f + 远端 --force)。
do_push() {
    local v="$1" force="${2:-0}" br tag name mode d done_list=() main_tag_kept=0
    br="$(manifest_branch)"
    tag="v$v"

    check_prerelease_base "$v" "$(latest_remote_stable_version)" || return 1

    cyan "\n准备发布 $tag  (目标分支: $br)"

    if [ "$force" = 1 ]; then
        warn "  --force: 已存在的 $tag 会被覆盖 (本地 -f + 远端 --force)"
        require_gh || return 1
        release_overwritable "$tag" || return 1
    else
        # 先把「tag 已存在」查干净。tag 顺序一旦推错, 删远端 tag 的代价远高于换个版本号
        # 重发 (见 release-from-linux.md 第 9 节), 所以宁可在动手前多查一轮。
        local existing=0
        for r in "${RELEASE_REPOS[@]}"; do
            name="${r%%:*}"; mode="${r##*:}"; d="$WORK_ROOT/$name"
            [ "$mode" = tag ] || continue
            if git -C "$d" rev-parse -q --verify "refs/tags/$tag" >/dev/null; then
                err "  ✗ $name 本地已有 tag $tag"; existing=1
            elif [ -n "$(git -C "$d" ls-remote --tags origin "refs/tags/$tag" 2>/dev/null)" ]; then
                err "  ✗ $name 远端已有 tag $tag"; existing=1
            fi
        done
        if [ "$existing" = 1 ]; then
            gray "     重发同一个版本号请加 --force (仅当该版本的 Release 还是草稿)"
            return 1
        fi
        say "  ✓ 四仓均无 $tag, 可以发布"
    fi

    printf '\n'
    warn "即将按下面的顺序推送 —— 主仓的 tag 一到远端就会【立刻】触发 CI 构建:"
    for r in "${RELEASE_REPOS[@]}"; do
        name="${r%%:*}"; mode="${r##*:}"
        if [ "$name" = "$MAIN_REPO" ]; then gray "    $name  → 提交 docs/VERSION=$v, push $br + tag $tag"
        elif [ "$mode" = tag ]; then gray "    $name  → push $br + tag $tag"
        else                       gray "    $name  → 只 push $br (自有版本线, 不打本产品的 tag)"; fi
    done
    printf '\n'
    local what="确认发布 $tag ?"
    [ "$force" = 1 ] && what="确认 force 重发 $tag (覆盖远端同名 tag) ?"
    confirm "$what" n || { gray "已取消, 什么都没做。"; return 0; }

    for r in "${RELEASE_REPOS[@]}"; do
        name="${r%%:*}"; mode="${r##*:}"; d="$WORK_ROOT/$name"
        printf '\n'
        cyan "── $name ──"

        if [ "$name" = "$MAIN_REPO" ] && [ "$mode" = tag ]; then
            commit_version_file "$v" || { push_abort_hint "${done_list[@]}"; return 1; }
        fi

        # ⚠️ 仓库可能装有 pre-push hook (会跑 clippy + 全量测试), 推送会很慢。
        #    耐心等, 别用 --no-verify 绕过。
        gray "  push $br ... (仓内若有 pre-push hook 会跑测试, 可能要几分钟)"
        if ! git -C "$d" push origin "$br"; then
            err "  ✗ $name push 失败"
            push_abort_hint "${done_list[@]}"
            return 1
        fi

        if [ "$mode" = tag ]; then
            # ★ tag 已经指向本轮 HEAD 的仓直接跳过: 那种「覆盖」只是换个 tagger 时间戳,
            #   引用一个字节都不变, 不值得冒一次 force push 的险 (对齐 release.ps1)。
            #   ⚠️ 代价是它不产生新的 release.yml run —— 主仓命中时下面会专门提示。
            local tag_sha head_sha
            tag_sha="$(git -C "$d" rev-parse -q --verify "refs/tags/$tag^{commit}" 2>/dev/null)"
            head_sha="$(git -C "$d" rev-parse HEAD)"
            if [ -n "$tag_sha" ] && [ "$tag_sha" = "$head_sha" ]; then
                say "  ✓ $name  tag 已指向本轮 HEAD, 跳过打 tag"
                [ "$name" = "$MAIN_REPO" ] && main_tag_kept=1
                done_list+=("$name"); continue
            fi
            local tagargs=(tag -a "$tag" -m "Release $tag")
            local pushargs=(push origin "$tag")
            if [ "$force" = 1 ]; then tagargs=(tag -f -a "$tag" -m "Release $tag"); pushargs+=(--force); fi
            if ! git -C "$d" "${tagargs[@]}"; then
                err "  ✗ $name 打 tag 失败"; push_abort_hint "${done_list[@]}"; return 1
            fi
            if ! git -C "$d" "${pushargs[@]}"; then
                err "  ✗ $name push tag 失败 (本地 tag 已打, 可用 git -C $d tag -d $tag 撤掉)"
                push_abort_hint "${done_list[@]}"; return 1
            fi
            say "  ✓ $name  $br + $tag 已到远端"
        else
            say "  ✓ $name  $br 已到远端 (按设计不打 tag)"
        fi
        done_list+=("$name")
    done

    printf '\n'
    if [ "$main_tag_kept" = 1 ]; then
        warn "四仓推送完成, 但主仓的 tag 没有移动 —— 【不会】产生新的 release.yml run。"
        gray "  要重跑构建: gh run rerun <runId> -R $GH_REPO"
        gray "  (run 号: gh run list --workflow release.yml --branch $tag -R $GH_REPO)"
        return 0
    fi
    say "四仓推送完成, CI 应在 1 分钟内起来。"
    gray "  下一步: 菜单 [9] 等CI+签名 (挂机), 或 ./scripts/release.sh auto-sign $v"
    gray "          想分步走: wait $v 然后 sign-draft $v"
    return 0
}

# 中途失败时, 把「已经到远端的仓」说清楚 —— 半推状态下贸然重来会把顺序搞乱。
push_abort_hint() {
    printf '\n'
    if [ "$#" = 0 ]; then
        warn "尚未有任何仓推到远端, 修好问题后原样重跑即可。"
    else
        warn "已经推到远端的仓: $*"
        warn "⚠️ 别直接重跑 —— 顺序已经推进到一半。两个选择:"
        gray "   a) 修好失败的那个仓, 手工把【剩下的】仓按 RELEASE_REPOS 的顺序推完"
        gray "   b) 换一个新版本号整轮重发 (tag 是廉价的, 比删远端 tag 稳妥)"
    fi
}

# ============================================================================
# wait —— 第 6 节: 等 CI
# ============================================================================
# CI 产出的两个 job 缺一不可: 缺了 macOS 就是「发布包静默少组件」—— macOS pkg 曾整版
# 缺设置 app, 全程无报错。
#
# ⚠️ 判据用的是 job 的【显示名】(中文), 不是 workflow 里的 job id。实测
#   `gh run view --json jobs` 返回的 .name 是 `name:` 字段而非 `build-windows` 这种 id,
#   拿 id 去匹配会一个都对不上 ⇒ 「没有失败的 job」恒成立 ⇒ 护栏恒空过。
CI_JOB_WINDOWS="Windows 安装包"
CI_JOB_MACOS="macOS 安装包"

# 定位某个 tag 的 run。$2=only_success 时只取成功的。
ci_find_run() {
    local tag="$1" only="${2:-}" filter='.[0].databaseId'
    [ "$only" = success ] && filter='[.[] | select(.conclusion=="success")][0].databaseId'
    gh run list --workflow release.yml --branch "$tag" --limit 10 -R "$GH_REPO" \
        --json databaseId,conclusion,status,createdAt -q "$filter" 2>/dev/null | grep -v '^null$'
}

do_wait() {
    local v="$1" tag="v$1" run st concl waited=0
    require_gh || return 1

    cyan "\n等待 $tag 的 release.yml ..."
    # tag 触发的 run, 其 headBranch 即 tag 名。
    for _ in $(seq 1 20); do
        run="$(ci_find_run "$tag")"
        [ -n "$run" ] && break
        gray "  还没看到 run, 15s 后再看 ... (推 tag 后通常 1 分钟内起来)"
        sleep 15
    done
    [ -n "$run" ] || { err "5 分钟内没有出现 $tag 的 release.yml run。"; \
        gray "  查看: gh run list --workflow release.yml -R $GH_REPO"; return 1; }

    gray "  run $run  ($(gh run view "$run" -R "$GH_REPO" --json url -q .url 2>/dev/null))"
    while :; do
        st="$(gh run view "$run" -R "$GH_REPO" --json status -q .status 2>/dev/null)"
        [ "$st" = completed ] && break
        printf '\r%b  [%4ds] %s ...%b' "$C_GRAY" "$waited" "${st:-查询中}" "$C_RESET"
        sleep 20; waited=$((waited + 20))
    done
    printf '\r%*s\r' 60 ''

    concl="$(gh run view "$run" -R "$GH_REPO" --json conclusion -q .conclusion 2>/dev/null)"
    cyan "\nCI 结束 (${waited}s), 各 job:"
    gh run view "$run" -R "$GH_REPO" --json jobs -q '.jobs[] | "  \(.conclusion)\t\(.name)"' 2>/dev/null

    if [ "$concl" != success ]; then
        err "\nrun $run 的结论是 $concl —— 不能继续。"
        gray "  gh run view $run --log-failed -R $GH_REPO"
        return 1
    fi

    # 两个产物 job 必须都在且都成功。少一个是静默的, 所以逐个点名而不是只看整体结论。
    local jobs miss=0 j
    jobs="$(gh run view "$run" -R "$GH_REPO" --json jobs -q '.jobs[] | select(.conclusion=="success") | .name' 2>/dev/null)"
    for j in "$CI_JOB_WINDOWS" "$CI_JOB_MACOS"; do
        if ! printf '%s\n' "$jobs" | grep -qxF "$j"; then
            err "  ✗ 没有成功的 job「$j」"; miss=1
        fi
    done
    if [ "$miss" = 1 ]; then
        err "\n产物 job 不齐 —— 发版是 Windows + macOS 两套产物, 缺一不可。"
        gray "  若是 CI 改了 job 的显示名, 请同步本脚本的 CI_JOB_WINDOWS / CI_JOB_MACOS。"
        return 1
    fi

    printf '\n'
    say "CI 通过, 两套产物齐全。"
    warn "  ⚠️ artifact 保留期 14 天, 过期只能重跑 CI。"
    gray "  下一步: ./scripts/release.sh sign-draft $v"
    return 0
}

# ============================================================================
# sign-draft —— 第 7~8 节: 签名 + 上传
# ============================================================================

# Linux 侧独立验签: 直接读 PE 的证书表 (第 5 个数据目录), size > 0 即带签名。
# ⚠️ 它只证明「证书表非空」, 证明不了签名有效、也看不出有无时间戳 —— 那两样只有编译机
#    上的 signtool verify /pa /v 能给 (见 remote_verify_timestamps)。两者互补, 别互相替代。
pe_has_signature() {
    python3 - "$1" <<'PY' 2>/dev/null
import struct, sys
b = open(sys.argv[1], "rb").read()
opt = struct.unpack_from("<I", b, 0x3C)[0] + 24
magic = struct.unpack_from("<H", b, opt)[0]
dd = opt + (112 if magic == 0x20b else 96)   # PE32+ 与 PE32 的数据目录起点不同
_rva, size = struct.unpack_from("<II", b, dd + 4 * 8)
sys.exit(0 if size > 0 else 1)
PY
}

# 解包便携包, 逐个 PE 查证书表。
# ⚠️ 这是必须做的一步: verify-sign 只扫 dist\ 顶层、验不到 zip 内部 —— 而 Authenticode
#    只认 PE, zip 本身签不了, 所以「Setup.exe 验过了」推不出「便携包里那 5 个也签了」。
verify_portable_contents() {
    local zip="$1" tmp n=0 bad=0 f arm=0
    case "$zip" in *-arm64.zip) arm=1 ;; esac
    command -v unzip >/dev/null 2>&1 || { warn "  ⚠️ 没有 unzip, 跳过便携包内部验签"; return 0; }
    tmp="$(mktemp -d)"
    if ! unzip -q "$zip" -d "$tmp"; then
        err "  ✗ 解包便携包失败: $zip"; rm -rf "$tmp"; return 1
    fi
    while IFS= read -r -d '' f; do
        n=$((n + 1))
        if pe_has_signature "$f"; then
            gray "      ✓ ${f#"$tmp"/}"
        else
            err  "      ✗ 证书表为空 (裸的): ${f#"$tmp"/}"; bad=$((bad + 1))
        fi
    done < <(find "$tmp" -type f \( -iname '*.exe' -o -iname '*.dll' \) -print0)
    if [ "$n" = 0 ]; then err "  ✗ 便携包里一个 PE 都没有 —— 包是空的?"; rm -rf "$tmp"; return 1; fi
    [ "$bad" != 0 ] && { err "  ✗ 便携包内有 $bad 个 PE 没有签名"; rm -rf "$tmp"; return 1; }
    say "  ✓ 便携包内 $n 个 PE 均带签名"
    # ARM64 包: 签名之外还要核架构 —— 转发器必须仍是 ARM64X(.a64xrm 在)、三份实现各是各的架构。
    # 证书表非空证明不了这个: ARM64X 被破坏后签名照样挂得上去。
    if [ "$arm" = 1 ]; then
        local top; top="$(find "$tmp" -mindepth 1 -maxdepth 1 -type d | head -1)"
        if python3 "$SCRIPT_DIR/pe_tool.py" check-package "${top:-$tmp}" --require-signed; then
            say "  ✓ ARM64 便携包 PE 架构符合约定(转发器 ARM64X)"
        else
            err "  ✗ ARM64 便携包 PE 架构 / 签名校验未通过"; rm -rf "$tmp"; return 1
        fi
    fi
    rm -rf "$tmp"
    return 0
}

# 编译机: 把 dist\ 里同名的旧包挪走 (只移不删)。
# ⚠️ 这不是可选的清洁工作, 是硬前提 —— ① 若之前在编译机上本地编过同版本号, dist\ 里会
#    躺着【同名】的 Setup/Portable, 和 CI 版混在一起签完根本分不清签的是哪一份;
#    ② verify-sign 扫 dist\ 顶层且不递归, 历史遗留的未签名旧包会把它的退出码拖成 1。
remote_archive_old_dist() {
    local ps
    ps='$d = "@@ROOT@@/dist"
if (-not (Test-Path $d)) { New-Item -ItemType Directory $d -Force | Out-Null }
$a = Join-Path $d ("_archive/pre-release-" + (Get-Date -Format "MMdd-HHmm"))
$old = @(Get-ChildItem $d -File -EA SilentlyContinue |
         Where-Object { $_.Name -match "^WindInput(Dev)?-(Setup|Portable|Stage)-" })
if ($old.Count -eq 0) { "NONE"; exit 0 }
New-Item -ItemType Directory $a -Force | Out-Null
$old | Move-Item -Destination $a -Force
"MOVED " + $old.Count'
    ps="${ps//@@ROOT@@/$WIND_BUILD_ROOT}"
    rbuild_ps "$ps" 2>&1 | tr -d '\r'
}

# 编译机: 还原中转产物 → 签名 → 重新打包 → 验签。
#
# ⚠️ 为什么必须【重新打包】而不能对 CI 的成品补签外壳: 签名夹在打包中间 —— PE 要在封进
#    压缩块之前签。补签只签得到外壳, 包内 6 个 PE 仍是全裸的, 而 signtool verify 验
#    Setup.exe 照样通过, 从外面完全看不出来。
#
# $2 = 1 时同一次会话里接着处理 ARM64 包(中转产物已传到编译机 dist\): 还原到 build_arm64\、签名、打包。
# 退出码 15/16/17 = ARM64 的 unstage / sign 8s / sign 9s; 18 = ARM64 PE 架构 / 签名完整性校验。
remote_sign() {
    local v="$1" arm="${2:-0}" ps armps=""
    if [ "$arm" = 1 ]; then
        armps='.\scripts\dev.ps1 -Arch arm64 unstage ".\dist\WindInput-Stage-@@V@@-arm64.zip"; if ($LASTEXITCODE) { exit 15 }
.\scripts\dev.ps1 -Arch arm64 sign 8s;                                    if ($LASTEXITCODE) { exit 16 }
.\scripts\dev.ps1 -Arch arm64 sign 9s;                                    if ($LASTEXITCODE) { exit 17 }
'
    fi
    ps='$ErrorActionPreference = "Stop"
Set-Location "@@ROOT@@"
.\scripts\dev.ps1 unstage ".\dist\WindInput-Stage-@@V@@.zip"; if ($LASTEXITCODE) { exit 11 }
.\scripts\dev.ps1 sign 8s;                                    if ($LASTEXITCODE) { exit 12 }
.\scripts\dev.ps1 sign 9s;                                    if ($LASTEXITCODE) { exit 13 }
@@ARM@@.\scripts\dev.ps1 verify-sign;                                if ($LASTEXITCODE) { exit 14 }
exit 0'
    ps="${ps//@@ARM@@/$armps}"
    ps="${ps//@@ROOT@@/$WIND_BUILD_ROOT}"
    ps="${ps//@@V@@/$v}"
    rbuild_ps "$ps" 2>&1 | tr -d '\r'
    return "${PIPESTATUS[0]}"
}

# 编译机: 验便携包内每个 PE 的【时间戳】。
# ★ 时间戳不可省 —— 没有它, 签名会在证书到期当天集体失效, 连早已发出去、用户机器上装着
#   的包也会一起变成「未知发布者」。而这一项 verify-sign 验不到 (它不看 zip 内部)。
remote_verify_timestamps() {
    local v="$1" ps
    ps='$ErrorActionPreference = "Stop"
$st = (Get-ChildItem "C:\Program Files (x86)\Windows Kits\10\bin" -Recurse -Filter signtool.exe -EA SilentlyContinue |
        Where-Object { $_.FullName -match "\\x64\\" } | Sort-Object FullName -Descending)[0].FullName
if (-not $st) { Write-Output "没找到 signtool.exe"; exit 21 }
$tmp = Join-Path $env:TEMP "wind-verify-portable"
if (Test-Path $tmp) { Remove-Item $tmp -Recurse -Force }
$zips = @("@@ROOT@@/dist/WindInput-Portable-@@V@@.zip", "@@ROOT@@/dist/WindInput-Portable-@@V@@-arm64.zip") | Where-Object { Test-Path $_ }
foreach ($z in $zips) { Expand-Archive $z (Join-Path $tmp ([IO.Path]::GetFileNameWithoutExtension($z))) -Force }
$bad = 0; $n = 0
Get-ChildItem $tmp -Recurse -File | Where-Object { $_.Extension -in @(".exe", ".dll") } | ForEach-Object {
    $n++
    $o  = & $st verify /pa /v $_.FullName 2>&1
    $ts = ($o | Where-Object { $_ -match "timestamped" }) -replace ".*timestamped:\s*", ""
    if ($ts) { "{0,-24} 时间戳 {1}" -f $_.Name, $ts.Trim() }
    else     { $bad++; "{0,-24} ★无时间戳★" -f $_.Name }
}
Remove-Item $tmp -Recurse -Force
if ($n -eq 0)   { Write-Output "便携包里没有 PE"; exit 22 }
if ($bad -gt 0) { Write-Output ("有 " + $bad + " 个 PE 没有时间戳"); exit 23 }
exit 0'
    ps="${ps//@@ROOT@@/$WIND_BUILD_ROOT}"
    ps="${ps//@@V@@/$v}"
    rbuild_ps "$ps" 2>&1 | tr -d '\r'
    return "${PIPESTATUS[0]}"
}

# ---------- 签名产物的来源标记 ----------
# 记「dist/ 里这批产物是哪一次 CI 构建签出来的」。
#
# ★ 谁在用它: `upload` 子命令。sign-draft 现在无条件重签, 自己用不着这个判断; 但 upload
#   是「签好了、只是没传上去」的恢复路径, 它拿的是 dist/ 里的现成文件, 必须有办法确认
#   那批确实是本次构建签的。
#
# ★ 为什么不能只看文件在不在: 重发同一个版本号时 (push --force) 文件名一模一样。实测踩过
#   (09-20): 09-19 17:43 签的 Windows 产物在次日的重发里被原样上传, 而同一个 Release 上的
#   macOS .pkg 来自当天的新 CI —— 两个平台的产物出自不同代码。这一路上验签过了 (它确实
#   签过)、时间戳过了、连「把文件真下回来比对 sha256」也过了 (比的是本地那份旧的) ——
#   所有护栏全绿, 零报错。判据必须是「来自哪次构建」, 不是「文件在不在」「签没签」。

origin_mark_path() { printf '%s/.origin-%s.json\n' "$DIST_DIR" "$1"; }

# $3 = 1 时同时记 ARM64 安装包的 sha256(armSetupSha256): 有这个字段 = 本次出过 ARM64 包。
write_origin_mark() {
    python3 - "$(origin_mark_path "$1")" "$2" "$DIST_DIR/WindInput-Setup-$1.exe" "${3:-0}" "$DIST_DIR/WindInput-Setup-$1-arm64.exe" <<'PY'
import datetime, hashlib, json, sys
out, run, setup, arm, armsetup = sys.argv[1:6]
mark = {"run": run,
        "setupSha256": hashlib.sha256(open(setup, "rb").read()).hexdigest(),
        "signedAt": datetime.datetime.now().astimezone().isoformat(timespec="seconds")}
if arm == "1":
    mark["armSetupSha256"] = hashlib.sha256(open(armsetup, "rb").read()).hexdigest()
json.dump(mark, open(out, "w"), ensure_ascii=False, indent=2)
PY
}

# 来源标记里有 armSetupSha256 = 这一轮签出了 ARM64 包(release_assets / do_upload 据此带上 ARM64 的 4 个资产)
arm64_marked() {
    local f; f="$(origin_mark_path "$1")"
    [ -f "$f" ] || return 1
    python3 - "$f" <<'PY'
import json, sys
try:
    sys.exit(0 if json.load(open(sys.argv[1])).get("armSetupSha256") else 1)
except Exception:
    sys.exit(1)
PY
}

# 0 = dist/ 里的产物确实是 $2 那次构建签出来的; 1 = 来自别的构建 / 没有标记 / 文件被动过。
# 连 Setup.exe 的 sha256 一起比: 只认 run 号的话, 有人手工换掉文件就看不出来了。
origin_mark_matches() {
    local f; f="$(origin_mark_path "$1")"
    [ -f "$f" ] || return 1
    python3 - "$f" "$2" "$DIST_DIR/WindInput-Setup-$1.exe" "$DIST_DIR/WindInput-Setup-$1-arm64.exe" <<'PY'
import hashlib, json, os, sys
f, run, setup, armsetup = sys.argv[1:5]
try:
    m = json.load(open(f))
    h = hashlib.sha256(open(setup, "rb").read()).hexdigest()
    ok = str(m.get("run")) == run and h == m.get("setupSha256")
    # 标记里记了 ARM64 包: 它必须还在、且还是那一份(同版本重发时 ARM64 的旧包同样会同名残留)
    if ok and m.get("armSetupSha256"):
        ok = os.path.exists(armsetup) and hashlib.sha256(open(armsetup, "rb").read()).hexdigest() == m["armSetupSha256"]
except Exception:
    sys.exit(1)
sys.exit(0 if ok else 1)
PY
}

# 本地 dist/ 里本版本的待传资产(x64 4 个; 来源标记记了 ARM64 则再加 4 个)
release_assets() {
    local v="$1"
    printf '%s\n' \
        "$DIST_DIR/WindInput-Setup-$v.exe" \
        "$DIST_DIR/WindInput-Setup-$v.exe.sha256" \
        "$DIST_DIR/WindInput-Portable-$v.zip" \
        "$DIST_DIR/WindInput-Portable-$v.zip.sha256"
    # ARM64 的 4 个资产: 来源标记里记了 ARM64 就必须齐(见 arm64_marked), 旧版本没有则不含
    if arm64_marked "$v"; then
        printf '%s\n' \
            "$DIST_DIR/WindInput-Setup-$v-arm64.exe" \
            "$DIST_DIR/WindInput-Setup-$v-arm64.exe.sha256" \
            "$DIST_DIR/WindInput-Portable-$v-arm64.zip" \
            "$DIST_DIR/WindInput-Portable-$v-arm64.zip.sha256"
    fi
}

# 只覆盖草稿 Release。覆盖【已发布】的会让已下载用户的 sha256 对不上, 且
# release-published.yml 早已按旧文件同步到 R2、那边的 latest.json 也指向旧 hash。
# release.ps1 对此默认拒绝, 这边照做。
require_draft_release() {
    local tag="$1" isdraft
    isdraft="$(gh release view "$tag" -R "$GH_REPO" --json isDraft -q .isDraft 2>/dev/null)"
    case "$isdraft" in
        true)  return 0 ;;
        false) err "  ✗ $tag 已经【发布】, 不是草稿。"
               err "     覆盖已发布的 Release 会让已下载用户的 sha256 对不上, 且 R2 上的"
               err "     latest.json 仍指向旧 hash。要强行继续请自行 gh release upload --clobber。"
               return 1 ;;
        *)     err "  ✗ 读不到 $tag 的 Release (还没创建? CI 的 publish job 没跑?)"
               return 1 ;;
    esac
}

do_sign_draft() {
    local v="$1" tag="v$1" run tmp stagezip armzip a rc
    require_gh || return 1
    rbuild_require_ready "sign-draft" || return 1

    cyan "\n══ 签名段  $tag ══"
    require_draft_release "$tag" || return 1

    # ---------- 1. 定位 CI run ----------
    # ⚠️ 必须在「能不能跳过重签」之前定位: 判据是「dist/ 里那批是不是【这一次】构建签的」,
    #    没有 run 号就只能退回「文件在不在」, 而那正是会把上一轮旧产物当成这一轮的写法。
    cyan "\n[1/8] 定位 CI 构建"
    run="$(ci_find_run "$tag" success)"
    [ -n "$run" ] || { err "  ✗ $tag 没有成功的 release.yml 构建"; return 1; }
    gray "  run $run"

    # ★ 本段【无条件】重新拉产物、重新签 —— 不看 dist/ 里有没有现成的同名文件。
    #
    #   曾经为省云签名配额加过一条「dist/ 里已有该版本产物就跳过签名直接上传」, 那是错的:
    #   重发同一个版本号时文件名一模一样, 跳过就把【上一轮旧代码】签好的包当成这一轮传了
    #   上去。实测踩过 (09-20): 那次 Release 上的 macOS .pkg 来自当天新 CI、Windows 两个包
    #   来自前一天, 而验签、时间戳、连「把文件真下回来比对 sha256」全都过了 (比的是本地那份
    #   旧的) —— 所有护栏全绿, 零报错。
    #
    #   配额不值得拿这个换: 走到这一步就是要出一版能发的包, 8 次配额是它应付的成本。
    #   (`sign 9s` 那层对已签 PE 按指纹跳过是另一回事, 那是 dev.ps1 内部的去重, 保留。)
    if [ -f "$DIST_DIR/WindInput-Setup-$v.exe" ]; then
        gray "  dist/ 里有 $v 的旧产物, 回传时会被本次构建的覆盖"
    fi

    # ---------- 拉中转产物 ----------
    cyan "\n[2/8] 拉取中转产物"

    tmp="$(mktemp -d)"
    if ! gh run download "$run" --name stage-windows --dir "$tmp" -R "$GH_REPO"; then
        err "  ✗ 下载 stage-windows 失败。artifact 保留期 14 天, 过期需重跑 CI。"
        rm -rf "$tmp"; return 1
    fi
    stagezip="$(find "$tmp" -maxdepth 1 -name 'WindInput-Stage-*.zip' | head -1)"
    [ -n "$stagezip" ] || { err "  ✗ 下载结果里没有中转产物包"; rm -rf "$tmp"; return 1; }
    say "  ✓ $(basename "$stagezip")  ($(fsize "$stagezip"))"

    # ARM64 中转产物(独立 artifact)。新版 release.yml 的 build-windows-arm64 是 publish 的硬依赖,
    # 所以新 run 必有; 缺失只可能是 ARM64 流水线加入之前的旧 run 或 artifact 已过期。缺了不拦 x64,
    # 但要大声说, 免得发出一个悄悄少了 ARM64 的 Release。
    armzip=""
    local tmparm; tmparm="$(mktemp -d)"
    if gh run download "$run" --name stage-windows-arm64 --dir "$tmparm" -R "$GH_REPO" 2>/dev/null; then
        armzip="$(find "$tmparm" -maxdepth 1 -name 'WindInput-Stage-*-arm64.zip' | head -1)"
    fi
    if [ -n "$armzip" ]; then
        say "  ✓ $(basename "$armzip")  ($(fsize "$armzip"))"
    else
        warn "  ⚠️ 本次 CI 没有 ARM64 中转产物 (stage-windows-arm64) —— 只会签 x64, Release 将【没有】ARM64 包。"
        warn "     新版 release.yml 的 run 不该出现这种情况; 旧 run / 过期时才会缺。"
    fi

    # 整个「传上去 → 签 → 传回来」期间持有编译机锁, 免得并发的 dev.sh 1 把 build\ 冲掉。
    # 锁文件与 remote-build.ps1 共用, 所以 Windows 那侧的构建也会一起排队。
    rbuild_trap_on
    if ! rbuild_lock; then rbuild_trap_off; rm -rf "$tmp" "$tmparm"; return 1; fi

    _sign_body "$v" "$stagezip" "$run" "$armzip"; rc=$?

    rbuild_cleanup
    rbuild_trap_off
    rm -rf "$tmp" "$tmparm"
    [ "$rc" = 0 ] || return "$rc"

    # ---------- 上传 ----------
    do_upload "$v"
}

_sign_body() {
    local v="$1" stagezip="$2" run="$3" armzip="${4:-}" out rc arm=0
    [ -n "$armzip" ] && arm=1

    # ---------- 2. 清场 ----------
    cyan "\n[3/8] 归档编译机 dist\\ 里的同名旧包"
    out="$(remote_archive_old_dist)"
    case "$out" in
        *NONE*)  gray "  dist\\ 里没有同名旧包" ;;
        *MOVED*) say  "  ✓ 已移入 dist\\_archive\\ : ${out##*MOVED }" ;;
        *)       warn "  ⚠️ 归档步骤的输出不符合预期, 原样贴出:"; printf '%s\n' "$out" ;;
    esac

    # ---------- 3. 传中转产物 + 对齐版本号 ----------
    cyan "\n[4/8] 上传中转产物并对齐编译机的 docs/VERSION"
    if ! rbuild_scp "$stagezip" "$WIND_BUILD_REMOTE:$WIND_BUILD_ROOT/dist/" "中转产物"; then
        err "  ✗ 上传中转产物失败"; return 1
    fi
    # unstage 有版本硬校验 (stage.json 的版本 vs 编译机的 docs/VERSION)。tag 是版本真源,
    # 而仓库里的 docs/VERSION 是开发占位, 所以签名前必须把编译机那份对齐到 tag 版本。
    # ⚠️ 必须用 scp 传文件, 别拼 PowerShell 写文件 —— 文档里实测连踩两次转义坑。
    local vf; vf="$(mktemp)"; printf '%s\n' "$v" > "$vf"
    if ! rbuild_scp "$vf" "$WIND_BUILD_REMOTE:$WIND_BUILD_ROOT/docs/VERSION" "docs/VERSION"; then
        err "  ✗ 同步 docs/VERSION 失败"; rm -f "$vf"; return 1
    fi
    rm -f "$vf"
    # sign 9s 会在编译机上【重新生成安装清单并打包】, 用的是编译机那份脚本与 app.toml,
    # 而不是 CI 打包时的那份。两边不一致时签名照样通过, 但安装包内容会悄悄退回旧版 ——
    # 故从 tag 里取出来传过去 (不用工作区的, 那里可能有未提交改动)。
    local repo f sf rroot; rroot="$(dirname "$WIND_BUILD_ROOT")"
    while read -r repo f; do
        sf="$(mktemp)"
        if ! git -C "$WORK_ROOT/$repo" show "v$v:$f" > "$sf"; then
            err "  ✗ 本机取不到 $repo v$v 里的 $f (先 git fetch --tags --force)"; rm -f "$sf"; return 1
        fi
        # </dev/null: scp/ssh 会吃掉循环的标准输入, 少了它只会同步第一个文件。
        if ! rbuild_scp "$sf" "$WIND_BUILD_REMOTE:$rroot/$repo/$f" "$repo/$f" </dev/null; then
            err "  ✗ 同步 $repo/$f 失败"; rm -f "$sf"; return 1
        fi
        rm -f "$sf"
    done <<'SYNC'
WindInput scripts/dev.ps1
WindInput scripts/sign.ps1
WindInput scripts/pe_tool.py
WindInput config/app.toml
wind-installer scripts/pack.ps1
SYNC
    say "  ✓ 编译机的打包脚本与安装清单基底已对齐到 v$v"
    if [ "$arm" = 1 ] && ! rbuild_scp "$armzip" "$WIND_BUILD_REMOTE:$WIND_BUILD_ROOT/dist/" "ARM64 中转产物"; then
        err "  ✗ 上传 ARM64 中转产物失败"; return 1
    fi
    say "  ✓ 中转产物已就位, 编译机 docs/VERSION = $v"
    gray "  ⚠️ 编译机的 docs/VERSION 被改成了 $v; 下次 dev.sh 构建同步回本机占位版本时,"
    gray "     dev.ps1 的 Sync-VersionStamp 会触发一次 cargo clean + 全量重编 (约 9 分钟)。"

    # ---------- 4. 签名 ----------
    cyan "\n[5/8] 编译机: unstage → sign 8s → sign 9s → verify-sign"
    gray "  下面是编译机的原样输出。★ 逐条看, 脚本报「完成」不算数:"
    # ⚠️ `target\release` 里的反斜杠要写成 \\\\: say/gray 用 printf '%b'(为了支持 \n),
    #    它会把 \r 解释成回车 —— 实测这行曾打印成「targetelease」。偏偏这里是让人照着
    #    核对的检查点说明, 说明文字自己错了最误导。其余 Windows 路径(dist\ 、dist\_archive\、
    #    .\scripts\dev.ps1)里的反斜杠后面都不是转义字母, 不受影响。
    gray "    · unstage 要打印【两行】→ : build\\ 和 target\\\\release (安装器三件套)。"
    gray "      只有第一行说明三件套没还原, pack.ps1 会现编 —— 那就不是 CI 那份二进制了。"
    gray "    · sign 8s 应出现【三段】签名: 5 个文件 → 1 个(uninstall.exe) → 1 个(Setup.exe),"
    gray "      共 8 次配额, 不是 7 次。"
    gray "    · sign 9s 应报「0 个已签, 5 个跳过」—— 按签名者指纹识别为已签, 不重复扣配额。"
    printf '%b  %s%b\n' "$C_GRAY" "$(printf '─%.0s' $(seq 1 60))" "$C_RESET"
    [ "$arm" = 1 ] && gray "  同一次会话里接着处理 ARM64 包 (-Arch arm64): unstage → sign 8s → sign 9s, 随后统一 verify-sign。"
    remote_sign "$v" "$arm"; rc=$?
    printf '%b  %s%b\n' "$C_GRAY" "$(printf '─%.0s' $(seq 1 60))" "$C_RESET"
    case "$rc" in
        0)  say "  ✓ 签名与验签通过" ;;
        11) err "  ✗ unstage 失败 (多半是版本硬校验没过: 中转产物的版本与 $v 不符)"; return 1 ;;
        12) err "  ✗ sign 8s 失败 —— 会话过期? 去编译机桌面重新登录后重跑本步"; return 1 ;;
        13) err "  ✗ sign 9s 失败"; return 1 ;;
        15|16|17) err "  ✗ ARM64 包签名段失败 (退出码 $rc: 15=unstage 16=sign 8s 17=sign 9s)。"
            err "     16 多半是 ARM64X 完整性校验没过(签名动了转发器的 .a64xrm / 重定位) —— 看上方 pe_tool 输出, 别硬发。"; return 1 ;;
        14) err "  ✗ verify-sign 未通过。⚠️ 它扫 dist\\ 顶层且不递归 —— 历史遗留的未签名旧包"
            err "     会把退出码拖成 1, 先确认报错指的是本次产物再下结论。"; return 1 ;;
        *)  err "  ✗ 编译机返回 $rc"; return 1 ;;
    esac

    # ---------- 5. 时间戳 ----------
    cyan "\n[6/8] 编译机: 验便携包内每个 PE 的时间戳"
    remote_verify_timestamps "$v"; rc=$?
    if [ "$rc" != 0 ]; then
        err "  ✗ 时间戳校验未通过 (退出码 $rc)"
        err "     没有时间戳的签名会在证书到期当天集体失效 —— 连已发出去的包一起。不能发。"
        return 1
    fi
    say "  ✓ 便携包内每个 PE 都有时间戳"

    # ---------- 6. 回传 ----------
    cyan "\n[7/8] 回传签名资产"
    local pat ok=1 pats
    pats=("WindInput-Setup-$v.exe" "WindInput-Setup-$v.exe.sha256" \
          "WindInput-Portable-$v.zip" "WindInput-Portable-$v.zip.sha256")
    if [ "$arm" = 1 ]; then
        pats+=("WindInput-Setup-$v-arm64.exe" "WindInput-Setup-$v-arm64.exe.sha256" \
               "WindInput-Portable-$v-arm64.zip" "WindInput-Portable-$v-arm64.zip.sha256")
    fi
    for pat in "${pats[@]}"; do
        if rbuild_scp "$WIND_BUILD_REMOTE:$WIND_BUILD_ROOT/dist/$pat" "$DIST_DIR/" "$pat"; then
            gray "  ✓ $pat  ($(fsize "$DIST_DIR/$pat"))"
        else
            err "  ✗ 回传失败: $pat"; ok=0
        fi
    done
    [ "$ok" = 1 ] || { err "  资产不齐, 停在这里 (签名产物还在编译机 dist\\, 不必重签)"; return 1; }

    # ---------- 7. Linux 侧独立验签 ----------
    cyan "\n[8/8] 本机独立验签 (读 PE 证书表, 不依赖 signtool)"
    if pe_has_signature "$DIST_DIR/WindInput-Setup-$v.exe"; then
        say "  ✓ Setup.exe 带签名"
    else
        err "  ✗ Setup.exe 的证书表是空的 —— 拿回来的是未签名版, 不能上传"; return 1
    fi
    verify_portable_contents "$DIST_DIR/WindInput-Portable-$v.zip" || return 1
    if [ "$arm" = 1 ]; then
        if pe_has_signature "$DIST_DIR/WindInput-Setup-$v-arm64.exe"; then
            say "  ✓ ARM64 Setup.exe 带签名"
        else
            err "  ✗ ARM64 Setup.exe 的证书表是空的 —— 不能上传"; return 1
        fi
        verify_portable_contents "$DIST_DIR/WindInput-Portable-$v-arm64.zip" || return 1
    fi

    # 落来源标记 —— 必须是在验签全过之后, 它等于「这批产物是 run $run 签出来的」的凭据。
    # 下一次重发同版本号时, 跳过重签与上传前的把关都认它。
    write_origin_mark "$v" "$run" "$arm"
    gray "  已记来源: run $run → $(origin_mark_path "$v")"
    return 0
}

# ============================================================================
# upload —— 第 8 节: 上传 Release、摘横幅、端到端校验
# ============================================================================
# 单独成一个子命令, 因为「签名产物已出、上传失败」时【绝不能重跑签名段】: 那会重新拉产物、
# 重签一遍, 白扣 8 次云签名配额。产物就在 dist/, 直接从这里接着跑。
do_upload() {
    local v="$1" tag="v$1" a missing=0
    require_gh || return 1

    cyan "\n══ 上传  $tag ══"
    require_draft_release "$tag" || return 1

    while IFS= read -r a; do
        if [ -f "$a" ]; then gray "  $(basename "$a")  ($(fsize "$a"))"
        else err "  ✗ 不存在: $a"; missing=1; fi
    done < <(release_assets "$v")
    [ "$missing" = 0 ] || { err "  资产不齐, 无法上传。"; return 1; }

    # ⛔ 上传前的硬闸门: 这几个文件必须真的带签名。
    #
    # do_upload 有两个入口 —— 签名段走完自然落到这里 (那边刚验过), 以及单独跑 `upload`
    # 那条恢复路径。后者拿的是 dist/ 里的现成文件, 而 dist/ 里完全可能躺着本机构建留下的
    # 【未签名】同名产物: 实测本机 dev 构建就会在 dist/ 留下 WindInput-Setup-<版本>.exe,
    # 证书表为空。少了这道闸门, 那份会被原样传上 Release 且全程不报错 —— 正是本仓反复
    # 吃过亏的「发布包静默出坏包」。
    #
    # ⚠️ 与签名段末尾那次验签重复是刻意的: 那次验的是「回传回来的对不对」, 这次验的是
    #    「要传上去的对不对」, 入口不同, 不能靠上游替这里把关。
    # ⛔ 来源把关: 要传的这批必须是【本次 CI 构建】签出来的。
    #
    # 验签只能回答「签过没有」, 回答不了「签的是哪一版」—— 重发同一个版本号时, 上一轮
    # 签好的旧产物文件名一模一样、签名也真实有效, 验签、时间戳、连端到端 sha256 比对都会
    # 过 (比的是本地那份旧的), 而传上去的是旧代码编的包。实测踩过一次, 那次 Release 上的
    # macOS .pkg 来自新 CI、Windows 两个包来自前一天 —— 全程零报错。
    cyan "\n上传前校验产物来源"
    local urun; urun="$(ci_find_run "$tag" success)"
    if [ -z "$urun" ]; then
        err "  ✗ 找不到 $tag 成功的 CI 构建, 无从判断 dist/ 里这批是不是它签的。"
        return 1
    fi
    if origin_mark_matches "$v" "$urun"; then
        say "  ✓ 来自本次构建 (run $urun)"
    else
        err "  ✗ dist/ 里的产物不是本次 CI 构建 (run $urun) 签出来的, 拒绝上传。"
        err "     同一个版本号重发时文件名一样, 但内容是上一轮的 —— 传上去就是"
        err "     「Windows 包和 macOS 包出自不同代码」, 而且一路验签都会过。"
        gray "     先跑 ./scripts/release.sh sign-draft $v 重新签 (会拉本次构建的产物)。"
        return 1
    fi

    cyan "\n上传前验签"
    if pe_has_signature "$DIST_DIR/WindInput-Setup-$v.exe"; then
        say "  ✓ Setup.exe 带签名"
    else
        err "  ✗ dist/WindInput-Setup-$v.exe 的证书表是空的 —— 这是【未签名】产物, 拒绝上传。"
        err "     多半是本机构建留下的同名文件。跑 sign-draft 出签名版, 或先把它移走再来。"
        return 1
    fi
    verify_portable_contents "$DIST_DIR/WindInput-Portable-$v.zip" || return 1

    if arm64_marked "$v"; then
        pe_has_signature "$DIST_DIR/WindInput-Setup-$v-arm64.exe" \
            || { err "  ✗ ARM64 Setup.exe 的证书表是空的 —— 未签名产物, 拒绝上传。"; return 1; }
        say "  ✓ ARM64 Setup.exe 带签名"
        verify_portable_contents "$DIST_DIR/WindInput-Portable-$v-arm64.zip" || return 1
    else
        warn "  ⚠️ 来源标记里没有 ARM64 包 —— 本次上传【不含】ARM64 资产。"
    fi

    printf '\n'
    confirm "覆盖 $tag 的这些 Windows 资产?" y || { gray "已取消 (签名产物留在 dist/)。"; return 0; }

    local args=()
    while IFS= read -r a; do args+=("$a"); done < <(release_assets "$v")
    if ! gh release upload "$tag" "${args[@]}" --clobber -R "$GH_REPO"; then
        err "\n  ✗ 上传失败。签名产物已在 dist/, 修好网络后重跑本命令即可 —— 别回去重签。"
        return 1
    fi
    say "  ✓ ${#args[@]} 个资产已上传"

    # ---------- 摘掉未签名横幅 ----------
    cyan "\n摘掉正文里的未签名横幅"
    local body clean
    body="$(mktemp)"; clean="$(mktemp)"
    if ! gh release view "$tag" -R "$GH_REPO" --json body -q .body > "$body"; then
        warn "  ⚠️ 读取 Release 正文失败, 请手动删掉未签名横幅后再发布。"
        rm -f "$body" "$clean"
    else
        if strip_unsigned_banner "$body" > "$clean"; then
            if gh release edit "$tag" --notes-file "$clean" -R "$GH_REPO" >/dev/null; then
                say "  ✓ 已摘除"
            else
                warn "  ⚠️ 写回正文失败, 请手动删。"
            fi
        else
            gray "  正文里没有未签名横幅 (已删过, 或本次 CI 判定为已签名)"
        fi
        rm -f "$body" "$clean"
    fi

    # ---------- 资产齐全 + 端到端校验 ----------
    cyan "\n清点 Release 资产"
    local names
    names="$(gh release view "$tag" -R "$GH_REPO" --json assets -q '.assets[].name' 2>/dev/null)"
    printf '%s\n' "$names" | sed 's/^/  /'
    # ⚠️ 少组件是静默的, 数一遍。macOS 的 .pkg 由 CI 直传, 不经本流程 —— 但它必须在。
    if ! printf '%s\n' "$names" | grep -q '\.pkg$'; then
        err "  ✗ 没有 macOS 的 .pkg —— 发版是 Windows + macOS 两套产物, 缺一不可。"
        return 1
    fi
    say "  ✓ macOS .pkg 在"
    # ⚠️ .sha256 与主文件必须成对:softprops 并行上传撞上 GH API 5xx 会把个别上传静默
    #    丢掉、job 依旧绿(0.130.1 实测 linux-amd64.deb 缺失, 只剩它的 .sha256)。
    #    凡有校验值而无主文件, 就挡在发布点之前。
    local h base missing=0
    while IFS= read -r h; do
        base="${h%.sha256}"
        if ! printf '%s\n' "$names" | grep -Fx -- "$base" >/dev/null; then
            err "  ✗ $h 在, 主文件 $base 不在 —— CI/上传把主文件吞了, 修复: 从该 run 的"
            err "     artifact 取回后 gh release upload $tag <主文件> --clobber 补传, 别重签其它文件。"
            missing=1
        fi
    done < <(printf '%s\n' "$names" | grep '\.sha256$')
    [ "$missing" = 0 ] || return 1
    say "  ✓ 校验文件与主文件配对齐全"

    cyan "\n端到端校验: 把文件真下回来比对 sha256"
    gray "  上传成功不等于挂上去的就是签名版。"
    local d f r l bad=0
    d="$(mktemp -d)"
    local e2e=("WindInput-Setup-$v.exe" "WindInput-Portable-$v.zip")
    arm64_marked "$v" && e2e+=("WindInput-Setup-$v-arm64.exe" "WindInput-Portable-$v-arm64.zip")
    for f in "${e2e[@]}"; do
        if ! gh release download "$tag" --pattern "$f" --dir "$d" -R "$GH_REPO" >/dev/null 2>&1; then
            err "  ✗ 下载失败: $f"; bad=1; continue
        fi
        r="$(sha256sum "$d/$f" | cut -d' ' -f1)"
        l="$(sha256sum "$DIST_DIR/$f" | cut -d' ' -f1)"
        if [ "$r" = "$l" ]; then say "  ✓ $f"; else err "  ✗ $f 与本地签名版不一致!"; bad=1; fi
    done
    rm -rf "$d"
    [ "$bad" = 0 ] || { err "\n端到端校验未通过 —— 别发布这个 Release。"; return 1; }

    printf '\n'
    say "签名产物已上传并校验通过。"
    gray "  最后一步由人来做: 去 GitHub 确认草稿正文, 填好「更新说明」后点发布。"
    gray "  $(gh release view "$tag" -R "$GH_REPO" --json url -q .url 2>/dev/null)"
    return 0
}

# 从 Release 正文里摘掉未签名横幅。stdin → stdout; 没找到时返回 1 (stdout 无输出)。
#
# ★ 判定必须认「未经代码签名」这个特征串, 不能认「第一个 [!WARNING] 块」: 正文后面还有
#   两条给用户看的提示 (SmartScreen 信誉积累、macOS 未公证的打开方式), 认错了就会把它们
#   一起删掉。release.ps1 的 Remove-UnsignedBanner 就是这么防的。
# ⚠️ 正文从【文件参数】进, 不走 stdin: `python3 - <<'PY'` 里的 stdin 已经被 heredoc
#    (也就是脚本自己) 占住了, 此时 sys.stdin.read() 读到的是空串 —— 于是横幅永远识别不出来,
#    而函数照常返回。实测踩过: 用真实正文跑出来 0 行输出、横幅原封不动留在 Release 上。
strip_unsigned_banner() {
    python3 - "$1" <<'PY'
import re, sys
lines = re.split(r'\r?\n', open(sys.argv[1], encoding="utf-8").read())
start = next((i for i, l in enumerate(lines) if re.match(r'^>\s*\[!WARNING\]', l)), -1)
if start < 0:
    sys.exit(1)
end = start
while end + 1 < len(lines) and re.match(r'^>', lines[end + 1]):
    end += 1
if '未经代码签名' not in "\n".join(lines[start:end + 1]):
    sys.exit(1)          # 特征串不匹配, 拒绝删除
while end + 1 < len(lines) and lines[end + 1].strip() == "":
    end += 1
kept = (lines[:start] if start else []) + (lines[end + 1:] if end + 1 < len(lines) else [])
sys.stdout.write("\n".join(kept))
PY
}

# ============================================================================
# auto-sign —— 等 CI → 自动接签名上传
# ============================================================================
# 挂机用: 推完 tag 就可以走开, 回来时草稿 Release 上已经是签名版。对齐 release.ps1 的
# auto-sign 子命令。
#
# ★ 前提是签名会话【已经建立】。会话只活 2 小时而 CI 约 20 分钟 —— 正确顺序是先在编译机
#   桌面登录会话, 再推 tag; 等 CI 的这 20 分钟里会话一直在倒计时, 不是等完了再去登录。
#
# 中止 (Ctrl+C) 不会留下半成品: tag 与草稿 Release 都还在, 事后 sign-draft 可原样接上。
do_auto_sign() {
    local v="$1" rc
    cyan "\n══ 等 CI 并自动签名上传  v$v ══"
    gray "  随时可 Ctrl+C 中止 —— tag 与草稿 Release 都不会丢, 事后 sign-draft 接着跑即可。"
    do_wait "$v" || return 1
    AUTO_YES=1
    do_sign_draft "$v"; rc=$?
    AUTO_YES=0
    return "$rc"
}

# ============================================================================
# withdraw-beta —— docs/design/release-from-linux.md 第 11 节「撤回坏 beta」的固化
# ============================================================================
# 只撤 beta, 不碰正式版: 目标必须是带 '-' 的预发布, 且 GitHub 上若有 Release 必须勾着 pre-release。
# 顺序不能换 (为什么见设计文档): 先把 GitHub 预发布改回草稿, 再跑 release-published.yml 的撤回,
# 最后看文档仓的撤回 PR 合并。已升上来的用户不会被降级, 只是不再收到它。
DOCS_REPO="huanfeng/WindInputDocs"

do_withdraw_beta() {
    local v="$1" tag="v$1" rel info isdraft ispre since run st concl waited=0 pr n
    [[ "$v" == *-* ]] || { err "withdraw-beta 只撤预发布 (版本号带 -beta.N 之类): $v"; return 1; }
    require_gh || return 1

    cyan "\n══ 撤回 beta  $tag ══"
    # 1) GitHub Release: 还是已发布的预发布就先改回草稿 (已是草稿 / 已删则跳过)。
    for rel in "$tag" "$v"; do
        info="$(gh release view "$rel" -R "$GH_REPO" --json isDraft,isPrerelease -q '"\(.isDraft) \(.isPrerelease)"' 2>/dev/null)" && break
        info=""
    done
    if [ -n "$info" ]; then
        isdraft="${info% *}"; ispre="${info#* }"
        if [ "$isdraft" = false ] && [ "$ispre" != true ]; then
            err "  ✗ $rel 是【正式版】Release (没勾 pre-release), 拒绝撤回。"; return 1
        fi
        if [ "$isdraft" = false ]; then
            warn "  GitHub 上的预发布 $rel 还在公开状态: 要先改回草稿, 否则 R2 删包后下载会回落到它。"
            confirm "把 $rel 改回草稿并继续撤回?" n || { gray "已取消。"; return 1; }
            gh release edit "$rel" -R "$GH_REPO" --draft=true >/dev/null || { err "  ✗ 改回草稿失败"; return 1; }
            say "  ✓ $rel 已改回草稿"
        else
            gray "  GitHub Release $rel 已是草稿, 跳过。"
            confirm "继续撤回 $tag ?" n || { gray "已取消。"; return 1; }
        fi
    else
        gray "  GitHub 上没有 $tag 的 Release (已删或从未发布), 跳过第 1 步。"
        confirm "继续撤回 $tag ?" n || { gray "已取消。"; return 1; }
    fi

    # 2) 触发撤回 (清 R2 三份 latest*.json 的 beta + 删包 + 通知文档仓)。
    since="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    gh workflow run release-published.yml -R "$GH_REPO" --ref main -f "tag=$tag" -f withdraw_beta=true \
        || { err "  ✗ 触发 release-published.yml 失败"; return 1; }
    for _ in $(seq 1 12); do
        sleep 5
        run="$(gh run list --workflow release-published.yml -R "$GH_REPO" --event workflow_dispatch --limit 5 \
            --json databaseId,createdAt -q "[.[] | select(.createdAt >= \"$since\")][0].databaseId" 2>/dev/null | grep -v '^null$')"
        [ -n "$run" ] && break
    done
    [ -n "$run" ] || { err "  ✗ 1 分钟内没看到撤回的 run。gh run list --workflow release-published.yml -R $GH_REPO"; return 1; }
    gray "  run $run  ($(gh run view "$run" -R "$GH_REPO" --json url -q .url 2>/dev/null))"
    while :; do
        st="$(gh run view "$run" -R "$GH_REPO" --json status -q .status 2>/dev/null)"
        [ "$st" = completed ] && break
        printf '\r%b  [%4ds] %s ...%b' "$C_GRAY" "$waited" "${st:-查询中}" "$C_RESET"
        sleep 10; waited=$((waited + 10))
    done
    printf '\r%*s\r' 60 ''
    concl="$(gh run view "$run" -R "$GH_REPO" --json conclusion -q .conclusion 2>/dev/null)"
    gh run view "$run" -R "$GH_REPO" --json jobs -q '.jobs[] | "  \(.conclusion)\t\(.name)"' 2>/dev/null
    if [ "$concl" != success ]; then
        err "\n撤回 run 的结论是 $concl —— R2 / 文档站可能处于半撤回状态。"
        gray "  gh run view $run --log-failed -R $GH_REPO"
        gray "  恢复步骤见 docs/design/release-from-linux.md 第 11 节「并发与恢复」。"
        return 1
    fi
    say "  ✓ R2 清单已清、包已删, 已通知文档仓"

    # 3) 文档仓的撤回 PR: 合并后文档站那份 latest*.json 才清掉 beta。
    cyan "\n等文档仓的撤回 PR 合并 ..."
    for _ in $(seq 1 18); do
        pr="$(gh pr list -R "$DOCS_REPO" --state merged --search "同步更新日志 $v" --limit 3 \
            --json number,mergedAt -q "[.[] | select(.mergedAt >= \"$since\")][0].number" 2>/dev/null | grep -v '^null$')"
        [ -n "$pr" ] && break
        sleep 10
    done
    if [ -n "$pr" ]; then
        say "  ✓ 文档仓 PR #$pr 已合并"
    else
        warn "  ⚠️ 3 分钟内没看到撤回 PR 合并 (自动合并可能还在排队, 或共用分支 auto/sync-changelog 被别的同步重置)。"
        gray "    先看 gh pr list -R $DOCS_REPO; 丢了就重发: gh api repos/$DOCS_REPO/dispatches \\"
        gray "      -f event_type=changelog-updated -f 'client_payload[tag]=$tag' -F 'client_payload[withdraw_beta]=true'"
    fi

    # 4) 收尾提示: 测试用 / 确认作废的 Release 与 tag 不自动删 (删 tag 不可逆)。
    gray "\n  收尾: 不再需要的 GitHub Release / tag 请自行删除: gh release delete $tag -R $GH_REPO --cleanup-tag"
    gray "  CDN (EdgeOne) 可能还缓存着已删的包与旧清单一段时间, 属正常。"
    return 0
}

# ============================================================================
# 交互菜单
# ============================================================================
# 无参数直接跑进这里 (对齐 dev.sh 与 release.ps1 的习惯); 子命令仍可单独调, CI/脚本用那个。
pause() { printf '\n'; read -e -r -p "按回车继续..." _; }

# 菜单数据带缓存: menu_refresh 要跑 git ls-remote (联网, 1~2 秒), 每次操作完回到菜单都
# 重查一遍会把「看一眼状态」变成等待。只有 push 会改变这几个值, 所以只在它之后置脏;
# 想手动重查按 r。
MENU_DIRTY=1
MENU_BASE=""; MENU_LATEST=""; MENU_FILEVER=""; MENU_AHEAD=""; MENU_BRANCH=""
menu_refresh() {
    printf '%b正在查询远端 tag ...%b\r' "$C_GRAY" "$C_RESET"
    MENU_BRANCH="$(manifest_branch)"
    MENU_LATEST="$(latest_remote_version)"
    MENU_FILEVER="$(tr -d '[:space:]' < "$VERSION_FILE" 2>/dev/null)"
    MENU_BASE="$(bump_base)"
    # 不 fetch: 菜单要快, 这里只是给个量级提示。真正的把关在 [1] 预检里 (那边会 fetch)。
    MENU_AHEAD="$(git -C "$PRODUCT_ROOT" rev-list --count "origin/$MENU_BRANCH..HEAD" 2>/dev/null || echo '?')"
    printf '%*s\r' 30 ''
}

show_menu() {
    local sep
    sep="$(printf '=%.0s' $(seq 1 64))"
    clear 2>/dev/null || true
    printf '%b%s%b\n' "$C_CYAN" "$sep" "$C_RESET"
    printf '%b  WindInput 发版  (Linux; 签名委托编译机 %s)%b\n' "$C_CYAN" "${WIND_BUILD_REMOTE:-未配置 build.local}" "$C_RESET"
    printf '%b%s%b\n' "$C_CYAN" "$sep" "$C_RESET"
    printf '  最新已发布 tag : '
    if [ -n "$MENU_LATEST" ]; then say "v$MENU_LATEST"; else warn "(无)"; fi
    printf '  docs/VERSION   : %s' "${MENU_FILEVER:-?}"
    gray "   (本地构建占位, 非版本真源)"
    printf '  主仓待推提交   : %s 个' "$MENU_AHEAD"
    gray "   (分支 $MENU_BRANCH; 未 fetch, 仅供参考)"
    printf '%b%s%b\n\n' "$C_CYAN" "$sep" "$C_RESET"

    printf '%b  发布 (按顺序走):%b\n' "$C_YELLOW" "$C_RESET"
    printf '    1  预检        '; gray "四仓 / gh / 编译机 / 签名会话; 不做任何改动"
    printf '    2  发布 Patch  '; say "v$MENU_BASE  →  v$(bump_version "$MENU_BASE" patch)"
    printf '    3  发布 Minor  '; say "v$MENU_BASE  →  v$(bump_version "$MENU_BASE" minor)"
    if [[ "$MENU_BASE" == *-* ]]; then
        gray "                   (预发布转正: 2/3 都发 v${MENU_BASE%%-*}; 下一个 beta 或跳号用 5)"
    fi
    printf '    4  发布当前版  '
    if [ -n "$MENU_LATEST" ] && [ "$MENU_BASE" = "$MENU_LATEST" ]; then
        printf 'v%s' "$MENU_BASE"; warn "   ⚠️ 远端已有此 tag —— 选它会 force 重发 (仅限草稿)"
    else
        printf 'v%s' "$MENU_BASE"; gray "   (docs/VERSION 的版本; 远端尚无此 tag)"
    fi
    printf '    5  指定版本    '; gray "自己输入 x.y.z 或 x.y.z-beta.N"
    printf '\n'
    printf '%b  发布之后 (下面三项操作 %s):%b\n' "$C_YELLOW" "$(if [ -n "$MENU_LATEST" ]; then echo "v$MENU_LATEST"; else echo "最新 tag"; fi)" "$C_RESET"
    printf '    6  等 CI       '; gray "守着 release.yml 跑完 (约 20 分钟; windows 与 macos 两个 job)"
    printf '    7  签名+上传   '; gray "拉 CI 产物 → 编译机签名 → 回传 → 覆盖草稿 Release → 端到端校验"
    printf '    8  只上传      '; gray "签名已出而上传失败时的恢复路径 (不重签, 不扣配额)"
    printf '    9  等CI+签名   '; gray "守着 CI 跑完再自动接 [7]; 推完 tag 就能走开 (需签名会话已建立)"
    printf '\n'
    printf '%b  其它:%b\n' "$C_YELLOW" "$C_RESET"
    printf '    s  状态        '; gray "四仓分支 / 待推 / 脏文件 (不联网)"
    printf '    w  撤回 beta   '; gray "撤回坏的测试版 (只清 beta, 不降级已升的用户; 正式版不受影响)"
    printf '    r  刷新        '; gray "重查远端 tag (上面几个值是进菜单时取的, 不会自己变)"
    printf '    h  帮助        '; gray "子命令用法"
    printf '    q  退出\n'
    printf '%b%s%b\n' "$C_CYAN" "$sep" "$C_RESET"
    gray "  ★ 时序: 先在编译机桌面登录签名会话 (2 小时时限) 再发布, CI 跑完时会话才还有效。"
}

# 6/7/8/9 处理的版本: 远端版本号最大的 tag。
menu_target_version() {
    [ -n "$MENU_LATEST" ] && { printf '%s\n' "$MENU_LATEST"; return 0; }
    err "远端没有 v* tag, 没有可处理的版本。"
    return 1
}

menu_loop() {
    local choice v rc
    # 菜单要交互式终端; 管道 / CI 里请用子命令。
    if [ ! -t 0 ]; then
        err "当前不是交互式终端, 无法显示菜单。"
        gray "  请改用子命令: release.sh check|status|push|wait|sign-draft|upload"
        return 1
    fi
    while :; do
        # 每轮开头复位: do_auto_sign 正常走完会自己复位, 但它中途失败返回时若哪天加了
        # 提前 return, 残留的 AUTO_YES=1 会让后面手动选的操作全部静默自动确认。
        AUTO_YES=0
        if [ "$MENU_DIRTY" = 1 ]; then menu_refresh; MENU_DIRTY=0; fi
        show_menu
        printf '\n'
        read -e -r -p "请选择: " choice
        choice="$(printf '%s' "$choice" | tr '[:upper:]' '[:lower:]' | tr -d '[:space:]')"
        rc=0
        case "$choice" in
            "")  continue ;;
            q)   gray "已退出。"; return 0 ;;
            1)   do_check; rc=$? ;;
            2)   v="$(bump_version "$MENU_BASE" patch)"; do_push "$v"; rc=$?; MENU_DIRTY=1 ;;
            3)   v="$(bump_version "$MENU_BASE" minor)"; do_push "$v"; rc=$?; MENU_DIRTY=1 ;;
            4)   if [ -n "$MENU_LATEST" ] && [ "$MENU_BASE" = "$MENU_LATEST" ]; then
                     printf '\n'
                     warn "远端已有 v$MENU_BASE —— 重发会用 --force 覆盖该 tag。"
                     gray "  只有该版本的 Release 还是草稿时才允许, 脚本会先查一遍。"
                     if confirm "确认 force 重发 v$MENU_BASE ?" n; then
                         do_push "$MENU_BASE" 1; rc=$?
                     else
                         gray "已取消。"; rc=0
                     fi
                 else
                     do_push "$MENU_BASE"; rc=$?
                 fi
                 MENU_DIRTY=1 ;;
            5)   printf '\n'; read -e -r -p "版本号 (x.y.z 或 x.y.z-beta.N, 不带 v): " v
                 v="$(printf '%s' "$v" | tr -d '[:space:]')"
                 if valid_version "$v"; then do_push "$v"; rc=$?; MENU_DIRTY=1
                 else err "版本号格式应为 x.y.z 或 x.y.z-beta.N (不带 v): $v"; rc=1; fi ;;
            6)   if v="$(menu_target_version)"; then do_wait "$v"; rc=$?; else rc=1; fi ;;
            7)   if v="$(menu_target_version)"; then do_sign_draft "$v"; rc=$?; else rc=1; fi ;;
            8)   if v="$(menu_target_version)"; then do_upload "$v"; rc=$?; else rc=1; fi ;;
            9)   if v="$(menu_target_version)"; then do_auto_sign "$v"; rc=$?; else rc=1; fi ;;
            w)   printf '\n'; read -e -r -p "要撤回的 beta 版本号 (x.y.z-beta.N, 不带 v): " v
                 v="$(printf '%s' "${v#v}" | tr -d '[:space:]')"
                 if valid_version "$v" && [[ "$v" == *-* ]]; then do_withdraw_beta "$v"; rc=$?
                 else err "需要预发布版本号, 如 0.136.0-beta.1: $v"; rc=1; fi ;;
            r)   MENU_DIRTY=1; continue ;;
            s)   do_status; rc=$? ;;
            h)   usage; rc=0 ;;
            *)   err "无效选项: $choice"; sleep 1; continue ;;
        esac
        [ "$rc" -ne 0 ] && err "\n(退出码 $rc)"
        pause
    done
}

# ============================================================================
usage() {
    cat <<'USAGE'
WindInput 发版编排 (Linux 侧)

  ./scripts/release.sh status                  四仓状态一览 (只读)
  ./scripts/release.sh check                   预检: 四仓 / gh / 编译机 / 签名会话
  ./scripts/release.sh push <版本|patch|minor> [--force]
                                               四仓按序打 tag 并推送 (主仓最后);
                                               --force 覆盖已存在的同名 tag, 仅限草稿
  ./scripts/release.sh wait [版本]             等 release.yml 跑完
  ./scripts/release.sh sign-draft [版本]       拉 CI 产物 → 编译机签名 → 回传 → 上传
  ./scripts/release.sh auto-sign [版本]        等 CI 跑完再自动接 sign-draft (挂机)
  ./scripts/release.sh upload [版本]           只上传 (签名产物已在 dist/ 时的恢复路径)
  ./scripts/release.sh withdraw-beta <版本>    撤回坏 beta (仅预发布): Release 改回草稿 → R2 清单与包 → 文档仓 PR

版本号留空时取远端最新的 v* tag。完整流程与每步的检查点见
docs/design/release-from-linux.md。

★ 时序: 先在编译机桌面登录云签名会话 (2 小时时限), 再 push 触发 CI (约 20 分钟),
  这样 CI 跑完时会话仍然有效。
USAGE
}

main() {
    local cmd="${1:-}" v
    case "$cmd" in
        status)     do_status ;;
        check)      do_check ;;
        push)
            [ -n "${2:-}" ] || { err "push 需要版本号: <x.y.z[-beta.N]> | patch | minor"; return 1; }
            v="$(resolve_version "$2")" || return 1
            local f=0
            case "${3:-}" in
                --force|-f) f=1 ;;
                "")         ;;
                *)          err "push 的第三个参数只能是 --force: ${3}"; return 1 ;;
            esac
            do_push "$v" "$f" ;;
        wait)
            v="$(resolve_version "${2:-}")" || return 1
            [ -n "$v" ] || { err "取不到版本号"; return 1; }
            do_wait "$v" ;;
        auto-sign|autosign)
            v="$(resolve_version "${2:-}")" || return 1
            [ -n "$v" ] || { err "取不到版本号"; return 1; }
            do_auto_sign "$v" ;;
        sign-draft|sign)
            v="$(resolve_version "${2:-}")" || return 1
            [ -n "$v" ] || { err "取不到版本号"; return 1; }
            do_sign_draft "$v" ;;
        upload)
            v="$(resolve_version "${2:-}")" || return 1
            [ -n "$v" ] || { err "取不到版本号"; return 1; }
            do_upload "$v" ;;
        withdraw-beta|withdraw)
            [ -n "${2:-}" ] || { err "withdraw-beta 需要 beta 版本号: x.y.z-beta.N (不带 v)"; return 1; }
            valid_version "${2#v}" || { err "版本号格式应为 x.y.z-beta.N: $2"; return 1; }
            do_withdraw_beta "${2#v}" ;;
        ""|menu)    menu_loop ;;
        -h|--help|help) usage ;;
        *)          err "未知命令: $cmd"; printf '\n'; usage; return 1 ;;
    esac
}

main "$@"
