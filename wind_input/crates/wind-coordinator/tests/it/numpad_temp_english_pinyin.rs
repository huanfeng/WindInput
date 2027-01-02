//! 小键盘直入临时英文（`input.numpad_temp_english`）在拼音方案下的分步上屏态：
//! 已转换前缀（`committed_text`）参与整串上屏，并随当前简繁方向转换。分步上屏态只有拼音
//! 引擎进得去（码表选词消费整串），故本文件依赖 `build_dev/data` 的拼音方案；数据缺失时
//! 整族跳过而计数照绿，判据是耗时（正常 ≥0.1s）与输出里的「跳过」（照 `codetable_wildcard.rs`
//! 的惯例）。

use std::path::PathBuf;
use std::sync::Arc;
use wind_bridge::handler::{KeyAction, KeyEventData, MessageHandler};
use wind_config::Config;
use wind_coordinator::Coordinator;
use wind_ipc::protocol::{EVENT_KEY_DOWN, TOGGLE_NUMLOCK};
use wind_keys::keymap::{VK_1, VK_NUMPAD0, VK_RETURN, VK_SPACE};

fn data_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../build_dev/data")
}

fn pinyin_ready() -> bool {
    data_dir().join("schemas/pinyin.schema.toml").exists()
}

fn key(vk: u32, modifiers: u32) -> KeyEventData {
    KeyEventData {
        key_code: vk,
        scan_code: 0,
        modifiers,
        event_type: EVENT_KEY_DOWN,
        toggles: TOGGLE_NUMLOCK,
        event_seq: 0,
        prev_char: 0,
        seq_char: 0,
    }
}

fn letter(c: char) -> u32 {
    u32::from(c.to_ascii_uppercase())
}

fn numpad_digit(n: u32) -> u32 {
    VK_NUMPAD0 + n
}

/// 拼音方案 + 开关开着，其余配置同 `numpad_temp_english.rs` 的 `ctx`。
fn coord(behavior: &str) -> Arc<Coordinator> {
    let mut cfg = Config::default();
    cfg.schema.available = vec!["pinyin".into()];
    cfg.schema.active = "pinyin".into();
    cfg.input.default.chinese_mode = true;
    cfg.input.default.remember_last_state = false;
    cfg.input.numpad_behavior = behavior.into();
    cfg.input.numpad_temp_english = true;
    Coordinator::new_headless(cfg, Some(&data_dir()))
}

fn type_code(c: &Coordinator, code: &str) {
    for ch in code.chars() {
        c.handle_key_event(&key(letter(ch), 0));
    }
}

/// 在首页候选里找到 `want` 并用主键盘数字选中，返回动作。
fn select_on_page(c: &Coordinator, want: &str, what: &str) -> KeyAction {
    let page = c.debug_page_texts();
    let p = page
        .iter()
        .position(|t| t == want)
        .unwrap_or_else(|| panic!("前提：首页候选里应有 {what}，实际 {page:?}"));
    c.handle_key_event(&key(VK_1 + p as u32, 0))
}

/// 整串上屏后的空闲态（不校验动作文本）。
fn assert_idle(c: &Coordinator, behavior: &str) {
    assert_eq!(
        c.debug_active_mode(),
        None,
        "上屏后应回中文空闲（{behavior}）"
    );
    assert_eq!(c.debug_preedit(), "", "上屏后组合区应清空（{behavior}）");
    assert_eq!(
        c.debug_input_buffer(),
        "",
        "上屏后原编码应清空（{behavior}）"
    );
    assert_eq!(
        c.debug_candidate_count(),
        0,
        "上屏后候选应为 0（{behavior}）"
    );
    assert!(c.is_chinese_mode(), "上屏后仍应是中文（{behavior}）");
}

