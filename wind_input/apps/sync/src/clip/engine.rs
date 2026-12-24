//! 剪贴板引擎：本机复制 → 过滤 → 推给同圈在线设备；局域网收到 → 去重 → 交给 core
//! （设计 docs/design/sync-clipboard.md §4、§5、§5.3）。
//!
//! 线程：
//! - 监听线程：在临时端口上接受连接，每个连接一个处理线程（握手 → 收消息 → 回 Ack）。
//! - 发送线程：本机复制先排进 [`ClipBacklog`]（Runner 持有，跨引擎重建保留），再按复制顺序推给每个在线
//!   同圈设备（各台并行），等对方 Ack 后记为该设备已收到；连接复用，出错即丢弃重连一次。每次推送有总时限，
//!   失败的设备退避，见 [`send_loop`]。发现到某台同圈设备上线时，把它还没确认的条目按序补发（最近 10 条、
//!   10 分钟内）。没有服务器兜底。
//! - 设备表线程：见 [`super::peers`]。
//!
//! 图片（§7）：本机复制的图片进 [`ImageCache`]，只向在线同圈设备发预告（缩略图）；接收方交给 core 列出，
//! 用户点选后才经 [`ImageFetcher`] 建一条连接取原图、写进系统剪贴板。广播的图片绝不自动拉取；唯一的例外是
//! 定向预告（`ImageOffer.direct`，本机已不再发出）：接收方（开着图片同步时）收到即在后台预取原图进本机缓存，不写剪贴板。
//!
//! 「发送到」（docs/design/sync-clipboard.md §5.5、docs/design/sync-transfer.md）：一条文字或一张图片只向
//! 选定的一台同圈设备发 [`FileOffer`]，正文进图片缓存只给它取（取数沿用 `ImageGet`/`ImageChunk`）；
//! 经发送线程同步取结果（[`ClipSender::send_to`]），不进待补发队列、不广播，不看「同步图片」开关。
//!
//! 接收端收到 [`FileOffer`] 即回 Ack，再交给预取线程取数：≤ 16 KiB 的文本写系统剪贴板，其余逐块写进
//! 接收目录里的 `.qfpart`，收齐后以不覆盖的方式改成最终名（见 [`PartFile`]）。
//!
//! 任意文件（第二步，开关 `any-file`）：发送端登记文件源、对方来取时逐块读出（见 [`outgoing`]）；
//! 接收端按自动接收上限直接取或进待确认表，拒绝 / 作废 / 取消经 `Msg::Reject` 告诉对方（见 [`incoming`]）。
//!
//! 日志只记 id 与长度，绝不记正文。

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use wind_lan::{
    Announce, BrowseFilter, CAP_FILES, CAP_TEXT, Caps, ClipItem, Discovery, FileKind, FileOffer,
    Hello, ImageOffer, LanError, LanPsk, MAX_FILE, Msg, PROTO_MIN, PROTO_VERSION, Peer,
    REJECT_FILES_OFF, REJECT_TEXT_OFF, SecureChannel, ServiceKind, group_tag, reject_code,
};
use wind_sync::crypto::Dek;
use wind_sync_ipc::{ANY_FILE, ClipNotice, ClipSettings, FromSync, TransferKind};

use super::backlog::ClipBacklog;
use super::filter::{self, CopyFlags, MAX_TEXT};
use super::image::{is_png, thumbnail};
use super::image_cache::{Audience, MAX_IMAGE};
use super::image_share::{ImageShare, SendSlot};
use super::peers::{PeerTable, compatible, takes_files, takes_text};
use crate::link::CoreLink;
use crate::local::lock;
use crate::log::{debug_log, log};
use crate::transfer::dir::configured_dir;
use crate::transfer::name::{
    PART_SUFFIX, default_name, ext_for_mime, local_offset_secs, sanitize, sniff_image_mime,
    unique_path,
};
use crate::transfer::record::{Direction, TransferLog, TransferRecord, TransferState};

#[path = "incoming.rs"]
mod incoming;
#[path = "outgoing.rs"]
mod outgoing;

pub use incoming::DISABLED_MSG as TRANSFER_DISABLED;
use incoming::{PendingIn, RecvCtl, SpaceFn};
pub use outgoing::FileSource;
use outgoing::OutSource;

/// 预取排队上限（不含在途的一张）；满了丢弃，点选时再取。
const PREFETCH_QUEUE: usize = 4;
/// 预取遇到发送方忙时至多重试几次（间隔从 [`PREFETCH_RETRY`] 起逐次翻倍）。
const PREFETCH_RETRIES: u32 = 3;
/// 预取重试的首次间隔。
const PREFETCH_RETRY: Duration = Duration::from_secs(1);

/// 去重记住的最近 id 数。
pub const RECENT_IDS: usize = 256;
/// id 长度上限（设备号 + 时间戳 + 随机，远小于此）。
const MAX_ID: usize = 160;
/// 同时处理的入站连接上限：局域网里的陌生设备不能靠开连接耗尽线程。
const MAX_INBOUND: usize = 16;
/// 握手与单条收发（含等 Ack）的读写超时。
pub(crate) const IO_TIMEOUT: Duration = Duration::from_secs(5);
/// 建连超时。
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// 入站连接空闲多久后关闭（已收到过一条合规消息之后）。
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// 入站连接从接受到收到第一条合规消息的总时限：没有密钥的设备慢吐字节、重放握手都占不住名额。
pub(crate) const HANDSHAKE_DEADLINE: Duration = Duration::from_secs(10);
/// 取图时等预告方出现在设备表里的上限（引擎刚重建、对端还没被重新发现）。
const FETCH_PEER_WAIT: Duration = Duration::from_secs(5);
/// 来源设备名显示长度上限（字符）。
const MAX_NAME: usize = 24;
/// 出站连接空闲多久后不再复用（短于对端的 [`IDLE_TIMEOUT`]，免得撞上对端正在关）。
const REUSE_FOR: Duration = Duration::from_secs(45);
/// 原图每块的大小（协议允许到 [`wind_lan::MAX_IMAGE_CHUNK`]；块小一点，单块的读写超时才好定）。
const IMAGE_CHUNK: usize = 1024 * 1024;
/// 原图逐块收发时单块的读写超时：1 MiB 在 30 秒内到即可（约 35 KiB/s）。
const CHUNK_IO_TIMEOUT: Duration = Duration::from_secs(30);
/// 推一条给一台设备的总时限：连接、握手、发送与等 Ack 都算在内。
pub(crate) const DELIVER_DEADLINE: Duration = Duration::from_secs(8);
/// 同时推送的设备数上限。
const MAX_PARALLEL_SENDS: usize = 4;
/// 推送失败后多久内不再试这台设备（连续失败逐次翻倍）。
const BACKOFF_BASE: Duration = Duration::from_secs(4);
/// 退避的上限。
const BACKOFF_MAX: Duration = Duration::from_secs(60);
/// 非阻塞 accept 的轮询间隔（只剩配对窗口在用，窗口开着时才轮询）。
pub(crate) const POLL: Duration = Duration::from_millis(50);
/// accept 出错（如文件描述符耗尽）后歇多久再接。
const ACCEPT_ERROR_PAUSE: Duration = Duration::from_secs(1);

/// 把收到的内容写入系统剪贴板（`clip.auto_write` 时）。由剪贴板监听一侧实现。
pub trait ClipWriter: Send + Sync {
    fn write_text(&self, text: &str) -> Result<(), String>;
    /// 把 PNG 写成系统剪贴板图片（用户点选了同步来的图片）。不支持的平台返回错误。
    fn write_image(&self, _png: &[u8]) -> Result<(), String> {
        Err("本机不支持写入剪贴板图片".into())
    }
    /// 一次能写进剪贴板的最大图片字节数；None = 不受限（X11 受单个请求长度限制）。
    fn max_image_write(&self) -> Option<usize> {
        None
    }
}

/// 没有剪贴板监听时的占位：什么都不写。
pub struct NoWriter;

