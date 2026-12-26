# shellcheck shell=bash
# 随包模型的下载与校验——scripts/dev.sh 与 scripts/mac/dev.sh 共用（dev.ps1 是 PowerShell 版的同一件事）。
# 地址与 sha256 在同目录的 models.env。

# shellcheck source=models.env
. "$(dirname "${BASH_SOURCE[0]}")/models.env"

_model_sha256() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | cut -d' ' -f1
    else
        shasum -a 256 "$1" | cut -d' ' -f1   # macOS 没有 sha256sum
    fi
}

# fetch_model <url> <sha256> <dst>：dst 已在且校验相符就跳过；否则下载到 dst.part，校验通过才落位。
# 失败返回 1、不留半截文件；提示由调用方打。
fetch_model() {
    local url="$1" sha="$2" dst="$3"
    if [ -f "$dst" ] && [ "$(_model_sha256 "$dst")" = "$sha" ]; then
        return 0
    fi
    mkdir -p "$(dirname "$dst")"
    if ! curl -fsSL --retry 3 --retry-delay 2 -o "$dst.part" "$url"; then
        rm -f "$dst.part"
        return 1
    fi
    if [ "$(_model_sha256 "$dst.part")" != "$sha" ]; then
        rm -f "$dst.part"
        return 1
    fi
    mv -f "$dst.part" "$dst"
}
