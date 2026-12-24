//! Linux 等（X11）：XFixes 选区通知监听 CLIPBOARD 的所有者变化，再按 TARGETS → 密码提示 → 文本的顺序取数。
//! 写入时本进程的隐藏窗口成为 CLIPBOARD 所有者，由监听线程应答粘贴请求。
//!
//! Wayland 会话经 XWayland 的 DISPLAY 工作（KWin / Mutter 会在两边同步剪贴板）；没有 DISPLAY 时
//! 报 Unsupported，引擎只收不发。文本走 INCR 分段传输的本来就超出 16 KB 上限，按「不可发送」处理；
//! 图片（开了图片同步、没有文本而有 `image/png`）按 INCR 逐段收齐。我们持有图片时整块应答，
//! 不做 INCR 发送：单个请求受服务器的最大请求长度限制（BIG-REQUESTS 下 Xorg / XWayland 通常约 16 MiB），
//! 更大的图写入前即报错（见 [`x11_fits`]），不假装写进去。
//!
//! 手工验证（本机单测连不上真实 X 服务器）：
//! 1. 图形会话里开同步剪贴板，另一台同圈设备在线；在任一应用复制一段文字，对端历史应出现该条。
//! 2. KeePassXC 里复制密码（它带 `x-kde-passwordManagerHint: secret`）：对端不应收到；
//!    同步进程日志里也不应出现「发出剪贴板」。
//! 3. 打开「自动写入」，对端复制文字：本机 `xclip -o -selection clipboard` 应得到该文字，
//!    且本机不会把它再发回去（对端日志没有来自本机的「收到剪贴板」）。
//! 4. `env -u DISPLAY` 启动同步进程（或纯 Wayland 会话无 XWayland）：日志一条「只收不发」，进程不崩，
//!    对端发来的内容仍进历史。
//! 5. 开图片同步：截图工具复制截图，对端 `cojt` 出现「[图片] 来自 …」；本机点选对端的图片后
//!    `xclip -o -selection clipboard -t image/png > a.png` 得到原图，GIMP / 浏览器里 Ctrl+V 能贴。

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use x11rb::connection::{Connection, RequestConnection as _};
use x11rb::protocol::Event;
use x11rb::protocol::xfixes::{ConnectionExt as _, SelectionEventMask};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ClientMessageEvent, ConnectionExt as _, CreateWindowAux, EventMask, PropMode,
    Property, SelectionNotifyEvent, SelectionRequestEvent, Timestamp, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{COPY_DEPTH_FROM_PARENT, CURRENT_TIME, NONE};

use super::formats::{self, X11_PASSWORD_HINT};
use super::{ClipWatcher, MAX_IMAGE_SOURCE, Seen, WatchError, report};
use crate::clip::filter::MAX_TEXT;
use crate::clip::image::{is_png, png_trim};
use crate::local::lock;
use crate::runner::Input;

/// 等选区所有者应答的上限：超时视为取不到。
const FETCH_TIMEOUT: Duration = Duration::from_secs(1);
const FETCH_POLL: Duration = Duration::from_millis(5);
/// 取数用的属性个数（轮换）。
const PROPS: usize = 4;

/// 一次取数请求。超时后所有者仍可能应答，迟到的应答必须认不出来，否则会被当成后一次取数
/// （例如密码提示）的结果。
#[derive(Debug, Clone, Copy)]
pub(super) struct Request {
    pub win: Window,
    pub selection: Atom,
    pub target: Atom,
    pub property: Atom,
    /// 发起请求用的时间戳（这次换主的选区时间）；守规矩的所有者原样带回。
    pub time: Timestamp,
}

impl Request {
    pub fn answered_by(&self, n: &SelectionNotifyEvent) -> bool {
        n.requestor == self.win
            && n.selection == self.selection
            && n.target == self.target
            && (n.property == self.property || n.property == NONE)
            && (n.time == self.time || n.time == CURRENT_TIME)
    }
}

/// 选 X11 显示：有 DISPLAY 就用（含 XWayland）；只有 Wayland 或什么都没有则不支持。
pub fn x11_display(display: Option<&str>, wayland: Option<&str>) -> Result<String, WatchError> {
    match display {
        Some(d) if !d.is_empty() => Ok(d.to_string()),
        _ if wayland.is_some_and(|w| !w.is_empty()) => Err(WatchError::Unsupported(
            "Wayland 会话没有 XWayland（DISPLAY 为空）".into(),
        )),
        _ => Err(WatchError::Unsupported(
            "没有图形会话（DISPLAY 为空）".into(),
        )),
    }
}

