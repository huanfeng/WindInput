//! 光标联想（`cursor_moved`）：真实词库 + 真实上屏路径。
//!
//! 钉住：回声与用户挪光标的区分、光标前切词、后文过滤、选区 / 组码 / 开关三道闸门、
//! 挪光标断开下一词学习。词库缺失（`build_dev/data` 不在）时整族静默跳过。

use std::path::PathBuf;
use std::sync::Arc;
use wind_bridge::handler::{KeyAction, KeyEventData, MessageHandler};
use wind_config::Config;
use wind_coordinator::Coordinator;
use wind_ipc::protocol::EVENT_KEY_DOWN;

fn data_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../build_dev/data")
}

fn dict_ready() -> bool {
    data_dir().join("schemas/pinyin.schema.toml").exists()
        && data_dir()
            .join("schemas/wubi86/wubi86_jidian.dict.yaml")
            .exists()
}

/// 按键并把下发的编辑记进光标前文（移动端门面 `key_down` 做的事，协调器层得自己接）。
fn press(c: &Coordinator, vk: u32) -> KeyAction {
    let act = c.handle_key_event(&KeyEventData {
        key_code: vk,
        scan_code: 0,
        modifiers: 0,
        event_type: EVENT_KEY_DOWN,
        toggles: 0,
        event_seq: 0,
        prev_char: 0,
        seq_char: 0,
    });
    c.note_host_edits(&wind_coordinator::edit_ops::to_outcome(act.clone()).ops);
    act
}

fn type_code(c: &Coordinator, code: &str) {
    for ch in code.chars() {
        press(c, (ch.to_ascii_uppercase() as u32) & 0xFF);
    }
}

fn committed(act: &KeyAction) -> Option<&str> {
    match act {
        KeyAction::InsertText { text, .. } => Some(text),
        KeyAction::CommitThenDeferComposition { commit_text, .. } => Some(commit_text),
        _ => None,
    }
}

const VK_SPACE: u32 = 0x20;
const VK_1: u32 = 0x31;

/// 智能联想 + 持续 + 光标联想开（桌面默认关，这里显式开）。
fn coord_with(
    schema: &str,
    tweak: impl FnOnce(&mut Config),
) -> (Arc<Coordinator>, Arc<wind_store::Store>) {
    let path = std::env::temp_dir().join(format!(
        "wind_assoc_cursor_{schema}_{:?}.redb",
        std::thread::current().id()
    ));
    let _ = std::fs::remove_file(&path);
    let store = Arc::new(wind_store::Store::open(&path).unwrap());
    let mut cfg = Config::default();
    cfg.schema.available = vec![schema.into()];
    cfg.schema.active = schema.into();
    cfg.input.default.chinese_mode = true;
    cfg.input.symbol.smart_mode = false;
    cfg.input.association.kind = "smart".into();
    cfg.input.association.mode = "continuous".into();
    cfg.input.association.punct = true;
    cfg.input.association.cursor = true;
    tweak(&mut cfg);
    let c = Coordinator::new_headless_with_store(cfg, Some(&data_dir()), store.clone());
    c.prewarm_indexes();
    c.debug_wait_assoc_bigram(std::time::Duration::from_secs(10));
    (c, store)
}

fn coord() -> Arc<Coordinator> {
    coord_with("pinyin", |_| {}).0
}

/// 前文与核心跟踪的一致 = 自己上屏的回声：不出、不动现有状态。
#[test]
fn echo_is_ignored() {
    if !dict_ready() {
        return;
    }
    let c = coord();
    c.set_preceding_text("我们今天");
    assert!(!c.cursor_moved("我们今天", "", false));
    assert!(c.debug_assoc_texts().is_empty());
    // 宿主给的比核心留的长：只比末尾那一截
    let long = format!("{}我们今天", "一".repeat(40));
    c.set_preceding_text(&long);
    assert!(!c.cursor_moved(&long, "", false));
}

/// 用户把光标挪到「我们今天|去公园」：按光标前文出联想，不给后文开头已有的「去」。
#[test]
fn user_move_shows_assoc_without_after_dup() {
    if !dict_ready() {
        return;
    }
    let c = coord();
    c.set_preceding_text("我们今天去公园");
    assert!(c.cursor_moved("我们今天", "去公园", false));
    let shown = c.debug_assoc_texts();
    assert!(!shown.is_empty());
    assert!(
        !shown.iter().any(|s| "去公园".starts_with(s.as_str())),
        "{shown:?}"
    );
    assert_eq!(c.preceding_text(), "我们今天");
}

/// 光标前取整词当上文：「今天|」不能当成「天」去出「天气」的「气」。
#[test]
fn cursor_word_is_whole_word() {
    if !dict_ready() {
        return;
    }
    let c = coord();
    let at_word = c.debug_cursor_assoc("我说今天", "");
    let at_char = c.debug_cursor_assoc("我说天", "");
    assert!(!at_word.is_empty());
    assert_ne!(at_word, at_char, "「今天」与「天」应是不同的上文");
    assert!(!at_word.iter().any(|s| s == "气"), "{at_word:?}");
}

