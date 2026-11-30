//! 剪贴板引擎：本机复制 → 过滤 → 推给同圈在线设备；局域网收到 → 去重 → 交给 core
//! （设计 docs/design/sync-clipboard.md §4、§5、§5.3）。
//!
//! 线程：
//! - 监听线程：在临时端口上接受连接，每个连接一个处理线程（握手 → 收消息 → 回 Ack）。
//! - 发送线程：按复制顺序逐条推给每个在线同圈设备，等对方 Ack；连接复用，出错即丢弃重连一次。
//!   失败的对端静默忽略（本期没有服务器兜底）。
//! - 设备表线程：见 [`super::peers`]。
//!
//! 图片（§7）：本机复制的图片进 [`ImageCache`]，只向在线同圈设备发预告（缩略图）；接收方交给 core 列出，
//! 用户点选后才经 [`ImageFetcher`] 建一条连接取原图、写进系统剪贴板。图片绝不自动拉取。
//!
//! 日志只记 id 与长度，绝不记正文。

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use wind_lan::{
    Announce, BrowseFilter, ClipItem, Discovery, ImageOffer, LanError, LanPsk, Msg, Peer,
    SecureChannel, ServiceKind, group_tag,
};
use wind_sync::crypto::Dek;
use wind_sync_ipc::{ClipNotice, ClipSettings, FromSync};

use super::filter::{self, CopyFlags, MAX_TEXT};
use super::image::{is_png, thumbnail};
use super::image_cache::MAX_IMAGE;
use super::image_share::ImageShare;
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
/// 取一张图的总时限：略短于宿主等回执的 60 秒，免得宿主已报失败、剪贴板随后又被改写。
const FETCH_DEADLINE: Duration = Duration::from_secs(55);
/// 非阻塞 accept 的轮询间隔（也是停止的最大延迟）。
pub(crate) const POLL: Duration = Duration::from_millis(50);

/// 把收到的内容写入系统剪贴板（`clip.auto_write` 时）。由剪贴板监听一侧实现。
pub trait ClipWriter: Send + Sync {
    fn write_text(&self, text: &str) -> Result<(), String>;
    /// 把 PNG 写成系统剪贴板图片（用户点选了同步来的图片）。不支持的平台返回错误。
    fn write_image(&self, _png: &[u8]) -> Result<(), String> {
        Err("本机不支持写入剪贴板图片".into())
    }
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
    /// 上一次预告出去的图片指纹（同一张重复复制不再发）。
    last_image: Option<u64>,
}

impl InboxState {
    fn remember(&mut self, text: &str) {
        self.remember_hash(filter::text_hash(text));
    }

