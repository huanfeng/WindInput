use super::*;
use crate::popup_menu::set_menu_visible;
use std::sync::mpsc::{Receiver, channel};

const DELAY: u64 = 60;

fn mouse(delay_ms: u64) -> (CandidateMouse, Receiver<UiEvent>) {
    set_menu_visible(false);
    let (tx, rx) = channel();
    let r = |x| Rect {
        x,
        y: 0.0,
        w: 10.0,
        h: 10.0,
    };
    let m = CandidateMouse {
        hit_rects: vec![(0, r(0.0)), (1, r(20.0))],
        skin_frame: None,
        skin_decor: Vec::new(),
        skin_click_rects: Vec::new(),
        decor_press: None,
        skin_click: None,
        pass_hwnd: None,
        events: tx,
        last_hover: -1,
        last_cursor: (i32::MIN, i32::MIN),
        engaged: false,
        engage_at: None,
        pending_raw: -1,
        release_at: None,
        engage_delay_ms: delay_ms,
        hwnd: HWND::default(),
        dragging: false,
        pressed: None,
        drag_anchor: (0, 0),
        drag_origin: (0, 0),
        drag_pin: None,
        drag_pin_margin: (0, 0),
        margin: (0, 0, 0, 0),
        double_click: crate::double_click::DoubleClick::new(),
        tip_hold: TipHold::Off,
        tip_released: false,
        tip_for: Rc::new(Cell::new(-1)),
        tip_visible: None,
        ctrl_down: || false,
        follow: None,
    };
    (m, rx)
}

fn lp(x: i32, y: i32) -> LPARAM {
    LPARAM(((y << 16) | x) as isize)
}

fn real_move(m: &mut CandidateMouse, x: i32) {
    m.last_cursor = (i32::MIN, i32::MIN);
    m.on_message(HWND::default(), WM_MOUSEMOVE, WPARAM(0), lp(x, 5));
}

fn right_click(m: &mut CandidateMouse, x: i32) {
    m.on_message(HWND::default(), WM_RBUTTONDOWN, WPARAM(0), lp(x, 5));
}

/// 远在任何延迟之后（但早于「等菜单」的兜底超时）。
fn later() -> Instant {
    Instant::now() + Duration::from_millis(1000)
}

fn hovers(rx: &Receiver<UiEvent>) -> Vec<i32> {
    rx.try_iter()
        .filter_map(|e| match e {
            UiEvent::Hover(i) => Some(i),
            _ => None,
        })
        .collect()
}

fn menu_requests(rx: &Receiver<UiEvent>) -> usize {
    rx.try_iter()
        .filter(|e| {
            matches!(
                e,
                UiEvent::RequestCandidateMenu { .. } | UiEvent::RequestMainMenu(_)
            )
        })
        .count()
}

fn selects(rx: &Receiver<UiEvent>) -> Vec<usize> {
    rx.try_iter()
        .filter_map(|e| match e {
            UiEvent::CandidateSelect(i) => Some(i),
            _ => None,
        })
        .collect()
}

/// 点选在松开时生效（同 macOS / Linux）：按下不选，松开仍在同一项才选，且只选一次。
#[test]
fn candidate_select_fires_on_release_over_same_item() {
    let (mut m, rx) = mouse(DELAY);
    m.on_message(HWND::default(), WM_LBUTTONDOWN, WPARAM(0), lp(5, 5));
    assert!(selects(&rx).is_empty(), "按下就选了");
    m.on_message(HWND::default(), WM_LBUTTONUP, WPARAM(0), lp(6, 5));
    assert_eq!(selects(&rx), vec![0]);
    m.on_message(HWND::default(), WM_LBUTTONUP, WPARAM(0), lp(6, 5));
    assert!(selects(&rx).is_empty(), "一次按下只选一次");
}

/// 按下后移到别的候选 / 空白处松开 = 放弃。
#[test]
fn candidate_select_abandoned_when_released_elsewhere() {
    let (mut m, rx) = mouse(DELAY);
    m.on_message(HWND::default(), WM_LBUTTONDOWN, WPARAM(0), lp(5, 5));
    m.on_message(HWND::default(), WM_LBUTTONUP, WPARAM(0), lp(25, 5));
    m.on_message(HWND::default(), WM_LBUTTONDOWN, WPARAM(0), lp(5, 5));
    m.on_message(HWND::default(), WM_LBUTTONUP, WPARAM(0), lp(500, 5));
    assert!(selects(&rx).is_empty());
    assert!(!m.dragging, "按在候选上不起拖");
}

