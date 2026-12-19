//! 「用方向键选候选」现状钉子（GH#399 / GH#397）：默认方向键语义、`session_actions` 把 ←→ 绑成
//! 高亮移动后的取舍、候选展开（grid_expand）态下四向键。
//!
//! 除 `candidate_arrow_groups_move_highlight_and_page`（`left_right` / `arrows` 键组本身的功能）外，
//! 都是**现状断言**：不论好坏都按实测写下，可疑点在用例注释里标 `【现状】`。
//! 词典缺失时整族静默跳过——核对 `--nocapture` 里有没有「跳过：」，判据是耗时 0.0x s。

use std::path::PathBuf;
use std::sync::Arc;
use wind_bridge::handler::{KeyAction, KeyEventData, MessageHandler};
use wind_config::Config;
use wind_coordinator::Coordinator;
use wind_ipc::protocol::{EVENT_KEY_DOWN, MOD_CTRL};
use wind_keys::keymap::{VK_DOWN, VK_EQUAL, VK_LEFT, VK_MINUS, VK_RIGHT, VK_SPACE, VK_TAB, VK_UP};

fn data_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../build_dev/data")
}

fn data_ready() -> bool {
    let ok = data_dir()
        .join("schemas/pinyin/rime_frost.dict.yaml")
        .exists();
    if !ok {
        eprintln!("跳过：词库不存在");
    }
    ok
}

fn key_mod(vk: u32, modifiers: u32) -> KeyEventData {
    KeyEventData {
        key_code: vk,
        scan_code: 0,
        modifiers,
        event_type: EVENT_KEY_DOWN,
        toggles: 0,
        event_seq: 0,
        prev_char: 0,
        seq_char: 0,
    }
}

fn vk(c: &Coordinator, vk: u32) -> KeyAction {
    c.handle_key_event(&key_mod(vk, 0))
}

fn typed(c: &Coordinator, code: &str) {
    for ch in code.chars() {
        c.handle_key_event(&key_mod((ch.to_ascii_uppercase() as u32) & 0xFF, 0));
    }
}

fn base() -> Config {
    let mut cfg = Config::default();
    cfg.schema.available = vec!["pinyin".into()];
    cfg.schema.active = "pinyin".into();
    cfg.input.default.chinese_mode = true;
    cfg
}

fn bind(cfg: &mut Config, pairs: &[(&str, &str)]) {
    for (k, v) in pairs {
        cfg.keys.session_actions.insert((*k).into(), (*v).into());
    }
}

fn coord(cfg: Config) -> Arc<Coordinator> {
    Coordinator::new_headless(cfg, Some(&data_dir()))
}

/// (当前页, 页内高亮)。
fn pos(c: &Coordinator) -> (usize, usize) {
    let (p, s, _) = c.debug_page_info();
    (p, s)
}

fn committed(a: &KeyAction) -> Option<&str> {
    match a {
        KeyAction::InsertText { text, .. } => Some(text.as_str()),
        _ => None,
    }
}

// ───────────────────────── (a) 默认 ─────────────────────────

/// 默认：← / → 移动**编码区光标**，不动高亮（`arrows` 组只收 ↑↓，没有 ←→ 的导航绑定）。
/// 横排也一样：这是 #399「横排只能上下」的根因。
#[test]
fn default_left_right_move_caret_not_highlight() {
    if !data_ready() {
        return;
    }
    let c = coord(base());
    typed(&c, "gong");
    assert!(c.debug_page_texts().len() >= 3, "前提：gong 多候选");
    let end = c.debug_ui_caret_bytes();

    let act = vk(&c, VK_LEFT);
    assert!(
        matches!(act, KeyAction::UpdateComposition { .. }),
        "实际: {act:?}"
    );
    assert_eq!(end - c.debug_ui_caret_bytes(), 1, "← 光标左移一格");
    assert_eq!(pos(&c), (0, 0), "高亮不动");

    vk(&c, VK_RIGHT);
    assert_eq!(c.debug_ui_caret_bytes(), end, "→ 光标回到末尾");
    assert_eq!(pos(&c), (0, 0));
    assert_eq!(c.debug_input_buffer(), "gong", "缓冲不变");
}