impl ClipWriter for NoWriter {
    fn write_text(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// `<dev>-<毫秒时间戳>-<4 位随机 hex>`。
pub(super) fn new_id(dev: &str, ms: u64) -> String {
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

/// 本机对外说的能力：按设置的有效开关（总开关与子开关都开）给令牌，握手与 mDNS 公告共用。
fn caps_for(s: &ClipSettings) -> Caps {
    let mut t = Vec::new();
    if s.text_active() {
        t.push(CAP_TEXT);
    }
    if s.files_active() {
        t.push(CAP_FILES);
    }
    Caps::from_tokens(t)
}

struct InboxState {
    settings: ClipSettings,
    /// 上一次预告出去的图片指纹（同一张重复复制不再发）。
    last_image: Option<u64>,
}

/// 对端自报的设备号拿来显示前的清洗：去掉控制字符、换行与双向文本控制符，截到 [`MAX_NAME`] 个字符。
/// 它会进 toast、`cojt` 候选与 Android 提示，不能让对端插入换行或倒转显示方向。
pub fn display_name(raw: &str) -> String {
    let bidi = |c: char| matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    let s: String = raw
        .chars()
        .filter(|c| !c.is_control() && !bidi(*c))
        .take(MAX_NAME)
        .collect();
    let s = s.trim().to_string();
    if s.is_empty() { "?".into() } else { s }
}

/// 收齐进入收尾、保存之前调用：参数为 id（测试用）。
#[cfg(test)]
type FinishHook = Arc<dyn Fn(&str) + Send + Sync>;

/// 收件处理：监听线程与 [`ClipEngine::on_inbound`] 共用。
struct Inbox {
    dev: String,
    link: Arc<dyn CoreLink>,
    writer: Arc<dyn ClipWriter>,
    state: Mutex<InboxState>,
    stopped: AtomicBool,
    /// 图片缓存与收到的预告：Runner 持有、跨引擎重建保留；没注入时是空的一份（复制图片不发）。
    images: Mutex<Arc<ImageShare>>,
    /// 待补发队列、发送过滤与去重：Runner 持有、跨引擎重建保留；没注入时是引擎自己的一份。
    backlog: Mutex<Arc<ClipBacklog>>,
    /// 应答过的取图请求数（测试看「从不自动拉取」）。
    served: AtomicUsize,
    /// 发一张原图的总时限（测试用短值）；没设时按大小定（[`wind_sync_ipc::clip_fetch_deadline`]）。
    send_deadline: Mutex<Option<Duration>>,
    /// 推一条给一台设备（连接、握手、发送、等 Ack）的总时限。
    deliver_deadline: Mutex<Duration>,
    /// 推送失败后的首次退避（测试用短值）。
    backoff_base: Mutex<Duration>,
    /// 发送线程的出站连接，停掉时关掉。
    inflight: Inflight,
    /// 只计次数的运行计数（耗电排查用，停掉时以调试级记一行）。
    stats: ClipStats,
    /// 交给预取线程的工作（定向图片预取、互传接收，至多排 [`PREFETCH_QUEUE`] 条）；引擎停掉时置空，预取线程随之退出。
    prefetch: Mutex<Option<SyncSender<Job>>>,
    /// 正在预取的 id；预取结束时清掉并叫醒在等它的点选。
    prefetching: Mutex<Option<String>>,
    prefetch_done: Condvar,
    /// 排在预取队列里、还没轮到的 id：被先点选取到时，原图存作预取结果，出队时就不再取。
    prefetch_queued: Mutex<HashSet<String>>,
    /// 预取重试的首次间隔（测试用短值）。
    prefetch_retry: Mutex<Duration>,
    /// 互传的接收目录与传输记录。
    transfer: Mutex<TransferCfg>,
    /// 回执前就拒掉的互传 id（发送方换连接重发时仍拒，不误回执）。
    refused: Mutex<std::collections::VecDeque<String>>,
    /// 接收目录检查（可替换）与还挂着没返回的检查数（目录、空间共用，至多 [`incoming::MAX_CHECKS`]）。
    dir_check: Mutex<DirCheck>,
    checks: Arc<AtomicUsize>,
    /// 落盘写入的字节上限（测试模拟磁盘写满）。
    #[cfg(test)]
    disk_quota: Mutex<Option<u64>>,
    /// 「发送到」发出、对方还没取完的 id → 最晚算到何时（见 [`ClipSender::pending_outgoing`]）。
    outgoing: Mutex<HashMap<String, Instant>>,
    /// 一份未取完的发送最多算多久（测试用短值）。
    outgoing_ttl: Mutex<Duration>,
    /// 自身的弱引用：后台线程（作废计时、通知对端）要持有引擎。
    me: OnceLock<Weak<Inbox>>,
    /// 设备表与局域网密钥（启动后才有）：拒绝 / 取消要拨给对端。
    net: Mutex<Option<(PeerTable, LanPsk)>>,
    /// 发送端：「发送到」的任意文件源，按 id（见 [`OutSource`]）。
    out_sources: Mutex<HashMap<String, Arc<OutSource>>>,
    /// 接收端：等用户确认的任意文件，按到达先后（至多 [`incoming::MAX_PENDING`] 条）。
    pending_in: Mutex<Vec<PendingIn>>,
    /// 接收端：排队或正在收的任意文件，按 id（取消用）。
    receiving: Mutex<HashMap<String, Arc<RecvCtl>>>,
    /// 最近作废的待确认（之后第一次再接受时报「已过期」）。
    expired_ids: Mutex<VecDeque<TransferRecord>>,
    /// 发送端最近发完的（id → 记录、目标设备号）：接收方收齐前取消、通知晚到时改记取消。
    out_done: Mutex<VecDeque<(TransferRecord, String)>>,
    /// 用户接受的大文件（超过自动接收上限）正在收的 id：同时只收一份，在独立线程里。
    big_file: Mutex<Option<String>>,
    /// 最近写出的传输记录（列记录时与文件合并，不必等记录线程写完）。
    recent: Mutex<Vec<TransferRecord>>,
    /// 待确认多久作废（测试用短值）；发送端的文件源多留五分之一。
    pending_ttl: Mutex<Duration>,
    /// 剩余空间查询（测试注入）。
    space: Mutex<SpaceFn>,
    /// 收一份文件按几份大小查磁盘（[`LanEnv::space_copies`]）。
    space_copies: AtomicU64,
    /// 作废计时线程是否在跑；有新的到期项或引擎停掉时叫醒它。
    timer: Mutex<bool>,
    timer_cv: Condvar,
    /// 发送文件时每块之前调用（测试用：放慢、截断源文件）。
    #[cfg(test)]
    serve_hook: Mutex<Option<outgoing::ServeHook>>,
    /// 收齐、进入收尾之后、保存之前调用：参数为 id（测试用）。
    #[cfg(test)]
    finish_hook: Mutex<Option<FinishHook>>,
    /// 发送文件用过的最大读缓冲（测试看不整份读进内存）。
    #[cfg(test)]
    max_file_buf: AtomicUsize,
    /// 不起作废计时线程（测试看接受时的到期判断）。
    #[cfg(test)]
    timer_off: AtomicBool,
}

/// 一份「发送到」对方迟迟不取时最多算多久在途。
const OUTGOING_TTL: Duration = Duration::from_secs(5 * 60);

/// 记住的被拒互传 id 数。
const RECENT_REFUSED: usize = 32;

/// 互传落盘的配置：没有接收目录时文件类内容收不了；没有记录文件时不记。
#[derive(Default)]
struct TransferCfg {
    dir: Option<PathBuf>,
    /// 记录线程的入口（追加不在连接线程上做）；没配记录文件为 None。
    records: Option<Sender<RecordJob>>,
    /// 记录文件（列出记录用）。
    log: Option<Arc<TransferLog>>,
}

/// 记录线程的工作。
enum RecordJob {
    Append(TransferRecord),
    /// 之前排的都写完后回一声（测试用）。
    #[cfg_attr(not(test), allow(dead_code))]
    Flush(Sender<()>),
    /// 之前排的都写完后清掉已结束的记录，回清掉的条数：之后追加的不会把清掉的带回来。
    Clear(Sender<std::io::Result<usize>>),
    /// 停住记录线程直到收到一声（测试用：攒住排队的追加）。
    #[cfg(test)]
    #[cfg_attr(not(feature = "any-file"), allow(dead_code))]
    Hold(mpsc::Receiver<()>),
}

/// 回执前检查接收目录的时限：慢速网络盘卡住时按不可用回忙，不拖住连接线程。
const DIR_CHECK_TIMEOUT: Duration = Duration::from_secs(2);
/// 接收目录里本功能遗留的临时文件多旧算残留（引擎启动时清掉）。
const STALE_PART_AGE: Duration = Duration::from_secs(24 * 3600);

/// 有时限检查的结果：可用 / 不可用 / 没查成（超时、同时挂着的检查太多）。
pub(super) enum Probe<T> {
    Yes(T),
    No,
    Unknown,
}

/// 判断接收目录能否用（不存在就建）。可替换（测试注入会卡住的检查）。
type DirCheck = Arc<dyn Fn(&Path) -> bool + Send + Sync>;

fn usable_dir(dir: &Path) -> bool {
    if let Err(e) = fs::create_dir_all(dir) {
        log!("接收目录 {} 不可用: {e}", dir.display());
        return false;
    }
    dir.is_dir()
}

/// 删掉 `dir` 顶层 mtime 早于 `now - max_age` 的 `*.qfpart`：只删普通文件、不跟随链接，回删掉的个数。
fn clean_stale_parts(dir: &Path, now: std::time::SystemTime, max_age: Duration) -> usize {
    let Ok(rd) = fs::read_dir(dir) else {
        return 0;
    };
    let mut n = 0;
    for e in rd.flatten() {
        let name = e.file_name();
        if !name.to_string_lossy().ends_with(PART_SUFFIX) {
            continue;
        }
        // DirEntry 的类型与 symlink_metadata 都不跟随链接
        let Ok(meta) = fs::symlink_metadata(e.path()) else {
            continue;
        };
        if !meta.file_type().is_file() {
            continue;
        }
        let old = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .is_some_and(|age| age > max_age);
        if old && fs::remove_file(e.path()).is_ok() {
            n += 1;
        }
    }
    n
}

/// 预取线程的工作。
enum Job {
    /// 定向图片预取（id）。
    Prefetch(String),
    /// 互传接收。
    Receive(Incoming),
}

/// 一次互传接收：记录模板（`ts` 固定为开始时刻）、来源与落点。
struct Incoming {
    rec: TransferRecord,
    from: String,
    /// 预告的来源地址：同圈有同号设备时据此挑取数对象。
    ip: Option<IpAddr>,
    kind: FileKind,
    to: Target,
    /// 任意文件（第二步）的控制：取消、进度、状态上报；第一步的图片与文本为 None。
    ctl: Option<Arc<RecvCtl>>,
}

enum Target {
    /// 短文本：内存收齐后写系统剪贴板。
    Clipboard,
    /// 存进接收目录。
    Dir(PathBuf),
}

/// 引擎各线程醒来 / 干活的次数。空闲时（没有连接、没有复制）各项都不该增长。
#[derive(Default)]
pub(crate) struct ClipStats {
    /// 监听线程从 accept 返回的次数（含停止时的自连）。
    pub(crate) listen_wakeups: AtomicUsize,
    /// 握手看门狗醒来的次数。
    pub(crate) watchdog_wakeups: AtomicUsize,
    /// 发送线程取到的工作数。
    pub(crate) send_jobs: AtomicUsize,
    /// 接受的入站连接数。
    pub(crate) inbound: AtomicUsize,
    /// 推送失败次数。
    pub(crate) push_failures: AtomicUsize,
    /// 预取失败（含放弃）次数。
    pub(crate) prefetch_failures: AtomicUsize,
}

fn bump(c: &AtomicUsize) {
    c.fetch_add(1, Ordering::Relaxed);
}

/// 本进程起过 / 停过几次引擎（移动端键盘反复弹出收起时看重建得勤不勤）。
static STARTS: AtomicUsize = AtomicUsize::new(0);
static STOPS: AtomicUsize = AtomicUsize::new(0);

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
    /// 回原图：逐块发出（见 [`send_image`]）；`slot` 是发送名额，发完才归还。
    Image {
        id: String,
        bytes: Vec<u8>,
        slot: SendSlot,
        /// 「发送到」发出的：不受图片开关限制。
        direct: bool,
    },
    /// 发任意文件：从文件源逐块读出发送（见 [`outgoing`]）。
    File {
        id: String,
        src: Arc<OutSource>,
        slot: SendSlot,
    },
    Ignore,
    /// 取图请求但发送名额已满：回一条「忙」再关连接（不解密、不分配）。
    Busy(String),
    /// 不合规：关掉连接。
    Reject,
}

impl Inbox {
    /// 本机此刻的握手自我介绍：能力随设置走，新建连接即用最新的。
    fn hello(&self) -> Hello {
        Hello {
            dev: self.dev.clone(),
            proto: PROTO_VERSION,
            min: PROTO_MIN,
            caps: caps_for(&lock(&self.state).settings),
        }
    }

    /// `ip` 是连接的来源地址（经 [`ClipEngine::on_inbound`] 进来的没有）。
    fn handle(&self, from: &str, ip: Option<IpAddr>, m: Msg) -> Verdict {
        match m {
            Msg::Clip(item) => {
                if !self.valid(from, &item) {
                    log!("拒收来自 {from} 的剪贴板（格式不符）");
                    return Verdict::Reject;
                }
                let id = item.id.clone();
                // 同步剪贴板关着：明确拒收，对端据此记下我们没开（不重试、不入积压）
                if !lock(&self.state).settings.text_active() {
                    log!("同步剪贴板已关，拒收来自 {from} 的剪贴板 {id}");
                    return Verdict::Reply(Msg::Reject {
                        id,
                        reason: REJECT_TEXT_OFF.into(),
                    });
                }
                self.accept(item);
                Verdict::Reply(Msg::Ack { id })
            }
            Msg::FileOffer(o) => {
                if !self.valid_file_offer(from, &o) {
                    log!("拒收来自 {from} 的文件预告（格式不符）");
                    return Verdict::Reject;
                }
                let id = o.id.clone();
                // 文件互传关着：明确拒收，发送方即按「对方未开启文件互传」失败，不存盘
                if !lock(&self.state).settings.files_active() {
                    log!("文件互传已关，拒收来自 {from} 的预告 {id}");
                    return Verdict::Reply(Msg::Reject {
                        id,
                        reason: REJECT_FILES_OFF.into(),
                    });
                }
                // 先回执、后取数：回执不等下载；回执前已知收不成的回「忙」，发送方即按失败返回
                if self.accept_file(o, ip) {
                    Verdict::Reply(Msg::Ack { id })
                } else {
                    Verdict::Reply(Msg::Busy { id })
                }
            }
            Msg::ImageOffer(o) => {
                if !self.valid_offer(from, &o) {
                    log!("拒收来自 {from} 的图片预告（格式不符）");
                    return Verdict::Reject;
                }
                let id = o.id.clone();
                if !lock(&self.state).settings.text_active() {
                    log!("同步剪贴板已关，拒收来自 {from} 的图片预告 {id}");
                    return Verdict::Reply(Msg::Reject {
                        id,
                        reason: REJECT_TEXT_OFF.into(),
                    });
                }
                self.accept_offer(o);
                Verdict::Reply(Msg::Ack { id })
            }
            Msg::ImageGet { id } => self.serve_image(from, ip, id),
            Msg::Reject { id, reason } if ANY_FILE => {
                if id.is_empty() || id.len() > MAX_ID {
                    return Verdict::Reject;
                }
                self.on_reject(from, &id, &reason);
                Verdict::Reply(Msg::Ack { id })
            }
            Msg::Ping => Verdict::Ignore,
            // 对端更新、本机不认识的消息：有 id 就回「不支持」，让对方按版本较旧处理；没有就忽略。
            // 都不断开，同一通道上其它消息照常
            Msg::Unknown { t, id } => {
                log!("忽略来自 {from} 的未知消息类型 {t}");
                match id {
                    Some(id) => Verdict::Reply(Msg::Reject {
                        id,
                        reason: wind_lan::REJECT_UNSUPPORTED.into(),
                    }),
                    None => Verdict::Ignore,
                }
            }
            // 原图只在本机主动取图的连接上出现；Ack 只该出现在发送方等回执时；开关关着不认拒绝
            Msg::ImageChunk { .. } | Msg::Ack { .. } | Msg::Busy { .. } | Msg::Reject { .. } => {
                Verdict::Ignore
            }
        }
    }

    /// 在途发送 +1（重复登记同一 id 只算一次）。
    fn outgoing_add(&self, id: &str) {
        let until = Instant::now() + *lock(&self.outgoing_ttl);
        lock(&self.outgoing).insert(id.to_string(), until);
    }

    /// 在途发送 −1：取完、发不成或已无从可取时调用；不在册的 id 无事发生（幂等）。
    fn outgoing_done(&self, id: &str) {
        lock(&self.outgoing).remove(id);
    }

    /// 在途发送数：过了时限的先清掉；引擎已停为 0。
    fn outgoing_count(&self) -> usize {
        if self.stopped.load(Ordering::SeqCst) {
            return 0;
        }
        let now = Instant::now();
        let mut m = lock(&self.outgoing);
        m.retain(|_, until| now < *until);
        m.len()
    }

    fn share(&self) -> Arc<ImageShare> {
        lock(&self.images).clone()
    }

    /// 图片缓存的单张 / 总量上限跟着设置走。
    fn apply_cache_limit(&self) {
        let limit = lock(&self.state).settings.image_limit();
        if let Some(c) = lock(&self.share().cache).as_mut() {
            c.set_single_limit(limit);
        }
    }

    fn backlog(&self) -> Arc<ClipBacklog> {
        lock(&self.backlog).clone()
    }

    /// 设备号可以与本机相同（同型号设备撞号）：通道已认证且本机从不连自己（浏览按实例号排除自己），
    /// 认证过的对端就是别的设备。本机发出的 id 回到这里才算自己的（见 [`Inbox::own_id`]）。
    /// 大小只按协议的绝对上限 [`MAX_IMAGE`] 判合规；本机设的上限在 [`Inbox::accept_offer`] 里另看。
    fn valid_offer(&self, from: &str, o: &ImageOffer) -> bool {
        o.from == from
            && !o.id.is_empty()
            && o.id.len() <= MAX_ID
            && o.size > 0
            && o.size as usize <= MAX_IMAGE
    }

    /// 互传预告：来源与通道一致、id 与大小在协议限额内（名与 mime 的长度解码时已校验）。
    /// 图片的 mime 须是认得的图片类型（扩展名只从它来）；任意文件只在开关打开时收。
    /// 文本不按 [`MAX_TEXT`] 拦：更长的存 `.txt`，受单张上限约束（见 [`Inbox::accept_file`]）。
    fn valid_file_offer(&self, from: &str, o: &FileOffer) -> bool {
        let kind_ok = match o.kind {
            FileKind::Image => image_ext(&o.mime).is_some(),
            FileKind::Text => true,
            FileKind::File => ANY_FILE,
        };
        kind_ok
            && o.from == from
            && !o.id.is_empty()
            && o.id.len() <= MAX_ID
            && o.size > 0
            && o.size <= MAX_FILE
    }

    /// 收下互传预告，回是否回执（假 = 回「忙」，发送方即按失败返回）。总开关关着回忙；同 id 只收一次
    /// （先前拒过的再来仍拒）；超过本机单张上限的提示一次后回忙。≤ 16 KiB 的文本写剪贴板，其余要有可用的接收目录；
    /// 接收目录不可用、排不进接收队列时报失败、不取数、不回执。`ip` 是预告来源地址（撞号时取数用）。
    fn accept_file(&self, o: FileOffer, ip: Option<IpAddr>) -> bool {
        if o.kind == FileKind::File {
            return self.accept_any_file(o, ip);
        }
        let settings = lock(&self.state).settings.clone();
        if !settings.enabled {
            return false;
        }
        if !self.backlog().first_sight(&o.id) {
            let refused = lock(&self.refused).contains(&o.id);
            log!("重复的文件预告 {}，已忽略", o.id);
            return !refused;
        }
        let to_clip = o.kind == FileKind::Text && o.size as usize <= MAX_TEXT;
        let mut rec = TransferRecord {
            id: o.id.clone(),
            dir: Direction::In,
            peer: display_name(&o.from),
            name: landing_name(&o),
            size: o.size,
            ts: now_ms(),
            state: TransferState::Active,
            path: String::new(),
        };
        // 一步还没有确认界面：图片与长文本都按单张上限拦
        if !to_clip && o.size > settings.image_limit() as u64 {
            let max_mb = (settings.image_limit() >> 20) as u32;
            log!(
                "来自 {} 的文件预告 {}（{} 字节）超过本机上限 {max_mb} MB，不接收",
                o.from,
                o.id,
                o.size
            );
            if settings.notify != wind_sync_ipc::ClipNotify::Off {
                self.link.send(FromSync::ClipNotice {
                    kind: ClipNotice::IncomingTooLarge { max_mb },
                });
            }
            rec.state = TransferState::Rejected;
            self.record(&rec);
            self.remember_refused(&o.id);
            return false;
        }
        log!(
            "收到文件预告 {}（来自 {}，{} 字节，{:?}）",
            o.id,
            o.from,
            o.size,
            o.kind
        );
        let to = if to_clip {
            Target::Clipboard
        } else {
            match self.receive_dir() {
                Some(d) => Target::Dir(d),
                None => {
                    self.refuse(&rec, "无法使用接收目录");
                    return false;
                }
            }
        };
        self.record(&rec);
        let job = Job::Receive(Incoming {
            rec,
            from: o.from,
            ip,
            kind: o.kind,
            to,
            ctl: None,
        });
        let sent = match lock(&self.prefetch).as_ref() {
            Some(tx) => tx.try_send(job).map_err(|e| match e {
                TrySendError::Full(j) => (j, "接收队列已满，请稍后重发"),
                TrySendError::Disconnected(j) => (j, "无法接收（接收线程未运行）"),
            }),
            None => Err((job, "无法接收（接收线程未运行）")),
        };
        if let Err((Job::Receive(inc), why)) = sent {
            self.refuse(&inc.rec, why);
            return false;
        }
        true
    }

    /// 回执前就收不成：记下 id（同 id 重发仍拒），报失败。
    fn refuse(&self, rec: &TransferRecord, reason: &str) {
        self.remember_refused(&rec.id);
        self.fail_receive(rec, reason);
    }

    fn remember_refused(&self, id: &str) {
        let mut r = lock(&self.refused);
        if r.len() >= RECENT_REFUSED {
            r.pop_front();
        }
        r.push_back(id.to_string());
    }

    /// 可用的接收目录（不存在就建）：设置里配了用设置（运行中改了即时生效），否则用宿主给的默认目录；
    /// 都没有、建不了或不是目录为 None。
    /// 检查在辅助线程里做、至多等 [`DIR_CHECK_TIMEOUT`]：慢速网络盘卡住时按不可用；上一次检查还没返回也按不可用。
    fn receive_dir(&self) -> Option<PathBuf> {
        match self.probe_dir() {
            Probe::Yes(d) => Some(d),
            Probe::No | Probe::Unknown => None,
        }
    }

    /// 同 [`Inbox::receive_dir`]，但分清「不可用」与「没查成」（超时、同时挂着的检查太多）。
    fn probe_dir(&self) -> Probe<PathBuf> {
        let Some(dir) = self.effective_dir() else {
            return Probe::No;
        };
        let check = lock(&self.dir_check).clone();
        let d = dir.clone();
        let what = format!("接收目录 {}", dir.display());
        match self.bounded(&what, move || check(&d)) {
            Some(true) => Probe::Yes(dir),
            Some(false) => Probe::No,
            None => Probe::Unknown,
        }
    }

    /// 设置里配了用设置，否则用宿主给的默认目录。
    fn effective_dir(&self) -> Option<PathBuf> {
        let configured = configured_dir(&lock(&self.state).settings.recv_dir);
        configured.or_else(|| lock(&self.transfer).dir.clone())
    }

    /// 等记录线程把之前排的都写完，至多 `wait`（测试用）。
    #[cfg(test)]
    fn flush_records(&self, wait: Duration) {
        let tx = lock(&self.transfer).records.clone();
        if let Some(tx) = tx {
            let (done, rx) = mpsc::channel();
            if tx.send(RecordJob::Flush(done)).is_ok() {
                let _ = rx.recv_timeout(wait);
            }
        }
    }

    /// 追加一条传输记录：交给记录线程写，不在调用方线程上碰磁盘；没配记录文件时不记。
    fn record(&self, r: &TransferRecord) {
        if let Some(tx) = &lock(&self.transfer).records {
            let _ = tx.send(RecordJob::Append(r.clone()));
            incoming::remember_recent(&mut lock(&self.recent), r);
        }
    }

    /// 接收失败：记为失败并告诉 core。
    fn fail_receive(&self, rec: &TransferRecord, reason: &str) {
        log!("互传 {} 接收失败: {reason}", rec.id);
        self.record(&TransferRecord {
            state: TransferState::Failed,
            path: String::new(),
            ..rec.clone()
        });
        self.link.send(FromSync::TransferFailed {
            from_name: rec.peer.clone(),
            reason: reason.into(),
        });
    }

    /// 一份互传接收结束：成功记完成、报 TransferDone，失败记失败、报 TransferFailed。
    /// 任意文件另报状态；被取消（本机或对方）的记为取消，不报失败提示。
    fn end_receive(&self, inc: &Incoming, r: Result<Option<PathBuf>, String>) {
        let ok = r.is_ok();
        self.record_receive(inc, r);
        // 结局已记：撞上收尾的取消按它回答
        if let Some(c) = &inc.ctl {
            c.settle(ok);
        }
    }

    fn record_receive(&self, inc: &Incoming, r: Result<Option<PathBuf>, String>) {
        if inc.ctl.is_some() {
            lock(&self.receiving).remove(&inc.rec.id);
        }
        let path = match r {
            Ok(p) => p,
            Err(e) => {
                match &inc.ctl {
                    Some(c) if c.cancelled() => self.cancelled_receive(&inc.rec, c),
                    Some(_) => {
                        self.fail_file(&inc.rec, &e);
                        // 发送方据此撤源、记失败（取数没开始时它不会从连接上得知）
                        let code = if e == incoming::NO_SPACE {
                            outgoing::reason::NO_SPACE
                        } else {
                            outgoing::reason::FAILED
                        };
                        self.notify_bg(&inc.from, inc.ip, &inc.rec.id, code);
                    }
                    None => self.fail_receive(&inc.rec, &e),
                }
                return;
            }
        };
        let path = path
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let name = Path::new(&path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| inc.rec.name.clone());
        let rec = TransferRecord {
            state: TransferState::Done,
            name,
            path,
            ..inc.rec.clone()
        };
        if rec.path.is_empty() {
            log!("互传 {} 已写入剪贴板（{} 字节）", rec.id, rec.size);
        } else {
            log!("互传 {} 已存到 {}（{} 字节）", rec.id, rec.path, rec.size);
        }
        self.record(&rec);
        if inc.ctl.is_some() {
            self.file_state(&rec, TransferState::Done, None);
        }
        self.link.send(FromSync::TransferDone {
            to_clipboard: rec.path.is_empty(),
            id: rec.id,
            from_name: rec.peer,
            name: rec.name,
            size: rec.size,
            kind: transfer_kind(inc.kind),
            path: rec.path,
        });
    }

    /// 记下预告并交给 core 列出；图片开关关着、或超过本机设的单张上限时只回执、不列出（对方不必重发，
    /// 本机也不会去取），后者提示一次（接收提示设为关闭时不提示）。不拉取原图。
    fn accept_offer(&self, o: ImageOffer) {
        let settings = lock(&self.state).settings.clone();
        if !settings.images {
            return;
        }
        if o.size as usize > settings.image_limit() {
            let max_mb = (settings.image_limit() >> 20) as u32;
            log!(
                "来自 {} 的图片预告 {}（{} 字节）超过本机上限 {max_mb} MB，不列出",
                o.from,
                o.id,
                o.size
            );
            if settings.notify != wind_sync_ipc::ClipNotify::Off {
                self.link.send(FromSync::ClipNotice {
                    kind: ClipNotice::IncomingTooLarge { max_mb },
                });
            }
            return;
        }
        if !self.backlog().first_sight(&o.id) {
            return;
        }
        lock(&self.share().offers).push(&o.id, &o.from, o.size, Instant::now());
        log!(
            "收到图片预告 {}（来自 {}，{} 字节{}）",
            o.id,
            o.from,
            o.size,
            if o.direct { "，定向" } else { "" }
        );
        if o.direct
            && settings.enabled
            && let Some(tx) = lock(&self.prefetch).as_ref()
        {
            // 先登记再入队：预取线程出队时会注销
            lock(&self.prefetch_queued).insert(o.id.clone());
            if let Err(e) = tx.try_send(Job::Prefetch(o.id.clone())) {
                lock(&self.prefetch_queued).remove(&o.id);
                if matches!(e, TrySendError::Full(_)) {
                    log!("预取队列已满，定向图片 {} 不预取（点选时再取）", o.id);
                }
            }
        }
        self.link.send(FromSync::ClipImageOffer {
            from_name: display_name(&o.from),
            from_dev: o.from,
            id: o.id,
            size: o.size,
            thumb_png: o.thumb_png,
        });
    }

    /// 同圈设备（通道已认证）来取原图：只给缓存里有的；图片开关关了或没有该 id 就关连接。
    /// 「发送到」发出的图片只给目标设备（见 [`Audience::Only`]），不看图片开关；预取来的不对外给。
    fn serve_image(&self, from: &str, ip: Option<IpAddr>, id: String) -> Verdict {
        if ANY_FILE && let Some(v) = self.serve_file(from, ip, &id) {
            return v;
        }
        let share = self.share();
        let aud = lock(&share.cache).as_ref().and_then(|c| c.audience(&id));
        let direct = match aud {
            None => {
                log!("{from} 要的图片 {id} 不在缓存里（已过期或从未有过）");
                // 已无从可取：不再算在途
                self.outgoing_done(&id);
                return Verdict::Reject;
            }
            Some(Audience::Received) => {
                log!("{from} 要的图片 {id} 是本机预取来的，不对外给");
                return Verdict::Reject;
            }
            Some(Audience::Circle) if !lock(&self.state).settings.images => {
                return Verdict::Reject;
            }
            Some(Audience::Circle) => false,
            Some(Audience::Only {
                dev,
                inst,
                ip: want,
            }) => {
                if dev != from || want.is_some_and(|w| Some(w) != ip) {
                    log!("{from} 要发给 {dev}（{inst}）的图片 {id}，拒绝");
                    return Verdict::Reject;
                }
                true
            }
        };
        // 先占名额再解密：满了不把整张图读进内存
        let Some(slot) = SendSlot::take(&share) else {
            log!("{from} 要图片 {id}，但已有多张在发送，回忙");
            return Verdict::Busy(id);
        };
        let bytes = lock(&share.cache).as_ref().and_then(|c| c.get(&id));
        match bytes {
            Some(bytes) => {
                self.served.fetch_add(1, Ordering::SeqCst);
                log!("向 {from} 发送图片 {id}（{} 字节）", bytes.len());
                Verdict::Image {
                    id,
                    bytes,
                    slot,
                    direct,
                }
            }
            None => {
                log!("{from} 要的图片 {id} 不在缓存里（已过期或从未有过）");
                self.outgoing_done(&id);
                Verdict::Reject
            }
        }
    }

    /// 条目自报的来源须与通道认证的设备号一致；正文与 id 在限额内。设备号与本机相同的也收（见
    /// [`Inbox::valid_offer`]）。
    fn valid(&self, from: &str, item: &ClipItem) -> bool {
        item.from == from
            && !item.id.is_empty()
            && item.id.len() <= MAX_ID
            && !item.text.trim().is_empty()
            && item.text.len() <= MAX_TEXT
    }

    fn accept(&self, item: ClipItem) {
        let backlog = self.backlog();
        // 本机发出的条目绕回来（撞号的设备转不回来，只防万一）：当作重复
        if backlog.contains(&item.id) || !backlog.first_sight(&item.id) {
            log!("重复的剪贴板 {}，已忽略", item.id);
            return;
        }
        // 先记指纹再写剪贴板：监听可能在写入返回前就报上来
        backlog.note_received(filter::text_hash(&item.text));
        let auto_write = lock(&self.state).settings.auto_write;
        log!(
            "收到剪贴板 {}（来自 {}，{} 字节）",
            item.id,
            item.from,
            item.text.len()
        );
        // 先写再报：core 的提示要按是否真写成功说话（写不进去时不能说「已写入」）
        let written = auto_write
            && match self.writer.write_text(&item.text) {
                Ok(()) => true,
                Err(e) => {
                    log!("写入系统剪贴板失败: {e}");
                    false
                }
            };
        self.link.send(FromSync::ClipReceived {
            from_name: display_name(&item.from),
            from_dev: item.from,
            id: item.id,
            text: item.text,
            written,
        });
    }
}

/// 发送线程的工作。
enum Out {
    /// 把待补发队列里对方还没确认的推过去；`None` = 所有在线同圈设备。
    Flush(Option<String>),
    /// 一条不进队列的消息（图片预告），推给当时在线的同圈设备。
    Msg(Msg),
    /// 「发送到」：只推给 `peer`，`end` 前推不成即失败；结果经 `reply` 交回调用方。不先补积压、不看退避。
    To {
        peer: Peer,
        msg: Msg,
        end: Instant,
        reply: Sender<Result<(), SendError>>,
    },
    /// 引擎停掉：发送线程退出（设备表线程还握着发送端，通道不会自己关）。
    Stop,
}

/// 「发送到」的内容。
#[derive(Debug)]
pub enum SendWhat {
    Text(String),
    /// 原样发出的图片：PNG / JPEG / GIF / WebP / BMP（按魔数认）。
    Image(Vec<u8>),
    /// 任意文件（开关 `any-file` 打开时才可用）：逐块从源读出，不整份进内存；`name` 是建议的文件名。
    File {
        source: FileSource,
        name: String,
    },
}

/// 整份缓存后发出的「发送到」内容（第一步的文字与图片）。
enum Body {
    Text(String),
    Image(Vec<u8>),
}

/// 「发送到」失败的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendError {
    /// 没有在线的同圈设备。
    NoPeer,
    /// 选定的设备已不在线。
    Offline,
    /// 图片超过本机设的单张上限，或文件超过单文件上限。
    TooLarge { max_mb: u32 },
    /// 文字超过单条上限。
    TooLong { max_kb: u32 },
    /// 本机没开设备互联（总开关）；或要发任意文件而开关 `any-file` 没开。
    Disabled,
    /// 本机关了文件互传（总开关开着）。
    FilesOff,
    /// 开关开着，但引擎没在跑（发送线程没起来或已退出）。
    NotRunning,
    /// 文字为空白，图片或文件为空。
    Empty,
    /// 对方没开文件互传（它的公告或回执说的）。
    PeerNoFiles,
    /// 对方版本与本机硬不兼容，需升级。
    PeerIncompatible,
    /// 连接、握手或等回执失败、超时；认不出的图片格式、缓存不了、文件打不开也算；对方回忙（如磁盘空间不足）也算。
    Failed,
}

/// 在线的同圈设备：`key` 是实例号（设备号可能撞），`name` 是清洗过的设备号（见 [`display_name`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerInfo {
    pub key: String,
    pub name: String,
    /// 对方收文字与图片吗（版本兼容且公告 / 握手含 `text`）。
    pub text: bool,
    /// 对方收文件吗（版本兼容且公告 / 握手含 `files`）。
    pub files: bool,
    /// 版本是否兼容；false 即硬不兼容，需升级，此时 `text` / `files` 都为 false。
    pub compat: bool,
}