/// 按住期间候选窗收起（上屏 / Esc / 失焦）：之后的松开不选。
#[test]
fn candidate_select_dropped_when_hidden_while_pressed() {
    let (mut m, rx) = mouse(DELAY);
    m.on_message(HWND::default(), WM_LBUTTONDOWN, WPARAM(0), lp(5, 5));
    m.reset_drag();
    m.on_message(HWND::default(), WM_LBUTTONUP, WPARAM(0), lp(5, 5));
    assert!(selects(&rx).is_empty());
}

/// 已激活、悬停在候选 0 上（UI 画着的悬停也是 0）。
fn engaged_on_first(delay_ms: u64) -> (CandidateMouse, Receiver<UiEvent>) {
    let (mut m, rx) = mouse(delay_ms);
    real_move(&mut m, 5);
    m.flush(later(), -1);
    assert_eq!(hovers(&rx), vec![0]);
    (m, rx)
}

/// 右键时激活延迟还没到期：到期后不能再发 Hover——那正是「气泡在菜单弹出后冒出来、
/// 叠在菜单上」的来路。
#[test]
fn right_click_cancels_pending_engage() {
    let (mut m, rx) = mouse(DELAY);
    real_move(&mut m, 5);
    assert!(m.engage_at.is_some(), "首次真实移动武装闸门");
    right_click(&mut m, 5);
    m.flush(later(), -1);
    assert!(m.tip_hold.active());
    assert!(m.engage_at.is_none());
    assert!(hovers(&rx).is_empty(), "闸门已撤，不应再发悬停");
}

/// 审查探针（H1）：右键 → 菜单可见之前鼠标动了 → 菜单可见 → 到期。整段都不得发 Hover。
/// 右键到菜单可见之间「菜单开着」还是 false，只靠它挡闸门时这里会漏。
fn probe_right_move_menu_flush(delay_ms: u64) {
    let (mut m, rx) = engaged_on_first(delay_ms);
    right_click(&mut m, 5);
    real_move(&mut m, 25);
    m.flush(later(), 0);
    assert!(hovers(&rx).is_empty(), "等菜单阶段不得发悬停");
    set_menu_visible(true);
    m.flush(later(), 0);
    real_move(&mut m, 6);
    m.flush(later(), 0);
    assert_eq!(m.tip_hold, TipHold::InMenu);
    assert!(m.engage_at.is_none(), "菜单中不武装");
    assert!(hovers(&rx).is_empty(), "菜单中不得发悬停");
}

#[test]
fn move_before_menu_shows_does_not_rearm() {
    probe_right_move_menu_flush(DELAY);
}

/// `ui.tooltip.delay=0`：闸门一武装就到期，没有「等菜单」阶段时气泡会抢在菜单之前出来。
#[test]
fn move_before_menu_shows_does_not_rearm_with_zero_delay() {
    probe_right_move_menu_flush(0);
}

/// 菜单关闭后要重新移动、再走一次延迟才解除；UI 画着的悬停就是光标下的目标时由窗口
/// 本地补显示（不发 Hover，协调器不会因同值重绘）。
#[test]
fn release_after_fresh_engage_same_target() {
    let (mut m, rx) = engaged_on_first(DELAY);
    right_click(&mut m, 5);
    set_menu_visible(true);
    m.flush(Instant::now(), 0);
    set_menu_visible(false);
    m.flush(later(), 0);
    assert_eq!(m.tip_hold, TipHold::AwaitMove, "菜单一关、鼠标没动：仍压着");
    real_move(&mut m, 6);
    let armed = m.release_at.expect("真实移动武装解除时刻");
    m.flush(armed - Duration::from_millis(1), 0);
    assert!(m.tip_hold.active(), "延迟没走完不解除");
    m.flush(armed, 0);
    assert_eq!(m.tip_hold, TipHold::Off);
    assert!(m.tip_released, "UI 画着的就是它，须本地补显示");
    assert!(hovers(&rx).is_empty());
}

/// 解除时目标变了：发 Hover，由协调器重绘带出气泡。
#[test]
fn release_after_fresh_engage_new_target() {
    let (mut m, rx) = engaged_on_first(DELAY);
    right_click(&mut m, 5);
    m.flush(later(), 0);
    real_move(&mut m, 25);
    // 没有菜单出现：等兜底超时后才算关闭。
    m.flush(Instant::now() + HOLD_MENU_TIMEOUT * 2, 0);
    real_move(&mut m, 26);
    m.flush(Instant::now() + HOLD_MENU_TIMEOUT * 3, 0);
    assert_eq!(m.tip_hold, TipHold::Off);
    assert!(!m.tip_released);
    assert_eq!(
        hovers(&rx).last(),
        Some(&1),
        "菜单关后高亮已即时跟随，解除时再确认一次"
    );
}