    fn remember_hash(&mut self, h: u64) {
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
    /// 图片缓存与收到的预告：Runner 持有、跨引擎重建保留；没注入时是空的一份（复制图片不发）。
    images: Mutex<Arc<ImageShare>>,
    /// 应答过的取图请求数（测试看「从不自动拉取」）。
    served: AtomicUsize,
}

/// 图片内容指纹（只在本进程内比对）。
fn bytes_hash(b: &[u8]) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    b.hash(&mut h);
    h.finish()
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
            Msg::ImageOffer(o) => {
                if !self.valid_offer(from, &o) {
                    log!("拒收来自 {from} 的图片预告（格式不符）");
                    return Verdict::Reject;
                }
                let id = o.id.clone();
                self.accept_offer(o);
                Verdict::Reply(Msg::Ack { id })
            }
            Msg::ImageGet { id } => self.serve_image(from, id),
            Msg::Ping => Verdict::Ignore,
            // 原图只在本机主动取图的连接上出现；Ack 只该出现在发送方等回执时
            Msg::ImageData { .. } | Msg::Ack { .. } => Verdict::Ignore,
        }
    }

    fn share(&self) -> Arc<ImageShare> {
        lock(&self.images).clone()
    }

    fn valid_offer(&self, from: &str, o: &ImageOffer) -> bool {
        o.from == from
            && from != self.dev
            && !o.id.is_empty()
            && o.id.len() <= MAX_ID
            && o.size > 0
            && o.size as usize <= MAX_IMAGE
    }

    /// 记下预告并交给 core 列出；图片开关关着时只回执、不列出。不拉取原图。
    fn accept_offer(&self, o: ImageOffer) {
        {
            let mut st = lock(&self.state);
            if !st.settings.images || st.seen.contains(&o.id) {
                return;
            }
            st.seen.insert(o.id.clone());
            st.recent.push_back(o.id.clone());
            while st.recent.len() > RECENT_IDS {
                if let Some(old) = st.recent.pop_front() {
                    st.seen.remove(&old);
                }
            }
        }
        lock(&self.share().offers).push(&o.id, &o.from, o.size, Instant::now());
        log!("收到图片预告 {}（来自 {}，{} 字节）", o.id, o.from, o.size);
        self.link.send(FromSync::ClipImageOffer {
            from_name: o.from.clone(),
            from_dev: o.from,
            id: o.id,
            size: o.size,
            thumb_png: o.thumb_png,
        });
    }

    /// 同圈设备（通道已认证）来取原图：只给缓存里有的；图片开关关了或没有该 id 就关连接。
    fn serve_image(&self, from: &str, id: String) -> Verdict {
        if !lock(&self.state).settings.images {
            return Verdict::Reject;
        }
        let bytes = lock(&self.share().cache).as_ref().and_then(|c| c.get(&id));
        match bytes {
            Some(bytes) => {
                self.served.fetch_add(1, Ordering::SeqCst);
                log!("向 {from} 发送图片 {id}（{} 字节）", bytes.len());
                Verdict::Reply(Msg::ImageData { id, bytes })
            }
            None => {
                log!("{from} 要的图片 {id} 不在缓存里（已过期或从未有过）");
                Verdict::Reject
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
    outbox: Option<Sender<Msg>>,
    port: Option<u16>,
    psk: LanPsk,
}

/// 用户点选图片后取原图：可移到工作线程里用（取图要几秒，不占 Runner 主循环）。
#[derive(Clone)]
pub struct ImageFetcher {
    dev: String,
    inbox: Arc<Inbox>,
    peers: PeerTable,
    psk: LanPsk,
    /// 取一张图的总时限；过了就不再写剪贴板（宿主那头的等待已放弃）。
    deadline: Duration,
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
                last_image: None,
            }),
            stopped: AtomicBool::new(false),
            images: Mutex::new(ImageShare::new(None)),
            served: AtomicUsize::new(0),
        });
        let mut e = ClipEngine {
            dev,
            inbox,
            disc,
            peers: PeerTable::default(),
            outbox: None,
            port: None,
            psk: dek.lan_psk(),
        };
        if settings.enabled {
            e.start(e.psk.clone());
        }
        e
    }

    /// 接上 Runner 持有的图片状态（建引擎后调用）；没接时复制图片不发。
    pub fn set_image_share(&mut self, s: Arc<ImageShare>) {
        *lock(&self.inbox.images) = s;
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
            st.last_image = None;
        }
        let ts = now_ms();
        let item = ClipItem {
            id: new_id(&self.dev, ts),
            from: self.dev.clone(),
            ts,
            text: text.to_string(),
        };
        log!("发出剪贴板 {}（{} 字节）", item.id, item.text.len());
        let _ = outbox.send(Msg::Clip(item));
    }

    /// 监听到本机复制了图片（PNG）。开了图片同步才处理：缓存原图、向在线同圈设备发预告。
    /// 超过单张上限、没有在线对端时不发并提示（后者本次运行只提示一次）。
    pub fn on_local_image(&mut self, png: &[u8], flags: CopyFlags) {
        let Some(outbox) = &self.outbox else {
            return;
        };
        let h = bytes_hash(png);
        {
            let mut st = lock(&self.inbox.state);
            if !st.settings.enabled || !st.settings.images {
                return;
            }
            let echo = st.received.contains(&h);
            if !echo {
                st.received.clear();
            }
            // 剪贴板已换成图片：之后再复制同一段文字是新的一次
            st.last_sent = None;
            if flags.excluded || echo || st.last_image == Some(h) || !is_png(png) {
                return;
            }
            if png.len() > MAX_IMAGE {
                drop(st);
                log!("复制的图片 {} 字节，超过上限，不发", png.len());
                self.inbox.link.send(FromSync::ClipNotice {
                    kind: ClipNotice::ImageTooLarge,
                });
                return;
            }
            if self.peers.clip().is_empty() {
                drop(st);
                if self.inbox.share().note_lan_only() {
                    self.inbox.link.send(FromSync::ClipNotice {
                        kind: ClipNotice::ImageLanOnly,
                    });
                }
                return;
            }
            st.last_image = Some(h);
        }
        let ts = now_ms();
        let id = new_id(&self.dev, ts);
        {
            let share = self.inbox.share();
            let mut cache = lock(&share.cache);
            let Some(cache) = cache.as_mut() else {
                return;
            };
            cache.purge_expired(Instant::now());
            if let Err(e) = cache.put(&id, png) {
                log!("图片 {id} 未能缓存，不发: {e}");
                return;
            }
        }
        let offer = ImageOffer {
            id,
            from: self.dev.clone(),
            ts,
            size: png.len() as u32,
            thumb_png: thumbnail(png),
        };
        log!(
            "发出图片预告 {}（{} 字节，缩略图 {} 字节）",
            offer.id,
            offer.size,
            offer.thumb_png.len()
        );
        let _ = outbox.send(Msg::ImageOffer(offer));
    }

    /// 取原图用的句柄。
    pub fn image_fetcher(&self) -> ImageFetcher {
        ImageFetcher {
            dev: self.dev.clone(),
            inbox: self.inbox.clone(),
            peers: self.peers.clone(),
            psk: self.psk.clone(),
            deadline: FETCH_DEADLINE,
        }
    }

    /// 应答过的取图请求数。
    #[cfg(test)]
    pub(crate) fn images_served(&self) -> usize {
        self.inbox.served.load(Ordering::SeqCst)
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

impl ImageFetcher {
    /// 向预告它的设备取原图并写进系统剪贴板，回原图字节数。只在用户点选时调用。
    pub fn fetch(&self, id: &str) -> Result<usize, String> {
        let end = Instant::now() + self.deadline;
        {
            let st = lock(&self.inbox.state);
            if !st.settings.enabled || !st.settings.images {
                return Err("未开启图片同步".into());
            }
        }
        let (from, size) = lock(&self.inbox.share().offers)
            .get(id, Instant::now())
            .ok_or("这张图片已不在列表里")?;
        let peer = self
            .peers
            .clip()
            .into_iter()
            .find(|p| p.dev == from)
            .ok_or("对方设备不在线（图片仅在同一局域网内同步）")?;
        let bytes = self
            .get(&peer, id, end)
            .map_err(|e| format!("从 {from} 取图片失败（可能已过期）: {e}"))?;
        if Instant::now() >= end {
            log!("图片 {id} 到得太晚（超过 {:?}），不写剪贴板", self.deadline);
            return Err("取图片超时".into());
        }
        if bytes.len() > size as usize || bytes.len() > MAX_IMAGE || !is_png(&bytes) {
            log!(
                "{from} 发来的图片 {id} 与预告不符（{} 字节，预告 {size}），丢弃",
                bytes.len()
            );
            return Err("对方发来的图片与预告不符".into());
        }
        // 先记指纹再写剪贴板：监听可能在写入返回前就报上来
        {
            let mut st = lock(&self.inbox.state);
            st.remember_hash(bytes_hash(&bytes));
            st.last_sent = None;
            st.last_image = None;
        }
        self.inbox.writer.write_image(&bytes)?;
        log!("图片 {id} 已写入系统剪贴板（{} 字节）", bytes.len());
        Ok(bytes.len())
    }

    fn get(&self, peer: &Peer, id: &str, end: Instant) -> Result<Vec<u8>, LanError> {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(LanError::Io(std::io::ErrorKind::TimedOut.into()));
        }
        let mut ch = open_within(peer, &self.psk, &self.dev, left.min(IO_TIMEOUT))?;
        // 发现到的设备号须与握手认证的一致：同圈的别台设备不能冒名应答
        if ch.peer_dev() != peer.dev {
            log!(
                "取图片时对端自报 {}，与发现的 {} 不符，放弃",
                ch.peer_dev(),
                peer.dev
            );
            return Err(LanError::Frame);
        }
        ch.send(&Msg::ImageGet { id: id.into() })?;
        match ch.recv()? {
            Msg::ImageData { id: got, bytes } if got == id => Ok(bytes),
            _ => Err(LanError::Frame),
        }
    }

    /// 改总时限（测试用短时限看迟到的原图不被写入）。
    #[cfg(test)]
    pub(crate) fn with_deadline(mut self, d: Duration) -> Self {
        self.deadline = d;
        self
    }

    /// 这段内容的指纹是否已登记为「刚写入」（测试看写入前是否已登记）。
    #[cfg(test)]
    pub(crate) fn remembers(&self, bytes: &[u8]) -> bool {
        lock(&self.inbox.state)
            .received
            .contains(&bytes_hash(bytes))
    }
}

