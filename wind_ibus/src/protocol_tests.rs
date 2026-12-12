//! `protocol.rs` 的载荷布局测试。
//!
//! 这些字节要与服务端 `wind-ipc` 的解码器逐项对齐；布局写错不会报错，
//! 只会让服务端解出垃圾（曾把 focus_gained 的变长段写成 NUL 分隔）。

use super::*;
use wind_ipc::codec::{
    decode_focus_gained, decode_focus_gained_bundle_id, decode_focus_gained_window_class,
    decode_key_payload,
};
use wind_ipc::protocol::{EVENT_KEY_DOWN, EVENT_KEY_UP, INPUT_SCOPE_PASSWORD_BIT};

/// 测试用的固定 token（实例 id = 1）。
const TEST_TOKEN: u64 = (0x4942_5553_u64) << 32 | 1;

#[test]
fn key_payload_round_trips_through_wind_ipc() {
    let bytes = encode_key_event_payload(0x41, MOD_CTRL | MOD_SHIFT, 0x01, true, '1' as u16);
    assert_eq!(bytes.len(), wind_ipc::protocol::KeyPayload::SIZE);
    let p = decode_key_payload(&bytes).expect("decode");
    // 字段逐个拷到局部再断言：KeyPayload 是 packed 结构，直接取引用会触发 E0793。
    let (key_code, modifiers, toggles, event_type, prev_char, seq_char) = (
        p.key_code,
        p.modifiers,
        p.toggles,
        p.event_type,
        p.prev_char,
        p.seq_char,
    );
    assert_eq!(key_code, 0x41);
    assert_eq!(modifiers, MOD_CTRL | MOD_SHIFT);
    assert_eq!(toggles, 0x01);
    assert_eq!(event_type, EVENT_KEY_DOWN);
    assert_eq!(prev_char, '1' as u16);
    assert_eq!(seq_char, 0, "无本端序列记账时应允许核心回退");

    let up = encode_key_event_payload(0x41, 0, 0, false, 0);
    assert_eq!(decode_key_payload(&up).unwrap().event_type, EVENT_KEY_UP);
}

#[test]
fn focus_gained_matches_wind_ipc_layout() {
    let bytes = encode_focus_gained(TEST_TOKEN, "firefox", "Gtk3", INPUT_SCOPE_PASSWORD_BIT);
    // 定长段
    let fixed = decode_focus_gained(&bytes).expect("fixed section");
    let (token, disabled, scope) = (fixed.client_token, fixed.disabled, fixed.input_scope_mask);
    assert_eq!(token, TEST_TOKEN);
    assert_eq!(disabled, 0);
    assert_eq!(scope, INPUT_SCOPE_PASSWORD_BIT);
    // 变长段 ① 是应用名，② 才是窗口类名。
    assert_eq!(decode_focus_gained_bundle_id(&bytes), "firefox");
    assert_eq!(decode_focus_gained_window_class(&bytes), "Gtk3");
    assert_eq!(bytes.len(), 39 + 4 + 7 + 4 + 4);
}

#[test]
fn focus_lost_is_token_plus_reason() {
    let bytes = encode_focus_lost(TEST_TOKEN, FOCUS_LOST_REASON_THREAD);
    assert_eq!(bytes.len(), 9);
    let token = u64::from_le_bytes(bytes[..8].try_into().unwrap());
    assert_eq!(token, TEST_TOKEN);
    assert_eq!(bytes[8], FOCUS_LOST_REASON_THREAD);
}

#[test]
fn modifiers_only_set_generic_bits() {
    assert_eq!(base_modifiers(true, false, false, false), MOD_SHIFT);
    assert_eq!(base_modifiers(false, true, false, false), MOD_CTRL);
    assert_eq!(base_modifiers(false, false, true, false), MOD_ALT);
    assert_eq!(base_modifiers(false, false, false, true), MOD_WIN);
    assert_eq!(base_modifiers(true, true, true, true), 0x0F);
    assert_eq!(base_modifiers(false, false, false, false), 0);
}

#[test]
fn candidate_payloads_are_i32_little_endian() {
    assert_eq!(encode_candidate_select(-2), (-2i32).to_le_bytes());
    assert_eq!(encode_candidate_scroll(-1), (-1i32).to_le_bytes());
}

#[test]
fn client_token_encodes_instance_id() {
    assert_eq!(client_token(1), (0x4942_5553_u64) << 32 | 1);
    assert_eq!(client_token(2), (0x4942_5553_u64) << 32 | 2);
    assert_ne!(client_token(1), client_token(2));
}
