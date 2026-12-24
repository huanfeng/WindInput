//! wind-cmdbar: 命令栏系统（表达式解析、求值、内置函数、动作服务）
//!
//! 对照 Go `wind_input/internal/cmdbar/` 完整移植。流水线：
//! `parse(src) -> Phrase` → `evaluate(phrase, ctx, reg) -> (display, actions)`
//! → 宿主选中候选时 `action.run(ctx, reg)` 执行（文本上屏 / 副作用）。
//!
//! `$SS` 字符串组 / `$AA` 字符组（`$SS` 的逐字符简写）数组短语经 [`eval::expand_array`]
//! 展开为多个候选。

pub mod action;
pub mod ast;
pub mod context;
pub mod error;
pub mod eval;
pub mod funcs;
pub mod lint;
pub mod parser;
pub mod phrase;
pub mod registry;
pub mod services;

pub use action::{ActionKind, ResolvedAction};
pub use ast::{ArrayPhrase, CommandPhrase, Expr, ModValue, Modifiers, OnError, Phrase};
pub use context::{EvalContext, History, MemoryContext, SyncClip};
pub use error::{CmdbarError, Result};
pub use eval::{ArrayElement, ArrayExpansion, Evaluated, evaluate, expand_array};
pub use funcs::action::validate_toast_args;
pub use funcs::value::generate_uuid;
pub use lint::{Hint, lint_parsed, lint_phrase};
pub use parser::{contains_marker_call, parse};
pub use phrase::{PhraseEval, evaluate_phrase, is_cmdbar_grammar, plain_type_text, run_actions};
pub use registry::{Category, FuncSpec, Registry, default_registry};
pub use services::{
    CliSpawn, ClipboardService, ConfigService, DEFAULT_CLI_WAIT_MS, DictService, ImeController,
    KeyInjector, NotifyService, ProcSpawn, ProcessRunner, SearchEngine, Services, ToastSpec,
    UrlOpener,
};

/// 文本里调用了哪些有副作用的函数（`名字(` 形式，名字可含 `.`，如 `proc.run`）：
/// 查 [`default_registry`] 且 `pure == false` 的，去重保序。只用于安装提示，宁多勿漏，
/// 不区分引号内外。
pub fn effect_functions_in(text: &str) -> Vec<String> {
    let reg = default_registry();
    let b = text.as_bytes();
    let is_ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if !is_ident(b[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len()
            && (is_ident(b[i]) || (b[i] == b'.' && i + 1 < b.len() && is_ident(b[i + 1])))
        {
            i += 1;
        }
        // 名字与括号之间容许空白（提示用途，宁多勿漏）
        let mut j = i;
        while b.get(j).is_some_and(|c| *c == b' ' || *c == b'\t') {
            j += 1;
        }
        if b.get(j) == Some(&b'(') {
            let name = &text[start..i];
            if reg.lookup(name).is_some_and(|f| !f.pure) && !out.iter().any(|n| n == name) {
                out.push(name.to_string());
            }
        }
    }
    out
}

#[cfg(test)]
#[path = "lib_integration_tests.rs"]
mod integration_tests;