fn msg_id(m: &Msg) -> &str {
    match m {
        Msg::Clip(c) => &c.id,
        Msg::ImageOffer(o) => &o.id,
        Msg::ImageGet { id } | Msg::ImageData { id, .. } | Msg::Ack { id } => id,
        Msg::Ping => "",
    }
}

fn send_loop(rx: Receiver<Msg>, peers: PeerTable, psk: LanPsk, dev: String, inbox: Arc<Inbox>) {
    let mut chans: HashMap<String, (SecureChannel, Instant)> = HashMap::new();
    while let Ok(item) = rx.recv() {
        if inbox.stopped.load(Ordering::SeqCst) {
            break;
        }
        let online = peers.clip();
        chans.retain(|d, _| online.iter().any(|p| &p.dev == d));
        for p in &online {
            if let Err(e) = deliver(&mut chans, p, &item, &psk, &dev) {
                log!("剪贴板 {} 发往 {} 失败: {e}", msg_id(&item), p.dev);
            }
        }
    }
}

/// 推一条给一个设备：先试复用的连接，失败（对端可能已关）再新建一次。
fn deliver(
    chans: &mut HashMap<String, (SecureChannel, Instant)>,
    p: &Peer,
    item: &Msg,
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
    open_within(p, psk, dev, IO_TIMEOUT)
}

/// 连接并握手，连接与每次读写都不超过 `io`。
fn open_within(p: &Peer, psk: &LanPsk, dev: &str, io: Duration) -> Result<SecureChannel, LanError> {
    let s = TcpStream::connect_timeout(&p.addr, CONNECT_TIMEOUT.min(io))?;
    set_timeouts(&s, io)?;
    let _ = s.set_nodelay(true);
    SecureChannel::connect(s, psk, dev)
}

fn push(ch: &mut SecureChannel, item: &Msg) -> Result<(), LanError> {
    ch.send(item)?;
    loop {
        match ch.recv()? {
            Msg::Ack { id } if id == msg_id(item) => return Ok(()),
            Msg::Ping => {}
            _ => return Err(LanError::Frame),
        }
    }
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "engine_image_tests.rs"]
mod image_tests;
