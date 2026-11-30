//! Windows：隐藏的消息窗口（`HWND_MESSAGE`）+ `AddClipboardFormatListener`，在自己的线程里收
//! `WM_CLIPBOARDUPDATE`。读文本前先查三个注册格式（见 [`formats::WIN_MARKERS`]），带排除标记的
//! 不读正文。写入也在这个线程里做（`SendMessageW` 投过去），消息窗口当剪贴板所有者；
//! 随后自己的那次 `WM_CLIPBOARDUPDATE` 按所有者认出来不报。
//!
//! 手工验证（本机只能交叉编译 `dev.sh k`；真机步骤）：
//! 1. 开同步剪贴板，另一台同圈设备在线；记事本里 Ctrl+C 一段文字，对端历史应出现该条。
//! 2. KeePassXC / 1Password / Bitwarden 里复制密码（它们带 `ExcludeClipboardContentFromMonitorProcessing`
//!    或 `CanIncludeInClipboardHistory=0`）：对端不应收到，同步进程日志没有「发出剪贴板」。
//!    也可用 PowerShell 模拟：`[Windows.ApplicationModel.DataTransfer.Clipboard]` 设置
//!    `ClipboardContentOptions.IsAllowedInHistory = $false` 后复制。
//! 3. 打开「自动写入」，对端复制文字：本机 Ctrl+V 应得到该文字，且对端日志没有来自本机的「收到剪贴板」。
//! 4. 图片同步关着时复制图片 / 非文本：对端不应收到任何内容。
//! 5. 关闭同步剪贴板：任务管理器里同步进程仍在（文件同步开着时），但不再有剪贴板相关日志。
//! 6. 开图片同步：画图 / 截图工具（Win+Shift+S）复制，对端 `cojt` 出现「[图片] 来自 …」；
//!    在对端点选本机的图片后，画图、Word、微信里 Ctrl+V 能贴出原图（写入的是 PNG + CF_DIB）。

use std::cell::{Cell, RefCell};
use std::sync::mpsc::{self, Sender};
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData,
    GetClipboardOwner, IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW,
    RemoveClipboardFormatListener, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::{CF_DIB, CF_DIBV5, CF_UNICODETEXT};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, HWND_MESSAGE,
    MSG, PostMessageW, PostQuitMessage, RegisterClassW, SendMessageW, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_APP, WM_CLIPBOARDUPDATE, WM_CLOSE, WM_DESTROY, WNDCLASSW,
};
use windows::core::{HSTRING, PCWSTR, w};

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::formats::{self, WIN_EXCLUDE_MONITOR, WIN_MARKERS, WIN_PNG};
use super::{ClipWatcher, MAX_IMAGE_SOURCE, Seen, WatchError, report};
use crate::clip::filter::MAX_TEXT;
use crate::clip::image::{decode_png, dib_to_rgba, encode_png, is_png, png_trim, rgba_to_dib};
use crate::runner::Input;

/// 投给消息窗口的写入请求；`lparam` 指向调用方栈上的 [`WriteReq`]（`SendMessageW` 同步返回）。
const WM_WRITE: u32 = WM_APP + 1;
/// 别的进程正开着剪贴板时重试打开的次数与间隔。
const OPEN_TRIES: u32 = 10;
const OPEN_WAIT: Duration = Duration::from_millis(20);

/// 要写进剪贴板的内容。
enum Payload {
    Text(String),
    Png(Vec<u8>),
}

struct WriteReq {
    payload: Option<Payload>,
    result: Result<(), String>,
}

/// 监听线程的上下文（窗口过程里取用）。
struct Ctx {
    tx: Sender<Input>,
    /// [`WIN_MARKERS`] 各自注册得到的格式号。
    markers: [u32; 3],
    /// 注册格式 "PNG" 的格式号（0 = 注册失败）。
    png: u32,
    images: Arc<AtomicBool>,
}