/// 「发送到」等发送线程交回结果时，比推送时限多等的余量（结果在时限到时才交回的情形）。
const REPLY_GRACE: Duration = Duration::from_millis(500);

pub struct ClipEngine {
    dev: String,
    inbox: Arc<Inbox>,
    disc: Box<dyn Discovery + Send>,
    peers: PeerTable,
    outbox: Option<Sender<Out>>,
    port: Option<u16>,
    /// 当前对外公告的内容；设置变了能力就用它重新公告。
    announced: Option<Announce>,
    psk: LanPsk,
    hs_deadline: Duration,
    /// 启动时刻（停掉时记运行时长）；没启动为 None。
    started: Option<Instant>,
}

/// 「发送到」的句柄，见 [`ClipEngine::sender`]。引擎停掉后再用回 `NotRunning` 或 `Failed`。
#[derive(Clone)]
pub struct ClipSender {
    dev: String,
    inbox: Arc<Inbox>,
    peers: PeerTable,
    outbox: Option<Sender<Out>>,
}

impl ClipSender {
    /// 「发送到」发出、对方还没取完的份数，供宿主决定是否保活引擎（手机分享页）。
    ///
    /// 发出时 +1（对方没回执、回忙或发送失败的随即撤销，不计）；对方的取数连接发完或中断、或正文已不在
    /// 缓存（过期）时 −1，每个 id 只减一次；对方一直不来取，单份最多算 [`OUTGOING_TTL`]（5 分钟）。
    /// 引擎停掉后为 0。
    pub fn pending_outgoing(&self) -> usize {
        self.inbox.outgoing_count()
    }

    /// 把一条文字或一张图片只发给实例号为 `target` 的同圈设备（「发送到」），等它回执；至多阻塞推送时限
    /// （[`DELIVER_DEADLINE`]）。正文缓存后只向目标发 [`FileOffer`]、只给目标取，不进待补发队列。
    /// 不受图片开关限制，受单张上限限制。
    pub fn send_to(&self, target: &str, what: SendWhat) -> Result<(), SendError> {
        self.send_to_id(target, what).map(|_| ())
    }

    /// 接受待确认的文件（开关 `any-file`）。过期、磁盘不足、已处理时回错误。
    pub fn transfer_accept(&self, id: &str) -> Result<(), String> {
        self.inbox.transfer_accept(id)
    }

    /// 拒绝待确认的文件，并告诉发送方。
    pub fn transfer_reject(&self, id: &str) -> Result<(), String> {
        self.inbox.transfer_reject(id)
    }

    /// 取消一份传输（收或发、待确认或进行中），对方随之得知。
    pub fn transfer_cancel(&self, id: &str) -> Result<(), String> {
        self.inbox.transfer_cancel(id)
    }

    /// 清除已结束（完成、拒绝、取消、失败）的传输记录，保留待确认与进行中的；回清掉的条数。
    pub fn transfer_clear(&self) -> Result<usize, String> {
        self.inbox.transfer_clear()
    }

    /// 传输记录，最近在前。
    pub fn transfer_list(&self) -> Vec<TransferRecord> {
        self.inbox.transfer_list()
    }

    /// 按实例号或设备号找在线的同圈设备，回实例号；设备号撞了（不止一台）时为 None。
    pub fn resolve_peer(&self, peer: &str) -> Option<String> {
        let online = self.peers.clip();
        if let Some(p) = online.iter().find(|p| p.inst == peer) {
            return Some(p.inst.clone());
        }
        let hits: Vec<_> = online.iter().filter(|p| p.dev == peer).collect();
        (hits.len() == 1).then(|| hits[0].inst.clone())
    }

