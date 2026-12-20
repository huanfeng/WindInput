//! 进程内的 CLI（`wind.cli(...)` 在手机端的落点）。
//!
//! 电脑端 `wind.cli` 另起本程序的子进程，子进程再经 RPC 回连主进程。手机端没有可执行文件可起，
//! 也不带 `wind-webdata`（它会把 wind-transfer / fontdb 拉回安卓依赖闭包），所以这里直接在进程内
//! 实现一个**子集**，落到 `MobileCore` 现成的方案设置接口上。
//!
//! 与电脑端的刻意差别：`schema set` 只认设置页列出的方案项（含值域校验），不能写任意键。
//! 子命令用法与电脑端一致，脚本 / 命令短语可以通用；认不出的子命令报错，不静默。

use wind_coordinator::handle_cmdbar::CliRun;

use crate::MobileCore;

const USAGE: &str = "手机端支持的 wind.cli 子命令：\n  \
    schema list\n  \
    schema get <方案id> [键]\n  \
    schema set <方案id> <键> <值>\n  \
    schema reset <方案id>";

fn ok(text: impl Into<String>) -> CliRun {
    CliRun {
        code: 0,
        stdout: text.into(),
        stderr: String::new(),
    }
}

fn fail(code: i32, text: impl Into<String>) -> CliRun {
    CliRun {
        code,
        stdout: String::new(),
        stderr: text.into(),
    }
}

/// 把进程内执行器注入协调器：之后 `wind.cli(...)` 不再起子进程。
/// 闭包只持弱引用，核心释放后命令按失败处理，不延长它的寿命。
pub(crate) fn install(core: &std::sync::Arc<MobileCore>) {
    let weak = std::sync::Arc::downgrade(core);
    core.coord
        .set_cli_runner(std::sync::Arc::new(move |args| match weak.upgrade() {
            Some(core) => run(&core, args),
            None => fail(1, "输入法核心已释放"),
        }));
}

/// 执行一条子命令。`args` 与电脑端 CLI 的参数一致（不含程序名）。
pub(crate) fn run(core: &MobileCore, args: &[String]) -> CliRun {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    match a.as_slice() {
        ["schema", "list"] => schema_list(core),
        ["schema", "get", id] => schema_get(core, id, None),
        ["schema", "get", id, key] => schema_get(core, id, Some(key)),
        ["schema", "set", id, key, value] => schema_set(core, id, key, value),
        ["schema", "reset", id] => match core.reset_schema_settings(id) {
            Ok(()) => ok(format!("✓ {id}: 已清除全部定制，恢复方案文件默认")),
            Err(e) => fail(1, e),
        },
        ["schema", ..] => fail(2, format!("schema 子命令用法不对\n{USAGE}")),
        [other, ..] => fail(
            2,
            format!("手机端暂不支持 wind.cli 子命令「{other}」\n{USAGE}"),
        ),
        [] => fail(2, USAGE),
    }
}

fn schema_list(core: &MobileCore) -> CliRun {
    let lines: Vec<String> = core
        .schemas()
        .into_iter()
        .map(|s| {
            let mark = if s.active { "*" } else { " " };
            format!("{mark} {:<20} {}", s.id, s.name)
        })
        .collect();
    ok(lines.join("\n"))
}

fn schema_get(core: &MobileCore, id: &str, key: Option<&str>) -> CliRun {
    let settings = match core.schema_settings(id) {
        Ok(s) => s,
        Err(e) => return fail(1, e),
    };
    match key {
        None => ok(settings
            .items
            .iter()
            .map(|i| format!("{} = {}", i.key, i.value))
            .collect::<Vec<_>>()
            .join("\n")),
        Some(k) => match settings.items.iter().find(|i| i.key == k) {
            Some(i) => ok(i.value.clone()),
            None => fail(1, no_such_key(id, k)),
        },
    }
}

fn schema_set(core: &MobileCore, id: &str, key: &str, value: &str) -> CliRun {
    match core.set_schema_setting(id, key, Some(value)) {
        Ok(()) => ok(format!("✓ {id}: {key} = {value}")),
        Err(e) if e.contains("没有设置项") => fail(1, no_such_key(id, key)),
        Err(e) => fail(1, e),
    }
}

fn no_such_key(id: &str, key: &str) -> String {
    format!("方案「{id}」没有设置项 {key}（手机端只能改设置页列出的项，用 schema get {id} 查看）")
}

#[cfg(test)]
#[path = "cli_inproc_tests.rs"]
mod tests;
