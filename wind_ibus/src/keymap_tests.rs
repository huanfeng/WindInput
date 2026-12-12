//! `keymap.rs` 的映射测试。
//!
//! 未覆盖的键必须返回 0（透传）；把任意 keysym 当 VK 发过去，服务端会收到一个
//! 不存在的键码，表现为「某些键打出乱七八糟的标点」——这条最容易回归。

use super::*;

#[test]
fn navigation_and_control_keys() {
    assert_eq!(keysym_to_vk(Keysym::Escape), 0x1B);
    assert_eq!(keysym_to_vk(Keysym::BackSpace), 0x08);
    assert_eq!(keysym_to_vk(Keysym::Return), 0x0D);
    assert_eq!(keysym_to_vk(Keysym::Prior), 0x21);
    assert_eq!(keysym_to_vk(Keysym::Next), 0x22);
    assert_eq!(keysym_to_vk(Keysym::Left), 0x25);
    assert_eq!(keysym_to_vk(Keysym::F5), 0x74);
}

#[test]
fn letters_and_digits_are_ascii_vk() {
    assert_eq!(keysym_to_vk(Keysym::a), 0x41);
    assert_eq!(keysym_to_vk(Keysym::z), 0x5A);
    assert_eq!(keysym_to_vk(Keysym::A), 0x41);
    assert_eq!(keysym_to_vk(Keysym::_0), 0x30);
    assert_eq!(keysym_to_vk(Keysym::_9), 0x39);
}

#[test]
fn shifted_symbols_map_to_physical_keys() {
    // Shift+1 的 keysym 是 exclam，物理键仍是 VK_1。
    assert_eq!(keysym_to_vk(Keysym::exclam), 0x31);
    assert_eq!(keysym_to_vk(Keysym::at), 0x32);
    assert_eq!(keysym_to_vk(Keysym::braceleft), 0xDB);
    assert_eq!(keysym_to_vk(Keysym::question), 0xBF);
}

#[test]
fn unmapped_keys_return_zero() {
    // 中文/多媒体等未覆盖的 keysym 一律透传，不能编出假 VK。
    assert_eq!(keysym_to_vk(Keysym::Multi_key), 0);
    assert_eq!(keysym_to_vk(Keysym::NoSymbol), 0);
    assert_eq!(keysym_to_vk(Keysym::F35), 0);
}

#[test]
fn modifier_keys_use_side_specific_vk() {
    // 服务端按 VK_LSHIFT..VK_RCONTROL 匹配 toggle / 二三候选键；发笼统 0x10..0x12 会静默失效。
    assert_eq!(keysym_to_vk(Keysym::Shift_L), 0xA0);
    assert_eq!(keysym_to_vk(Keysym::Shift_R), 0xA1);
    assert_eq!(keysym_to_vk(Keysym::Control_L), 0xA2);
    assert_eq!(keysym_to_vk(Keysym::Control_R), 0xA3);
    assert_eq!(keysym_to_vk(Keysym::Alt_L), 0xA4);
    assert_eq!(keysym_to_vk(Keysym::Alt_R), 0xA5);
    assert_eq!(keysym_to_vk(Keysym::Super_L), 0x5B);
    assert_eq!(keysym_to_vk(Keysym::Super_R), 0x5C);
}

#[test]
fn modifier_side_is_reported() {
    assert_eq!(modifier_side(Keysym::Shift_L), Some(MOD_LSHIFT));
    assert_eq!(modifier_side(Keysym::Shift_R), Some(MOD_RSHIFT));
    assert_eq!(modifier_side(Keysym::Control_L), Some(MOD_LCTRL));
    assert_eq!(modifier_side(Keysym::Control_R), Some(MOD_RCTRL));
    assert_eq!(modifier_side(Keysym::a), None);
}
