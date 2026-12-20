use super::*;

#[test]
fn empty_spec_binds_nothing() {
    assert!(TouchKeyBindings::parse("").is_empty());
    assert_eq!(TouchKeyBindings::parse("  ").action(','), None);
}

#[test]
fn select_is_one_based_in_text_zero_based_in_action() {
    let b = TouchKeyBindings::parse(",=select:2 .=select:3");
    assert_eq!(b.action(','), Some(TouchKeyAction::SelectCandidate(1)));
    assert_eq!(b.action('.'), Some(TouchKeyAction::SelectCandidate(2)));
    assert_eq!(b.action(';'), None);
}

#[test]
fn later_entry_for_same_key_wins() {
    let b = TouchKeyBindings::parse(",=select:2 ,=select:4");
    assert_eq!(b.action(','), Some(TouchKeyAction::SelectCandidate(3)));
}

#[test]
fn malformed_entries_are_skipped_without_losing_the_rest() {
    // 缺 =、未知动作、N 非数字、N 为 0、多字符键：整项忽略
    let b =
        TouchKeyBindings::parse(",select:2 .=jump:1 ;=select:x '=select:0 ab=select:2 /=select:2");
    assert_eq!(b.action('/'), Some(TouchKeyAction::SelectCandidate(1)));
    assert_eq!(b.action(','), None);
    assert_eq!(b.action('.'), None);
    assert_eq!(b.action(';'), None);
    assert_eq!(b.action('\''), None);
    assert_eq!(b.action('a'), None);
}

#[test]
fn equals_sign_can_be_a_key() {
    let b = TouchKeyBindings::parse("==select:2");
    assert_eq!(b.action('='), Some(TouchKeyAction::SelectCandidate(1)));
}