/// 默认：↑↓ 与 Tab / Shift+Tab 移动高亮，编码光标不动。
#[test]
fn default_up_down_tab_move_highlight() {
    if !data_ready() {
        return;
    }
    let c = coord(base());
    typed(&c, "gong");
    let end = c.debug_ui_caret_bytes();
    vk(&c, VK_DOWN);
    assert_eq!(pos(&c), (0, 1), "↓ 高亮下移");
    vk(&c, VK_DOWN);
    assert_eq!(pos(&c), (0, 2));
    vk(&c, VK_UP);
    assert_eq!(pos(&c), (0, 1), "↑ 高亮上移");
    vk(&c, VK_TAB);
    assert_eq!(pos(&c), (0, 2), "Tab = highlight_down");
    assert_eq!(c.debug_ui_caret_bytes(), end, "全程编码光标不动");
}

/// 默认 ↓ 走到页尾继续按会回卷到下一页首项（页尾不停）。
#[test]
fn default_down_at_page_end_rolls_to_next_page() {
    if !data_ready() {
        return;
    }
    let c = coord(base());
    typed(&c, "gong");
    let n = c.debug_page_texts().len();
    assert!(n >= 2, "前提：首页多于一个候选");
    for _ in 0..n {
        vk(&c, VK_DOWN);
    }
    assert_eq!(pos(&c), (1, 0), "越过页尾落到下一页首项");
}

/// 数字键始终选当前页第 N 个，与高亮在哪无关（↓ 后按 2 仍是首页第 2 个）。
#[test]
fn digit_selects_nth_of_page_regardless_of_highlight() {
    if !data_ready() {
        return;
    }
    let c = coord(base());
    typed(&c, "gong");
    let second = c.debug_page_texts()[1].clone();
    vk(&c, VK_DOWN);
    vk(&c, VK_DOWN);
    let act = vk(&c, 0x32); // '2'
    assert_eq!(committed(&act), Some(second.as_str()), "实际: {act:?}");
}

/// 空格上屏的是高亮项：→（绑成 highlight_down）移动后空格选中被高亮的那个。
#[test]
fn space_commits_the_highlighted_candidate() {
    if !data_ready() {
        return;
    }
    let c = coord(base());
    typed(&c, "gong");
    let third = c.debug_page_texts()[2].clone();
    vk(&c, VK_DOWN);
    vk(&c, VK_DOWN);
    let act = vk(&c, VK_SPACE);
    assert_eq!(committed(&act), Some(third.as_str()), "实际: {act:?}");
}

// ───────────────────────── (b) ←→ 绑成高亮移动 ─────────────────────────

/// `session_actions = { left = "highlight_up", right = "highlight_down" }`：← → 变成高亮移动，
/// 编码光标不动。这是 #399 的现成解法。
#[test]
fn bind_left_right_to_highlight_moves_highlight() {
    if !data_ready() {
        return;
    }
    let mut cfg = base();
    bind(
        &mut cfg,
        &[("left", "highlight_up"), ("right", "highlight_down")],
    );
    let c = coord(cfg);
    typed(&c, "gong");
    let end = c.debug_ui_caret_bytes();

    vk(&c, VK_RIGHT);
    assert_eq!(pos(&c), (0, 1), "→ 高亮下移");
    vk(&c, VK_RIGHT);
    assert_eq!(pos(&c), (0, 2));
    vk(&c, VK_LEFT);
    assert_eq!(pos(&c), (0, 1), "← 高亮上移");
    assert_eq!(c.debug_ui_caret_bytes(), end, "编码光标没动");
    assert_eq!(c.debug_input_buffer(), "gong");
}

/// 两组方向键可以一起启用，原有翻页键仍有效，未组字时方向键仍交给应用。
#[test]
fn candidate_arrow_groups_move_highlight_and_page() {
    if !data_ready() {
        return;
    }
    let mut cfg = base();
    cfg.keys.highlight_keys = vec!["left_right".into(), "tab".into()];
    cfg.keys.page_keys.push("arrows".into());
    let c = coord(cfg);
    for arrow in [VK_LEFT, VK_RIGHT, VK_UP, VK_DOWN] {
        assert!(matches!(vk(&c, arrow), KeyAction::PassThrough));
    }

    typed(&c, "gong");
    assert!(c.debug_page_info().2 > 1, "前提：gong 有多页候选");
    vk(&c, VK_RIGHT);
    assert_eq!(pos(&c), (0, 1));
    vk(&c, VK_LEFT);
    assert_eq!(pos(&c), (0, 0));
    vk(&c, VK_DOWN);
    assert_eq!(pos(&c), (1, 0));
    vk(&c, VK_UP);
    assert_eq!(pos(&c), (0, 0));
    vk(&c, VK_EQUAL);
    assert_eq!(pos(&c), (1, 0));
    vk(&c, VK_MINUS);
    assert_eq!(pos(&c), (0, 0));
}

