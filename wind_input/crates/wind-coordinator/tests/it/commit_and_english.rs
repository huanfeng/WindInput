//! 按键动词 `commit_and_english` 的端到端测试（GH#535）。
//!
//! 目标场景：在 Agent CLI（Claude Code / Codex 等）里按 `/` 后，半角 `/` **立即进入宿主输入框**
//! 并切到真正的英文模式（不是 `temp_english` 那种在输入法内攒字的 overlay），后续字母透传给
//! 宿主，让 CLI 自己的 slash 命令提示/自动补全接管；默认按空格或回车切回中文（键本身透传给宿主），
//! 也可按原有 Shift 切换键（由 `keys.commit_and_english_return_keys` 配置回程键）。
//!
//! 依赖 `build_dev/data` 真实词库；缺失时跳过。

use std::path::PathBuf;
use std::sync::Arc;
use wind_bridge::handler::{KeyAction, KeyEventData, MessageHandler};
use wind_config::Config;
use wind_coordinator::Coordinator;
use wind_ipc::protocol::{EVENT_KEY_DOWN, EVENT_KEY_UP, MOD_SHIFT};
use wind_keys::keymap::VK_SLASH;

const VK_A: u32 = 0x41;
const VK_H: u32 = 0x48;
const VK_SPACE: u32 = 0x20;
const VK_RETURN: u32 = 0x0D;
const VK_LSHIFT: u32 = 0xA0;

fn data_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../build_dev/data")
}

fn has_schemas() -> bool {
    data_dir().join("schemas/wubi86.schema.toml").exists()
}

fn open_slash() -> Arc<Coordinator> {
    let mut cfg = Config::default();
    cfg.schema.available = vec!["wubi86".into(), "pinyin".into()];
    cfg.schema.active = "wubi86".into();
    cfg.input.default.chinese_mode = true;
    cfg.keys
        .key_actions
        .insert("slash".into(), "commit_and_english".into());
    Coordinator::new_headless(cfg, Some(&data_dir()))
}

fn key(vk: u32, modifiers: u32) -> KeyEventData {
    KeyEventData {
        key_code: vk,
        scan_code: 0,
        modifiers,
        event_type: EVENT_KEY_DOWN,
        toggles: 0,
        event_seq: 0,
        prev_char: 0,
        seq_char: 0,
    }
}

fn key_up(vk: u32) -> KeyEventData {
    KeyEventData {
        event_type: EVENT_KEY_UP,
        ..key(vk, 0)
    }
}

fn tap_shift(coord: &Coordinator) {
    coord.handle_key_event(&key(VK_LSHIFT, 0));
    coord.handle_key_event(&key_up(VK_LSHIFT));
}

#[test]
fn slash_commits_and_switches_to_english() {
    if !has_schemas() {
        return;
    }
    let coord = open_slash();
    assert!(coord.is_chinese_mode());

    let act = coord.handle_key_event(&key(VK_SLASH, 0));
    match &act {
        KeyAction::InsertText {
            text,
            new_composition,
            mode_changed,
            chinese_mode,
            has_new_composition,
        } => {
            assert_eq!(text, "/");
            assert!(new_composition.is_none());
            assert!(*mode_changed);
            assert!(!*chinese_mode);
            assert!(!*has_new_composition);
        }
        other => panic!("按 / 应直接提交 '/' 并切英文，实际: {other:?}"),
    }
    assert!(!coord.is_chinese_mode(), "切后应是真正的英文模式");

    // 后续字母不经输入法缓冲，直接透传给宿主（CLI 的 slash 命令提示靠它触发）。
    assert!(
        matches!(
            coord.handle_key_event(&key(VK_H, 0)),
            KeyAction::PassThrough
        ),
        "切英文后字母 h 必须 PassThrough 直达宿主"
    );
}

#[test]
fn shift_returns_to_chinese_after_commit_and_english() {
    if !has_schemas() {
        return;
    }
    let coord = open_slash();
    let _ = coord.handle_key_event(&key(VK_SLASH, 0));
    assert!(!coord.is_chinese_mode());

    tap_shift(&coord);
    assert!(coord.is_chinese_mode(), "Shift 应能从英文切回中文");

    // 回中文后字母应重新进入输入法组合区，而不是直通。
    let after = coord.handle_key_event(&key(VK_A, 0));
    assert!(
        matches!(after, KeyAction::UpdateComposition { .. }),
        "切回中文后按 a 应恢复中文组合输入，实际: {after:?}"
    );
}

#[test]
fn slash_passes_through_in_english_mode() {
    if !has_schemas() {
        return;
    }
    let coord = open_slash();
    tap_shift(&coord);
    assert!(!coord.is_chinese_mode());

    assert!(
        matches!(
            coord.handle_key_event(&key(VK_SLASH, 0)),
            KeyAction::PassThrough
        ),
        "英文态按 / 应直接透传，不再重复切模式"
    );
    assert!(!coord.is_chinese_mode());
}

