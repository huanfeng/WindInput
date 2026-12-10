//! 同步进程的主循环：调度、命令处理、状态上报（设计 §3.2、§3.3、§7）。
//!
//! 主循环单线程处理命令与事件；一轮同步放到工作线程里跑，主循环在同步期间仍响应：
//! 只读命令（导出密钥、测试连接）与 `sync_now` 照常处理，会改状态 / 机密的命令立即回
//! 「正在同步」，不排队（排队的命令在 core 超时之后仍会执行，用户以为失败了其实生效）；
//! `Shutdown` 置取消标志，工作线程在写入各步之间收手并释放编辑会话。
//! 输入（core 的帧、文件事件、同步结束）都经一个 channel 进来；
//! core 对本进程请求的回执由读线程直接交给 [`crate::link::PipeLink`]，不经这里——
//! 同步进行中也要能收到回执，否则 `data.beginEdit` 会自己等死自己。

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use wind_sync::crypto::{Access, Dek, FORMAT_LEVEL, Meta, content_hash};
use wind_sync::devices::{
    DeviceEntry, DeviceInfo, id_taken, list_devices, put_device_info, remove_device,
};
use wind_sync::engine::{needs_pull_only, needs_tight_gc};
use wind_sync::identity::{self, Overwrite};
use wind_sync::ids;
use wind_sync::level::{self, Raise};
use wind_sync::scope::{DeviceClass, Kind, Namespace, in_scope, kind, to_remote};
use wind_sync::state::{BACKOFF_MAX_SECS, IdSource, backoff_secs};
use wind_sync::{
    AccountState, AccountStatus, Backend, BackendError, LocalStore, SyncCtx, SyncError, SyncReport,
    SyncState, manifest, remote, sync_once,
};
use wind_sync_ipc::{
    Backend as Target, FromSync, OfficialStatus, Op, RoundStats, Status, SyncSettings, ToSync,
};

use crate::backends::BackendFactory;
use crate::backup;
use crate::clip::watch::SharedWatcher;
use crate::clip::{ClipEngine, CopyFlags, LanEnv, PairWindow, PeerTable};
use crate::errors::{backend_error, crypto_error, sync_error};
use crate::learn_round;
use crate::link::CoreLink;
use crate::local::{Echo, FsLocal, RETRY_TAG, local_skips, lock, skipped};
use crate::log::{log, now_unix};
use crate::secrets::{SecretStore, Secrets};
use crate::statefile;
use crate::usage;
use crate::watch;

mod clear;
mod commands;
mod conflict;
mod groups;
mod lan;
mod login;

/// 主循环的输入。`Debug` 不打剪贴板正文。
#[allow(clippy::large_enum_variant)] // 一次只在 channel 里排几个，不值得 Box
pub enum Input {
    /// core 发来的帧（`Reply` 由读线程处理，不会出现在这里）。
    Core(ToSync),
    /// 范围内的文件事件（相对用户目录路径）。
    Fs(String),
    /// stdin 关闭：core 已退出。
    Eof,
    /// 工作线程跑完了一轮同步。
    RoundDone(Box<Round>),
    /// 手动刷新的空间占用统计完成。
    UsageDone(Box<commands::UsageDone>),
    /// 登录线程结束。
    LoginDone(Box<login::LoginDone>),
    /// 后台扫描出的「相对上次同步有变化的本机文件」：(扫描序号, 相对路径)。序号不是当前的就是过期结果。
    LocalDirty(Box<(u64, Vec<String>)>),
    /// 本机剪贴板变成了这段文本（由剪贴板监听送来）；`excluded` 为来源标了「不要同步」（密码管理器等）。
    ClipChanged { text: String, excluded: bool },
    /// 本机复制了图片（PNG；只在开了图片同步时由监听送来）。
    ClipImageChanged { png: Vec<u8> },
    /// 宿主把这段文本写进了系统剪贴板（移动端点选同步来的条目等）：监听随后报上来同一内容时不发出。
    ClipWrittenByUs(String),
    /// 剪贴板引擎是否该运行（移动端：键盘显示期间为真）。
    ClipActive(bool),
    /// 分享会话是否在进行（移动端「发送到」页打开期间为真）：引擎该运行 = 键盘显示 || 分享会话。
    ShareActive(bool),
    /// 「发送到」：在引擎上发一条，结果经 `reply` 交回（发送在独立线程里等回执，不占主循环）；成功时带传输 id。
    ClipSend {
        target: String,
        what: crate::clip::SendWhat,
        reply: Sender<Result<String, crate::clip::SendError>>,
    },
    /// 当前在线的同圈设备（引擎没在运行为空）。
    ClipPeers {
        reply: Sender<Vec<crate::clip::PeerInfo>>,
    },
    /// 「发送到」已发出、对方还没取完的份数（引擎没在运行为 0）。
    ClipPending { reply: Sender<usize> },
    /// 配对加入的握手结束（工作线程送来）。
    PairJoined {
        cmd: u64,
        result: Box<Result<wind_lan::pair::PairGrant, String>>,
    },
    /// 发码端的配对窗口把密钥交给了加入方（发码端线程送来）；`key_check` 认是哪把密钥。
    PairGranted { key_check: String },
}

impl std::fmt::Debug for Input {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Input::Core(m) => f.debug_tuple("Core").field(m).finish(),
            Input::Fs(p) => f.debug_tuple("Fs").field(p).finish(),
            Input::Eof => f.write_str("Eof"),
            Input::RoundDone(r) => f.debug_tuple("RoundDone").field(r).finish(),
            Input::UsageDone(u) => f.debug_tuple("UsageDone").field(u).finish(),
            Input::LoginDone(d) => f.debug_tuple("LoginDone").field(d).finish(),
            Input::LocalDirty(d) => f
                .debug_struct("LocalDirty")
                .field("epoch", &d.0)
                .field("paths", &d.1.len())
                .finish(),
            Input::ClipChanged { text, excluded } => f
                .debug_struct("ClipChanged")
                .field("text_len", &text.len())
                .field("excluded", excluded)
                .finish(),
            Input::ClipImageChanged { png } => f
                .debug_struct("ClipImageChanged")
                .field("len", &png.len())
                .finish(),
            Input::ClipWrittenByUs(text) => f
                .debug_struct("ClipWrittenByUs")
                .field("text_len", &text.len())
                .finish(),
            Input::ClipActive(on) => f.debug_tuple("ClipActive").field(on).finish(),
            Input::ShareActive(on) => f.debug_tuple("ShareActive").field(on).finish(),
            Input::ClipSend { target, .. } => {
                f.debug_struct("ClipSend").field("target", target).finish()
            }
            Input::ClipPeers { .. } => f.write_str("ClipPeers"),
            Input::ClipPending { .. } => f.write_str("ClipPending"),
            Input::PairGranted { .. } => f.write_str("PairGranted"),
            Input::PairJoined { cmd, result } => f
                .debug_struct("PairJoined")
                .field("cmd", cmd)
                .field("ok", &result.is_ok())
                .finish(),
        }
    }
}

/// 一轮同步的结果（工作线程 → 主循环）。
pub struct Round {
    state: SyncState,
    /// 外层 Err = 连后端都没建成（不计入退避状态）。
    result: Result<Result<SyncReport, SyncError>, String>,
    conflicts: Vec<String>,
    now: u64,
    /// 本轮开始前的回声表快照：本轮扫描之后，这些旧条目就可以清掉了。
    echo_before: HashMap<String, String>,
    failures_before: u32,
    /// 本轮开始时的库位置，核对结论只对它有效。
    library_id: Option<String>,
    /// 本轮成功写出的设备信息。
    info_written: Option<DeviceInfo>,
    /// 学习数据同步结果：None = 本轮没跑。
    learn: Option<Result<(), String>>,
    /// 学习数据同步成功后查到的已移除但仍有学习数据的设备。
    removed_with_data: Option<Vec<String>>,
    /// 本轮顺带的空间占用统计：(统计时的库, 结果)；None = 没算。
    usage: Option<(String, Result<wind_sync_ipc::Usage, String>)>,
    /// 本轮开始时取到的官方同步账号状态；不是账号型存储或没取到为 None。
    account: Option<AccountStatus>,
    /// 本轮的远端格式级别升级检查：(检查的同步库, 结果)；None = 没查。
    raise: Option<(String, Result<Raise, String>)>,
}

impl std::fmt::Debug for Round {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Round")
    }
}

/// 学习数据同步的最短间隔（强制轮次不受限）。
pub const LEARN_INTERVAL_SECS: u64 = 1800;

/// 同步中拒绝会改状态的命令时的提示。
const BUSY_MSG: &str = "正在同步，请稍后再试";
/// 远端格式级别未与本机一致时，多久再查一次名册看能否升级。
const LEVEL_CHECK_SECS: u64 = 3600;
/// 加入同步库后、确认身份前拒绝同步的提示。
const IDENTITY_MSG: &str = "请先确认本机身份";
/// 覆盖本机设置只完成一部分时的停止态文案：只有重新加入成功才解除。
const JOIN_INCOMPLETE: &str = "加入设备组未完成，请重试";
/// 大批量删除护栏停止时 `halted` / `last_error` 里的识别标记。
const MASS_MARK: &str = "为防误删已暂停";
/// 连续这么多次「稍后重试」类的轮次后，改按普通失败退避。
const MAX_FREE_RETRIES: u32 = 5;
/// `Shutdown` 后最多等工作线程收尾这么久。
const SHUTDOWN_WAIT: Duration = Duration::from_millis(2500);

#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// 启动后首次同步。
    pub first_delay: Duration,
    /// 文件变化去抖。
    pub debounce: Duration,
    /// 设置 / 机密变更后到下一轮的等待。
    pub settings_delay: Duration,
    /// 本轮因「文件在扫描后被改 / 正被用户编辑」放弃后，到下一轮的等待。
    pub retry_delay: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            first_delay: Duration::from_secs(30),
            debounce: Duration::from_secs(10),
            settings_delay: Duration::from_secs(2),
            retry_delay: Duration::from_secs(10),
        }
    }
}

