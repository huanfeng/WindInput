//! 方案级短语加载（`[phrases]`）的端到端测试。
//!
//! 设计见 `docs/design/schema-scoped-behavior.md` §6。
//!
//! 要钉住的是「六个消费点一个都没漏」：两处候选生成（`lookup` / `lookup_prefix`）、两处
//! 「这个码位归短语管」的判据（`phrase_owns_code` 内含 `has_exact_code` + `has_longer_code`、
//! `phrase_has_exact_code`）、临英两处。只漏 `phrase_owns_code` 时短语候选消失但顶码仍被
//! 否决，表现为打字卡住不上屏且零日志，见 `phrases_off_does_not_veto_top_code`。
//!
//! 编译期强制（`PhraseScope` 是必填参数）挡「新增查询方法时忘了过滤」；本文件挡「传了 scope
//! 但传错了口径」。

use std::path::PathBuf;
use std::sync::Arc;
use wind_bridge::handler::{KeyEventData, MessageHandler};
use wind_config::Config;
use wind_coordinator::Coordinator;
use wind_ipc::protocol::EVENT_KEY_DOWN;
use wind_phrase::PhraseSeed;

fn data_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../build_dev/data")
}

fn has_wubi() -> bool {
    data_dir().join("schemas/wubi86.schema.toml").exists()
}

fn key(vk: u32) -> KeyEventData {
    KeyEventData {
        key_code: vk,
        scan_code: 0,
        modifiers: 0,
        event_type: EVENT_KEY_DOWN,
        toggles: 0,
        event_seq: 0,
        prev_char: 0,
        seq_char: 0,
    }
}

/// 造一个只含 `[phrases]` 段的方案 override。
fn phrases_override(tag: &str, schema_id: &str, body: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("wind_phscope_{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{schema_id}.toml")),
        format!("[phrases]\n{body}\n"),
    )
    .unwrap();
    dir
}

fn cfg() -> Config {
    let mut c = Config::default();
    c.schema.available = vec!["wubi86".into()];
    c.schema.active = "wubi86".into();
    c.input.default.chinese_mode = true;
    c
}

fn seed(code: &str, text: &str, category: &str) -> PhraseSeed {
    PhraseSeed {
        code: code.into(),
        text: text.into(),
        weight: 5000,
        position: 0,
        is_system: true,
        category: category.into(),
        group: String::new(),
    }
}

/// 装一批带分类的短语。`a`/`aa` 刻意与五笔码位重叠，用于观察顶码是否被否决。
fn install(coord: &Coordinator) {
    coord.debug_install_phrases(vec![
        seed("aa", "未分类短语", ""),
        seed("aab", "更长的未分类", ""),
        seed("ab", "工作短语", "工作"),
        seed("ac", "日期短语", "日期"),
    ]);
}

fn coord_with(tag: &str, body: &str) -> Arc<Coordinator> {
    let ov = phrases_override(tag, "wubi86", body);
    Coordinator::new_headless_with_override(cfg(), Some(&data_dir()), Some(ov))
}

fn page_contains(coord: &Coordinator, text: &str) -> bool {
    coord.debug_page_texts().iter().any(|t| t == text)
}

/// 打一串码（小写字母）。
fn type_code(coord: &Coordinator, code: &str) {
    for c in code.chars() {
        coord.handle_key_event(&key((c.to_ascii_uppercase() as u32) & 0xFF));
    }
}

// ───────────────────── enabled ─────────────────────

/// 默认（不写 `[phrases]`）全部加载——这是本功能的零回归基线。
#[test]
fn phrases_load_by_default() {
    if !has_wubi() {
        eprintln!("跳过：缺少 wubi86 方案");
        return;
    }
    let coord = coord_with("default", "# 空段，全部默认");
    install(&coord);
    type_code(&coord, "aa");
    assert!(
        page_contains(&coord, "未分类短语"),
        "默认应加载全部短语，实得 {:?}",
        coord.debug_page_texts()
    );
}