/// 代价：绑上之后编码区光标无法再用 ←→ 移动——「在编码中间插字」失效，新字符只会追加到末尾。
/// 对照：默认下 ← 后打字插在光标处。
#[test]
fn bind_left_right_to_highlight_loses_caret_editing() {
    if !data_ready() {
        return;
    }
    // 对照组（默认）：← 后插入。
    let c = coord(base());
    typed(&c, "gon");
    vk(&c, VK_LEFT);
    typed(&c, "x");
    assert_eq!(
        c.debug_input_buffer(),
        "goxn",
        "默认：插在光标处（← 在 go|n 处）"
    );

    // 绑定后：← 不再是光标，x 追加在末尾。
    let mut cfg = base();
    bind(
        &mut cfg,
        &[("left", "highlight_up"), ("right", "highlight_down")],
    );
    let c = coord(cfg);
    typed(&c, "gon");
    vk(&c, VK_LEFT);
    typed(&c, "x");
    assert_eq!(
        c.debug_input_buffer(),
        "gonx",
        "绑定后：←→ 不再移光标，只能追加"
    );
}

/// 【现状】绑 ←→ 后 Ctrl+←/→（整音节跳）仍能移光标：它在会话键表之外单独认，
/// 所以编码区光标并非完全丢失，只是要改用 Ctrl+←/→。
#[test]
fn bind_left_right_ctrl_arrows_still_move_caret() {
    if !data_ready() {
        return;
    }
    let mut cfg = base();
    bind(
        &mut cfg,
        &[("left", "highlight_up"), ("right", "highlight_down")],
    );
    let c = coord(cfg);
    typed(&c, "gong");
    let end = c.debug_ui_caret_bytes();
    c.handle_key_event(&key_mod(VK_LEFT, MOD_CTRL));
    assert!(c.debug_ui_caret_bytes() < end, "Ctrl+← 仍移动编码光标");
    assert_eq!(pos(&c), (0, 0), "高亮不动");
}

/// 只绑 ←→ 不影响 ↑↓：四个方向键都能移高亮（横排「←→ 同级」的组合）。
#[test]
fn bind_left_right_keeps_up_down_working() {
    if !data_ready() {
        return;
    }
    let mut cfg = base();
    bind(
        &mut cfg,
        &[("left", "highlight_up"), ("right", "highlight_down")],
    );
    let c = coord(cfg);
    typed(&c, "gong");
    vk(&c, VK_DOWN);
    vk(&c, VK_RIGHT);
    assert_eq!(pos(&c), (0, 2));
    vk(&c, VK_UP);
    vk(&c, VK_LEFT);
    assert_eq!(pos(&c), (0, 0));
}

/// 绑成翻页（`page_prev`/`page_next`）同样可行：→ 翻到下一页，高亮归零。
#[test]
fn bind_left_right_to_paging() {
    if !data_ready() {
        return;
    }
    let mut cfg = base();
    bind(&mut cfg, &[("left", "page_prev"), ("right", "page_next")]);
    let c = coord(cfg);
    typed(&c, "gong");
    vk(&c, VK_DOWN);
    vk(&c, VK_RIGHT);
    assert_eq!(pos(&c), (1, 0), "→ 翻下一页");
    vk(&c, VK_LEFT);
    assert_eq!(pos(&c), (0, 0), "← 翻回上一页");
}

/// 绑成 `select_candidate:N` 之外的「选词」：left/right 也可直接绑成 `commit_highlighted`，
/// 即「→ 确认」。
#[test]
fn bind_right_to_commit_highlighted() {
    if !data_ready() {
        return;
    }
    let mut cfg = base();
    bind(&mut cfg, &[("right", "commit_highlighted")]);
    let c = coord(cfg);
    typed(&c, "gong");
    let second = c.debug_page_texts()[1].clone();
    vk(&c, VK_DOWN);
    let act = vk(&c, VK_RIGHT);
    assert_eq!(committed(&act), Some(second.as_str()), "实际: {act:?}");
}

/// 竖排布局不改变方向键语义：↑↓ 仍是高亮、←→ 仍是编码光标；没有「按布局自动换轴」的选项。
#[test]
fn vertical_layout_does_not_change_arrow_semantics() {
    if !data_ready() {
        return;
    }
    for layout in ["horizontal", "vertical"] {
        let mut cfg = base();
        cfg.ui.candidate.layout = layout.into();
        let c = coord(cfg);
        typed(&c, "gong");
        let end = c.debug_ui_caret_bytes();
        vk(&c, VK_DOWN);
        assert_eq!(pos(&c), (0, 1), "{layout}：↓ 移高亮");
        vk(&c, VK_LEFT);
        assert_eq!(pos(&c), (0, 1), "{layout}：← 不动高亮");
        assert_eq!(end - c.debug_ui_caret_bytes(), 1, "{layout}：← 移光标");
    }
}

