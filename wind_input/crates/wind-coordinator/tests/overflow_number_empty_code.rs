//! 空码（编码缓冲非空、候选为空）时数字键按 `keys.overflow.number_key` 处理。
//!
//! 以拼音 `v`（无任何候选）为空码样本。`build_dev/data` 不存在时整族静默跳过而计数照绿，
//! 看 `--nocapture` 里有没有「跳过：」那行。

use std::path::PathBuf;
use wind_bridge::handler::{KeyAction, KeyEventData, MessageHandler};
use wind_config::Config;
use wind_coordinator::Coordinator;
use wind_ipc::protocol::EVENT_KEY_DOWN;

fn data_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../build_dev/data")
}

fn key_event(key_code: u32) -> KeyEventData {
    KeyEventData {
        key_code,
        scan_code: 0,
        modifiers: 0,
        event_type: EVENT_KEY_DOWN,
        toggles: 0,
        event_seq: 0,
        prev_char: 0,
        seq_char: 0,
    }
}

fn press(coord: &Coordinator, code: &str) -> KeyAction {
    let mut last = KeyAction::Consumed;
    for c in code.chars() {
        last = coord.handle_key_event(&key_event((c.to_ascii_uppercase() as u32) & 0xFF));
    }
    last
}

fn committed(action: &KeyAction) -> Option<&str> {
    match action {
        KeyAction::InsertText { text, .. } => Some(text.as_str()),
        _ => None,
    }
}

fn coord_with(number_key: &str) -> Option<std::sync::Arc<Coordinator>> {
    let d = data_dir();
    if !d.join("schemas/pinyin/rime_frost.dict.yaml").exists() {
        eprintln!("跳过：拼音词库不存在");
        return None;
    }
    let mut cfg = Config::default();
    cfg.schema.available = vec!["pinyin".into()];
    cfg.schema.active = "pinyin".into();
    cfg.input.default.chinese_mode = true;
    if !number_key.is_empty() {
        cfg.keys.overflow.number_key = number_key.into();
    }
    Some(Coordinator::new_headless(cfg, Some(&d)))
}

/// 前置：`v` 确无候选（样本失效时本族用例不能静默变成别的东西）。
fn type_empty_code(coord: &Coordinator) {
    press(coord, "v");
    assert_eq!(coord.debug_candidate_count(), 0, "前置：v 应无候选");
}

#[test]
fn ignore_swallows_and_keeps_composition() {
    let Some(coord) = coord_with("ignore") else {
        return;
    };
    type_empty_code(&coord);
    let act = press(&coord, "5");
    assert!(matches!(act, KeyAction::Consumed), "实际: {act:?}");
    // 编码还在：再按回车仍能上屏 v
    let enter = coord.handle_key_event(&key_event(0x0D));
    assert_eq!(committed(&enter), Some("v"), "实际: {enter:?}");
}

#[test]
fn default_is_ignore() {
    let Some(coord) = coord_with("") else { return };
    type_empty_code(&coord);
    let act = press(&coord, "5");
    assert!(matches!(act, KeyAction::Consumed), "实际: {act:?}");
}

#[test]
fn commit_outputs_raw_code() {
    let Some(coord) = coord_with("commit") else {
        return;
    };
    type_empty_code(&coord);
    let act = press(&coord, "5");
    assert_eq!(committed(&act), Some("v"), "实际: {act:?}");
    assert_eq!(coord.debug_candidate_count(), 0);
}

#[test]
fn commit_and_input_outputs_raw_code_then_digit() {
    let Some(coord) = coord_with("commit_and_input") else {
        return;
    };
    type_empty_code(&coord);
    let act = press(&coord, "5");
    assert_eq!(committed(&act), Some("v5"), "实际: {act:?}");
}

#[test]
fn clear_and_input_outputs_only_digit() {
    let Some(coord) = coord_with("clear_and_input") else {
        return;
    };
    type_empty_code(&coord);
    let act = press(&coord, "5");
    assert_eq!(committed(&act), Some("5"), "实际: {act:?}");
}

/// 主键盘 `0`（第 10 项）走同一出口。
#[test]
fn zero_key_follows_the_same_policy() {
    let Some(coord) = coord_with("commit_and_input") else {
        return;
    };
    type_empty_code(&coord);
    let act = press(&coord, "0");
    assert_eq!(committed(&act), Some("v0"), "实际: {act:?}");
}

/// 有候选时的原有溢出行为不变：`commit_and_input` 顶首选 + 数字，而不是上屏原码。
#[test]
fn with_candidates_overflow_unchanged() {
    let Some(coord) = coord_with("commit_and_input") else {
        return;
    };
    press(&coord, "ni");
    let n = coord.debug_candidate_count();
    if n == 0 || n >= 9 {
        return;
    }
    let act = press(&coord, "9");
    let text = committed(&act).unwrap_or_default();
    assert!(
        text.ends_with('9') && !text.starts_with("ni"),
        "实际: {act:?}"
    );
}
