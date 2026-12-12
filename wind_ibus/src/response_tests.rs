//! `response.rs` 的下行解析测试。
//!
//! 用 `wind-ipc` 的编码器造帧、再由这里解析，保证「发出去什么形状就解出什么含义」。
//! 漏接一条下行命令的后果是按键被吞、屏幕无字，所以每条都钉一个用例。

use super::*;
use wind_ipc::codec::{
    encode_ack, encode_clear_composition, encode_clear_then_pass_through, encode_commit_and_hold,
    encode_commit_text, encode_commit_text_with_cursor, encode_commit_then_defer,
    encode_hold_composition, encode_mode_push, encode_move_cursor, encode_pass_through,
    encode_replace_backward, encode_uielement_page, encode_uielement_page_with_comments,
    encode_update_composition,
};
use wind_ipc::protocol::{
    CMD_KEY_TYPE, CMD_STATUS_UPDATE, IpcHeader, STATUS_CHINESE_MODE, UiElementPage,
};

fn frame_of(command: u16, payload: &[u8]) -> Vec<u8> {
    let mut out = IpcHeader::new(command, payload.len() as u32)
        .to_bytes()
        .to_vec();
    out.extend_from_slice(payload);
    out
}

#[test]
fn pass_through_and_ack_decide_key_ownership() {
    let pt = parse_frame(&encode_pass_through());
    assert!(!pt.consumes_key(), "透传不算吃键");
    let ack = parse_frame(&encode_ack());
    assert!(matches!(ack, Response::Consumed));
    assert!(ack.consumes_key());
}

#[test]
fn commit_text_keeps_flags_and_new_composition() {
    let f = encode_commit_text("你好", Some("ni"), true, true, true);
    match parse_frame(&f) {
        Response::CommitText {
            text,
            new_composition,
            flags,
        } => {
            assert_eq!(text, "你好");
            assert_eq!(new_composition.as_deref(), Some("ni"));
            assert_eq!(flags & 0x01, 0x01, "modeChanged");
            assert_eq!(flags & 0x04, 0x04, "chineseMode");
        }
        other => panic!("unexpected: {other:?}"),
    }
}

#[test]
fn commit_text_without_composition() {
    let f = encode_commit_text("好", None, false, true, false);
    match parse_frame(&f) {
        Response::CommitText {
            text,
            new_composition,
            flags,
        } => {
            assert_eq!(text, "好");
            assert_eq!(new_composition, None);
            assert_eq!(flags & 0x02, 0, "没有新组合就不置位");
        }
        other => panic!("unexpected: {other:?}"),
    }
}

#[test]
fn composition_round_trip() {
    let f = encode_update_composition("nihao", 5);
    match parse_frame(&f) {
        Response::UpdateComposition { text, caret_pos } => {
            assert_eq!(text, "nihao");
            assert_eq!(caret_pos, 5);
        }
        other => panic!("unexpected: {other:?}"),
    }
    assert!(matches!(
        parse_frame(&encode_clear_composition()),
        Response::ClearComposition
    ));
}

#[test]
fn clear_then_pass_through_does_not_consume_key() {
    let r = parse_frame(&encode_clear_then_pass_through());
    assert!(matches!(r, Response::ClearThenPassThrough));
    assert!(!r.consumes_key());
}

#[test]
fn cursor_and_edit_ops() {
    match parse_frame(&encode_commit_text_with_cursor("（）", 1)) {
        Response::CommitTextWithCursor {
            text,
            cursor_offset,
        } => {
            assert_eq!(text, "（）");
            assert_eq!(cursor_offset, 1);
        }
        other => panic!("unexpected: {other:?}"),
    }
    match parse_frame(&encode_move_cursor(2)) {
        Response::MoveCursor { count } => assert_eq!(count, 2),
        other => panic!("unexpected: {other:?}"),
    }
    match parse_frame(&encode_replace_backward(1, "。")) {
        Response::ReplaceBackward { count, text } => {
            assert_eq!(count, 1);
            assert_eq!(text, "。");
        }
        other => panic!("unexpected: {other:?}"),
    }
    assert!(matches!(
        parse_frame(&wind_ipc::codec::encode_delete_pair()),
        Response::DeletePair
    ));
}

