//! 小键盘直入临时英文（`input.numpad_temp_english`）的端到端行为：触发、模式内追加与 preedit、
//! 各退出路径、以及开关开着时不得偏移的周边键。自带临时码表方案与词库，不依赖 `build_dev/data`；
//! f–h、i2、k3、q 的「原行为」不写死字符串，与同配置、开关关的基线喂相同按键序列、逐字比对动作；a、i、q
//! 另对基线动作做语义断言。

use std::path::PathBuf;
use std::sync::Arc;
use wind_bridge::handler::{KeyAction, KeyEventData, MessageHandler};
use wind_config::Config;
use wind_coordinator::Coordinator;
use wind_ipc::protocol::{
    EVENT_KEY_DOWN, EVENT_KEY_UP, MOD_ALT, MOD_CTRL, MOD_LSHIFT, MOD_SHIFT, MOD_WIN, TOGGLE_NUMLOCK,
};
use wind_keys::keymap::{
    VK_1, VK_ADD, VK_BACK, VK_DECIMAL, VK_DELETE, VK_ESCAPE, VK_LEFT, VK_LSHIFT, VK_MINUS,
    VK_NUMPAD0, VK_PERIOD, VK_RETURN, VK_RIGHT, VK_RSHIFT, VK_SPACE, VK_UP,
};

const NUMPAD_TEMP_ENGLISH: &str = "numpad_temp_english";

struct TempRoot(PathBuf);

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Ctx {
    coord: Arc<Coordinator>,
    /// 声明在 coord 之后：字段按声明顺序析构，目录在协调器释放之后才删。
    _root: TempRoot,
}

