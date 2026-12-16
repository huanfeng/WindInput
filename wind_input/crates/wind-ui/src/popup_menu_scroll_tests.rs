use super::*;
use std::sync::mpsc::channel;

fn leaf(label: &str) -> MenuItemSpec {
    MenuItemSpec::leaf(label, MenuKind::Copy, true, false)
}

fn sub(label: &str, children: Vec<MenuItemSpec>) -> MenuItemSpec {
    let mut it = MenuItemSpec::leaf(label, MenuKind::Submenu, true, false);
    it.children = children;
    it
}

fn rect(y: f32, h: f32) -> Rect {
    Rect {
        x: 0.0,
        y,
        w: 100.0,
        h,
    }
}

// —— 视窗规划（纯逻辑）——

/// 装得下或取不到工作区时不滚：照常排出全部条目，没有箭头。
#[test]
fn plan_none_when_content_fits_or_unbounded() {
    let rows = [20.0; 5];
    assert_eq!(plan_scroll(&rows, 8.0, 10.0, Some(108.0), 0, None), None);
    assert_eq!(plan_scroll(&rows, 8.0, 10.0, None, 0, None), None);
}

/// 超高时行区 = 上限 − 固定部分 − 两条箭头，从首行起装满为止；`max_first` 让末行恰好贴底。
#[test]
fn plan_limits_rows_to_available_height() {
    let rows = [20.0; 10];
    // 行区 108 − 8 − 20 = 80 → 4 行。
    let v = plan_scroll(&rows, 8.0, 10.0, Some(108.0), 0, None).expect("超高要滚");
    assert_eq!((v.first, v.end, v.max_first), (0, 4, 6));
    assert_eq!(v.avail, 80.0);
}

/// 越界的首行（条目变少 / 换屏变矮后沿用旧值）夹回上限，末行之后不留空。
#[test]
fn plan_clamps_first_to_max() {
    let rows = [20.0; 10];
    let v = plan_scroll(&rows, 8.0, 10.0, Some(108.0), 99, None).unwrap();
    assert_eq!((v.first, v.end), (6, 10));
}

/// 键盘高亮落到视窗下方：滚到它恰好是末行；落到上方：滚到它是首行；已可见则不动。
#[test]
fn plan_reveals_selected_row() {
    let rows = [20.0; 10];
    let below = plan_scroll(&rows, 8.0, 10.0, Some(108.0), 0, Some(7)).unwrap();
    assert_eq!((below.first, below.end), (4, 8));
    let above = plan_scroll(&rows, 8.0, 10.0, Some(108.0), 6, Some(2)).unwrap();
    assert_eq!((above.first, above.end), (2, 6));
    let inside = plan_scroll(&rows, 8.0, 10.0, Some(108.0), 3, Some(5)).unwrap();
    assert_eq!((inside.first, inside.end), (3, 7));
}

/// 行高不一（分隔线矮）时按实际高度装行，不按行数。
#[test]
fn plan_counts_real_row_heights() {
    let rows = [20.0, 7.0, 20.0, 20.0, 7.0, 20.0, 20.0];
    // 行区 47：20 + 7 + 20 = 47 装得下第 0..3 行，再加 20 就超。
    let v = plan_scroll(&rows, 0.0, 0.0, Some(47.0), 0, None).unwrap();
    assert_eq!((v.first, v.end), (0, 3));
    // 末尾倒着装：20 + 20 + 7 = 47 → max_first = 4。
    assert_eq!(v.max_first, 4);
}

/// 工作区比一行还矮：至少排一行（宁可溢出），不能排出空面板。
#[test]
fn plan_keeps_at_least_one_row() {
    let rows = [20.0; 3];
    let v = plan_scroll(&rows, 0.0, 10.0, Some(25.0), 1, None).unwrap();
    assert_eq!((v.first, v.end), (1, 2));
}

/// 箭头行的视图标签读回成 `SCROLL_*`，条目标签原样：错了的话箭头命中会被当成条目下标。
#[test]
fn hit_row_maps_arrow_tags() {
    assert_eq!(hit_row(SCROLL_UP_TAG), SCROLL_UP);
    assert_eq!(hit_row(SCROLL_DOWN_TAG), SCROLL_DOWN);
    assert_eq!(hit_row(7), 7);
}

// —— 视图产物 ——