/// 无会话（没在组字）时方向键一律放行给宿主，绑定也不吞。
#[test]
fn bound_arrows_pass_through_without_session() {
    if !data_ready() {
        return;
    }
    let mut cfg = base();
    bind(
        &mut cfg,
        &[("left", "highlight_up"), ("right", "highlight_down")],
    );
    let c = coord(cfg);
    assert!(matches!(vk(&c, VK_LEFT), KeyAction::PassThrough));
    assert!(matches!(vk(&c, VK_RIGHT), KeyAction::PassThrough));
}

// ───────────────────────── (c) 候选展开（grid_expand） ─────────────────────────

fn grid_cfg() -> Config {
    let mut cfg = base();
    cfg.ui.candidate.grid_expand = true;
    cfg.ui.candidate.grid_expand_advance = false; // 只看展开本身
    cfg
}

/// 展开态四向键：→ 行内线性右移、↓ 换行保持列号、← 线性左移、↑ 换行；
/// 第一行再按 ↑ 收起。同时 ←→ 不再动编码光标。
#[test]
fn grid_expanded_four_way_navigation() {
    if !data_ready() {
        return;
    }
    let c = coord(grid_cfg());
    typed(&c, "gong");
    let end = c.debug_ui_caret_bytes();

    vk(&c, VK_EQUAL); // 翻页键首按：只展开、不翻页
    assert_eq!(pos(&c), (0, 0), "展开不翻页");

    vk(&c, VK_RIGHT);
    vk(&c, VK_RIGHT);
    assert_eq!(pos(&c), (0, 2), "→ 行内右移");
    vk(&c, VK_DOWN);
    assert_eq!(pos(&c), (1, 2), "↓ 换行并保持列号");
    vk(&c, VK_LEFT);
    assert_eq!(pos(&c), (1, 1), "← 行内左移");
    vk(&c, VK_UP);
    assert_eq!(pos(&c), (0, 1), "↑ 回上一行保持列号");
    assert_eq!(c.debug_ui_caret_bytes(), end, "展开态 ←→ 不动编码光标");

    vk(&c, VK_UP); // 首行 ↑ = 收起
    assert_eq!(pos(&c), (0, 1));
    vk(&c, VK_DOWN);
    assert_eq!(
        pos(&c),
        (0, 2),
        "收起后 ↓ 回到单行语义：同页下一项，不再换行"
    );
}

/// 展开态数字键作用于**高亮行**：↓ 到第 2 行后按 2 选的是第 2 页的第 2 个，不是首页的。
#[test]
fn grid_expanded_digit_selects_in_highlighted_row() {
    if !data_ready() {
        return;
    }
    let c = coord(grid_cfg());
    typed(&c, "gong");
    let per_page = c.debug_page_texts().len();
    vk(&c, VK_EQUAL);
    vk(&c, VK_DOWN);
    assert_eq!(pos(&c), (1, 0));
    let want = c.debug_all_candidate_texts()[per_page + 1].clone();
    let act = vk(&c, 0x32); // '2'
    assert_eq!(committed(&act), Some(want.as_str()), "实际: {act:?}");
}

/// 【现状】默认（`grid_expand` 开）下 ↓ **不会**展开：↓ 是 `highlight_down`，只逐个移动，
/// 页尾回卷到下一页；展开只由翻页键（`=` `PageDown` …）触发。#397 的「↓ 展开多行」
/// 需要把 `down` 绑成 `page_next`（见下一条）。
#[test]
fn grid_default_down_does_not_expand() {
    if !data_ready() {
        return;
    }
    let c = coord(grid_cfg());
    typed(&c, "gong");
    let n = c.debug_page_texts().len();
    vk(&c, VK_DOWN);
    assert_eq!(pos(&c), (0, 1), "↓ 是同页下一项；展开的话会是换行 (1, 0)");
    for _ in 1..n {
        vk(&c, VK_DOWN);
    }
    assert_eq!(pos(&c), (1, 0), "越过页尾才回卷到下一页，全程没展开");
}