struct Atoms {
    clipboard: Atom,
    targets: Atom,
    utf8: Atom,
    text_plain: Atom,
    hint: Atom,
    incr: Atom,
    png: Atom,
    /// 取数时让所有者写到我们窗口上的属性，轮换使用：迟到的应答写进的是它那次请求的属性，
    /// 碰不到当前这次。
    props: [Atom; PROPS],
    /// 停线程用的 ClientMessage 类型。
    wake: Atom,
}

impl Atoms {
    fn intern(c: &RustConnection) -> Result<Atoms, String> {
        let get = |name: &str| -> Result<Atom, String> {
            Ok(c.intern_atom(false, name.as_bytes())
                .map_err(|e| e.to_string())?
                .reply()
                .map_err(|e| e.to_string())?
                .atom)
        };
        Ok(Atoms {
            clipboard: get("CLIPBOARD")?,
            targets: get("TARGETS")?,
            utf8: get("UTF8_STRING")?,
            text_plain: get("text/plain;charset=utf-8")?,
            hint: get(X11_PASSWORD_HINT)?,
            incr: get("INCR")?,
            png: get(formats::X11_PNG)?,
            props: [
                get("WIND_INPUT_CLIP_0")?,
                get("WIND_INPUT_CLIP_1")?,
                get("WIND_INPUT_CLIP_2")?,
                get("WIND_INPUT_CLIP_3")?,
            ],
            wake: get("WIND_INPUT_CLIP_WAKE")?,
        })
    }
}

/// 监听线程与写入方共享。
struct Shared {
    conn: RustConnection,
    win: Window,
    atoms: Atoms,
    /// 我们持有 CLIPBOARD 时提供的内容。
    owned: Mutex<Option<Owned>>,
    stop: AtomicBool,
    /// 读不读图片（图片同步开关）。
    images: Arc<AtomicBool>,
    /// 下一次取数用哪个属性（只有监听线程用）。
    next_prop: AtomicUsize,
}

enum Owned {
    Text(String),
    Png(Vec<u8>),
}

pub struct X11Watcher {
    display: Option<String>,
    wayland: Option<String>,
    running: Option<(Arc<Shared>, JoinHandle<()>)>,
}

impl X11Watcher {
    pub fn from_env() -> X11Watcher {
        let var = |k| std::env::var(k).ok();
        X11Watcher::with_display(var("DISPLAY"), var("WAYLAND_DISPLAY"))
    }

    pub fn with_display(display: Option<String>, wayland: Option<String>) -> X11Watcher {
        X11Watcher {
            display,
            wayland,
            running: None,
        }
    }

    fn open(&self, images: Arc<AtomicBool>) -> Result<Shared, WatchError> {
        let name = x11_display(self.display.as_deref(), self.wayland.as_deref())?;
        let unsupported = |e: String| WatchError::Unsupported(format!("X 显示 {name}: {e}"));
        let (conn, screen) = x11rb::connect(Some(&name)).map_err(|e| unsupported(e.to_string()))?;
        conn.xfixes_query_version(5, 0)
            .map_err(|e| unsupported(e.to_string()))?
            .reply()
            .map_err(|_| unsupported("没有 XFixes 扩展".into()))?;
        let atoms = Atoms::intern(&conn).map_err(unsupported)?;
        let root = conn.setup().roots[screen].root;
        let win = conn.generate_id().map_err(|e| unsupported(e.to_string()))?;
        conn.create_window(
            COPY_DEPTH_FROM_PARENT,
            win,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            0,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )
        .map_err(|e| unsupported(e.to_string()))?;
        conn.xfixes_select_selection_input(
            win,
            atoms.clipboard,
            SelectionEventMask::SET_SELECTION_OWNER
                | SelectionEventMask::SELECTION_WINDOW_DESTROY
                | SelectionEventMask::SELECTION_CLIENT_CLOSE,
        )
        .map_err(|e| unsupported(e.to_string()))?;
        conn.flush().map_err(|e| unsupported(e.to_string()))?;
        Ok(Shared {
            conn,
            win,
            atoms,
            owned: Mutex::new(None),
            stop: AtomicBool::new(false),
            images,
            next_prop: AtomicUsize::new(0),
        })
    }
}

