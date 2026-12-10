//! 系统剪贴板的监听与写入（设计 docs/design/sync-clipboard.md §4、§5.3）。
//!
//! 每个平台一个实现，各在自己的线程里等变化，把每次变化报成 [`Input::ClipChanged`]：
//! - Windows：隐藏的消息窗口 + `AddClipboardFormatListener`（[`windows`]）；
//! - macOS：每 500 ms 查一次 `NSPasteboard.changeCount`（[`macos`]）；
//! - Linux 等：X11 的 XFixes 选区通知（[`unix`]）；连不上 X（纯 Wayland、无图形会话）时
//!   `start` 返回 [`WatchError::Unsupported`]，引擎照常运行但只收不发。
//!
//! 不可发送的变化（带密码管理器标记、超长、不是文本）报成 `excluded = true`、空文本：
//! 正文根本不读出来，但引擎仍能知道剪贴板已经换过（防回弹的记忆随之作废）。
//!
//! 图片（设计 §7）只在开了图片同步时读：剪贴板里没有文本而有图片时，转成 PNG 报成
//! [`Input::ClipImageChanged`]；用户点选同步来的图片时经 [`ClipWatcher::write_image`] 写回。
//!
//! 写入（`clip.auto_write`）也经监听一侧：X11 必须由持有选区的窗口应答粘贴请求，
//! Windows 由消息窗口当剪贴板所有者。防回弹由引擎负责——它在调用写入之前已登记该内容的指纹。

pub mod formats;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(all(unix, not(target_os = "macos"), not(target_os = "android")))]
mod unix;
#[cfg(windows)]
mod windows;

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use super::engine::ClipWriter;
use crate::local::lock;
use crate::runner::Input;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchError {
    /// 本机没有可用的剪贴板（无图形会话、纯 Wayland、平台不支持）：只收不发。
    Unsupported(String),
    /// 系统调用失败。
    Os(String),
}

impl fmt::Display for WatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WatchError::Unsupported(why) => write!(f, "本机剪贴板不可用: {why}"),
            WatchError::Os(e) => write!(f, "剪贴板操作失败: {e}"),
        }
    }
}

/// 读图片时允许的源数据上限：只为不把巨图读进内存，与用户设的单张上限无关（引擎按设置另行判断并提示）。
#[cfg(not(target_os = "android"))]
pub(crate) const MAX_IMAGE_SOURCE: usize = 512 * 1024 * 1024;

/// 一次变化读到的内容。
#[cfg_attr(target_os = "android", allow(dead_code))]
pub(crate) enum Seen {
    Text(String),
    /// PNG。
    Image(Vec<u8>),
    /// 带排除标记、超长、不是文本（图片同步关着时的图片也算）。
    Unsendable,
}

pub trait ClipWatcher: Send {
    /// 起监听线程；之后每次变化送一条 [`Input::ClipChanged`]（或图片的 [`Input::ClipImageChanged`]）。
    /// `images` 为假时不读图片（随设置变化，监听线程每次读时看它）。
    fn start(&mut self, tx: Sender<Input>, images: Arc<AtomicBool>) -> Result<(), WatchError>;
    /// 停监听线程并等它退出；可重复调用。
    fn stop(&mut self);
    /// 把文本写进系统剪贴板。需先 `start`。
    fn write_text(&self, text: &str) -> Result<(), WatchError>;
    /// 把 PNG 写成系统剪贴板图片。需先 `start`；不支持的平台报 Unsupported。
    fn write_image(&self, _png: &[u8]) -> Result<(), WatchError> {
        Err(WatchError::Unsupported("此平台未实现剪贴板图片".into()))
    }
    /// 一次能写进剪贴板的最大图片字节数；None = 不受限。
    fn max_image_write(&self) -> Option<usize> {
        None
    }
}

/// 造监听实例（引擎每次建起时一个）。
pub type WatcherFactory = Arc<dyn Fn() -> Box<dyn ClipWatcher> + Send + Sync>;

/// 本平台的实现。Android 的剪贴板在 App 侧，这里给不可用的占位。
pub fn new_watcher() -> Box<dyn ClipWatcher> {
    #[cfg(windows)]
    let w: Box<dyn ClipWatcher> = Box::new(windows::WinWatcher::default());
    #[cfg(target_os = "macos")]
    let w: Box<dyn ClipWatcher> = Box::new(macos::MacWatcher::default());
    #[cfg(all(unix, not(target_os = "macos"), not(target_os = "android")))]
    let w: Box<dyn ClipWatcher> = Box::new(unix::X11Watcher::from_env());
    #[cfg(any(target_os = "android", not(any(windows, unix))))]
    let w: Box<dyn ClipWatcher> = Box::new(NoWatcher);
    w
}

/// 没有实现的平台。
#[cfg(any(target_os = "android", not(any(windows, unix))))]
struct NoWatcher;

#[cfg(any(target_os = "android", not(any(windows, unix))))]
impl ClipWatcher for NoWatcher {
    fn start(&mut self, _: Sender<Input>, _: Arc<AtomicBool>) -> Result<(), WatchError> {
        Err(WatchError::Unsupported("此平台未实现剪贴板监听".into()))
    }
    fn stop(&mut self) {}
    fn write_text(&self, _: &str) -> Result<(), WatchError> {
        Err(WatchError::Unsupported("此平台未实现剪贴板写入".into()))
    }
}

/// 已启动的监听，同时充当引擎的 [`ClipWriter`]（引擎的收件线程与 Runner 共享它）。
pub struct SharedWatcher {
    w: Mutex<Box<dyn ClipWatcher>>,
    images: Arc<AtomicBool>,
}

impl SharedWatcher {
    pub fn start(
        mut w: Box<dyn ClipWatcher>,
        tx: Sender<Input>,
        images: bool,
    ) -> Result<Arc<SharedWatcher>, WatchError> {
        let images = Arc::new(AtomicBool::new(images));
        w.start(tx, images.clone())?;
        Ok(Arc::new(SharedWatcher {
            w: Mutex::new(w),
            images,
        }))
    }

    /// 图片同步开关变了。
    pub fn set_images(&self, on: bool) {
        self.images.store(on, Ordering::SeqCst);
    }

    pub fn stop(&self) {
        lock(&self.w).stop();
    }
}

impl ClipWriter for SharedWatcher {
    fn write_text(&self, text: &str) -> Result<(), String> {
        lock(&self.w).write_text(text).map_err(|e| e.to_string())
    }
    fn write_image(&self, png: &[u8]) -> Result<(), String> {
        lock(&self.w).write_image(png).map_err(|e| e.to_string())
    }
    fn max_image_write(&self) -> Option<usize> {
        lock(&self.w).max_image_write()
    }
}

/// 监听线程报一次变化（见模块说明）。返回 false 表示 Runner 已不在，线程该退出了。
#[cfg(not(target_os = "android"))]
fn report(tx: &Sender<Input>, seen: Seen) -> bool {
    let i = match seen {
        Seen::Text(text) => Input::ClipChanged {
            text,
            excluded: false,
        },
        Seen::Image(png) => Input::ClipImageChanged { png },
        Seen::Unsendable => Input::ClipChanged {
            text: String::new(),
            excluded: true,
        },
    };
    tx.send(i).is_ok()
}
