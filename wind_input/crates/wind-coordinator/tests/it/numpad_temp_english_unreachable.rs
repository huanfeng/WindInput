//! `NumpadTempEnglish` 当前没有进入路径：任何配置与按键都不得进入该模式。
//!
//! 同时对照开关 `input.numpad_temp_english` 关闭/开启两份配置，逐键断言动作、模式、缓冲、
//! 组合区与候选数完全一致。接入触发逻辑时同步改写本测试。

use std::path::PathBuf;
use wind_bridge::handler::{KeyEventData, MessageHandler};
use wind_config::Config;
use wind_coordinator::Coordinator;
use wind_ipc::protocol::{
    EVENT_KEY_DOWN, EVENT_KEY_UP, MOD_ALT, MOD_CTRL, MOD_SHIFT, MOD_WIN, TOGGLE_NUMLOCK,
};
use wind_keys::keymap::{
    VK_ADD, VK_DECIMAL, VK_DIVIDE, VK_ESCAPE, VK_LSHIFT, VK_MULTIPLY, VK_NUMPAD0, VK_NUMPAD9,
    VK_SUBTRACT,
};

const NUMPAD_TEMP_ENGLISH: &str = "numpad_temp_english";

fn data_dir() -> Option<PathBuf> {
    let d = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../build_dev/data");
    d.exists().then_some(d)
}

fn key_event(vk: u32, modifiers: u32, toggles: u8, event_type: u8) -> KeyEventData {
    KeyEventData {
        key_code: vk,
        scan_code: 0,
        modifiers,
        event_type,
        toggles,
        event_seq: 0,
        prev_char: 0,
        seq_char: 0,
    }
}

fn letter(c: char) -> u32 {
    (c.to_ascii_uppercase() as u32) & 0xFF
}

fn base_config() -> Config {
    let mut cfg = Config::default();
    cfg.schema.available = vec!["wubi86".into(), "pinyin".into(), "english".into()];
    cfg.schema.active = "wubi86".into();
    cfg.input.default.remember_last_state = false;
    cfg.input.default.chinese_mode = true;
    cfg
}

fn base_configs() -> Vec<Config> {
    let mut out = Vec::new();
    for behavior in ["direct", "follow_main"] {
        for (chinese, full_width, half_width) in [
            (true, false, false),
            (true, true, false),
            (true, false, true),
            (false, true, false),
        ] {
            let mut cfg = base_config();
            cfg.input.numpad_behavior = behavior.into();
            cfg.input.default.chinese_mode = chinese;
            cfg.input.default.full_width = full_width;
            cfg.input.numpad_half_width = half_width;
            out.push(cfg);
        }
    }
    // 把旧临英相关开关全部拉满，验证它们不会把新开关牵进 `NumpadTempEnglish`。
    let mut exotic = base_config();
    exotic.input.temp_english.enabled = true;
    exotic.input.temp_english.show_candidates = true;
    exotic.input.temp_english.shift_when_composing = "commit_enter".into();
    exotic.input.temp_english.allow_symbols = true;
    exotic.input.temp_english.symbol_chars = "+-*/0123456789".into();
    exotic.input.temp_english.space_as_input = true;
    exotic.input.temp_english.commit_space = true;
    exotic.input.temp_english.phrase_seg = true;
    exotic.input.temp_english.trigger_keys = vec!["semicolon".into()];
    exotic.input.buffer_symbol_chars = "-+*/".into();
    out.push(exotic);

    let mut disabled = base_config();
    disabled.input.temp_english.enabled = false;
    out.push(disabled);
    out
}

