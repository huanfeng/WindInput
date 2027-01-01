//! `commit_and_english` 的触发边界：以宿主输入框内容为准（`seq_char` 判别），空框才上屏并切英文。

use crate::Coordinator;
use crate::handle_lifecycle::BoundKeyDecision;
use std::sync::Arc;
use wind_bridge::handler::{KeyAction, KeyEventData, MessageHandler};
use wind_config::Config;
use wind_ipc::protocol::{EVENT_KEY_DOWN, MOD_SHIFT, SEQ_CHAR_UNKNOWN};
use wind_keys::keymap::VK_SLASH;

fn slash(seq_char: u16) -> KeyEventData {
    KeyEventData {
        key_code: VK_SLASH,
        scan_code: 0,
        modifiers: 0,
        event_type: EVENT_KEY_DOWN,
        toggles: 0,
        event_seq: 0,
        prev_char: 0,
        seq_char,
    }
}

fn setup() -> Arc<Coordinator> {
    setup_with(&["/"])
}

fn setup_with(triggers: &[&str]) -> Arc<Coordinator> {
    let mut cfg = Config::default();
    cfg.input.default.chinese_mode = true;
    cfg.keys.commit_and_english = triggers.iter().map(|s| (*s).to_string()).collect();
    let (c, _rx) = Coordinator::new_headless_with_ui(cfg, None);
    assert!(c.is_chinese_mode());
    c
}

fn shift_digit(digit: u8, seq_char: u16) -> KeyEventData {
    KeyEventData {
        // VK for '0'..'9' 与 ASCII 数字相同。
        key_code: u32::from(digit),
        modifiers: MOD_SHIFT,
        ..slash(seq_char)
    }
}

fn shift_2(seq_char: u16) -> KeyEventData {
    shift_digit(b'2', seq_char)
}

/// 空输入框（`SEQ_CHAR_UNKNOWN`）是唯一入口；宿主报出光标前有已知字符（上屏的中文、透传的
/// 字母/数字/空格）就是输入意图，`/` 必须落回中文标点链。
#[test]
fn box_content_decides_switch() {
    let empty = setup();
    let _ = empty.handle_key_event(&slash(SEQ_CHAR_UNKNOWN));
    assert!(!empty.is_chinese_mode(), "空框按 / 应切英文");

    for u in ['a' as u16, '好' as u16, ' ' as u16, '/' as u16] {
        let c = setup();
        let _ = c.handle_key_event(&slash(u));
        assert!(
            c.is_chinese_mode(),
            "seq_char=0x{u:04X} 表示框里有内容，按 / 不应切英文"
        );
    }
}

/// 裁决层（`try_activate_mode` / `bound_lock_free_action_for_keydown` / 顶字后 D0 共用）：
/// 框里有内容时把动作降级成让位，该键才落得回标点链。只判执行点会漏掉另一条通路。
#[test]
fn decision_degrades_when_box_has_content() {
    let decision = |c: &Arc<Coordinator>, ev: &KeyEventData| {
        let st = c.state.lock().unwrap();
        c.bound_key_decision(&st, ev)
    };
    let is_yield = |c: &Arc<Coordinator>, ev: &KeyEventData| {
        matches!(decision(c, ev), BoundKeyDecision::Yield)
    };
    let is_act = |c: &Arc<Coordinator>, ev: &KeyEventData| {
        matches!(decision(c, ev), BoundKeyDecision::Act(_))
    };

    let known = setup();
    assert!(is_yield(&known, &slash('好' as u16)));
    // 会话残留同样算「框里有内容」：编码缓冲非空时按 `/` 是输入意图。
    let buffered = setup();
    buffered.state.lock().unwrap().input_buffer = "a".into();
    assert!(is_yield(&buffered, &slash(SEQ_CHAR_UNKNOWN)));
    // 空框仍是正常入口。
    assert!(is_act(&setup(), &slash(SEQ_CHAR_UNKNOWN)));
}

/// 全局热键表（K7）是第三条通路：`/` 进了 `keys.key_actions` 的单键条目时会先命中它，
/// 这里不接才是「不吞键」，否则守卫形同虚设。
#[test]
fn hotkey_path_respects_box_content() {
    let c = setup();
    assert!(
        c.dispatch_bound_action_hotkey("commit_and_english", &slash('好' as u16))
            .is_none(),
        "框里有内容时热键路径必须退出"
    );
    assert!(c.is_chinese_mode(), "框里有内容按 / 不应切英文");

    let c2 = setup();
    assert!(
        c2.dispatch_bound_action_hotkey("commit_and_english", &slash(SEQ_CHAR_UNKNOWN))
            .is_some()
    );
    assert!(!c2.is_chinese_mode(), "空框按 / 应切英文");
}

/// 配置 `commit_and_english = ["@"]`：组合键热键通路要带真实键与 Shift 才上屏 `@`；
/// 裸 `2` 不命中绑定，框里有内容时也照常落回标点链。
#[test]
fn shift_2_combo_commits_at_and_switches_to_english() {
    let c = setup_with(&["@"]);
    let act = c.handle_key_event(&shift_2(SEQ_CHAR_UNKNOWN));
    match &act {
        KeyAction::InsertText {
            text,
            mode_changed,
            chinese_mode,
            ..
        } => {
            assert_eq!(text, "@");
            assert!(*mode_changed);
            assert!(!*chinese_mode);
        }
        other => panic!("空框按 Shift+2 应上屏 '@' 并切英文，实际: {other:?}"),
    }
    assert!(!c.is_chinese_mode());

    let known = setup_with(&["@"]);
    let _ = known.handle_key_event(&shift_2('好' as u16));
    assert!(known.is_chinese_mode(), "框里有内容时 Shift+2 不应切英文");

    let plain = setup_with(&["@"]);
    let _ = plain.handle_key_event(&KeyEventData {
        modifiers: 0,
        ..shift_2(SEQ_CHAR_UNKNOWN)
    });
    assert!(plain.is_chinese_mode(), "裸 2 不应命中 @ 绑定");
}

/// 一项配置支持多个符号；上屏字符由触发的键与 Shift 算出，代码不特判具体符号。
#[test]
fn trigger_list_commits_each_configured_symbol() {
    for (ev, expected) in [
        (slash(SEQ_CHAR_UNKNOWN), "/"),
        (shift_2(SEQ_CHAR_UNKNOWN), "@"),
        (shift_digit(b'3', SEQ_CHAR_UNKNOWN), "#"),
        (shift_digit(b'1', SEQ_CHAR_UNKNOWN), "!"),
    ] {
        let c = setup_with(&["/", "@", "#", "!"]);
        let act = c.handle_key_event(&ev);
        match &act {
            KeyAction::InsertText { text, .. } => assert_eq!(text, expected),
            other => panic!("触发键应上屏 {expected:?}，实际: {other:?}"),
        }
        assert!(!c.is_chinese_mode());
    }
}
