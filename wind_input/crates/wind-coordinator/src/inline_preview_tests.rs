use super::*;
use std::sync::Arc;
use wind_bridge::handler::COMPOSITION_PLACEHOLDER;
use wind_candidate::{Candidate, CandidateSource};
use wind_config::{Config, PreeditDisplay};
use wind_keys::keymap;

/// 摆局参数：开关、显示内容、时机、编码显示方式、候选窗是否隐藏。
struct Setup {
    enabled: bool,
    content: &'static str,
    timing: &'static str,
    preedit: PreeditDisplay,
    hidden: bool,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            enabled: true,
            content: "candidate",
            timing: "always",
            preedit: PreeditDisplay::AppInline,
            hidden: false,
        }
    }
}

fn coord_with(s: Setup) -> Arc<Coordinator> {
    coord_cfg(s, |_| {})
}

fn coord_cfg(s: Setup, edit: impl FnOnce(&mut Config)) -> Arc<Coordinator> {
    let mut cfg = Config::default();
    let cand = &mut cfg.ui.candidate;
    cand.hide_window = s.hidden;
    cand.preedit_display = s.preedit.as_config().into();
    cand.inline_highlight.enabled = s.enabled;
    cand.inline_highlight.content = s.content.into();
    cand.inline_highlight.timing = s.timing.into();
    edit(&mut cfg);
    Coordinator::new_headless_with_ui(cfg, None).0
}

fn coord() -> Arc<Coordinator> {
    coord_with(Setup::default())
}

/// 摆一个「编码 ni、n 条候选 c0..」的局，高亮在 `selected`。
fn fill(c: &Coordinator, n: usize, selected: usize) {
    let mut st = c.state.lock().unwrap();
    st.input_buffer = "ni".into();
    st.input_cursor_pos = 2;
    st.candidates = (0..n)
        .map(|i| Candidate {
            text: format!("c{i}"),
            ..Default::default()
        })
        .collect();
    st.current_page = 0;
    st.selected_index = selected;
}

/// 摆联想态：缓冲为空、候选全是联想来源。
fn fill_assoc(c: &Coordinator, selected: usize) {
    let mut st = c.state.lock().unwrap();
    st.input_buffer.clear();
    st.candidates = ["们", "国", "间"]
        .iter()
        .map(|t| Candidate {
            text: (*t).into(),
            source: CandidateSource::Assoc,
            ..Default::default()
        })
        .collect();
    st.current_page = 0;
    st.selected_index = selected;
}

fn key_event(vk: u32) -> KeyEventData {
    KeyEventData {
        key_code: vk,
        scan_code: 0,
        modifiers: 0,
        event_type: EVENT_KEY_DOWN,
        toggles: 0,
        event_seq: 0,
        prev_char: 0,
        seq_char: 0,
    }
}

fn update(text: &str) -> KeyAction {
    KeyAction::UpdateComposition {
        text: text.into(),
        caret_pos: text.encode_utf16().count() as u32,
    }
}

/// 上屏后挂联想占位组合（`commit_then_new_composition` 的形态）。
fn commit_then_placeholder() -> KeyAction {
    KeyAction::InsertText {
        text: "我".into(),
        new_composition: Some(COMPOSITION_PLACEHOLDER.into()),
        mode_changed: false,
        chinese_mode: true,
        has_new_composition: true,
    }
}

/// 出口动作里的组合串；不是组合更新就炸，免得形态变了断言静默成立。
fn composition_of(action: &KeyAction) -> (&str, u32) {
    match action {
        KeyAction::UpdateComposition { text, caret_pos } => (text.as_str(), *caret_pos),
        other => panic!("期望组合区更新，实得 {other:?}"),
    }
}

fn new_composition_of(action: &KeyAction) -> &str {
    match action {
        KeyAction::InsertText {
            new_composition: Some(c),
            ..
        } => c.as_str(),
        other => panic!("期望带新组合的上屏，实得 {other:?}"),
    }
}

fn type_ni(c: &Coordinator) -> String {
    composition_of(&c.present_composition(&key_event(keymap::VK_A), update("ni")))
        .0
        .to_string()
}