fn sequence() -> Vec<KeyEventData> {
    let mut steps = Vec::new();
    let numpad = (VK_NUMPAD0..=VK_NUMPAD9)
        .chain([VK_MULTIPLY, VK_ADD, VK_SUBTRACT, VK_DIVIDE, VK_DECIMAL])
        .collect::<Vec<_>>();

    // 空闲态：NumLock 开/关与带修饰键的小键盘键都不得进入新模式。
    for &vk in &numpad {
        for toggles in [0, TOGGLE_NUMLOCK] {
            for modifiers in [0, MOD_SHIFT, MOD_CTRL, MOD_ALT, MOD_WIN] {
                steps.push(key_event(vk, modifiers, toggles, EVENT_KEY_DOWN));
            }
        }
    }
    // 中文组合态：先打几个字母，再混合按小键盘与 Shift+字母。
    for ch in "nihao".chars() {
        steps.push(key_event(letter(ch), 0, TOGGLE_NUMLOCK, EVENT_KEY_DOWN));
    }
    for &vk in &numpad {
        steps.push(key_event(vk, 0, TOGGLE_NUMLOCK, EVENT_KEY_DOWN));
        steps.push(key_event(vk, 0, 0, EVENT_KEY_DOWN));
    }
    steps.push(key_event(
        letter('A'),
        MOD_SHIFT,
        TOGGLE_NUMLOCK,
        EVENT_KEY_DOWN,
    ));
    for &vk in &numpad {
        steps.push(key_event(vk, 0, TOGGLE_NUMLOCK, EVENT_KEY_DOWN));
    }
    steps.push(key_event(VK_ESCAPE, 0, TOGGLE_NUMLOCK, EVENT_KEY_DOWN));
    steps.push(key_event(VK_LSHIFT, 0, TOGGLE_NUMLOCK, EVENT_KEY_UP));
    // 空缓冲或残留编码下再次清扫全部小键盘键。
    for &vk in &numpad {
        steps.push(key_event(vk, 0, TOGGLE_NUMLOCK, EVENT_KEY_DOWN));
    }
    steps
}

fn snapshot(coord: &Coordinator) -> String {
    format!(
        "mode={:?} input={:?} preedit={:?} cands={}",
        coord.debug_active_mode(),
        coord.debug_input_buffer(),
        coord.debug_preedit(),
        coord.debug_candidate_count(),
    )
}

#[test]
fn numpad_temp_english_never_entered_and_switch_changes_nothing() {
    let data = data_dir();
    let datadir = data.as_deref();
    let steps = sequence();
    for base in base_configs() {
        let mut off = base.clone();
        off.input.numpad_temp_english = false;
        let mut on = base;
        on.input.numpad_temp_english = true;
        let off_coord = Coordinator::new_headless(off, datadir);
        let on_coord = Coordinator::new_headless(on, datadir);
        assert_ne!(off_coord.debug_active_mode(), Some(NUMPAD_TEMP_ENGLISH));
        assert_ne!(on_coord.debug_active_mode(), Some(NUMPAD_TEMP_ENGLISH));

        for (i, step) in steps.iter().enumerate() {
            let act_off = format!("{:?}", off_coord.handle_key_event(step));
            let act_on = format!("{:?}", on_coord.handle_key_event(step));
            let snap_off = snapshot(&off_coord);
            let snap_on = snapshot(&on_coord);
            assert_ne!(
                off_coord.debug_active_mode(),
                Some(NUMPAD_TEMP_ENGLISH),
                "step {i} vk=0x{:02X} 不得进入 NumpadTempEnglish（numpad_temp_english=false）",
                step.key_code
            );
            assert_ne!(
                on_coord.debug_active_mode(),
                Some(NUMPAD_TEMP_ENGLISH),
                "step {i} vk=0x{:02X} 不得进入 NumpadTempEnglish（numpad_temp_english=true）",
                step.key_code
            );
            assert_eq!(
                act_on, act_off,
                "step {i} vk=0x{:02X}: 开关不得改变动作（on={act_on} off={act_off}）",
                step.key_code
            );
            assert_eq!(
                snap_on, snap_off,
                "step {i} vk=0x{:02X}: 开关不得改变状态（on={snap_on} off={snap_off}）",
                step.key_code
            );
        }
    }
}