impl ClipWatcher for X11Watcher {
    fn start(&mut self, tx: Sender<Input>, images: Arc<AtomicBool>) -> Result<(), WatchError> {
        if self.running.is_some() {
            return Ok(());
        }
        let shared = Arc::new(self.open(images)?);
        let s = shared.clone();
        let handle = std::thread::Builder::new()
            .name("sync-clip-x11".into())
            .spawn(move || s.run(&tx))
            .map_err(|e| WatchError::Os(e.to_string()))?;
        self.running = Some((shared, handle));
        Ok(())
    }

    fn stop(&mut self) {
        let Some((s, handle)) = self.running.take() else {
            return;
        };
        s.stop.store(true, Ordering::SeqCst);
        // 给自己的窗口发一条消息，把阻塞在等事件上的线程叫醒
        let ev = ClientMessageEvent::new(32, s.win, s.atoms.wake, [0u32; 5]);
        let _ = s.conn.send_event(false, s.win, EventMask::NO_EVENT, ev);
        let _ = s.conn.flush();
        let _ = handle.join();
    }

    fn write_text(&self, text: &str) -> Result<(), WatchError> {
        let Some((s, _)) = &self.running else {
            return Err(WatchError::Unsupported("剪贴板监听没有运行".into()));
        };
        s.write(Owned::Text(text.to_string()))
    }

    fn write_image(&self, png: &[u8]) -> Result<(), WatchError> {
        let Some((s, _)) = &self.running else {
            return Err(WatchError::Unsupported("剪贴板监听没有运行".into()));
        };
        let max = s.conn.maximum_request_bytes();
        if !x11_fits(png.len(), max) {
            return Err(WatchError::Unsupported(format!(
                "图片过大：X11 下单张至多约 {} MB 能写入剪贴板",
                max.saturating_sub(X11_PROPERTY_OVERHEAD) >> 20
            )));
        }
        s.write(Owned::Png(png.to_vec()))
    }

    fn max_image_write(&self) -> Option<usize> {
        let (s, _) = self.running.as_ref()?;
        Some(
            s.conn
                .maximum_request_bytes()
                .saturating_sub(X11_PROPERTY_OVERHEAD),
        )
    }
}

impl Drop for X11Watcher {
    fn drop(&mut self) {
        self.stop();
    }
}

/// ChangeProperty 请求除数据外的头部（含 BIG-REQUESTS 的扩展长度字段），留足余量。
const X11_PROPERTY_OVERHEAD: usize = 64;

/// `len` 字节的 PNG 能否在一个 ChangeProperty 请求里整块应答（`max` 为服务器的最大请求字节数）。
fn x11_fits(len: usize, max: usize) -> bool {
    len.saturating_add(X11_PROPERTY_OVERHEAD) <= max
}

fn os(e: impl std::fmt::Display) -> WatchError {
    WatchError::Os(e.to_string())
}

impl Shared {
    fn write(&self, content: Owned) -> Result<(), WatchError> {
        *lock(&self.owned) = Some(content);
        self.conn
            .set_selection_owner(self.win, self.atoms.clipboard, CURRENT_TIME)
            .map_err(os)?;
        let owner = self
            .conn
            .get_selection_owner(self.atoms.clipboard)
            .map_err(os)?
            .reply()
            .map_err(os)?
            .owner;
        if owner != self.win {
            *lock(&self.owned) = None;
            return Err(WatchError::Os("没能取得 CLIPBOARD 所有权".into()));
        }
        Ok(())
    }

    fn run(&self, tx: &Sender<Input>) {
        // 叫醒用的消息可能在取数时被吃掉，所以每次等事件前都看一眼停止标志（它先于消息置位）
        while !self.stop.load(Ordering::SeqCst) {
            let ev = match self.conn.wait_for_event() {
                Ok(ev) => ev,
                Err(e) => {
                    crate::log::log!("X11 连接断开，剪贴板监听停止: {e}");
                    return;
                }
            };
            let mut changed = None;
            self.dispatch(ev, &mut changed);
            if let Some(time) = changed
                && !self.on_change(tx, time)
            {
                return;
            }
        }
    }