/// 超高时面板高恰为上限，只排视窗内的条目，上下各一条箭头；宽度按全部条目算（滚动时不变宽）。
#[test]
fn build_view_clips_to_max_height_with_arrows() {
    let (tx, _rx) = channel();
    let m = PopupMenu::new(tx).expect("mock 菜单");
    let mut items: Vec<_> = (0..50).map(|i| leaf(&format!("主题{i}"))).collect();
    items[49] = leaf("一个特别特别特别长的主题名字");

    let full = m.build_view(&items, NONE_SEL, 0, None, None);
    assert!(full.scroll.is_none());
    assert!(full.height > 300, "夹具要超过上限");

    let b = m.build_view(&items, NONE_SEL, 0, None, Some(300.0));
    let v = b.scroll.expect("超高要滚");
    assert_eq!(b.height, 300);
    assert_eq!(b.width, full.width, "滚出视窗的长条目也要撑宽面板");
    let rows: Vec<usize> = b.hits.iter().map(|(r, _)| *r).collect();
    assert!(rows.contains(&SCROLL_UP) && rows.contains(&SCROLL_DOWN));
    let item_rows: Vec<usize> = rows.into_iter().filter(|r| *r < items.len()).collect();
    assert_eq!(item_rows, (v.first..v.end).collect::<Vec<_>>());
    assert!(
        b.hits.iter().all(|(_, r)| r.y + r.h <= 300.0 + 0.5),
        "命中矩形不能落到面板外"
    );
}

/// 滚到中段时视窗随首行走，下箭头仍贴底（面板高不随滚动变）。
#[test]
fn build_view_scrolled_keeps_height_and_window() {
    let (tx, _rx) = channel();
    let m = PopupMenu::new(tx).expect("mock 菜单");
    let items: Vec<_> = (0..50).map(|i| leaf(&format!("t{i}"))).collect();
    let b = m.build_view(&items, NONE_SEL, 20, None, Some(300.0));
    let v = b.scroll.unwrap();
    assert_eq!(v.first, 20);
    assert_eq!(b.height, 300);
    let down = b.hits.iter().find(|(r, _)| *r == SCROLL_DOWN).unwrap().1;
    let first_item = b.hits.iter().find(|(r, _)| *r == 20).unwrap().1;
    let up = b.hits.iter().find(|(r, _)| *r == SCROLL_UP).unwrap().1;
    assert!(up.y < first_item.y && first_item.y < down.y);
}

// —— 滚动状态的驱动 ——

/// 一层 30 行、视窗可滚到 20，挂着一层子菜单；面板 (0,0) 100x200，箭头在顶 / 底。
fn scrollable_state() -> (MenuState, std::sync::mpsc::Receiver<UiEvent>) {
    let (tx, rx) = channel();
    let mut items: Vec<_> = (0..30).map(|i| leaf(&format!("t{i}"))).collect();
    items[0] = sub("s", vec![leaf("c")]);
    let mut lv0 = Level::new(items, 0);
    lv0.origin = (0, 0);
    lv0.size = (100, 200);
    lv0.scroll_max = 20;
    lv0.item_rects = vec![
        (SCROLL_UP, rect(0.0, 10.0)),
        (SCROLL_DOWN, rect(190.0, 10.0)),
    ];
    lv0.item_rects
        .extend((0..9).map(|i| (i, rect(10.0 + 20.0 * i as f32, 20.0))));
    let mut lv1 = Level::new(vec![leaf("c")], NONE_SEL);
    lv1.origin = (300, 0);
    lv1.size = (100, 40);
    let st = MenuState {
        levels: vec![lv0, lv1],
        capture_origin: (500, 500),
        dirty: false,
        closed: false,
        events: tx,
        scroll: PointerScroll::default(),
    };
    (st, rx)
}

fn wheel_msg(st: &mut MenuState, sx: i32, sy: i32, delta: i16) {
    let lparam = LPARAM((((sy & 0xFFFF) << 16) | (sx & 0xFFFF)) as isize);
    let wparam = WPARAM(((delta as u16 as usize) << 16) as _);
    st.on_message(HWND::default(), WM_MOUSEWHEEL, wparam, lparam);
}

/// 一格滚轮（向下）滚 3 行，收起贴在旧行上的子菜单、灭掉高亮，并要求重排后按指针重算悬停。
/// `capture_origin` 故意非零：滚轮的 lparam 是屏幕坐标，误经 `screen()` 平移就落到面板外。
#[test]
fn wheel_scrolls_level_under_pointer() {
    let (mut st, _rx) = scrollable_state();
    wheel_msg(&mut st, 50, 100, -120);
    assert_eq!(st.levels[0].scroll, 3);
    assert_eq!(st.levels.len(), 1, "子菜单贴着的行挪走了，要收起");
    assert_eq!(st.levels[0].selected, NONE_SEL);
    assert!(st.dirty && st.scroll.rehover);
    assert_eq!(st.scroll.last_pointer, Some((50, 100)));
}

