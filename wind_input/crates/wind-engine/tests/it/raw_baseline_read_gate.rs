//! 类型级默认（`codetable` / `mix` / `english` 三个基线镜像）的**读取点守门**。
//!
//! 它们只是「方案没写的项」的兜底基线，不是生效值：用户在设置页改的是方案级设置，基线
//! 里永远是出厂值。生产代码直接读基线的字段，就会漏掉方案级设置——配了不生效，且在没有
//! 方案级设置的开发机上永远复现不出来（自动造词草稿层、英文混入的失效级联都栽过）。
//!
//! 约束：
//! 1. 基线 Mutex 只能经 `codetable_base()` / `mix_base()` / `english_base()` 读（各一处），
//!    赋值（`*self.x.lock() = ..`）不算读。
//! 2. `build_engine` 里作为参数传入的 `codetable_cfg` 只能整体传递或折叠，不得 `.字段` 直读。
//!
//! 钉不住：拿到基线快照后再读它的字段（要靠命名与审查）；`manager.rs` 之外的文件。

/// 去掉注释行、压平空白；链式调用的换行（`self\n.codetable`）并回成 `self.codetable`，
/// 但词与词之间保留一个空格（`if codetable_cfg.x` 不能粘成 `ifcodetable_cfg.x`）。
fn squash(src: &str) -> String {
    let body: Vec<&str> = src
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect();
    body.join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace(" .", ".")
}

/// 非赋值的 `self.<field>.lock()` 次数。
fn raw_reads(code: &str, field: &str) -> usize {
    let needle = format!("self.{field}.lock()");
    code.match_indices(&needle)
        .filter(|(i, _)| !code[..*i].ends_with('*'))
        .count()
}

/// `codetable_cfg.<字段>` 直读的次数（`codetable_cfg,` / `&codetable_cfg` 传参不算）。
fn field_reads(code: &str, var: &str) -> usize {
    let needle = format!("{var}.");
    code.match_indices(&needle)
        .filter(|(i, _)| {
            let before = code[..*i].chars().next_back();
            !before.is_some_and(|c| c.is_alphanumeric() || c == '_')
        })
        .count()
}

fn manager_src() -> String {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/manager.rs");
    let src = std::fs::read_to_string(p).unwrap();
    // 只看生产段。
    let end = src.find("#[cfg(test)]\nmod ").unwrap_or(src.len());
    squash(&src[..end])
}

#[test]
fn baselines_are_read_only_through_their_accessors() {
    let code = manager_src();
    for field in ["codetable", "mix", "english"] {
        assert_eq!(
            raw_reads(&code, field),
            1,
            "`self.{field}.lock()` 的读取只允许出现在 `{field}_base()` 一处；\
             要生效值请用 `*_settings_of` / `effective_codetable`"
        );
    }
}

#[test]
fn build_engine_never_reads_fields_of_the_unfolded_codetable_baseline() {
    let code = manager_src();
    assert_eq!(
        field_reads(&code, "codetable_cfg"),
        0,
        "`codetable_cfg` 是未折叠的基线，只能整体传递或交给 `codetable_baseline` 折叠；\
         读字段请用折叠后的 `eff`"
    );
}

#[test]
fn scanner_catches_raw_reads_and_ignores_assignments() {
    let bad = squash("let g = self\n.codetable\n.lock()\n.clone();");
    assert_eq!(raw_reads(&bad, "codetable"), 1);
    let assign = squash("*self.codetable.lock().unwrap() = x;");
    assert_eq!(raw_reads(&assign, "codetable"), 0);
    assert_eq!(
        field_reads(
            &squash("if codetable_cfg.auto_phrase.enabled {"),
            "codetable_cfg"
        ),
        1
    );
    assert_eq!(
        field_reads(&squash("f(codetable_cfg, &codetable_cfg)"), "codetable_cfg"),
        0
    );
}