    /// 同 [`ClipSender::send_to`]，成功时回这次传输的 id（取消、查记录用）。
    pub fn send_to_id(&self, target: &str, what: SendWhat) -> Result<String, SendError> {
        {
            // 总开关关着仍走下面的 Disabled；只关了文件互传才报 FilesOff
            let st = lock(&self.inbox.state);
            if st.settings.enabled && !st.settings.files {
                return Err(SendError::FilesOff);
            }
        }
        let what = match what {
            SendWhat::File { source, name } => return self.send_file(target, source, &name),
            SendWhat::Text(t) => Body::Text(t),
            SendWhat::Image(b) => Body::Image(b),
        };
        let end = Instant::now() + *lock(&self.inbox.deliver_deadline);
        let settings = lock(&self.inbox.state).settings.clone();
        if !settings.enabled {
            return Err(SendError::Disabled);
        }
        let Some(outbox) = &self.outbox else {
            return Err(SendError::NotRunning);
        };
        match &what {
            Body::Text(t) if t.trim().is_empty() => return Err(SendError::Empty),
            Body::Text(t) if t.len() > MAX_TEXT => {
                return Err(SendError::TooLong {
                    max_kb: (MAX_TEXT / 1024) as u32,
                });
            }
            Body::Image(b) if b.is_empty() => return Err(SendError::Empty),
            Body::Image(b) if b.len() > settings.image_limit() => {
                return Err(SendError::TooLarge {
                    max_mb: (settings.image_limit() >> 20) as u32,
                });
            }
            _ => {}
        }
        let (kind, mime, prefix) = match &what {
            Body::Text(_) => (FileKind::Text, "text/plain", "文本"),
            Body::Image(b) => match sniff_image_mime(b) {
                Some(m) => (FileKind::Image, m, "图片"),
                None => return Err(SendError::Failed),
            },
        };
        let (peer, ip) = self.target_peer(target)?;
        let ts = now_ms();
        let id = new_id(&self.dev, ts);
        let backlog = self.inbox.backlog();
        // 本机剪贴板里若也是这份内容（分享时系统顺带复制了），监听报上来时不再广播；没发成则撤回
        let echo = match &what {
            Body::Text(t) => filter::text_hash(t),
            Body::Image(b) => bytes_hash(b),
        };
        let (bytes, thumb_png) = match what {
            Body::Text(t) => (t.into_bytes(), Vec::new()),
            Body::Image(b) => {
                let t = thumbnail(&b);
                (b, t)
            }
        };
        // 名字只是建议：接收方另行清洗；时间取本机本地时区
        let ext = ext_for_mime(mime).unwrap_or("bin");
        let secs = ts / 1000;
        let name = default_name(prefix, secs, local_offset_secs(secs), ext);
        let mut rec = TransferRecord {
            id: id.clone(),
            dir: Direction::Out,
            peer: display_name(&peer.dev),
            name: sanitize(&name),
            size: bytes.len() as u64,
            ts,
            state: TransferState::Done,
            path: String::new(),
        };
        let cached = {
            let share = self.inbox.share();
            let mut cache = lock(&share.cache);
            match cache.as_mut() {
                None => Err("没有缓存".to_string()),
                Some(cache) => {
                    cache.purge_expired(Instant::now());
                    let aud = Audience::Only {
                        dev: peer.dev.clone(),
                        inst: peer.inst.clone(),
                        ip,
                    };
                    cache.put_for(&id, &bytes, aud)
                }
            }
        };
        if let Err(e) = cached {
            log!("{id} 未能缓存，不发: {e}");
            rec.state = TransferState::Failed;
            self.inbox.record(&rec);
            return Err(SendError::Failed);
        }
        log!(
            "发送到 {}：文件预告 {id}（{mime}，{} 字节）",
            peer.dev,
            bytes.len()
        );
        let msg = Msg::FileOffer(FileOffer {
            id,
            from: self.dev.clone(),
            ts,
            name,
            size: bytes.len() as u64,
            mime: mime.into(),
            kind,
            thumb_png,
        });
        let added = backlog.note_written(echo);
        // 绕回来的同一 id 当重复
        let id = msg_id(&msg).to_string();
        backlog.first_sight(&id);
        // 先登记再发：对方可能在本机收到回执前就已取完
        self.inbox.outgoing_add(&id);
        let (tx, rx) = mpsc::channel();
        let r = match outbox.send(Out::To {
            peer,
            msg,
            end,
            reply: tx,
        }) {
            Ok(()) => rx
                .recv_timeout(end.saturating_duration_since(Instant::now()) + REPLY_GRACE)
                .unwrap_or(Err(SendError::Failed)),
            Err(_) => Err(SendError::NotRunning),
        };
        if r.is_err() {
            // 只撤这次新加的：原本就登记着（刚从别处收到同一内容）的要留着防回弹
            if added {
                backlog.forget_written(echo);
            }
            // 没发成的不留：对方没收到预告，留着只占缓存
            if let Some(c) = lock(&self.inbox.share().cache).as_mut() {
                c.remove(&id);
            }
            rec.state = TransferState::Failed;
            self.inbox.outgoing_done(&id);
        }
        // 成功 = 对方已回执预告（取数由对方随后进行）
        self.inbox.record(&rec);
        r.map(|()| id)
    }
}