/// 已激活的窗口：右键菜单关闭后高亮立刻跟随光标（不等解除延迟），只有气泡还压着。
#[test]
fn highlight_follows_at_once_after_menu_closes() {
    let (mut m, rx) = engaged_on_first(DELAY);
    right_click(&mut m, 5);
    set_menu_visible(true);
    m.flush(Instant::now(), 0);
    real_move(&mut m, 25);
    assert!(
        hovers(&rx).is_empty(),
        "菜单开着，高亮是菜单的作用对象，不动"
    );
    set_menu_visible(false);
    real_move(&mut m, 26);
    assert_eq!(hovers(&rx), vec![1], "菜单关后立即切高亮");
    assert!(m.tip_hold.active(), "气泡仍压着，等延迟");
}

/// M1：压制期间候选重绘过、协调器把悬停清成 -1（UI 画的是 -1），而 `last_hover` 还是 0。
/// 解除时回到同一候选，必须发 Hover(0)——按 `last_hover` 判会以为「没变」，气泡不再回来。
#[test]
fn release_after_repaint_resends_hover() {
    let (mut m, rx) = engaged_on_first(DELAY);
    right_click(&mut m, 5);
    set_menu_visible(true);
    m.flush(Instant::now(), 0);
    set_menu_visible(false);
    real_move(&mut m, 6);
    m.flush(later(), -1);
    assert_eq!(m.tip_hold, TipHold::Off);
    assert!(!m.tip_released);
    assert_eq!(hovers(&rx), vec![0]);
}

/// 兜底超时：请求被丢、菜单始终没出现，压制不能永久持续。
#[test]
fn await_menu_times_out_to_await_move() {
    let (mut m, _rx) = mouse(DELAY);
    right_click(&mut m, 5);
    let TipHold::AwaitMenu { until } = m.tip_hold else {
        panic!("右键后应在等菜单：{:?}", m.tip_hold);
    };
    m.flush(until - Duration::from_millis(1), -1);
    assert!(m.tip_hold.blocks_gate());
    m.flush(until, -1);
    assert_eq!(m.tip_hold, TipHold::AwaitMove);
}

/// 迟到的菜单（超时之后才出现）照样压住，已武装的闸门作废。
#[test]
fn late_menu_reenters_in_menu() {
    let (mut m, rx) = mouse(DELAY);
    right_click(&mut m, 5);
    m.flush(Instant::now() + HOLD_MENU_TIMEOUT * 2, -1);
    real_move(&mut m, 6);
    assert!(m.engage_at.is_some());
    set_menu_visible(true);
    m.flush(Instant::now() + HOLD_MENU_TIMEOUT * 3, -1);
    assert_eq!(m.tip_hold, TipHold::InMenu);
    assert!(m.engage_at.is_none());
    assert!(hovers(&rx).is_empty());
}

/// 菜单开着时候选窗自己收到的右键不理：这次按下由菜单轮询合成，两路都认会请求两遍。
#[test]
fn own_right_click_ignored_while_menu_visible() {
    let (mut m, rx) = mouse(DELAY);
    set_menu_visible(true);
    right_click(&mut m, 5);
    assert_eq!(menu_requests(&rx), 0);
    assert!(!m.tip_hold.active());
}

/// 「等菜单」阶段自己的右键不理：合成那一路已发出请求、菜单还没出现（轮询已把旧菜单
/// 收起，看不出「开着」），同一次右键的真实消息随后才到——不挡就请求两遍、菜单重弹。
/// 超时转入「等重新移动」后恢复。
#[test]
fn own_right_click_ignored_while_awaiting_menu() {
    let (mut m, rx) = mouse(DELAY);
    m.right_click(5.0, 5.0, (5, 5));
    assert_eq!(menu_requests(&rx), 1);
    right_click(&mut m, 5);
    assert_eq!(menu_requests(&rx), 0, "请求在途不得重发");
    m.flush(Instant::now() + HOLD_MENU_TIMEOUT * 2, -1);
    right_click(&mut m, 5);
    assert_eq!(menu_requests(&rx), 1, "超时后恢复");
}