thread_local! {
    static CTX: RefCell<Option<Ctx>> = const { RefCell::new(None) };
    /// 正在读剪贴板：读的过程中（如对方延迟渲染）本线程仍会处理别的线程发来的 `WM_WRITE`，
    /// 那时直接写会关掉正读着的剪贴板，所以先记下、读完再写。只留最新一条。
    static READING: Cell<bool> = const { Cell::new(false) };
    static PENDING: RefCell<Option<Payload>> = const { RefCell::new(None) };
}

#[derive(Default)]
pub struct WinWatcher {
    /// 消息窗口句柄（跨线程只当数值传）与线程。
    running: Option<(isize, JoinHandle<()>)>,
}

fn hwnd(v: isize) -> HWND {
    HWND(v as *mut _)
}

impl ClipWatcher for WinWatcher {
    fn start(&mut self, tx: Sender<Input>, images: Arc<AtomicBool>) -> Result<(), WatchError> {
        if self.running.is_some() {
            return Ok(());
        }
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<isize, String>>(1);
        let handle = std::thread::Builder::new()
            .name("sync-clip-win".into())
            .spawn(move || thread_main(tx, images, ready_tx))
            .map_err(|e| WatchError::Os(e.to_string()))?;
        match ready_rx.recv() {
            Ok(Ok(h)) => {
                self.running = Some((h, handle));
                Ok(())
            }
            Ok(Err(e)) => {
                let _ = handle.join();
                Err(WatchError::Unsupported(e))
            }
            Err(_) => {
                let _ = handle.join();
                Err(WatchError::Os("剪贴板监听线程意外退出".into()))
            }
        }
    }

