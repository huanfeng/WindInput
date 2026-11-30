#!/usr/bin/env bash
# 本机 cargo 并发槽：多个会话同时全量编译测试会把机器挤到负载数百，每个都慢数倍。
# 用 flock 限制同一时刻最多 WIND_CARGO_SLOTS 个（默认 3）；0 = 不限制。
# 只管经过本函数的调用（dev.sh 的 t / tt）；直接敲 cargo 的不受约束。
#
#   cargo_slot_run cargo test -p wind-coordinator --test input_flow

cargo_slot_run() {
    local slots="${WIND_CARGO_SLOTS:-3}" dir="${XDG_RUNTIME_DIR:-/tmp}" i fd
    if [ "$slots" -le 0 ] || ! command -v flock >/dev/null 2>&1; then
        "$@"; return $?
    fi
    # 先非阻塞地找空槽；都满了就在随机槽上排队（避免全堵在同一把锁上）
    for ((i = 0; i < slots; i++)); do
        exec {fd}>"$dir/windinput-cargo-slot.$i"
        if flock -n "$fd"; then
            "$@"; local rc=$?; exec {fd}>&-; return $rc
        fi
        exec {fd}>&-
    done
    i=$((RANDOM % slots))
    echo "[cargo-slot] ${slots} 个并发槽都被占用，排队等待（WIND_CARGO_SLOTS=0 可关闭）..." >&2
    exec {fd}>"$dir/windinput-cargo-slot.$i"
    flock "$fd"
    "$@"; local rc=$?; exec {fd}>&-; return $rc
}