/// 造一份最小码表方案（词库 `你好`/`ni`、`世界`/`sj`，另加 `extra_dict` 的追加词条）与词库到临时
/// 目录，返回显式数据目录与覆盖目录——全程走 `new_headless_with_override`，不碰任何进程级 setter。
fn make_schema(tag: &str, extra_dict: &str) -> (PathBuf, PathBuf, TempRoot) {
    let root = std::env::temp_dir().join(format!("wind_npte_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let schemas = root.join("data/schemas");
    std::fs::create_dir_all(schemas.join("npte")).unwrap();
    std::fs::write(
        schemas.join("npte.schema.toml"),
        "[schema]\nid = \"npte\"\nname = \"小键盘临英测试\"\n\
         [engine]\ntype = \"codetable\"\n\
         [engine.codetable]\nmax_code_length = 4\n\
         [[dictionaries]]\nid = \"main\"\npath = \"npte/npte.dict.yaml\"\ndefault = true\n",
    )
    .unwrap();
    std::fs::write(
        schemas.join("npte/npte.dict.yaml"),
        format!("---\nname: npte\nversion: \"1\"\n...\n你好\tni\n世界\tsj\n{extra_dict}"),
    )
    .unwrap();
    let ov = root.join("overrides");
    std::fs::create_dir_all(&ov).unwrap();
    (root.join("data"), ov, TempRoot(root))
}

/// 同 [`ctx_with`]，但词库可追加词条（每行「词\t码」）。
fn ctx_with_dict(
    tag: &str,
    behavior: &str,
    switch: bool,
    extra_dict: &str,
    tweak: impl FnOnce(&mut Config),
) -> Ctx {
    let (data, ov, guard) = make_schema(tag, extra_dict);
    let mut cfg = Config::default();
    cfg.schema.available = vec!["npte".into()];
    cfg.schema.active = "npte".into();
    cfg.input.default.chinese_mode = true;
    cfg.input.default.remember_last_state = false;
    cfg.input.numpad_behavior = behavior.into();
    cfg.input.numpad_temp_english = switch;
    tweak(&mut cfg);
    Ctx {
        coord: Coordinator::new_headless_with_override(cfg, Some(&data), Some(ov)),
        _root: guard,
    }
}

fn ctx_with(tag: &str, behavior: &str, switch: bool, tweak: impl FnOnce(&mut Config)) -> Ctx {
    ctx_with_dict(tag, behavior, switch, "", tweak)
}

fn ctx(tag: &str, behavior: &str, switch: bool) -> Ctx {
    ctx_with(tag, behavior, switch, |_| {})
}

fn key_ev(vk: u32, modifiers: u32, toggles: u8, event_type: u8) -> KeyEventData {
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

/// 常规按键：无修饰键、NumLock 开、key down。
fn key(vk: u32, modifiers: u32) -> KeyEventData {
    key_ev(vk, modifiers, TOGGLE_NUMLOCK, EVENT_KEY_DOWN)
}

/// 指定 toggles 的变体：NumLock 关时小键盘键是导航键，不得触发。
fn key_toggles(vk: u32, modifiers: u32, toggles: u8) -> KeyEventData {
    key_ev(vk, modifiers, toggles, EVENT_KEY_DOWN)
}

fn key_up(vk: u32) -> KeyEventData {
    key_ev(vk, 0, TOGGLE_NUMLOCK, EVENT_KEY_UP)
}

/// 字母的 VK 恰为大写 ASCII。
fn letter(c: char) -> u32 {
    u32::from(c.to_ascii_uppercase())
}

/// 小键盘数字键：`keymap` 只定义 `VK_NUMPAD0`/`VK_NUMPAD9` 两个端点，中间值按连号推。
fn numpad_digit(n: u32) -> u32 {
    VK_NUMPAD0 + n
}

fn press_typed(coord: &Coordinator, ev: KeyEventData) -> KeyAction {
    coord.handle_key_event(&ev)
}

fn press(coord: &Coordinator, ev: KeyEventData) -> String {
    format!("{:?}", press_typed(coord, ev))
}

/// 「本键上屏的文本」：插入文本与顶码延迟组合两个出口都认。
fn committed(act: &KeyAction) -> Option<&str> {
    match act {
        KeyAction::InsertText { text, .. } => Some(text),
        KeyAction::CommitThenDeferComposition { commit_text, .. } => Some(commit_text),
        _ => None,
    }
}

/// 整串上屏后的空闲态：动作是带上屏文本的 InsertText、模式与组合区都清空、仍中文。
fn assert_committed_idle(c: &Ctx, act: &KeyAction, text: &str, behavior: &str) {
    assert_eq!(
        format!("{act:?}"),
        format!(
            "{:?}",
            KeyAction::InsertText {
                text: text.into(),
                new_composition: None,
                mode_changed: false,
                chinese_mode: true,
                has_new_composition: false
            }
        ),
        "应整串上屏 {text:?}（{behavior}）"
    );
    assert_eq!(
        c.coord.debug_active_mode(),
        None,
        "上屏后应回中文空闲（{behavior}）"
    );
    assert_eq!(
        c.coord.debug_preedit(),
        "",
        "上屏后组合区应清空（{behavior}）"
    );
    assert_eq!(
        c.coord.debug_input_buffer(),
        "",
        "上屏后原编码应清空（{behavior}）"
    );
    assert_eq!(
        c.coord.debug_candidate_count(),
        0,
        "上屏后候选应为 0（{behavior}）"
    );
    assert!(c.coord.is_chinese_mode(), "上屏后仍应是中文（{behavior}）");
}

/// 打 `ni` 两键（无修饰键），夹具里 `你好` 的编码，候选就绪。
fn type_ni(coord: &Coordinator) {
    press(coord, key(letter('N'), 0));
    press(coord, key(letter('I'), 0));
}

/// 「原行为」对照：开关开的一方与同配置、开关关的基线喂同一序列，动作 Debug 文本逐字相等，
/// 且开的一方不得进入新模式。
fn assert_matches_baseline(on: &Ctx, base: &Ctx, seq: &[KeyEventData], behavior: &str, what: &str) {
    for (i, ev) in seq.iter().enumerate() {
        let act_on = press(&on.coord, ev.clone());
        let act_base = press(&base.coord, ev.clone());
        assert_eq!(
            act_on, act_base,
            "{what}（{behavior}）第 {i} 键 vk=0x{:02X}：开关开不得偏离原行为（开={act_on} 基线={act_base}）",
            ev.key_code
        );
    }
    assert_ne!(
        on.coord.debug_active_mode(),
        Some(NUMPAD_TEMP_ENGLISH),
        "{what}（{behavior}）不得进入小键盘临英模式"
    );
}

/// 钉住夹具本身可用：`ni` 出「你好」、编码留在缓冲。
#[test]
fn fixture_yields_candidate() {
    for behavior in ["direct", "follow_main"] {
        let c = ctx(&format!("fixture_{behavior}"), behavior, false);
        type_ni(&c.coord);
        let texts = c.coord.debug_all_candidate_texts();
        assert_eq!(
            texts.first().map(String::as_str),
            Some("你好"),
            "夹具 `ni` 应出「你好」，实际 {texts:?}（{behavior}）"
        );
        assert_eq!(
            c.coord.debug_input_buffer(),
            "ni",
            "编码应留在缓冲（{behavior}）"
        );
    }
}

/// 开关关：小键盘数字在组词中照旧走「顶屏出字」（direct）/「选词」（follow_main），也不进新模式。
/// 后面各用例的「原行为」基线都依赖这两条语义成立。
#[test]
fn a_switch_off_keeps_numpad_behavior() {
    for behavior in ["direct", "follow_main"] {
        let c = ctx(&format!("a_{behavior}"), behavior, false);
        type_ni(&c.coord);
        let act = press_typed(&c.coord, key(numpad_digit(1), 0));
        assert_ne!(
            c.coord.debug_active_mode(),
            Some(NUMPAD_TEMP_ENGLISH),
            "开关关不得进入小键盘临英模式（{behavior}）"
        );
        let text = committed(&act)
            .unwrap_or_else(|| panic!("小键盘 1 应上屏，实际 {act:?}（{behavior}）"));
        if behavior == "direct" {
            assert_eq!(
                text, "你好1",
                "direct 应顶屏出字「你好」再出 1，实际 {text:?}（{behavior}）"
            );
        } else {
            assert_eq!(
                text, "你好",
                "follow_main 应选词上屏「你好」，实际 {text:?}（{behavior}）"
            );
        }
    }
}

/// 触发：组词中按小键盘 1，编码保留、候选清空、进入新模式，组合区显示「原编码 + 触发字符」。
#[test]
fn b_enter_keeps_code_and_clears_candidates() {
    for behavior in ["direct", "follow_main"] {
        let c = ctx(&format!("b_{behavior}"), behavior, true);
        type_ni(&c.coord);
        assert!(
            c.coord.debug_candidate_count() > 0,
            "触发前应有候选（{behavior}）"
        );
        let act = press(&c.coord, key(numpad_digit(1), 0));
        assert_eq!(
            act,
            format!(
                "{:?}",
                KeyAction::UpdateComposition {
                    text: "ni1".into(),
                    caret_pos: 3
                }
            ),
            "触发应保留编码并追加触发字符（{behavior}）"
        );
        assert_eq!(
            c.coord.debug_active_mode(),
            Some(NUMPAD_TEMP_ENGLISH),
            "应进入小键盘临英模式（{behavior}）"
        );
        assert_eq!(
            c.coord.debug_candidate_count(),
            0,
            "进入时候选应清空（{behavior}）"
        );
        assert_eq!(
            c.coord.debug_preedit(),
            "ni1",
            "组合区 = 原编码 + 追加缓冲（{behavior}）"
        );
        assert_eq!(
            c.coord.debug_input_buffer(),
            "ni",
            "原编码应留在输入缓冲（{behavior}）"
        );
    }
}

/// 模式内追加：小键盘运算符与数字、字母（Shift 取大写）、主键盘数字、标点逐个入串，
/// 光标恒在串尾、恒无候选。
#[test]
fn c_appends_chars_with_caret_at_end() {
    for behavior in ["direct", "follow_main"] {
        let c = ctx(&format!("c_{behavior}"), behavior, true);
        type_ni(&c.coord);
        press(&c.coord, key(numpad_digit(1), 0));
        let steps = [
            (key(VK_ADD, 0), "ni1+"),
            (key(letter('G'), 0), "ni1+g"),
            (key(letter('G'), MOD_SHIFT), "ni1+gG"),
            (key(VK_1, 0), "ni1+gG1"),
            (key(VK_MINUS, 0), "ni1+gG1-"),
            (key(numpad_digit(2), 0), "ni1+gG1-2"),
        ];
        for (ev, expect) in steps {
            let act = press(&c.coord, ev);
            assert_eq!(
                act,
                format!(
                    "{:?}",
                    KeyAction::UpdateComposition {
                        text: expect.into(),
                        caret_pos: expect.len() as u32
                    }
                ),
                "追加后组合区应为 {expect:?}（{behavior}）"
            );
            assert_eq!(
                c.coord.debug_preedit(),
                expect,
                "preedit 应为 {expect:?}（{behavior}）"
            );
            assert_eq!(
                c.coord.debug_ui_caret_bytes(),
                expect.len(),
                "自绘光标应在串尾（{behavior}）"
            );
            assert_eq!(
                c.coord.debug_candidate_count(),
                0,
                "模式内恒无候选（{behavior}）"
            );
            assert_eq!(
                c.coord.debug_active_mode(),
                Some(NUMPAD_TEMP_ENGLISH),
                "模式应保持（{behavior}）"
            );
        }
    }
}

/// 退格只删追加缓冲：删到最后一个字符为止；删到空则退出模式、回到原编码的中文组词态——候选恢复、
/// 组合区回到原编码，与 Esc 的清空不同。
#[test]
fn d_backspace_to_empty_restores_composition() {
    for behavior in ["direct", "follow_main"] {
        let c = ctx(&format!("d_{behavior}"), behavior, true);
        type_ni(&c.coord);
        press(&c.coord, key(numpad_digit(1), 0));
        press(&c.coord, key(VK_ADD, 0));
        press(&c.coord, key(letter('G'), 0));
        press(&c.coord, key(letter('G'), MOD_SHIFT));
        let first = press(&c.coord, key(VK_BACK, 0));
        assert_eq!(
            first,
            format!(
                "{:?}",
                KeyAction::UpdateComposition {
                    text: "ni1+g".into(),
                    caret_pos: 5
                }
            ),
            "第一下退格只删追加缓冲末字符（{behavior}）"
        );
        let second = press(&c.coord, key(VK_BACK, 0));
        assert_eq!(
            second,
            format!(
                "{:?}",
                KeyAction::UpdateComposition {
                    text: "ni1+".into(),
                    caret_pos: 4
                }
            ),
            "第二下退格后剩触发字符与运算符（{behavior}）"
        );
        let third = press(&c.coord, key(VK_BACK, 0));
        assert_eq!(
            third,
            format!(
                "{:?}",
                KeyAction::UpdateComposition {
                    text: "ni1".into(),
                    caret_pos: 3
                }
            ),
            "第三下退格后只剩触发字符（{behavior}）"
        );
        let fourth = press(&c.coord, key(VK_BACK, 0));
        assert_eq!(
            fourth,
            format!(
                "{:?}",
                KeyAction::UpdateComposition {
                    text: "ni".into(),
                    caret_pos: 2
                }
            ),
            "追加缓冲删空的那一下退格应退出模式、回到原编码组词态，不得多按一下才退（{behavior}）"
        );
        assert_eq!(
            c.coord.debug_active_mode(),
            None,
            "应回到无模式、继续中文组词（{behavior}）"
        );
        assert_eq!(
            c.coord.debug_preedit(),
            "ni",
            "组合区应回到原编码（{behavior}）"
        );
        assert_eq!(
            c.coord.debug_input_buffer(),
            "ni",
            "原编码应保留（{behavior}）"
        );
        assert!(
            c.coord.debug_candidate_count() > 0,
            "候选应恢复（{behavior}）"
        );
        assert!(c.coord.is_chinese_mode(), "退格后仍是中文（{behavior}）");
    }
}

/// 逐步退格：`ni12` 删到 `ni1`，再删一下退出模式回到 `ni`，恢复的候选与进入前一致。
#[test]
fn d2_backspace_twice_restores_step_by_step() {
    for behavior in ["direct", "follow_main"] {
        let c = ctx(&format!("d2_{behavior}"), behavior, true);
        type_ni(&c.coord);
        let before = c.coord.debug_all_candidate_texts();
        assert_eq!(
            before.first().map(String::as_str),
            Some("你好"),
            "前提：进入前首选应为「你好」，实际 {before:?}（{behavior}）"
        );
        press(&c.coord, key(numpad_digit(1), 0));
        press(&c.coord, key(numpad_digit(2), 0));
        assert_eq!(
            c.coord.debug_preedit(),
            "ni12",
            "前提：追加缓冲应为 12（{behavior}）"
        );
        let first = press(&c.coord, key(VK_BACK, 0));
        assert_eq!(
            first,
            format!(
                "{:?}",
                KeyAction::UpdateComposition {
                    text: "ni1".into(),
                    caret_pos: 3
                }
            ),
            "第一下退格只删追加缓冲末字符（{behavior}）"
        );
        assert_eq!(
            c.coord.debug_active_mode(),
            Some(NUMPAD_TEMP_ENGLISH),
            "追加缓冲未空时模式应保持（{behavior}）"
        );
        let second = press(&c.coord, key(VK_BACK, 0));
        assert_eq!(
            second,
            format!(
                "{:?}",
                KeyAction::UpdateComposition {
                    text: "ni".into(),
                    caret_pos: 2
                }
            ),
            "第二下退格删空追加缓冲，应退出模式回到原编码（{behavior}）"
        );
        assert_eq!(
            c.coord.debug_active_mode(),
            None,
            "应回到无模式（{behavior}）"
        );
        assert_eq!(
            c.coord.debug_input_buffer(),
            "ni",
            "原编码应保留（{behavior}）"
        );
        assert_eq!(
            c.coord.debug_all_candidate_texts(),
            before,
            "恢复的候选应与进入前一致（{behavior}）"
        );
    }
}

/// 退回组词态后主键盘数字照常选词：退出路径不得留下半截状态，让下一键落空或走错分派。
#[test]
fn d3_after_restore_main_digit_selects_normally() {
    for behavior in ["direct", "follow_main"] {
        let c = ctx(&format!("d3_{behavior}"), behavior, true);
        type_ni(&c.coord);
        press(&c.coord, key(numpad_digit(1), 0));
        let back = press(&c.coord, key(VK_BACK, 0));
        assert_eq!(
            back,
            format!(
                "{:?}",
                KeyAction::UpdateComposition {
                    text: "ni".into(),
                    caret_pos: 2
                }
            ),
            "前提：退格删空应回到原编码组词态（{behavior}）"
        );
        let act = press_typed(&c.coord, key(VK_1, 0));
        assert_eq!(
            committed(&act),
            Some("你好"),
            "退回组词态后主键盘 1 应照常选词上屏「你好」，实际 {act:?}（{behavior}）"
        );
        assert_eq!(
            c.coord.debug_active_mode(),
            None,
            "选词后应无模式（{behavior}）"
        );
        assert_eq!(
            c.coord.debug_input_buffer(),
            "",
            "选词后编码应清空（{behavior}）"
        );
        assert_eq!(
            c.coord.debug_candidate_count(),
            0,
            "选词后候选应为 0（{behavior}）"
        );
    }
}

/// Esc：放弃整个组合回中文空闲，原编码不恢复。
#[test]
fn e_esc_clears_and_returns_to_idle() {
    for behavior in ["direct", "follow_main"] {
        let c = ctx(&format!("e_{behavior}"), behavior, true);
        type_ni(&c.coord);
        press(&c.coord, key(numpad_digit(1), 0));
        let act = press(&c.coord, key(VK_ESCAPE, 0));
        assert_eq!(
            act,
            format!("{:?}", KeyAction::ClearComposition),
            "Esc 应清组合（{behavior}）"
        );
        assert_eq!(
            c.coord.debug_active_mode(),
            None,
            "应回到无模式（{behavior}）"
        );
        assert_eq!(c.coord.debug_preedit(), "", "组合区应清空（{behavior}）");
        assert_eq!(
            c.coord.debug_input_buffer(),
            "",
            "原组合不恢复（{behavior}）"
        );
    }
}

/// NumLock 关：小键盘键是导航键，开关开着也不触发，与开关关的基线逐字一致。
#[test]
fn f_numlock_off_does_not_trigger() {
    for behavior in ["direct", "follow_main"] {
        for (vk, tag) in [(numpad_digit(1), "digit1"), (VK_ADD, "add")] {
            let on = ctx(&format!("f_on_{tag}_{behavior}"), behavior, true);
            let base = ctx(&format!("f_base_{tag}_{behavior}"), behavior, false);
            let seq = [
                key(letter('N'), 0),
                key(letter('I'), 0),
                key_toggles(vk, 0, 0),
            ];
            assert_matches_baseline(&on, &base, &seq, behavior, "NumLock 关不触发");
        }
    }
}

/// 空闲态：无组词时小键盘键不得触发，与基线逐字一致。
#[test]
fn g_idle_does_not_trigger() {
    for behavior in ["direct", "follow_main"] {
        let on = ctx(&format!("g_on_{behavior}"), behavior, true);
        let base = ctx(&format!("g_base_{behavior}"), behavior, false);
        let seq = [key(numpad_digit(1), 0)];
        assert_matches_baseline(&on, &base, &seq, behavior, "空闲不触发");
    }
}

/// 带修饰键（Ctrl / Shift / Ctrl+Shift / 左 Shift 的具体位）的小键盘键不得触发，各自与基线逐字一致。
#[test]
fn h_modified_numpad_keys_do_not_trigger() {
    for behavior in ["direct", "follow_main"] {
        for (mods, name) in [
            (MOD_CTRL, "ctrl"),
            (MOD_SHIFT, "shift"),
            (MOD_CTRL | MOD_SHIFT, "ctrl_shift"),
            (MOD_LSHIFT, "lshift"),
        ] {
            let on = ctx(&format!("h_on_{name}_{behavior}"), behavior, true);
            let base = ctx(&format!("h_base_{name}_{behavior}"), behavior, false);
            let seq = [
                key(letter('N'), 0),
                key(letter('I'), 0),
                key(numpad_digit(1), mods),
            ];
            assert_matches_baseline(&on, &base, &seq, behavior, "带修饰键不触发");
        }
    }
}

/// 主键盘数字仍是选词键：开关开着也不得被夺走，与基线逐字一致。
#[test]
fn i_main_row_digit_still_selects() {
    for behavior in ["direct", "follow_main"] {
        let on = ctx(&format!("i_on_{behavior}"), behavior, true);
        let base = ctx(&format!("i_base_{behavior}"), behavior, false);
        let seq = [key(letter('N'), 0), key(letter('I'), 0), key(VK_1, 0)];
        assert_matches_baseline(&on, &base, &seq, behavior, "主键盘数字仍选词");
        // 基线本身得是选词上屏，逐字对照才不是两边一起空转。
        type_ni(&base.coord);
        let act = press_typed(&base.coord, key(VK_1, 0));
        assert_eq!(
            committed(&act),
            Some("你好"),
            "主键盘 1 应选词上屏「你好」，实际 {act:?}（{behavior}）"
        );
    }
}

/// 主键盘 `.` 不是触发键：开关开着也不得被夺走，与基线逐字一致。触发判定只认归一化前的原始键码——
/// follow_main 下小键盘 `.` 虽被归一成同一个键码，主键盘这个键也不得跟着进本模式。
#[test]
fn i2_main_row_period_does_not_trigger() {
    for behavior in ["direct", "follow_main"] {
        let on = ctx(&format!("i2_on_{behavior}"), behavior, true);
        let base = ctx(&format!("i2_base_{behavior}"), behavior, false);
        let seq = [key(letter('N'), 0), key(letter('I'), 0), key(VK_PERIOD, 0)];
        assert_matches_baseline(&on, &base, &seq, behavior, "主键盘 `.` 仍是主键盘键");
    }
}

/// 左 Shift 松开整串上屏：C++ 只在干净单击时转发切换键的 keyup，收到即提交，与空格同一出口。
#[test]
fn j_lshift_keyup_commits_and_stays_chinese() {
    for behavior in ["direct", "follow_main"] {
        let c = ctx(&format!("j_l_{behavior}"), behavior, true);
        type_ni(&c.coord);
        press(&c.coord, key(numpad_digit(1), 0));
        c.coord.debug_capture_stat_events();
        let act = press_typed(&c.coord, key_up(VK_LSHIFT));
        assert_committed_idle(&c, &act, "ni1", behavior);
        assert!(
            c.coord.debug_take_stat_events().is_empty(),
            "本模式上屏不进统计（{behavior}）"
        );
    }
}

/// 右 Shift 松开与左 Shift 同一出口：整串上屏、回中文空闲。
#[test]
fn j_rshift_keyup_commits_and_stays_chinese() {
    for behavior in ["direct", "follow_main"] {
        let c = ctx(&format!("j_r_{behavior}"), behavior, true);
        type_ni(&c.coord);
        press(&c.coord, key(numpad_digit(1), 0));
        let act = press_typed(&c.coord, key_up(VK_RSHIFT));
        assert_committed_idle(&c, &act, "ni1", behavior);
    }
}

/// 模式内小键盘 `.` 追加半角 `.`：与数字、运算符同一政策，组合区与上屏串都带上它；模式、原编码、
/// 零候选不变。两档逐字相同。
#[test]
fn k_numpad_decimal_appends_halfwidth_dot() {
    for behavior in ["direct", "follow_main"] {
        let c = ctx(&format!("k_{behavior}"), behavior, true);
        type_ni(&c.coord);
        press(&c.coord, key(numpad_digit(1), 0));
        let act = press(&c.coord, key(VK_DECIMAL, 0));
        assert_eq!(
            act,
            format!(
                "{:?}",
                KeyAction::UpdateComposition {
                    text: "ni1.".into(),
                    caret_pos: 4
                }
            ),
            "小键盘 `.` 应追加半角句点（{behavior}）"
        );
        assert_eq!(
            c.coord.debug_active_mode(),
            Some(NUMPAD_TEMP_ENGLISH),
            "追加后模式应保持（{behavior}）"
        );
        assert_eq!(
            c.coord.debug_preedit(),
            "ni1.",
            "组合区应为 ni1.（{behavior}）"
        );
        assert_eq!(
            c.coord.debug_input_buffer(),
            "ni",
            "原编码应保留（{behavior}）"
        );
        assert_eq!(
            c.coord.debug_candidate_count(),
            0,
            "候选应为 0（{behavior}）"
        );
        let act = press_typed(&c.coord, key(VK_SPACE, 0));
        assert_committed_idle(&c, &act, "ni1.", behavior);
    }
}

/// 小键盘 `.` 与数字、运算符同等触发：组词中按它进入模式，半角 `.` 作触发字符进追加缓冲，
/// 原编码保留、不上屏。两档逐字相同。
#[test]
fn k2_numpad_decimal_triggers_entry() {
    for behavior in ["direct", "follow_main"] {
        let c = ctx(&format!("k2_{behavior}"), behavior, true);
        type_ni(&c.coord);
        assert!(
            c.coord.debug_candidate_count() > 0,
            "触发前应有候选（{behavior}）"
        );
        let act = press_typed(&c.coord, key(VK_DECIMAL, 0));
        assert_eq!(
            format!("{act:?}"),
            format!(
                "{:?}",
                KeyAction::UpdateComposition {
                    text: "ni.".into(),
                    caret_pos: 3
                }
            ),
            "小键盘 `.` 应触发进入并追加半角句点（{behavior}）"
        );
        assert_eq!(committed(&act), None, "触发键不得上屏（{behavior}）");
        assert_eq!(
            c.coord.debug_active_mode(),
            Some(NUMPAD_TEMP_ENGLISH),
            "应进入小键盘临英模式（{behavior}）"
        );
        assert_eq!(
            c.coord.debug_candidate_count(),
            0,
            "进入时候选应清空（{behavior}）"
        );
        assert_eq!(
            c.coord.debug_preedit(),
            "ni.",
            "组合区应为 ni.（{behavior}）"
        );
        assert_eq!(
            c.coord.debug_input_buffer(),
            "ni",
            "原编码应留在输入缓冲（{behavior}）"
        );
    }
}

/// NumLock 关时小键盘 `.` 是删除键：不触发（与基线逐字一致），模式内也不追加。两种上报形态都测——
/// 键码仍是 VK_DECIMAL 但 NumLock 位未置，以及系统实际报的 VK_DELETE。
#[test]
fn k3_numpad_decimal_numlock_off_does_not_trigger() {
    for behavior in ["direct", "follow_main"] {
        for (ev, tag) in [
            (key_toggles(VK_DECIMAL, 0, 0), "decimal"),
            (key_toggles(VK_DELETE, 0, 0), "delete"),
        ] {
            let on = ctx(&format!("k3_on_{tag}_{behavior}"), behavior, true);
            let base = ctx(&format!("k3_base_{tag}_{behavior}"), behavior, false);
            let seq = [key(letter('N'), 0), key(letter('I'), 0), ev.clone()];
            assert_matches_baseline(&on, &base, &seq, behavior, "NumLock 关的小键盘 `.` 不触发");

            let c = ctx(&format!("k3_in_{tag}_{behavior}"), behavior, true);
            type_ni(&c.coord);
            press(&c.coord, key(numpad_digit(1), 0));
            let act = press(&c.coord, ev);
            assert_eq!(
                act,
                format!("{:?}", KeyAction::Consumed),
                "NumLock 关的小键盘 `.` 在模式内应被吃掉（{tag}，{behavior}）"
            );
            assert_eq!(
                c.coord.debug_active_mode(),
                Some(NUMPAD_TEMP_ENGLISH),
                "模式应保持（{tag}，{behavior}）"
            );
            assert_eq!(
                c.coord.debug_preedit(),
                "ni1",
                "组合区应原样（{tag}，{behavior}）"
            );
        }
    }
}

/// 空格整串上屏：字母、运算符、Shift 大写追加的内容一并出串，回中文空闲。
#[test]
fn m_space_commits_whole_string() {
    for behavior in ["direct", "follow_main"] {
        let c = ctx(&format!("m_{behavior}"), behavior, true);
        type_ni(&c.coord);
        press(&c.coord, key(numpad_digit(1), 0));
        press(&c.coord, key(VK_ADD, 0));
        press(&c.coord, key(letter('G'), 0));
        press(&c.coord, key(letter('G'), MOD_SHIFT));
        c.coord.debug_capture_stat_events();
        let act = press_typed(&c.coord, key(VK_SPACE, 0));
        assert_committed_idle(&c, &act, "ni1+gG", behavior);
        assert!(
            c.coord.debug_take_stat_events().is_empty(),
            "本模式上屏不进统计（{behavior}）"
        );
    }
}

/// 回车整串上屏：主键盘回车与小键盘回车（扩展键扫描码 0x11C）经 C++ 都报 VK_RETURN，
/// Rust 不区分，行为一致。
#[test]
fn n_enter_commits_whole_string() {
    for behavior in ["direct", "follow_main"] {
        let mut numpad_ev = key_ev(VK_RETURN, 0, TOGGLE_NUMLOCK, EVENT_KEY_DOWN);
        numpad_ev.scan_code = 0x11C;
        for (tag, ev) in [("main", key(VK_RETURN, 0)), ("numpad", numpad_ev)] {
            let c = ctx(&format!("n_{tag}_{behavior}"), behavior, true);
            type_ni(&c.coord);
            press(&c.coord, key(numpad_digit(1), 0));
            let act = press_typed(&c.coord, ev);
            assert_committed_idle(&c, &act, "ni1", behavior);
        }
    }
}

/// 不接管的键吃掉、模式不变——C++ 在会话中已吃掉这些键，回 PassThrough 在严格宿主上会丢键。
#[test]
fn o_unhandled_key_keeps_mode() {
    for behavior in ["direct", "follow_main"] {
        let c = ctx(&format!("o_{behavior}"), behavior, true);
        type_ni(&c.coord);
        press(&c.coord, key(numpad_digit(1), 0));
        for vk in [VK_UP, VK_RIGHT] {
            let act = press(&c.coord, key(vk, 0));
            assert_eq!(
                act,
                format!("{:?}", KeyAction::Consumed),
                "不接管的键应吃掉（vk=0x{vk:02X}，{behavior}）"
            );
            assert_eq!(
                c.coord.debug_active_mode(),
                Some(NUMPAD_TEMP_ENGLISH),
                "模式应保持（vk=0x{vk:02X}，{behavior}）"
            );
            assert_eq!(c.coord.debug_preedit(), "ni1", "组合区应原样（{behavior}）");
            assert_eq!(
                c.coord.debug_input_buffer(),
                "ni",
                "原编码应保留（{behavior}）"
            );
            assert_eq!(
                c.coord.debug_candidate_count(),
                0,
                "候选应为 0（{behavior}）"
            );
        }
        let act = press_typed(&c.coord, key(VK_SPACE, 0));
        assert_committed_idle(&c, &act, "ni1", behavior);
    }
}

/// Ctrl/Alt/Win 组合是例外——结束本次输入并把键交还宿主，已追加内容不保留；
/// 吞掉会让快捷键静默失效。含 Ctrl+←/→：不得被音节跳截走留下半截组合。
#[test]
fn p_ctrl_combo_ends_composition_and_returns_key() {
    for (mods, vk, tag) in [
        (MOD_CTRL, letter('A'), "ctrl_a"),
        (MOD_ALT, letter('A'), "alt_a"),
        (MOD_WIN, letter('D'), "win_d"),
        (MOD_CTRL, VK_LEFT, "ctrl_left"),
        (MOD_CTRL, VK_RIGHT, "ctrl_right"),
    ] {
        for behavior in ["direct", "follow_main"] {
            let c = ctx(&format!("p_{tag}_{behavior}"), behavior, true);
            type_ni(&c.coord);
            press(&c.coord, key(numpad_digit(1), 0));
            let act = press(&c.coord, key(vk, mods));
            assert_eq!(
                act, "ClearCompositionThenPassThrough",
                "组合键应结束本次输入并把键交还宿主（{tag}，{behavior}）"
            );
            assert_eq!(
                c.coord.debug_active_mode(),
                None,
                "组合键后应无模式（{tag}，{behavior}）"
            );
            assert_eq!(
                c.coord.debug_preedit(),
                "",
                "组合区应清空（{tag}，{behavior}）"
            );
            assert_eq!(
                c.coord.debug_input_buffer(),
                "",
                "原编码应清空（{tag}，{behavior}）"
            );
        }
    }
}

/// 原编码按用户所打的大小写保留：Shift 打出的大写进影子串，触发后拼进组合区。
#[test]
fn l_uppercase_code_is_kept() {
    for behavior in ["direct", "follow_main"] {
        let c = ctx_with(&format!("l_{behavior}"), behavior, true, |cfg| {
            // Shift+字母默认是旧临英的入口；关掉它，大写才能落进普通组码的影子串。
            cfg.input.temp_english.enabled = false;
        });
        press(&c.coord, key(letter('N'), MOD_SHIFT));
        press(&c.coord, key(letter('I'), 0));
        assert_eq!(
            c.coord.debug_preedit(),
            "Ni",
            "大写应进影子串（{behavior}）"
        );
        let act = press(&c.coord, key(numpad_digit(5), 0));
        assert_eq!(
            act,
            format!(
                "{:?}",
                KeyAction::UpdateComposition {
                    text: "Ni5".into(),
                    caret_pos: 3
                }
            ),
            "触发后应保留大写原编码并追加触发字符（{behavior}）"
        );
        assert_eq!(
            c.coord.debug_preedit(),
            "Ni5",
            "preedit 应为 Ni5（{behavior}）"
        );
        assert_eq!(
            c.coord.debug_ui_caret_bytes(),
            3,
            "自绘光标应在串尾（{behavior}）"
        );
        assert_eq!(
            c.coord.debug_candidate_count(),
            0,
            "进入时候选应清空（{behavior}）"
        );
        assert_eq!(
            c.coord.debug_active_mode(),
            Some(NUMPAD_TEMP_ENGLISH),
            "应进入小键盘临英模式（{behavior}）"
        );
        let act = press_typed(&c.coord, key(VK_SPACE, 0));
        assert_committed_idle(&c, &act, "Ni5", behavior);
    }
}

/// 联想态不触发：进联想时编码缓冲与已转换前缀都已清空，小键盘键照旧走原行为，不得进本模式；
/// 与基线逐字一致。夹具词库多一条以「你好」开头的词，供词语联想取数。
#[test]
fn q_assoc_state_does_not_trigger() {
    for behavior in ["direct", "follow_main"] {
        let build = |tag: &str, switch: bool| -> Ctx {
            let c = ctx_with_dict(tag, behavior, switch, "你好世界\tnisj\n", |cfg| {
                cfg.input.association.kind = "word".into();
            });
            // 词语联想的系统词取自反查索引，无头协调器不跑预热线程，得自己建（同 assoc_end_to_end）。
            c.coord.prewarm_indexes();
            c
        };
        let on = build(&format!("q_on_{behavior}"), true);
        let base = build(&format!("q_base_{behavior}"), false);
        for c in [&on, &base] {
            type_ni(&c.coord);
            let act = press_typed(&c.coord, key(VK_SPACE, 0));
            assert_eq!(
                committed(&act),
                Some("你好"),
                "前提：空格应上屏「你好」（{behavior}），实际 {act:?}"
            );
            let texts = c.coord.debug_assoc_texts();
            assert_eq!(
                texts.first().map(String::as_str),
                Some("你好世界"),
                "前提：上屏后应进联想态（{behavior}），实际 {texts:?}"
            );
            assert_eq!(
                c.coord.debug_input_buffer(),
                "",
                "前提：进联想后编码缓冲已空（{behavior}）"
            );
        }
        let act_on = press_typed(&on.coord, key(numpad_digit(1), 0));
        let act_base = press_typed(&base.coord, key(numpad_digit(1), 0));
        assert_eq!(
            format!("{act_on:?}"),
            format!("{act_base:?}"),
            "联想态不触发（{behavior}）：开关开不得偏离原行为（开={act_on:?} 基线={act_base:?}）"
        );
        assert_ne!(
            on.coord.debug_active_mode(),
            Some(NUMPAD_TEMP_ENGLISH),
            "联想态不触发（{behavior}）：不得进入小键盘临英模式"
        );
        // 基线这一下得真有出字，逐字对照才不是两边一起空转：direct 下小键盘数字直接出字，
        // follow_main 下选中联想词、只补出剩余部分。
        let expected = if behavior == "direct" { "1" } else { "世界" };
        assert_eq!(
            committed(&act_base),
            Some(expected),
            "基线：联想态按小键盘 1 应出 {expected:?}（{behavior}），实际 {act_base:?}"
        );
    }
}