#[test]
fn hold_family() {
    match parse_frame(&encode_hold_composition(800, "，")) {
        Response::HoldComposition { timeout_ms, text } => {
            assert_eq!(timeout_ms, 800);
            assert_eq!(text, "，");
        }
        other => panic!("unexpected: {other:?}"),
    }
    match parse_frame(&encode_commit_and_hold(800, "你好", "，")) {
        Response::CommitAndHold {
            commit_text,
            hold_text,
            ..
        } => {
            assert_eq!(commit_text, "你好");
            assert_eq!(hold_text, "，");
        }
        other => panic!("unexpected: {other:?}"),
    }
    match parse_frame(&encode_commit_then_defer(50, "好", "ni")) {
        Response::CommitThenDefer {
            commit_text,
            deferred,
            ..
        } => {
            assert_eq!(commit_text, "好");
            assert_eq!(deferred, "ni");
        }
        other => panic!("unexpected: {other:?}"),
    }
}

#[test]
fn key_type_is_whole_payload() {
    let r = parse_frame(&frame_of(CMD_KEY_TYPE, "https://example.com".as_bytes()));
    match r {
        Response::KeyType { text } => assert_eq!(text, "https://example.com"),
        other => panic!("unexpected: {other:?}"),
    }
}

#[test]
fn candidate_page_decodes() {
    let page = UiElementPage {
        items: vec!["你".into(), "尼".into()],
        selected: 1,
        page_size: 5,
        current_page: 0,
    };
    match parse_frame(&encode_uielement_page(&page)) {
        Response::CandidatePage { page, comments } => {
            assert_eq!(page.items, vec!["你".to_string(), "尼".to_string()]);
            assert_eq!(page.selected, 1);
            assert!(comments.is_empty(), "无注释命令不应凭空造注释");
        }
        other => panic!("unexpected: {other:?}"),
    }
}

#[test]
fn candidate_page_with_comments_decodes() {
    let page = UiElementPage {
        items: vec!["你".into(), "尼".into()],
        selected: 0,
        page_size: 5,
        current_page: 0,
    };
    let frame = encode_uielement_page_with_comments(&page, &["wqiy".into(), "".into()]);
    match parse_frame(&frame) {
        Response::CandidatePage { page, comments } => {
            assert_eq!(page.items, vec!["你".to_string(), "尼".to_string()]);
            assert_eq!(comments, vec!["wqiy".to_string(), "".to_string()]);
        }
        other => panic!("unexpected: {other:?}"),
    }
}

#[test]
fn mode_push_decodes_flags() {
    match parse_frame(&encode_mode_push(true, false, true)) {
        Response::ModePush {
            chinese_mode,
            full_width,
            chinese_punct,
        } => {
            assert!(chinese_mode);
            assert!(!full_width);
            assert!(chinese_punct);
        }
        other => panic!("unexpected: {other:?}"),
    }
}

#[test]
fn status_update_decodes_chinese_mode_for_topbar_icon() {
    // 推送通道的 STATUS_UPDATE 首字段是状态位；中英位决定顶栏显示「中」还是「A」。
    let on = parse_frame(&frame_of(
        CMD_STATUS_UPDATE,
        &STATUS_CHINESE_MODE.to_le_bytes(),
    ));
    assert!(matches!(on, Response::ModeStatus { chinese_mode: true }));
    let off = parse_frame(&frame_of(CMD_STATUS_UPDATE, &0u32.to_le_bytes()));
    assert!(matches!(
        off,
        Response::ModeStatus {
            chinese_mode: false
        }
    ));
}

#[test]
fn truncated_frame_is_error_not_panic() {
    assert!(matches!(parse_frame(&[0u8; 3]), Response::Error { .. }));
    // 头部合法、载荷被截断
    let mut bad = IpcHeader::new(wind_ipc::protocol::CMD_COMMIT_TEXT, 40)
        .to_bytes()
        .to_vec();
    bad.extend_from_slice(&[0u8; 4]);
    assert!(matches!(parse_frame(&bad), Response::Error { .. }));
}