/// 组合结束 / 窗口重新出现：压制随悬停状态一并清掉，不带进下一轮。
#[test]
fn reset_hover_clears_hold() {
    let (mut m, _rx) = mouse(DELAY);
    right_click(&mut m, 5);
    m.reset_hover();
    assert_eq!(m.tip_hold, TipHold::Off);
    assert!(!m.tip_released);
}

// ---- 窗口层：气泡真的被收起 / 补回（M2），菜单外右键合成（L1） ----

fn doc() -> wind_ui_types::TooltipDoc {
    wind_ui_types::TooltipDoc {
        sections: vec![wind_ui_types::TooltipSection {
            title: None,
            inline: false,
            lines: vec![wind_ui_types::TooltipLine {
                text: "nǐ".into(),
                raw: 0,
            }],
        }],
    }
}

/// 候选窗（mock）：两个带气泡的候选，UI 悬停在候选 0 上，气泡已显示。
fn window() -> (CandidateWindow, Receiver<UiEvent>) {
    set_menu_visible(false);
    let (tx, rx) = channel();
    let mut w = CandidateWindow::new(CandidateWindowConfig::default(), tx).unwrap();
    let item = |t: &str| CandidateItem {
        text_styled: Default::default(),
        text: t.into(),
        code: String::new(),
        label: String::new(),
        tooltip: std::sync::Arc::new(doc()),
        comment: Default::default(),
        comment_above: Default::default(),
        no_index: false,
    };
    w.candidates = vec![item("你"), item("拟")];
    let r = |x| Rect {
        x,
        y: 0.0,
        w: 10.0,
        h: 10.0,
    };
    w.hit_rects = vec![(0, r(0.0)), (1, r(20.0))];
    w.mouse.borrow_mut().hit_rects = w.hit_rects.clone();
    w.hover = 0;
    w.visible = true;
    w.update_tooltip(0, 0);
    assert!(tip_shown(&w), "前提：气泡已显示");
    (w, rx)
}

fn tip_shown(w: &CandidateWindow) -> bool {
    w.tooltip.as_ref().is_some_and(|t| t.shown())
}

/// 右键当轮 tick 就收起已显示的气泡；压制期间重绘不再弹出；解除后补回。
#[test]
fn hold_hides_tip_and_repaint_keeps_it_hidden() {
    let (mut w, _rx) = window();
    w.mouse.borrow_mut().right_click(5.0, 5.0, (5, 5));
    w.tick();
    assert!(!tip_shown(&w), "右键后气泡须收起");
    w.update_tooltip(0, 0);
    assert!(!tip_shown(&w), "压制期间重绘不得弹出气泡");
    // 菜单出现又关闭，随后重新移动、走完延迟。
    set_menu_visible(true);
    w.tick();
    set_menu_visible(false);
    w.tick();
    {
        let mut m = w.mouse.borrow_mut();
        m.engage_delay_ms = 0;
        real_move(&mut m, 6);
    }
    w.tick();
    assert!(tip_shown(&w), "解除后同一候选的气泡须补回");
}

/// L1：菜单开着时在候选窗上右键（候选窗收不到，由菜单轮询转来）→ 关旧开新。
#[test]
fn outside_right_press_on_candidate_window_reopens_menu() {
    let (mut w, rx) = window();
    w.window_at = |_, _, _| true;
    w.menu_outside_press(25, 5, true);
    let evs: Vec<UiEvent> = rx.try_iter().collect();
    assert!(
        evs.iter()
            .any(|e| matches!(e, UiEvent::RequestCandidateMenu { page_local: 1, .. })),
        "命中候选 1 应请求其词条菜单：{evs:?}"
    );
    assert!(w.mouse.borrow().tip_hold.active(), "合成右键同样压住气泡");
    // 左键：只关菜单。
    w.menu_outside_press(25, 5, false);
    assert_eq!(menu_requests(&rx), 0);
}

/// 右键落在候选窗外（且不在气泡上）：不合成。
#[test]
fn outside_right_press_elsewhere_is_ignored() {
    let (mut w, rx) = window();
    w.window_at = |_, _, _| false;
    w.menu_outside_press(25, 5, true);
    assert_eq!(menu_requests(&rx), 0);
}

// ---- 悬停即时跟随与 Ctrl 固定气泡 ----

