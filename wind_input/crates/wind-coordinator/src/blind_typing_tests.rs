//! 候选窗「五笔盲打」档（`ui.candidate.hide_window_wubi`）的落地判据。
//!
//! 全族自造小码表，不依赖 `build_dev/data`：要钉的是「未满码不显示、满码重码才显示、满码唯一
//! 直接上屏、整句开启时不代选」这几条，与真实词库无关。

use std::sync::Arc;

use wind_bridge::handler::{COMPOSITION_PLACEHOLDER, KeyAction, KeyEventData, MessageHandler};
use wind_config::Config;
use wind_ipc::protocol::EVENT_KEY_DOWN;
use wind_keys::keymap::{VK_A, VK_SPACE};
use wind_ui_types::UiCommand;

use crate::coordinator::Coordinator;

/// 方案 id 带 `zz_` 前缀，避开开发机上真实安装的方案。
const ID: &str = "zz_blind";

// `wind-keys` 只导出 `VK_A` 这一个字母样例常量，其余按 VK 连续码位自己算。
const VK_B: u32 = VK_A + 1;
const VK_C: u32 = VK_A + 2;
const VK_D: u32 = VK_A + 3;

/// 造数据目录：一个四码码表方案，词条由 `dict` 给出，`codetable_extra` 追加进
/// `[engine.codetable]`（如 `sentence_input = true`）。
fn data_dir(
    tag: &str,
    max_code_length: usize,
    codetable_extra: &str,
    dict: &str,
) -> std::path::PathBuf {
    // 带 pid：并发跑同一用例时一方的 remove_dir_all 会抽走另一方正在扫的目录。
    let dir = std::env::temp_dir().join(format!("wind_blind_{}_{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let schemas = dir.join("schemas");
    std::fs::create_dir_all(schemas.join(ID)).unwrap();
    std::fs::write(
        schemas.join(format!("{ID}.schema.toml")),
        format!(
            "[schema]\nid = \"{ID}\"\nname = \"盲打测试\"\n\
             [engine]\ntype = \"codetable\"\n\
             [engine.codetable]\nmax_code_length = {max_code_length}\n{codetable_extra}\
             [[dictionaries]]\nid = \"main\"\npath = \"{ID}/{ID}.dict.yaml\"\ndefault = true\n"
        ),
    )
    .unwrap();
    std::fs::write(
        schemas.join(ID).join(format!("{ID}.dict.yaml")),
        format!("---\nname: blind\nversion: \"1\"\n...\n{dict}"),
    )
    .unwrap();
    dir
}

fn coord(
    tag: &str,
    blind: bool,
    max_code_length: usize,
    codetable_extra: &str,
    dict: &str,
) -> (Arc<Coordinator>, std::sync::mpsc::Receiver<UiCommand>) {
    let dir = data_dir(tag, max_code_length, codetable_extra, dict);
    let mut cfg = Config::default();
    cfg.schema.available = vec![ID.into()];
    cfg.schema.active = ID.into();
    cfg.ui.candidate.hide_window_wubi = blind;
    // 本族判的是显示层发生了什么，别绑在 preedit 默认归属上。
    cfg.ui.candidate.preedit_display = "app_inline".into();
    let (c, rx) = Coordinator::new_headless_with_ui(cfg, Some(&dir));
    focus_instant(&c);
    (c, rx)
}

/// 首显走 instant：否则满码那帧可能只 arm 兜底 timer，测试看不到 `UpdateCandidates`。
fn focus_instant(c: &Coordinator) {
    c.focus_pid.store(0, std::sync::atomic::Ordering::Relaxed);
    *c.active_compat.lock().unwrap() = crate::coordinator::ActiveCompat {
        pid: 7,
        first_show_mode: Some(wind_config::app_compat::FirstShowMode::Instant),
        ..Default::default()
    };
    c.refresh_active_compat_lookups();
}

fn press(c: &Coordinator, vk: u32) -> KeyAction {
    c.handle_key_event_policed(&KeyEventData {
        key_code: vk,
        scan_code: 0,
        modifiers: 0,
        event_type: EVENT_KEY_DOWN,
        toggles: 0,
        event_seq: 0,
        prev_char: 0,
        seq_char: 0,
    })
}

/// 本键之后 UI 线程收到的命令（只区分「刷新候选窗」与其余）。
fn ui_kinds(rx: &std::sync::mpsc::Receiver<UiCommand>) -> Vec<&'static str> {
    rx.try_iter()
        .map(|cmd| match cmd {
            UiCommand::UpdateCandidates { .. } => "update",
            UiCommand::HideCandidates => "hide",
            _ => "other",
        })
        .collect()
}

fn composition_text(action: &KeyAction) -> String {
    match action {
        KeyAction::UpdateComposition { text, .. } => text.clone(),
        other => panic!("期望组合更新，实际 {other:?}"),
    }
}

/// 不满四码：应用侧只收到占位符，UI 侧不刷新候选窗。
#[test]
fn partial_codes_show_neither_window_nor_code() {
    let (c, rx) = coord("partial", true, 4, "", "早\tabc\n我\tabcd\n你\tabcd\n");
    for (vk, code) in [(VK_A, "a"), (VK_B, "ab"), (VK_C, "abc")] {
        let action = press(&c, vk);
        assert_eq!(
            composition_text(&action),
            COMPOSITION_PLACEHOLDER,
            "{code} 未满码，编码不该进应用"
        );
        assert!(
            !ui_kinds(&rx).contains(&"update"),
            "{code} 未满码，候选窗不该刷新"
        );
    }
}

/// 满四码有重码：编码照常显示，候选窗弹出来。
#[test]
fn full_code_with_recodes_shows_window() {
    let (c, rx) = coord("recode", true, 4, "", "我\tabcd\n你\tabcd\n");
    for vk in [VK_A, VK_B, VK_C] {
        let _ = press(&c, vk);
    }
    let _ = ui_kinds(&rx);
    let action = press(&c, VK_D);
    assert_eq!(composition_text(&action), "abcd", "满码后编码要看得见");
    assert!(
        ui_kinds(&rx).contains(&"update"),
        "满码有重码，候选窗要弹出来"
    );
}

/// 满四码唯一：直接上屏，不弹窗（与按空格同一条上屏路）。
#[test]
fn full_code_with_sole_candidate_commits_it() {
    let (c, rx) = coord("sole", true, 4, "", "我\tabcd\n");
    for vk in [VK_A, VK_B, VK_C] {
        let _ = press(&c, vk);
    }
    let _ = ui_kinds(&rx);
    match press(&c, VK_D) {
        KeyAction::InsertText { text, .. } => assert_eq!(text, "我"),
        other => panic!("满码唯一应当直接上屏，实际 {other:?}"),
    }
    assert!(
        !ui_kinds(&rx).contains(&"update"),
        "唯一候选直接上屏，不该先弹窗"
    );
}

/// 方案开了整句（`sentence_input`）时第四码不代选，且整段组句期间只藏编码、候选窗照常弹。
///
/// 满码代选是「满码上屏」在协调器侧的第二条通路，须与引擎侧同判让位；否则四码唯一处会被
/// 逐个截断，用户看到的是整句时灵时不灵。关整句的对照见 `full_code_with_sole_candidate_commits_it`。
#[test]
fn sentence_input_hides_code_but_keeps_window() {
    let sentence = "sentence_input = true\n";
    let (c, rx) = coord("sentence", true, 4, sentence, "我\tabcd\n");
    // 1～3 码：编码与候选窗都藏（与关整句时同一个判据）。
    for (i, vk) in [VK_A, VK_B, VK_C].into_iter().enumerate() {
        assert_eq!(
            composition_text(&press(&c, vk)),
            COMPOSITION_PLACEHOLDER,
            "第 {} 码未满码，编码不该显示",
            i + 1
        );
        assert!(
            !ui_kinds(&rx).contains(&"update"),
            "第 {} 码未满码，候选窗不该刷新",
            i + 1
        );
    }
    // 第 4 码：不代选上屏，窗口照常弹出，但编码仍不露。
    assert_eq!(
        composition_text(&press(&c, VK_D)),
        COMPOSITION_PLACEHOLDER,
        "整句期间编码整段不显示"
    );
    assert!(
        ui_kinds(&rx).contains(&"update"),
        "满码后候选窗要出来，用户靠它看候选"
    );
    // 后四码继续组句：编码始终是占位符，第 8 码解出整句候选。
    for vk in [VK_A, VK_B, VK_C, VK_D] {
        assert_eq!(
            composition_text(&press(&c, vk)),
            COMPOSITION_PLACEHOLDER,
            "整句上屏前编码都不该显示"
        );
    }
    assert_eq!(
        c.debug_page_texts().first().map(String::as_str),
        Some("我我"),
        "两段应留在同一次组词里解成整句候选"
    );
}

/// 未满码按空格仍能上屏对应简码（盲打只藏显示，不改按键语义）。
#[test]
fn space_still_commits_short_code() {
    let (c, _rx) = coord("space", true, 4, "", "早\tabc\n我\tabcd\n你\tabcd\n");
    for vk in [VK_A, VK_B, VK_C] {
        let _ = press(&c, vk);
    }
    match press(&c, VK_SPACE) {
        KeyAction::InsertText { text, .. } => assert_eq!(text, "早"),
        other => panic!("简码空格应当上屏，实际 {other:?}"),
    }
}

/// 开关关着时行为一律照旧：第一码就显示编码并刷新候选窗。
#[test]
fn switch_off_keeps_normal_display() {
    let (c, rx) = coord("off", false, 4, "", "我\tabcd\n");
    let action = press(&c, VK_A);
    assert_eq!(composition_text(&action), "a", "关掉后编码照常进应用");
    assert!(
        ui_kinds(&rx).contains(&"update"),
        "关掉后第一码就该刷新候选窗"
    );
}

/// 范围闸：满码长不是 4 的方案（笔画方案是 64）不参与盲打。
#[test]
fn non_four_code_scheme_is_not_affected() {
    let (c, rx) = coord("long", true, 64, "", "横\t1\n竖\t2\n");
    let action = press(&c, VK_A);
    assert_eq!(
        composition_text(&action),
        "a",
        "非四码方案不该被盲打藏掉编码"
    );
    assert!(
        ui_kinds(&rx).contains(&"update"),
        "非四码方案照常显示候选窗"
    );
}