    fn stop(&mut self) {
        if let Some((h, handle)) = self.running.take() {
            // SAFETY: 窗口属于监听线程；投递失败（窗口已没了）时线程也已在退出
            unsafe {
                let _ = PostMessageW(hwnd(h), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            let _ = handle.join();
        }
    }

    fn write_text(&self, text: &str) -> Result<(), WatchError> {
        self.send_write(Payload::Text(text.to_string()))
    }

    fn write_image(&self, png: &[u8]) -> Result<(), WatchError> {
        self.send_write(Payload::Png(png.to_vec()))
    }
}

impl WinWatcher {
    fn send_write(&self, payload: Payload) -> Result<(), WatchError> {
        let Some((h, _)) = &self.running else {
            return Err(WatchError::Unsupported("剪贴板监听没有运行".into()));
        };
        let mut req = WriteReq {
            payload: Some(payload),
            result: Err("剪贴板监听线程没有处理写入".into()),
        };
        // SAFETY: SendMessageW 等窗口过程处理完才返回，`req` 在此期间有效
        unsafe {
            SendMessageW(
                hwnd(*h),
                WM_WRITE,
                WPARAM(0),
                LPARAM(&mut req as *mut WriteReq as isize),
            );
        }
        req.result.map_err(WatchError::Os)
    }
}

impl Drop for WinWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

fn thread_main(
    tx: Sender<Input>,
    images: Arc<AtomicBool>,
    ready: mpsc::SyncSender<Result<isize, String>>,
) {
    // SAFETY: 传入有效的以 NUL 结尾的宽字符串
    let register = |name: &str| unsafe { RegisterClipboardFormatW(&HSTRING::from(name)) };
    let markers = WIN_MARKERS.map(register);
    let png = register(WIN_PNG);
    let h = match create_window() {
        Ok(h) => h,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    CTX.with(|c| {
        *c.borrow_mut() = Some(Ctx {
            tx,
            markers,
            png,
            images,
        })
    });
    // SAFETY: h 是本线程刚建的窗口
    if let Err(e) = unsafe { AddClipboardFormatListener(h) } {
        unsafe {
            let _ = DestroyWindow(h);
        }
        let _ = ready.send(Err(format!("AddClipboardFormatListener: {e}")));
        return;
    }
    let _ = ready.send(Ok(h.0 as isize));
    let mut msg = MSG::default();
    // SAFETY: 标准消息循环；GetMessageW 出错返回 -1，与退出一样结束
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            DispatchMessageW(&msg);
        }
    }
    CTX.with(|c| *c.borrow_mut() = None);
}

fn create_window() -> Result<HWND, String> {
    let class = w!("WindInputSyncClipboard");
    // SAFETY: 参数都是有效值；同名类重复注册失败无妨（同一进程内第二次启动）
    unsafe {
        let inst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: inst.into(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassW(&wc);
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            PCWSTR::null(),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            None,
            inst,
            None,
        )
        .map_err(|e| format!("CreateWindowExW: {e}"))
    }
}

unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_CLIPBOARDUPDATE => {
            on_update(h);
            LRESULT(0)
        }
        WM_WRITE => {
            // SAFETY: 只有 write_text 发这条消息，lparam 指向它栈上的 WriteReq
            let req = unsafe { &mut *(lp.0 as *mut WriteReq) };
            req.result = match req.payload.take() {
                Some(p) if READING.get() => {
                    PENDING.set(Some(p));
                    Ok(())
                }
                Some(p) => write(h, &p),
                None => Ok(()),
            };
            LRESULT(0)
        }
        WM_CLOSE => {
            unsafe {
                let _ = DestroyWindow(h);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe {
                let _ = RemoveClipboardFormatListener(h);
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
}

fn on_update(h: HWND) {
    // 自己写入的不报
    // SAFETY: 无参数
    if unsafe { GetClipboardOwner() }.is_ok_and(|o| o == h) {
        return;
    }
    let alive = CTX.with(|c| {
        let c = c.borrow();
        let Some(ctx) = c.as_ref() else {
            return true;
        };
        READING.set(true);
        let got = read(h, ctx);
        READING.set(false);
        match got {
            Some(seen) => report(&ctx.tx, seen),
            // 打不开剪贴板：不知道内容，什么都不报
            None => true,
        }
    });
    if let Some(p) = PENDING.take()
        && let Err(e) = write(h, &p)
    {
        crate::log::log!("写入系统剪贴板失败: {e}");
    }
    if !alive {
        // Runner 已不在：收摊
        unsafe {
            let _ = DestroyWindow(h);
        }
    }
}

/// 打开期间持有剪贴板，离开作用域即关。
struct Opened;

impl Opened {
    fn open(h: HWND) -> Option<Opened> {
        for i in 0..OPEN_TRIES {
            // SAFETY: h 是本线程的窗口
            if unsafe { OpenClipboard(h) }.is_ok() {
                return Some(Opened);
            }
            if i + 1 < OPEN_TRIES {
                std::thread::sleep(OPEN_WAIT);
            }
        }
        None
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        // SAFETY: 只在打开成功后构造
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

fn available(fmt: u32) -> bool {
    // SAFETY: 无副作用的查询
    unsafe { IsClipboardFormatAvailable(fmt) }.is_ok()
}

/// 锁住剪贴板上某格式的全局内存，交给 `f` 读字节。
fn with_data<R>(fmt: u32, f: impl FnOnce(&[u8]) -> R) -> Option<R> {
    // SAFETY: 剪贴板已由调用方打开；句柄归剪贴板所有，只读不释放；锁住期间切片有效
    unsafe {
        let h = GetClipboardData(fmt).ok()?;
        let g = HGLOBAL(h.0);
        let p = GlobalLock(g);
        if p.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(p as *const u8, GlobalSize(g));
        let r = f(bytes);
        let _ = GlobalUnlock(g);
        Some(r)
    }
}

/// None = 打不开剪贴板。
fn read(h: HWND, ctx: &Ctx) -> Option<Seen> {
    let _open = Opened::open(h)?;
    let present: Vec<(&str, Option<u32>)> = WIN_MARKERS
        .iter()
        .zip(&ctx.markers)
        .filter(|&(_, &id)| id != 0 && available(id))
        .map(|(&name, &id)| {
            let value = if name == WIN_EXCLUDE_MONITOR {
                None
            } else {
                with_data(id, |b| {
                    b.get(..4)
                        .map(|v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]))
                })
                .flatten()
            };
            (name, value)
        })
        .collect();
    if formats::classify_windows(&present).excluded {
        return Some(Seen::Unsendable);
    }
    let fmt = u32::from(CF_UNICODETEXT.0);
    if !available(fmt) {
        let img = ctx
            .images
            .load(Ordering::SeqCst)
            .then(|| read_image(ctx.png))
            .flatten();
        return Some(img.map_or(Seen::Unsendable, Seen::Image));
    }
    let text = with_data(fmt, |b| {
        // 只取够判断「超长」的部分，超长文本不整块复制
        let b = &b[..b.len().min((MAX_TEXT + 1) * 2)];
        let units: Vec<u16> = b
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        formats::utf16_text(&units).map(|t| formats::from_crlf(&t))
    })
    .flatten();
    Some(text.map_or(Seen::Unsendable, Seen::Text))
}

/// 剪贴板上的图片转 PNG：优先注册格式 "PNG"（原样，带透明度），其次 CF_DIBV5、CF_DIB。
/// 剪贴板须已打开。
fn read_image(png_fmt: u32) -> Option<Vec<u8>> {
    if png_fmt != 0 && available(png_fmt) {
        let got = with_data(png_fmt, |b| {
            let b = png_trim(b);
            (is_png(b) && b.len() <= MAX_IMAGE_SOURCE).then(|| b.to_vec())
        })
        .flatten();
        if got.is_some() {
            return got;
        }
    }
    for fmt in [u32::from(CF_DIBV5.0), u32::from(CF_DIB.0)] {
        if available(fmt) {
            let img = with_data(fmt, |b| {
                (b.len() <= MAX_IMAGE_SOURCE)
                    .then(|| dib_to_rgba(b))
                    .flatten()
            })
            .flatten();
            if let Some(img) = img {
                return encode_png(&img);
            }
        }
    }
    None
}

fn write(h: HWND, p: &Payload) -> Result<(), String> {
    let _open = Opened::open(h).ok_or("剪贴板被其他程序占用")?;
    // SAFETY: 剪贴板已由本线程打开
    unsafe { EmptyClipboard() }.map_err(|e| format!("EmptyClipboard: {e}"))?;
    match p {
        Payload::Text(text) => {
            // Windows 程序期望 \r\n；读出时再归一成 \n。自己写入的那次更新按所有者认出、不报，
            // 所以原文里本就带 \r\n 时归一化后与引擎登记的指纹不同也不会回弹。
            let units: Vec<u16> = formats::to_crlf(text)
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            // SAFETY: u16 切片按字节看
            let bytes =
                unsafe { std::slice::from_raw_parts(units.as_ptr() as *const u8, units.len() * 2) };
            set_data(u32::from(CF_UNICODETEXT.0), bytes)
        }
        Payload::Png(png) => {
            // "PNG" 给认它的程序（保留透明度）；CF_DIB 给只认位图的（画图、老程序）
            let png_fmt = CTX.with(|c| c.borrow().as_ref().map_or(0, |c| c.png));
            if png_fmt != 0 {
                set_data(png_fmt, png)?;
            }
            let img = decode_png(png).ok_or("图片无法解码")?;
            set_data(u32::from(CF_DIB.0), &rgba_to_dib(&img))
        }
    }
}

/// 把字节放进新分配的全局内存交给剪贴板。剪贴板须已打开并清空。
fn set_data(fmt: u32, bytes: &[u8]) -> Result<(), String> {
    // SAFETY: 新分配的可移动内存，锁住后写满 len 字节；SetClipboardData 成功后归系统所有，失败才由我们释放
    unsafe {
        let g = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).map_err(|e| format!("GlobalAlloc: {e}"))?;
        let p = GlobalLock(g);
        if p.is_null() {
            let _ = GlobalFree(g);
            return Err("GlobalLock 失败".into());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p as *mut u8, bytes.len());
        let _ = GlobalUnlock(g);
        if let Err(e) = SetClipboardData(fmt, HANDLE(g.0)) {
            let _ = GlobalFree(g);
            return Err(format!("SetClipboardData: {e}"));
        }
    }
    Ok(())
}