/// #397 配方：`down = "page_next"`、`up = "page_prev"`（`highlight_keys` 无需改）。
/// ↓ 首按展开（不翻页），之后 ↓↑ 换行、←→ 行内移动、数字键选高亮行。
#[test]
fn grid_recipe_down_expands_then_arrows_navigate() {
    if !data_ready() {
        return;
    }
    let mut cfg = grid_cfg();
    bind(&mut cfg, &[("down", "page_next"), ("up", "page_prev")]);
    let c = coord(cfg);
    typed(&c, "gong");

    vk(&c, VK_DOWN);
    assert_eq!(pos(&c), (0, 0), "↓ 首按只展开");
    vk(&c, VK_RIGHT);
    assert_eq!(pos(&c), (0, 1), "展开后 → 行内右移");
    vk(&c, VK_DOWN);
    assert_eq!(pos(&c), (1, 1), "展开后 ↓ 换行保持列号");
    vk(&c, VK_UP);
    assert_eq!(pos(&c), (0, 1), "↑ 回上一行");
}

/// 【现状·可疑】收起态下配了 `down = page_next` 之后，←→ 仍是编码光标、没有「行内高亮移动」
/// 的默认入口：想要「单行时 ←→ 切高亮、↓ 展开」必须同时绑 `left/right = highlight_*`。
/// 绑齐后：单行 ←→ 切高亮；展开后 ←→ 由网格接管，行为一致（线性移动，越过行尾折行）。
#[test]
fn grid_full_recipe_single_row_then_expand() {
    if !data_ready() {
        return;
    }
    let mut cfg = grid_cfg();
    bind(
        &mut cfg,
        &[
            ("left", "highlight_up"),
            ("right", "highlight_down"),
            ("down", "page_next"),
            ("up", "page_prev"),
        ],
    );
    let c = coord(cfg);
    typed(&c, "gong");

    vk(&c, VK_RIGHT);
    assert_eq!(pos(&c), (0, 1), "单行：→ 切高亮");
    vk(&c, VK_DOWN);
    assert_eq!(pos(&c), (0, 1), "↓ 展开，高亮不动");
    vk(&c, VK_RIGHT);
    assert_eq!(pos(&c), (0, 2), "展开后 → 仍是行内右移");
    vk(&c, VK_DOWN);
    assert_eq!(pos(&c), (1, 2), "展开后 ↓ 换行");
}

/// 展开态网格键先于绑定表：即使 ←→ 被绑成 `caret_left`/`caret_right`（macOS 配方），
/// 展开后仍是网格的线性移动，不动编码光标。（与 `highlight_*` 的线性移动等价，无法靠位置区分，
/// 故用光标动词钉优先级。）
#[test]
fn grid_arrows_take_precedence_over_bound_caret_verbs() {
    if !data_ready() {
        return;
    }
    let mut cfg = grid_cfg();
    bind(
        &mut cfg,
        &[("left", "caret_left"), ("right", "caret_right")],
    );
    let c = coord(cfg);
    typed(&c, "gong");
    let end = c.debug_ui_caret_bytes();
    vk(&c, VK_EQUAL);
    vk(&c, VK_RIGHT);
    assert_eq!(pos(&c), (0, 1), "展开态 → 是网格线性右移");
    vk(&c, VK_LEFT);
    assert_eq!(pos(&c), (0, 0));
    assert_eq!(c.debug_ui_caret_bytes(), end, "编码光标不动");
}

/// 竖排候选窗不展开：翻页键就是翻页（#397 的展开方案只对横排成立）。
#[test]
fn grid_does_not_expand_in_vertical_layout() {
    if !data_ready() {
        return;
    }
    let mut cfg = grid_cfg();
    cfg.ui.candidate.layout = "vertical".into();
    let c = coord(cfg);
    typed(&c, "gong");
    vk(&c, VK_EQUAL);
    assert_eq!(pos(&c), (1, 0), "竖排：= 直接翻页");
    vk(&c, VK_MINUS);
    assert_eq!(pos(&c), (0, 0));
}

/// 展开态 Tab：分类标签不足两个时（或绑别的动作时）不截；这里只钉「Tab 仍是高亮下移＝换行」。
#[test]
fn grid_expanded_tab_is_row_down_without_tabs() {
    if !data_ready() {
        return;
    }
    let mut cfg = grid_cfg();
    cfg.ui.candidate.grid_categories = vec!["all".into()];
    let c = coord(cfg);
    typed(&c, "gong");
    vk(&c, VK_EQUAL);
    vk(&c, VK_TAB);
    assert_eq!(pos(&c), (1, 0), "无分类栏时 Tab = highlight_down = 换行");
}