/// `enabled = false` ⇒ 短语候选整体消失。
#[test]
fn phrases_off_removes_all_phrase_candidates() {
    if !has_wubi() {
        eprintln!("跳过：缺少 wubi86 方案");
        return;
    }
    let coord = coord_with("off", "enabled = false");
    install(&coord);
    type_code(&coord, "aa");
    let page = coord.debug_page_texts();
    assert!(
        !page.iter().any(|t| t.contains("短语")),
        "关掉后不应有任何短语候选，实得 {page:?}"
    );
}

/// `enabled = false` ⇒ 短语不再否决顶码（`phrase_owns_code`）。漏接时候选已无短语、顶码却仍被
/// 拒，按键毫无反应。判据用「有没有上屏」，「候选里有没有短语」在漏接时照样通过。
#[test]
fn phrases_off_does_not_veto_top_code() {
    if !has_wubi() {
        eprintln!("跳过：缺少 wubi86 方案");
        return;
    }
    // 顶码默认关（出厂 true、Config::default() false），必须显式打开，否则测的是关着的功能。
    let mut c = cfg();
    c.schema.codetable.top_code_commit = true;
    let ov = phrases_override("veto", "wubi86", "enabled = false");
    let coord = Coordinator::new_headless_with_override(c, Some(&data_dir()), Some(ov));
    // 装一条比满码长的短语：码表侧既无精确匹配也无更长后继，正是 `phrase_owns_code` 要管的形态。
    coord.debug_install_phrases(vec![seed("aaaaa", "五码短语", "")]);

    // 打满 4 码 + 第 5 码：短语层若仍在管这个码位，第 5 码会被否决顶码。
    type_code(&coord, "aaaa");
    let before = coord.debug_page_texts();
    assert!(
        !before.iter().any(|t| t == "五码短语"),
        "关掉后候选里不该有短语（这条是前置条件，不是本用例的重点）：{before:?}"
    );
    // 关键断言：`aaaaa` 这个码位不再归短语管。
    assert!(
        !coord.debug_phrase_owns_code("aaaa"),
        "enabled = false 后短语层不得再声称拥有该码位——否则顶码与自动上屏被静默否决，\
         用户看到的是「打字卡住不上屏」且没有任何日志"
    );
    assert!(
        !coord.debug_phrase_owns_code("aaaaa"),
        "精确码同理（has_exact_code 那一半）"
    );
}

/// 反向对照：开着时短语确实拥有该码位；没有这条，「恒不否决」也能让上面那条通过。
#[test]
fn phrases_on_does_veto_top_code() {
    if !has_wubi() {
        eprintln!("跳过：缺少 wubi86 方案");
        return;
    }
    let coord = coord_with("veto_on", "# 默认开");
    coord.debug_install_phrases(vec![seed("aaaaa", "五码短语", "")]);
    assert!(
        coord.debug_phrase_owns_code("aaaa"),
        "开着时 `aaaa` 还能续打成 `aaaaa`，该码位归短语管（has_longer_code 那一半）"
    );
    assert!(coord.debug_phrase_owns_code("aaaaa"), "精确码同理");
}

// ───────────────────── categories ─────────────────────