    /// 处理一个与取数无关的事件；CLIPBOARD 换了别家所有者时把那次的选区时间记入 `changed`。
    /// 不属于当前请求的 SelectionNotify（迟到的应答）落到这里被丢弃。
    fn dispatch(&self, ev: Event, changed: &mut Option<Timestamp>) {
        match ev {
            Event::XfixesSelectionNotify(e) if e.selection == self.atoms.clipboard => {
                // 自己写入引起的不报；所有者消失（应用退出）不算新内容
                if e.owner != self.win && e.owner != NONE {
                    *changed = Some(e.selection_timestamp);
                }
            }
            Event::SelectionRequest(r) => self.serve(&r),
            Event::SelectionClear(c) if c.selection == self.atoms.clipboard => {
                *lock(&self.owned) = None;
            }
            _ => {}
        }
    }

    /// 读一次当前剪贴板并报给 Runner；Runner 已不在时返回 false。
    fn on_change(&self, tx: &Sender<Input>, mut time: Timestamp) -> bool {
        loop {
            let mut changed = None;
            let seen = self.read(time, &mut changed);
            if !report(tx, seen) {
                return false;
            }
            // 取数期间又换了一次：再读一遍
            match changed {
                Some(t) if !self.stop.load(Ordering::SeqCst) => time = t,
                _ => return true,
            }
        }
    }

    fn read(&self, time: Timestamp, changed: &mut Option<Timestamp>) -> Seen {
        let Some(names) = self.targets(time, changed) else {
            return Seen::Unsendable;
        };
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let a = &self.atoms;
        let hint = if formats::x11_needs_hint(&names) {
            self.fetch(a.hint, time, changed, MAX_TEXT)
        } else {
            None
        };
        if formats::classify_x11(&names, hint.as_deref()).excluded {
            return Seen::Unsendable;
        }
        if let Some(t) = formats::x11_text_target(&names) {
            let target = if t == "UTF8_STRING" {
                a.utf8
            } else {
                a.text_plain
            };
            return self
                .fetch(target, time, changed, MAX_TEXT)
                .and_then(|b| formats::utf8_text(&b))
                .map_or(Seen::Unsendable, Seen::Text);
        }
        if self.images.load(Ordering::SeqCst) && names.contains(&formats::X11_PNG) {
            return self
                .fetch(a.png, time, changed, MAX_IMAGE_SOURCE)
                .filter(|b| is_png(b))
                .map_or(Seen::Unsendable, |b| Seen::Image(png_trim(&b).to_vec()));
        }
        Seen::Unsendable
    }

