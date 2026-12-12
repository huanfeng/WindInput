//! 引擎按键语义的回归测试。

use super::*;

#[test]
fn keyup_pass_through_keeps_composition() {
    // 松键回 PassThrough 时不能清组合，否则预编辑每键闪一次。
    assert!(keyup_pass_through_is_noop(false, &Response::PassThrough));
    assert!(!keyup_pass_through_is_noop(true, &Response::PassThrough));
    assert!(!keyup_pass_through_is_noop(false, &Response::Consumed));
}

#[test]
fn host_edit_counts_are_bounded() {
    // 0 次右移按一次处理；异常大载荷不能放大成无上限的宿主事件。
    assert_eq!(bounded_cursor_moves(0), 1);
    assert_eq!(bounded_cursor_moves(3), 3);
    assert_eq!(bounded_cursor_moves(u32::MAX), MAX_CURSOR_MOVES);
    assert_eq!(bounded_delete_chars(2), 2);
    assert_eq!(bounded_delete_chars(u32::MAX), MAX_DELETE_CHARS);
}

#[test]
fn surrounding_text_supplies_only_a_stable_bmp_prev_char() {
    // 数字、中文可上报；选区、越界和非 BMP 尾字符按未知处理，避免错误触发智能标点。
    assert_eq!(prev_char_from_surrounding("a1", 2, 2), '1' as u16);
    assert_eq!(prev_char_from_surrounding("你", 1, 1), '你' as u16);
    assert_eq!(prev_char_from_surrounding("a1", 1, 2), 0);
    assert_eq!(prev_char_from_surrounding("a1", 99, 99), 0);
    assert_eq!(prev_char_from_surrounding("", 0, 0), 0);
    assert_eq!(prev_char_from_surrounding("😊", 1, 1), 0);
}

#[test]
fn password_and_pin_map_to_the_core_password_scope() {
    assert_eq!(password_scope_mask(8), INPUT_SCOPE_PASSWORD_BIT);
    assert_eq!(password_scope_mask(9), INPUT_SCOPE_PASSWORD_BIT);
    for purpose in [0, 1, 5, 10, u32::MAX] {
        assert_eq!(password_scope_mask(purpose), 0);
    }
}