/// 白名单：只加载列出的分类。
#[test]
fn categories_whitelist() {
    if !has_wubi() {
        eprintln!("跳过：缺少 wubi86 方案");
        return;
    }
    let coord = coord_with("white", r#"categories = ["工作"]"#);
    install(&coord);
    type_code(&coord, "ab");
    assert!(
        page_contains(&coord, "工作短语"),
        "白名单内的应加载，实得 {:?}",
        coord.debug_page_texts()
    );
    assert!(
        !coord.debug_phrase_owns_code("ac"),
        "白名单外的分类不该再占码位"
    );
    assert!(
        !coord.debug_phrase_owns_code("aa"),
        "★ 未分类（category == \"\"）不在白名单里 ⇒ 一并被滤掉。\
         这正是「分类 UI 落地前所有存量短语都是未分类」的那个坑"
    );
}

/// 空串 `""` 显式匹配未分类短语；不引入 `default` 之类的映射名，存储层本来就是空串。
#[test]
fn empty_category_string_matches_uncategorized() {
    if !has_wubi() {
        eprintln!("跳过：缺少 wubi86 方案");
        return;
    }
    let coord = coord_with("uncat", r#"categories = ["", "工作"]"#);
    install(&coord);
    assert!(coord.debug_phrase_owns_code("aa"), "空串应匹配未分类");
    assert!(coord.debug_phrase_owns_code("ab"), "同时列出的分类也要在");
    assert!(!coord.debug_phrase_owns_code("ac"), "未列出的仍被滤掉");
}

/// 黑名单在白名单之后再减。
#[test]
fn exclude_subtracts_after_whitelist() {
    if !has_wubi() {
        eprintln!("跳过：缺少 wubi86 方案");
        return;
    }
    let coord = coord_with("excl", r#"exclude_categories = ["日期"]"#);
    install(&coord);
    assert!(coord.debug_phrase_owns_code("aa"), "未分类不受影响");
    assert!(coord.debug_phrase_owns_code("ab"), "其它分类不受影响");
    assert!(!coord.debug_phrase_owns_code("ac"), "被排除的分类滤掉");
}

/// 空列表 = 不施加这一项限制，不是「一条都不要」（那由 `enabled = false` 表达，设计文档 §6.2）。
#[test]
fn empty_lists_mean_no_restriction() {
    if !has_wubi() {
        eprintln!("跳过：缺少 wubi86 方案");
        return;
    }
    let coord = coord_with("empty", "categories = []\nexclude_categories = []");
    install(&coord);
    for code in ["aa", "ab", "ac"] {
        assert!(
            coord.debug_phrase_owns_code(code),
            "空列表不该滤掉任何东西，{code} 被滤了"
        );
    }
}

// ───────────────────── 短语组按方案关闭 ─────────────────────

fn grouped(coord: &Coordinator, off: &[&str]) {
    let mut seeds = vec![seed("aa", "组内短语", ""), seed("aab", "组内更长", "")];
    for s in &mut seeds {
        s.group = "g".into();
    }
    coord.debug_install_grouped_phrases(
        seeds,
        vec![wind_phrase::PhraseGroupRule {
            id: "g".into(),
            enabled: true,
            off_schemas: off.iter().map(|s| s.to_string()).collect(),
        }],
    );
}

/// 组在当前方案关闭：候选里没有它（`lookup`），它也不再占码位（`phrase_owns_code`）——后者漏接时
/// 打字卡住不上屏。别的方案关闭不影响当前方案。
#[test]
fn group_off_for_active_schema_hides_and_releases_code() {
    if !has_wubi() {
        eprintln!("跳过：缺少 wubi86 方案");
        return;
    }
    let coord = coord_with("group_off", "# 默认");
    grouped(&coord, &["wubi86"]);
    type_code(&coord, "aa");
    assert!(
        !page_contains(&coord, "组内短语"),
        "{:?}",
        coord.debug_page_texts()
    );
    assert!(!coord.debug_phrase_owns_code("aa"));
    assert!(!coord.debug_phrase_owns_code("aab"));

    let coord = coord_with("group_other", "# 默认");
    grouped(&coord, &["pinyin"]);
    type_code(&coord, "aa");
    assert!(
        page_contains(&coord, "组内短语"),
        "{:?}",
        coord.debug_page_texts()
    );
    assert!(coord.debug_phrase_owns_code("aa"));
}

/// 混输按混输自己的 id 判，不看成员：写成员 id 不关，写混输 id 才关。
#[test]
fn group_off_uses_mixed_schema_own_id() {
    if !data_dir()
        .join("schemas/wubi86_pinyin.schema.toml")
        .exists()
    {
        eprintln!("跳过：缺少 wubi86_pinyin 方案");
        return;
    }
    let mut c = cfg();
    c.schema.available = vec!["wubi86_pinyin".into()];
    c.schema.active = "wubi86_pinyin".into();
    let coord = Coordinator::new_headless(c.clone(), Some(&data_dir()));
    grouped(&coord, &["wubi86", "pinyin"]);
    assert!(coord.debug_phrase_owns_code("aa"), "成员 id 不算");
    let coord = Coordinator::new_headless(c, Some(&data_dir()));
    grouped(&coord, &["wubi86_pinyin"]);
    assert!(!coord.debug_phrase_owns_code("aa"));
}