/// 用户点选图片后取原图：可移到工作线程里用（取图要几秒，不占 Runner 主循环）。
#[derive(Clone)]
pub struct ImageFetcher {
    inbox: Arc<Inbox>,
    peers: PeerTable,
    psk: LanPsk,
    /// 取一张图的总时限；缺省按大小定（[`wind_sync_ipc::clip_fetch_deadline`]）。过了就不再写剪贴板。
    deadline: Option<Duration>,
    /// 等预告方出现在设备表里的上限。
    peer_wait: Duration,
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
        Self::build(
            dev,
            dek,
            settings,
            disc,
            link,
            writer,
            None,
            HANDSHAKE_DEADLINE,
        )
    }

    /// `backlog` 在启动前接上：引擎一起来就要按它补发。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build(
        dev: String,
        dek: &Dek,
        settings: ClipSettings,
        disc: Box<dyn Discovery + Send>,
        link: Arc<dyn CoreLink>,
        writer: Arc<dyn ClipWriter>,
        backlog: Option<Arc<ClipBacklog>>,
        hs_deadline: Duration,
    ) -> ClipEngine {
        let enabled = settings.enabled;
        let inbox = Arc::new(Inbox {
            dev: dev.clone(),
            link,
            writer,
            state: Mutex::new(InboxState {
                settings,
                last_image: None,
            }),
            stopped: AtomicBool::new(false),
            images: Mutex::new(ImageShare::new(None)),
            backlog: Mutex::new(backlog.unwrap_or_default()),
            served: AtomicUsize::new(0),
            send_deadline: Mutex::new(None),
            deliver_deadline: Mutex::new(DELIVER_DEADLINE),
            backoff_base: Mutex::new(BACKOFF_BASE),
            inflight: Inflight::default(),
            stats: ClipStats::default(),
            prefetch: Mutex::new(None),
            prefetching: Mutex::new(None),
            prefetch_done: Condvar::new(),
            prefetch_queued: Mutex::new(HashSet::new()),
            prefetch_retry: Mutex::new(PREFETCH_RETRY),
            transfer: Mutex::new(TransferCfg::default()),
            refused: Mutex::new(Default::default()),
            dir_check: Mutex::new(Arc::new(usable_dir)),
            checks: Arc::new(AtomicUsize::new(0)),
            #[cfg(test)]
            disk_quota: Mutex::new(None),
            outgoing: Mutex::new(HashMap::new()),
            outgoing_ttl: Mutex::new(OUTGOING_TTL),
            me: OnceLock::new(),
            net: Mutex::new(None),
            out_sources: Mutex::new(HashMap::new()),
            pending_in: Mutex::new(Vec::new()),
            receiving: Mutex::new(HashMap::new()),
            expired_ids: Mutex::new(VecDeque::new()),
            big_file: Mutex::new(None),
            out_done: Mutex::new(VecDeque::new()),
            recent: Mutex::new(Vec::new()),
            pending_ttl: Mutex::new(incoming::PENDING_TTL),
            space: Mutex::new(incoming::real_space()),
            space_copies: AtomicU64::new(1),
            timer: Mutex::new(false),
            timer_cv: Condvar::new(),
            #[cfg(test)]
            serve_hook: Mutex::new(None),
            #[cfg(test)]
            finish_hook: Mutex::new(None),
            #[cfg(test)]
            max_file_buf: AtomicUsize::new(0),
            #[cfg(test)]
            timer_off: AtomicBool::new(false),
        });
        let _ = inbox.me.set(Arc::downgrade(&inbox));
        let mut e = ClipEngine {
            dev,
            inbox,
            disc,
            peers: PeerTable::default(),
            outbox: None,
            port: None,
            announced: None,
            psk: dek.lan_psk(),
            hs_deadline,
            started: None,
        };
        if enabled {
            e.start(e.psk.clone());
        }
        e
    }

    /// 接上 Runner 持有的图片状态（建引擎后调用）；没接时复制图片不发。
    pub fn set_image_share(&mut self, s: Arc<ImageShare>) {
        *lock(&self.inbox.images) = s;
        self.inbox.apply_cache_limit();
    }

    /// 同圈里有设备号与本机相同的别台设备（同型号 Android 等）。
    pub fn id_conflict(&self) -> bool {
        self.peers.clip().iter().any(|p| p.dev == self.dev)
    }

    fn start(&mut self, psk: LanPsk) {
        let tag = group_tag(&psk);
        match TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0))
            .and_then(|l| Ok((l.local_addr()?.port(), l)))
        {
            Ok((port, l)) => {
                let (inbox, psk, hs) = (self.inbox.clone(), psk.clone(), self.hs_deadline);
                let spawned = std::thread::Builder::new()
                    .name("sync-clip-listen".into())
                    .spawn(move || listen(l, inbox, psk, hs));
                match spawned {
                    Ok(_) => self.port = Some(port),
                    Err(e) => log!("剪贴板监听线程启动失败: {e}"),
                }
            }
            Err(e) => log!("剪贴板局域网监听失败（只发不收）: {e}"),
        }
        if let Some(port) = self.port {
            let mut a = Announce::new(self.dev.clone(), port, ServiceKind::Clip { tag });
            a.caps = caps_for(&lock(&self.inbox.state).settings);
            if let Err(e) = self.disc.announce(&a) {
                log!("公告剪贴板服务失败: {e}");
            }
            self.announced = Some(a);
        }
        let (tx, rx) = mpsc::channel();
        match self.disc.browse(BrowseFilter { own_tag: Some(tag) }) {
            Ok(ev) => {
                // 同圈设备上线：补发它还没确认的
                let (up, own, inbox) = (tx.clone(), self.dev.clone(), self.inbox.clone());
                self.peers = PeerTable::follow_notify(
                    ev,
                    move |p| {
                        if p.dev == own && inbox.backlog().note_conflict() {
                            log!("局域网里另有一台设备号也是 {own} 的设备（{}）", p.addr);
                            inbox.link.send(FromSync::ClipNotice {
                                kind: ClipNotice::IdConflict,
                            });
                        }
                        let _ = up.send(Out::Flush(Some(p.dev.clone())));
                    },
                    {
                        // 对端公告变了：新开了文字同步就按上线补发，别的变化只更新表
                        let flush = tx.clone();
                        move |old: &Peer, new: &Peer| {
                            if !takes_text(old) && takes_text(new) {
                                let _ = flush.send(Out::Flush(Some(new.dev.clone())));
                            }
                        }
                    },
                );
            }
            Err(e) => log!("浏览局域网设备失败: {e}"),
        }
        *lock(&self.inbox.net) = Some((self.peers.clone(), psk.clone()));
        let (peers, dev, inbox) = (self.peers.clone(), self.dev.clone(), self.inbox.clone());
        let spawned = std::thread::Builder::new()
            .name("sync-clip-send".into())
            .spawn(move || send_loop(rx, peers, psk, dev, inbox));
        match spawned {
            Ok(_) => self.outbox = Some(tx),
            Err(e) => log!("剪贴板发送线程启动失败: {e}"),
        }
        self.start_prefetch();
        if self.disc.interface_count() == Some(0) {
            log!(
                "mDNS 没有可用的局域网网卡（IPv6、回环、移动数据、VPN、容器网卡不用），发现不到也不会被发现"
            );
        }
        log!("剪贴板同步已启动（端口 {:?}）", self.port);
        self.started = Some(Instant::now());
        let n = STARTS.fetch_add(1, Ordering::Relaxed) + 1;
        debug_log!("剪贴板引擎启动：本进程第 {n} 次");
    }

    /// 起预取线程：收到定向预告就把原图取进本机缓存。阻塞等 id，空闲不醒；引擎停掉时发送端被丢弃，线程退出。
    fn start_prefetch(&mut self) {
        let (tx, rx) = mpsc::sync_channel::<Job>(PREFETCH_QUEUE);
        let fetcher = self.image_fetcher();
        // 只有这一个线程预取与互传接收：同时至多一份在途（自然也就每个来源至多一份）
        let spawned = std::thread::Builder::new()
            .name("sync-clip-prefetch".into())
            .spawn(move || {
                // 停掉后发送端被丢弃：排着的照样取出，互传的逐条报失败，然后退出
                while let Ok(job) = rx.recv() {
                    let stopped = fetcher.inbox.stopped.load(Ordering::SeqCst);
                    match job {
                        Job::Prefetch(id) => {
                            lock(&fetcher.inbox.prefetch_queued).remove(&id);
                            if !stopped {
                                fetcher.run_prefetch(&id);
                            }
                        }
                        Job::Receive(inc) if stopped => {
                            fetcher
                                .inbox
                                .end_receive(&inc, Err("剪贴板同步已停止".into()));
                        }
                        Job::Receive(inc) => fetcher.run_receive(inc),
                    }
                }
            });
        match spawned {
            Ok(_) => *lock(&self.inbox.prefetch) = Some(tx),
            Err(e) => log!("剪贴板预取线程启动失败（定向图片改为点选时取）: {e}"),
        }
    }

    /// 互传的默认接收目录与传输记录文件（建引擎后调用）。设置里配了接收目录时以设置为准；
    /// 两者都没有时文件类内容报失败、不取数；
    /// 记录文件打开时压缩一次（只留最近的有效条目）。
    ///
    /// 记录与清理在后台的记录线程里做：先清接收目录里超过 24 小时的 `*.qfpart` 残留，再压缩记录，
    /// 之后逐条追加。同一记录文件的各实例共用一个 [`TransferLog`]（引擎重建时新旧线程不互相覆盖）。
    pub fn set_transfer(&mut self, dir: Option<PathBuf>, log: Option<PathBuf>) {
        lock(&self.inbox.transfer).dir = dir;
        let clean = self.inbox.effective_dir();
        let log = log.map(TransferLog::shared);
        lock(&self.inbox.transfer).log = log.clone();
        let (tx, rx) = mpsc::channel::<RecordJob>();
        let spawned = std::thread::Builder::new()
            .name("sync-clip-record".into())
            .spawn(move || {
                if let Some(d) = clean {
                    let n = clean_stale_parts(&d, std::time::SystemTime::now(), STALE_PART_AGE);
                    if n > 0 {
                        log!("清掉接收目录里 {n} 个未完成的临时文件");
                    }
                }
                if let Some(l) = &log
                    && let Err(e) = l.compact(now_ms())
                {
                    log!("压缩传输记录失败: {e}");
                }
                // 引擎（Inbox）没了发送端随之丢弃，线程写完排着的退出
                while let Ok(job) = rx.recv() {
                    match job {
                        RecordJob::Append(r) => {
                            if let Some(l) = &log
                                && let Err(e) = l.append(&r)
                            {
                                log!("写传输记录 {} 失败: {e}", r.id);
                            }
                        }
                        RecordJob::Flush(done) => {
                            let _ = done.send(());
                        }
                        RecordJob::Clear(done) => {
                            let n = log.as_ref().map_or(Ok(0), |l| l.clear_ended(now_ms()));
                            let _ = done.send(n);
                        }
                        #[cfg(test)]
                        RecordJob::Hold(go) => {
                            let _ = go.recv();
                        }
                    }
                }
            });
        lock(&self.inbox.transfer).records = match spawned {
            Ok(_) => Some(tx),
            Err(e) => {
                log!("传输记录线程启动失败（不记）: {e}");
                None
            }
        };
    }

    /// 等记录线程把之前排的都写完（测试用）。
    #[cfg(test)]
    pub(crate) fn flush_records(&self) {
        self.inbox.flush_records(Duration::from_secs(10));
    }

    /// 设置变了（自动写入、单张上限等），即时生效。开关本身由宿主重建引擎。
    pub fn set_settings(&mut self, s: ClipSettings) {
        let caps = caps_for(&s);
        lock(&self.inbox.state).settings = s;
        self.inbox.apply_cache_limit();
        // 子开关切换改变了对外的能力：重新公告（新连接的握手已按最新设置）。没变不重复公告
        if let Some(a) = &mut self.announced
            && a.caps != caps
        {
            a.caps = caps;
            if let Err(e) = self.disc.update_announce(a) {
                log!("更新剪贴板服务公告失败: {e}");
            }
        }
    }

    /// 监听到本机复制：过了发送过滤就排进待补发队列，推给在线的同圈设备；不在线的上线时补发。
    pub fn on_local_copy(&mut self, text: &str, flags: CopyFlags) {
        let Some(outbox) = &self.outbox else {
            return;
        };
        {
            let mut st = lock(&self.inbox.state);
            if !st.settings.text_active() {
                return;
            }
            st.last_image = None;
        }
        if !self
            .inbox
            .backlog()
            .queue_local(&self.dev, text, flags, Instant::now())
        {
            return;
        }
        log!("发出剪贴板（{} 字节）", text.len());
        let _ = outbox.send(Out::Flush(None));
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
            if !st.settings.text_active() || !st.settings.images {
                return;
            }
            let backlog = self.inbox.backlog();
            let echo = backlog.check_echo(h);
            // 剪贴板已换成图片：之后再复制同一段文字是新的一次
            backlog.forget_last_sent();
            if flags.excluded || echo || st.last_image == Some(h) || !is_png(png) {
                return;
            }
            if png.len() > st.settings.image_limit() {
                let max_mb = (st.settings.image_limit() >> 20) as u32;
                drop(st);
                log!("复制的图片 {} 字节，超过上限 {max_mb} MB，不发", png.len());
                self.inbox.link.send(FromSync::ClipNotice {
                    kind: ClipNotice::ImageTooLarge { max_mb },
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
            direct: false,
        };
        log!(
            "发出图片预告 {}（{} 字节，缩略图 {} 字节）",
            offer.id,
            offer.size,
            offer.thumb_png.len()
        );
        let _ = outbox.send(Out::Msg(Msg::ImageOffer(offer)));
    }

    /// 「发送到」用的句柄：可移到工作线程里用（发送要等回执，最长约 8.5 秒，不占 Runner 主循环）。
    pub fn sender(&self) -> ClipSender {
        ClipSender {
            dev: self.dev.clone(),
            inbox: self.inbox.clone(),
            peers: self.peers.clone(),
            outbox: self.outbox.clone(),
        }
    }

    /// 同 [`ClipSender::pending_outgoing`]。
    pub fn pending_outgoing(&self) -> usize {
        self.inbox.outgoing_count()
    }

    /// 改待确认的作废时限（测试用短值）；发送端的文件源按它多留五分之一。
    #[cfg(test)]
    #[cfg_attr(not(feature = "any-file"), allow(dead_code))]
    pub(crate) fn set_pending_ttl(&self, d: Duration) {
        *lock(&self.inbox.pending_ttl) = d;
    }

    /// 收一份文件按 `n` 份大小查磁盘（手机 2：私有副本 + 转存副本）。
    pub fn set_space_copies(&self, n: u64) {
        self.inbox.space_copies.store(n.max(1), Ordering::SeqCst);
    }

    /// 换剩余空间查询（测试注入）。
    #[cfg(test)]
    #[cfg_attr(not(feature = "any-file"), allow(dead_code))]
    pub(crate) fn set_space_fn(&self, f: SpaceFn) {
        *lock(&self.inbox.space) = f;
    }

    /// 不起作废计时线程（测试用）。
    #[cfg(test)]
    #[cfg_attr(not(feature = "any-file"), allow(dead_code))]
    pub(crate) fn pause_expiry_timer(&self) {
        self.inbox.timer_off.store(true, Ordering::SeqCst);
    }

    /// 发送文件每块之前调用（测试用：放慢、截断源文件）。
    #[cfg(test)]
    #[cfg_attr(not(feature = "any-file"), allow(dead_code))]
    pub(crate) fn set_serve_hook(&self, f: outgoing::ServeHook) {
        *lock(&self.inbox.serve_hook) = Some(f);
    }

    #[cfg(test)]
    #[cfg_attr(not(feature = "any-file"), allow(dead_code))]
    pub(crate) fn set_finish_hook(&self, f: FinishHook) {
        *lock(&self.inbox.finish_hook) = Some(f);
    }

    /// 改在途发送的最长计时（测试用短值）。
    #[cfg(test)]
    pub(crate) fn set_outgoing_ttl(&self, d: Duration) {
        *lock(&self.inbox.outgoing_ttl) = d;
    }

    /// 同 [`ClipSender::send_to`]。
    pub fn send_to(&self, target: &str, what: SendWhat) -> Result<(), SendError> {
        self.sender().send_to(target, what)
    }

    /// 取原图用的句柄。
    pub fn image_fetcher(&self) -> ImageFetcher {
        ImageFetcher {
            inbox: self.inbox.clone(),
            peers: self.peers.clone(),
            psk: self.psk.clone(),
            deadline: None,
            peer_wait: FETCH_PEER_WAIT,
        }
    }

    /// 应答过的取图请求数。
    #[cfg(test)]
    pub(crate) fn images_served(&self) -> usize {
        self.inbox.served.load(Ordering::SeqCst)
    }

    /// 运行计数（测试看空闲时不醒）。
    #[cfg(test)]
    pub(crate) fn stats(&self) -> &ClipStats {
        &self.inbox.stats
    }

    /// 改首次退避（测试用短值）。
    #[cfg(test)]
    pub(crate) fn set_backoff_base(&self, d: Duration) {
        *lock(&self.inbox.backoff_base) = d;
    }

    /// 改预取重试的首次间隔（测试用短值）。
    #[cfg(test)]
    pub(crate) fn set_prefetch_retry(&self, d: Duration) {
        *lock(&self.inbox.prefetch_retry) = d;
    }

    /// 改推送总时限（测试用短值）。
    #[cfg(test)]
    pub(crate) fn set_deliver_deadline(&self, d: Duration) {
        *lock(&self.inbox.deliver_deadline) = d;
    }

    /// 一条入站消息（监听线程走同一处理）；回应该回给对端的消息。原图只经连接逐块发，这里不回。
    pub fn on_inbound(&mut self, from: &str, m: Msg) -> Option<Msg> {
        match self.inbox.handle(from, None, m) {
            Verdict::Reply(r) => Some(r),
            Verdict::Busy(id) => Some(Msg::Busy { id }),
            Verdict::Image { .. } | Verdict::File { .. } | Verdict::Ignore | Verdict::Reject => {
                None
            }
        }
    }

    /// 登记刚写入系统剪贴板的内容：监听随后报上来同一内容时不发出。
    pub fn written_by_us(&mut self, text: &str) {
        self.inbox.backlog().note_written(filter::text_hash(text));
    }

    /// 在线的同圈设备号。
    pub fn peers(&self) -> Vec<String> {
        self.peers.clip().into_iter().map(|p| p.dev).collect()
    }

    /// 在线的同圈设备，按实例区分（「发送到」选目标用）。版本硬不兼容的也在其中（`compat` 为 false）。
    pub fn peer_list(&self) -> Vec<PeerInfo> {
        self.peers
            .clip()
            .into_iter()
            .map(|p| PeerInfo {
                name: display_name(&p.dev),
                text: takes_text(&p),
                files: takes_files(&p),
                compat: compatible(&p),
                key: p.inst,
            })
            .collect()
    }

    /// 在线的同圈设备：（设备号原文, 状态）；`clip_peers` 用。
    pub fn peer_states(&self) -> Vec<(String, PeerInfo)> {
        self.peers
            .clip()
            .into_iter()
            .map(|p| {
                let info = PeerInfo {
                    name: display_name(&p.dev),
                    text: takes_text(&p),
                    files: takes_files(&p),
                    compat: compatible(&p),
                    key: p.inst,
                };
                (p.dev, info)
            })
            .collect()
    }

    /// 监听端口；没在监听为 None。
    pub fn port(&self) -> Option<u16> {
        self.port
    }
}

impl Drop for ClipEngine {
    fn drop(&mut self) {
        self.inbox.stopped.store(true, Ordering::SeqCst);
        lock(&self.inbox.outgoing).clear();
        // 待确认与未开始的文件源作废（记失败）、叫醒作废计时线程让它退出
        self.inbox.drop_transfers();
        // 预取线程握着 inbox：丢掉发送端它才退出
        lock(&self.inbox.prefetch).take();
        if let Some(tx) = self.outbox.take() {
            let _ = tx.send(Out::Stop);
        }
        // 卡在慢对端上的推送不等时限：直接关掉连接
        self.inbox.inflight.cut_all();
        // 监听阻塞在 accept 上：自连一次叫醒它，它看到已停即退出、关掉端口
        if let Some(port) = self.port {
            let me = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
            if let Err(e) = TcpStream::connect_timeout(&me, CONNECT_TIMEOUT) {
                log!("叫醒剪贴板监听失败（端口 {port} 留到下一个连接进来）: {e}");
            }
        }
        if let Some(t) = self.started {
            self.log_stats(t);
        }
        self.disc.stop();
    }
}

impl ClipEngine {
    /// 停掉时以调试级记一行运行计数（只有次数，不含内容）；mDNS 计数取自发现后端（取得到时）。
    fn log_stats(&self, started: Instant) {
        let n = STOPS.fetch_add(1, Ordering::Relaxed) + 1;
        if !crate::log::debug_enabled() {
            return;
        }
        let st = &self.inbox.stats;
        let get = |c: &AtomicUsize| c.load(Ordering::Relaxed);
        let mdns: Vec<String> = self
            .disc
            .metrics()
            .into_iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        debug_log!(
            "剪贴板引擎停止：本进程第 {n} 次，运行 {} 秒；监听醒 {}、看门狗醒 {}、入站连接 {}、发送工作 {}、推送失败 {}、预取失败 {}；mDNS [{}]",
            started.elapsed().as_secs(),
            get(&st.listen_wakeups),
            get(&st.watchdog_wakeups),
            get(&st.inbound),
            get(&st.send_jobs),
            get(&st.push_failures),
            get(&st.prefetch_failures),
            mdns.join(" ")
        );
    }
}

fn set_timeouts(s: &TcpStream, t: Duration) -> std::io::Result<()> {
    s.set_read_timeout(Some(t))?;
    s.set_write_timeout(Some(t))
}

/// 还没收到第一条合规消息的入站连接：到期由看门狗强行关掉。
struct Pending {
    sock: TcpStream,
    until: Instant,
    id: usize,
}

/// 一条入站连接在看门狗里的登记：收到第一条合规消息或连接结束即注销（不留着克隆的句柄占描述符）。
struct HsGuard {
    dog: Arc<Watchdog>,
    id: usize,
    ready: AtomicBool,
}

impl HsGuard {
    /// 记为就绪；第一次时回 true。
    fn mark_ready(&self) -> bool {
        let first = !self.ready.swap(true, Ordering::SeqCst);
        if first {
            self.dog.forget(self.id);
        }
        first
    }
}

impl Drop for HsGuard {
    fn drop(&mut self) {
        self.dog.forget(self.id);
    }
}

/// 入站握手的看门狗：只在有待查的连接时按最近的到期时刻醒，没有就一直睡（空闲不耗电）。
#[derive(Default)]
struct Watchdog {
    state: Mutex<(Vec<Pending>, bool)>,
    cv: Condvar,
    next_id: AtomicUsize,
}

impl Watchdog {
    fn push(&self, sock: TcpStream, until: Instant) -> usize {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        lock(&self.state).0.push(Pending { sock, until, id });
        self.cv.notify_one();
        id
    }

    /// 不再看管（已就绪或已结束）。不叫醒线程：它至多在原定的到期时刻空醒一次。
    fn forget(&self, id: usize) {
        lock(&self.state).0.retain(|p| p.id != id);
    }

    /// 停止：关掉所有还没就绪的连接，线程退出。
    fn stop(&self) {
        lock(&self.state).1 = true;
        self.cv.notify_one();
    }

    fn run(&self, stats: &ClipStats) {
        let mut st = lock(&self.state);
        loop {
            let now = Instant::now();
            let stopping = st.1;
            // 握手（含第一条消息）超过总时限的连接：关掉，阻塞在读上的处理线程随即出错退出、让出名额
            st.0.retain(|p| {
                if stopping || now >= p.until {
                    let _ = p.sock.shutdown(std::net::Shutdown::Both);
                    return false;
                }
                true
            });
            if stopping {
                return;
            }
            st = match st.0.iter().map(|p| p.until).min() {
                None => self.cv.wait(st).unwrap_or_else(|e| e.into_inner()),
                Some(t) => {
                    self.cv
                        .wait_timeout(st, t.saturating_duration_since(now))
                        .unwrap_or_else(|e| e.into_inner())
                        .0
                }
            };
            bump(&stats.watchdog_wakeups);
        }
    }
}

/// accept 出错后要不要歇一下：资源耗尽（描述符、缓冲区、内存）时立刻重试只会空转；对端在握手队列里就断开
/// 之类的单条连接错误直接接下一条。
fn accept_error_needs_pause(e: &std::io::Error) -> bool {
    // EMFILE、ENFILE、ENOBUFS、ENOMEM（Windows：WSAEMFILE、WSAENOBUFS）
    #[cfg(windows)]
    const EXHAUSTED: &[i32] = &[10024, 10055];
    #[cfg(all(unix, target_vendor = "apple"))]
    const EXHAUSTED: &[i32] = &[24, 23, 55, 12];
    #[cfg(all(unix, not(target_vendor = "apple")))]
    const EXHAUSTED: &[i32] = &[24, 23, 105, 12];
    e.kind() == std::io::ErrorKind::OutOfMemory
        || e.raw_os_error().is_some_and(|c| EXHAUSTED.contains(&c))
}

/// 阻塞在 accept 上，空闲时不醒；引擎停掉时由 [`ClipEngine`] 的 `Drop` 自连一次叫醒。
fn listen(l: TcpListener, inbox: Arc<Inbox>, psk: LanPsk, hs_deadline: Duration) {
    let active = Arc::new(AtomicUsize::new(0));
    let dog = Arc::new(Watchdog::default());
    let (dog2, inbox2) = (dog.clone(), inbox.clone());
    if let Err(e) = std::thread::Builder::new()
        .name("sync-clip-watchdog".into())
        .spawn(move || dog2.run(&inbox2.stats))
    {
        // 没有看门狗就挡不住慢吐字节的连接占名额：不收
        log!("剪贴板握手看门狗启动失败（只发不收）: {e}");
        return;
    }
    loop {
        let r = l.accept();
        bump(&inbox.stats.listen_wakeups);
        if inbox.stopped.load(Ordering::SeqCst) {
            break;
        }
        match r {
            Ok((s, addr)) => {
                if active.load(Ordering::SeqCst) >= MAX_INBOUND {
                    continue;
                }
                let Ok(sock) = s.try_clone() else {
                    continue;
                };
                bump(&inbox.stats.inbound);
                active.fetch_add(1, Ordering::SeqCst);
                // 先登记再起线程：连接若立刻结束，注销也落在登记之后
                let hs = HsGuard {
                    id: dog.push(sock, Instant::now() + hs_deadline),
                    dog: dog.clone(),
                    ready: AtomicBool::new(false),
                };
                let (inbox, psk, active2) = (inbox.clone(), psk.clone(), active.clone());
                let spawned = std::thread::Builder::new()
                    .name("sync-clip-conn".into())
                    .spawn(move || {
                        serve(s, addr, &inbox, &psk, &hs);
                        drop(hs);
                        active2.fetch_sub(1, Ordering::SeqCst);
                    });
                if spawned.is_err() {
                    active.fetch_sub(1, Ordering::SeqCst);
                }
            }
            Err(e) => {
                log!("剪贴板监听 accept 出错: {e}");
                if accept_error_needs_pause(&e) {
                    std::thread::sleep(ACCEPT_ERROR_PAUSE);
                }
            }
        }
    }
    dog.stop();
}

/// 一条入站连接：握手、逐条收、回 Ack。任何错误即关闭连接。收到第一条合规消息前登记在看门狗里，
/// 按总时限兜底；之后才放宽到 [`IDLE_TIMEOUT`] 供对端复用连接。
fn serve(s: TcpStream, addr: SocketAddr, inbox: &Inbox, psk: &LanPsk, hs: &HsGuard) {
    let ctl = match s
        .set_nonblocking(false)
        .and_then(|()| set_timeouts(&s, IO_TIMEOUT))
        .and_then(|()| s.try_clone())
    {
        Ok(c) => c,
        Err(_) => return,
    };
    let mut ch = match SecureChannel::accept(s, psk, inbox.hello()) {
        Ok(c) => c,
        Err(e) => {
            log!("局域网连接握手失败（{addr}）: {e}");
            return;
        }
    };
    let peer = ch.peer_dev().to_string();
    if let Some((peers, _)) = &*lock(&inbox.net) {
        peers.refresh_hello(None, Some(addr.ip()), ch.peer_hello());
    }
    while let Ok(m) = ch.recv() {
        if inbox.stopped.load(Ordering::SeqCst) {
            break;
        }
        // 能发出合规密文即证明握手不是重放：先置就绪、放宽空闲，再处理——回复可能是大图，
        // 慢网上要传很久，不能被握手时限切断
        if hs.mark_ready() && ctl.set_read_timeout(Some(IDLE_TIMEOUT)).is_err() {
            break;
        }
        match inbox.handle(&peer, Some(addr.ip()), m) {
            Verdict::Reply(r) => {
                if ch.send(&r).is_err() {
                    break;
                }
            }
            Verdict::Image {
                id,
                bytes,
                slot,
                direct,
            } => {
                // 取图连接只为这一张：发完（或发不动、停了、超时）就关，名额随之归还
                let r = send_image(&mut ch, inbox, &id, &bytes, direct);
                drop(slot);
                // 发完或发不成都不再算在途：接收方中断后不会重取
                inbox.outgoing_done(&id);
                if let Err(e) = r {
                    log!("向 {peer} 发送图片 {id} 中断: {e}");
                }
                break;
            }
            Verdict::File { id, src, slot } => {
                let r = outgoing::send_file(&mut ch, inbox, &id, &src);
                drop(slot);
                inbox.finish_serve(&id, &src, r);
                break;
            }
            Verdict::Busy(id) => {
                let _ = ch.send(&Msg::Busy { id });
                break;
            }
            Verdict::Ignore => {}
            Verdict::Reject => break,
        }
    }
}

/// 逐块发出原图。整张受总时限约束（按大小定，慢读的对端占不住线程与内存里的明文图）；
/// 每块发出前看引擎是否已停、剪贴板 / 图片同步是否已关（`direct` 的不看图片开关），是就中断。
fn send_image(
    ch: &mut SecureChannel,
    inbox: &Inbox,
    id: &str,
    bytes: &[u8],
    direct: bool,
) -> Result<(), LanError> {
    let total_time = lock(&inbox.send_deadline)
        .unwrap_or_else(|| wind_sync_ipc::clip_fetch_deadline(bytes.len() as u64));
    ch.set_deadline(Instant::now() + total_time, CHUNK_IO_TIMEOUT);
    let total = bytes.len() as u64;
    let mut offset = 0u64;
    for part in bytes.chunks(IMAGE_CHUNK) {
        let on = {
            let st = lock(&inbox.state);
            st.settings.enabled && (st.settings.images || direct)
        };
        if inbox.stopped.load(Ordering::SeqCst) || !on {
            return Err(LanError::Io(std::io::ErrorKind::Interrupted.into()));
        }
        ch.send(&Msg::ImageChunk {
            id: id.to_string(),
            offset,
            total,
            bytes: part.to_vec(),
        })?;
        offset += part.len() as u64;
    }
    Ok(())
}

/// 逐块收原图：块须按序衔接、每块的 `total` 一致且不超过 `max`、收齐恰好 `total` 字节；
/// 任何不符即报错（调用方丢弃整条连接、不写剪贴板）。过了 `end` 也报错。
fn recv_image(
    ch: &mut SecureChannel,
    id: &str,
    max: u64,
    end: Instant,
) -> Result<Vec<u8>, LanError> {
    let mut buf: Vec<u8> = Vec::new();
    recv_chunks(ch, id, max, false, end, &mut |total, bytes| {
        if buf.is_empty() {
            buf.reserve_exact(total as usize);
        }
        buf.extend_from_slice(bytes);
        Ok(())
    })?;
    Ok(buf)
}

/// 收到一块时的去处：`(total, bytes)`。
type ChunkSink<'a> = dyn FnMut(u64, &[u8]) -> Result<(), LanError> + 'a;

/// 逐块收：块须按序衔接、每块的 `total` 一致且不超过 `max`（`exact` 时须恰等于 `max`）、收齐恰好
/// `total` 字节；每块交给 `put`。任何不符即报错，过了 `end` 也报错。回收到的总字节数。
fn recv_chunks(
    ch: &mut SecureChannel,
    id: &str,
    max: u64,
    exact: bool,
    end: Instant,
    put: &mut ChunkSink<'_>,
) -> Result<u64, LanError> {
    let timed_out = || LanError::Io(std::io::ErrorKind::TimedOut.into());
    let mut got_len = 0u64;
    let mut want: Option<u64> = None;
    // 总时限落到每次读：慢吐字节的对端拖不过 `end`
    ch.set_deadline(end, CHUNK_IO_TIMEOUT);
    loop {
        if Instant::now() >= end {
            return Err(timed_out());
        }
        let (got, offset, total, bytes) = match ch.recv()? {
            Msg::ImageChunk {
                id,
                offset,
                total,
                bytes,
            } => (id, offset, total, bytes),
            Msg::Busy { .. } if want.is_none() => return Err(LanError::Busy),
            // 发送方取消了这次传输（只在任意文件的取数连接上出现）
            Msg::Reject { id: r, .. } if exact && ANY_FILE && r == id => {
                return Err(outgoing::peer_cancelled());
            }
            _ => return Err(LanError::Frame),
        };
        let total_ok = match want {
            None => total > 0 && total <= max && (!exact || total == max),
            Some(t) => t == total,
        };
        if got != id || !total_ok || offset != got_len {
            return Err(LanError::Frame);
        }
        want = Some(total);
        // 解码时已保证 offset + len ≤ total
        put(total, &bytes)?;
        got_len += bytes.len() as u64;
        if got_len == total {
            return Ok(got_len);
        }
    }
}

/// 同时只取一张图：守卫在 drop 时放开。
struct FetchSlot<'a>(&'a AtomicBool);

