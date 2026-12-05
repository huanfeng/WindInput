//! 空码顶功（`schema.codetable.top_on_empty`）：整串没有候选、去掉末码后仍有候选时，
//! 把前一段的高亮候选顶上屏，末码留下续打；不受满码长限制。
//!
//! 数据前提（`wubi86_jidian.dict.yaml`）：`blh` 只有「阵」（常用字档）、没有 `blh*` 的更长码，
//! `blha` 不存在；`ffff` 有「土 / 垚」、`ffffa` 不存在；`aa` 有「式 / 戒」，且 `aaa` 存在（还能续打，不算空码）；`a` = 「工 / 戈」。
//!
//! ⚠️ 依赖 `build_dev/data` 真实词库；缺失时**静默跳过**（判据是耗时 0.00s）。

use std::path::PathBuf;
use std::sync::Arc;
use wind_bridge::handler::{KeyAction, KeyEventData, MessageHandler};
use wind_config::Config;
use wind_coordinator::Coordinator;
use wind_ipc::protocol::EVENT_KEY_DOWN;

const VK_DOWN: u32 = 0x28;

fn data_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../build_dev/data")
}

fn has_data() -> bool {
    let d = data_dir();
    d.join("schemas/wubi86.schema.toml").exists() && d.join("charsets").exists()
}

fn press(coord: &Coordinator, vk: u32) -> KeyAction {
    coord.handle_key_event(&KeyEventData {
        key_code: vk,
        scan_code: 0,
        modifiers: 0,
        event_type: EVENT_KEY_DOWN,
        toggles: 0,
        event_seq: 0,
        prev_char: 0,
        seq_char: 0,
    })
}

fn type_str(coord: &Coordinator, s: &str) -> KeyAction {
    let mut last = KeyAction::Consumed;
    for ch in s.chars() {
        last = press(coord, (ch.to_ascii_uppercase() as u32) & 0xFF);
    }
    last
}

fn open(top_on_empty: bool) -> Arc<Coordinator> {
    let mut cfg = Config::default();
    cfg.schema.available = vec!["wubi86".into()];
    cfg.schema.active = "wubi86".into();
    cfg.input.default.chinese_mode = true;
    cfg.schema.codetable.top_on_empty = top_on_empty;
    Coordinator::new_headless(cfg, Some(&data_dir()))
}

fn inserted(act: &KeyAction) -> Option<&str> {
    match act {
        KeyAction::InsertText { text, .. } => Some(text),
        // 默认 direct_commit：顶出的文本真提交，余码新组合延迟到触发键松开再开。
        KeyAction::CommitThenDeferComposition { commit_text, .. } => Some(commit_text),
        _ => None,
    }
}

#[test]
fn off_by_default_does_not_push() {
    if !has_data() {
        eprintln!("跳过：缺 build_dev 词库");
        return;
    }
    let c = open(false);
    let act = type_str(&c, "blha");
    assert_eq!(inserted(&act), None, "默认关：不顶功，实际 {act:?}");
}

#[test]
fn pushes_first_candidate_and_keeps_last_code() {
    if !has_data() {
        eprintln!("跳过：缺 build_dev 词库");
        return;
    }
    let c = open(true);
    type_str(&c, "blh");
    let act = press(&c, (b'A' as u32) & 0xFF);
    assert_eq!(inserted(&act), Some("阵"), "实际 {act:?}");
    assert_eq!(c.debug_input_buffer(), "a", "末码留下续打");
    assert!(
        c.debug_first_show_after_commit(),
        "余码新组合的首显要避开上屏前的旧坐标，候选窗才会跟到新插入点"
    );
    assert!(
        c.debug_page_texts().iter().any(|t| t == "工"),
        "余码 a 的候选应出现，实际 {:?}",
        c.debug_page_texts()
    );
}

#[test]
fn pushes_highlighted_candidate_not_first() {
    if !has_data() {
        eprintln!("跳过：缺 build_dev 词库");
        return;
    }
    let c = open(true);
    // 满码 4 位的 `ffff`（土 / 垚…）再打一码：超满码长，也走空码顶功。
    type_str(&c, "ffff");
    let before = c.debug_page_texts();
    assert!(before.len() >= 2, "前提：ffff 至少两项，实际 {before:?}");
    press(&c, VK_DOWN);
    let act = press(&c, (b'A' as u32) & 0xFF);
    assert_eq!(inserted(&act), Some(before[1].as_str()), "实际 {act:?}");
}

#[test]
fn does_not_push_when_longer_code_exists() {
    if !has_data() {
        eprintln!("跳过：缺 build_dev 词库");
        return;
    }
    let c = open(true);
    // `aa` 还能续打成 `aaa` / `aaaa`，整串 `aaa` 本身也有候选：都不是空码。
    let act = type_str(&c, "aaa");
    assert_eq!(inserted(&act), None, "实际 {act:?}");
    assert_eq!(c.debug_input_buffer(), "aaa");
}

#[test]
fn does_not_push_when_previous_segment_has_no_candidates() {
    if !has_data() {
        eprintln!("跳过：缺 build_dev 词库");
        return;
    }
    let c = open(true);
    // `blhaa`：打到 `blha` 时已经顶过一次，这里验证余码 `a` 之后再打 `a` 变成 `aa`（有候选）不再顶。
    type_str(&c, "blha");
    let act = press(&c, (b'A' as u32) & 0xFF);
    assert_eq!(
        inserted(&act),
        None,
        "余码 a 再打 a = aa，有候选，不顶，实际 {act:?}"
    );
    assert_eq!(c.debug_input_buffer(), "aa");
}

/// 普通顶码（超满码长）同样要打「上屏后」首显标记，否则余码候选窗停在上屏前的位置。
#[test]
fn overflow_top_code_also_marks_first_show_after_commit() {
    if !has_data() {
        eprintln!("跳过：缺 build_dev 词库");
        return;
    }
    let mut cfg = Config::default();
    cfg.schema.available = vec!["wubi86".into()];
    cfg.schema.active = "wubi86".into();
    cfg.input.default.chinese_mode = true;
    cfg.schema.codetable.top_code_commit = true;
    let c = Coordinator::new_headless(cfg, Some(&data_dir()));
    type_str(&c, "ffff");
    assert!(!c.debug_first_show_after_commit());
    let act = press(&c, (b'A' as u32) & 0xFF);
    assert!(inserted(&act).is_some(), "前提：顶码上屏，实际 {act:?}");
    assert!(c.debug_first_show_after_commit());
}
