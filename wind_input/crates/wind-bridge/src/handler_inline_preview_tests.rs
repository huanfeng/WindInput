use super::*;

fn update(text: &str, caret_pos: u32) -> KeyAction {
    KeyAction::UpdateComposition {
        text: text.into(),
        caret_pos,
    }
}

fn composition(action: &KeyAction) -> (String, u32) {
    match action {
        KeyAction::UpdateComposition { text, caret_pos } => (text.clone(), *caret_pos),
        other => panic!("期望 UpdateComposition，实得 {other:?}"),
    }
}

/// 光标在编码末尾时挪到预览之后：留在中间会把预览显示成「光标后的待删文字」，
/// 且受控输入框终止组合后的恢复核对「光标在残留末尾」会失败。
#[test]
fn preview_follows_code_and_caret_moves_past_it() {
    let got = update("nihao", 5).with_inline_preview("你好", true);
    assert_eq!(composition(&got), ("nihao你好".into(), 7));
}

/// 用户用 ←→ 把光标移进编码中间时，光标位置是编辑语义，不能被预览挪走。
#[test]
fn caret_inside_code_stays_put() {
    let got = update("nihao", 2).with_inline_preview("你好", true);
    assert_eq!(composition(&got), ("nihao你好".into(), 2));
}

/// 光标按 UTF-16 计：扩展 B 区汉字占两个码元，按字符数算会把光标放进预览中间。
#[test]
fn caret_is_counted_in_utf16_units() {
    let got = update("a", 1).with_inline_preview("𠀀", true);
    assert_eq!(composition(&got), ("a𠀀".into(), 3));
}

/// 编码归候选窗的模式（原本发占位符）：组合串只放预览，不能把编码漏进宿主。
#[test]
fn hidden_code_shows_preview_only() {
    let got = update("nihao", 5).with_inline_preview("你好", false);
    assert_eq!(composition(&got), ("你好".into(), 2));
}

/// 顶码的两种余码组合（立即重开 / 延迟到 keyup 重开）都要带预览，否则虎码类形码一顶字预览就消失；
/// 已上屏的正文不能被动到。
#[test]
fn top_code_restart_compositions_carry_preview() {
    let insert = KeyAction::InsertText {
        text: "可能".into(),
        new_composition: Some("h".into()),
        mode_changed: false,
        chinese_mode: true,
        has_new_composition: true,
    }
    .with_inline_preview("和", true);
    match insert {
        KeyAction::InsertText {
            text,
            new_composition,
            ..
        } => {
            assert_eq!(text, "可能");
            assert_eq!(new_composition.as_deref(), Some("h和"));
        }
        other => panic!("{other:?}"),
    }
    let defer = KeyAction::CommitThenDeferComposition {
        commit_text: "可能".into(),
        deferred_composition: "h".into(),
        timeout_ms: 80,
    }
    .with_inline_preview("和", true);
    match defer {
        KeyAction::CommitThenDeferComposition {
            commit_text,
            deferred_composition,
            ..
        } => {
            assert_eq!(commit_text, "可能");
            assert_eq!(deferred_composition, "h和");
        }
        other => panic!("{other:?}"),
    }
}

/// 不带编码组合串的动作原样放过：空组合串是「这一刻不该有组合」，纯上屏、Hold 系的组合内容是
/// 要显示的符号本身，追加预览都会改写正文。
#[test]
fn actions_without_code_composition_are_untouched() {
    match update("", 0).with_inline_preview("你", true) {
        KeyAction::UpdateComposition { text, .. } => assert!(text.is_empty()),
        other => panic!("{other:?}"),
    }
    match (KeyAction::HoldComposition {
        text: "，".into(),
        timeout_ms: 300,
    })
    .with_inline_preview("你", true)
    {
        KeyAction::HoldComposition { text, .. } => assert_eq!(text, "，"),
        other => panic!("{other:?}"),
    }
    match (KeyAction::InsertText {
        text: "你".into(),
        new_composition: None,
        mode_changed: false,
        chinese_mode: true,
        has_new_composition: false,
    })
    .with_inline_preview("好", true)
    {
        KeyAction::InsertText {
            text,
            new_composition,
            ..
        } => {
            assert_eq!(text, "你");
            assert!(new_composition.is_none());
        }
        other => panic!("{other:?}"),
    }
}

/// `composition_code` 与 `with_inline_preview` 的改写范围必须一致：协调器靠前者记下宿主里的编码，
/// 翻页等不改编码的键再拿它重发带新预览的组合串。
#[test]
fn composition_code_matches_rewrite_scope() {
    assert_eq!(update("nihao", 3).composition_code(), Some(("nihao", 3)));
    assert_eq!(update("", 0).composition_code(), None);
    let insert = KeyAction::InsertText {
        text: "可能".into(),
        new_composition: Some("h𠀀".into()),
        mode_changed: false,
        chinese_mode: true,
        has_new_composition: true,
    };
    assert_eq!(insert.composition_code(), Some(("h𠀀", 3)));
    let defer = KeyAction::CommitThenDeferComposition {
        commit_text: "可能".into(),
        deferred_composition: "h".into(),
        timeout_ms: 80,
    };
    assert_eq!(defer.composition_code(), Some(("h", 1)));
    assert_eq!(KeyAction::Consumed.composition_code(), None);
    assert_eq!(KeyAction::ClearComposition.composition_code(), None);
}