impl<'a> FetchSlot<'a> {
    fn take(flag: &'a AtomicBool) -> Option<Self> {
        (!flag.swap(true, Ordering::SeqCst)).then_some(FetchSlot(flag))
    }
}

impl Drop for FetchSlot<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// 取原图失败：`busy` 为对方回了忙（预取据此退避重试）。
struct PullError {
    busy: bool,
    msg: String,
}

impl From<String> for PullError {
    fn from(msg: String) -> Self {
        PullError { busy: false, msg }
    }
}

impl From<&str> for PullError {
    fn from(msg: &str) -> Self {
        msg.to_string().into()
    }
}

/// 登记「正在预取 `id`」，drop 时清掉并叫醒在等它的点选。
struct PrefetchMark<'a>(&'a Inbox);

impl<'a> PrefetchMark<'a> {
    fn new(inbox: &'a Inbox, id: &str) -> Self {
        *lock(&inbox.prefetching) = Some(id.to_string());
        PrefetchMark(inbox)
    }
}

impl Drop for PrefetchMark<'_> {
    fn drop(&mut self) {
        *lock(&self.0.prefetching) = None;
        self.0.prefetch_done.notify_all();
    }
}

impl ImageFetcher {
    /// 把原图写进系统剪贴板，回原图字节数：预取过的直接用；正在预取的等它取完（至多取图时限）；否则向预告它的
    /// 设备取。只在用户点选时调用。
    pub fn fetch(&self, id: &str) -> Result<usize, String> {
        let (_, size, _) = self.precheck(id)?;
        let wait = self
            .deadline
            .unwrap_or_else(|| wind_sync_ipc::clip_fetch_deadline(size as u64));
        self.wait_prefetch(id, Instant::now() + wait);
        let bytes = match self.prefetched(id) {
            Some(b) => b,
            None => {
                let b = self.pull(id, true).map_err(|e| e.msg)?;
                self.keep_for_queued_prefetch(id, &b);
                b
            }
        };
        {
            // 取图期间引擎停了、或剪贴板 / 图片同步被关掉：不写
            let mut st = lock(&self.inbox.state);
            if self.inbox.stopped.load(Ordering::SeqCst)
                || !st.settings.enabled
                || !st.settings.images
            {
                log!("图片 {id} 取回时剪贴板同步已停止或关闭，不写剪贴板");
                return Err("剪贴板同步已关闭，图片未写入".into());
            }
            st.last_image = None;
        }
        // 先记指纹再写剪贴板：监听可能在写入返回前就报上来
        self.inbox.backlog().note_received(bytes_hash(&bytes));
        self.inbox.writer.write_image(&bytes)?;
        log!("图片 {id} 已写入系统剪贴板（{} 字节）", bytes.len());
        Ok(bytes.len())
    }

    /// 点选取到的图还排在预取队列里：存作预取结果，轮到它时不再取一遍。
    fn keep_for_queued_prefetch(&self, id: &str, bytes: &[u8]) {
        if !lock(&self.inbox.prefetch_queued).contains(id) {
            return;
        }
        let share = self.inbox.share();
        if let Some(c) = lock(&share.cache).as_mut()
            && let Err(e) = c.put_for(id, bytes, Audience::Received)
        {
            log!("点选取到的图片 {id} 未能留作预取结果: {e}");
        }
    }