/// 宿主给的本机名称：手机上 `gethostname` 没有意义，由宿主在生成设备号之前传入。
#[derive(Debug, Clone, Default)]
pub struct DeviceHint {
    /// 用户起的设备名（安卓 `Settings.Global.DEVICE_NAME`），作默认显示名。
    pub name: String,
    /// 型号（厂商 + 型号）：设备号优先由它派生；设备名为空时也作显示名。
    pub model: String,
    /// 电脑形态的设备（鸿蒙 PC / 二合一）：名册平台名另报，让别的设备看得出是电脑。
    /// 同步类别不随它变——跑的仍是手机端那套数据（`mobile/`），见 [`class_of_platform`]。
    pub desktop: bool,
}

pub struct Config {
    pub userdata_dir: std::path::PathBuf,
    pub state_dir: std::path::PathBuf,
    pub settings: SyncSettings,
    pub link: Arc<dyn CoreLink>,
    pub secrets: Box<dyn SecretStore>,
    pub factory: Box<dyn BackendFactory>,
    pub timing: Timing,
    /// 是否监听文件变化（测试可关；进程内运行的手机端不监听）。
    pub watch: bool,
    /// 本机设备类别：平台相关文件在远端的命名空间。
    pub class: DeviceClass,
    /// 绿色版：默认设备号加 `-portable`。
    pub portable: bool,
    /// 宿主给的本机名称；桌面为空，取主机名。
    pub device_hint: DeviceHint,
    /// 同步设置文件。平时由宿主写；导入配置文本时由本进程写，失败可原样恢复。
    pub settings_file: std::path::PathBuf,
    /// 只在被要求时（`sync_now`，含 `auto` / 确认大批量删除）才跑一轮，不按间隔与设置变更自行调度。
    /// 进程内运行的手机端由宿主决定何时同步。
    pub on_demand: bool,
    /// 官方同步的 API 根地址（登录用；与后端工厂里的同源）。
    pub api_base: String,
}

/// 最近一次取到的官方同步账号状态。
struct OfficialSeen {
    acct: AccountStatus,
    /// 取到的时间（unix 秒）。
    checked_at: u64,
}

/// 会连着存储跑很久的命令在 `Status.phase` 里的阶段：`resetting` 正在清空远端、`creating` 正在建库、
/// `checking` 正在连接并核对（导入同步密钥 / 配置文本）。
fn command_phase(op: Op) -> Option<&'static str> {
    match op {
        Op::ResetRemote => Some("resetting"),
        Op::CreateKey => Some("creating"),
        Op::ImportKey | Op::ImportLink => Some("checking"),
        _ => None,
    }
}

pub struct Runner {
    cfg: Config,
    settings: SyncSettings,
    secrets: Secrets,
    secret_error: Option<String>,
    state: SyncState,
    echo: Echo,
    factory: Arc<dyn BackendFactory>,
    tx: Sender<Input>,
    cancel: Arc<AtomicBool>,
    syncing: bool,
    /// 正在执行的长命令的阶段，见 [`command_phase`]；`status()` 优先报它。
    cmd_phase: Option<&'static str>,
    /// 同步进行中用户改了设置：本轮结束后再解除停止态。
    clear_halt_after_round: bool,
    force_now: bool,
    /// 宿主自动触发（`sync_now` 带 `auto`）排的一轮：不强制，学习数据间隔与退避照常生效。
    auto_now: bool,
    /// 进行中的这一轮由 auto 触发（且未被强制）：此时来的手动立即同步要在本轮后补一轮强制轮。
    round_auto: bool,
    /// 已结束的轮次数与最近一轮结果。
    round_no: u64,
    last_round: Option<RoundStats>,
    /// 进行中的这一轮是否由强制触发。
    round_forced: bool,
    /// 用户确认了大批量删除：下一轮放行（只此一轮）。
    allow_mass_once: bool,
    free_retries: u32,
    debounce_until: Option<Instant>,
    periodic_at: Instant,
    /// 本机相对上次同步有变化的文件（相对用户目录）；实时模式不维护。
    local_dirty: std::collections::BTreeSet<String>,
    /// 最近一次起的后台扫描序号：更早的扫描结果作废。
    dirty_epoch: u64,
    /// 有后台扫描在途。
    scan_inflight: bool,
    /// 扫描在途期间 `on_fs` 判出的结果（路径 → 现在是否相对上次同步有变化）：扫描结果回来时盖在它上面，
    /// 因为扫描读文件的时刻可能早于这些变化。
    dirty_touched: std::collections::BTreeMap<String, bool>,
    /// 本轮同步开始以来用户是否又动过文件：动过的话轮次结束后不能当作全部已同步，要重扫。
    fs_since_round: bool,
    conflicts: Vec<String>,
    last_sent: Option<Status>,
    /// 最近一次写到远端名册的本机信息；换远端、进程重启后为空（下次必写）。
    info_written: Option<DeviceInfo>,
    /// 学习数据上次同步成功的时间（unix 秒）。
    learn_last_ok: u64,
    /// 学习数据轮连续失败次数与下次允许自动重试的时间（unix 秒），退避同文件同步。
    learn_failures: u32,
    learn_retry_at: u64,
    /// 用户目录下属于本机目录或安装目录的前缀，扫描与监听都跳过。
    skips: Vec<String>,
    /// 已移除但远端仍有学习数据的设备号。
    removed_with_data: Vec<String>,
    /// 远端格式级别（docs/design/sync-format-compat.md）：已与本机一致的同步库（库标识含密钥校验值，
    /// 重置远端、换存储、换密钥都是新库，要重新检查）；上次检查的库与时间。
    level_settled: Option<String>,
    level_checked: Option<(String, Instant)>,
    /// 远端级别高于本机时给用户的更新提示（停止或只拉取），按同步库（学习库键）记：换库后不再显示。
    update_notice: Option<(String, String)>,
    /// 空间占用：缓存、统计中、最近失败原因、失败后下次自动重试的时间（unix 秒）。
    usage: Option<usage::Cached>,
    usage_busy: bool,
    usage_error: Option<String>,
    usage_retry_at: u64,
    /// 清除配置后还没执行过会改状态的命令：不写 `state.json`，设备号随设置重新派生。
    cleared: bool,
    /// 当前官方同步账号的状态；存储不是官方同步时为 None。
    official: Option<OfficialSeen>,
    /// 登录成功、等设置切到该账号才写进机密的令牌。
    pending_login: Option<login::PendingLogin>,
    /// 进行中或刚结束的登录（状态里的 `login`）。
    login: Option<wind_sync_ipc::LoginStatus>,
    login_session: Option<login::LoginSession>,
    /// 登录线程的编号，用来认出已作废的结果。
    login_seq: u64,
    /// 局域网能力；None 时不起剪贴板引擎与配对。
    lan: Option<LanEnv>,
    /// 剪贴板引擎暂停（移动端键盘收起时）：引擎不运行，配对照常可用。
    clip_paused: bool,
    /// 分享会话进行中：键盘收起（暂停）时引擎仍为「发送到」运行。
    share_active: bool,
    /// 图片缓存与收到的预告，跨引擎重建保留（见 `lan::clip_images`）。
    clip_images: Option<Arc<crate::clip::image_share::ImageShare>>,
    /// 本进程已把引擎所用的设备号落过盘：移动端每次弹出键盘都重建引擎，不必每次写盘。
    clip_state_saved: bool,
    /// 运行中的剪贴板引擎及其建起时的 (设备号, 同步密钥)：二者变了就重建。
    clip: Option<ClipEngine>,
    clip_key: Option<(String, String)>,
    /// 随引擎启停的系统剪贴板监听（也是引擎的写入端）。
    clip_watch: Option<Arc<SharedWatcher>>,
    /// 已记过「本机剪贴板不可用」：只记一次。
    clip_watch_noted: bool,
    /// 本机的配对窗口（关闭后仍留着，供界面查结果）。
    pair_window: Option<PairWindow>,
    /// 加入方浏览配对服务：发现后端、设备表、最近一次被查询的时刻。
    pair_scan: Option<lan::PairScan>,
    /// 配对加入的握手正在工作线程里进行。
    pair_joining: bool,
    /// 待补发的本机复制、发送过滤与去重，跨引擎重建保留（见 `clip::backlog`）。
    clip_backlog: Arc<crate::clip::ClipBacklog>,
    _watch: Option<watch::Watch>,
}

fn interval(s: &SyncSettings) -> Duration {
    Duration::from_secs(u64::from(s.interval_min.max(1)) * 60)
}

/// 本机文件里相对上次同步有变化的：内容与已同步的不同，或已同步过却在本机没了（删除）。
/// 范围外、被关掉的类别与本机目录不算。只读本机，不连网络。
fn local_dirty_files(
    local: &FsLocal,
    files: &std::collections::BTreeMap<String, wind_sync::manifest::Entry>,
    ns: &Namespace,
    skips: &[String],
) -> Vec<String> {
    let synced_hash = |rel: &str| {
        files
            .get(&to_remote(rel, ns))
            .and_then(|e| e.value())
            .unwrap_or_default()
    };
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for rel in local.all_files() {
        if !in_scope(&rel) || skipped(skips, &rel) {
            continue;
        }
        let hash = std::fs::read(local.abs_path(&rel))
            .ok()
            .map(|b| content_hash(&b))
            .unwrap_or_default();
        if hash != synced_hash(&rel) {
            out.push(rel.clone());
        }
        seen.insert(rel);
    }
    // 同步过、本机已经没有的
    for key in files.keys() {
        let Some(rel) = wind_sync::scope::to_local(key, ns) else {
            continue;
        };
        if seen.contains(&rel) || !in_scope(&rel) || skipped(skips, &rel) {
            continue;
        }
        if !synced_hash(&rel).is_empty() && !local.abs_path(&rel).exists() {
            out.push(rel);
        }
    }
    out
}

fn str_arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

/// 存储位置（地址 / 桶 / 账号）的指纹，不含机密。区域、前缀、寻址方式、地址末尾的 `/` 不算：凭据发往的还是同一处。
/// 官方同步按账号号，显示名不算。未知类型没有指纹。
fn backend_fingerprint(t: Option<&Target>) -> Option<String> {
    use wind_sync_ipc::normalize_url;
    match t? {
        Target::Unknown => None,
        Target::Webdav { url, user } => Some(format!("webdav\n{}\n{user}", normalize_url(url))),
        Target::S3 {
            endpoint,
            bucket,
            access_key_id,
            ..
        } => Some(format!(
            "s3\n{}\n{}\n{access_key_id}",
            normalize_url(endpoint),
            bucket.trim()
        )),
        Target::Official { account_id, .. } => Some(format!("official\n{account_id}")),
    }
}

