//! `wind_input path` 命令行：打印内部目录变量（`${APP_DIR}` 等）的当前取值，供外部脚本
//! 与程序定位输入法目录。
//!
//! 变量集与取值一律委托 [`wind_config::dir_var`]，与 CLI 文件参数、命令栏短语里的变量
//! 展开同源——这里打印出来的，就是那两处 `${NAME}` 会展开成的路径。纯本地，不需要 core 在线。

use serde_json::{Map, Value};

const USAGE: &str = "\
用法: wind_input path [<变量名>] [--json]

  path               列出全部目录变量，每行「变量名=路径」
  path <变量名>       只打印该目录的绝对路径（供脚本取值）
  path --json        以 JSON 对象输出全部（无法定位的为 null）
  path help          显示本帮助

变量名（不区分大小写）:
  APP_DIR      程序安装目录（wind_input.exe 所在目录）
  USER_DATA    漫游用户数据目录（受便携模式 / 自定义数据目录影响）
  LOCAL_DATA   本机用户数据目录（日志、缓存等，不随自定义数据目录走）

与 dict/phrase/backup 文件参数、命令栏短语里的 ${变量名} 展开结果一致。
目录无法定位时报错并返回 1（--json 除外，该项为 null）。";

/// 子命令入口。`args` 为 `path` 之后的参数。返回进程退出码。
pub fn run(args: &[String]) -> i32 {
    match args {
        [] => list(wind_config::dir_var),
        [a] if a == "--json" => json(wind_config::dir_var),
        [a] if matches!(a.as_str(), "help" | "--help" | "-h") => {
            println!("{USAGE}");
            0
        }
        [name] if !name.starts_with('-') => single(name, wind_config::dir_var),
        _ => {
            eprintln!("无法识别的参数: {}\n", args.join(" "));
            eprintln!("{USAGE}");
            2
        }
    }
}

/// 把用户输入的变量名规范成表里的写法；不认识返回 `None`。
///
/// 命令行参数不区分大小写，与 `${NAME}` 展开处的严格匹配不同：那边写错要原样留字面
/// 好让人看出来，这边写错有明确报错，放宽大小写只省事不藏错。
fn canonical_name(input: &str) -> Option<&'static str> {
    wind_config::dir_var_names()
        .into_iter()
        .find(|n| n.eq_ignore_ascii_case(input))
}

type Resolve = fn(&str) -> Option<std::path::PathBuf>;

fn single(input: &str, resolve: Resolve) -> i32 {
    let Some(name) = canonical_name(input) else {
        eprintln!(
            "未知目录变量: {input}（支持: {}）",
            wind_config::dir_var_help()
        );
        return 2;
    };
    match resolve(name) {
        Some(p) => {
            println!("{}", p.display());
            0
        }
        None => {
            eprintln!("无法定位 {name} 目录");
            1
        }
    }
}

/// 每行 `变量名=路径`；无法定位的那项不打 stdout（免得脚本拿到空路径），改报 stderr 并返回 1。
fn list(resolve: Resolve) -> i32 {
    let (lines, missing) = list_lines(resolve);
    for l in &lines {
        println!("{l}");
    }
    for name in &missing {
        eprintln!("无法定位 {name} 目录");
    }
    i32::from(!missing.is_empty())
}

fn list_lines(resolve: Resolve) -> (Vec<String>, Vec<&'static str>) {
    let mut lines = Vec::new();
    let mut missing = Vec::new();
    for name in wind_config::dir_var_names() {
        match resolve(name) {
            Some(p) => lines.push(format!("{name}={}", p.display())),
            None => missing.push(name),
        }
    }
    (lines, missing)
}

/// 无法定位的项输出 `null` 且仍返回 0：程序读 JSON 时按键判空即可，不必再看退出码。
fn json(resolve: Resolve) -> i32 {
    println!("{}", Value::Object(json_value(resolve)));
    0
}

fn json_value(resolve: Resolve) -> Map<String, Value> {
    wind_config::dir_var_names()
        .into_iter()
        .map(|name| {
            let v = resolve(name)
                .map(|p| Value::String(p.to_string_lossy().into_owned()))
                .unwrap_or(Value::Null);
            (name.to_string(), v)
        })
        .collect()
}

#[cfg(test)]
#[path = "path_cli_tests.rs"]
mod tests;
