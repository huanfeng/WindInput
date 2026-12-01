#!/usr/bin/env bash
# 护栏：tests/it/ 里的测试共用一个进程并行跑，不得读写进程级状态（规则见 AGENTS.md「集成测试组织」）。
# 命中即失败；确属误报时在该文件里写一行 `// it-allow-global: <理由>` 放行。
#
#   scripts/check-it-tests.sh
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"

# 进程级状态的写入口：环境变量 / 当前目录 / 静态变量 / 改全局的 setter 与注册钩子
PATTERN='set_var|remove_var|set_current_dir|static (mut )?[A-Z_0-9]+:|lazy_static|OnceLock|OnceCell|thread_local|'
PATTERN+='set_dir_override|set_[a-z_]*hook\(|register_data_root|startup_trace|variant::set_|install_root|MobileCore::new'

bad=0
while IFS= read -r f; do
    grep -q 'it-allow-global' "$f" && continue
    # 纯注释行不算（注释里提到 MobileCore::new 之类很常见）
    if hits=$(grep -n -E "$PATTERN" "$f" | grep -v -E '^[0-9]+:[[:space:]]*//'); then
        echo "✗ ${f#"$ROOT"/}"
        echo "$hits" | head -3 | sed 's/^/    /'
        bad=1
    fi
done < <(find "$ROOT/wind_input" -path '*/tests/it/*.rs' ! -name main.rs ! -path '*/target/*')

if [ "$bad" -ne 0 ]; then
    echo
    echo "以上测试读写进程级状态，不能放在 tests/it/（同进程并行会互相踩）：" >&2
    echo "把它挪回 tests/ 下独立成文件，详见 AGENTS.md「集成测试组织」。" >&2
    exit 1
fi
echo "tests/it 护栏：通过"