/// 规范化地址之前可能落过盘的（指纹, 库标识）：旧算法用地址原样，测试包里的地址可能带末尾 `/`。
/// 当前地址原样与「规范化后 + `/`」两种写法都试，宿主已把地址规范化后再启动也认得出。
fn legacy_ids(t: Option<&Target>) -> Vec<(String, String)> {
    let Some(t) = t else { return Vec::new() };
    let (kind, raw, user_part, tail) = match t {
        // 官方同步出现时指纹已是新写法，没有旧格式可迁
        Target::Unknown | Target::Official { .. } => return Vec::new(),
        Target::Webdav { url, user } => ("webdav", url, format!("\n{user}"), String::new()),
        Target::S3 {
            endpoint,
            bucket,
            access_key_id,
            prefix,
            ..
        } => (
            "s3",
            endpoint,
            format!("\n{}\n{access_key_id}", bucket.trim()),
            format!("\n{}", prefix.trim().trim_matches('/')),
        ),
    };
    let mut urls = vec![
        raw.trim().to_string(),
        format!("{}/", wind_sync_ipc::normalize_url(raw)),
    ];
    urls.dedup();
    urls.into_iter()
        .map(|u| {
            let fp = format!("{kind}\n{u}{user_part}");
            let lib = format!("{fp}{tail}");
            (fp, lib)
        })
        .collect()
}

/// 机密里按旧算法记的存储指纹换成新算法的，返回是否改了。只差地址末尾 `/` 时不丢密码、不算未加入。
fn migrate_fingerprints(secrets: &mut Secrets, t: Option<&Target>) -> bool {
    let (new, new_lib) = (backend_fingerprint(t), library_id(t));
    let mut changed = false;
    for (fp, lib) in legacy_ids(t) {
        if secrets.backend_id.as_deref() == Some(fp.as_str()) && secrets.backend_id != new {
            secrets.backend_id.clone_from(&new);
            changed = true;
        }
        if secrets.dek_backend_id.as_deref() == Some(lib.as_str())
            && secrets.dek_backend_id != new_lib
        {
            secrets.dek_backend_id.clone_from(&new_lib);
            changed = true;
        }
    }
    changed
}

/// 同步库的位置：在凭据指纹之外再加 S3 前缀（WebDAV 的路径已在 URL 里）。
fn library_id(t: Option<&Target>) -> Option<String> {
    let base = backend_fingerprint(t)?;
    match t? {
        Target::S3 { prefix, .. } => Some(format!("{base}\n{}", prefix.trim().trim_matches('/'))),
        _ => Some(base),
    }
}

/// 学习数据私有状态的库标识：库位置 + 同步密钥校验值。
fn learn_library(settings: &SyncSettings, secrets: &Secrets) -> Option<String> {
    let lib = library_id(settings.backend.as_ref())?;
    let dek = Dek::from_base64(secrets.dek.as_deref()?).ok()?;
    Some(learn_round::library_key(&lib, &Meta::new(&dek).check))
}

/// 存储位置是否变了。
fn backend_changed(old: Option<&Target>, new: Option<&Target>) -> bool {
    backend_fingerprint(old) != backend_fingerprint(new)
}

/// 已存的存储密码只属于保存它时的存储位置；对不上（含没有指纹）就丢弃，返回是否丢了。
/// 实时改设置与进程启动（停用期间改过设置）共用这一处。未知类型不动：本版本用不上它，也不该替新版本丢凭据。
fn drop_password_if_backend_moved(secrets: &mut Secrets, backend: Option<&Target>) -> bool {
    if matches!(backend, Some(Target::Unknown)) {
        return false;
    }
    if secrets.password.is_some() && secrets.backend_id != backend_fingerprint(backend) {
        secrets.password = None;
        secrets.backend_id = None;
        return true;
    }
    false
}

/// 把引擎的「检测到大批量删除：本次将删除 N 个…（已同步共 M 个）」改写成面向用户的说明。
fn mass_deletion_message(raw: &str) -> String {
    let nums: Vec<&str> = raw
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .collect();
    match nums.as_slice() {
        [n, m, ..] => {
            format!("本机有 {n}/{m} 个文件看似被删除，{MASS_MARK}。确认无误请点「继续同步」")
        }
        _ => raw.to_string(),
    }
}

/// 名册里本机 `last_seen` 的刷新粒度：同一小时内不重写（每轮都写太勤，按日又让「最后在线」整天不动）。
const INFO_REFRESH_SECS: u64 = 3600;

/// 账号状态在状态里的写法，与服务端 `usage.state` 一致。
fn account_state_name(s: &AccountState) -> String {
    match s {
        AccountState::Active => "active".into(),
        AccountState::ReadOnly => "read_only".into(),
        AccountState::NotActivated => "none".into(),
        AccountState::Other(o) => o.clone(),
    }
}

fn platform() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "android") {
        "android"
    } else if cfg!(target_env = "ohos") {
        // 鸿蒙的 target_os 是 "linux"，须先于兜底判
        "harmonyos"
    } else {
        "linux"
    }
}

/// 写进名册的平台名：鸿蒙的电脑形态报 `harmonyos_pc`，其余同 [`platform`]。
fn roster_platform(base: &'static str, desktop: bool) -> &'static str {
    match base {
        "harmonyos" if desktop => "harmonyos_pc",
        p => p,
    }
}

/// 本机显示名：设置里填了用它，否则依次取宿主给的设备名、型号、主机名。
fn display_name(settings: &SyncSettings, hint: &DeviceHint) -> String {
    [&settings.device_name, &hint.name, &hint.model]
        .into_iter()
        .map(|s| s.trim())
        .find(|s| !s.is_empty())
        .map_or_else(crate::hostname::host_name, str::to_string)
}

/// 常见的默认主机名：同名机器很多，由它派生的号同号不代表是本机。
const GENERIC_HOSTS: &[&str] = &[
    "localhost",
    "ubuntu",
    "debian",
    "fedora",
    "archlinux",
    "raspberrypi",
    "macbook",
    "macbook-pro",
    "macbook-air",
    "imac",
    "mac-mini",
    "mac-studio",
    "android",
];

/// 新设备的默认号与其来源：型号优先（设备号明文出现在远端路径里，设备名常带真名），派生不出再依次试
/// 同步设置里的名字、系统设备名、主机名，都不行才随机。桌面没有型号，即由设置名或主机名派生。
fn default_device_id(
    settings: &SyncSettings,
    hint: &DeviceHint,
    portable: bool,
) -> (String, IdSource) {
    default_device_id_with_host(
        settings,
        hint,
        portable,
        crate::hostname::real_host_name().as_deref(),
    )
}

/// [`default_device_id`] 的纯函数形态：主机名由调用方给，测试不依赖运行机器。
fn default_device_id_with_host(
    settings: &SyncSettings,
    hint: &DeviceHint,
    portable: bool,
    host: Option<&str>,
) -> (String, IdSource) {
    let candidates = [
        (Some(hint.model.trim()), IdSource::Model),
        (Some(settings.device_name.trim()), IdSource::Name),
        (Some(hint.name.trim()), IdSource::DeviceName),
        (host, IdSource::Host),
    ];
    for (name, source) in candidates {
        if let Some(n) = name.filter(|n| ids::id_from_name(n).is_some()) {
            let id = ids::default_device_id(n, portable);
            let generic = source == IdSource::Host
                && GENERIC_HOSTS.contains(&ids::id_from_name(n).unwrap_or_default().as_str());
            return (id, if generic { IdSource::Random } else { source });
        }
    }
    (ids::default_device_id("", portable), IdSource::Random)
}

/// 名册里已有与本机同号的设备时界面的建议默认项，由号的来源决定：同步设置里起的名字或（非默认）主机名
/// 派生的，同号多半是本机重装，建议恢复；型号、系统设备名（常是默认型号名）、随机码、默认主机名或来源
/// 未知的，同号是另一台设备，建议作为新设备，恢复为它只能由用户主动选——否则会顶替对方的身份。
fn same_id_default(source: IdSource) -> &'static str {
    match source {
        IdSource::Name | IdSource::Host => "restore",
        IdSource::Model | IdSource::DeviceName | IdSource::Random | IdSource::Unknown => {
            "new_device"
        }
    }
}

/// 本机所在组号；状态里为空按单机组（= 设备号）。
fn group_of(state: &SyncState) -> &str {
    if state.group.is_empty() {
        &state.device
    } else {
        &state.group
    }
}

/// 本机要写进名册的信息。
fn local_info(
    settings: &SyncSettings,
    hint: &DeviceHint,
    state: &SyncState,
    now: u64,
) -> DeviceInfo {
    DeviceInfo {
        name: display_name(settings, hint),
        platform: roster_platform(platform(), hint.desktop).into(),
        app_version: env!("WIND_APP_VERSION").into(),
        caps: vec!["files".into()],
        last_seen: now,
        group: group_of(state).to_string(),
        group_name: state.group_name.clone(),
        group_name_at: state.group_name_at,
        level: FORMAT_LEVEL,
    }
}

/// 名册里同组他人的组名比本机新则采用（只改本机状态）。
fn adopt_group_name(state: &mut SyncState, roster: &[DeviceEntry]) {
    let group = group_of(state).to_string();
    let newest = roster
        .iter()
        .filter(|(dev, _)| *dev != state.device)
        .filter_map(|(_, r)| r.as_ref().ok())
        .filter(|i| i.group == group && i.group_name_at > state.group_name_at)
        .max_by_key(|i| i.group_name_at);
    if let Some(i) = newest {
        state.group_name = i.group_name.clone();
        state.group_name_at = i.group_name_at;
    }
}

/// 名册里的本机信息是否需要重写：内容变了；`periodic` 时另加「last_seen 与现在不在同一个整点小时」。
fn info_stale(written: Option<&DeviceInfo>, want: &DeviceInfo, periodic: bool) -> bool {
    let Some(w) = written else { return true };
    let same = DeviceInfo {
        last_seen: w.last_seen,
        ..want.clone()
    } == *w;
    !same || (periodic && w.last_seen / INFO_REFRESH_SECS != want.last_seen / INFO_REFRESH_SECS)
}

