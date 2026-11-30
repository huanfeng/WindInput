//! 剪贴板引擎：本机复制 → 过滤 → 推给同圈在线设备；局域网收到 → 去重 → 交给 core
//! （设计 docs/design/sync-clipboard.md §4、§5、§5.3）。
//!
//! 线程：
//! - 监听线程：在临时端口上接受连接，每个连接一个处理线程（握手 → 收消息 → 回 Ack）。
//! - 发送线程：按复制顺序逐条推给每个在线同圈设备，等对方 Ack；连接复用，出错即丢弃重连一次。
//!   失败的对端静默忽略（本期没有服务器兜底）。
//! - 设备表线程：见 [`super::peers`]。
//!
//! 日志只记 id 与长度，绝不记正文。

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use wind_lan::{
    Announce, BrowseFilter, ClipItem, Discovery, LanError, LanPsk, Msg, Peer, SecureChannel,
    ServiceKind, group_tag,
};
use wind_sync::crypto::Dek;
use wind_sync_ipc::{ClipSettings, FromSync};

use super::filter::{self, CopyFlags, MAX_TEXT};
use super::peers::PeerTable;
use crate::link::CoreLink;
use crate::local::lock;
use crate::log::log;

/// 去重记住的最近 id 数。
pub const RECENT_IDS: usize = 256;
/// 防回弹记住的最近收到 / 写入条数：几条接近同时到达、先后写入剪贴板时都要挡住。
const RECENT_WRITES: usize = 8;
/// id 长度上限（设备号 + 时间戳 + 随机，远小于此）。
const MAX_ID: usize = 160;
/// 同时处理的入站连接上限：局域网里的陌生设备不能靠开连接耗尽线程。
const MAX_INBOUND: usize = 16;
/// 握手与单条收发（含等 Ack）的读写超时。
pub(crate) const IO_TIMEOUT: Duration = Duration::from_secs(5);
/// 建连超时。
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// 入站连接空闲多久后关闭。
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// 出站连接空闲多久后不再复用（短于对端的 [`IDLE_TIMEOUT`]，免得撞上对端正在关）。
const REUSE_FOR: Duration = Duration::from_secs(45);
/// 非阻塞 accept 的轮询间隔（也是停止的最大延迟）。
pub(crate) const POLL: Duration = Duration::from_millis(50);

/// 把收到的内容写入系统剪贴板（`clip.auto_write` 时）。由剪贴板监听一侧实现。
pub trait ClipWriter: Send + Sync {
    fn write_text(&self, text: &str) -> Result<(), String>;
}

/// 没有剪贴板监听时的占位：什么都不写。
pub struct NoWriter;

