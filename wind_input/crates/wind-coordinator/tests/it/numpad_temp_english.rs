//! 小键盘直入临时英文（`input.numpad_temp_english`）的端到端行为：触发、模式内追加与 preedit、
//! 各退出路径、以及开关开着时不得偏移的周边键。自带临时码表方案与词库，不依赖 `build_dev/data`；
//! f–h 的「原行为」不写死字符串，与同配置、开关关的基线喂相同按键序列、逐字比对动作；a、i 另对
//! 基线动作做语义断言。

use std::path::PathBuf;
use std::sync::Arc;
use wind_bridge::handler::{KeyAction, KeyEventData, MessageHandler};
use wind_config::Config;
use wind_coordinator::Coordinator;
use wind_ipc::protocol::{
    EVENT_KEY_DOWN, EVENT_KEY_UP, MOD_CTRL, MOD_LSHIFT, MOD_SHIFT, TOGGLE_NUMLOCK,
};
use wind_keys::keymap::{
    VK_1, VK_ADD, VK_BACK, VK_DECIMAL, VK_ESCAPE, VK_LSHIFT, VK_MINUS, VK_NUMPAD0, VK_RSHIFT,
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

/// 造一份最小码表方案（`你好`/`ni`、`世界`/`sj`）与词库到临时目录，返回显式数据目录与
/// 覆盖目录——全程走 `new_headless_with_override`，不碰任何进程级 setter。
fn make_schema(tag: &str) -> (PathBuf, PathBuf, TempRoot) {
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
        "---\nname: npte\nversion: \"1\"\n...\n你好\tni\n世界\tsj\n",
    )
    .unwrap();
    let ov = root.join("overrides");
    std::fs::create_dir_all(&ov).unwrap();
    (root.join("data"), ov, TempRoot(root))
}

fn ctx_with(tag: &str, behavior: &str, switch: bool, tweak: impl FnOnce(&mut Config)) -> Ctx {
    let (data, ov, guard) = make_schema(tag);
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

/// 退格只删追加缓冲：删到最后一个字符为止；删到空则回中文空闲、原组合不恢复。
#[test]
fn d_backspace_to_empty_returns_to_chinese_idle() {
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
            format!("{:?}", KeyAction::ClearComposition),
            "追加缓冲删空的那一下退格就应回中文空闲，不得多按一下才退（{behavior}）"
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
        assert_eq!(
            c.coord.debug_candidate_count(),
            0,
            "候选应为空（{behavior}）"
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

/// 模式内 Shift keyup 被截为无操作：不落到中英切换，组合与模式原样保留。
#[test]
fn j_shift_keyup_keeps_mode_and_chinese() {
    for behavior in ["direct", "follow_main"] {
        let c = ctx(&format!("j_{behavior}"), behavior, true);
        type_ni(&c.coord);
        press(&c.coord, key(numpad_digit(1), 0));
        for vk in [VK_LSHIFT, VK_RSHIFT] {
            let act = press(&c.coord, key_up(vk));
            assert_eq!(
                act,
                format!("{:?}", KeyAction::Consumed),
                "模式内 Shift keyup 应截为无操作（vk=0x{vk:02X}，{behavior}）"
            );
            assert_eq!(
                c.coord.debug_active_mode(),
                Some(NUMPAD_TEMP_ENGLISH),
                "Shift keyup 后模式应保持（vk=0x{vk:02X}，{behavior}）"
            );
            assert_eq!(
                c.coord.debug_preedit(),
                "ni1",
                "Shift keyup 后组合区应原样（vk=0x{vk:02X}，{behavior}）"
            );
            assert!(
                c.coord.is_chinese_mode(),
                "Shift keyup 不得切到英文（vk=0x{vk:02X}，{behavior}）"
            );
        }
    }
}

/// 小数点不纳入：按小键盘 `.` 退出模式并交回主路径，触发字符不追加、已追加内容不保留。
/// 放行后两档结局不同：direct 出 `.` 并结束组合、原编码丢弃；follow_main 走主路径标点臂，内置默认配置
/// （`schema.codetable.punct_commit = false`）下无候选时吞键、保留原编码。
#[test]
fn k_numpad_decimal_is_not_appended() {
    for behavior in ["direct", "follow_main"] {
        let c = ctx(&format!("k_{behavior}"), behavior, true);
        type_ni(&c.coord);
        press(&c.coord, key(numpad_digit(1), 0));
        let act = press_typed(&c.coord, key(VK_DECIMAL, 0));
        assert_eq!(
            c.coord.debug_active_mode(),
            None,
            "小数点应退出模式（{behavior}）"
        );
        assert!(
            !c.coord.debug_preedit().contains('1'),
            "触发字符不得进追加缓冲，preedit={:?}（{behavior}）",
            c.coord.debug_preedit()
        );
        if behavior == "direct" {
            assert_eq!(
                committed(&act),
                Some("."),
                "direct 下小数点放行应直接出字，实际 {act:?}（{behavior}）"
            );
            assert_eq!(
                c.coord.debug_input_buffer(),
                "",
                "direct 放行后原编码随顶屏结束（{behavior}）"
            );
        } else {
            assert_eq!(
                format!("{act:?}"),
                format!("{:?}", KeyAction::Consumed),
                "follow_main 下小数点放行应吞键，实际 {act:?}（{behavior}）"
            );
            assert_eq!(
                c.coord.debug_input_buffer(),
                "ni",
                "follow_main 放行后原编码保留（{behavior}）"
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
    }
}