/// 显示内容 × 显示时机 × 编码显示方式 × 候选窗显隐的全矩阵。
///
/// 钉住三条规则：时机不满足时光标处照旧（app_inline 是编码、候选窗内编码是占位符）；
/// 「高亮候选」只放候选，不论编码显示方式；「编码 + 高亮候选」把编码放进光标处，候选窗里有编码也照放。
/// 「非嵌入编码模式」只在编码确实看得见（在候选窗里且窗没隐藏）时生效。
#[test]
fn content_timing_matrix() {
    use PreeditDisplay::{AppInline, CandidateInline, CandidateTop};
    let p = COMPOSITION_PLACEHOLDER;
    // (编码显示方式, 窗隐藏) → 时机满足与否：[always, hidden, code_in_window]
    let scenes: [(PreeditDisplay, bool, [bool; 3]); 6] = [
        (AppInline, false, [true, false, false]),
        (AppInline, true, [true, true, false]),
        (CandidateTop, false, [true, false, true]),
        (CandidateTop, true, [true, true, false]),
        (CandidateInline, false, [true, false, true]),
        (CandidateInline, true, [true, true, false]),
    ];
    let timings = ["always", "hidden", "code_in_window"];
    for (preedit, hidden, applies) in scenes {
        let off = if preedit == AppInline { "ni" } else { p };
        for (ti, timing) in timings.iter().enumerate() {
            for (content, on) in [("candidate", "c0"), ("code_candidate", "nic0")] {
                let c = coord_with(Setup {
                    content,
                    timing,
                    preedit,
                    hidden,
                    ..Default::default()
                });
                fill(&c, 5, 0);
                let want = if applies[ti] { on } else { off };
                assert_eq!(
                    type_ni(&c),
                    want,
                    "preedit={preedit:?} hidden={hidden} timing={timing} content={content}"
                );
            }
        }
    }
}

/// 总开关关着时，任何高级选项都不起作用：出口与没有本功能时一致。
#[test]
fn master_switch_off_changes_nothing() {
    for preedit in [PreeditDisplay::AppInline, PreeditDisplay::CandidateTop] {
        let c = coord_with(Setup {
            enabled: false,
            content: "code_candidate",
            preedit,
            ..Default::default()
        });
        fill(&c, 5, 0);
        let want = if preedit == PreeditDisplay::AppInline {
            "ni"
        } else {
            COMPOSITION_PLACEHOLDER
        };
        assert_eq!(type_ni(&c), want, "{preedit:?}");
    }
}

/// 取高亮项不是第 0 条：空格上屏的是高亮项。只显示候选时光标在候选之后。
#[test]
fn highlighted_candidate_is_previewed_with_caret_at_end() {
    let c = coord();
    fill(&c, 5, 2);
    let got = c.present_composition(&key_event(keymap::VK_A), update("ni"));
    assert_eq!(composition_of(&got), ("c2", 2));
}

/// 无候选（空码）时光标处照旧显示编码：只显示候选的模式下，空组合会让人不知道打了什么。
#[test]
fn no_candidate_keeps_the_code() {
    let c = coord();
    fill(&c, 0, 0);
    assert_eq!(type_ni(&c), "ni");
}

/// 分步选词：组合串整个换成候选时，已转换的前缀要补回来，空格上屏的是「前缀 + 候选」。
#[test]
fn committed_prefix_is_kept_when_only_candidate_is_shown() {
    let c = coord();
    fill(&c, 5, 0);
    c.state.lock().unwrap().committed_text = "你".into();
    assert_eq!(type_ni(&c), "你c0");
}

/// 联想态嵌入高亮联想词，把占位符换掉；「编码 + 高亮候选」在联想态也只放候选（占位符不是编码）。
#[test]
fn association_candidate_replaces_the_placeholder() {
    for content in ["candidate", "code_candidate"] {
        let c = coord_with(Setup {
            content,
            ..Default::default()
        });
        fill_assoc(&c, 1);
        let got = c.present_composition(&key_event(keymap::VK_SPACE), commit_then_placeholder());
        assert_eq!(new_composition_of(&got), "国", "{content}");
    }
}

/// 预留开关 `association = false`：联想态照旧挂占位符。
#[test]
fn association_switch_keeps_the_placeholder() {
    let c = coord_cfg(Setup::default(), |cfg| {
        cfg.ui.candidate.inline_highlight.association = false;
    });
    fill_assoc(&c, 1);
    let got = c.present_composition(&key_event(keymap::VK_SPACE), commit_then_placeholder());
    assert_eq!(new_composition_of(&got), COMPOSITION_PLACEHOLDER);
}

/// 联想态翻高亮同样要刷新：记下的是占位组合，重发时换成新的高亮联想词。
#[test]
fn association_highlight_move_refreshes_the_preview() {
    let c = coord();
    fill_assoc(&c, 0);
    let _ = c.present_composition(&key_event(keymap::VK_SPACE), commit_then_placeholder());
    c.state.lock().unwrap().selected_index = 2;
    let got = c.present_composition(&key_event(keymap::VK_DOWN), KeyAction::Consumed);
    assert_eq!(composition_of(&got), ("间", 1));
}

