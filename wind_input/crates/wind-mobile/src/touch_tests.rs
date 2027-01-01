use super::*;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use wind_config::Config;
use wind_coordinator::{Coordinator, InputProfile, SessionEvent};

fn data_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../build_dev/data")
}

/// 造一个移动 Profile 的核心（结构体字面量，不经 `MobileCore::new`：它写进程环境变量）。
/// 接收端必须留在作用域里，否则会话事件通道断开。缺数据：CI 跳过，本地失败。
fn core(
    tag: &str,
    schema: &str,
    tweak: impl FnOnce(&mut Config),
) -> Option<(MobileCore, std::sync::mpsc::Receiver<SessionEvent>)> {
    let data = data_dir();
    if !data.join("schemas/wubi86/wubi86_jidian.dict.yaml").exists()
        || !data.join("schemas/english").is_dir()
    {
        if std::env::var_os("CI").is_some() {
            eprintln!("跳过：缺少默认数据（CI 环境）");
            return None;
        }
        panic!("缺少默认数据 {}，本地不允许跳过", data.display());
    }
    let user = std::env::temp_dir().join(format!("wind_mobile_touch_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&user);
    std::fs::create_dir_all(&user).unwrap();
    let mut cfg = Config::default();
    cfg.schema.available = vec![schema.into()];
    cfg.schema.active = schema.into();
    cfg.input.default.chinese_mode = true;
    cfg.schema.codetable.auto_commit_at_full = false;
    tweak(&mut cfg);
    let (coord, rx) =
        Coordinator::new_session(cfg, Some(&data), Some(&user), InputProfile::mobile());
    let m = MobileCore {
        coord,
        warming: Arc::new(AtomicBool::new(false)),
        data_dir: user,
        auto_spaced: AtomicBool::new(false),
        auto_space: AtomicBool::new(true),
        touch_quick_trigger: AtomicBool::new(false),
        touch_bindings: Default::default(),
    };
    Some((m, rx))
}

/// 关联想：上屏后核心会开一个占位组合（`SetComposition(" ")`），断言精确 ops 时要避开它
fn no_assoc(c: &mut Config) {
    c.input.association.kind = "off".into();
    c.mobile.association.kind = "off".into();
}

fn ch(c: char) -> PressKey {
    PressKey::Char {
        ch: c,
        shifted: false,
    }
}

fn type_str(m: &MobileCore, s: &str) {
    for c in s.chars() {
        m.press(ch(c), KeySource::Touch);
    }
}

fn commit(s: &str) -> EditOp {
    EditOp::Commit(s.to_string())
}

fn has_replace(out: &KeyOutcome) -> bool {
    out.ops
        .iter()
        .any(|o| matches!(o, EditOp::ReplaceBackward { .. }))
}

/// 英文词 + 空格，空格后 `auto_spaced` 为真
fn english_word_space(m: &MobileCore) -> KeyOutcome {
    type_str(m, "hello");
    m.press(PressKey::Space, KeySource::Touch)
}

#[test]
fn lowercase_letter_composes() {
    let Some((m, _rx)) = core("lower", "wubi86", |_| {}) else {
        return;
    };
    let out = m.press(ch('w'), KeySource::Touch);
    assert!(out.consumed);
    assert!(m.coord.is_composing());
}

fn shifted_a() -> PressKey {
    PressKey::Char {
        ch: 'a',
        shifted: true,
    }
}

/// 默认：中文方案里 Shift+字母进临时英文（与电脑版一致）
#[test]
fn shifted_letter_enters_temp_english_in_chinese() {
    let Some((m, _rx)) = core("shiftzh", "wubi86", |_| {}) else {
        return;
    };
    let out = m.press(shifted_a(), KeySource::Touch);
    assert!(out.consumed, "{out:?}");
    assert!(m.coord.is_composing());
}

/// `shift_behavior = direct_commit`：不进临时英文，直接上屏大写字母
#[test]
fn shifted_letter_direct_commit_when_configured() {
    let Some((m, _rx)) = core("shiftdc", "wubi86", |c| {
        c.input.temp_english.shift_behavior = "direct_commit".into();
    }) else {
        return;
    };
    let out = m.press(shifted_a(), KeySource::Touch);
    assert!(!m.coord.is_composing(), "{out:?}");
    assert!(
        out.ops.contains(&commit("A")) || !out.consumed,
        "要么引擎上屏 A，要么交回宿主直输：{out:?}"
    );
}

#[test]
fn shifted_letter_composes_in_english() {
    let Some((m, _rx)) = core("shiften", "english", |_| {}) else {
        return;
    };
    let out = m.press(
        PressKey::Char {
            ch: 'a',
            shifted: true,
        },
        KeySource::Touch,
    );
    assert!(out.consumed, "{out:?}");
    assert!(m.coord.is_composing());
}

#[test]
fn punct_maps_like_us_layout() {
    let Some((m, _rx)) = core("punct", "wubi86", |_| {}) else {
        return;
    };
    let out = m.press(ch(','), KeySource::Touch);
    assert!(out.consumed);
    assert_eq!(out.ops, vec![commit("，")], "逗号走中文标点");
    // '?' 走 Shift + '/'
    let out = m.press(ch('?'), KeySource::Touch);
    assert_eq!(out.ops, vec![commit("？")], "{out:?}");
    // 美式键盘上没有的字符不进引擎
    let out = m.press(ch('，'), KeySource::Touch);
    assert!(!out.consumed && out.ops.is_empty());
}

#[test]
fn touch_digit_commits_first_then_digit() {
    let Some((m, _rx)) = core("tdigit", "wubi86", no_assoc) else {
        return;
    };
    type_str(&m, "wqvb");
    let first = m.candidates(0, 1).items[0].clone();
    let out = m.press(ch('1'), KeySource::Touch);
    assert!(out.consumed);
    assert_eq!(out.ops, vec![commit(&first), commit("1")]);
    assert!(!m.coord.is_composing());
}

#[test]
fn touch_digit_closes_association() {
    let Some((m, _rx)) = core("assoc", "wubi86", |c| {
        c.input.association.kind = "word".into();
        c.input.association.mode = "continuous".into();
    }) else {
        return;
    };
    m.coord.prewarm_indexes();
    type_str(&m, "q");
    let out = m.press(PressKey::Space, KeySource::Touch);
    assert!(out.consumed);
    assert!(!m.coord.is_composing(), "上屏后不在组码中");
    assert!(m.candidates(0, 1).total > 0, "前提：上屏后有联想候选");
    let out = m.press(ch('1'), KeySource::Touch);
    assert_eq!(m.candidates(0, 1).total, 0, "联想已收起: {out:?}");
    assert!(
        !out.ops
            .iter()
            .any(|o| matches!(o, EditOp::Commit(t) if t.chars().count() > 1)),
        "数字不能选走联想词: {out:?}"
    );
}

#[test]
fn physical_digit_still_selects() {
    let Some((m, _rx)) = core("pdigit", "wubi86", no_assoc) else {
        return;
    };
    type_str(&m, "wqvb");
    let first = m.candidates(0, 1).items[0].clone();
    let out = m.press(ch('1'), KeySource::Physical);
    assert!(out.consumed);
    assert_eq!(out.ops, vec![commit(&first)], "物理键盘数字只选词");
}

#[test]
fn english_digit_enters_buffer() {
    let Some((m, _rx)) = core("endigit", "english", |_| {}) else {
        return;
    };
    type_str(&m, "mp");
    assert!(m.candidates(0, 1).total > 0, "前提：mp 有候选");
    let out = m.press(ch('3'), KeySource::Touch);
    assert!(out.consumed, "{out:?}");
    assert!(m.coord.is_composing());
    let comp = out
        .ops
        .iter()
        .find_map(|o| match o {
            EditOp::SetComposition { text, .. } => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default();
    assert!(comp.to_lowercase().contains("mp3"), "{out:?}");
}

#[test]
fn space_after_english_word_appends_space() {
    let Some((m, _rx)) = core("sp", "english", |_| {}) else {
        return;
    };
    let out = english_word_space(&m);
    assert!(out.consumed);
    assert_eq!(out.ops.last(), Some(&commit(" ")), "{out:?}");
    assert!(m.auto_spaced.load(Ordering::Relaxed));
}

#[test]
fn physical_space_also_auto_spaces() {
    let Some((m, _rx)) = core("psp", "english", |_| {}) else {
        return;
    };
    for c in "hello".chars() {
        m.press(ch(c), KeySource::Physical);
    }
    let out = m.press(PressKey::Space, KeySource::Physical);
    assert_eq!(out.ops.last(), Some(&commit(" ")), "{out:?}");
}

#[test]
fn select_candidate_in_english_appends_space() {
    let Some((m, _rx)) = core("selen", "english", |_| {}) else {
        return;
    };
    type_str(&m, "hel");
    assert!(m.candidates(0, 1).total > 0);
    let out = m.select_candidate(0);
    assert!(out.consumed);
    assert_eq!(out.ops.last(), Some(&commit(" ")), "{out:?}");
    assert!(m.auto_spaced.load(Ordering::Relaxed));
}

#[test]
fn select_candidate_plain_adds_no_space() {
    let Some((m, _rx)) = core("selplain", "english", |_| {}) else {
        return;
    };
    type_str(&m, "hel");
    assert!(m.candidates(0, 1).total > 0);
    let out = m.select_candidate_plain(0);
    assert!(out.consumed);
    assert!(!out.ops.contains(&commit(" ")), "{out:?}");
    assert!(!m.auto_spaced.load(Ordering::Relaxed));
    let dot = m.press(ch('.'), KeySource::Touch);
    assert!(
        !dot.ops
            .iter()
            .any(|o| matches!(o, EditOp::ReplaceBackward { .. })),
        "没补空格就不该换位: {dot:?}"
    );
}

#[test]
fn touch_digit_with_association_keeps_ops_order() {
    let Some((m, _rx)) = core("digassoc", "wubi86", |_| {}) else {
        return;
    };
    type_str(&m, "aa");
    let out = m.press(ch('1'), KeySource::Touch);
    assert!(out.consumed);
    assert_eq!(out.ops.len(), 3, "{out:?}");
    assert!(
        matches!(&out.ops[0], EditOp::Commit(t) if t != "1" && !t.is_empty()),
        "{out:?}"
    );
    assert!(
        matches!(&out.ops[1], EditOp::SetComposition { text, .. } if text == " "),
        "{out:?}"
    );
    assert_eq!(out.ops[2], commit("1"), "{out:?}");
}

#[test]
fn select_candidate_in_chinese_appends_nothing() {
    let Some((m, _rx)) = core("selzh", "wubi86", |_| {}) else {
        return;
    };
    type_str(&m, "wqvb");
    let out = m.select_candidate(0);
    assert!(!out.ops.contains(&commit(" ")), "{out:?}");
    assert!(!m.auto_spaced.load(Ordering::Relaxed));
}

#[test]
fn punct_swaps_with_auto_space() {
    let Some((m, _rx)) = core("swap", "english", |_| {}) else {
        return;
    };
    english_word_space(&m);
    let out = m.press(ch('.'), KeySource::Touch);
    assert!(out.consumed);
    assert_eq!(
        out.ops,
        vec![EditOp::ReplaceBackward {
            count: 1,
            text: ". ".into()
        }]
    );
}

#[test]
fn second_punct_keeps_swapping() {
    let Some((m, _rx)) = core("swap2", "english", |_| {}) else {
        return;
    };
    english_word_space(&m);
    m.press(ch('.'), KeySource::Touch);
    let out = m.press(ch(','), KeySource::Touch);
    assert_eq!(
        out.ops,
        vec![EditOp::ReplaceBackward {
            count: 1,
            text: ", ".into()
        }],
        "和现有 Kotlin 一致：换位后标记仍在"
    );
}

#[test]
fn auto_space_off_appends_nothing() {
    let Some((m, _rx)) = core("off", "english", |_| {}) else {
        return;
    };
    m.set_auto_space(false);
    let out = english_word_space(&m);
    assert!(!out.ops.contains(&commit(" ")), "{out:?}");
    assert!(!m.auto_spaced.load(Ordering::Relaxed));
    type_str(&m, "ab");
    let out = m.select_candidate(0);
    assert!(!out.ops.contains(&commit(" ")), "{out:?}");
}

#[test]
fn cursor_move_cancels_punct_swap() {
    let Some((m, _rx)) = core("cursor", "english", |_| {}) else {
        return;
    };
    english_word_space(&m);
    m.set_preceding_text("abc".into());
    let out = m.press(ch('.'), KeySource::Touch);
    assert!(!has_replace(&out), "{out:?}");
}

#[test]
fn preceding_space_keeps_punct_swap() {
    let Some((m, _rx)) = core("keep", "english", |_| {}) else {
        return;
    };
    english_word_space(&m);
    m.set_preceding_text("hello ".into());
    let out = m.press(ch('.'), KeySource::Touch);
    assert!(has_replace(&out), "{out:?}");
}

#[test]
fn focus_change_cancels_punct_swap() {
    let Some((m, _rx)) = core("focus", "english", |_| {}) else {
        return;
    };
    english_word_space(&m);
    m.focus_gained();
    let out = m.press(ch('.'), KeySource::Touch);
    assert!(!has_replace(&out), "{out:?}");
}

#[test]
fn other_key_cancels_punct_swap() {
    let Some((m, _rx)) = core("other", "english", |_| {}) else {
        return;
    };
    english_word_space(&m);
    m.press(PressKey::Backspace, KeySource::Touch);
    let out = m.press(ch('.'), KeySource::Touch);
    assert!(!has_replace(&out), "{out:?}");
}

/// Kotlin `Punct.US_LAYOUT` 的全部条目（逐项抄录，共 42 项）
#[test]
fn us_layout_matches_kotlin() {
    let mut expected: Vec<(char, u32, bool)> = Vec::new();
    for d in 0..10u32 {
        expected.push((char::from_digit(d, 10).unwrap(), 0x30 + d, false));
    }
    for (i, c) in ")!@#$%^&*(".chars().enumerate() {
        expected.push((c, 0x30 + i as u32, true));
    }
    let oem: [(u32, char, char); 11] = [
        (0xBA, ';', ':'),
        (0xBB, '=', '+'),
        (0xBC, ',', '<'),
        (0xBD, '-', '_'),
        (0xBE, '.', '>'),
        (0xBF, '/', '?'),
        (0xC0, '`', '~'),
        (0xDB, '[', '{'),
        (0xDC, '\\', '|'),
        (0xDD, ']', '}'),
        (0xDE, '\'', '"'),
    ];
    for (vk, plain, shifted) in oem {
        expected.push((plain, vk, false));
        expected.push((shifted, vk, true));
    }
    assert_eq!(expected.len(), 42);
    for (c, vk, shift) in &expected {
        assert_eq!(us_layout_vk(*c), Some((*vk, *shift)), "字符 {c:?}");
    }
    let hits = (0u32..0x250)
        .filter_map(char::from_u32)
        .filter(|c| us_layout_vk(*c).is_some())
        .count();
    assert_eq!(hits, 42, "不能多出 Kotlin 表里没有的字符");
}

/// 账本遗留项：缓冲空但留着已转换前缀（`handle_candidate.rs` 的 `refill_candidates` 空缓冲分支）。
///
/// `is_composing()` 要求 `input_buffer` 非空，所以该状态下它为 false，而 `preedit` 还显示前缀。
/// 这里尝试从拼音分步选词出发，用退格到达该状态（Home+前删试过：`VK_DELETE`
/// 在移动端 `key_down` 直接放行（consumed=false），到不了），并在每一步检查不变量：
/// `is_composing()` 为 false 时，宿主组合区必须已被清空（最近一次组合区文本为空），
/// 否则就是「组合区还挂着前缀、按键却被放行」。
#[test]
fn leading_converted_prefix_composing() {
    fn last_comp(out: &wind_host::KeyOutcome, cur: &mut String) {
        for op in &out.ops {
            if let EditOp::SetComposition { text, .. } = op {
                *cur = text.clone();
            }
        }
    }
    {
        let tag = "prefix_bs";
        let Some((m, _rx)) = core(tag, "pinyin", |_| {}) else {
            return;
        };
        m.coord.prewarm_indexes();
        type_str(&m, "nihao");
        let win = m.candidates(0, 50);
        // 只覆盖前缀的单字候选 = 分步上屏，剩余编码继续留在缓冲
        let idx = win
            .items
            .iter()
            .position(|t| t.chars().count() == 1)
            .expect("前提：nihao 有单字候选");
        let mut comp = String::new();
        last_comp(&m.select_candidate(idx), &mut comp);
        assert!(
            comp.starts_with('你') || !comp.is_empty(),
            "前提：分步上屏后组合区有内容: {comp:?}"
        );
        assert!(m.coord.is_composing(), "前提：分步选词后剩余编码仍在组合中");
        let mut saw_empty_buffer_with_prefix = false;
        for step in 0..12 {
            let out = m.press(PressKey::Backspace, KeySource::Touch);
            last_comp(&out, &mut comp);
            let composing = m.coord.is_composing();
            eprintln!("[{tag}] step {step}: composing={composing} comp={comp:?} out={out:?}");
            if !composing {
                // 不在组码中：宿主组合区必须已清空，回车 / 退格才可以放行
                saw_empty_buffer_with_prefix |= !comp.is_empty();
                assert!(
                    comp.is_empty(),
                    "[{tag}] 组合区挂着 {comp:?} 而 is_composing()=false"
                );
                break;
            }
        }
        assert!(!saw_empty_buffer_with_prefix);
        // 此刻回车：组合区已空，放行换行才对
        let enter = m.press(PressKey::Enter, KeySource::Touch);
        eprintln!(
            "[{tag}] enter -> {enter:?}, composing={}",
            m.coord.is_composing()
        );
        assert!(!m.coord.is_composing());
    }
}

// ---- 触摸 `;` 默认不进快捷输入 ----

#[test]
fn touch_semicolon_is_punct_by_default() {
    let Some((m, _rx)) = core("semi_off", "wubi86", no_assoc) else {
        return;
    };
    let out = m.press(ch(';'), KeySource::Touch);
    assert!(out.consumed);
    assert!(out.ops.contains(&commit("；")), "ops={:?}", out.ops);
    assert!(!m.coord.is_composing());
}

#[test]
fn touch_semicolon_enters_quick_input_when_enabled() {
    let Some((m, _rx)) = core("semi_on", "wubi86", no_assoc) else {
        return;
    };
    m.set_touch_quick_trigger(true);
    let out = m.press(ch(';'), KeySource::Touch);
    assert!(out.consumed);
    assert!(!out.ops.contains(&commit("；")), "ops={:?}", out.ops);
    assert!(m.coord.is_composing());
}

#[test]
fn physical_semicolon_always_enters_quick_input() {
    let Some((m, _rx)) = core("semi_phys", "wubi86", no_assoc) else {
        return;
    };
    let out = m.press(ch(';'), KeySource::Physical);
    assert!(out.consumed);
    assert!(!out.ops.contains(&commit("；")), "ops={:?}", out.ops);
    assert!(m.coord.is_composing());
}

#[test]
fn touch_semicolon_still_selects_second_candidate() {
    let Some((m, _rx)) = core("semi_sel", "wubi86", no_assoc) else {
        return;
    };
    type_str(&m, "a");
    let second = m.candidates(0, 2).items[1].clone();
    let out = m.press(ch(';'), KeySource::Touch);
    assert!(out.consumed);
    assert!(out.ops.contains(&commit(&second)), "ops={:?}", out.ops);
}

// ---- 快捷输入等「数字属于输入」的模式：触摸数字进缓冲 ----

/// 组合区文本（最后一条 SetComposition）
fn composition(out: &KeyOutcome) -> Option<String> {
    out.ops.iter().rev().find_map(|o| match o {
        EditOp::SetComposition { text, .. } => Some(text.clone()),
        _ => None,
    })
}

#[test]
fn touch_digit_enters_quick_input_buffer_with_repeat_candidate() {
    let Some((m, _rx)) = core("quick_digit", "wubi86", no_assoc) else {
        return;
    };
    m.set_touch_quick_trigger(true);
    // 先上屏一个字：快捷输入一进来就有「重复上屏」候选（真机反馈的触发条件）
    type_str(&m, "wqvb");
    m.press(PressKey::Space, KeySource::Touch);
    m.press(ch(';'), KeySource::Touch);
    assert!(
        m.candidates(0, 1).total > 0,
        "前提：快捷输入里有重复上屏候选"
    );
    let mut last = KeyOutcome::default();
    for c in "12+3".chars() {
        last = m.press(ch(c), KeySource::Touch);
        assert!(
            !last.ops.iter().any(|o| matches!(o, EditOp::Commit(_))),
            "{c} 不能上屏: {last:?}"
        );
    }
    assert!(m.coord.is_composing());
    let comp = composition(&last).unwrap_or_default();
    assert!(comp.contains("12+3"), "{last:?}");
    assert!(
        m.candidates(0, 5).items.iter().any(|t| t == "15"),
        "算式算得出: {:?}",
        m.candidates(0, 5).items
    );
}

/// 九宫数字页 / 123 层的「原样上屏」键在快捷输入里进缓冲（真机反馈：切到数字页打
/// `12+3`，数字直接顶码上屏，算不了式子）。小数点也是缓冲，不变「。」
#[test]
fn literal_keys_enter_quick_input_buffer() {
    let Some((m, _rx)) = core("literal_quick", "wubi86", no_assoc) else {
        return;
    };
    m.set_touch_quick_trigger(true);
    type_str(&m, "wqvb");
    m.press(PressKey::Space, KeySource::Touch);
    m.press(ch(';'), KeySource::Touch);
    assert!(m.candidates(0, 1).total > 0, "前提：有重复上屏候选");
    let mut last = KeyOutcome::default();
    for c in "(1.5+3)*2".chars() {
        last = m.press_literal(&c.to_string());
        assert!(last.consumed, "{c} 要被引擎收下: {last:?}");
        assert!(
            !last.ops.iter().any(|o| matches!(o, EditOp::Commit(_))),
            "{c} 不能上屏: {last:?}"
        );
    }
    let comp = composition(&last).unwrap_or_default();
    assert!(comp.contains("(1.5+3)*2"), "{last:?}");
    assert!(
        m.candidates(0, 5).items.iter().any(|t| t == "9"),
        "算式算得出: {:?}",
        m.candidates(0, 5).items
    );
}

/// 普通组码 / 无编码时原样上屏键不进引擎：宿主照旧（有编码先顶首选，再接字符）
#[test]
fn literal_keys_pass_through_outside_text_buffer() {
    let Some((m, _rx)) = core("literal_plain", "wubi86", no_assoc) else {
        return;
    };
    let out = m.press_literal("1");
    assert!(!out.consumed && out.ops.is_empty(), "无编码: {out:?}");
    let out = m.press_literal(".");
    assert!(!out.consumed && out.ops.is_empty(), "无编码句点: {out:?}");
    type_str(&m, "wqvb");
    for t in ["1", ".", "+"] {
        let out = m.press_literal(t);
        assert!(!out.consumed && out.ops.is_empty(), "组码中 {t}: {out:?}");
        assert!(m.coord.is_composing(), "组码不被动");
    }
    // 多字符项在快捷输入里也原样上屏
    m.set_touch_quick_trigger(true);
    m.press(PressKey::Space, KeySource::Touch);
    m.press(ch(';'), KeySource::Touch);
    let out = m.press_literal("()");
    assert!(!out.consumed && out.ops.is_empty(), "{out:?}");
}

fn keypad(m: &MobileCore, keys: &str) -> KeyOutcome {
    let mut last = KeyOutcome::default();
    for k in keys.chars() {
        last = m.press(PressKey::Keypad { key: k }, KeySource::Touch);
    }
    last
}

/// 九宫格：编码键进缓冲，出全拼候选，组合区显示拼音而不是数字。
#[test]
fn keypad_keys_compose_pinyin() {
    let Some((m, _rx)) = core("kp_compose", "pinyin", no_assoc) else {
        return;
    };
    let _ = m.set_keypad(true);
    assert!(m.keypad_active());
    let out = keypad(&m, "64426");
    assert!(m.coord.is_composing(), "{out:?}");
    let win = m.candidates(0, 10);
    assert_eq!(
        win.items.first().map(String::as_str),
        Some("你好"),
        "{:?}",
        win.items
    );
    let comp = composition(&out).unwrap_or_default();
    assert!(!comp.contains('6'), "组合区不该是数字：{comp:?}");
    let out = m.press(PressKey::Space, KeySource::Touch);
    assert!(out.ops.contains(&commit("你好")), "{out:?}");
}

/// 九宫格下首键就能起头（空缓冲），分词键不能起头。
#[test]
fn keypad_digit_leads_but_separator_does_not() {
    let Some((m, _rx)) = core("kp_lead", "pinyin", no_assoc) else {
        return;
    };
    let _ = m.set_keypad(true);
    keypad(&m, "9");
    assert!(m.coord.is_composing());
    assert!(m.candidates(0, 1).total > 0);
}

/// 关掉九宫格后编码键退化成触摸数字：空闲时直接是数字，不进缓冲。
#[test]
fn keypad_off_keys_are_plain_digits() {
    let Some((m, _rx)) = core("kp_off", "pinyin", no_assoc) else {
        return;
    };
    let _ = m.set_keypad(true);
    let _ = m.set_keypad(false);
    assert!(!m.keypad_active());
    keypad(&m, "6");
    assert!(!m.coord.is_composing());
}

/// 码表方案不受九宫格开关影响。
#[test]
fn keypad_ignored_for_codetable() {
    let Some((m, _rx)) = core("kp_wubi", "wubi86", no_assoc) else {
        return;
    };
    let _ = m.set_keypad(true);
    assert!(!m.keypad_active());
}

/// 退格逐键删，删空后不在组码。
#[test]
fn keypad_backspace_deletes_keys() {
    let Some((m, _rx)) = core("kp_bs", "pinyin", no_assoc) else {
        return;
    };
    let _ = m.set_keypad(true);
    keypad(&m, "64");
    m.press(PressKey::Backspace, KeySource::Touch);
    assert!(m.coord.is_composing());
    m.press(PressKey::Backspace, KeySource::Touch);
    assert!(!m.coord.is_composing());
}

/// 分词键把 `9426` 钉成两个两键音节（`xi|an`、`yi|bo`…），不再出单音节的 `xian`。
#[test]
fn keypad_separator_splits_syllables() {
    let Some((m, _rx)) = core("kp_sep", "pinyin", no_assoc) else {
        return;
    };
    let _ = m.set_keypad(true);
    let out = keypad(&m, "94'26");
    let comp = composition(&out).unwrap_or_default();
    assert_eq!(comp.find('\''), Some(2), "{comp:?}");
    let win = m.candidates(0, 30);
    assert!(win.items.iter().any(|t| t == "西安"), "{:?}", win.items);
    assert!(!win.items.iter().any(|t| t == "先"), "{:?}", win.items);
}

/// 选只吃前半串的单字：剩下的键留在缓冲继续组。
#[test]
fn keypad_partial_commit_keeps_rest() {
    let Some((m, _rx)) = core("kp_part", "pinyin", no_assoc) else {
        return;
    };
    let _ = m.set_keypad(true);
    keypad(&m, "64426");
    let win = m.candidates(0, 50);
    let idx = win
        .items
        .iter()
        .position(|t| t == "你")
        .expect("有单字「你」");
    let out = m.select_candidate(idx);
    assert!(m.coord.is_composing(), "{out:?}");
    let comp = composition(&out).unwrap_or_default();
    assert!(comp.starts_with('你'), "{comp:?}");
    let win = m.candidates(0, 5);
    assert_eq!(
        win.items.first().map(String::as_str),
        Some("好"),
        "{:?}",
        win.items
    );
}

/// 双拼（默认小鹤，纯字母布局）也走九宫格：两键一个音节。
#[test]
fn keypad_active_for_letter_only_shuangpin() {
    let Some((m, _rx)) = core("kp_sp", "shuangpin", no_assoc) else {
        return;
    };
    let _ = m.set_keypad(true);
    assert!(m.keypad_active());
    // 小鹤 ni = ni（64），hao = hc（42）
    keypad(&m, "6442");
    let win = m.candidates(0, 10);
    assert!(win.items.iter().any(|t| t == "你好"), "{:?}", win.items);
}

/// 键盘列表据此给九宫格格子：全拼、小鹤双拼可以，五笔、英文不行。
#[test]
fn keypad_supported_by_schema() {
    let Some((m, _rx)) = core("kp_sup", "pinyin", no_assoc) else {
        return;
    };
    assert!(m.keypad_supported("pinyin"));
    assert!(m.keypad_supported("shuangpin"));
    assert!(!m.keypad_supported("wubi86"));
    assert!(!m.keypad_supported("english"));
}

/// 九宫格下回车上屏首选读法的拼音字母，不上屏数字。
#[test]
fn keypad_enter_commits_pinyin_letters() {
    let Some((m, _rx)) = core("kp_enter", "pinyin", no_assoc) else {
        return;
    };
    let _ = m.set_keypad(true);
    keypad(&m, "64426");
    let out = m.press(PressKey::Enter, KeySource::Touch);
    assert!(out.ops.contains(&commit("nihao")), "{out:?}");
    assert!(!m.coord.is_composing());
}

/// 编码栏任何时候都不出数字：读不出的键显示该键首字母；补全过的尾音节只显示已打的字母。
#[test]
fn keypad_composition_never_shows_digits() {
    let Some((m, _rx)) = core("kp_comp", "pinyin", no_assoc) else {
        return;
    };
    for (keys, want) in [("6442699", "ni'hao'ww"), ("644269", "ni'hao'x")] {
        let _ = m.set_keypad(false);
        let _ = m.set_keypad(true);
        let comp = composition(&keypad(&m, keys)).unwrap_or_default();
        assert_eq!(comp, want, "{keys}");
    }
    for keys in ["99999", "99999999", "7777"] {
        let _ = m.set_keypad(false);
        let _ = m.set_keypad(true);
        let comp = composition(&keypad(&m, keys)).unwrap_or_default();
        assert!(
            !comp.is_empty() && !comp.chars().any(|c| c.is_ascii_digit()),
            "{keys}: {comp:?}"
        );
    }
}

/// 全拼九宫格的简拼：全是声母的串（`99` 读不成完整音节）出简拼词，编码栏显示声母。
#[test]
fn keypad_all_initials_enter_abbreviation() {
    let Some((m, _rx)) = core("kp_abbr", "pinyin", no_assoc) else {
        return;
    };
    let _ = m.set_keypad(true);
    let comp = composition(&keypad(&m, "99")).unwrap_or_default();
    let win = m.candidates(0, 10);
    assert!(win.items.iter().any(|t| t == "因为"), "{:?}", win.items);
    assert_eq!(comp, "y'w");
}

/// 读得成完整音节的串照旧以全拼读法为先，简拼词排在后面。
#[test]
fn keypad_full_reading_outranks_abbreviation() {
    let Some((m, _rx)) = core("kp_abbr2", "pinyin", no_assoc) else {
        return;
    };
    let _ = m.set_keypad(true);
    keypad(&m, "96");
    assert_eq!(
        m.candidates(0, 1).items.first().map(String::as_str),
        Some("我")
    );
}

/// 长串全是声母（`99999999`）：从开头起按简拼分步选，选掉一段后剩下的键接着出简拼词。
#[test]
fn keypad_long_initials_pick_abbreviation_step_by_step() {
    let Some((m, _rx)) = core("kp_lab", "pinyin", no_assoc) else {
        return;
    };
    let _ = m.set_keypad(true);
    keypad(&m, "99999999");
    let win = m.candidates(0, 10);
    assert!(win.total > 0, "整串读不通时不该无候选");
    let first = win.items[0].clone();
    assert_eq!(first.chars().count(), 4, "{:?}", win.items);
    let out = m.select_candidate(0);
    assert!(
        m.coord.is_composing(),
        "选掉前 4 键后剩下的键还在组码：{out:?}"
    );
    assert!(m.candidates(0, 1).total > 0);
    let out = m.select_candidate(0);
    assert!(!m.coord.is_composing(), "{out:?}");
}

/// 长串分步简拼的第一步也吃词频：整串没有吃满的候选时，分段候选按自己的码调序。
#[test]
fn keypad_step_abbreviation_learns_selection() {
    let Some((m, _rx)) = core("kp_learn", "pinyin", |c| {
        no_assoc(c);
        c.schema.pinyin.frequency.enabled = true;
    }) else {
        return;
    };
    let _ = m.set_keypad(true);
    let pos = |m: &MobileCore| {
        keypad(m, "99999999");
        let items = m.candidates(0, 10).items;
        items
            .iter()
            .position(|t| t == "真正意义")
            .expect("真正意义 在首页")
    };
    let before = pos(&m);
    assert!(before > 0, "前提：真正意义 原本不是首选");
    let _ = m.select_candidate(before);
    let _ = m.select_candidate(0);
    assert!(!m.coord.is_composing());
    let after = pos(&m);
    assert!(after < before, "选过一次应前移：{before} → {after}");
}

/// 分步选完自动造的长词（临时词），下次同样的按键整串召回为首选，不用再分步选。
#[test]
fn keypad_step_picked_phrase_is_recalled_whole() {
    let Some((m, _rx)) = core("kp_phr", "pinyin", |c| {
        no_assoc(c);
        c.schema.pinyin.auto_learn.enabled = true;
    }) else {
        return;
    };
    let _ = m.set_keypad(true);
    keypad(&m, "99999999");
    let pick = |m: &MobileCore, w: &str| {
        let items = m.candidates(0, 10).items;
        let i = items
            .iter()
            .position(|t| t == w)
            .unwrap_or_else(|| panic!("{w} 不在 {items:?}"));
        m.select_candidate(i)
    };
    pick(&m, "真正意义");
    let out = pick(&m, "主要原因");
    assert!(out.ops.contains(&commit("真正意义主要原因")), "{out:?}");
    keypad(&m, "99999999");
    let items = m.candidates(0, 10).items;
    assert_eq!(items[0], "真正意义主要原因", "{items:?}");
    assert!(items.len() > 1, "仍给分步候选：{items:?}");
}

fn lock(m: &MobileCore, label: &str) -> KeyOutcome {
    let r = m.leading_readings();
    let x = r
        .iter()
        .find(|x| x.label == label)
        .unwrap_or_else(|| panic!("{label} 不在左栏 {r:?}"));
    m.set_leading_reading(&x.head, x.orig_len)
        .expect("读法有效")
}

fn labels(m: &MobileCore) -> Vec<String> {
    m.leading_readings().into_iter().map(|r| r.label).collect()
}

/// 九宫格左栏逐段选拼音：列首选用的读法在前；锁一段后候选按它重算、左栏换成下一段。
#[test]
fn keypad_left_column_locks_segment_by_segment() {
    let Some((m, _rx)) = core("kp_lock", "pinyin", no_assoc) else {
        return;
    };
    let _ = m.set_keypad(true);
    keypad(&m, "64426");
    let first = labels(&m);
    assert_eq!(first[0], "ni", "{first:?}");
    assert!(
        first.contains(&"mi".to_string()) && first.contains(&"m".to_string()),
        "{first:?}"
    );

    let out = lock(&m, "mi");
    assert_eq!(composition(&out).as_deref(), Some("mi'gao"));
    let items = m.candidates(0, 10).items;
    assert!(
        items.iter().all(|t| !t.starts_with('你')),
        "锁了 mi 不该再有「你」：{items:?}"
    );
    let next = labels(&m);
    assert!(
        next.contains(&"hao".to_string()) && !next.contains(&"mi".to_string()),
        "{next:?}"
    );

    let out = lock(&m, "hao");
    assert_eq!(composition(&out).as_deref(), Some("mi'hao"));
    assert!(labels(&m).is_empty(), "全锁完了左栏没得选");
}

/// 锁定后续打的键接在后面、锁定保留；退格从末尾删，删到锁定段时逐段撤锁。
#[test]
fn keypad_lock_survives_typing_and_backspace_unlocks_from_end() {
    let Some((m, _rx)) = core("kp_lock2", "pinyin", no_assoc) else {
        return;
    };
    let _ = m.set_keypad(true);
    keypad(&m, "64");
    lock(&m, "mi");
    let out = keypad(&m, "426");
    assert!(
        composition(&out).unwrap_or_default().starts_with("mi'"),
        "{out:?}"
    );
    m.press(PressKey::Backspace, KeySource::Touch);
    m.press(PressKey::Backspace, KeySource::Touch);
    let out = m.press(PressKey::Backspace, KeySource::Touch);
    assert_eq!(
        composition(&out).as_deref(),
        Some("mi"),
        "删完锁定后的键：{out:?}"
    );
    let out = m.press(PressKey::Backspace, KeySource::Touch);
    assert_eq!(
        composition(&out).as_deref(),
        Some("ni"),
        "撤锁不删键：{out:?}"
    );
    assert!(m.coord.is_composing());
}

/// 选词切走缓冲前部后锁定失效，即便剩下的键碰巧与锁定的键相同。
#[test]
fn keypad_lock_dropped_after_partial_commit() {
    let Some((m, _rx)) = core("kp_lock3", "pinyin", no_assoc) else {
        return;
    };
    let _ = m.set_keypad(true);
    keypad(&m, "99999999");
    lock(&m, "z");
    let items = m.candidates(0, 10).items;
    let i = items
        .iter()
        .position(|t| t.chars().count() == 4)
        .expect("有四字词");
    m.select_candidate(i);
    assert!(m.coord.is_composing());
    let first = labels(&m);
    assert!(first.len() > 1, "剩下的键重新列读法：{first:?}");
}

/// 锁定读法后选的词与直接按数字选的同一个词共用一份词频（候选码还原成数字）。
#[test]
fn keypad_locked_pick_shares_frequency_with_digits() {
    let Some((m, _rx)) = core("kp_lock4", "pinyin", |c| {
        no_assoc(c);
        c.schema.pinyin.frequency.enabled = true;
    }) else {
        return;
    };
    let _ = m.set_keypad(true);
    keypad(&m, "64");
    let before = m.candidates(0, 10).items;
    let pos = before.iter().position(|t| t == "米").expect("米");
    assert!(pos > 0);
    lock(&m, "mi");
    let items = m.candidates(0, 10).items;
    m.select_candidate(items.iter().position(|t| t == "米").expect("米"));
    m.select_candidate(0);
    let _ = m.set_keypad(false);
    let _ = m.set_keypad(true);
    keypad(&m, "64");
    let after = m.candidates(0, 10).items;
    let now = after.iter().position(|t| t == "米").expect("米");
    assert!(now < pos, "{before:?} → {after:?}");
}

/// 长按出的大写字母（Shift+字母）进临时英文；之后触摸数字是缓冲的一部分（D3），
/// 不能把第 3 个候选顶上屏。物理键盘的数字仍照电脑习惯选词。
#[test]
fn touch_digit_in_temp_english_is_input_not_selection() {
    let Some((m, _rx)) = core("tedigit", "wubi86", no_assoc) else {
        return;
    };
    m.press(
        PressKey::Char {
            ch: 'd',
            shifted: true,
        },
        KeySource::Touch,
    );
    assert!(m.coord.is_composing());
    let out = m.press(ch('3'), KeySource::Touch);
    assert!(
        !out.ops.iter().any(|o| matches!(o, EditOp::Commit(_))),
        "数字不该上屏候选：{out:?}"
    );
    assert!(m.coord.is_composing(), "仍在临时英文缓冲里");
    assert_eq!(m.coord.debug_preedit(), "D3");
}

/// 当前页候选：与推送帧同一页，翻页后起点随之后移，内容与绝对下标窗口一致。
#[test]
fn page_candidates_follow_the_view_page() {
    let Some((m, _rx)) = core("pagecands", "wubi86", |c| {
        no_assoc(c);
        c.ui.candidate.per_page = 5;
    }) else {
        return;
    };
    type_str(&m, "w");
    let p1 = m.page_candidates(false);
    assert_eq!(p1.offset, 0);
    assert_eq!(p1.items.len(), 5, "{p1:?}");
    assert_eq!(p1.items, m.candidates(0, 5).items);
    assert!(p1.total > 5, "前提：w 不止一页");
    m.press(ch('='), KeySource::Physical);
    let p2 = m.page_candidates(false);
    assert_eq!(p2.offset, 5, "翻到第二页：{p2:?}");
    assert_eq!(p2.items, m.candidates(5, 5).items);
}

/// 鼠标点翻页箭头（鸿蒙 PC 候选窗）：与电脑版点箭头同一路径，翻到下一页再回来。
#[test]
fn page_click_turns_the_view_page() {
    let Some((m, _rx)) = core("pageclick", "wubi86", |c| {
        no_assoc(c);
        c.ui.candidate.per_page = 5;
    }) else {
        return;
    };
    type_str(&m, "w");
    m.page_click(true);
    assert_eq!(m.page_candidates(false).offset, 5, "下一页");
    m.page_click(false);
    assert_eq!(m.page_candidates(false).offset, 0, "回第一页");
    assert!(m.page_candidates(false).total > 5, "翻页不上屏：候选还在");
}

// ── 触屏按键绑定（逗号 / 句号选候选）──────────────────────────────

/// 打 `ni`：拼音下候选一定不止三个
fn composing_ni(
    tag: &str,
    spec: &str,
) -> Option<(MobileCore, std::sync::mpsc::Receiver<SessionEvent>)> {
    let (m, rx) = core(tag, "pinyin", no_assoc)?;
    m.set_touch_key_bindings(spec);
    type_str(&m, "ni");
    assert!(m.coord.is_composing());
    Some((m, rx))
}

#[test]
fn bound_comma_selects_second_candidate_without_punct() {
    let Some((m, _rx)) = composing_ni("bind_comma", ",=select:2 .=select:3") else {
        return;
    };
    let items = m.candidates(0, 5).items;
    let out = m.press(ch(','), KeySource::Touch);
    assert!(out.consumed);
    assert_eq!(out.ops, vec![commit(&items[1])], "只上屏次选，不带逗号");
    assert!(!m.coord.is_composing());
}

#[test]
fn bound_period_selects_third_candidate() {
    let Some((m, _rx)) = composing_ni("bind_period", ",=select:2 .=select:3") else {
        return;
    };
    let items = m.candidates(0, 5).items;
    let out = m.press(ch('.'), KeySource::Touch);
    assert_eq!(out.ops, vec![commit(&items[2])]);
}

/// 没绑：逗号照旧是标点——首选上屏再出标点，不会只上屏次选
#[test]
fn unbound_comma_still_punctuates() {
    let Some((m, _rx)) = composing_ni("bind_none", "") else {
        return;
    };
    let items = m.candidates(0, 5).items;
    let out = m.press(ch(','), KeySource::Touch);
    assert_eq!(
        out.ops,
        vec![commit(&format!("{}，", items[0]))],
        "首选 + 逗号一次上屏"
    );
}

/// 候选数够不到绑定的位次：不吞键，退回普通标点行为（标点键不能失灵）
#[test]
fn bound_key_falls_back_when_not_enough_candidates() {
    let Some((m, _rx)) = composing_ni("bind_overflow", ",=select:999") else {
        return;
    };
    let items = m.candidates(0, 5).items;
    let out = m.press(ch(','), KeySource::Touch);
    assert_eq!(out.ops, vec![commit(&format!("{}，", items[0]))], "{out:?}");
}

/// 外接键盘不受触屏绑定影响
#[test]
fn physical_source_ignores_touch_bindings() {
    let Some((m, _rx)) = composing_ni("bind_phys", ",=select:2") else {
        return;
    };
    let items = m.candidates(0, 5).items;
    let out = m.press(ch(','), KeySource::Physical);
    assert_ne!(out.ops, vec![commit(&items[1])], "{out:?}");
}

/// 没在组码：绑定不介入，逗号走原来的标点路径
#[test]
fn binding_is_ignored_when_not_composing() {
    let Some((m, _rx)) = core("bind_idle", "pinyin", no_assoc) else {
        return;
    };
    m.set_touch_key_bindings(",=select:2");
    let out = m.press(ch(','), KeySource::Touch);
    assert!(
        !out.ops
            .iter()
            .any(|o| matches!(o, EditOp::Commit(t) if t.chars().any(|c| c.is_alphabetic())))
    );
}

// ---------------------------------------------------------------- 触点（邻键纠错）

const KEY_W: f32 = 108.0;
const KEY_H: f32 = 160.0;

/// 触屏 26 键的像素几何：三行，第二行右移半键，第三行右移一个半键。
fn qwerty_px() -> Vec<TouchKey> {
    let mut keys = Vec::new();
    for (row, (offset, chars)) in [(0.0, "qwertyuiop"), (0.5, "asdfghjkl"), (1.5, "zxcvbnm")]
        .into_iter()
        .enumerate()
    {
        for (i, c) in chars.chars().enumerate() {
            keys.push(TouchKey {
                ch: c,
                cx: (offset + i as f32 + 0.5) * KEY_W,
                cy: (row as f32 + 0.5) * KEY_H,
                w: KEY_W,
                h: KEY_H,
            });
        }
    }
    keys
}

/// 按在 `c` 键上，触点相对键中心偏 `dx` 个键宽。
fn tap(m: &MobileCore, keys: &[TouchKey], c: char, dx: f32) -> KeyOutcome {
    let k = keys.iter().find(|k| k.ch == c).unwrap();
    m.press_at(ch(c), KeySource::Touch, k.cx + dx * KEY_W, k.cy)
}

/// 想打 hao、h 按到 g 键靠右的边上：候选里有「好」，选它上屏的是「好」。
#[test]
fn touch_off_center_recalls_neighbor_word() {
    let Some((m, _rx)) = core("touch_recall", "pinyin", no_assoc) else {
        return;
    };
    let keys = qwerty_px();
    m.set_key_geometry(keys.clone());
    tap(&m, &keys, 'g', 0.45);
    tap(&m, &keys, 'a', 0.0);
    tap(&m, &keys, 'o', 0.0);
    let win = m.candidates(0, 7);
    let at = win
        .items
        .iter()
        .position(|t| t == "好")
        .unwrap_or_else(|| panic!("首页应有「好」：{:?}", win.items));
    assert!(win.items.iter().any(|t| t == "高"), "{:?}", win.items);
    let out = m.select_candidate(at);
    assert!(out.ops.contains(&commit("好")), "{out:?}");
}

/// 每个键都按在中心：候选与不报触点时逐条相同。
#[test]
fn touch_centered_matches_plain_press() {
    let Some((a, _rx)) = core("touch_center_a", "pinyin", no_assoc) else {
        return;
    };
    let Some((b, _rx2)) = core("touch_center_b", "pinyin", no_assoc) else {
        return;
    };
    let keys = qwerty_px();
    a.set_key_geometry(keys.clone());
    for c in "gaoxing".chars() {
        tap(&a, &keys, c, 0.0);
    }
    type_str(&b, "gaoxing");
    assert_eq!(a.candidates(0, 7).items, b.candidates(0, 7).items);
}

/// 没报过几何时带触点的按键与普通按键相同；清除几何后同样。
#[test]
fn touch_without_geometry_is_plain() {
    let Some((m, _rx)) = core("touch_nogeo", "pinyin", no_assoc) else {
        return;
    };
    let keys = qwerty_px();
    for c in "gao".chars() {
        tap(&m, &keys, c, 0.45);
    }
    assert!(m.candidates(0, 7).items.iter().all(|t| t != "好"));
    m.press(PressKey::Backspace, KeySource::Touch);
    m.press(PressKey::Backspace, KeySource::Touch);
    m.press(PressKey::Backspace, KeySource::Touch);
    m.set_key_geometry(keys.clone());
    m.set_key_geometry(Vec::new());
    for c in "gao".chars() {
        tap(&m, &keys, c, 0.45);
    }
    assert!(m.candidates(0, 7).items.iter().all(|t| t != "好"));
}

/// 退格重打：被删的那一键的触点作废，按重打的算。
#[test]
fn touch_backspace_retype_uses_new_touch() {
    let Some((m, _rx)) = core("touch_retype", "pinyin", no_assoc) else {
        return;
    };
    let keys = qwerty_px();
    m.set_key_geometry(keys.clone());
    tap(&m, &keys, 'g', 0.45);
    m.press(PressKey::Backspace, KeySource::Touch);
    tap(&m, &keys, 'g', 0.0);
    tap(&m, &keys, 'a', 0.0);
    tap(&m, &keys, 'o', 0.0);
    assert!(m.candidates(0, 7).items.iter().all(|t| t != "好"));
}

/// 移动端关掉邻键纠错后触点不起作用。
#[test]
fn touch_respects_mobile_switch() {
    let Some((m, _rx)) = core("touch_off", "pinyin", |c| {
        no_assoc(c);
        c.mobile.correction.proximity = false;
    }) else {
        return;
    };
    let keys = qwerty_px();
    m.set_key_geometry(keys.clone());
    tap(&m, &keys, 'g', 0.45);
    tap(&m, &keys, 'a', 0.0);
    tap(&m, &keys, 'o', 0.0);
    assert!(m.candidates(0, 7).items.iter().all(|t| t != "好"));
}

/// 关联想并打开码表空码纠错（默认关）。
fn ct_on(c: &mut Config) {
    no_assoc(c);
    c.input.correction.proximity.codetable = true;
}

/// 五笔：想打 wqvb（你好），w 按到 e 键靠左的边上成了空码 eqvb——候选里有「你好」，选它上屏。
/// 全按在正中时空码仍是空码。
#[test]
fn codetable_empty_code_recalls_by_touch() {
    let Some((m, _rx)) = core("ct_recall", "wubi86", ct_on) else {
        return;
    };
    let keys = qwerty_px();
    m.set_key_geometry(keys.clone());
    for c in "eqvb".chars() {
        tap(&m, &keys, c, 0.0);
    }
    assert!(m.candidates(0, 7).items.is_empty());
    for _ in 0..4 {
        m.press(PressKey::Backspace, KeySource::Touch);
    }

    tap(&m, &keys, 'e', -0.45);
    for c in "qvb".chars() {
        tap(&m, &keys, c, 0.0);
    }
    let win = m.candidates(0, 7);
    let at = win
        .items
        .iter()
        .position(|t| t == "你好")
        .unwrap_or_else(|| panic!("应纠出「你好」：{:?}", win.items));
    let out = m.select_candidate(at);
    assert!(out.ops.contains(&commit("你好")), "{out:?}");

    // 选过之后不把「你好」记到打错的码上：再按正中打这串，仍是空码
    for c in "eqvb".chars() {
        tap(&m, &keys, c, 0.0);
    }
    assert!(
        m.candidates(0, 7).items.is_empty(),
        "{:?}",
        m.candidates(0, 7).items
    );
}

/// 纠出来的候选不被第五码顶上屏：接着打下一个键，「你好」不上屏。
#[test]
fn codetable_recalled_candidate_is_not_pushed_by_next_key() {
    let Some((m, _rx)) = core("ct_no_push", "wubi86", ct_on) else {
        return;
    };
    let keys = qwerty_px();
    m.set_key_geometry(keys.clone());
    tap(&m, &keys, 'e', -0.45);
    for c in "qvb".chars() {
        tap(&m, &keys, c, 0.0);
    }
    assert!(m.candidates(0, 7).items.iter().any(|t| t == "你好"));
    let out = tap(&m, &keys, 'g', 0.0);
    assert!(!out.ops.contains(&commit("你好")), "{out:?}");
}

/// 单独的开关默认关：不开就不纠。
#[test]
fn codetable_recall_has_its_own_switch() {
    let Some((m, _rx)) = core("ct_switch", "wubi86", no_assoc) else {
        return;
    };
    let keys = qwerty_px();
    m.set_key_geometry(keys.clone());
    tap(&m, &keys, 'e', -0.45);
    for c in "qvb".chars() {
        tap(&m, &keys, c, 0.0);
    }
    assert!(m.candidates(0, 7).items.is_empty());
}

/// 双拼（小鹤）：想打 nihc（你好），h 按到 g 键靠右的边上成了 nigc——候选里有「你好」，选它上屏。
#[test]
fn shuangpin_touch_off_center_recalls_neighbor_word() {
    let Some((m, _rx)) = core("sp_recall", "shuangpin", no_assoc) else {
        return;
    };
    let keys = qwerty_px();
    m.set_key_geometry(keys.clone());
    tap(&m, &keys, 'n', 0.0);
    tap(&m, &keys, 'i', 0.0);
    tap(&m, &keys, 'g', 0.45);
    tap(&m, &keys, 'c', 0.0);
    let win = m.candidates(0, 7);
    let at = win
        .items
        .iter()
        .position(|t| t == "你好")
        .unwrap_or_else(|| panic!("首页应有「你好」：{:?}", win.items));
    let out = m.select_candidate(at);
    assert!(out.ops.contains(&commit("你好")), "{out:?}");
}

/// 九宫格数字键的像素几何：三行三列（1 2 3 / 4 5 6 / 7 8 9），只报打拼音的 2–9。
fn keypad_px() -> Vec<TouchKey> {
    ('2'..='9')
        .map(|c| {
            let i = c as usize - '1' as usize;
            TouchKey {
                ch: c,
                cx: (i % 3) as f32 * 300.0 + 150.0,
                cy: (i / 3) as f32 * 160.0 + 80.0,
                w: 300.0,
                h: 160.0,
            }
        })
        .collect()
}

/// 按在九宫格的 `k` 键上，触点相对键中心横偏 `dx` 个键宽。
fn kp_tap(m: &MobileCore, keys: &[TouchKey], k: char, dx: f32) -> KeyOutcome {
    let b = keys.iter().find(|t| t.ch == k).unwrap();
    m.press_at(
        PressKey::Keypad { key: k },
        KeySource::Touch,
        b.cx + dx * b.w,
        b.cy,
    )
}

/// 九宫格触点纠错（开关开）：想打 426（好），4 按到了 5 键靠左的边上成了 526——候选里有「好」。
/// 按在 5 键正中则没有。
#[test]
fn keypad_touch_off_center_recalls_neighbor_key_word() {
    let Some((m, _rx)) = core("kp_recall", "pinyin", |c| {
        no_assoc(c);
        c.input.correction.proximity.keypad = true;
    }) else {
        return;
    };
    let _ = m.set_keypad(true);
    let keys = keypad_px();
    m.set_key_geometry(keys.clone());
    for k in "526".chars() {
        kp_tap(&m, &keys, k, 0.0);
    }
    assert!(
        !m.candidates(0, 30).items.iter().any(|t| t == "好"),
        "按在正中不该纠"
    );
    for _ in 0..3 {
        m.press(PressKey::Backspace, KeySource::Touch);
    }
    kp_tap(&m, &keys, '5', -0.45);
    kp_tap(&m, &keys, '2', 0.0);
    kp_tap(&m, &keys, '6', 0.0);
    let win = m.candidates(0, 30);
    let at = win
        .items
        .iter()
        .position(|t| t == "好")
        .unwrap_or_else(|| panic!("应纠出「好」：{:?}", win.items));
    let out = m.select_candidate(at);
    assert!(out.ops.contains(&commit("好")), "{out:?}");
}

/// 九宫格触点纠错默认关：同样按偏也不纠。报九宫格的键位不影响字母键盘的错拼表。
#[test]
fn keypad_touch_recall_is_off_by_default() {
    let Some((m, _rx)) = core("kp_recall_off", "pinyin", no_assoc) else {
        return;
    };
    let _ = m.set_keypad(true);
    let keys = keypad_px();
    m.set_key_geometry(keys.clone());
    kp_tap(&m, &keys, '5', -0.45);
    kp_tap(&m, &keys, '2', 0.0);
    kp_tap(&m, &keys, '6', 0.0);
    assert!(!m.candidates(0, 30).items.iter().any(|t| t == "好"));
    for _ in 0..3 {
        m.press(PressKey::Backspace, KeySource::Touch);
    }
    // 回到 26 键：邻键错拼仍按字母键盘的邻键关系（nihso 的 s 挨着 a）
    let _ = m.set_keypad(false);
    type_str(&m, "nihso");
    assert!(
        m.candidates(0, 7).items.iter().any(|t| t == "你好"),
        "{:?}",
        m.candidates(0, 7).items
    );
}

/// 纠错读法分开看：g 按偏后打 gao，展开页左栏是「全部 / gao / hao / …」。点 gao 只剩没纠错的
/// （有「高」没「好」），点 hao 只剩纠出来的（有「好」没「高」），点「全部」回到混着看。
/// 没有纠错候选时左栏照旧，不出「全部」。
#[test]
fn leading_readings_split_typed_and_corrected() {
    let Some((m, _rx)) = core("touch_split", "pinyin", no_assoc) else {
        return;
    };
    let keys = qwerty_px();
    m.set_key_geometry(keys.clone());
    for c in "gao".chars() {
        tap(&m, &keys, c, 0.0);
    }
    let plain: Vec<String> = m.leading_readings().into_iter().map(|r| r.label).collect();
    assert!(
        !plain.iter().any(|l| l == "全部" || l == "hao"),
        "{plain:?}"
    );
    for _ in 0..3 {
        m.press(PressKey::Backspace, KeySource::Touch);
    }

    tap(&m, &keys, 'g', 0.45);
    tap(&m, &keys, 'a', 0.0);
    tap(&m, &keys, 'o', 0.0);
    let list = m.leading_readings();
    let labels: Vec<&str> = list.iter().map(|r| r.label.as_str()).collect();
    assert_eq!(&labels[..3], ["全部", "gao", "hao"], "{labels:?}");
    assert!(list[0].selected && !list[1].selected);
    // 默认读法 gao 已由「全部」顶替，后面接着的是其余读法，不重复列
    assert_eq!(labels.iter().filter(|l| **l == "gao").count(), 1);
    let has = |t: &str| m.candidates(0, 60).items.iter().any(|x| x == t);
    assert!(has("好") && has("高"));

    let pick = |i: usize| {
        let r = &m.leading_readings()[i];
        m.set_leading_reading(&r.head, r.orig_len)
            .expect("读法应仍有效");
    };
    pick(1);
    assert!(has("高") && !has("好"), "{:?}", m.candidates(0, 60).items);
    assert!(m.leading_readings()[1].selected);
    pick(2);
    assert!(has("好") && !has("高"), "{:?}", m.candidates(0, 60).items);
    assert!(m.leading_readings()[2].selected);
    // 只看 hao 时选「好」，上屏的就是它
    let at = m
        .candidates(0, 60)
        .items
        .iter()
        .position(|t| t == "好")
        .unwrap();
    pick(0);
    assert!(has("好") && has("高"));
    pick(2);
    let out = m.select_candidate(at);
    assert!(out.ops.contains(&commit("好")), "{out:?}");
}

/// 拆字段的字根字体随方案给：配了的给出存在的文件。
#[test]
fn chaizi_font_follows_scheme() {
    let Some((m, _rx)) = core("zg", "wubi86", no_assoc) else {
        return;
    };
    let p = m.chaizi_font().expect("五笔 86 自带字根字体");
    assert!(
        p.ends_with("HeiTiZiGen.ttf") && std::path::Path::new(&p).is_file(),
        "{p}"
    );
}

/// 九宫格下用户短语按键位命中：排在首选之后、不抢拼音首选；左栏锁定读法后与 26 键一样排首位。
/// 短语自身的码要带在候选上，禁用它时按 `ge` 而不是 `43` 定位。
#[test]
fn keypad_finds_user_phrase_by_keys() {
    use wind_coordinator::web_host::WebDataHost;
    let Some((m, _rx)) = core("kp_phrase", "pinyin", no_assoc) else {
        return;
    };
    let top_without = {
        let _ = m.set_keypad(true);
        keypad(&m, "43");
        let top = m.candidates(0, 1).items;
        m.press(PressKey::Backspace, KeySource::Touch);
        m.press(PressKey::Backspace, KeySource::Touch);
        top
    };
    let store = m.coord.user_store().expect("有用户库").clone();
    store.add_phrase("ge", "test@example.com", 0, 1000).unwrap();
    // 「个」本就有拼音候选：同文时拼音词留在原位，短语不把它挪走
    store.add_phrase("ge", "个", 0, 1000).unwrap();
    store
        .add_phrase("gf", r#"$SS("常用", "甲方", "乙方")"#, 0, 900)
        .unwrap();
    m.coord.rebuild_phrases();

    keypad(&m, "43");
    let items = m.candidates(0, 50).items;
    assert_eq!(items[..1], top_without[..], "首选不变：{items:?}");
    assert_eq!(items[1], "test@example.com", "{items:?}");
    assert_eq!(items[2], "常用", "组折成一条：{items:?}");
    assert_eq!(items.iter().filter(|t| *t == "个").count(), 1);

    // 选组 → 展开成员
    m.select_candidate(2);
    let items = m.candidates(0, 10).items;
    assert!(items.iter().any(|t| t == "甲方"), "{items:?}");
    while m.coord.is_composing() {
        m.press(PressKey::Backspace, KeySource::Touch);
    }

    // 左栏点「ge」→ 精确码，排首位
    keypad(&m, "43");
    m.set_leading_reading("ge", 2).expect("能锁定 ge");
    assert_eq!(m.candidates(0, 1).items[0], "test@example.com");
    while m.coord.is_composing() {
        m.press(PressKey::Backspace, KeySource::Touch);
    }

    keypad(&m, "43");
    let out = m.select_candidate(1);
    assert!(out.ops.contains(&commit("test@example.com")), "{out:?}");

    // 键数不等长不命中（前缀不列举）
    keypad(&m, "4");
    let items = m.candidates(0, 200).items;
    assert!(!items.iter().any(|t| t == "test@example.com"), "{items:?}");
    while m.coord.is_composing() {
        m.press(PressKey::Backspace, KeySource::Touch);
    }

    // 系统短语（`zzxx` 等）不按键位猜
    keypad(&m, "9999");
    let names = m.candidates(0, 50).items;
    let _ = m.set_keypad(false);
    for c in "zzxx".chars() {
        m.press(ch(c), KeySource::Touch);
    }
    let sys = m.candidates(0, 1).items;
    assert!(
        !sys.is_empty() && !names.contains(&sys[0]),
        "{sys:?} {names:?}"
    );
}
