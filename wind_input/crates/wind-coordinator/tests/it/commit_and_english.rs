//! 按键动词 `commit_and_english` 的端到端测试（GH#535）。
//!
//! 目标场景：Agent CLI（Claude Code / Codex 等）里按 `/` 后，半角 `/` 立即进入宿主输入框并切到
//! 真正的英文模式，后续字母透传宿主由 CLI 自己的命令提示接管；默认空格/回车切回中文。
//!
//! 依赖 `build_dev/data` 真实词库；缺失时跳过。

use std::path::PathBuf;
use std::sync::Arc;
use wind_bridge::handler::{KeyAction, KeyEventData, MessageHandler};
use wind_config::Config;
use wind_coordinator::Coordinator;
use wind_ipc::protocol::{EVENT_KEY_DOWN, EVENT_KEY_UP, MOD_SHIFT};
use wind_keys::keymap::{VK_A, VK_LSHIFT, VK_RETURN, VK_SLASH, VK_SPACE};

fn data_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../build_dev/data")
}

fn has_schemas() -> bool {
    data_dir().join("schemas/wubi86.schema.toml").exists()
}

fn open_with(triggers: &[&str]) -> Arc<Coordinator> {
    let mut cfg = Config::default();
    cfg.schema.available = vec!["wubi86".into(), "pinyin".into()];
    cfg.schema.active = "wubi86".into();
    cfg.input.default.chinese_mode = true;
    cfg.keys.commit_and_english = triggers.iter().map(|s| (*s).to_string()).collect();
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
    let coord = open_with(&["/"]);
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
            coord.handle_key_event(&key(VK_A, 0)),
            KeyAction::PassThrough
        ),
        "切英文后字母 a 必须 PassThrough 直达宿主"
    );
}

/// 配置 `commit_and_english = ["/", "@", "#"]`：一项列表同时支持多个触发字符，
/// 空框按 `/`、Shift+2、Shift+3 分别上屏 `/`、`@`、`#` 并切英文。
#[test]
fn configured_list_commits_slash_at_and_hash() {
    if !has_schemas() {
        return;
    }
    for (vk, modifiers, expected) in [
        (VK_SLASH, 0, "/"),
        (u32::from(b'2'), MOD_SHIFT, "@"),
        (u32::from(b'3'), MOD_SHIFT, "#"),
    ] {
        let coord = open_with(&["/", "@", "#"]);
        let act = coord.handle_key_event(&key(vk, modifiers));
        match &act {
            KeyAction::InsertText {
                text,
                mode_changed,
                chinese_mode,
                ..
            } => {
                assert_eq!(text, expected);
                assert!(*mode_changed);
                assert!(!*chinese_mode);
            }
            other => panic!("按触发键应直接提交 {expected:?} 并切英文，实际: {other:?}"),
        }
        assert!(!coord.is_chinese_mode());
    }
}

#[test]
fn space_and_enter_return_to_chinese_and_pass_key_to_host() {
    if !has_schemas() {
        return;
    }
    for vk in [VK_SPACE, VK_RETURN] {
        let coord = open_with(&["/"]);
        let _ = coord.handle_key_event(&key(VK_SLASH, 0));
        let act = coord.handle_key_event(&key(vk, 0));
        assert!(
            matches!(act, KeyAction::ClearCompositionThenPassThrough),
            "vk=0x{vk:02X} 应切中文并把键透传给宿主，实际: {act:?}"
        );
        assert!(coord.is_chinese_mode(), "回程键后应已切回中文");
    }

    // 回程只武装一次：切到普通英文后按空格不再切回中文。
    let coord = open_with(&["/"]);
    tap_shift(&coord);
    assert!(!coord.is_chinese_mode());
    assert!(matches!(
        coord.handle_key_event(&key(VK_SPACE, 0)),
        KeyAction::PassThrough
    ));
    assert!(!coord.is_chinese_mode(), "普通英文按空格不应切中文");
}

/// 切英文后不按空格/回车而手动 Shift 切回中文，回程状态必须同步作废，之后手动英文按空格不误切。
#[test]
fn manual_shift_return_clears_pending_return() {
    if !has_schemas() {
        return;
    }
    let coord = open_with(&["/"]);
    let _ = coord.handle_key_event(&key(VK_SLASH, 0));
    assert!(!coord.is_chinese_mode());

    tap_shift(&coord);
    assert!(coord.is_chinese_mode(), "手动 Shift 应切回中文");

    tap_shift(&coord);
    assert!(!coord.is_chinese_mode(), "再次 Shift 进入普通英文");
    assert!(matches!(
        coord.handle_key_event(&key(VK_SPACE, 0)),
        KeyAction::PassThrough
    ));
    assert!(!coord.is_chinese_mode(), "普通英文按空格不应切回中文");
}
