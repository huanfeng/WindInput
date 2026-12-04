//! HostRender（Windows）的带内自绘菜单：主菜单 / 候选右键菜单等。
//!
//! 受限宿主（开始菜单搜索 `SearchHost.exe` 等）里，本进程的普通菜单窗口压不过宿主的 band，
//! 弹出来是看不见的。做法与 Linux / macOS 的 [`crate::menu_host`] 同构：
//!
//! - **出**：复用 [`PopupMenu`] 的整套（级联状态机、主题、定位、命中测试、增量重绘），只是窗口是
//!   无头的（[`PopupMenu::new_host`]）；各级像素写进 HostRender 的菜单窗口 SHM（`HOST_WINDOW_MENU + 级`），
//!   由 DLL 在宿主 band 里贴图。落位在这边算完，DLL 原样摆放。
//! - **进**：DLL 的菜单窗口不转发鼠标；本进程轮询光标与按键状态（[`PopupMenu::tick`]）。
//!   键盘照旧经协调器 `forward_menu_key` 转发 `MenuKey`。
//!
//! 写帧失败（SHM 放不下 / 宿主没了）时 [`HostMenu::show`] 返回 `false`，调用方回退本地菜单窗口，
//! 同候选窗「写帧失败必须回退」的约定。

// 呈现端的实现只在 Windows 上有；其它平台只有测试里的 mock 用它。
#![cfg_attr(not(windows), allow(dead_code))]

use wind_ipc::protocol::{HOST_MENU_LEVELS, HOST_WINDOW_MENU};

use crate::manager::{MenuAnchor, MenuItemSpec, UiEvent};
use crate::popup_menu::{LevelKey, PopupMenu};

/// 一级菜单的一帧：窗口左上（屏幕坐标，含软投影扩边）+ 尺寸 + BGRA 像素。
pub(crate) struct BandFrame<'a> {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub bgra: &'a [u8],
    pub software_shadow: bool,
}

/// 带内窗口的呈现端：把一帧写进某一层窗口 / 把它隐藏。`HostRenderManager` 是 Windows 上的实现。
pub(crate) trait BandPresenter {
    /// 当前有没有带内目标（焦点在白名单宿主里且已握手）。没有就不该走带内菜单。
    fn has_target(&self) -> bool;
    fn present(&self, kind: u32, frame: &BandFrame) -> anyhow::Result<()>;
    fn hide(&self, kind: u32);
}

#[cfg(windows)]
impl BandPresenter for wind_bridge::host_render_windows::HostRenderManager {
    fn has_target(&self) -> bool {
        self.active_target().is_some()
    }

    fn present(&self, kind: u32, f: &BandFrame) -> anyhow::Result<()> {
        use wind_bridge::shared_render_frame::FrameParams;
        let target = self
            .active_target()
            .ok_or_else(|| anyhow::anyhow!("没有带内目标"))?;
        let params = FrameParams {
            sequence: 0,
            x: f.x,
            y: f.y,
            width: f.width,
            height: f.height,
            bgra: f.bgra,
            rects: &[],
            rendered_hover_index: -1,
            target_instance_id: 0,
            software_shadow: f.software_shadow,
            pass: None,
        };
        self.write_frame_for_kind(kind, &target, &params)
    }

    fn hide(&self, kind: u32) {
        self.hide_kind(kind);
    }
}

pub(crate) struct HostMenu {
    menu: PopupMenu,
    /// 各级上次推给宿主的内容（`None` = 该级没在显示）。
    pushed: Vec<Option<LevelKey>>,
}

impl HostMenu {
    pub(crate) fn new(events: std::sync::mpsc::Sender<UiEvent>) -> Option<Self> {
        match PopupMenu::new_host(events) {
            Ok(menu) => Some(Self {
                menu,
                pushed: vec![None; HOST_MENU_LEVELS],
            }),
            Err(e) => {
                tracing::warn!("带内菜单渲染器创建失败: {e}");
                None
            }
        }
    }

    pub(crate) fn is_visible(&self) -> bool {
        self.menu.is_visible()
    }

    pub(crate) fn set_theme(&mut self, p: &dyn BandPresenter, t: &wind_theme::Resolved) {
        self.menu.set_theme(t);
        self.menu.repaint();
        self.sync(p);
    }

    /// 弹出菜单。返回 `false` = 没弹出来（没有带内目标 / 顶层帧写不进），调用方回退本地菜单。
    pub(crate) fn show(
        &mut self,
        p: &dyn BandPresenter,
        items: Vec<MenuItemSpec>,
        anchor: MenuAnchor,
    ) -> bool {
        if items.is_empty() || !p.has_target() {
            return false;
        }
        self.menu.show(items, anchor);
        if !self.menu.is_visible() {
            return false;
        }
        if self.sync(p) {
            return true;
        }
        // 顶层推不出去：屏上根本没有菜单，收掉并交回调用方回退。
        tracing::warn!("带内菜单顶层写帧失败，回退本地菜单");
        self.menu.hide();
        self.sync(p);
        false
    }

    pub(crate) fn key(&mut self, p: &dyn BandPresenter, vk: u32) {
        self.menu.on_key(vk);
        self.sync(p);
    }

    /// 推进菜单（轮询指针 / 脏重绘 / 关闭），把变化的层推给宿主。
    pub(crate) fn tick(&mut self, p: &dyn BandPresenter) {
        self.menu.tick();
        self.sync(p);
    }

    pub(crate) fn next_deadline(&self, now: std::time::Instant) -> Option<std::time::Instant> {
        self.menu.next_deadline(now)
    }

    /// 收菜单。返回收掉的是不是一个可见菜单（调用方据此通知气泡，见 `hide_popup_menu`）。
    pub(crate) fn hide(&mut self, p: &dyn BandPresenter) -> bool {
        let was_visible = self.menu.is_visible();
        self.menu.hide();
        self.sync(p);
        was_visible
    }

    /// 各级的当前帧与上次推过的比对：变了的写帧，消失的隐藏。返回 `false` = 第 0 级有内容却没推出去。
    fn sync(&mut self, p: &dyn BandPresenter) -> bool {
        let frames = self.menu.level_frames();
        let mut top_ok = true;
        for (k, pushed) in self.pushed.iter_mut().enumerate() {
            let kind = HOST_WINDOW_MENU + k as u32;
            match frames.get(k) {
                Some(f) => {
                    if pushed.as_ref() == Some(&f.key) {
                        continue;
                    }
                    let (x, y, w, h) = f.geom;
                    let bytes = (w as usize) * (h as usize) * 4;
                    if bytes == 0 || f.buf.len() < bytes {
                        tracing::warn!("菜单第 {k} 级位图 {w}x{h} 无效，丢弃");
                        top_ok &= k != 0;
                        continue;
                    }
                    let params = BandFrame {
                        x,
                        y,
                        width: w,
                        height: h,
                        bgra: &f.buf[..bytes],
                        software_shadow: f.software_shadow,
                    };
                    match p.present(kind, &params) {
                        Ok(()) => *pushed = Some(f.key.clone()),
                        Err(e) => {
                            tracing::warn!("带内菜单第 {k} 级写帧失败: {e:#}");
                            top_ok &= k != 0;
                        }
                    }
                }
                None => {
                    if pushed.take().is_some() {
                        p.hide(kind);
                    }
                }
            }
        }
        top_ok
    }
}

#[cfg(test)]
#[path = "host_menu_tests.rs"]
mod tests;