/// 光标落在词中间（「中|国」）不出；光标前不是汉字不出。
#[test]
fn mid_word_and_non_han_show_nothing() {
    if !dict_ready() {
        return;
    }
    let c = coord();
    assert!(c.debug_cursor_assoc("我爱中", "国").is_empty());
    assert!(c.debug_cursor_assoc("你好，", "我").is_empty());
    assert!(c.debug_cursor_assoc("hello ", "").is_empty());
    assert!(!c.cursor_moved("我爱中", "国", false));
}

/// 后文开头是标点时不给标点；后文还有正文时不给句末标点。
#[test]
fn punct_respects_after() {
    if !dict_ready() {
        return;
    }
    let c = coord();
    let is_punct = |s: &str| s.chars().all(|ch| "，。！？、；：…".contains(ch));
    let before_punct = c.debug_cursor_assoc("谢谢你", "。");
    assert!(
        !before_punct.iter().any(|s| is_punct(s)),
        "{before_punct:?}"
    );
    let mid = c.debug_cursor_assoc("谢谢你", "帮我");
    assert!(
        !mid.iter().any(|s| ["。", "！", "？"].contains(&s.as_str())),
        "{mid:?}"
    );
}

/// 有选区：不出联想，但旧位置的联想照样收掉。
#[test]
fn selection_exits_without_new_assoc() {
    if !dict_ready() {
        return;
    }
    let c = coord();
    c.set_preceding_text("x");
    assert!(c.cursor_moved("我们今天", "", false));
    assert!(!c.debug_assoc_texts().is_empty());
    assert!(!c.cursor_moved("我们", "今天", true));
    assert!(c.debug_assoc_texts().is_empty());
}

/// 挪到出不了联想的地方：旧位置的联想收掉（不能留着按旧上下文的候选）。
#[test]
fn moving_to_dead_spot_clears_stale_assoc() {
    if !dict_ready() {
        return;
    }
    let c = coord();
    c.set_preceding_text("x");
    assert!(c.cursor_moved("我们今天", "", false));
    assert!(!c.cursor_moved("你好，", "", false));
    assert!(c.debug_assoc_texts().is_empty());
}

/// 正在组码时挪光标：不打断组码、不出联想。
#[test]
fn composing_is_untouched() {
    if !dict_ready() {
        return;
    }
    let c = coord();
    type_code(&c, "ni");
    assert!(c.is_composing());
    assert!(!c.cursor_moved("我们今天", "", false));
    assert!(c.is_composing());
}

/// 开关关着（桌面默认）：用户挪光标照样更新前文、收旧联想，但不出新的。
#[test]
fn switch_off_shows_nothing() {
    if !dict_ready() {
        return;
    }
    let (c, _) = coord_with("pinyin", |cfg| cfg.input.association.cursor = false);
    c.set_preceding_text("x");
    assert!(!c.cursor_moved("我们今天", "", false));
    assert!(c.debug_assoc_texts().is_empty());
    assert_eq!(c.preceding_text(), "我们今天");
}

/// 选中光标联想的候选：上屏后宿主回报的新光标前文是回声，不能把持续联想冲掉。
#[test]
fn picking_cursor_assoc_keeps_continuous_assoc() {
    if !dict_ready() {
        return;
    }
    let c = coord();
    c.set_preceding_text("x");
    assert!(c.cursor_moved("我们今天", "", false));
    let act = press(&c, VK_1);
    let text = committed(&act).expect("数字键应上屏联想候选").to_string();
    assert_eq!(c.preceding_text(), format!("我们今天{text}"));
    let before = c.debug_assoc_texts();
    assert!(!c.cursor_moved(&format!("我们今天{text}"), "", false));
    assert_eq!(c.debug_assoc_texts(), before, "回声不应改动持续联想");
}

/// 挪过光标，前后两次上屏不相邻：不能学成「上一个词 → 下一个词」。
#[test]
fn cursor_move_breaks_next_word_learning() {
    if !dict_ready() {
        return;
    }
    let (c, store) = coord_with("wubi86", |cfg| {
        cfg.schema.codetable.auto_commit_at_full = false
    });
    type_code(&c, "trwu");
    let first = committed(&press(&c, VK_SPACE))
        .unwrap_or_default()
        .to_string();
    c.cursor_moved("别处", "", false);
    type_code(&c, "ggfh");
    let second = committed(&press(&c, VK_SPACE))
        .unwrap_or_default()
        .to_string();
    assert!(!first.is_empty() && !second.is_empty());
    let learned = store.assoc_history("wubi86", &first, 0).unwrap();
    assert!(
        !learned.iter().any(|(w, _)| *w == second),
        "{first} → {second} 不该学到"
    );
}
