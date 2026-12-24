use super::*;
use crate::manager::{MenuCmd, MenuKind};
use std::cell::RefCell;
use std::sync::mpsc::{Receiver, channel};

/// 一条写帧记录：(kind, x, y, w, h)。
type Written = (u32, i32, i32, u32, u32);

/// 记录收到的帧 / 隐藏，可按需让某一级写帧失败。
struct Mock {
    target: bool,
    fail_kind: Option<u32>,
    frames: RefCell<Vec<Written>>,
    hidden: RefCell<Vec<u32>>,
}

impl Mock {
    fn new() -> Self {
        Self {
            target: true,
            fail_kind: None,
            frames: RefCell::new(Vec::new()),
            hidden: RefCell::new(Vec::new()),
        }
    }
}

impl BandPresenter for Mock {
    fn has_target(&self) -> bool {
        self.target
    }
    fn present(&self, kind: u32, f: &BandFrame) -> anyhow::Result<()> {
        if self.fail_kind == Some(kind) {
            anyhow::bail!("写帧失败（测试注入）");
        }
        self.frames
            .borrow_mut()
            .push((kind, f.x, f.y, f.width, f.height));
        Ok(())
    }
    fn hide(&self, kind: u32) {
        self.hidden.borrow_mut().push(kind);
    }
}

fn leaf(label: &str, cmd: MenuCmd) -> MenuItemSpec {
    MenuItemSpec::leaf(label, MenuKind::Command(cmd), true, false)
}

/// 两项顶层菜单，第二项带一个两项的子菜单。
fn items() -> Vec<MenuItemSpec> {
    vec![
        leaf("全角", MenuCmd::ToggleWidth),
        MenuItemSpec::submenu(
            "主题",
            vec![
                leaf("跟随系统", MenuCmd::ReloadConfig),
                leaf("浅色", MenuCmd::OpenSettings),
            ],
        ),
    ]
}

fn host() -> (HostMenu, Receiver<UiEvent>) {
    let (tx, rx) = channel();
    (HostMenu::new(tx).expect("mock 渲染器"), rx)
}

const DOWN: u32 = 0x28;
const RIGHT: u32 = 0x27;
const LEFT: u32 = 0x25;

#[test]
fn show_writes_top_level_frame_at_anchor_then_hide_hides_it() {
    let (mut h, _rx) = host();
    let p = Mock::new();
    assert!(h.show(&p, items(), MenuAnchor::at_point(100, 200)));
    let frames = p.frames.borrow().clone();
    assert_eq!(frames.len(), 1, "只有顶层一级：{frames:?}");
    let (kind, x, y, w, hh) = frames[0];
    assert_eq!(kind, HOST_WINDOW_MENU);
    assert_eq!((x, y), (100, 200), "无投影、无工作区钳制时窗口左上即锚点");
    assert!(w > 0 && hh > 0);

    assert!(h.hide(&p), "收掉的是可见菜单");
    assert_eq!(*p.hidden.borrow(), vec![HOST_WINDOW_MENU]);
    assert!(!h.hide(&p), "再收一次是空操作，不重复通知");
    assert_eq!(p.hidden.borrow().len(), 1);
}

#[test]
fn show_without_band_target_leaves_menu_to_the_caller() {
    let (mut h, _rx) = host();
    let mut p = Mock::new();
    p.target = false;
    assert!(!h.show(&p, items(), MenuAnchor::at_point(10, 10)));
    assert!(!h.is_visible());
    assert!(p.frames.borrow().is_empty());
}

#[test]
fn failed_top_level_write_falls_back_and_leaves_nothing_visible() {
    let (mut h, _rx) = host();
    let mut p = Mock::new();
    p.fail_kind = Some(HOST_WINDOW_MENU);
    assert!(!h.show(&p, items(), MenuAnchor::at_point(10, 10)));
    assert!(!h.is_visible(), "回退后带内菜单不能还挂着，否则键会被它吞");
}

#[test]
fn submenu_gets_its_own_level_and_hides_when_closed() {
    let (mut h, _rx) = host();
    let p = Mock::new();
    assert!(h.show(&p, items(), MenuAnchor::at_point(100, 100)));
    h.key(&p, DOWN);
    h.key(&p, DOWN); // 落在「主题」
    h.key(&p, RIGHT); // 展开子菜单
    let kinds: Vec<u32> = p.frames.borrow().iter().map(|f| f.0).collect();
    assert!(
        kinds.contains(&(HOST_WINDOW_MENU + 1)),
        "子菜单应写到第 1 级窗口：{kinds:?}"
    );
    h.key(&p, LEFT); // 收起子菜单，顶层还在
    assert_eq!(*p.hidden.borrow(), vec![HOST_WINDOW_MENU + 1]);
    assert!(h.is_visible());
}

#[test]
fn unchanged_levels_are_not_rewritten() {
    let (mut h, _rx) = host();
    let p = Mock::new();
    assert!(h.show(&p, items(), MenuAnchor::at_point(100, 100)));
    let n = p.frames.borrow().len();
    h.tick(&p);
    h.tick(&p);
    assert_eq!(p.frames.borrow().len(), n, "没变化的层不重复写帧");
}

#[test]
fn level_failure_below_top_keeps_menu_open() {
    let (mut h, _rx) = host();
    let mut p = Mock::new();
    p.fail_kind = Some(HOST_WINDOW_MENU + 1);
    assert!(h.show(&p, items(), MenuAnchor::at_point(100, 100)));
    h.key(&p, DOWN);
    h.key(&p, DOWN);
    h.key(&p, RIGHT);
    assert!(h.is_visible(), "子菜单级画不出来不收顶层：键盘照常可用");
}