impl ClipWriter for NoWriter {
    fn write_text(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// `<dev>-<毫秒时间戳>-<4 位随机 hex>`。
fn new_id(dev: &str, ms: u64) -> String {
    let mut b = [0u8; 2];
    if getrandom::getrandom(&mut b).is_err() {
        // 随机源不可用时退回时间的低位：只用于区分同一毫秒内的两条，不涉及安全
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        b = (nanos as u16).to_le_bytes();
    }
    format!("{dev}-{ms}-{:04x}", u16::from_le_bytes(b))
}

struct InboxState {
    settings: ClipSettings,
    recent: VecDeque<String>,
    seen: HashSet<String>,
    /// 最近收到或写入系统剪贴板的内容指纹（至多 [`RECENT_WRITES`] 条）：监听随后报上来同一内容时
    /// 不发回（防回弹）。本机复制到不在其中的内容即清空：剪贴板已不再是收到的那些。
    received: VecDeque<u64>,
    /// 上一次发出的内容；收到别处的内容后清掉（剪贴板已被换过，再复制同文是新的一次）。
    last_sent: Option<String>,
}

impl InboxState {
    fn remember(&mut self, text: &str) {
        let h = filter::text_hash(text);
        if !self.received.contains(&h) {
            self.received.push_back(h);
        }
        while self.received.len() > RECENT_WRITES {
            self.received.pop_front();
        }
    }
}

/// 收件处理：监听线程与 [`ClipEngine::on_inbound`] 共用。
struct Inbox {
    dev: String,
    link: Arc<dyn CoreLink>,
    writer: Arc<dyn ClipWriter>,
    state: Mutex<InboxState>,
    stopped: AtomicBool,
}

/// 对一条入站消息的处理结论。
enum Verdict {
    Reply(Msg),
    Ignore,
    /// 不合规：关掉连接。
    Reject,
}

impl Inbox {
    fn handle(&self, from: &str, m: Msg) -> Verdict {
        match m {
            Msg::Clip(item) => {
                if !self.valid(from, &item) {
                    log!("拒收来自 {from} 的剪贴板（格式不符）");
                    return Verdict::Reject;
                }
                let id = item.id.clone();
                self.accept(item);
                Verdict::Reply(Msg::Ack { id })
            }
            Msg::Ping => Verdict::Ignore,
            // 图片在后续接入；Ack 只该出现在发送方等回执时
            Msg::ImageOffer(_) | Msg::ImageGet { .. } | Msg::ImageData { .. } | Msg::Ack { .. } => {
                Verdict::Ignore
            }
        }
    }

    /// 条目自报的来源须与通道认证的设备号一致；正文与 id 在限额内。
    fn valid(&self, from: &str, item: &ClipItem) -> bool {
        item.from == from
            && from != self.dev
            && !item.id.is_empty()
            && item.id.len() <= MAX_ID
            && !item.text.trim().is_empty()
            && item.text.len() <= MAX_TEXT
    }

    fn accept(&self, item: ClipItem) {
        let auto_write = {
            let mut st = lock(&self.state);
            if st.seen.contains(&item.id) {
                log!("重复的剪贴板 {}，已忽略", item.id);
                return;
            }
            st.seen.insert(item.id.clone());
            st.recent.push_back(item.id.clone());
            while st.recent.len() > RECENT_IDS {
                if let Some(old) = st.recent.pop_front() {
                    st.seen.remove(&old);
                }
            }
            // 先记指纹再写剪贴板：监听可能在写入返回前就报上来
            st.remember(&item.text);
            st.last_sent = None;
            st.settings.auto_write
        };
        log!(
            "收到剪贴板 {}（来自 {}，{} 字节）",
            item.id,
            item.from,
            item.text.len()
        );
        let text = auto_write.then(|| item.text.clone());
        self.link.send(FromSync::ClipReceived {
            from_name: item.from.clone(),
            from_dev: item.from,
            id: item.id,
            text: item.text,
        });
        if let Some(t) = text
            && let Err(e) = self.writer.write_text(&t)
        {
            log!("写入系统剪贴板失败: {e}");
        }
    }
}

pub struct ClipEngine {
    dev: String,
    inbox: Arc<Inbox>,
    disc: Box<dyn Discovery + Send>,
    peers: PeerTable,
    outbox: Option<Sender<ClipItem>>,
    port: Option<u16>,
}

impl ClipEngine {
    pub fn new(
        dev: String,
        dek: &Dek,
        settings: ClipSettings,
        disc: Box<dyn Discovery + Send>,
        link: Arc<dyn CoreLink>,
    ) -> ClipEngine {
        Self::with_writer(dev, dek, settings, disc, link, Arc::new(NoWriter))
    }

    /// `settings.enabled` 为假时引擎是空壳：不监听、不公告、不浏览、不发送。
    pub fn with_writer(
        dev: String,
        dek: &Dek,
        settings: ClipSettings,
        disc: Box<dyn Discovery + Send>,
        link: Arc<dyn CoreLink>,
        writer: Arc<dyn ClipWriter>,
    ) -> ClipEngine {
        let inbox = Arc::new(Inbox {
            dev: dev.clone(),
            link,
            writer,
            state: Mutex::new(InboxState {
                settings,
                recent: VecDeque::new(),
                seen: HashSet::new(),
                received: VecDeque::new(),
                last_sent: None,
            }),
            stopped: AtomicBool::new(false),
        });
        let mut e = ClipEngine {
            dev,
            inbox,
            disc,
            peers: PeerTable::default(),
            outbox: None,
            port: None,
        };
        if settings.enabled {
            e.start(dek.lan_psk());
        }
        e
    }

    fn start(&mut self, psk: LanPsk) {
        let tag = group_tag(&psk);
        match TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).and_then(|l| {
            l.set_nonblocking(true)?;
            Ok((l.local_addr()?.port(), l))
        }) {
            Ok((port, l)) => {
                let (inbox, psk) = (self.inbox.clone(), psk.clone());
                let spawned = std::thread::Builder::new()
                    .name("sync-clip-listen".into())
                    .spawn(move || listen(l, inbox, psk));
                match spawned {
                    Ok(_) => self.port = Some(port),
                    Err(e) => log!("剪贴板监听线程启动失败: {e}"),
                }
            }
            Err(e) => log!("剪贴板局域网监听失败（只发不收）: {e}"),
        }
        if let Some(port) = self.port {
            let a = Announce {
                dev: self.dev.clone(),
                port,
                kind: ServiceKind::Clip { tag },
            };
            if let Err(e) = self.disc.announce(&a) {
                log!("公告剪贴板服务失败: {e}");
            }
        }
        match self.disc.browse(BrowseFilter {
            own_dev: self.dev.clone(),
            own_tag: Some(tag),
        }) {
            Ok(rx) => self.peers = PeerTable::follow(rx),
            Err(e) => log!("浏览局域网设备失败: {e}"),
        }
        let (tx, rx) = mpsc::channel();
        let (peers, dev, inbox) = (self.peers.clone(), self.dev.clone(), self.inbox.clone());
        let spawned = std::thread::Builder::new()
            .name("sync-clip-send".into())
            .spawn(move || send_loop(rx, peers, psk, dev, inbox));
        match spawned {
            Ok(_) => self.outbox = Some(tx),
            Err(e) => log!("剪贴板发送线程启动失败: {e}"),
        }
        log!("剪贴板同步已启动（端口 {:?}）", self.port);
    }

    /// 设置变了（自动写入等）。开关本身由宿主重建引擎。
    pub fn set_settings(&mut self, s: ClipSettings) {
        lock(&self.inbox.state).settings = s;
    }

    /// 监听到本机复制。
    pub fn on_local_copy(&mut self, text: &str, flags: CopyFlags) {
        let Some(outbox) = &self.outbox else {
            return;
        };
        {
            let mut st = lock(&self.inbox.state);
            if !st.settings.enabled {
                return;
            }
            let h = filter::text_hash(text);
            let echo = st.received.contains(&h);
            if !echo {
                st.received.clear();
            }
            if !filter::should_send(text, flags, st.last_sent.as_deref(), echo.then_some(h)) {
                return;
            }
            // 没有在线对端就不算发出过：对端上线后再复制同一内容仍要发
            if self.peers.clip().is_empty() {
                return;
            }
            st.last_sent = Some(text.to_string());
        }
        let ts = now_ms();
        let item = ClipItem {
            id: new_id(&self.dev, ts),
            from: self.dev.clone(),
            ts,
            text: text.to_string(),
        };
        log!("发出剪贴板 {}（{} 字节）", item.id, item.text.len());
        let _ = outbox.send(item);
    }

    /// 一条入站消息（监听线程走同一处理）；回应该回给对端的消息。
    pub fn on_inbound(&mut self, from: &str, m: Msg) -> Option<Msg> {
        match self.inbox.handle(from, m) {
            Verdict::Reply(r) => Some(r),
            Verdict::Ignore | Verdict::Reject => None,
        }
    }

    /// 登记刚写入系统剪贴板的内容：监听随后报上来同一内容时不发出。
    pub fn written_by_us(&mut self, text: &str) {
        lock(&self.inbox.state).remember(text);
    }

    /// 在线的同圈设备号。
    pub fn peers(&self) -> Vec<String> {
        self.peers.clip().into_iter().map(|p| p.dev).collect()
    }

    /// 监听端口；没在监听为 None。
    pub fn port(&self) -> Option<u16> {
        self.port
    }
}

impl Drop for ClipEngine {
    fn drop(&mut self) {
        self.inbox.stopped.store(true, Ordering::SeqCst);
        self.outbox = None;
        self.disc.stop();
    }
}

fn set_timeouts(s: &TcpStream, t: Duration) -> std::io::Result<()> {
    s.set_read_timeout(Some(t))?;
    s.set_write_timeout(Some(t))
}

fn listen(l: TcpListener, inbox: Arc<Inbox>, psk: LanPsk) {
    let active = Arc::new(AtomicUsize::new(0));
    while !inbox.stopped.load(Ordering::SeqCst) {
        match l.accept() {
            Ok((s, addr)) => {
                if active.load(Ordering::SeqCst) >= MAX_INBOUND {
                    continue;
                }
                active.fetch_add(1, Ordering::SeqCst);
                let (inbox, psk, active2) = (inbox.clone(), psk.clone(), active.clone());
                let spawned = std::thread::Builder::new()
                    .name("sync-clip-conn".into())
                    .spawn(move || {
                        serve(s, addr, &inbox, &psk);
                        active2.fetch_sub(1, Ordering::SeqCst);
                    });
                if spawned.is_err() {
                    active.fetch_sub(1, Ordering::SeqCst);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(POLL),
            Err(e) => {
                log!("剪贴板监听 accept 出错: {e}");
                std::thread::sleep(POLL);
            }
        }
    }
}

/// 一条入站连接：握手、逐条收、回 Ack。任何错误即关闭连接。
fn serve(s: TcpStream, addr: SocketAddr, inbox: &Inbox, psk: &LanPsk) {
    let ctl = match s
        .set_nonblocking(false)
        .and_then(|()| set_timeouts(&s, IO_TIMEOUT))
        .and_then(|()| s.try_clone())
    {
        Ok(c) => c,
        Err(_) => return,
    };
    let mut ch = match SecureChannel::accept(s, psk, &inbox.dev) {
        Ok(c) => c,
        Err(e) => {
            log!("局域网连接握手失败（{addr}）: {e}");
            return;
        }
    };
    // 握手后允许长一些的空闲，供对端复用连接
    if ctl.set_read_timeout(Some(IDLE_TIMEOUT)).is_err() {
        return;
    }
    let peer = ch.peer_dev().to_string();
    while let Ok(m) = ch.recv() {
        if inbox.stopped.load(Ordering::SeqCst) {
            break;
        }
        match inbox.handle(&peer, m) {
            Verdict::Reply(r) => {
                if ch.send(&r).is_err() {
                    break;
                }
            }
            Verdict::Ignore => {}
            Verdict::Reject => break,
        }
    }
}

fn send_loop(
    rx: Receiver<ClipItem>,
    peers: PeerTable,
    psk: LanPsk,
    dev: String,
    inbox: Arc<Inbox>,
) {
    let mut chans: HashMap<String, (SecureChannel, Instant)> = HashMap::new();
    while let Ok(item) = rx.recv() {
        if inbox.stopped.load(Ordering::SeqCst) {
            break;
        }
        let online = peers.clip();
        chans.retain(|d, _| online.iter().any(|p| &p.dev == d));
        for p in &online {
            if let Err(e) = deliver(&mut chans, p, &item, &psk, &dev) {
                log!("剪贴板 {} 发往 {} 失败: {e}", item.id, p.dev);
            }
        }
    }
}

/// 推一条给一个设备：先试复用的连接，失败（对端可能已关）再新建一次。
fn deliver(
    chans: &mut HashMap<String, (SecureChannel, Instant)>,
    p: &Peer,
    item: &ClipItem,
    psk: &LanPsk,
    dev: &str,
) -> Result<(), LanError> {
    if let Some((mut ch, used)) = chans.remove(&p.dev)
        && used.elapsed() < REUSE_FOR
        && push(&mut ch, item).is_ok()
    {
        chans.insert(p.dev.clone(), (ch, Instant::now()));
        return Ok(());
    }
    let mut ch = open(p, psk, dev)?;
    push(&mut ch, item)?;
    chans.insert(p.dev.clone(), (ch, Instant::now()));
    Ok(())
}

fn open(p: &Peer, psk: &LanPsk, dev: &str) -> Result<SecureChannel, LanError> {
    let s = TcpStream::connect_timeout(&p.addr, CONNECT_TIMEOUT)?;
    set_timeouts(&s, IO_TIMEOUT)?;
    let _ = s.set_nodelay(true);
    SecureChannel::connect(s, psk, dev)
}

fn push(ch: &mut SecureChannel, item: &ClipItem) -> Result<(), LanError> {
    ch.send(&Msg::Clip(item.clone()))?;
    loop {
        match ch.recv()? {
            Msg::Ack { id } if id == item.id => return Ok(()),
            Msg::Ping => {}
            _ => return Err(LanError::Frame),
        }
    }
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