/// 高精度滚轮的小 delta 攒够一行才滚；向上滚到头、向下滚到 `scroll_max` 都停住。
#[test]
fn wheel_accumulates_and_clamps() {
    let (mut st, _rx) = scrollable_state();
    wheel_msg(&mut st, 50, 100, -30);
    assert_eq!(st.levels[0].scroll, 0);
    wheel_msg(&mut st, 50, 100, -30);
    assert_eq!(st.levels[0].scroll, 1, "两次 30 攒过 40 才滚一行");
    wheel_msg(&mut st, 50, 100, 1200);
    assert_eq!(st.levels[0].scroll, 0);
    wheel_msg(&mut st, 50, 100, -1200);
    assert_eq!(st.levels[0].scroll, 20);
}

/// 菜单外滚轮什么都不做；不可滚的层（`scroll_max` = 0）也不动、不触发重绘。
#[test]
fn wheel_ignored_outside_or_on_unscrollable_level() {
    let (mut st, _rx) = scrollable_state();
    wheel_msg(&mut st, 1000, 1000, -120);
    assert_eq!(st.levels[0].scroll, 0);
    wheel_msg(&mut st, 350, 20, -120);
    assert_eq!(st.levels[1].scroll, 0);
    assert!(!st.dirty);
    assert_eq!(st.levels.len(), 2);
}

/// 指针停到下箭头：立即滚一行、收起子菜单；到期再滚一行；移开即停。
#[test]
fn hovering_arrow_scrolls_continuously_until_left() {
    let (mut st, _rx) = scrollable_state();
    st.pointer_move(50, 195);
    assert_eq!(st.levels[0].scroll, 1);
    assert_eq!(st.levels.len(), 1);
    assert_eq!(
        st.levels[0].selected, NONE_SEL,
        "箭头不是条目，不该留着高亮"
    );
    // 同一箭头上挪动不重复起步。
    st.pointer_move(51, 196);
    assert_eq!(st.levels[0].scroll, 1);
    let due = st.arrow_deadline().expect("停在箭头上要登记下一步");
    st.step_arrow_scroll(due);
    assert_eq!(st.levels[0].scroll, 2);
    st.pointer_move(50, 50);
    assert_eq!(st.arrow_deadline(), None);
    st.step_arrow_scroll(due + ARROW_SCROLL_REPEAT * 10);
    assert_eq!(st.levels[0].scroll, 2);
}

/// 点箭头也滚一行（宿主形态没有滚轮时的兜底）；不是点选，不发菜单动作。
#[test]
fn clicking_arrow_scrolls_without_action() {
    let (mut st, rx) = scrollable_state();
    st.levels[0].scroll = 5;
    st.pointer_left_press(50, 5);
    assert_eq!(st.levels[0].scroll, 4);
    assert!(!st.closed);
    assert!(rx.try_recv().is_err());
}

/// 键盘移动高亮要求下次重排把它滚进视窗（视窗计算本身见 `plan_reveals_selected_row`）。
#[test]
fn keyboard_move_requests_reveal() {
    let (mut st, _rx) = scrollable_state();
    st.levels.truncate(1);
    st.key_up();
    assert_eq!(st.levels[0].selected, 29, "从首项向上回绕到末项");
    assert!(st.levels[0].reveal);
}

/// 外部宿主报来的滚轮与 `WM_MOUSEWHEEL` 同一条路：一格 3 行、小 delta 攒够一行才滚、菜单外不动。
#[test]
fn host_wheel_event_drives_the_same_scroll() {
    use crate::manager::MenuPointerEvent as E;
    let (tx, _rx) = channel();
    let mut m = PopupMenu::new_host(tx).expect("无头菜单");
    let (st, _rx2) = scrollable_state();
    *m.state.borrow_mut() = st;
    m.apply_pointer(E::Wheel(-120), 50, 100);
    assert_eq!(m.state.borrow().levels[0].scroll, 3);
    assert!(
        m.state.borrow().scroll.rehover,
        "滚完要按指针原位置重算悬停"
    );
    m.apply_pointer(E::Wheel(-20), 50, 100);
    m.apply_pointer(E::Wheel(-20), 50, 100);
    assert_eq!(m.state.borrow().levels[0].scroll, 4, "触摸板小 delta 累积");
    m.apply_pointer(E::Wheel(120), 1000, 1000);
    assert_eq!(m.state.borrow().levels[0].scroll, 4);
}

/// 宿主报来的 delta 是 i32 原值：极端值只把视窗夹到头，不溢出。
#[test]
fn wheel_saturates_on_extreme_delta() {
    let (mut st, _rx) = scrollable_state();
    st.wheel(50, 100, i32::MIN);
    assert_eq!(st.levels[0].scroll, 20);
    st.wheel(50, 100, i32::MIN);
    assert_eq!(st.levels[0].scroll, 20);
    st.wheel(50, 100, i32::MAX);
    assert_eq!(st.levels[0].scroll, 0);
}