/// 三段拼接整串上屏：`niha` 选分段候选「你」（只吃掉 ni）进入分步上屏态，小键盘 5 后
/// 空格把 `已转换前缀 + 余码 + 追加缓冲` 一次上屏并回中文空闲，不进统计。
#[test]
fn three_segments_commit_with_committed_prefix() {
    if !pinyin_ready() {
        eprintln!("跳过：缺 build_dev/data 的拼音方案");
        return;
    }
    for behavior in ["direct", "follow_main"] {
        let c = coord(behavior);
        type_code(&c, "niha");
        let act = select_on_page(&c, "你", "分段候选「你」");
        assert_eq!(
            format!("{act:?}"),
            format!(
                "{:?}",
                KeyAction::UpdateComposition {
                    text: "你ha".into(),
                    caret_pos: 3
                }
            ),
            "选分段候选应留下余码继续组码（{behavior}）"
        );
        assert_eq!(
            c.debug_preedit(),
            "你ha",
            "组合区 = 已转换前缀 + 余码（{behavior}）"
        );
        assert_eq!(
            c.debug_input_buffer(),
            "ha",
            "余码应留在输入缓冲（{behavior}）"
        );
        let act = c.handle_key_event(&key(numpad_digit(5), 0));
        assert_eq!(
            format!("{act:?}"),
            format!(
                "{:?}",
                KeyAction::UpdateComposition {
                    text: "你ha5".into(),
                    caret_pos: 4
                }
            ),
            "进入小键盘临英应保留已转换前缀并追加触发字符（{behavior}）"
        );
        assert_eq!(
            c.debug_preedit(),
            "你ha5",
            "preedit 应为 你ha5（{behavior}）"
        );
        c.debug_capture_stat_events();
        let act = c.handle_key_event(&key(VK_SPACE, 0));
        assert_eq!(
            format!("{act:?}"),
            format!(
                "{:?}",
                KeyAction::InsertText {
                    text: "你ha5".into(),
                    new_composition: None,
                    mode_changed: false,
                    chinese_mode: true,
                    has_new_composition: false
                }
            ),
            "应整串上屏（含已转换前缀）（{behavior}）"
        );
        assert_idle(&c, behavior);
        assert!(
            c.debug_take_stat_events().is_empty(),
            "本模式上屏不进统计（{behavior}）"
        );
    }
}

/// 已转换前缀随当前简繁方向转换：`mada` 选「马」（简入繁出 1:1 映射）进分步上屏态，
/// 小键盘 5 后回车上屏 `馬da5`，不进统计。分段候选取「马」而非「汉」：`hanzi` 的「汉」
/// 落在首页之外（全列表下标 7，首页只有 7 条），「mada」的「马」在首页内。
#[test]
fn commit_converts_committed_prefix_to_traditional() {
    if !pinyin_ready() {
        eprintln!("跳过：缺 build_dev/data 的拼音方案");
        return;
    }
    for behavior in ["direct", "follow_main"] {
        let c = coord(behavior);
        if !c.debug_set_s2t(true) {
            eprintln!("跳过：缺少 opencc 数据");
            return;
        }
        type_code(&c, "mada");
        let act = select_on_page(&c, "马", "分段候选「马」");
        assert_eq!(
            format!("{act:?}"),
            format!(
                "{:?}",
                KeyAction::UpdateComposition {
                    text: "马da".into(),
                    caret_pos: 3
                }
            ),
            "选分段候选应留下余码继续组码（{behavior}）"
        );
        assert_eq!(c.debug_preedit(), "马da", "preedit 应为 马da（{behavior}）");
        assert_eq!(
            c.debug_input_buffer(),
            "da",
            "余码应留在输入缓冲（{behavior}）"
        );
        let act = c.handle_key_event(&key(numpad_digit(5), 0));
        assert_eq!(
            format!("{act:?}"),
            format!(
                "{:?}",
                KeyAction::UpdateComposition {
                    text: "马da5".into(),
                    caret_pos: 4
                }
            ),
            "进入小键盘临英应保留已转换前缀并追加触发字符（{behavior}）"
        );
        c.debug_capture_stat_events();
        let act = c.handle_key_event(&key(VK_RETURN, 0));
        assert_eq!(
            format!("{act:?}"),
            format!(
                "{:?}",
                KeyAction::InsertText {
                    text: "馬da5".into(),
                    new_composition: None,
                    mode_changed: false,
                    chinese_mode: true,
                    has_new_composition: false
                }
            ),
            "上屏前应把已转换前缀转为繁体，余码与追加缓冲保持半角（{behavior}）"
        );
        assert_idle(&c, behavior);
        assert!(
            c.debug_take_stat_events().is_empty(),
            "本模式上屏不进统计（{behavior}）"
        );
    }
}