/// 首个空闲组号：`base`、`base-2`…；不等于 `taken`，也不被名册里 `skip` 以外的成员使用。
fn free_group(
    roster: &[DeviceEntry],
    base: &str,
    skip: &[&str],
    taken: Option<&str>,
) -> Result<String, String> {
    let used = |g: &str| {
        taken == Some(g)
            || roster
                .iter()
                .any(|(d, r)| !skip.contains(&d.as_str()) && r.as_ref().is_ok_and(|i| i.group == g))
    };
    (1..1000)
        .map(|n| ids::with_suffix(base, n))
        .find(|g| !used(g))
        .ok_or_else(|| "找不到可用的组号".to_string())
}

/// 重新加入成功：解除「加入设备组未完成」的停止态与错误文案。
fn clear_join_halt(state: &mut SyncState) {
    if state.retry.halted.as_deref() == Some(JOIN_INCOMPLETE) {
        state.retry.last_error = None;
    }
    state.retry.clear_halt();
}

/// 名册里的平台对应的设备类别。鸿蒙电脑形态（`harmonyos_pc`）也归移动端：它跑的是手机端 App，
/// 设置与皮肤在 `mobile/` 下，归桌面就既收不到自己的设置，又会拿到用不了的电脑主题。
fn class_of_platform(platform: &str) -> DeviceClass {
    if matches!(platform, "android" | "harmonyos" | "harmonyos_pc") {
        DeviceClass::Mobile
    } else {
        DeviceClass::Desktop
    }
}

/// 删除改号前的旧号目录：删成功或已归别处的移出待删列表，失败的留待下一轮。
fn retire_old_ids(b: &dyn Backend, dek: &Dek, state: &mut SyncState) {
    let device = state.device.clone();
    state.retired_ids.retain(|r| {
        if r.id == device {
            return false;
        }
        match identity::retire_device(b, dek, r) {
            Ok(true) => {
                log!("已删除旧设备号 {}", r.id);
                false
            }
            Ok(false) => {
                log!("旧设备号 {} 已被别处继续使用，不删除", r.id);
                false
            }
            Err(e) => {
                log!("删除旧设备号 {} 失败: {}", r.id, sync_error(&e));
                true
            }
        }
    });
}

impl Runner {
    fn ns(&self) -> Namespace {
        Namespace::new(self.cfg.class, group_of(&self.state))
    }

    pub fn new(mut cfg: Config, tx: Sender<Input>) -> Runner {
        let (secrets, secret_error) = match Secrets::load(&*cfg.secrets) {
            Ok(s) => (s, None),
            Err(e) => {
                log!("{e}");
                (Secrets::default(), Some(e))
            }
        };
        let mut secrets = secrets;
        if migrate_fingerprints(&mut secrets, cfg.settings.backend.as_ref()) {
            log!("存储指纹已按新写法更新");
            if let Err(e) = secrets.save(&*cfg.secrets) {
                log!("{e}");
            }
        }
        let (old_id, old_password) = (secrets.backend_id.clone(), secrets.password.clone());
        if drop_password_if_backend_moved(&mut secrets, cfg.settings.backend.as_ref()) {
            log!("存储后端已变更，已清除保存的存储凭据");
            login::revoke_if_official(&cfg.api_base, old_id.as_deref(), old_password);
            if let Err(e) = secrets.save(&*cfg.secrets) {
                log!("{e}");
            }
        }
        let (default_id, source) = default_device_id(&cfg.settings, &cfg.device_hint, cfg.portable);
        let state = statefile::load(&cfg.state_dir, &default_id, source);
        let learn_last_ok = learn_library(&cfg.settings, &secrets)
            .map_or(0, |lib| learn_round::load_last_ok(&cfg.state_dir, &lib));
        let settings = cfg.settings.clone();
        let cached_usage = usage::load(&cfg.state_dir);
        // 打字统计在本进程没运行时被关掉
        if !settings.content.stats {
            learn_round::clear_peer_stats(&cfg.userdata_dir);
        }
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        let skips = local_skips(&cfg.userdata_dir, &cfg.state_dir, exe_dir.as_deref());
        if !skips.is_empty() {
            log!("用户目录下的本机目录不同步: {skips:?}");
        }
        let watch = cfg.watch.then(|| {
            watch::start(&cfg.userdata_dir, skips.clone(), tx.clone())
                .map_err(|e| log!("{e}；仅靠定时同步"))
                .ok()
        });
        let periodic_at = Instant::now() + cfg.timing.first_delay;
        let factory: Arc<dyn BackendFactory> = Arc::from(std::mem::replace(
            &mut cfg.factory,
            Box::new(crate::backends::NoFactory),
        ));
        Runner {
            cfg,
            settings,
            secrets,
            secret_error,
            state,
            echo: Arc::new(Mutex::new(Default::default())),
            factory,
            tx,
            cancel: Arc::new(AtomicBool::new(false)),
            syncing: false,
            cmd_phase: None,
            clear_halt_after_round: false,
            force_now: false,
            auto_now: false,
            round_auto: false,
            round_no: 0,
            last_round: None,
            round_forced: false,
            allow_mass_once: false,
            free_retries: 0,
            debounce_until: None,
            periodic_at,
            local_dirty: Default::default(),
            dirty_epoch: 0,
            scan_inflight: false,
            dirty_touched: Default::default(),
            fs_since_round: false,
            conflicts: Vec::new(),
            last_sent: None,
            info_written: None,
            learn_last_ok,
            learn_failures: 0,
            learn_retry_at: 0,
            removed_with_data: Vec::new(),
            level_settled: None,
            level_checked: None,
            update_notice: None,
            usage: cached_usage,
            usage_busy: false,
            usage_error: None,
            usage_retry_at: 0,
            skips,
            cleared: false,
            official: None,
            pending_login: None,
            login: None,
            login_session: None,
            login_seq: 0,
            lan: None,
            clip_paused: false,
            share_active: false,
            clip_images: None,
            clip_state_saved: false,
            clip: None,
            clip_key: None,
            clip_watch: None,
            clip_watch_noted: false,
            pair_window: None,
            pair_scan: None,
            pair_joining: false,
            clip_backlog: Arc::default(),
            _watch: watch.flatten(),
        }
    }

    // ── 状态 ───────────────────────────────────────────────

    /// 已启用且存储类型可用；未知类型不算，不调度同步轮。
    fn configured(&self) -> bool {
        self.settings.enabled && self.settings.backend.is_some() && !self.settings.backend_unknown()
    }

    /// 已持有同步密钥，且它在当前存储位置核对通过过；换了存储位置后要重新核对。
    fn joined(&self) -> bool {
        let id = library_id(self.settings.backend.as_ref());
        self.secrets.dek.is_some() && id.is_some() && self.secrets.dek_backend_id == id
    }

    /// 同步密钥在 `lib`（核对时的库位置）核对通过：仅当它仍是当前位置才记下。
    fn mark_verified(&mut self, lib: Option<String>) {
        if self.secrets.dek.is_some()
            && lib.is_some()
            && lib == library_id(self.settings.backend.as_ref())
            && self.secrets.dek_backend_id != lib
        {
            self.secrets.dek_backend_id = lib;
            if let Err(e) = self.save_secrets() {
                log!("{e}");
            }
        }
    }

    /// 远端没有库或密钥对不上：之前的核对结论作废。
    fn invalidate_verified(&mut self) {
        if self.secrets.dek_backend_id.take().is_some()
            && let Err(e) = self.save_secrets()
        {
            log!("{e}");
        }
    }

    fn ready(&self) -> bool {
        self.secrets.password.is_some() && self.secrets.dek.is_some()
    }

    /// 互通圈的「锁定」态：文件同步开着且有密钥，密钥是同步库的，配对不能换掉它（设计 sync-clipboard.md §3）。
    pub(super) fn key_locked(&self) -> bool {
        self.settings.files_enabled() && self.secrets.dek.is_some()
    }