#[test]
fn non_empty_buffer_does_not_switch_mode() {
    if !has_schemas() {
        return;
    }
    let coord = open_slash();
    let first = coord.handle_key_event(&key(VK_A, 0));
    assert!(
        matches!(first, KeyAction::UpdateComposition { .. }),
        "前置条件：按 a 后应进入编码缓冲，实际: {first:?}"
    );

    let act = coord.handle_key_event(&key(VK_SLASH, 0));
    assert!(
        !matches!(act, KeyAction::InsertText { .. }),
        "非空缓冲按 / 不应提交 '/' 切英文，实际: {act:?}"
    );
    assert!(coord.is_chinese_mode(), "非空缓冲按 / 后仍应保持中文态");
}

#[test]
fn shift_slash_does_not_trigger_commit_and_english() {
    if !has_schemas() {
        return;
    }
    let coord = open_slash();
    let act = coord.handle_key_event(&key(VK_SLASH, MOD_SHIFT));
    assert!(
        !matches!(act, KeyAction::InsertText { ref text, .. } if text == "/"),
        "带 Shift 的 / 应走原标点逻辑，不触发 commit_and_english，实际: {act:?}"
    );
    assert!(coord.is_chinese_mode(), "Shift+/ 后仍应保持中文态");
}

#[test]
fn space_returns_to_chinese_and_passes_key_to_host() {
    if !has_schemas() {
        return;
    }
    let coord = open_slash();
    let _ = coord.handle_key_event(&key(VK_SLASH, 0));
    assert!(!coord.is_chinese_mode());

    let act = coord.handle_key_event(&key(VK_SPACE, 0));
    assert!(
        matches!(act, KeyAction::ClearCompositionThenPassThrough),
        "临时英文按空格应切中文并把空格透传给宿主，实际: {act:?}"
    );
    assert!(coord.is_chinese_mode(), "空格后应已切回中文");

    // 回程只生效一次：再切到普通英文按空格不应又切回中文。
    tap_shift(&coord);
    assert!(!coord.is_chinese_mode());
    assert!(matches!(
        coord.handle_key_event(&key(VK_SPACE, 0)),
        KeyAction::PassThrough
    ));
    assert!(!coord.is_chinese_mode(), "普通英文按空格不应切中文");
}

#[test]
fn enter_returns_to_chinese_and_passes_key_to_host() {
    if !has_schemas() {
        return;
    }
    let coord = open_slash();
    let _ = coord.handle_key_event(&key(VK_SLASH, 0));
    assert!(matches!(
        coord.handle_key_event(&key(VK_RETURN, 0)),
        KeyAction::ClearCompositionThenPassThrough
    ));
    assert!(coord.is_chinese_mode());
}

#[test]
fn custom_return_keys_and_empty_list_are_respected() {
    if !has_schemas() {
        return;
    }
    let mut cfg = Config::default();
    cfg.schema.available = vec!["wubi86".into()];
    cfg.schema.active = "wubi86".into();
    cfg.input.default.chinese_mode = true;
    cfg.keys
        .key_actions
        .insert("slash".into(), "commit_and_english".into());
    cfg.keys.commit_and_english_return_keys = vec!["enter".into()];
    let coord = Coordinator::new_headless(cfg, Some(&data_dir()));

    let _ = coord.handle_key_event(&key(VK_SLASH, 0));
    assert!(matches!(
        coord.handle_key_event(&key(VK_SPACE, 0)),
        KeyAction::PassThrough
    ));
    assert!(!coord.is_chinese_mode(), "只配 enter 时空格不切中文");
    assert!(matches!(
        coord.handle_key_event(&key(VK_RETURN, 0)),
        KeyAction::ClearCompositionThenPassThrough
    ));
    assert!(coord.is_chinese_mode());

    let mut cfg2 = Config::default();
    cfg2.schema.available = vec!["wubi86".into()];
    cfg2.schema.active = "wubi86".into();
    cfg2.input.default.chinese_mode = true;
    cfg2.keys
        .key_actions
        .insert("slash".into(), "commit_and_english".into());
    cfg2.keys.commit_and_english_return_keys = Vec::new();
    let coord2 = Coordinator::new_headless(cfg2, Some(&data_dir()));
    let _ = coord2.handle_key_event(&key(VK_SLASH, 0));
    assert!(matches!(
        coord2.handle_key_event(&key(VK_SPACE, 0)),
        KeyAction::PassThrough
    ));
    assert!(!coord2.is_chinese_mode(), "空列表关闭空格/回车回程");
}

#[test]
fn plain_english_space_does_not_trigger_return() {
    if !has_schemas() {
        return;
    }
    let coord = open_slash();
    tap_shift(&coord);
    assert!(!coord.is_chinese_mode());
    assert!(matches!(
        coord.handle_key_event(&key(VK_SPACE, 0)),
        KeyAction::PassThrough
    ));
    assert!(!coord.is_chinese_mode());
}
