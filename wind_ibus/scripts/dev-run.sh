#!/usr/bin/env bash
# 本地开发启动脚本：先拉起 core 服务，再起 IBus 前端。
set -euo pipefail
REPO="$(cd "$(dirname "$0")/../.." && pwd)"
(cd "$REPO/wind_input" && cargo build --release -p wind_service --features linux-host &>/dev/null)
(cd "$REPO/wind_input" && CARGO_TARGET_DIR="$REPO/wind_input/target" cargo run --release \
    -p wind_service --features linux-host &>/tmp/wind_service.log &)
sleep 1
cd "$REPO/wind_ibus" && cargo run --release