    /// `id` 正在预取时等它结束，至多到 `end`。
    fn wait_prefetch(&self, id: &str, end: Instant) {
        let mut cur = lock(&self.inbox.prefetching);
        while cur.as_deref() == Some(id) {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            cur = self
                .inbox
                .prefetch_done
                .wait_timeout(cur, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// 预取一张并记结果（只记日志，不提示）。
    fn run_prefetch(&self, id: &str) {
        let _mark = PrefetchMark::new(&self.inbox, id);
        match self.prefetch(id) {
            Ok(n) => log!("定向图片 {id} 已预取（{n} 字节）"),
            Err(e) => {
                bump(&self.inbox.stats.prefetch_failures);
                log!("预取定向图片 {id} 失败: {e}");
            }
        }
    }

    /// 收到定向预告后在后台取原图、存进本机缓存（[`Audience::Received`]），不写剪贴板；回原图字节数。
    /// 时限与校验同点选取图，但不占点选的名额；对方忙时退避重试至多 [`PREFETCH_RETRIES`] 次。
    /// 引擎停掉、开关被关、缓存里已有同 id 的本机图片时作罢。
    fn prefetch(&self, id: &str) -> Result<usize, String> {
        let stopped = || self.inbox.stopped.load(Ordering::SeqCst);
        if stopped() {
            return Err("引擎已停止".into());
        }
        match lock(&self.inbox.share().cache)
            .as_ref()
            .and_then(|c| c.audience(id))
        {
            Some(Audience::Received) => return Ok(0),
            Some(_) => return Err("本机已有同 id 的图片".into()),
            None => {}
        }
        let mut pause = *lock(&self.inbox.prefetch_retry);
        let mut tries = 0;
        let bytes = loop {
            match self.pull(id, false) {
                Ok(b) => break b,
                Err(e) if e.busy && tries < PREFETCH_RETRIES => {
                    tries += 1;
                    if !self.sleep_unless_stopped(pause) {
                        return Err("引擎已停止".into());
                    }
                    pause *= 2;
                }
                Err(e) => return Err(e.msg),
            }
        };
        let on = {
            let st = lock(&self.inbox.state);
            st.settings.enabled && st.settings.images
        };
        if stopped() || !on {
            return Err("取图期间引擎已停止或开关已关，不存".into());
        }
        let share = self.inbox.share();
        let mut cache = lock(&share.cache);
        let cache = cache.as_mut().ok_or("没有图片缓存")?;
        cache.put_for(id, &bytes, Audience::Received)?;
        Ok(bytes.len())
    }

    /// 睡 `d`，期间引擎停了就提前醒；回是否还在运行。
    fn sleep_unless_stopped(&self, d: Duration) -> bool {
        let end = Instant::now() + d;
        loop {
            if self.inbox.stopped.load(Ordering::SeqCst) {
                return false;
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return true;
            }
            std::thread::sleep(left.min(POLL));
        }
    }

    /// 预取过、还在缓存里的原图。
    fn prefetched(&self, id: &str) -> Option<Vec<u8>> {
        let share = self.inbox.share();
        let cache = lock(&share.cache);
        let c = cache.as_ref()?;
        (c.audience(id)? == Audience::Received)
            .then(|| c.get(id))
            .flatten()
    }

    /// 取之前的检查：图片同步开着、预告还在列表里、不超过本机上限与剪贴板可写大小。回（来源设备号, 大小, 上限）。
    fn precheck(&self, id: &str) -> Result<(String, u32, usize), String> {
        let limit = {
            let st = lock(&self.inbox.state);
            if !st.settings.enabled || !st.settings.images {
                return Err("未开启图片同步".into());
            }
            st.settings.image_limit()
        };
        let (from, size) = lock(&self.inbox.share().offers)
            .get(id, Instant::now())
            .ok_or("这张图片已不在列表里")?;
        // 收到预告后才把上限调低：不去取
        if size as usize > limit {
            return Err(format!("图片超过本机设置的上限 {} MB", limit >> 20));
        }
        // 本机剪贴板一次写不下（X11 单请求上限）：取了也写不进去
        if let Some(max) = self.inbox.writer.max_image_write()
            && size as usize > max
        {
            return Err(format!(
                "图片超过本机可写入剪贴板的大小（约 {} MB）",
                max >> 20
            ));
        }
        Ok((from, size, limit))
    }

    /// 向预告方取原图并校验（时限内、与预告相符、是 PNG）。`click` 为点选：同时只取一张（[`FetchSlot`]）；
    /// 预取只有一个线程，本就一次一张，不占这个名额。
    fn pull(&self, id: &str, click: bool) -> Result<Vec<u8>, PullError> {
        let start = Instant::now();
        let (from, size, limit) = self.precheck(id)?;
        let share = self.inbox.share();
        let _slot = if click {
            Some(FetchSlot::take(&share.fetching).ok_or("正在取另一张图片，请稍后再试")?)
        } else {
            None
        };
        let deadline = self
            .deadline
            .unwrap_or_else(|| wind_sync_ipc::clip_fetch_deadline(size as u64));
        let end = start + deadline;
        let peer = self
            .wait_peer(&from, None, end)
            .ok_or("对方设备不在线（图片仅在同一局域网内同步）")?;
        let bytes = self.get(&peer, id, size as u64, end).map_err(|e| match e {
            LanError::Busy => PullError {
                busy: true,
                msg: format!("{from} 正忙（同时在发的图片已满），请稍后再试"),
            },
            e => format!("从 {from} 取图片失败（可能已过期）: {e}").into(),
        })?;
        if Instant::now() >= end {
            log!("图片 {id} 到得太晚（超过 {deadline:?}），不用");
            return Err("取图片超时".into());
        }
        if bytes.len() > size as usize || bytes.len() > limit || !is_png(&bytes) {
            log!(
                "{from} 发来的图片 {id} 与预告不符（{} 字节，预告 {size}），丢弃",
                bytes.len()
            );
            return Err("对方发来的图片与预告不符".into());
        }
        Ok(bytes)
    }

    /// 预告方可能刚因引擎重建还没被重新发现：在总时限内至多等 [`FETCH_PEER_WAIT`]。
    /// 给了 `ip` 时优先挑同号设备里地址相符的那台（撞号），没有再按设备号。
    fn wait_peer(&self, from: &str, ip: Option<IpAddr>, end: Instant) -> Option<Peer> {
        let until = end.min(Instant::now() + self.peer_wait);
        loop {
            let online: Vec<Peer> = self
                .peers
                .clip()
                .into_iter()
                .filter(|p| p.dev == from)
                .collect();
            let hit = online
                .iter()
                .find(|p| Some(p.addr.ip()) == ip)
                .or(online.first());
            if let Some(p) = hit {
                return Some(p.clone());
            }
            if Instant::now() >= until {
                return None;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn get(&self, peer: &Peer, id: &str, size: u64, end: Instant) -> Result<Vec<u8>, LanError> {
        let (mut ch, _reg) = self.open_get(peer, id, end)?;
        recv_image(&mut ch, id, size, end)
    }

    /// 连上 `peer`、握手并发出取 `id` 的请求。连接登记在 [`Inflight`] 里：引擎停掉时被直接关掉。
    fn open_get(
        &self,
        peer: &Peer,
        id: &str,
        end: Instant,
    ) -> Result<(SecureChannel, Reg), LanError> {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(LanError::Io(std::io::ErrorKind::TimedOut.into()));
        }
        // 连接、握手与之后的收发都受 `end` 约束：冒充的对端在握手阶段慢吐或不应答也占不住取图名额
        let s = TcpStream::connect_timeout(&peer.addr, CONNECT_TIMEOUT.min(left))?;
        let _ = s.set_nodelay(true);
        let reg = Reg::new(&self.inbox, &s)?;
        let mut ch =
            SecureChannel::connect_within(s, &self.psk, self.inbox.hello(), end, IO_TIMEOUT)?;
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
        Ok((ch, reg))
    }

    /// 互传接收一份并报结果（见 [`Inbox::end_receive`]）。任意文件开始前已被取消的不取。
    fn run_receive(&self, inc: Incoming) {
        let r = match &inc.ctl {
            Some(c) if c.cancelled() => Err("已取消".into()),
            Some(_) => {
                self.inbox.file_state(&inc.rec, TransferState::Active, None);
                self.receive(&inc)
            }
            None => self.receive(&inc),
        };
        if r.is_err() {
            bump(&self.inbox.stats.prefetch_failures);
        }
        self.inbox.end_receive(&inc, r);
    }

    /// 取数并落到目标：剪贴板回 None，文件回最终路径。失败时 `.qfpart` 已删（[`PartFile`] 的 drop）。
    fn receive(&self, inc: &Incoming) -> Result<Option<PathBuf>, String> {
        let mut landing = match &inc.to {
            Target::Clipboard => Landing::Memory(Vec::new()),
            Target::Dir(d) => {
                // 任意文件：开始取之前再看一次剩余空间
                // 没查成（超时等）不拦：确认时已查过，真写满了写入会失败、临时文件照删
                if inc.ctl.is_some() && self.inbox.check_space(d, inc.rec.size) == Some(false) {
                    return Err(incoming::NO_SPACE.into());
                }
                #[allow(unused_mut)]
                let mut p =
                    PartFile::create(d, &inc.rec.name).map_err(|e| format!("无法创建文件: {e}"))?;
                #[cfg(test)]
                {
                    p.quota = *lock(&self.inbox.disk_quota);
                }
                Landing::Disk(p)
            }
        };
        let mut pause = *lock(&self.inbox.prefetch_retry);
        let mut tries = 0;
        loop {
            match self.pull_into(inc, &mut landing) {
                Ok(()) => break,
                Err(e) if e.busy && tries < PREFETCH_RETRIES => {
                    tries += 1;
                    if !self.sleep_unless_stopped(pause) {
                        return Err("剪贴板同步已停止".into());
                    }
                    if inc.ctl.as_ref().is_some_and(|c| c.cancelled()) {
                        return Err("已取消".into());
                    }
                    pause *= 2;
                    landing.reset().map_err(|e| format!("写入文件失败: {e}"))?;
                }
                Err(e) => return Err(e.msg),
            }
        }
        if self.inbox.stopped.load(Ordering::SeqCst) {
            return Err("剪贴板同步已停止".into());
        }
        // 改成最终名之前与取消二选一：已取消则取消赢（临时文件随之删掉），否则之后的取消回「已完成」
        if inc.ctl.as_ref().is_some_and(|c| !c.try_finish()) {
            return Err("已取消".into());
        }
        #[cfg(test)]
        if let Some(h) = lock(&self.inbox.finish_hook).clone() {
            h(&inc.rec.id);
        }
        match landing {
            Landing::Memory(buf) => {
                let text = String::from_utf8(buf).map_err(|_| "收到的文本不是 UTF-8")?;
                // 先记指纹再写剪贴板：监听可能在写入返回前就报上来
                self.inbox.backlog().note_received(filter::text_hash(&text));
                self.inbox
                    .writer
                    .write_text(&text)
                    .map_err(|e| format!("写入剪贴板失败: {e}"))?;
                Ok(None)
            }
            Landing::Disk(part) => part
                .finish()
                .map(Some)
                .map_err(|e| format!("保存文件失败: {e}")),
        }
    }

    /// 向来源设备取一份互传正文写进 `landing`：每块 `total` 须等于预告的大小、收齐恰好这么多；
    /// 每块写前看引擎是否已停。
    fn pull_into(&self, inc: &Incoming, landing: &mut Landing) -> Result<(), PullError> {
        let size = inc.rec.size;
        let deadline = self.deadline.unwrap_or_else(|| match inc.ctl {
            Some(_) => outgoing::file_deadline(size),
            None => wind_sync_ipc::clip_fetch_deadline(size),
        });
        let end = Instant::now() + deadline;
        let peer = self
            .wait_peer(&inc.from, inc.ip, end)
            .ok_or("对方设备不在线")?;
        let id = inc.rec.id.as_str();
        let busy = |e: &LanError| matches!(e, LanError::Busy);
        let mut progress = inc
            .ctl
            .as_ref()
            .map(|_| outgoing::Progress::new(id, size, Direction::In));
        let r = self.open_get(&peer, id, end).and_then(|(mut ch, reg)| {
            // 登记连接：取消时由取消方关掉
            if let Some(c) = &inc.ctl {
                *lock(&c.conn) = Some(reg.id);
            }
            let mut done = 0u64;
            recv_chunks(&mut ch, id, size, true, end, &mut |_, bytes| {
                if self.inbox.stopped.load(Ordering::SeqCst)
                    || inc.ctl.as_ref().is_some_and(|c| c.aborted())
                {
                    return Err(interrupted());
                }
                landing.put(bytes).map_err(LanError::Io)?;
                done += bytes.len() as u64;
                if let Some(p) = progress.as_mut() {
                    p.tick(&*self.inbox.link, done);
                }
                Ok(())
            })
        });
        if let Some(c) = &inc.ctl {
            *lock(&c.conn) = None;
        }
        match r {
            Ok(_) => Ok(()),
            Err(e) if busy(&e) => Err(PullError {
                busy: true,
                msg: "对方正忙，请稍后重发".into(),
            }),
            Err(e) if outgoing::is_peer_cancelled(&e) => {
                if let Some(c) = &inc.ctl {
                    c.mark_peer_cancelled();
                }
                Err(incoming::PEER_CANCELLED.into())
            }
            Err(LanError::Frame) => Err("对方发来的内容与预告不符".into()),
            Err(e @ (LanError::Incompatible { .. } | LanError::Unsupported)) => {
                Err(e.to_string().into())
            }
            Err(e) => Err(format!("接收中断: {e}").into()),
        }
    }

    /// 改发原图的总时限（测试用短值看慢读的对端被断开）。
    #[cfg(test)]
    pub(crate) fn set_send_deadline(&self, d: Duration) {
        *lock(&self.inbox.send_deadline) = Some(d);
    }

    /// 改总时限（测试用短时限看迟到的原图不被写入）。
    #[cfg(test)]
    pub(crate) fn with_deadline(mut self, d: Duration) -> Self {
        self.deadline = Some(d);
        self
    }

    /// 这段内容的指纹是否已登记为「刚写入」（测试看写入前是否已登记）。
    #[cfg(test)]
    pub(crate) fn remembers(&self, bytes: &[u8]) -> bool {
        self.inbox.backlog().remembers(bytes_hash(bytes))
    }

    /// 改等对端出现的上限（测试用）。
    #[cfg(test)]
    pub(crate) fn with_peer_wait(mut self, d: Duration) -> Self {
        self.peer_wait = d;
        self
    }
}

/// 互传的落盘名：只取对方名字的主干（清洗后去掉扩展名），扩展名由本机定——图片按 mime 表，
/// 文本一律 `.txt`。对方写的 `.exe`、`.lnk` 之类不会留下。
fn landing_name(o: &FileOffer) -> String {
    let ext = match o.kind {
        FileKind::Text => "txt",
        FileKind::Image | FileKind::File => image_ext(&o.mime).unwrap_or("bin"),
    };
    let n = sanitize(&o.name);
    let stem = match n.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem,
        _ => n.as_str(),
    };
    sanitize(&format!("{stem}.{ext}"))
}

/// 认得的图片 mime 的扩展名；不是图片类型为 None。
fn image_ext(mime: &str) -> Option<&'static str> {
    let m = mime.trim().to_ascii_lowercase();
    if !m.starts_with("image/") {
        return None;
    }
    ext_for_mime(&m)
}

fn transfer_kind(k: FileKind) -> TransferKind {
    match k {
        FileKind::File => TransferKind::File,
        FileKind::Image => TransferKind::Image,
        FileKind::Text => TransferKind::Text,
    }
}

/// 互传正文的落点：内存（短文本）或磁盘上的 `.qfpart`。
enum Landing {
    Memory(Vec<u8>),
    Disk(PartFile),
}

impl Landing {
    fn put(&mut self, b: &[u8]) -> std::io::Result<()> {
        match self {
            Landing::Memory(v) => {
                v.extend_from_slice(b);
                Ok(())
            }
            Landing::Disk(p) => p.write(b),
        }
    }

    /// 重来（对方回忙后重试）：清空已收的。
    fn reset(&mut self) -> std::io::Result<()> {
        match self {
            Landing::Memory(v) => {
                v.clear();
                Ok(())
            }
            Landing::Disk(p) => p.reset(),
        }
    }
}

/// 改名不覆盖时，目标被占后至多另挑几次名字。
const PLACE_TRIES: usize = 8;

/// 接收目录里正在写的 `<名>.qfpart`：`create_new` 建（同名并发各拿各的，见 [`unique_path`]），
/// [`PartFile::finish`] 收尾改成最终名；没收尾就 drop（出错、中断、停引擎）时删掉。
struct PartFile {
    dir: PathBuf,
    name: String,
    /// 挑名时对应的最终路径（`.qfpart` 去掉后缀）。
    want: PathBuf,
    part: PathBuf,
    file: Option<File>,
    /// 写入字节上限（测试模拟磁盘写满）。
    #[cfg(test)]
    quota: Option<u64>,
}

impl PartFile {
    /// `name` 须已清洗。
    fn create(dir: &Path, name: &str) -> std::io::Result<PartFile> {
        for _ in 0..PLACE_TRIES {
            let want = unique_path(dir, name)?;
            let mut part = want.clone().into_os_string();
            part.push(PART_SUFFIX);
            let part = PathBuf::from(part);
            match OpenOptions::new().write(true).create_new(true).open(&part) {
                Ok(f) => {
                    return Ok(PartFile {
                        dir: dir.to_path_buf(),
                        name: name.to_string(),
                        want,
                        part,
                        file: Some(f),
                        #[cfg(test)]
                        quota: None,
                    });
                }
                // 挑名与创建之间被别人抢先：重挑
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        Err(std::io::ErrorKind::AlreadyExists.into())
    }

    fn file(&mut self) -> std::io::Result<&mut File> {
        self.file
            .as_mut()
            .ok_or_else(|| std::io::Error::other("文件已关闭"))
    }

    fn write(&mut self, b: &[u8]) -> std::io::Result<()> {
        #[cfg(test)]
        if let Some(q) = self.quota {
            let len = self.file()?.metadata()?.len();
            if len + b.len() as u64 > q {
                return Err(std::io::ErrorKind::StorageFull.into());
            }
        }
        self.file()?.write_all(b)
    }

    fn reset(&mut self) -> std::io::Result<()> {
        use std::io::Seek;
        let f = self.file()?;
        f.set_len(0)?;
        f.rewind().map(|_| ())
    }

    /// 落盘并改成最终名（不覆盖）：先试挑名时的名字，被占了就在最后一刻重挑。回最终路径。
    fn finish(mut self) -> std::io::Result<PathBuf> {
        if let Some(f) = self.file.take() {
            f.sync_all()?;
        }
        let mut target = self.want.clone();
        for _ in 0..PLACE_TRIES {
            match put_no_replace(&self.part, &target, true) {
                Ok(()) => return Ok(target),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    target = unique_path(&self.dir, &self.name)?;
                }
                Err(e) => return Err(e),
            }
        }
        Err(std::io::ErrorKind::AlreadyExists.into())
    }
}

impl Drop for PartFile {
    fn drop(&mut self) {
        self.file.take();
        // 改名成功后 `.qfpart` 已不在，删除失败无妨
        if self.part.symlink_metadata().is_ok()
            && let Err(e) = fs::remove_file(&self.part)
        {
            log!("删除未完成的文件 {} 失败: {e}", self.part.display());
        }
    }
}

/// 把 `part` 改名为 `target`，`target` 已存在时报 `AlreadyExists`、绝不覆盖。
///
/// `std::fs::rename` 不能用：Unix 的 rename(2) 与 Windows 的 `MoveFileExW(MOVEFILE_REPLACE_EXISTING)`
/// 都会静默替换已有文件。这里先建硬链接（目标已存在即失败，原子），再删 `.qfpart`；文件系统不支持硬链接
/// （FAT、exFAT、部分网络盘）或 `link` 为假（测试）时，退回「`create_new` 占住目标名，再把 `.qfpart`
/// 改名覆盖到自己占的这个空文件上」——占名一步同样原子，被覆盖的只会是自己刚建的空文件。
fn put_no_replace(part: &Path, target: &Path, link: bool) -> std::io::Result<()> {
    if link {
        match fs::hard_link(part, target) {
            Ok(()) => {
                if let Err(e) = fs::remove_file(part) {
                    log!("删除 {} 失败: {e}", part.display());
                }
                return Ok(());
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Err(e),
            Err(_) => {}
        }
    }
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)?;
    if let Err(e) = fs::rename(part, target) {
        let _ = fs::remove_file(target);
        return Err(e);
    }
    Ok(())
}

fn msg_id(m: &Msg) -> &str {
    match m {
        Msg::Clip(c) => &c.id,
        Msg::ImageOffer(o) => &o.id,
        Msg::FileOffer(o) => &o.id,
        Msg::ImageGet { id }
        | Msg::ImageChunk { id, .. }
        | Msg::Ack { id }
        | Msg::Busy { id }
        | Msg::Reject { id, .. } => id,
        Msg::Ping => "",
        Msg::Unknown { id, .. } => id.as_deref().unwrap_or(""),
    }
}

/// 发送线程：按复制顺序逐个处理工作，每个工作同时推给至多 [`MAX_PARALLEL_SENDS`] 台设备。每台设备的每次推送都有
/// 总时限（[`DELIVER_DEADLINE`]），失败过的设备退避（[`Backoff`]），所以一台慢或恶意的设备拖不住发给别的设备，
/// 也只在它自己的时限内拖住下一个工作一次。阻塞等工作，空闲时不醒；引擎停掉时收到 [`Out::Stop`] 退出。
fn send_loop(rx: Receiver<Out>, peers: PeerTable, psk: LanPsk, dev: String, inbox: Arc<Inbox>) {
    let mut chans: HashMap<SocketAddr, Conn> = HashMap::new();
    let mut backoff = Backoff::new(*lock(&inbox.backoff_base));
    while let Ok(job) = rx.recv() {
        bump(&inbox.stats.send_jobs);
        if matches!(job, Out::Stop) || inbox.stopped.load(Ordering::SeqCst) {
            break;
        }
        backoff.base = *lock(&inbox.backoff_base);
        let online = peers.clip();
        chans.retain(|a, _| online.iter().any(|p| &p.addr == a));
        let job = match job {
            Out::To {
                peer,
                msg,
                end,
                reply,
            } => {
                // 排队时已过时限：调用方已按失败返回，不再发，也不算这台设备的失败
                if Instant::now() >= end {
                    log!("发送到 {} 的 {} 排队超时，未发出", peer.dev, msg_id(&msg));
                    let _ = reply.send(Err(SendError::Failed));
                    continue;
                }
                let mut conn = chans.remove(&peer.addr);
                let r = deliver_until(&mut conn, &peer, &msg, &psk, &inbox, end);
                if let Some(c) = conn {
                    chans.insert(peer.addr, c);
                }
                let r = match r {
                    Ok(()) => {
                        backoff.ok(&peer.addr);
                        Ok(())
                    }
                    Err(e) => {
                        bump(&inbox.stats.push_failures);
                        log!("发送到 {} 的 {} 失败: {e}", peer.dev, msg_id(&msg));
                        // 版本与对方开关的问题要让用户看到原因，而不是笼统的发送失败
                        if matches!(
                            e,
                            LanError::Incompatible { .. }
                                | LanError::Unsupported
                                | LanError::FilesOff
                        ) {
                            inbox.fail_offer(msg_id(&msg), &e.to_string());
                        }
                        match e {
                            // 对方明确说它没开：记在表里，之后发送前就看得到；不是连接故障，不退避
                            LanError::FilesOff => {
                                peers.mark_off(&peer.addr, CAP_FILES);
                                Err(SendError::PeerNoFiles)
                            }
                            LanError::Incompatible { .. } => {
                                backoff.failed(&peer, Instant::now());
                                Err(SendError::PeerIncompatible)
                            }
                            _ => {
                                backoff.failed(&peer, Instant::now());
                                Err(SendError::Failed)
                            }
                        }
                    }
                };
                // 调用方已超时不等了：发送端随之丢弃
                let _ = reply.send(r);
                continue;
            }
            job => job,
        };
        // 指名补发只来自发现到它上线：之前的失败不再算数
        let target = match &job {
            Out::Flush(Some(d)) => {
                backoff.reset_dev(d);
                Some(d.as_str())
            }
            _ => None,
        };
        let now = Instant::now();
        // 补发与图片预告都只给能收文字的设备：对方没开（或版本不兼容）就不发，也不为它排积压
        let targets: Vec<Peer> = online
            .into_iter()
            .filter(|p| target.is_none_or(|t| t == p.dev))
            .filter(takes_text)
            .filter(|p| !backoff.blocked(&p.addr, now))
            .collect();
        for chunk in targets.chunks(MAX_PARALLEL_SENDS) {
            let work = chunk
                .iter()
                .map(|p| (p.clone(), chans.remove(&p.addr)))
                .collect();
            let done = fan_out(work, |p, conn| {
                push_job(&job, p, conn, &psk, &dev, &inbox, &peers)
            });
            for (p, conn, outcome) in done {
                if let Some(c) = conn {
                    chans.insert(p.addr, c);
                }
                match outcome {
                    Some(true) => backoff.ok(&p.addr),
                    Some(false) => backoff.failed(&p, Instant::now()),
                    None => {}
                }
            }
            if inbox.stopped.load(Ordering::SeqCst) {
                return;
            }
        }
    }
}

/// 每台设备一个线程并行做 `f`（只有一台时就地做），等全部做完。每台的结果连同复用的连接一起交回。
fn fan_out<F>(work: Vec<(Peer, Option<Conn>)>, f: F) -> Vec<(Peer, Option<Conn>, Option<bool>)>
where
    F: Fn(&Peer, &mut Option<Conn>) -> Option<bool> + Sync,
{
    let run = |(p, mut conn): (Peer, Option<Conn>)| {
        let r = f(&p, &mut conn);
        (p, conn, r)
    };
    if work.len() <= 1 {
        return work.into_iter().map(run).collect();
    }
    std::thread::scope(|s| {
        let mut handles = Vec::new();
        let mut done = Vec::new();
        for w in work {
            let run = &run;
            match std::thread::Builder::new()
                .name("sync-clip-push".into())
                .spawn_scoped(s, move || run(w))
            {
                Ok(h) => handles.push(h),
                // 这台这次跳过（复用的连接随之丢弃），等下次复制或上线再补
                Err(e) => log!("剪贴板推送线程启动失败: {e}"),
            }
        }
        for h in handles {
            if let Ok(r) = h.join() {
                done.push(r);
            }
        }
        done
    })
}

/// 把一个工作推给一台设备，先补它欠的积压：`Some(true)` 推成、`Some(false)` 失败、`None` 没有要推的。
fn push_job(
    job: &Out,
    p: &Peer,
    conn: &mut Option<Conn>,
    psk: &LanPsk,
    dev: &str,
    inbox: &Arc<Inbox>,
    peers: &PeerTable,
) -> Option<bool> {
    // 先补它欠的文字（退避到期后的第一个工作顺带补上，排在新消息之前）
    let backlog = inbox.backlog();
    // 同步剪贴板关着：积压不再补发
    let items = if lock(&inbox.state).settings.text_active() {
        backlog.pending_for(&p.dev, dev, Instant::now())
    } else {
        Vec::new()
    };
    let mut sent = None;
    for item in items {
        let id = item.id.clone();
        if let Err(e) = deliver(conn, p, &Msg::Clip(item), psk, inbox) {
            // 对方说它关了文字同步：记下，不算故障（不退避），余下的也不再试
            if matches!(e, LanError::TextOff) {
                log!("{} 未开启同步剪贴板，剪贴板 {id} 不再发往它", p.dev);
                peers.mark_off(&p.addr, CAP_TEXT);
                return None;
            }
            bump(&inbox.stats.push_failures);
            // 余下的等它下次上线或下一次复制再补，保持顺序
            log!("剪贴板 {id} 发往 {} 失败: {e}", p.dev);
            return Some(false);
        }
        backlog.ack(&id, &p.dev);
        sent = Some(true);
    }
    match job {
        Out::Flush(_) | Out::Stop | Out::To { .. } => sent,
        Out::Msg(m) => match deliver(conn, p, m, psk, inbox) {
            Ok(()) => Some(true),
            Err(LanError::TextOff) => {
                log!(
                    "{} 未开启同步剪贴板，图片预告 {} 不发往它",
                    p.dev,
                    msg_id(m)
                );
                peers.mark_off(&p.addr, CAP_TEXT);
                None
            }
            Err(e) => {
                bump(&inbox.stats.push_failures);
                log!("剪贴板 {} 发往 {} 失败: {e}", msg_id(m), p.dev);
                Some(false)
            }
        },
    }
}

/// 一条复用中的出站连接。登记在 [`Inflight`] 里，引擎停掉时被直接关掉。
struct Conn {
    ch: SecureChannel,
    used: Instant,
    _reg: Reg,
}

/// 进行中 / 复用中的出站连接（克隆的句柄）：引擎停掉时全部关掉，阻塞在读写上的推送随即出错返回。
#[derive(Default)]
struct Inflight {
    next: AtomicUsize,
    socks: Mutex<HashMap<usize, TcpStream>>,
}

impl Inflight {
    /// 关掉一条（取消某次接收）。
    fn cut(&self, id: usize) {
        if let Some(s) = lock(&self.socks).get(&id) {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    }

    fn cut_all(&self) {
        for s in lock(&self.socks).values() {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    }
}

/// [`Inflight`] 里的一项，丢弃即注销。
struct Reg {
    inbox: Arc<Inbox>,
    id: usize,
}

impl Reg {
    /// 登记后再看一次停止：引擎恰在登记前停掉、关过一轮时，这条也不能漏网。
    fn new(inbox: &Arc<Inbox>, s: &TcpStream) -> Result<Reg, LanError> {
        let clone = s.try_clone()?;
        let id = inbox.inflight.next.fetch_add(1, Ordering::SeqCst);
        lock(&inbox.inflight.socks).insert(id, clone);
        let reg = Reg {
            inbox: inbox.clone(),
            id,
        };
        if inbox.stopped.load(Ordering::SeqCst) {
            let _ = s.shutdown(std::net::Shutdown::Both);
            return Err(interrupted());
        }
        Ok(reg)
    }
}

impl Drop for Reg {
    fn drop(&mut self) {
        lock(&self.inbox.inflight.socks).remove(&self.id);
    }
}

fn interrupted() -> LanError {
    LanError::Io(std::io::ErrorKind::Interrupted.into())
}

fn timed_out() -> LanError {
    LanError::Io(std::io::ErrorKind::TimedOut.into())
}

/// 推送失败的设备（按地址）：失败后 [`BACKOFF_BASE`] 内不再试，连续失败逐次翻倍、封顶 [`BACKOFF_MAX`]；
/// 推成或它重新上线即清零。
struct Backoff {
    base: Duration,
    by_addr: HashMap<SocketAddr, (String, u32, Instant)>,
}

impl Default for Backoff {
    fn default() -> Self {
        Backoff::new(BACKOFF_BASE)
    }
}

impl Backoff {
    fn new(base: Duration) -> Self {
        Backoff {
            base,
            by_addr: HashMap::new(),
        }
    }

    fn blocked(&self, addr: &SocketAddr, now: Instant) -> bool {
        self.by_addr
            .get(addr)
            .is_some_and(|(_, _, until)| now < *until)
    }

    fn failed(&mut self, p: &Peer, now: Instant) {
        let fails = self.by_addr.get(&p.addr).map_or(0, |e| e.1) + 1;
        let wait = self
            .base
            .saturating_mul(1 << (fails - 1).min(16))
            .min(BACKOFF_MAX);
        self.by_addr
            .insert(p.addr, (p.dev.clone(), fails, now + wait));
    }

    fn ok(&mut self, addr: &SocketAddr) {
        self.by_addr.remove(addr);
    }

    fn reset_dev(&mut self, dev: &str) {
        self.by_addr.retain(|_, (d, _, _)| d != dev);
    }
}

/// 推一条给一个设备：先试复用的连接，失败（对端可能已关）再新建一次。连接、握手、发送与等 Ack 合计不超过
/// 推送总时限：对端慢吐字节、只回 Ping 不回 Ack 都拖不过它。
fn deliver(
    conn: &mut Option<Conn>,
    p: &Peer,
    item: &Msg,
    psk: &LanPsk,
    inbox: &Arc<Inbox>,
) -> Result<(), LanError> {
    let end = Instant::now() + *lock(&inbox.deliver_deadline);
    deliver_until(conn, p, item, psk, inbox, end)
}

/// 同 [`deliver`]，总时限截到 `end`。
fn deliver_until(
    conn: &mut Option<Conn>,
    p: &Peer,
    item: &Msg,
    psk: &LanPsk,
    inbox: &Arc<Inbox>,
    end: Instant,
) -> Result<(), LanError> {
    if let Some(mut c) = conn.take()
        && c.used.elapsed() < REUSE_FOR
    {
        c.ch.set_deadline(end, IO_TIMEOUT);
        if push(&mut c.ch, item, end).is_ok() {
            c.used = Instant::now();
            *conn = Some(c);
            return Ok(());
        }
    }
    let mut c = open(p, psk, inbox, end)?;
    push(&mut c.ch, item, end)?;
    c.used = Instant::now();
    *conn = Some(c);
    Ok(())
}

/// 连接并握手，都在 `end` 之前；单次读写至多 [`IO_TIMEOUT`]。
fn open(p: &Peer, psk: &LanPsk, inbox: &Arc<Inbox>, end: Instant) -> Result<Conn, LanError> {
    if inbox.stopped.load(Ordering::SeqCst) {
        return Err(interrupted());
    }
    let left = end.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(timed_out());
    }
    let s = TcpStream::connect_timeout(&p.addr, CONNECT_TIMEOUT.min(left))?;
    let _ = s.set_nodelay(true);
    let reg = Reg::new(inbox, &s)?;
    let ch = SecureChannel::connect_within(s, psk, inbox.hello(), end, IO_TIMEOUT)?;
    // 握手里的自我介绍比 mDNS 更新：刷新这台设备的版本与能力
    if let Some((peers, _)) = &*lock(&inbox.net) {
        peers.refresh_hello(Some(&p.addr), None, ch.peer_hello());
    }
    Ok(Conn {
        ch,
        used: Instant::now(),
        _reg: reg,
    })
}

/// 发出并等对应的 Ack；期间的 Ping 跳过，但合计不过 `end`。
fn push(ch: &mut SecureChannel, item: &Msg, end: Instant) -> Result<(), LanError> {
    ch.send(item)?;
    loop {
        if Instant::now() >= end {
            return Err(timed_out());
        }
        match ch.recv()? {
            Msg::Ack { id } if id == msg_id(item) => return Ok(()),
            // 对方不认识这条消息（版本较旧）：明确告诉用户升级，不当作格式错误
            Msg::Reject { id, reason } if id == msg_id(item) => {
                return Err(match reject_code(&reason) {
                    Some("unsupported") => LanError::Unsupported,
                    // 对方关了对应功能（我们的表还没跟上）：不是格式错误，调用方据此记下并不再发
                    Some("text_off") => LanError::TextOff,
                    Some("files_off") => LanError::FilesOff,
                    _ => LanError::Frame,
                });
            }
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

#[cfg(test)]
#[path = "engine_backlog_tests.rs"]
mod backlog_tests;

#[cfg(test)]
#[path = "engine_send_tests.rs"]
mod send_tests;

#[cfg(test)]
#[path = "engine_send_to_tests.rs"]
mod send_to_tests;

#[cfg(test)]
#[path = "engine_prefetch_tests.rs"]
mod prefetch_tests;

#[cfg(test)]
#[path = "engine_transfer_tests.rs"]
mod transfer_tests;

#[cfg(test)]
#[path = "engine_file_tests.rs"]
mod file_tests;

#[cfg(test)]
#[path = "engine_gate_tests.rs"]
mod gate_tests;

#[cfg(test)]
#[path = "engine_peers_tests.rs"]
mod peers_tests;