/// 已激活、悬停在候选 0 上且气泡跟着它。
fn engaged_on_0() -> (CandidateMouse, Receiver<UiEvent>) {
    let (mut m, rx) = mouse(0);
    m.engaged = true;
    m.last_hover = 0;
    m.tip_for.set(0);
    m.tip_visible = Some(Rc::new(Cell::new(true)));
    (m, rx)
}

/// 已激活后高亮 / 气泡即时跟随：穿过空隙、擦过邻居都不延后。
#[test]
fn hover_follows_without_grace() {
    let (mut m, rx) = engaged_on_0();
    real_move(&mut m, 15);
    assert_eq!(hovers(&rx), vec![-1], "移到空隙立刻清悬停");
    real_move(&mut m, 25);
    assert_eq!(hovers(&rx), vec![1], "移到邻居立刻切");
}

/// 按住 Ctrl：气泡显示着时悬停固定在原候选，鼠标可以穿过别的候选；松开后照常跟随。
#[test]
fn ctrl_pins_hover_while_tip_is_up() {
    let (mut m, rx) = engaged_on_0();
    m.ctrl_down = || true;
    real_move(&mut m, 15);
    real_move(&mut m, 25);
    assert!(hovers(&rx).is_empty(), "固定期间不发悬停变化");
    assert_eq!(m.last_hover, 0);
    m.ctrl_down = || false;
    real_move(&mut m, 26);
    assert_eq!(hovers(&rx), vec![1], "松开 Ctrl 后恢复跟随");
}

/// 没有气泡可固定（没显示 / 没跟着任何候选）：Ctrl 不影响悬停。
#[test]
fn ctrl_without_tip_does_not_pin() {
    let (mut m, rx) = engaged_on_0();
    m.ctrl_down = || true;
    m.tip_visible = Some(Rc::new(Cell::new(false)));
    real_move(&mut m, 25);
    assert_eq!(hovers(&rx), vec![1], "气泡已收起");
    let (mut m, rx) = engaged_on_0();
    m.ctrl_down = || true;
    m.tip_for.set(-1);
    real_move(&mut m, 25);
    assert_eq!(hovers(&rx), vec![1], "气泡没跟着候选");
}

fn with_pager(m: &mut CandidateMouse) {
    m.hit_rects.push((
        TAG_PAGE_NEXT,
        Rect {
            x: 40.0,
            y: 0.0,
            w: 10.0,
            h: 10.0,
        },
    ));
}

/// 右键翻页箭头：与空白处一样弹主菜单（箭头的命中 tag 是 100001，不能当候选下标）。
#[test]
fn right_click_on_pager_opens_main_menu() {
    let (mut m, rx) = mouse(DELAY);
    with_pager(&mut m);
    right_click(&mut m, 45);
    let evs: Vec<UiEvent> = rx.try_iter().collect();
    assert!(
        matches!(evs.as_slice(), [UiEvent::RequestMainMenu(_)]),
        "{evs:?}"
    );
}

/// 点翻页箭头走 `PageClick`（与滚轮的 `Page` 区分：点击才收起展开态、才让光标跟随）。
#[test]
fn pager_click_sends_page_click() {
    let (mut m, rx) = mouse(DELAY);
    with_pager(&mut m);
    m.on_message(HWND::default(), WM_LBUTTONDOWN, WPARAM(0), lp(45, 5));
    m.on_message(HWND::default(), WM_LBUTTONUP, WPARAM(0), lp(45, 5));
    let evs: Vec<UiEvent> = rx.try_iter().collect();
    assert!(matches!(evs.as_slice(), [UiEvent::PageClick(1)]), "{evs:?}");
    assert!(!m.dragging, "按在翻页箭头上不起拖");
}

/// Esc / 上屏 / 失焦（候选窗收起）：光标就停在气泡上、跟踪挂着，气泡也得收；待发的
/// 悬停与「气泡跟着谁」一并清掉。
#[test]
fn candidate_hide_force_hides_tip_under_cursor() {
    let (mut w, _rx) = window();
    {
        let t = w.tooltip_mut().unwrap();
        t.stub_on_tip(true);
        t.simulate_move();
    }
    w.hide();
    assert!(!tip_shown(&w), "候选窗收起，气泡不得残留");
    assert_eq!(w.tip_for.get(), -1);
}

/// 悬停变成「无」（协调器重绘）：`tip_for` 随之清掉，Ctrl 也就无气泡可固定。
#[test]
fn tip_for_clears_when_tip_goes_away() {
    let (mut w, _rx) = window();
    w.hover = -1;
    w.update_tooltip(0, 0);
    assert_eq!(w.tip_for.get(), -1);
}