    /// [`Status::key_state`]：`none` / `free` / `circle` / `locked`。
    fn key_state(&self) -> &'static str {
        if self.secrets.dek.is_none() {
            "none"
        } else if self.key_locked() {
            "locked"
        } else if self.secrets.key_shared {
            "circle"
        } else {
            "free"
        }
    }

    /// 互通圈号（单向派生，可公开显示，见 [`wind_lan::circle_id`]）；没有或解析不了密钥为空。
    fn circle_id(&self) -> String {
        self.dek()
            .map(|d| wind_lan::circle_id(&d.lan_psk()))
            .unwrap_or_default()
    }

    /// 配对窗口把 `key_check` 对应的密钥交了出去：仍是本机现用的那把，就记为已共用并落盘。
    pub(super) fn note_key_given(&mut self, key_check: &str) {
        let current = self.dek().is_ok_and(|d| Meta::new(&d).check == key_check);
        if !current || self.secrets.key_shared {
            return;
        }
        self.secrets.key_shared = true;
        match self.save_secrets() {
            Ok(()) => log!("同步密钥已交给配对的设备，本机进入互通圈"),
            Err(e) => log!("记下「密钥已共用」失败: {e}"),
        }
        self.report();
    }

    /// 能自动调度：已配置、机密齐全、身份已确认、没停在错误态。
    fn runnable(&self) -> bool {
        self.configured()
            && self.ready()
            && self.state.identity_confirmed
            && self.state.retry.halted.is_none()
    }

    /// 已加入同步库但尚未确认身份。
    fn needs_identity(&self) -> bool {
        self.secrets.dek.is_some() && !self.state.identity_confirmed
    }

    /// 覆盖本机设置只完成一部分：此时同步会把半成品当本机修改传进旧组。
    fn join_incomplete(&self) -> bool {
        self.state.retry.halted.as_deref() == Some(JOIN_INCOMPLETE)
    }

    /// 解除停止态；加入组未完成的停止态除外。
    fn clear_halt(&mut self) {
        if !self.join_incomplete() {
            self.state.retry.clear_halt();
        }
    }

    /// 停在「另一台设备在用本机号」上。
    fn id_conflict(&self) -> bool {
        let msg = sync_error(&SyncError::DeviceIdConflict(self.state.device.clone()));
        self.state.retry.halted.as_deref() == Some(msg.as_str())
    }

    pub fn status(&self) -> Status {
        let unknown = self.settings.backend_unknown();
        let phase = if let Some(p) = self.cmd_phase {
            p
        } else if unknown {
            "error"
        } else if !self.configured() {
            "not_configured"
        } else if !self.ready() {
            "needs_setup"
        } else if self.syncing {
            "syncing"
        } else if self.id_conflict() {
            "error"
        } else if self.state.retry.halted.is_some() {
            "halted"
        } else if self.state.retry.last_error.is_some() {
            "error"
        } else {
            "idle"
        };
        Status {
            phase: phase.into(),
            last_ok: self.state.last_ok.map(|t| t as i64),
            last_error: self
                .secret_error
                .clone()
                .or_else(|| unknown.then(|| wind_sync_ipc::BACKEND_UNKNOWN.to_string()))
                .or_else(|| self.state.retry.last_error.clone()),
            pending: self.state.pending.len() as u32,
            local_changes: if self.settings.mode.watches_files() {
                0
            } else {
                self.local_dirty.len() as u32
            },
            conflicts: self.conflicts.len() as u32,
            conflict_paths: self
                .conflicts
                .iter()
                .take(wind_sync_ipc::MAX_CONFLICT_PATHS)
                .cloned()
                .collect(),
            has_secret: self.ready(),
            joined: self.joined(),
            has_key: self.secrets.dek.is_some(),
            key_state: self.key_state().into(),
            circle: self.circle_id(),
            device: self.state.device.clone(),
            device_name: display_name(&self.settings, &self.cfg.device_hint),
            same_id_default: same_id_default(self.state.id_source).into(),
            group: group_of(&self.state).to_string(),
            group_name: self.state.group_name.clone(),
            needs_identity: self.needs_identity(),
            round: self.round_no,
            last_round: self.last_round.clone(),
            removed_with_data: self.removed_with_data.clone(),
            usage: self.current_usage().cloned(),
            usage_busy: self.usage_busy,
            usage_error: self.usage_error.clone(),
            official: self.official_status(),
            login: self.login.clone(),
            update_notice: self.current_update_notice(),
        }
    }

    /// 要检查远端格式级别的同步库：当前库尚未与本机一致，且距上次检查这个库超过一小时
    /// （进程启动或换库后第一轮必查）。不需要检查返回 None。
    fn level_due(&self) -> Option<String> {
        let lib = learn_library(&self.settings, &self.secrets)?;
        if self.level_settled.as_deref() == Some(lib.as_str()) {
            return None;
        }
        let recent = self
            .level_checked
            .as_ref()
            .is_some_and(|(l, t)| *l == lib && t.elapsed() < Duration::from_secs(LEVEL_CHECK_SECS));
        (!recent).then_some(lib)
    }

    fn apply_raise(&mut self, lib: &str, r: &Result<Raise, String>) {
        match r {
            Ok(Raise::AtLevel) => self.level_settled = Some(lib.to_string()),
            Ok(Raise::Raised) => {
                log!("远端同步库已升级到格式级别 {FORMAT_LEVEL}");
                self.level_settled = Some(lib.to_string());
            }
            Ok(Raise::Blocked(devs)) => {
                log!("暂不升级远端格式：这些设备版本较旧或未知 {devs:?}");
            }
            Ok(Raise::Refused(msg)) => log!("暂不升级远端格式：{msg}"),
            Err(e) => log!("检查远端格式级别失败: {e}"),
        }
    }

    /// 状态里的官方同步一块：账号用设置里的打码邮箱。
    fn official_status(&self) -> Option<OfficialStatus> {
        let Some(Target::Official { account, .. }) = &self.settings.backend else {
            return None;
        };
        let seen = self.official.as_ref()?;
        let a = &seen.acct;
        Some(OfficialStatus {
            account: account.clone(),
            used: a.used,
            quota: a.quota,
            state: account_state_name(&a.state),
            expires_at: a.expires_at.map(|t| t as i64),
            purge_at: a.purge_at.map(|t| t as i64),
            manage_url: a.manage_url.clone(),
            checked_at: seen.checked_at as i64,
        })
    }

    /// 已知账号不在可写状态：只拉取，不写远端（含名册里的本机信息）。
    fn pull_only(&self) -> bool {
        needs_pull_only(self.official.as_ref().map(|s| &s.acct))
    }

    /// 记下官方同步账号状态（取到时的库须仍是当前库）。
    /// 官方同步的空间占用就是账号用量，同步改掉明细缓存，两处始终是同一次读取的值。
    fn record_account(&mut self, lib: Option<&str>, acct: AccountStatus, now: u64) {
        if lib.is_some() && lib == library_id(self.settings.backend.as_ref()).as_deref() {
            if let Some(ulib) = learn_library(&self.settings, &self.secrets) {
                let u = usage::from_account(&acct, now);
                let same = self.usage.as_ref().is_some_and(|c| {
                    c.library == ulib && c.usage.total == u.total && c.usage.provider == u.provider
                });
                if !same {
                    self.apply_usage(ulib, Ok(u), now);
                }
            }
            self.official = Some(OfficialSeen {
                acct,
                checked_at: now,
            });
        }
    }

    /// 属于当前同步库的更新提示。
    fn current_update_notice(&self) -> Option<String> {
        let (lib, n) = self.update_notice.as_ref()?;
        (Some(lib) == learn_library(&self.settings, &self.secrets).as_ref()).then(|| n.clone())
    }

    /// 属于当前同步库的空间占用缓存。
    fn current_usage(&self) -> Option<&wind_sync_ipc::Usage> {
        let lib = learn_library(&self.settings, &self.secrets)?;
        self.usage
            .as_ref()
            .filter(|c| c.library == lib)
            .map(|c| &c.usage)
    }

    /// 本轮是否顺带统计 `lib` 的空间占用。
    fn usage_due(&self, lib: &str, now: u64) -> bool {
        usage::due(self.usage.as_ref(), lib, now, self.usage_retry_at)
    }

    /// 记下一次统计结果。失败只记原因、推迟自动重试，不动缓存与统计时间。
    fn apply_usage(&mut self, lib: String, r: Result<wind_sync_ipc::Usage, String>, now: u64) {
        match r {
            Ok(u) => {
                let c = usage::Cached {
                    library: lib,
                    usage: u,
                };
                if let Err(e) = usage::save(&self.cfg.state_dir, &c) {
                    log!("{e}");
                }
                self.usage = Some(c);
                self.usage_error = None;
                self.usage_retry_at = 0;
            }
            Err(e) => {
                log!("统计空间占用失败: {e}");
                self.usage_error = Some(e);
                self.usage_retry_at = now.saturating_add(usage::RETRY_SECS);
            }
        }
    }

    fn report(&mut self) {
        let s = self.status();
        if self.last_sent.as_ref() != Some(&s) {
            self.cfg.link.send(FromSync::Status(s.clone()));
            self.last_sent = Some(s);
        }
    }

    fn save_state(&self) {
        if self.cleared {
            return;
        }
        if let Err(e) = statefile::save(&self.cfg.state_dir, &self.state) {
            log!("{e}");
        }
    }

    fn save_secrets(&mut self) -> Result<(), String> {
        self.secrets.save(&*self.cfg.secrets)?;
        self.secret_error = None;
        Ok(())
    }

    // ── 主循环 ─────────────────────────────────────────────

    /// 下一次要跑同步的时刻；不可调度返回 None。
    fn next_wake(&self, now: Instant) -> Option<Instant> {
        if self.syncing || self.usage_busy || !self.runnable() {
            return None;
        }
        if self.force_now || self.auto_now {
            return Some(now);
        }
        // 宿主自行安排（手机端）或用户选了手动：只有上面的强制 / auto 才会起一轮
        if self.cfg.on_demand || !self.settings.mode.schedules() {
            return None;
        }
        let mut t = self.periodic_at;
        if let Some(d) = self.debounce_until {
            t = t.min(d);
        }
        // 退避：不早于上次失败后约定的重试时刻
        let wait = self.state.retry.next_at.saturating_sub(now_unix());
        Some(t.max(now + Duration::from_secs(wait)))
    }

    /// 阻塞运行直到 `Shutdown` / stdin EOF。
    pub fn run(&mut self, rx: Receiver<Input>) {
        self.report();
        self.scan_local_dirty();
        loop {
            let now = Instant::now();
            let wake = self.next_wake(now);
            if wake.is_some_and(|w| w <= now) {
                self.start_round();
                continue;
            }
            self.expire_lan(now);
            // 没有到期事项就一直等输入：手机上空闲时这条线程不醒
            let r = match [wake, self.lan_wake()].into_iter().flatten().min() {
                Some(w) => rx.recv_timeout(w - now),
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match r {
                Ok(Input::Core(ToSync::Shutdown)) | Ok(Input::Eof) => {
                    self.wind_down(&rx);
                    break;
                }
                Ok(i) => self.handle(i),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        // 撤销局域网公告、停掉监听
        self.clip = None;
        self.stop_clip_watch();
        self.pair_window = None;
        self.pair_scan = None;
        self.save_state();
        log!("同步进程退出");
    }

    /// 退出前：取消登录并吊销没用上的令牌；叫停进行中的一轮，等它释放编辑会话（等不到就不等了，core 会代为收尾）。
    fn wind_down(&mut self, rx: &Receiver<Input>) {
        self.cancel.store(true, Ordering::SeqCst);
        let revoking = self.revoke_for_shutdown();
        let end = Instant::now() + SHUTDOWN_WAIT;
        while self.syncing {
            let left = end.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left) {
                Ok(Input::RoundDone(r)) => self.finish_round(*r),
                Ok(Input::LoginDone(d)) => {
                    // 取消前已换到的令牌：不会再用，吊销
                    let tokens: Vec<String> = d.into_token().into_iter().collect();
                    login::revoke_all_now(&self.cfg.api_base, &tokens);
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        if let Some(h) = revoking {
            let _ = h.join();
        }
    }

    fn handle(&mut self, i: Input) {
        match i {
            Input::RoundDone(r) => self.finish_round(*r),
            Input::UsageDone(d) => {
                let commands::UsageDone {
                    lib,
                    library_id,
                    result,
                } = *d;
                self.usage_busy = false;
                let now = now_unix();
                match result {
                    Ok(commands::UsageResult::Account(a)) => {
                        self.record_account(library_id.as_deref(), a, now)
                    }
                    Ok(commands::UsageResult::Measured(u)) => self.apply_usage(lib, Ok(u), now),
                    Err(e) => self.apply_usage(lib, Err(e), now),
                }
                self.report();
            }
            Input::LoginDone(d) => {
                self.on_login_done(*d);
                self.report();
            }
            Input::Core(ToSync::Settings(s)) => self.on_settings(s),
            Input::Core(ToSync::Command {
                id,
                op: Op::ClipFetchImage,
                args,
            }) => self.fetch_clip_image(id, &args),
            Input::Core(ToSync::Command {
                id,
                op: Op::PairJoin,
                args,
            }) => self.start_pair_join(id, &args),
            // 接受、拒绝、取消、发送要拨给对端或查磁盘：在工作线程里做
            Input::Core(ToSync::Command {
                id,
                op:
                    op @ (Op::TransferAccept
                    | Op::TransferReject
                    | Op::TransferCancel
                    | Op::TransferSend),
                args,
            }) if wind_sync_ipc::ANY_FILE => self.transfer_command(id, op, &args),
            Input::PairJoined { cmd, result } => self.finish_pair_join(cmd, *result),
            Input::PairGranted { key_check } => self.note_key_given(&key_check),
            Input::Core(ToSync::Command { id, op, args }) => {
                let r = self.command(op, &args);
                // 先报状态再回执：core 收到回执时已见到命令带来的状态变化
                self.report();
                self.cfg.link.send(FromSync::command_reply(id, r));
            }
            Input::Fs(p) => self.on_fs(&p),
            Input::LocalDirty(d) => {
                let (epoch, paths) = *d;
                if epoch == self.dirty_epoch {
                    let mut set: std::collections::BTreeSet<String> = paths.into_iter().collect();
                    // 扫描期间 on_fs 已判过的路径以它为准
                    for (rel, dirty) in std::mem::take(&mut self.dirty_touched) {
                        if dirty {
                            set.insert(rel);
                        } else {
                            set.remove(&rel);
                        }
                    }
                    self.scan_inflight = false;
                    if set != self.local_dirty {
                        self.local_dirty = set;
                        self.report();
                    }
                }
            }
            Input::ClipChanged { text, excluded } => {
                if let Some(e) = &mut self.clip {
                    e.on_local_copy(&text, CopyFlags { excluded });
                } else {
                    self.queue_paused_copy(&text, CopyFlags { excluded });
                }
            }
            Input::ClipImageChanged { png } => {
                if let Some(e) = &mut self.clip {
                    e.on_local_image(&png, CopyFlags::default());
                }
            }
            Input::ClipWrittenByUs(text) => {
                if let Some(e) = &mut self.clip {
                    e.written_by_us(&text);
                } else {
                    self.clip_backlog
                        .note_written(crate::clip::filter::text_hash(&text));
                }
            }
            Input::ClipActive(on) => self.clip_paused = !on,
            Input::ShareActive(on) => self.share_active = on,
            Input::ClipSend {
                target,
                what,
                reply,
            } => match &self.clip {
                Some(e) => {
                    let sender = e.sender();
                    let spawned = std::thread::Builder::new()
                        .name("sync-clip-send".into())
                        .spawn({
                            let reply = reply.clone();
                            move || {
                                let _ = reply.send(sender.send_to_id(&target, what));
                            }
                        });
                    if spawned.is_err() {
                        let _ = reply.send(Err(crate::clip::SendError::Failed));
                    }
                }
                None => {
                    let why = if !self.settings.clip.enabled {
                        crate::clip::SendError::Disabled
                    } else if !self.settings.clip.files {
                        crate::clip::SendError::FilesOff
                    } else {
                        crate::clip::SendError::NotRunning
                    };
                    let _ = reply.send(Err(why));
                }
            },
            Input::ClipPeers { reply } => {
                let _ = reply.send(
                    self.clip
                        .as_ref()
                        .map(|e| e.peer_list())
                        .unwrap_or_default(),
                );
            }
            Input::ClipPending { reply } => {
                let n = self
                    .clip
                    .as_ref()
                    .map_or(0, |e| e.sender().pending_outgoing());
                let _ = reply.send(n);
            }
            Input::Core(_) | Input::Eof => {}
        }
        // 设置、密钥、设备号都可能变了：按现状启停剪贴板引擎
        self.reconcile_clip();
    }

    fn on_settings(&mut self, s: SyncSettings) {
        if s == self.settings {
            return;
        }
        if migrate_fingerprints(&mut self.secrets, s.backend.as_ref())
            && let Err(e) = self.save_secrets()
        {
            log!("{e}");
        }
        // 存储位置变了，已存的密码不能再发往新地址（防凭据被转发到别处）；换出官方账号时吊销其令牌
        let (old_id, old_password) = (
            self.secrets.backend_id.clone(),
            self.secrets.password.clone(),
        );
        if drop_password_if_backend_moved(&mut self.secrets, s.backend.as_ref()) {
            log!("存储后端已变更，已清除保存的存储凭据");
            login::revoke_if_official(&self.cfg.api_base, old_id.as_deref(), old_password);
            if let Err(e) = self.save_secrets() {
                log!("{e}");
            }
        }
        let moved = backend_changed(self.settings.backend.as_ref(), s.backend.as_ref());
        let old_library = learn_library(&self.settings, &self.secrets);
        let stats_off = self.settings.content.stats && !s.content.stats;
        self.settings = s;
        // 切到了刚登录的账号：这时才把令牌写进机密
        self.commit_pending_login();
        // 清除后还没用过：设备号按新设置（设备名）重新派生
        if self.cleared {
            self.reset_fresh_state();
        }
        if moved {
            self.info_written = None;
        }
        if moved || !matches!(self.settings.backend, Some(Target::Official { .. })) {
            self.official = None;
        }
        if learn_library(&self.settings, &self.secrets) != old_library {
            self.reload_learn_clock();
        }
        // 关掉打字统计：他机统计不再更新，删掉免得统计页把陈旧数据当作当前合计；重新打开后下一轮重新下载
        if stats_off {
            learn_round::clear_peer_stats(&self.cfg.userdata_dir);
        }
        // 用户改了设置：解除停止态，稍后按新设置跑一轮
        if self.syncing {
            self.clear_halt_after_round = true;
        } else {
            self.clear_halt();
            self.save_state();
        }
        self.kick();
        // 方式、同步内容或存储变了，「未同步改动」的口径随之变
        self.scan_local_dirty();
        self.publish_info(false);
        self.report();
    }

    /// 稍后（`settings_delay`）跑一轮。
    fn kick(&mut self) {
        self.periodic_at = Instant::now() + self.cfg.timing.settings_delay;
    }

    /// 文件事件：与已同步内容或我们刚写的内容一致的（回声）忽略。
    ///
    /// 实时模式据此排一轮同步；定时与手动模式不触发同步，只记下「这个文件相对上次同步变了」，
    /// 供设置页提示还有多少改动没同步。
    fn on_fs(&mut self, rel: &str) {
        if !self.runnable()
            || !in_scope(rel)
            || skipped(&self.settings.content.skip_prefixes(), rel)
        {
            return;
        }
        let hash = std::fs::read(self.abs(rel))
            .ok()
            .map(|b| content_hash(&b))
            .unwrap_or_default();
        if lock(&self.echo).get(rel) == Some(&hash) {
            return;
        }
        let synced = self
            .state
            .files
            .get(&to_remote(rel, &self.ns()))
            .and_then(|e| e.value())
            .unwrap_or_default();
        if !self.settings.mode.watches_files() {
            self.fs_since_round = true;
            let dirty = synced != hash;
            if self.scan_inflight {
                self.dirty_touched.insert(rel.to_string(), dirty);
            }
            let changed = if dirty {
                self.local_dirty.insert(rel.to_string())
            } else {
                self.local_dirty.remove(rel)
            };
            if changed {
                self.report();
            }
            return;
        }
        if synced == hash {
            return;
        }
        self.debounce_until = Some(Instant::now() + self.cfg.timing.debounce);
    }

    /// 起一次后台扫描，找出相对上次同步有变化的本机文件（结果经 [`Input::LocalDirty`] 回来）。
    /// 实时模式不用：那里的改动很快就会同步。
    fn scan_local_dirty(&mut self) {
        self.dirty_epoch += 1;
        self.dirty_touched.clear();
        if self.settings.mode.watches_files() {
            self.scan_inflight = false;
            if !self.local_dirty.is_empty() {
                self.local_dirty.clear();
            }
            return;
        }
        self.scan_inflight = true;
        let epoch = self.dirty_epoch;
        let local = FsLocal::new(
            self.cfg.userdata_dir.clone(),
            self.cfg.link.clone(),
            self.echo.clone(),
        );
        let (files, ns, skips) = (self.state.files.clone(), self.ns(), self.effective_skips());
        let tx = self.tx.clone();
        let _ = std::thread::Builder::new()
            .name("sync-dirty-scan".into())
            .spawn(move || {
                let _ = tx.send(Input::LocalDirty(Box::new((
                    epoch,
                    local_dirty_files(&local, &files, &ns, &skips),
                ))));
            });
    }

    /// 本机目录前缀加上被关闭的资源类前缀：同步引擎当范围外处理。
    pub(super) fn effective_skips(&self) -> Vec<String> {
        let mut v = self.skips.clone();
        v.extend(self.settings.content.skip_prefixes());
        v
    }

    fn abs(&self, rel: &str) -> std::path::PathBuf {
        rel.split('/')
            .fold(self.cfg.userdata_dir.clone(), |p, s| p.join(s))
    }

    // ── 同步 ───────────────────────────────────────────────

    /// 本轮是否该同步学习数据：强制，或距上次成功已满 30 分钟且不在失败退避期。
    fn learn_due(&self, now: u64, force: bool) -> bool {
        force || (now >= self.learn_last_ok + LEARN_INTERVAL_SECS && now >= self.learn_retry_at)
    }

    /// 学习数据轮的最终判定：学习类三项任一开启，且到期。
    fn learn_wanted(&self, now: u64, force: bool) -> bool {
        self.settings.content.any_learn() && self.learn_due(now, force)
    }

    /// 起工作线程跑一轮；结果经 `Input::RoundDone` 回主循环。
    fn start_round(&mut self) {
        let force = std::mem::take(&mut self.force_now);
        self.round_auto = std::mem::take(&mut self.auto_now) && !force;
        self.round_forced |= force;
        let allow_mass = std::mem::take(&mut self.allow_mass_once);
        self.debounce_until = None;
        self.fs_since_round = false;
        let dek = match self.dek() {
            Ok(d) => d,
            Err(msg) => {
                self.round_failed(&msg);
                return;
            }
        };
        self.syncing = true;
        let now = now_unix();
        let mut ctx = SyncCtx::new(now, self.ns());
        ctx.force = force;
        ctx.gc = true;
        ctx.allow_mass_delete = allow_mass;
        let learn_due = self.learn_wanted(now, force);
        let level_lib = self.level_due();
        if let Some(lib) = &level_lib {
            self.level_checked = Some((lib.clone(), Instant::now()));
        }
        let official = matches!(self.settings.backend, Some(Target::Official { .. }));
        // 官方同步的占用随账号状态更新，不在轮次里统计
        let usage_lib = learn_library(&self.settings, &self.secrets)
            .filter(|lib| !official && self.usage_due(lib, now));
        self.usage_busy = usage_lib.is_some();
        let echo_before = lock(&self.echo).clone();
        let want = local_info(&self.settings, &self.cfg.device_hint, &self.state, now);
        let info_stale_now = info_stale(self.info_written.as_ref(), &want, true);
        let mut state = self.state.clone();
        let failures_before = state.retry.failures;
        let (factory, settings, password) = (
            self.factory.clone(),
            self.settings.clone(),
            self.secrets.password.clone().unwrap_or_default(),
        );
        let mut local = FsLocal::new(
            self.cfg.userdata_dir.clone(),
            self.cfg.link.clone(),
            self.echo.clone(),
        )
        .with_cancel(self.cancel.clone())
        .with_skips(self.effective_skips());
        let library_id = library_id(self.settings.backend.as_ref());
        // 被退避跳过或停止态的轮次不跑学习数据（§4.5 第 1 步）
        let learn_lib = learn_library(&self.settings, &self.secrets).filter(|_| {
            learn_due && state.retry.halted.is_none() && (force || state.retry.due(now))
        });
        let (userdata, state_dir, link) = (
            self.cfg.userdata_dir.clone(),
            self.cfg.state_dir.clone(),
            self.cfg.link.clone(),
        );
        let content = self.settings.content;
        let cancel = self.cancel.clone();
        let tx = self.tx.clone();
        self.report();
        let spawned = std::thread::Builder::new()
            .name("sync-round".into())
            .spawn(move || {
                let mut info_written = None;
                let mut learn: Option<Result<(), String>> = None;
                let mut removed_with_data = None;
                let mut usage = None;
                let mut account = None;
                let mut raise = None;
                let device = state.device.clone();
                let mut lctx = learn_lib.as_deref().map(|lib| {
                    learn_round::LearnCtx::new(
                        &userdata, &state_dir, &*link, &device, now, content, lib,
                    )
                });
                let result = match factory.build(&settings, &password) {
                    Err(m) => Err(m),
                    Ok(backend) => {
                        // 账号状态决定本轮只拉取与紧回收；取不到按没有，随后的同步会遇到同样的错误并退避
                        account = backend.account().unwrap_or_else(|e| {
                            log!("取账号状态失败: {}", backend_error(&e));
                            None
                        });
                        let mut ctx = ctx;
                        ctx.pull_only = needs_pull_only(account.as_ref());
                        ctx.tight_gc = needs_tight_gc(account.as_ref(), state.quota_hit);
                        if let Some(c) = lctx.as_mut() {
                            c.pull_only = ctx.pull_only;
                        }
                        // 学习数据第 2 步早于文件同步：先按远端格式级别决定能不能读写（文件同步自己会判）
                        if lctx.is_some() {
                            match level::access(&*backend) {
                                Ok(Some(Access::None)) => lctx = None,
                                Ok(Some(Access::ReadOnly)) => {
                                    if let Some(c) = lctx.as_mut() {
                                        c.pull_only = true;
                                    }
                                }
                                _ => {}
                            }
                        }
                        // 第 2 步在文件同步之前；私有状态缺失时先按 §4.7 初始化
                        let mut lstate = None;
                        if let Some(c) = &lctx {
                            match learn_round::ensure_state(c, &*backend, &dek.files_key())
                                .and_then(|mut st| {
                                    learn_round::count_in(c, &mut st).map(|skip| (st, skip))
                                }) {
                                Ok(st) => lstate = Some(st),
                                Err(e) => learn = Some(Err(e)),
                            }
                        }
                        let r = sync_once(&*backend, &mut local, &mut state, &dek, &ctx);
                        // 远端格式级别升级：本轮能正常写、且到了检查时间
                        if let Some(lib) = level_lib
                            && !ctx.pull_only
                            && !cancel.load(Ordering::SeqCst)
                            && matches!(&r, Ok(rep) if !rep.skipped && rep.update_notice.is_none())
                        {
                            raise = Some((
                                lib,
                                level::try_raise(&*backend, &dek, &device)
                                    .map_err(|e| sync_error(&e)),
                            ));
                        }
                        // 第 3、5 步在文件同步成功之后
                        if let (Some(c), Some((st, skip)), Ok(rep)) = (&lctx, lstate.as_mut(), &r)
                            && !rep.skipped
                            && !cancel.load(Ordering::SeqCst)
                        {
                            let mut devs = None;
                            learn = Some(
                                learn_round::exchange_and_materialize(
                                    c,
                                    &*backend,
                                    &dek.files_key(),
                                    st,
                                    skip,
                                )
                                .map(|rep| {
                                    for w in &rep.warnings {
                                        log!("学习数据: {w}");
                                    }
                                    devs = Some(rep.devices);
                                }),
                            );
                            if let Some(devs) = devs {
                                match list_devices(&*backend, &dek.devinfo_key()) {
                                    Ok(r) => {
                                        removed_with_data = Some(
                                            learn_round::removed_devices_in(&devs, &r)
                                                .into_iter()
                                                .filter(|d| *d != device)
                                                .collect(),
                                        )
                                    }
                                    Err(e) => log!("查询已移除设备失败: {}", sync_error(&e)),
                                }
                            }
                        }
                        if let Ok(rep) = &r
                            && !rep.skipped
                            && !ctx.pull_only
                        {
                            retire_old_ids(&*backend, &dek, &mut state);
                        }
                        // 本机 info 被其他设备「移除」后清单可能重新出现，info 却要等跨小时才写回，
                        // 期间别人看到的是「无法解密」：每轮 stat 一次，缺了就补写。
                        let missing = || {
                            matches!(
                                backend.stat(&wind_sync::manifest::device_info_key(&state.device)),
                                Ok(None)
                            )
                        };
                        if let Ok(rep) = &r
                            && !rep.skipped
                            && !ctx.pull_only
                            && (info_stale_now || missing())
                        {
                            let info = want;
                            match put_device_info(
                                &*backend,
                                &dek.devinfo_key(),
                                &state.device,
                                &info,
                            ) {
                                Ok(()) => info_written = Some(info),
                                Err(e) => log!("写设备信息失败: {}", sync_error(&e)),
                            }
                        }
                        // 官方同步：本轮写过远端就重取账号，显示的是写入后的用量（开头那次早于本轮上传）
                        if official
                            && !ctx.pull_only
                            && matches!(&r, Ok(rep) if !rep.skipped)
                            && !cancel.load(Ordering::SeqCst)
                        {
                            match backend.account() {
                                Ok(Some(a)) => account = Some(a),
                                Ok(None) => {}
                                Err(e) => log!("取账号状态失败: {}", backend_error(&e)),
                            }
                        }
                        // 空间占用放在本轮全部写入之后，不影响本轮成败；中途可被取消
                        if let (Some(lib), Ok(rep)) = (usage_lib, &r)
                            && !rep.skipped
                            && !cancel.load(Ordering::SeqCst)
                        {
                            let stop = || cancel.load(Ordering::SeqCst);
                            usage = Some((lib, usage::measure(&*backend, &dek, &stop)));
                        }
                        Ok(r)
                    }
                };
                let round = Round {
                    info_written,
                    conflicts: local.conflict_files(),
                    state,
                    result,
                    now,
                    echo_before,
                    failures_before,
                    library_id,
                    learn,
                    removed_with_data,
                    usage,
                    account,
                    raise,
                };
                let _ = tx.send(Input::RoundDone(Box::new(round)));
            });
        if let Err(e) = spawned {
            self.syncing = false;
            self.usage_busy = false;
            self.round_failed(&format!("无法启动同步线程: {e}"));
        }
    }

    /// 没跑成的一轮（建后端失败等）：只记原因与下次时间，不动退避状态。
    fn round_failed(&mut self, msg: &str) {
        log!("同步失败: {msg}");
        let backoff = Duration::from_secs(backoff_secs(self.state.retry.failures));
        self.periodic_at = Instant::now() + backoff.min(interval(&self.settings));
        self.state.retry.last_error = Some(msg.to_string());
        self.end_round(false, None, Some(msg.to_string()));
        self.save_state();
        self.report();
    }

    /// 一轮结束：编号 +1 并记下统计。
    fn end_round(&mut self, ok: bool, rep: Option<&SyncReport>, error: Option<String>) {
        self.round_no += 1;
        self.last_round = Some(RoundStats {
            ok,
            downloaded: rep.map_or(0, |r| r.downloaded.len() as u32),
            uploaded: rep.map_or(0, |r| r.uploaded.len() as u32),
            conflicts: rep.map_or(0, |r| {
                r.conflicts.iter().filter(|c| c.copy.is_some()).count() as u32
            }),
            error,
            forced: std::mem::take(&mut self.round_forced),
        });
    }

    fn finish_round(&mut self, r: Round) {
        self.syncing = false;
        self.usage_busy = false;
        if let Some((lib, u)) = r.usage {
            self.apply_usage(lib, u, r.now);
        }
        // 一轮干净地跑完、期间用户没再动文件：本机文件此刻都已同步，直接清零，不必把用户目录再读一遍；
        // 其余情形（失败、跳过、期间有改动）差异不确定，重扫
        let all_synced = matches!(&r.result, Ok(Ok(rep)) if !rep.skipped) && !self.fs_since_round;
        self.state = r.state;
        if all_synced {
            // 在途的旧扫描作废
            self.dirty_epoch += 1;
            self.scan_inflight = false;
            self.dirty_touched.clear();
            self.local_dirty.clear();
        } else {
            self.scan_local_dirty();
        }
        if let Some(a) = r.account {
            self.record_account(r.library_id.as_deref(), a, r.now);
        }
        if r.info_written.is_some() {
            self.info_written = r.info_written;
        }
        if std::mem::take(&mut self.clear_halt_after_round) {
            self.clear_halt();
        }
        self.conflicts = r.conflicts;
        if let Some(v) = r.removed_with_data {
            self.removed_with_data = v;
        }
        if let Some((lib, x)) = &r.raise {
            self.apply_raise(lib, x);
        }
        let notice = match &r.result {
            Ok(Ok(rep)) if !rep.skipped => Some(rep.update_notice.clone()),
            Ok(Err(e)) if e.is_update_required() => Some(Some(sync_error(e))),
            // 失败、跳过的轮次判断不了，保留原提示
            _ => None,
        };
        if let Some(n) = notice {
            self.update_notice = learn_library(&self.settings, &self.secrets).zip(n);
        }
        match &r.learn {
            Some(Ok(())) => {
                self.learn_last_ok = r.now;
                self.learn_failures = 0;
                self.learn_retry_at = 0;
            }
            Some(Err(e)) => {
                self.learn_failures = self.learn_failures.saturating_add(1);
                let wait = backoff_secs(self.learn_failures);
                self.learn_retry_at = r.now.saturating_add(wait);
                log!("学习数据同步失败（{wait} 秒后重试）: {e}");
            }
            None => {}
        }
        // 本轮扫描已完成：上一轮写下的回声记录用完，清掉（本轮重新写过的保留）
        lock(&self.echo).retain(|k, v| r.echo_before.get(k) != Some(v));
        let now = Instant::now();
        let outcome = match r.result {
            Err(msg) => {
                self.round_failed(&msg);
                return;
            }
            Ok(o) => o,
        };
        match outcome {
            Ok(rep) if rep.skipped => {
                log!("处于退避等待期，本轮跳过");
                self.periodic_at = now + interval(&self.settings);
            }
            Ok(rep) => {
                self.mark_verified(r.library_id.clone());
                for w in &rep.warnings {
                    log!("警告: {w}");
                }
                self.state.last_ok = Some(r.now);
                self.state.retry.last_error = None;
                self.free_retries = 0;
                log!(
                    "同步完成：上传 {}，下载 {}，合并 {}，冲突 {}",
                    rep.uploaded.len(),
                    rep.downloaded.len(),
                    rep.merged.len(),
                    rep.conflicts.len()
                );
                self.periodic_at = now + interval(&self.settings);
                self.end_round(true, Some(&rep), None);
            }
            Err(e) => {
                if matches!(
                    e,
                    SyncError::Crypto(wind_sync::crypto::CryptoError::BadKey)
                        | SyncError::NotInitialized
                ) {
                    self.invalidate_verified();
                }
                // 稍后重试类不算一轮结束：票号等真正完成的那一轮
                if self.on_sync_error(e, r.failures_before, now) {
                    let msg = self.state.retry.last_error.clone();
                    self.end_round(false, None, msg);
                }
            }
        }
        self.save_state();
        self.publish_info(false);
        self.report();
    }

    /// 把本机信息写进远端名册。`periodic` 为假时只在内容变了（改名等）才写；失败只记日志，下一轮会重试。
    fn publish_info(&mut self, periodic: bool) {
        // 未确认身份时本机号可能是别人的，不写名册
        if self.syncing
            || !self.configured()
            || !self.ready()
            || !self.joined()
            || !self.state.identity_confirmed
            || self.pull_only()
        {
            return;
        }
        let want = local_info(
            &self.settings,
            &self.cfg.device_hint,
            &self.state,
            now_unix(),
        );
        if !info_stale(self.info_written.as_ref(), &want, periodic) {
            return;
        }
        let (Ok(dek), Ok(b)) = (self.dek(), self.fresh_backend(None)) else {
            return;
        };
        match put_device_info(&*b, &dek.devinfo_key(), &self.state.device, &want) {
            Ok(()) => self.info_written = Some(want),
            Err(e) => log!("写设备信息失败: {}", sync_error(&e)),
        }
    }

    /// 返回这一轮是否真正结束（稍后重试类返回假）。
    fn on_sync_error(&mut self, e: SyncError, failures_before: u32, now: Instant) -> bool {
        // 等用户更新程序：不退避，按同步间隔照常检查（更新后自动恢复）
        if e.is_update_required() {
            let msg = sync_error(&e);
            log!("需要更新程序: {msg}");
            self.state.retry.last_error = Some(msg);
            self.periodic_at = now + interval(&self.settings);
            return true;
        }
        // 稍后重试类：本批什么都没写，下一轮重新扫描即可，不算失败、不退避
        if let SyncError::Local(m) = &e
            && m.starts_with(RETRY_TAG)
            && self.free_retries < MAX_FREE_RETRIES
        {
            self.free_retries += 1;
            let msg = m.trim_start_matches(RETRY_TAG).to_string();
            log!("本轮放弃，稍后重试: {msg}");
            self.state.retry.failures = failures_before;
            self.state.retry.next_at = 0;
            self.state.retry.last_error = Some(msg);
            self.periodic_at = now + self.cfg.timing.retry_delay;
            return false;
        }
        let msg = if e.is_mass_deletion() {
            mass_deletion_message(&e.to_string())
        } else {
            sync_error(&e)
        };
        log!("同步失败: {msg}");
        // 状态里存可读文案：重启后设置页直接展示
        if self.state.retry.halted.is_some()
            && (e.is_mass_deletion() || !matches!(e, SyncError::Halted(_)))
        {
            self.state.retry.halted = Some(msg.clone());
        }
        self.state.retry.last_error = Some(msg);
        // 重试按退避；停止态不排期（runnable 为假）。空间满 / 只读直接按最长间隔，不和同步间隔取小
        self.periodic_at = if matches!(e, SyncError::Backend(BackendError::Quota(_))) {
            now + Duration::from_secs(BACKOFF_MAX_SECS)
        } else {
            let backoff = Duration::from_secs(backoff_secs(self.state.retry.failures));
            now + backoff.min(interval(&self.settings))
        };
        true
    }

    fn dek(&self) -> Result<Dek, String> {
        let b64 = self.secrets.dek.as_deref().ok_or("本机还没有同步密钥")?;
        Dek::from_base64(b64).map_err(|e| crypto_error(&e))
    }

    // ── 命令 ───────────────────────────────────────────────

    fn command(&mut self, op: Op, args: &Value) -> Result<Value, String> {
        let mutating = matches!(
            op,
            Op::SetSecret
                | Op::CreateKey
                | Op::CreateKeyLocal
                | Op::ImportKey
                | Op::SetKey
                | Op::ResetRemote
                | Op::ConfirmMassDelete
                | Op::RemoveDevice
                | Op::RenameDevice
                | Op::SetGroupName
                | Op::JoinGroup
                | Op::LeaveGroup
                | Op::ClaimDevice
                | Op::ConfirmIdentity
                | Op::PurgeDevice
                | Op::RefreshUsage
                | Op::ImportLink
                | Op::ClearConfig
                | Op::ResolveConflict
                | Op::PairJoin
        );
        // 统计中再点刷新：不算冲突，回「进行中」
        let busy = self.syncing || (self.usage_busy && op != Op::RefreshUsage);
        if busy && mutating {
            return Err(BUSY_MSG.into());
        }
        if mutating && op != Op::ClearConfig {
            self.cleared = false;
        }
        // 长命令先把阶段报给 core，设置端据此显示进度；命令结束后由主循环的 report 复位
        self.cmd_phase = command_phase(op);
        if self.cmd_phase.is_some() {
            self.report();
        }
        let r = self.dispatch(op, args);
        self.cmd_phase = None;
        r
    }

    fn dispatch(&mut self, op: Op, args: &Value) -> Result<Value, String> {
        match op {
            Op::ConfirmMassDelete => self.cmd_confirm_mass_delete(),
            Op::SetSecret => self.cmd_set_secret(args),
            Op::TestConnection => self.cmd_test_connection(args),
            Op::CreateKey => self.cmd_create_key(args),
            Op::SetKey => self.cmd_set_key(args),
            Op::CreateKeyLocal => self.cmd_create_key_local(),
            Op::ImportKey => self.cmd_import_key(args),
            Op::ExportKey => self.cmd_export_key(),
            Op::SyncNow => self.cmd_sync_now(args),
            Op::ResetRemote => self.cmd_reset_remote(args),
            Op::ListDevices => self.cmd_list_devices(),
            Op::RemoveDevice => self.cmd_remove_device(args),
            Op::RenameDevice => self.cmd_rename_device(args),
            Op::SetGroupName => self.cmd_set_group_name(args),
            Op::JoinGroup => self.cmd_join_group(args),
            Op::LeaveGroup => self.cmd_leave_group(args),
            Op::ClaimDevice => self.cmd_claim_device(args),
            Op::ConfirmIdentity => self.cmd_confirm_identity(),
            Op::PurgeDevice => self.cmd_purge_device(args),
            Op::RefreshUsage => self.cmd_refresh_usage(),
            Op::ExportLink => self.cmd_export_link(args),
            Op::ImportLink => self.cmd_import_link(args),
            Op::InspectLink => self.cmd_inspect_link(args),
            Op::ClearConfig => self.cmd_clear_config(args),
            Op::ResolveConflict => self.cmd_resolve_conflict(args),
            Op::LoginStart => self.cmd_login_start(args),
            Op::LoginCallback => self.cmd_login_callback(args),
            Op::LoginCancel => self.cmd_login_cancel(),
            Op::PairOpen => self.cmd_pair_open(),
            Op::PairClose => self.cmd_pair_close(),
            // 在 handle 里另起线程握手，不走这里
            Op::PairJoin => Err("配对加入须异步处理".into()),
            Op::ClipPeers => self.cmd_clip_peers(),
            // 在 handle 里另起线程处理，不走这里
            Op::ClipFetchImage => Err("取图片须异步处理".into()),
            Op::TransferList if wind_sync_ipc::ANY_FILE => self.cmd_transfer_list(),
            Op::TransferClear if wind_sync_ipc::ANY_FILE => self.cmd_transfer_clear(),
            // 开关打开时在 handle 里另起线程处理；关闭时一律未启用
            Op::TransferAccept
            | Op::TransferReject
            | Op::TransferCancel
            | Op::TransferList
            | Op::TransferSend
            | Op::TransferClear => Err(crate::clip::TRANSFER_DISABLED.into()),
        }
    }
}

#[cfg(test)]
#[path = "runner_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "runner/official_tests.rs"]
mod official_tests;

#[cfg(test)]
#[path = "runner/login_tests.rs"]
mod login_tests;

#[cfg(test)]
#[path = "runner/lan_tests.rs"]
mod lan_tests;
