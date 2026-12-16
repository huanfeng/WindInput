//! 扫源码门禁：`scripts/wind_cli.bat` 的透传名单必须与 `main` 里拦截 CLI 的子命令集逐项一致，
//! 且全文只含 ASCII。
//!
//! 扫描范围：main.rs 中 `if matches!(` 到 `) || (cfg!(windows)` 之间的字符串字面量，外加
//! 单列的 `system`；bat 中 `for %%s in (...)` 那一行。钉不住：bat 其余分支的行为（无参帮助、
//! 兼容 `config` 前缀）。两边写法改形导致提取失败时直接红，需同步改提取规则。

use std::collections::BTreeSet;

const MAIN_RS: &str = include_str!("main.rs");
const WIND_CLI_BAT: &str = include_str!("../../../scripts/wind_cli.bat");

fn main_subcommands() -> BTreeSet<String> {
    let start = MAIN_RS
        .find("if matches!(\n        sub,")
        .expect("main.rs 里找不到 CLI 拦截的 matches!");
    let rest = &MAIN_RS[start..];
    let end = rest
        .find(") || (cfg!(windows) && sub == Some(\"system\"))")
        .expect("main.rs 里找不到单列的 system 判据");
    let mut names: BTreeSet<String> = rest[..end]
        .split('"')
        .skip(1)
        .step_by(2)
        .map(str::to_string)
        .collect();
    names.insert("system".to_string());
    names
}

fn bat_passthrough() -> BTreeSet<String> {
    let line = WIND_CLI_BAT
        .lines()
        .find(|l| l.trim_start().starts_with("for %%s in ("))
        .expect("wind_cli.bat 里找不到透传名单");
    let inner = line
        .split_once('(')
        .and_then(|(_, r)| r.split_once(')'))
        .expect("透传名单括号不完整")
        .0;
    inner.split_whitespace().map(str::to_string).collect()
}

/// bat 漏掉的子命令会被兼容分支补成 `config <子命令>`，报一句无关的配置错误。
#[test]
fn bat_passthrough_matches_main_dispatch() {
    let main = main_subcommands();
    assert!(main.contains("config"), "提取规则失效: {main:?}");
    assert_eq!(bat_passthrough(), main);
}

/// cmd 按控制台代码页（中文系统为 GBK）解析 bat，UTF-8 注释会吞掉换行、把残片当命令执行，
/// 每次调用都多出两行「不是内部或外部命令」。
#[test]
fn bat_is_ascii_only() {
    assert!(WIND_CLI_BAT.is_ascii());
}