    fn targets(&self, time: Timestamp, changed: &mut Option<Timestamp>) -> Option<Vec<String>> {
        let raw = self.fetch(self.atoms.targets, time, changed, MAX_TEXT)?;
        let atoms: Vec<Atom> = raw
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_ne_bytes(*c))
            .collect();
        Some(atoms.iter().filter_map(|&t| self.atom_name(t)).collect())
    }

    fn atom_name(&self, atom: Atom) -> Option<String> {
        let r = self.conn.get_atom_name(atom).ok()?.reply().ok()?;
        String::from_utf8(r.name).ok()
    }

    /// 请所有者把 `target` 转换到我们窗口的属性上，等它应答后读出（并删掉属性）。超过 `max` 字节
    /// 为 None。`max` 超过 16 KiB 时（图片）接受 INCR 分段传输。
    /// 期间到来的粘贴请求照常应答，CLIPBOARD 再次换主记入 `changed`。
    fn fetch(
        &self,
        target: Atom,
        time: Timestamp,
        changed: &mut Option<Timestamp>,
        max: usize,
    ) -> Option<Vec<u8>> {
        let a = &self.atoms;
        let prop = a.props[self.next_prop.fetch_add(1, Ordering::Relaxed) % PROPS];
        let req = Request {
            win: self.win,
            selection: a.clipboard,
            target,
            property: prop,
            time,
        };
        // 清掉上一轮可能残留的迟到数据
        self.conn.delete_property(self.win, prop).ok()?;
        self.conn
            .convert_selection(self.win, a.clipboard, target, prop, time)
            .ok()?;
        self.conn.flush().ok()?;
        let deadline = Instant::now() + FETCH_TIMEOUT;
        let notify: SelectionNotifyEvent = loop {
            match self.conn.poll_for_event().ok()? {
                Some(Event::SelectionNotify(n)) if req.answered_by(&n) => break n,
                Some(ev) => self.dispatch(ev, changed),
                None => {
                    if Instant::now() >= deadline || self.stop.load(Ordering::SeqCst) {
                        return None;
                    }
                    std::thread::sleep(FETCH_POLL);
                }
            }
        };
        if notify.property == NONE {
            return None;
        }
        // 长度单位是 32 位；多要一点以便判断「超长」
        let words = (max / 4 + 2) as u32;
        let r = self
            .conn
            .get_property(true, self.win, prop, AtomEnum::ANY, 0, words)
            .ok()?
            .reply()
            .ok()?;
        if r.type_ == a.incr && max > MAX_TEXT {
            return self.fetch_incr(prop, changed, max);
        }
        if r.type_ == a.incr || r.bytes_after > 0 || r.value.len() > max {
            return None;
        }
        Some(r.value)
    }

    /// INCR：读走（删掉）属性即请所有者写下一段，长度为 0 的一段表示结束。
    /// 属性已在 [`Self::fetch`] 里随读取删掉，所有者此时开始写第一段。
    fn fetch_incr(
        &self,
        prop: Atom,
        changed: &mut Option<Timestamp>,
        max: usize,
    ) -> Option<Vec<u8>> {
        self.conn.flush().ok()?;
        let mut out = Vec::new();
        loop {
            let deadline = Instant::now() + FETCH_TIMEOUT;
            loop {
                match self.conn.poll_for_event().ok()? {
                    Some(Event::PropertyNotify(p))
                        if p.window == self.win
                            && p.atom == prop
                            && p.state == Property::NEW_VALUE =>
                    {
                        break;
                    }
                    Some(ev) => self.dispatch(ev, changed),
                    None => {
                        if Instant::now() >= deadline || self.stop.load(Ordering::SeqCst) {
                            return None;
                        }
                        std::thread::sleep(FETCH_POLL);
                    }
                }
            }
            let words = ((max - out.len()) / 4 + 2) as u32;
            let r = self
                .conn
                .get_property(true, self.win, prop, AtomEnum::ANY, 0, words)
                .ok()?
                .reply()
                .ok()?;
            self.conn.flush().ok()?;
            if r.value.is_empty() {
                return Some(out);
            }
            if r.bytes_after > 0 || out.len() + r.value.len() > max {
                // 超长：不再取下一段（所有者等不到删除会自行放弃）
                return None;
            }
            out.extend_from_slice(&r.value);
        }
    }

    /// 我们持有 CLIPBOARD 时应答别的应用的粘贴请求。
    fn serve(&self, r: &SelectionRequestEvent) {
        let a = &self.atoms;
        // 过时的请求方不给 property，按规范用 target 代替
        let prop = if r.property == NONE {
            r.target
        } else {
            r.property
        };
        let owned = lock(&self.owned);
        let ok = match owned.as_ref() {
            Some(Owned::Png(png)) if r.selection == a.clipboard => {
                if r.target == a.targets {
                    let list = [a.targets, a.png];
                    self.conn
                        .change_property32(
                            PropMode::REPLACE,
                            r.requestor,
                            prop,
                            AtomEnum::ATOM,
                            &list,
                        )
                        .is_ok()
                } else if r.target == a.png {
                    self.conn
                        .change_property8(PropMode::REPLACE, r.requestor, prop, a.png, png)
                        .is_ok()
                } else {
                    false
                }
            }
            Some(Owned::Text(text)) if r.selection == a.clipboard => {
                if r.target == a.targets {
                    let list = [a.targets, a.utf8, a.text_plain];
                    self.conn
                        .change_property32(
                            PropMode::REPLACE,
                            r.requestor,
                            prop,
                            AtomEnum::ATOM,
                            &list,
                        )
                        .is_ok()
                } else if r.target == a.utf8 || r.target == a.text_plain {
                    self.conn
                        .change_property8(
                            PropMode::REPLACE,
                            r.requestor,
                            prop,
                            r.target,
                            text.as_bytes(),
                        )
                        .is_ok()
                } else {
                    false
                }
            }
            _ => false,
        };
        drop(owned);
        let reply = SelectionNotifyEvent {
            response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: r.time,
            requestor: r.requestor,
            selection: r.selection,
            target: r.target,
            property: if ok { prop } else { NONE },
        };
        let _ = self
            .conn
            .send_event(false, r.requestor, EventMask::NO_EVENT, reply);
        let _ = self.conn.flush();
    }
}

#[cfg(test)]
#[path = "unix_tests.rs"]
mod tests;