/// 预览撤掉、要把占位组合原样重发时，光标必须回到占位符前面，否则宿主光标凭空右移一格。
#[test]
fn replayed_placeholder_keeps_caret_before_it() {
    let c = coord();
    fill_assoc(&c, 0);
    let _ = c.present_composition(&key_event(keymap::VK_SPACE), commit_then_placeholder());
    c.state.lock().unwrap().menu_open = true; // 菜单打开期间不预览
    let got = c.present_composition(&key_event(keymap::VK_DOWN), KeyAction::Consumed);
    assert_eq!(composition_of(&got), (COMPOSITION_PLACEHOLDER, 0));
}

/// 翻页键在按键逻辑里回 `Consumed`（编码没变），出口必须把它改成带新预览的组合更新，否则宿主里
/// 停着上一页的候选，按空格打出的却是新页的。走真实按键出口，钉住接线。
#[test]
fn paging_refreshes_the_preview() {
    let c = coord_with(Setup {
        content: "code_candidate",
        ..Default::default()
    });
    fill(&c, 30, 0);
    assert_eq!(type_ni(&c), "nic0");

    let paged = c.handle_key_event_policed(&key_event(keymap::VK_NEXT));
    let expect = {
        let st = c.state.lock().unwrap();
        let gi = c.highlighted_global_index(&st);
        assert!(gi > 0, "前置：翻页键确实翻到了下一页");
        format!("ni{}", st.candidates[gi].text)
    };
    assert_eq!(composition_of(&paged).0, expect);
}

/// 预览没变的 `Consumed` 原样放过：每个吞键都重写组合串会白白触发宿主重排。
#[test]
fn consumed_without_preview_change_stays_consumed() {
    let c = coord();
    fill(&c, 5, 0);
    let _ = type_ni(&c);
    let got = c.present_composition(&key_event(keymap::VK_DOWN), KeyAction::Consumed);
    assert!(matches!(got, KeyAction::Consumed), "{got:?}");
}

/// 会话在按键路径之外结束（失焦、点选、命令）后，记下的组合串已作废，不得凭它重开一个组合。
#[test]
fn stale_memo_is_not_replayed_after_session_ends() {
    let c = coord();
    fill(&c, 5, 0);
    let _ = type_ni(&c);
    {
        let mut st = c.state.lock().unwrap();
        st.input_buffer.clear();
        st.candidates.clear();
    }
    let got = c.present_composition(&key_event(keymap::VK_DOWN), KeyAction::Consumed);
    assert!(matches!(got, KeyAction::Consumed), "{got:?}");
}

/// 上屏后组合结束，下一次 `Consumed` 不能把上屏前的编码重发回宿主。
#[test]
fn commit_forgets_the_composition() {
    let c = coord();
    fill(&c, 5, 0);
    let _ = type_ni(&c);
    let commit = KeyAction::InsertText {
        text: "c0".into(),
        new_composition: None,
        mode_changed: false,
        chinese_mode: true,
        has_new_composition: false,
    };
    let _ = c.present_composition(&key_event(keymap::VK_SPACE), commit);
    fill(&c, 5, 1); // 即使候选又变了（预览不同），也没有可重发的组合串
    let got = c.present_composition(&key_event(keymap::VK_DOWN), KeyAction::Consumed);
    assert!(matches!(got, KeyAction::Consumed), "{got:?}");
}

/// keyup 的 `Consumed` 不改判：各平台的 keyup 应答都不碰组合区，改成组合更新是越权写宿主。
#[test]
fn key_up_is_never_rewritten() {
    let c = coord();
    fill(&c, 5, 0);
    let _ = type_ni(&c);
    fill(&c, 5, 1);
    let up = KeyEventData {
        event_type: wind_ipc::protocol::EVENT_KEY_UP,
        ..key_event(keymap::VK_DOWN)
    };
    let got = c.present_composition(&up, KeyAction::Consumed);
    assert!(matches!(got, KeyAction::Consumed), "{got:?}");
}

/// 推送通路（鼠标点选分步上屏等）改了宿主组合串却不经按键出口，之后不能拿旧编码重发——
/// 那会把点选前的编码写回宿主。
#[test]
fn push_path_invalidates_the_memo() {
    let c = coord();
    fill(&c, 5, 0);
    let _ = type_ni(&c);
    c.push_no_key_ctx_action(&update("你hao"), true, true);
    fill(&c, 5, 1);
    let got = c.present_composition(&key_event(keymap::VK_DOWN), KeyAction::Consumed);
    assert!(matches!(got, KeyAction::Consumed), "{got:?}");
}
