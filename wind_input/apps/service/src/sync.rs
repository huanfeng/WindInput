//! 数据同步的 core 侧（设计 `docs/design/data-sync.md` §3、§6）。
//!
//! - 同步设置 `<local>/state/sync/settings.toml` 由本进程读写（不进 config.toml，不含任何机密）；
//!   `enabled` 决定是否拉起同步进程 `wind_input_sync`（与本 exe 同目录，带变体后缀）。
//!   exe 不存在 = 未安装，不拉起、不刷日志，状态报 `not_installed`。
//! - 拉起、退避、熔断、宽限停止复用 [`wind_supervise::Supervisor`]；同步进程只经继承的匿名管道
//!   与本进程说话（协议见 `wind-sync-ipc`），不连 ctrl / events 管道。
//! - 同步进程发来的 `Request` 只放行白名单方法，经注入的执行器（即 ctrl RPC 的分发器）执行。
//! - 设置端经 ctrl RPC `sync.*` 读写设置、查状态、发命令；命令同步等待同步进程的回执。
//!
//! 日志只记启停、崩溃与被拒的请求，不记命令参数（可能含同步密钥）。

use std::collections::{BTreeSet, HashMap};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tracing::{error, info, warn};
use wind_config::Config;
use wind_coordinator::clip_history::{ClipEntry, ClipImage};
use wind_supervise::backoff::Decision;
use wind_supervise::{Event, Job, Supervisor};
use wind_sync_ipc::{
    FromSync, Op, RoundStats, Status, SyncSettings, ToSync, read_frame, write_frame,
};

mod notices;
mod transfers;
pub use notices::{SyncNotice, notice_text};
use transfers::TransferBoard;

const TICK: Duration = Duration::from_millis(200);
const STOP_GRACE: Duration = Duration::from_secs(3);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
/// 清空远端、建库、导入同步密钥等慢命令的等待时长是 [`COMMAND_TIMEOUT`] 的几倍。
const LONG_COMMAND_FACTOR: u32 = 6;
/// 设置端等导入配置文本的上限：连接、核对密钥加一次口令派生，慢网络下可能很久。
const IMPORT_WAIT: Duration = Duration::from_secs(180);
/// 后台等导入真正结束的上限（同步进程退出时会立刻结束等待）。
const IMPORT_BACKGROUND_WAIT: Duration = Duration::from_secs(15 * 60);
/// 等同步进程回执超时的文案（导入据此判断「同步进程可能还在写」）。
const FORWARD_TIMEOUT: &str = "等待同步进程回应超时";
/// 已启用但同步进程尚未连上时，命令最多等这么久再报「未运行」。
const LINK_WAIT: Duration = Duration::from_secs(5);
/// 等链路时的轮询间隔。
const LINK_POLL: Duration = Duration::from_millis(20);
/// 检查「期望态是否该变」（exe 装上 / 被删）的间隔。
const RECONCILE_EVERY: Duration = Duration::from_secs(5);
const LOG_MAX: u64 = 1024 * 1024;
/// 主动同步的票等这么久还没结果就放弃。
const TICKET_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// 登录期间保活同步进程的上限。
const LOGIN_HOLD_MAX: Duration = Duration::from_secs(10 * 60);

/// 一次主动同步在等什么。
enum Active {
    /// 同步进程还没连上，连上后发 `SyncNow`。
    Pending { since: Instant },
    /// 已拿到票号，等 `round >= ticket`。
    Ticket { ticket: u64, since: Instant },
}

/// 提示判定的状态。
#[derive(Default)]
struct Track {
    ticket: Option<Active>,
    /// 已提示过后台失败且之后还没成功过一轮。
    was_error: bool,
    /// 已判定过的最大轮次：后台失败只看轮次推进，phase 抖动（稍后重试等）不算。
    last_seen_round: u64,
    /// 上次判定时同步进程是否处于熔断（反复退出、已停止重启）。
    was_tripped: bool,
    /// 已提示过后台冲突且之后还没出现过无冲突的成功轮。
    conflict_notified: bool,
    /// 本次连接已收到第一份状态（用来判断「一连上就在出错」）。
    baseline_seen: bool,
    /// 上次判定时本机是否已加入同步库：失败轮会作废核对结论，结果状态里的 joined 已是假，
    /// 要看这一轮开始前的。
    joined_before: bool,
}

/// 同步进程能经 core 执行的方法。其余一律拒绝：同步进程持有凭据，被攻破时不能借 core 做别的事。
pub const REQUEST_WHITELIST: &[&str] = &[
    "data.beginEdit",
    "data.endEdit",
    // 只读：写入前确认用户自己没开着编辑会话
    "data.editSessions",
    "dict.reload",
    "config.reload",
    "compat.reload",
    "schema.reloadFiles",
    "theme.reloadFiles",
    "softkeyboard.reload",
    // 替换运行中的扩展文件前后：暂停 / 恢复这些扩展
    "extensions.suspend",
    "extensions.resume",
    // 认领另一台设备的身份：本机统计换成它的
    "stats.replaceMonths",
];

/// 同步进程文件名随变体带后缀（`wind_input_sync_dev.exe`），理由同扩展宿主：
/// 两个变体同名的话，部署脚本按进程名停旧进程会把另一个变体的也停掉。
fn sync_exe_name() -> String {
    format!(
        "wind_input_sync{}{}",
        wind_config::variant::pipe_suffix(),
        std::env::consts::EXE_SUFFIX
    )
}

fn sync_exe_path() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .map(|p| p.with_file_name(sync_exe_name()))
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// 读设置文件。缺失用默认值；损坏记日志后用默认值（不覆盖原文件，留给用户处理）。
fn load_settings(path: &Path) -> SyncSettings {
    wind_sync_ipc::load_settings_file(path).unwrap_or_else(|e| {
        warn!("{e}，按默认值处理");
        SyncSettings::default()
    })
}

fn save_settings(path: &Path, s: &SyncSettings) -> Result<(), String> {
    wind_sync_ipc::save_settings_file(path, s)
}

/// 同步进程没在跑（停用、刚重启）时设置页仍要显示的「身份」字段，落盘在 `last_status.json`。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct IdentitySnapshot {
    has_secret: bool,
    joined: bool,
    has_key: bool,
    key_state: String,
    circle: String,
    device: String,
    device_name: String,
    group: String,
    group_name: String,
}

impl IdentitySnapshot {
    fn of(s: &Status) -> Self {
        IdentitySnapshot {
            has_secret: s.has_secret,
            joined: s.joined,
            has_key: s.has_key,
            key_state: s.key_state.clone(),
            circle: s.circle.clone(),
            device: s.device.clone(),
            device_name: s.device_name.clone(),
            group: s.group.clone(),
            group_name: s.group_name.clone(),
        }
    }

    /// 只带身份字段的状态：其余等同步进程上报。
    fn status(&self) -> Status {
        Status {
            has_secret: self.has_secret,
            joined: self.joined,
            has_key: self.has_key,
            key_state: self.key_state.clone(),
            circle: self.circle.clone(),
            device: self.device.clone(),
            device_name: self.device_name.clone(),
            group: self.group.clone(),
            group_name: self.group_name.clone(),
            ..Default::default()
        }
    }

    fn file(state_dir: &Path) -> PathBuf {
        state_dir.join("last_status.json")
    }

    fn load(state_dir: &Path) -> Self {
        std::fs::read(Self::file(state_dir))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn save(&self, state_dir: &Path) {
        let bytes = serde_json::to_vec(self).unwrap_or_default();
        if let Err(e) = wind_sync_ipc::write_file_atomic(&Self::file(state_dir), &bytes) {
            warn!("保存同步状态快照失败: {e}");
        }
    }
}

struct Paths {
    settings_file: PathBuf,
    state_dir: PathBuf,
    userdata_dir: PathBuf,
    suffix: String,
}

impl Paths {
    fn production() -> Option<Paths> {
        let state_dir = Config::state_dir()?.join("sync");
        Some(Paths {
            // 导入配置文本时同步进程也写它（同步进程按自己的状态目录推出同一路径）
            settings_file: state_dir.join(wind_sync_ipc::SETTINGS_FILE),
            state_dir,
            userdata_dir: Config::user_config_dir()?,
            suffix: wind_config::variant::pipe_suffix().to_string(),
        })
    }
}

type Emit = Box<dyn Fn(Value) + Send + Sync>;
type Exec = Box<dyn Fn(&str, &Value) -> Result<Value, String> + Send + Sync>;
type Notify = Box<dyn Fn(SyncNotice) + Send + Sync>;
type EnabledHook = Box<dyn Fn(bool) + Send + Sync>;
/// 同步进程报的本机未同步改动数变了。
type ChangesHook = Box<dyn Fn(u32) + Send + Sync>;

/// 拉起设置端的互传确认小窗：参数为传输 id（已确认可放进命令行）。
type TransferOpenHook = Box<dyn Fn(&str) + Send + Sync>;

/// 回值只对 `Received` 有意义：core 历史里是新的（不是同 id 的重复）。
type ClipHook = Box<dyn Fn(ClipEvent) -> bool + Send + Sync>;

/// 交给 core 剪贴板历史的事件。
#[derive(Debug, Clone, PartialEq)]
pub enum ClipEvent {
    Received(ClipEntry),
    /// 剪贴板同步被关掉：清空内存历史。
    Cleared,
    /// 剪贴板同步开关（接上时一次，之后每次变化一次）：core 据此选空历史时的提示措辞。
    Switch(bool),
}

/// 这么久之内连到的几条只提示一次。
pub(crate) const CLIP_TOAST_MERGE: Duration = Duration::from_secs(3);
/// 取图等回执的上限：长于同步进程取图的总时限（按大小放宽，封顶 [`wind_sync_ipc::CLIP_FETCH_MAX`]），
/// 由内层时限负责「超时后不写剪贴板」，这里只防同步进程失联。
const CLIP_FETCH_TIMEOUT: Duration =
    Duration::from_secs(wind_sync_ipc::CLIP_FETCH_MAX.as_secs() + 15);

fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}
type Clock = Box<dyn Fn() -> Instant + Send + Sync>;

struct Hooks {
    /// 广播 `sync.statusChanged`。
    emit: Emit,
    /// 执行同步进程请求的方法（ctrl RPC 分发器）。
    exec: Exec,
}

struct Link {
    tx: Sender<ToSync>,
    /// 区分前后两次拉起：旧进程的读线程迟到的消息不得写进新进程的状态。
    epoch: u64,
}

struct Inner {
    sup: Supervisor,
    settings: SyncSettings,
    link: Option<Link>,
    status: Status,
    /// 已落盘的身份快照，变了才写。
    saved_identity: IdentitySnapshot,
    epoch: u64,
    last_reconcile: Option<Instant>,
    track: Track,
    /// 进行中的配置文本命令数：未启用时也要临时拉起同步进程（配置文本只在那里编解码）。
    holds: u32,
    /// 登录期间的保活（占 `holds` 里的一份）及其开始时间：登录结果在同步进程内存里，设置切过去之前不能退出。
    login_hold: Option<Instant>,
    /// 互传的当前与最近项目（只在开关开启时维护）。
    transfers: TransferBoard,
}

pub struct SyncHost {
    me: Weak<SyncHost>,
    /// 有 `sync-now` 工作线程正在发 `SyncNow`：此时再点不另起线程。
    now_in_flight: AtomicBool,
    paths: Option<Paths>,
    installed: Box<dyn Fn() -> bool + Send + Sync>,
    inner: Mutex<Inner>,
    pending: Mutex<HashMap<u64, Sender<Result<Value, String>>>>,
    next_id: AtomicU64,
    hooks: OnceLock<Hooks>,
    notify: OnceLock<Notify>,
    enabled_hook: OnceLock<EnabledHook>,
    changes_hook: OnceLock<ChangesHook>,
    /// 收到的剪贴板交给 core 内存历史（候选 `cojt` 的来源）。
    clip_hook: OnceLock<ClipHook>,
    transfer_open_hook: OnceLock<TransferOpenHook>,
    /// 上次「收到剪贴板」提示的时刻（合并连到的几条）。
    clip_toast_at: Mutex<Option<Instant>>,
    /// 测试注入的时钟；生产用 `Instant::now`。
    clock: OnceLock<Clock>,
    command_timeout: Duration,
    /// 测试注入的等链路时长；生产用 `LINK_WAIT`。
    link_wait: OnceLock<Duration>,
    /// 测试注入的等导入时长；生产用 `IMPORT_WAIT`、`IMPORT_BACKGROUND_WAIT`。
    import_wait: OnceLock<Duration>,
    import_background_wait: OnceLock<Duration>,
    /// 进行中的导入数（后台线程等到同步进程真正结束才减）：期间拒绝改配置。
    importing: AtomicU64,
    /// 正在清除同步配置（后台线程等到同步进程回执或退出才放）：期间拒绝其他命令与改设置。
    clearing: AtomicBool,
    /// 「查导入 / 清除标志 + 写设置」与「占导入 / 清除标志」互斥，查完到写盘之间不会插进清除。
    gate: Mutex<()>,
    /// 后台等导入也超时了：同步进程退出时再重读一次设置文件。
    import_unsettled: AtomicBool,
    /// 服务正在停止：导入线程不再改设置、不再拉起同步进程。
    stopping: AtomicBool,
    /// 经同步进程成功 `data.beginEdit`、尚未 `data.endEdit` 的 (进程代次, 路径)。
    /// 同步进程退出（含被强杀）时据此代为结束，否则 core 会一直暂停该文件的写回。
    held_edits: Mutex<BTreeSet<(u64, String)>>,
    /// 经同步进程成功 `extensions.suspend`、尚未 `extensions.resume` 的 (进程代次, 扩展 id)；
    /// 同步进程退出时代为恢复，否则扩展会一直停着。
    held_suspends: Mutex<BTreeSet<(u64, String)>>,
}

impl SyncHost {
    /// 生产构造：读设置、起监护线程。设置目录取不到时整体惰性（不启用，设置端写入会报错）。
    pub fn start() -> Arc<SyncHost> {
        let paths = Paths::production();
        let job = Job::kill_on_close()
            .map_err(|e| warn!("同步进程的 Job 对象创建失败: {e}"))
            .ok()
            .map(Arc::new);
        let sup = Supervisor::new(sync_command)
            .with_log(Config::log_dir().map(|d| d.join("sync.log")), LOG_MAX)
            .with_job(job);
        let host = SyncHost::new(
            paths,
            sup,
            Box::new(|| sync_exe_path().is_some_and(|p| p.is_file())),
            COMMAND_TIMEOUT,
        );
        {
            let host = host.clone();
            let _ = std::thread::Builder::new()
                .name("sync-supervise".into())
                .spawn(move || {
                    loop {
                        host.tick(Instant::now());
                        std::thread::sleep(TICK);
                    }
                });
        }
        host
    }

    fn new(
        paths: Option<Paths>,
        sup: Supervisor,
        installed: Box<dyn Fn() -> bool + Send + Sync>,
        command_timeout: Duration,
    ) -> Arc<SyncHost> {
        let settings = paths
            .as_ref()
            .map(|p| load_settings(&p.settings_file))
            .unwrap_or_default();
        let snapshot = paths
            .as_ref()
            .map(|p| IdentitySnapshot::load(&p.state_dir))
            .unwrap_or_default();
        let host = Arc::new_cyclic(|me| SyncHost {
            me: me.clone(),
            now_in_flight: AtomicBool::new(false),
            paths,
            installed,
            inner: Mutex::new(Inner {
                sup,
                settings,
                link: None,
                status: snapshot.status(),
                saved_identity: snapshot,
                epoch: 0,
                last_reconcile: None,
                track: Track::default(),
                holds: 0,
                login_hold: None,
                transfers: TransferBoard::default(),
            }),
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            hooks: OnceLock::new(),
            notify: OnceLock::new(),
            enabled_hook: OnceLock::new(),
            changes_hook: OnceLock::new(),
            clip_hook: OnceLock::new(),
            transfer_open_hook: OnceLock::new(),
            clip_toast_at: Mutex::new(None),
            clock: OnceLock::new(),
            command_timeout,
            link_wait: OnceLock::new(),
            import_wait: OnceLock::new(),
            import_background_wait: OnceLock::new(),
            importing: AtomicU64::new(0),
            clearing: AtomicBool::new(false),
            gate: Mutex::new(()),
            import_unsettled: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            held_edits: Mutex::new(BTreeSet::new()),
            held_suspends: Mutex::new(BTreeSet::new()),
        });
        host.reconcile(&mut lock(&host.inner), Instant::now(), false);
        host
    }

    /// 接上事件广播与请求执行器（RPC 服务建好之后才有，故晚于构造）。
    pub fn set_hooks(&self, emit: Emit, exec: Exec) {
        let _ = self.hooks.set(Hooks { emit, exec });
    }

    /// 接上同步结果提示（弹 toast 的接线处）。
    pub fn set_notify(&self, f: Notify) {
        let _ = self.notify.set(f);
    }

    /// 接上启用状态回调：设置时立即以当前值调一次，之后每次变化再调。
    pub fn set_enabled_hook(&self, f: EnabledHook) {
        let enabled = lock(&self.inner).settings.enabled;
        if self.enabled_hook.set(f).is_ok()
            && let Some(h) = self.enabled_hook.get()
        {
            h(enabled);
        }
    }

    /// 接上未同步改动数回调：每次状态里的数量变了就调。
    pub fn set_changes_hook(&self, f: ChangesHook) {
        let _ = self.changes_hook.set(f);
    }

    /// 接上剪贴板收件：同步进程报来的内容交给 core 的内存历史，关掉剪贴板同步时让它清空。
    pub fn set_clip_hook(&self, f: ClipHook) {
        if self.clip_hook.set(f).is_ok()
            && let Some(h) = self.clip_hook.get()
        {
            h(ClipEvent::Switch(
                lock(&self.inner).settings.clip.text_active(),
            ));
        }
    }

    /// 接上互传确认小窗的拉起（由服务进程自己拉起设置端，参数 `--transfer <id>`）。
    pub fn set_transfer_open_hook(&self, f: TransferOpenHook) {
        let _ = self.transfer_open_hook.set(f);
    }

    /// 提示「收到了、去哪儿取」，不带正文；[`CLIP_TOAST_MERGE`] 内连到的只提示第一条。
    /// 提示方式按设置：完整 / 只说来源 / 不提示。
    /// `written`：同步进程报告已写进系统剪贴板（开了自动写入且写成功）。
    fn toast_clip_received(&self, from: String, image: bool, written: bool) {
        let clip = lock(&self.inner).settings.clip.clone();
        if clip.notify == wind_sync_ipc::ClipNotify::Off {
            return;
        }
        let now = self.now();
        {
            let mut at = lock(&self.clip_toast_at);
            if at.is_some_and(|t| now.saturating_duration_since(t) < CLIP_TOAST_MERGE) {
                return;
            }
            *at = Some(now);
        }
        self.notify_now(SyncNotice::ClipReceived {
            from,
            image,
            brief: clip.notify == wind_sync_ipc::ClipNotify::Brief,
            written: written && !image,
        });
    }

    /// 剪贴板同步开关变了：告知 core；从开到关时让它清掉已收到的内容。
    fn clip_switched(&self, was: bool, now: bool) {
        let Some(h) = self.clip_hook.get() else {
            return;
        };
        if was != now {
            h(ClipEvent::Switch(now));
        }
        if was && !now {
            h(ClipEvent::Cleared);
        }
    }

    #[cfg(test)]
    fn set_clock(&self, f: Clock) {
        let _ = self.clock.set(f);
    }

    fn now(&self) -> Instant {
        self.clock.get().map_or_else(Instant::now, |c| c())
    }

    /// 服务即将重启或退出：通知同步进程收尾，等不到就强杀。
    pub fn stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        let waiter = {
            let mut inner = lock(&self.inner);
            if let Some(link) = inner.link.take() {
                let _ = link.tx.send(ToSync::Shutdown);
            }
            inner.sup.stop_background(STOP_GRACE)
        };
        self.fail_pending("同步进程已停止");
        if let Some(w) = waiter {
            let _ = w.join();
        }
        self.release_held(None);
    }

    /// 记录 / 移除经同步链路暂停的扩展。
    fn track_suspend(&self, epoch: u64, method: &str, params: &Value, ok: bool) {
        if !ok {
            return;
        }
        let Some(ids) = params.get("ids").and_then(Value::as_array) else {
            return;
        };
        let mut held = lock(&self.held_suspends);
        for id in ids.iter().filter_map(Value::as_str) {
            match method {
                "extensions.suspend" => {
                    held.insert((epoch, id.to_string()));
                }
                "extensions.resume" => {
                    held.remove(&(epoch, id.to_string()));
                }
                _ => {}
            }
        }
    }

    /// 记录 / 移除经同步链路开的编辑会话。`ok` 为请求是否成功执行。
    fn track_edit(&self, epoch: u64, method: &str, params: &Value, ok: bool) {
        if !ok {
            return;
        }
        let Some(path) = params.get("path").and_then(Value::as_str) else {
            return;
        };
        let mut held = lock(&self.held_edits);
        match method {
            "data.beginEdit" => {
                held.insert((epoch, path.to_string()));
            }
            "data.endEdit" => {
                held.remove(&(epoch, path.to_string()));
            }
            _ => {}
        }
    }

    /// 代为结束残留的编辑会话：`epoch` 为 None 时全部。不持有 inner 锁调用。
    fn release_held(&self, epoch: Option<u64>) {
        let paths: Vec<String> = {
            let mut held = lock(&self.held_edits);
            let take: Vec<(u64, String)> = held
                .iter()
                .filter(|(e, _)| epoch.is_none_or(|x| x == *e))
                .cloned()
                .collect();
            for k in &take {
                held.remove(k);
            }
            take.into_iter().map(|(_, p)| p).collect()
        };
        for p in paths {
            warn!("同步进程退出时仍有编辑会话未结束，代为结束: {p}");
            if let Err(e) = self.run_request("data.endEdit", &json!({ "path": p })) {
                warn!("代为结束编辑会话 {p} 失败: {e}");
            }
        }
        let ids: Vec<String> = {
            let mut held = lock(&self.held_suspends);
            let take: Vec<(u64, String)> = held
                .iter()
                .filter(|(e, _)| epoch.is_none_or(|x| x == *e))
                .cloned()
                .collect();
            for k in &take {
                held.remove(k);
            }
            let set: BTreeSet<String> = take.into_iter().map(|(_, id)| id).collect();
            set.into_iter().collect()
        };
        if !ids.is_empty() {
            warn!("同步进程退出时仍有扩展被暂停，代为恢复: {}", ids.join("、"));
            if let Err(e) = self.run_request("extensions.resume", &json!({ "ids": ids })) {
                warn!("代为恢复扩展失败: {e}");
            }
        }
    }

    // ── 期望态 ─────────────────────────────────────────────

    /// 期望态 = 已启用（或有配置文本命令在等）且同步进程已安装。`manual` 表示用户刚改了设置：
    /// 视为手动干预，解除熔断。
    fn reconcile(&self, inner: &mut Inner, now: Instant, manual: bool) {
        // 服务停止后不再按期望态拉起（导入线程收尾时也会走到这里）
        if self.stopping.load(Ordering::SeqCst) {
            return;
        }
        inner.last_reconcile = Some(now);
        if (inner.settings.enabled || inner.settings.clip.enabled || inner.holds > 0)
            && (self.installed)()
        {
            inner.sup.set_wanted(true, now);
            if manual && inner.link.is_none() {
                inner.sup.retry(now);
            }
        } else if inner.sup.wanted() || inner.link.is_some() {
            if let Some(link) = inner.link.take() {
                let _ = link.tx.send(ToSync::Shutdown);
            }
            // 宽限后仍未退出就强杀；后台做，不卡调用方。
            inner.sup.stop_background(STOP_GRACE);
            // 等着的命令（如刚发出的登录）失败时带上登录错误，免得真正的原因被「同步已停用」盖住
            let why = inner
                .status
                .login
                .as_ref()
                .filter(|l| l.state == "error" && !l.error.is_empty())
                .map_or_else(|| "同步已停用".to_string(), |l| l.error.clone());
            self.fail_pending(&why);
        }
    }

    // ── 监护节拍 ───────────────────────────────────────────

    fn tick(self: &Arc<Self>, now: Instant) {
        self.expire_login_hold(now);
        let changed = {
            let mut inner = lock(&self.inner);
            if inner
                .last_reconcile
                .is_none_or(|t| now.saturating_duration_since(t) >= RECONCILE_EVERY)
            {
                self.reconcile(&mut inner, now, false);
            }
            match inner.sup.tick(now) {
                Some(Event::Started {
                    stdin,
                    stdout,
                    warnings,
                }) => {
                    for w in warnings {
                        warn!("同步进程: {w}");
                    }
                    info!("同步进程已启动");
                    self.attach(&mut inner, stdin, stdout);
                    true
                }
                Some(Event::Exited { status, next }) => {
                    warn!("同步进程退出: {status}");
                    self.on_exit(&mut inner, next)
                }
                Some(Event::StartFailed { error, next }) => {
                    error!("同步进程启动失败: {error}");
                    self.on_exit(&mut inner, next)
                }
                Some(Event::PollFailed(e)) => {
                    warn!("查询同步进程状态失败: {e}");
                    false
                }
                None => false,
            }
        };
        if changed {
            self.emit_status();
        } else if lock(&self.inner).track.ticket.is_some() {
            // 没有等着的主动同步、状态也没变时无事可判，省掉每拍查 installed。
            self.pump();
        }
    }

    /// 身份字段变了就返回要落盘的快照（由调用方在锁外写）。
    fn identity_changed(&self, inner: &mut Inner) -> Option<IdentitySnapshot> {
        let now = IdentitySnapshot::of(&inner.status);
        if now == inner.saved_identity {
            return None;
        }
        inner.saved_identity = now.clone();
        Some(now)
    }

    fn on_exit(&self, inner: &mut Inner, next: Decision) -> bool {
        if inner.link.take().is_some() {
            self.release_login_hold_locked(inner);
        }
        inner.status.phase.clear();
        self.fail_pending("同步进程已退出");
        if matches!(next, Decision::Tripped) {
            error!("同步进程频繁退出，已停止重启；修改同步设置后会重新尝试");
        }
        true
    }

    /// 同步进程已拉起：先排好 Hello，再起写、读线程。
    fn attach(
        self: &Arc<Self>,
        inner: &mut Inner,
        stdin: impl Write + Send + 'static,
        stdout: impl Read + Send + 'static,
    ) {
        inner.epoch += 1;
        let epoch = inner.epoch;
        let (tx, rx) = mpsc::channel::<ToSync>();
        if let Some(p) = &self.paths {
            let _ = tx.send(ToSync::Hello {
                suffix: p.suffix.clone(),
                userdata_dir: p.userdata_dir.to_string_lossy().into_owned(),
                state_dir: p.state_dir.to_string_lossy().into_owned(),
                settings: inner.settings.clone(),
                portable: wind_config::variant::is_portable(),
            });
        }
        inner.link = Some(Link { tx, epoch });
        // 保留身份快照，等同步进程报来第一份真实状态再覆盖
        inner.status = IdentitySnapshot::of(&inner.status).status();
        inner.track.last_seen_round = 0;
        inner.track.baseline_seen = false;
        let mut stdin = stdin;
        let _ = std::thread::Builder::new()
            .name("sync-write".into())
            .spawn(move || {
                // 发送端都丢了（停用 / 退出）即收尾；stdin 随之关闭，同步进程读到 EOF 退出。
                while let Ok(m) = rx.recv() {
                    if write_frame(&mut stdin, &m).is_err() {
                        break;
                    }
                }
            });
        if matches!(inner.track.ticket, Some(Active::Pending { .. })) {
            self.spawn_sync_now();
        }
        let me = self.clone();
        let mut stdout = stdout;
        let _ = std::thread::Builder::new()
            .name("sync-read".into())
            .spawn(move || {
                while let Ok(Some(msg)) = read_frame::<_, FromSync>(&mut stdout) {
                    me.on_message(epoch, msg);
                }
                me.on_link_closed(epoch);
            });
    }

    // ── 同步进程 → core ────────────────────────────────────

    fn on_message(self: &Arc<Self>, epoch: u64, msg: FromSync) {
        match msg {
            FromSync::Status(s) => {
                let mut to_save = None;
                let changed = {
                    let mut inner = lock(&self.inner);
                    if inner.link.as_ref().map(|l| l.epoch) != Some(epoch) || inner.status == s {
                        false
                    } else {
                        let error =
                            |st: &Status| st.login.as_ref().is_some_and(|l| l.state == "error");
                        let ok = |st: &Status| st.login.as_ref().is_some_and(|l| l.state == "ok");
                        let new_err = error(&s) && !error(&inner.status);
                        let new_ok = ok(&s) && !ok(&inner.status);
                        // 先记下新状态：放保活会收回同步进程，等着的命令要带上这里的登录错误，而不是笼统的「同步已停用」
                        inner.status = s;
                        // 登录刚出错：同步进程里没有要留的登录结果了
                        if new_err {
                            self.release_login_hold_locked(&mut inner);
                        }
                        // 登录刚成功：令牌留在同步进程里等设置切过去，保活从此刻重新计时
                        if new_ok && inner.login_hold.is_some() {
                            inner.login_hold = Some(self.now());
                        }
                        to_save = self.identity_changed(&mut inner);
                        true
                    }
                };
                // 文件 I/O 不在锁内
                if let (Some(snap), Some(p)) = (to_save, &self.paths) {
                    snap.save(&p.state_dir);
                }
                if changed {
                    // 先广播再通知回调：状态写入与广播之间不能再插别的事
                    self.emit_status();
                    if let Some(h) = self.changes_hook.get() {
                        h(lock(&self.inner).status.local_changes);
                    }
                }
            }
            FromSync::Request { id, method, params } => {
                let result = self.run_request(&method, &params);
                self.track_edit(epoch, &method, &params, result.is_ok());
                self.track_suspend(epoch, &method, &params, result.is_ok());
                let inner = lock(&self.inner);
                if let Some(l) = inner.link.as_ref().filter(|l| l.epoch == epoch) {
                    let _ = l.tx.send(ToSync::reply(id, result));
                }
            }
            FromSync::CommandReply { id, result, error } => {
                let r = match error {
                    Some(e) => Err(e),
                    None => Ok(result.unwrap_or(Value::Null)),
                };
                if let Some(tx) = lock(&self.pending).remove(&id) {
                    let _ = tx.send(r);
                }
            }
            // 只进 core 内存历史；写系统剪贴板（clip.auto_write）由同步进程自己做，这里不再写一遍。
            // 日志只记 id 与长度，绝不记正文。
            FromSync::ClipReceived {
                from_name,
                from_dev,
                id,
                text,
                written,
            } => {
                if !self.clip_accepts(epoch, &id, text.len()) {
                    return;
                }
                info!("收到剪贴板 {id}（来自 {from_dev}，{} 字节）", text.len());
                self.clip_to_core(id, text, from_name, from_dev, None, written);
            }
            // 只有元数据：原图留在来源设备，用户在 `cojt` 里选中后才经 `clip_fetch_image` 去取。
            // 缩略图桌面候选用不上，不进 core。
            FromSync::ClipImageOffer {
                from_dev,
                from_name,
                id,
                size,
                ..
            } => {
                if !self.clip_accepts(epoch, &id, size as usize) {
                    return;
                }
                info!("收到图片预告 {id}（来自 {from_dev}，{size} 字节）");
                let image = ClipImage {
                    from_dev: from_dev.clone(),
                    size,
                };
                self.clip_to_core(id, String::new(), from_name, from_dev, Some(image), false);
            }
            FromSync::ClipNotice { kind } => self.notify_now(SyncNotice::Clip(kind)),
            // 互传只弹提示：不进 core 剪贴板历史（不出 cojt 候选）。文件已落盘，迟到的也照报
            FromSync::TransferDone {
                id,
                name,
                path,
                to_clipboard,
                ..
            } => {
                let notify = lock(&self.inner).settings.clip.notify;
                if notify != wind_sync_ipc::ClipNotify::Off {
                    self.notify_now(SyncNotice::TransferDone {
                        name,
                        path,
                        to_clipboard,
                    });
                } else {
                    info!("互传 {id} 已收妥（提示已关）");
                }
            }
            FromSync::TransferFailed { reason, .. } => {
                self.notify_now(SyncNotice::TransferFailed(reason))
            }
            // 开关关时同步进程不报这几种；万一报了也不理
            FromSync::TransferPending { .. }
            | FromSync::TransferProgress { .. }
            | FromSync::TransferState { .. } => {
                if wind_sync_ipc::ANY_FILE {
                    self.on_transfer(epoch, msg);
                }
            }
        }
    }

    /// 互传事件：更新传输列表并广播；待确认的第一次见到时弹提示、拉起确认小窗。
    fn on_transfer(&self, epoch: u64, msg: FromSync) {
        let now = self.now();
        let (emit, action, limited) = {
            let mut inner = lock(&self.inner);
            // 旧同步进程迟到的事件：它的传输已随进程退出记为失败，不能再改回去、也不再提示
            if inner.link.as_ref().map(|l| l.epoch) != Some(epoch) {
                info!("丢弃旧同步进程迟到的互传事件");
                return;
            }
            let emit = inner.transfers.apply(epoch, &msg, now);
            let (mut action, mut limited) = (transfers::PendingAction::default(), false);
            if let FromSync::TransferPending {
                id,
                from_name,
                from_key,
                ..
            } = &msg
            {
                let first = inner.transfers.first_prompt(id);
                action = transfers::pending_action(wind_sync_ipc::ANY_FILE, first, id);
                // 按对端稳定标识计数（显示名可改、可重名）；旧事件没带才退回显示名
                let peer = if from_key.is_empty() {
                    from_name
                } else {
                    from_key
                };
                if action.launch && !inner.transfers.launches.allow(peer, now) {
                    action.launch = false;
                    limited = true;
                }
            }
            (emit, action, limited)
        };
        if emit {
            self.emit_view();
        }
        let FromSync::TransferPending {
            id,
            from_name,
            name,
            size,
            risky,
            ..
        } = msg
        else {
            return;
        };
        // 要用户决定的事不看提示设置，总是提示
        if action.toast {
            self.notify_now(SyncNotice::TransferPending {
                from: from_name,
                name,
                size,
                risky,
            });
        }
        if action.launch {
            match self.transfer_open_hook.get() {
                Some(h) => h(&id),
                None => info!("互传 {id} 待确认，但确认小窗的拉起尚未接上"),
            }
        } else if limited {
            info!("互传 {id} 待确认：拉起过于频繁，只提示不拉起");
        } else if action.toast {
            warn!("互传 id 含不安全字符，不拉起确认小窗（{} 字节）", id.len());
        }
    }

    /// 剪贴板内容只收当前同步进程发来的、且剪贴板同步开着时的。日志只记 id 与长度。
    fn clip_accepts(&self, epoch: u64, id: &str, len: usize) -> bool {
        let (current, enabled) = {
            let inner = lock(&self.inner);
            (
                inner.link.as_ref().map(|l| l.epoch) == Some(epoch),
                inner.settings.clip.text_active(),
            )
        };
        if !current {
            info!("丢弃旧同步进程迟到的剪贴板 {id}（{len} 字节）");
        } else if !enabled {
            info!("剪贴板同步未开，丢弃 {id}（{len} 字节）");
        }
        current && enabled
    }

    fn clip_to_core(
        &self,
        id: String,
        text: String,
        from_name: String,
        from_dev: String,
        image: Option<ClipImage>,
        written: bool,
    ) {
        let from_name = Some(from_name).filter(|n| !n.trim().is_empty());
        let shown_name = from_name.clone().unwrap_or(from_dev);
        let is_image = image.is_some();
        let fresh = self.clip_hook.get().is_none_or(|h| {
            h(ClipEvent::Received(ClipEntry {
                id,
                text,
                from_name,
                ts: unix_ms(),
                image,
            }))
        });
        // 同 id 已在 core 历史里（补发、同步进程重启后重复送到）：不再提示
        if fresh {
            self.toast_clip_received(shown_name, is_image, written);
        }
    }

    /// 用户在候选里选中了同步来的图片：后台线程请同步进程取原图写进剪贴板，结果以 toast 告知。
    /// 在按键线程上调用，立即返回。
    pub fn fetch_clip_image(&self, id: &str) {
        let Some(me) = self.me.upgrade() else { return };
        let id = id.to_string();
        let spawned = std::thread::Builder::new()
            .name("sync-clip-fetch".into())
            .spawn(move || {
                let r = me.forward(
                    Op::ClipFetchImage,
                    json!({ "id": id }),
                    Some(CLIP_FETCH_TIMEOUT),
                );
                me.notify_now(match r {
                    Ok(_) => SyncNotice::ClipImageReady,
                    Err(e) => {
                        info!("取图片 {id} 失败: {e}");
                        SyncNotice::ClipImageFailed(e)
                    }
                });
            });
        if let Err(e) = spawned {
            warn!("取图片的线程没能启动: {e}");
        }
    }

    fn run_request(&self, method: &str, params: &Value) -> Result<Value, String> {
        if !REQUEST_WHITELIST.contains(&method) {
            warn!("拒绝同步进程的请求（不在白名单）: {method}");
            return Err(format!("方法不在白名单: {method}"));
        }
        match self.hooks.get() {
            Some(h) => (h.exec)(method, params),
            None => Err("core 尚未就绪".into()),
        }
    }

    fn on_link_closed(&self, epoch: u64) {
        let was_current = {
            let mut inner = lock(&self.inner);
            if inner.link.as_ref().map(|l| l.epoch) == Some(epoch) {
                inner.link = None;
                inner.status.phase.clear();
                self.release_login_hold_locked(&mut inner);
                true
            } else {
                false
            }
        };
        self.release_held(Some(epoch));
        let transfers_changed = wind_sync_ipc::ANY_FILE && self.close_transfers(epoch);
        // 导入在后台也等超时了：同步进程退出前可能才写好设置。不看代次——收回临时拉起时链路已先摘掉
        if self.import_unsettled.swap(false, Ordering::SeqCst)
            && let Err(e) = self.adopt_settings_file()
        {
            warn!("同步进程退出后重读同步设置失败: {e}");
        }
        if was_current {
            self.fail_pending("同步进程已退出");
            self.emit_status();
            // 同步进程没了，它报过的「未同步改动数」不再可信：菜单上别留着旧数字
            if let Some(h) = self.changes_hook.get() {
                h(0);
            }
        } else if transfers_changed {
            self.emit_view();
        }
    }

    fn fail_pending(&self, why: &str) {
        for (_, tx) in lock(&self.pending).drain() {
            let _ = tx.send(Err(why.to_string()));
        }
    }

    // ── 状态 ───────────────────────────────────────────────

    fn phase_of(&self, inner: &Inner) -> (String, Option<String>) {
        if !(self.installed)() {
            ("not_installed".to_string(), None)
        } else if !inner.settings.enabled {
            ("disabled".to_string(), None)
        } else if inner.link.is_some() {
            let p = if inner.status.phase.is_empty() {
                "starting".to_string()
            } else {
                inner.status.phase.clone()
            };
            (p, inner.status.last_error.clone())
        } else if inner.sup.is_tripped() {
            (
                "error".to_string(),
                Some("同步进程频繁退出，已停止重启".to_string()),
            )
        } else {
            ("starting".to_string(), inner.status.last_error.clone())
        }
    }

    fn view(&self, inner: &Inner) -> Value {
        let (phase, last_error) = self.phase_of(inner);
        let host = wind_sync_ipc::StatusHost {
            installed: (self.installed)(),
            enabled: inner.settings.enabled,
            running: inner.link.is_some(),
            phase: &phase,
            last_error: last_error.as_deref(),
        };
        // 未知存储类型：快照里可能还记着更新版本时的 joined=true，不能让设置端当成已配置
        let mut v = if inner.settings.backend_unknown() {
            let st = Status {
                joined: false,
                ..inner.status.clone()
            };
            wind_sync_ipc::status_view(&st, &host)
        } else {
            wind_sync_ipc::status_view(&inner.status, &host)
        };
        // 互传列表随状态给设置端：打开时取全量，之后随 sync.statusChanged 更新
        if wind_sync_ipc::ANY_FILE
            && let Some(o) = v.as_object_mut()
        {
            o.insert("transfers".into(), json!(inner.transfers.items(self.now())));
        }
        v
    }

    fn emit_status(&self) {
        self.emit_view();
        self.pump();
    }

    /// 只广播状态视图，不做同步结果提示的判定。
    /// 同步进程退出：它报来的未结束项按记录文件收尾（已记结局的不覆盖），其余记失败。回是否有改动。
    fn close_transfers(&self, epoch: u64) -> bool {
        if !lock(&self.inner).transfers.has_open(epoch) {
            return false;
        }
        // 读文件放锁外
        let recorded = self
            .paths
            .as_ref()
            .map(|p| {
                transfers::recorded_states(&p.state_dir.join(wind_sync_ipc::TRANSFER_LOG_FILE))
            })
            .unwrap_or_default();
        lock(&self.inner)
            .transfers
            .close_epoch(epoch, self.now(), &recorded)
    }

    fn emit_view(&self) {
        let v = self.view(&lock(&self.inner));
        if let Some(h) = self.hooks.get() {
            (h.emit)(v);
        }
    }

    // ── 同步结果提示 ───────────────────────────────────────

    /// 按当前状态判定该弹哪些提示；回调放锁外。
    fn pump(&self) {
        let notices = self.evaluate(&mut lock(&self.inner));
        if let Some(f) = self.notify.get() {
            for n in notices {
                f(n);
            }
        }
    }

    // ── ctrl RPC ───────────────────────────────────────────

    /// `sync.*` 的入口。绝不返回任何机密。
    pub fn rpc(&self, method: &str, params: &Value) -> anyhow::Result<Value> {
        match method {
            "sync.getSettings" => {
                let inner = lock(&self.inner);
                Ok(json!({
                    "settings": inner.settings,
                    "installed": (self.installed)(),
                    "has_secret": inner.status.has_secret,
                    "configured": self.is_configured(&inner),
                }))
            }
            "sync.setSettings" => {
                let _gate = lock(&self.gate);
                if self.importing.load(Ordering::SeqCst) > 0 {
                    anyhow::bail!(wind_sync_ipc::LINK_IMPORT_BUSY);
                }
                if self.clearing.load(Ordering::SeqCst) {
                    anyhow::bail!(wind_sync_ipc::CLEAR_BUSY);
                }
                let raw = params.get("settings").unwrap_or(params);
                let s: SyncSettings = serde_json::from_value(raw.clone())
                    .map_err(|e| anyhow::anyhow!("同步设置格式不对: {e}"))?;
                self.set_settings(s).map_err(anyhow::Error::msg)?;
                Ok(json!({ "ok": true }))
            }
            "sync.status" => Ok(self.view(&lock(&self.inner))),
            "sync.now" => Ok(self.sync_now_active()),
            "sync.command" => {
                let op = params
                    .get("op")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("缺少参数 op"))?;
                let op = Op::parse(op).ok_or_else(|| anyhow::anyhow!("未知的同步命令: {op}"))?;
                let args = params.get("args").cloned().unwrap_or(Value::Null);
                self.command(op, args).map_err(anyhow::Error::msg)
            }
            _ => anyhow::bail!("unknown method: {method}"),
        }
    }

    fn set_settings(&self, mut s: SyncSettings) -> Result<(), String> {
        s.normalize();
        s.check_replaces(&lock(&self.inner).settings)?;
        s.validate()?;
        let paths = self.paths.as_ref().ok_or("取不到同步状态目录")?;
        save_settings(&paths.settings_file, &s)?;
        let now_enabled = s.enabled;
        let now_clip = s.clip.text_active();
        let (was_enabled, was_clip) = {
            let mut inner = lock(&self.inner);
            let was = inner.settings.enabled;
            let was_clip = inner.settings.clip.text_active();
            inner.settings = s.clone();
            if let Some(l) = &inner.link {
                let _ = l.tx.send(ToSync::Settings(s));
            }
            // 设置已下发（登录结果在同步进程里随之写进机密或留待下次）：登录保活到此为止；
            // 还在等授权时不放，否则同步进程被收回、登录随之中断
            let waiting = inner
                .status
                .login
                .as_ref()
                .is_some_and(|l| l.state == "waiting");
            if !waiting && inner.login_hold.take().is_some() {
                inner.holds = inner.holds.saturating_sub(1);
            }
            self.reconcile(&mut inner, Instant::now(), true);
            (was, was_clip)
        };
        if was_enabled != now_enabled
            && let Some(h) = self.enabled_hook.get()
        {
            h(now_enabled);
        }
        self.clip_switched(was_clip, now_clip);
        self.emit_status();
        Ok(())
    }

    /// 进程应在运行（已启用、已安装、未熔断）但链路未建立时短轮询等它连上；返回是否已连上。
    /// 刚启用就发命令（向导里紧接 setSettings 的 set_secret）靠这里不报「未运行」。
    fn wait_for_link(&self) -> bool {
        let deadline = Instant::now() + self.link_wait.get().copied().unwrap_or(LINK_WAIT);
        loop {
            {
                let inner = lock(&self.inner);
                if inner.link.is_some() {
                    return true;
                }
                let wanted =
                    inner.settings.enabled || inner.settings.clip.enabled || inner.holds > 0;
                if !wanted || !(self.installed)() || inner.sup.is_tripped() {
                    return false;
                }
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(LINK_POLL);
        }
    }

    /// 配置文本命令：未启用时临时拉起同步进程，结束后按设置收回。
    fn command(&self, op: Op, args: Value) -> Result<Value, String> {
        if self.importing.load(Ordering::SeqCst) > 0 && !wind_sync_ipc::allowed_while_importing(op)
        {
            return Err(wind_sync_ipc::LINK_IMPORT_BUSY.into());
        }
        if self.clearing.load(Ordering::SeqCst) {
            return Err(wind_sync_ipc::CLEAR_BUSY.into());
        }
        match op {
            Op::ImportLink => self.import_link(args),
            Op::ClearConfig => self.clear_config(args),
            Op::ExportLink | Op::InspectLink => {
                self.set_hold(true);
                let r = self.forward(op, args, Some(self.command_timeout));
                self.set_hold(false);
                r
            }
            Op::LoginStart => {
                self.hold_for_login();
                let r = self.forward(op, args, Some(self.command_timeout));
                if r.is_err() {
                    self.release_login_hold();
                }
                r
            }
            Op::LoginCancel => {
                let r = self.forward(op, args, Some(self.command_timeout));
                self.release_login_hold();
                r
            }
            // 互传文件：开关关时不转给同步进程
            op if wind_sync_ipc::is_transfer_op(op) && !wind_sync_ipc::ANY_FILE => {
                Err(wind_sync_ipc::TRANSFER_DISABLED.into())
            }
            // 清除成功后，内存列表里已结束的也去掉并广播
            Op::TransferClear => {
                let r = self.forward(op, args, Some(self.command_timeout));
                if r.is_ok() && lock(&self.inner).transfers.clear_ended() {
                    self.emit_view();
                }
                r
            }
            // 局域网剪贴板与配对：同步进程须已因「同步剪贴板」开关在运行，不临时拉起
            Op::PairOpen | Op::PairClose | Op::PairJoin | Op::ClipPeers => {
                self.forward(op, args, Some(self.command_timeout))
            }
            // 连着存储逐个对象操作的命令（清空远端、建库、核对密钥）：慢存储上远超一般命令
            Op::ResetRemote | Op::CreateKey | Op::ImportKey => {
                self.forward(op, args, Some(self.command_timeout * LONG_COMMAND_FACTOR))
            }
            _ => self.forward(op, args, Some(self.command_timeout)),
        }
    }

    /// 导入在后台线程里等到同步进程真正结束，再以磁盘上的设置文件为准（成败都重读：超时后同步进程
    /// 仍可能写好设置），之后才收回临时拉起。设置端最多等 [`IMPORT_WAIT`]，超时回「结果未知」。
    fn import_link(&self, args: Value) -> Result<Value, String> {
        let me = self.me.upgrade().ok_or("core 正在退出")?;
        {
            // 进行中的判定与计数一并做，两个并发导入不会都放行；与清除、改设置在同一把锁里
            let _gate = lock(&self.gate);
            if self
                .importing
                .compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
            {
                return Err(wind_sync_ipc::LINK_IMPORT_BUSY.into());
            }
            if self.clearing.load(Ordering::SeqCst) {
                self.importing.fetch_sub(1, Ordering::SeqCst);
                return Err(wind_sync_ipc::CLEAR_BUSY.into());
            }
        }
        self.set_hold(true);
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("sync-import".into())
            .spawn(move || {
                let bg = me
                    .import_background_wait
                    .get()
                    .copied()
                    .unwrap_or(IMPORT_BACKGROUND_WAIT);
                let r = me.forward(Op::ImportLink, args, Some(bg));
                if matches!(&r, Err(e) if e == FORWARD_TIMEOUT) {
                    me.import_unsettled.store(true, Ordering::SeqCst);
                }
                let r = match (r, me.adopt_settings_file()) {
                    (r, Ok(())) => r,
                    (Ok(_), Err(e)) => {
                        Err(format!("{}：{e}", wind_sync_ipc::LINK_IMPORT_ADOPT_FAILED))
                    }
                    (Err(e), Err(a)) => {
                        warn!("导入失败后重读同步设置也失败: {a}");
                        Err(e)
                    }
                };
                me.release_login_hold();
                me.set_hold(false);
                me.importing.fetch_sub(1, Ordering::SeqCst);
                let _ = tx.send(r);
            });
        if let Err(e) = spawned {
            self.set_hold(false);
            self.importing.fetch_sub(1, Ordering::SeqCst);
            return Err(format!("无法启动导入线程: {e}"));
        }
        let wait = self.import_wait.get().copied().unwrap_or(IMPORT_WAIT);
        rx.recv_timeout(wait)
            .unwrap_or_else(|_| Err(wind_sync_ipc::LINK_IMPORT_UNKNOWN.into()))
    }

    /// 清除同步配置：清除只能在同步进程里做（macOS 的机密在 Keychain，进程内的状态也要一并重置），
    /// 未启用时临时拉起；同步进行中由同步进程回「正在同步」。后台线程等到同步进程回执或退出，再按结果采用
    /// （[`Self::settle_clear`]），之后才放掉临时拉起与清除标志；设置端最多等 `command_timeout`，超时回
    /// [`wind_sync_ipc::CLEAR_UNKNOWN`]。
    fn clear_config(&self, args: Value) -> Result<Value, String> {
        if args.get("confirm").and_then(Value::as_bool) != Some(true) {
            return Err(
                "清除同步配置会删掉本机的存储密码与同步密钥，须明确确认（confirm=true）".into(),
            );
        }
        let me = self.me.upgrade().ok_or("core 正在退出")?;
        {
            let _gate = lock(&self.gate);
            if self
                .clearing
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
            {
                return Err(wind_sync_ipc::CLEAR_BUSY.into());
            }
            if self.importing.load(Ordering::SeqCst) > 0 {
                self.clearing.store(false, Ordering::SeqCst);
                return Err(wind_sync_ipc::LINK_IMPORT_BUSY.into());
            }
        }
        self.set_hold(true);
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("sync-clear".into())
            .spawn(move || {
                // 不设上限：同步进程回执或退出（链路断开时等待者立即失败）才结束，之前一直占着清除标志
                let r = me.forward(Op::ClearConfig, args, None);
                me.settle_clear(r.is_ok());
                me.set_hold(false);
                me.clearing.store(false, Ordering::SeqCst);
                let _ = tx.send(r);
            });
        if let Err(e) = spawned {
            self.set_hold(false);
            self.clearing.store(false, Ordering::SeqCst);
            return Err(format!("无法启动清除线程: {e}"));
        }
        rx.recv_timeout(self.command_timeout)
            .unwrap_or_else(|_| Err(wind_sync_ipc::CLEAR_UNKNOWN.into()))
    }

    /// 本机留有同步配置（不论开没开）。
    fn is_configured(&self, inner: &Inner) -> bool {
        inner.settings != SyncSettings::default()
            || inner.status.has_secret
            || self
                .paths
                .as_ref()
                .is_some_and(|p| p.settings_file.exists())
    }

    /// 重置为默认设置之前断开同步：本机配过同步（哪怕已关闭）就清除同步配置，返回是否清了。
    /// 已关闭的也要清：留着配置，日后再打开时重置造成的删除仍会传给其他设备。
    pub fn detach_for_reset(&self) -> Result<bool, String> {
        if !self.is_configured(&lock(&self.inner)) {
            return Ok(false);
        }
        self.command(Op::ClearConfig, json!({ "confirm": true }))?;
        Ok(true)
    }

    /// 供备份带上的同步配置：`{encrypted, settings, link?}`。`link` 是配置文本（存储、密码、密钥），
    /// 设了口令就加密；`settings` 是其余设置，存储那几项去掉，免得口令之外还留一份地址与账号。
    pub fn export_for_backup(&self, passphrase: Option<&str>) -> Result<Value, String> {
        let mut settings = {
            let inner = lock(&self.inner);
            if !self.is_configured(&inner) {
                return Err("本机没有配置数据同步".into());
            }
            inner.settings.clone()
        };
        let mut out = json!({ "encrypted": false });
        if settings.backend.take().is_some() {
            let mut args = json!({});
            if let Some(p) = passphrase {
                args["passphrase"] = p.into();
            }
            let mut r = self.command(Op::ExportLink, args)?;
            out["link"] = r["link"].take();
            out["encrypted"] = r["encrypted"].take();
        }
        settings.skip_cert_verify = false;
        out["settings"] = json!(settings);
        Ok(out)
    }

    /// 还原 [`Self::export_for_backup`] 的结果：先导入配置文本（要联网核对），再补回其余设置。
    /// 前者失败即错、本机不变；后者失败只回一句说明。
    pub fn import_from_backup(
        &self,
        config: &Value,
        passphrase: Option<&str>,
    ) -> Result<Option<String>, String> {
        let saved: SyncSettings = serde_json::from_value(config["settings"].clone())
            .map_err(|e| format!("备份里的同步配置读不懂: {e}"))?;
        let link = config["link"].as_str();
        if let Some(link) = link {
            let mut args = json!({ "link": link });
            if let Some(p) = passphrase {
                args["passphrase"] = p.into();
            }
            self.command(Op::ImportLink, args)?;
        }
        let now = lock(&self.inner).settings.clone();
        let merged = SyncSettings {
            // 备份里没有存储时，本机的存储与开关不动
            enabled: if link.is_some() {
                saved.enabled
            } else {
                now.enabled
            },
            backend: now.backend,
            skip_cert_verify: now.skip_cert_verify,
            ..saved
        };
        match self.rpc("sync.setSettings", &json!({ "settings": merged })) {
            Ok(_) => Ok(None),
            Err(e) if link.is_some() => Ok(Some(format!("{e:#}"))),
            Err(e) => Err(format!("{e:#}")),
        }
    }

    /// 清除结束（成败或同步进程退出）后采用结果：成功或设置文件已被删掉按已清除处理，否则以磁盘上的设置为准。
    fn settle_clear(&self, ok: bool) {
        let gone = self
            .paths
            .as_ref()
            .is_some_and(|p| !p.settings_file.exists());
        if ok || gone {
            self.adopt_cleared();
        } else if let Err(e) = self.adopt_settings_file() {
            warn!("清除同步配置未完成，重读同步设置失败: {e}");
        }
    }

    /// 同步进程已删掉设置文件与状态目录：内存里换成默认设置（不写文件），身份快照一并清掉。
    fn adopt_cleared(&self) {
        if self.stopping.load(Ordering::SeqCst) {
            return;
        }
        let (was_enabled, was_clip) = {
            let mut inner = lock(&self.inner);
            let was = inner.settings.enabled;
            let was_clip = inner.settings.clip.text_active();
            inner.settings = SyncSettings::default();
            inner.status = Status::default();
            inner.saved_identity = IdentitySnapshot::default();
            inner.track = Track::default();
            (was, was_clip)
        };
        self.clip_switched(was_clip, false);
        // 收到清除前的状态帧时可能刚写过快照
        if let Some(p) = &self.paths {
            match std::fs::remove_file(IdentitySnapshot::file(&p.state_dir)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    warn!("删除同步状态快照失败: {e}");
                }
                _ => {}
            }
        }
        if was_enabled && let Some(h) = self.enabled_hook.get() {
            h(false);
        }
        info!("已清除本机同步配置");
        self.emit_status();
    }

    /// 设置文件与内存副本不同就采用文件（存盘、下发、按启用拉起或停止）。
    fn adopt_settings_file(&self) -> Result<(), String> {
        if self.stopping.load(Ordering::SeqCst) {
            return Ok(());
        }
        let paths = self.paths.as_ref().ok_or("取不到同步状态目录")?;
        let s = wind_sync_ipc::load_settings_file(&paths.settings_file)?;
        if s == lock(&self.inner).settings {
            return Ok(());
        }
        self.set_settings(s)
    }

    fn set_hold(&self, on: bool) {
        let mut inner = lock(&self.inner);
        if on {
            inner.holds += 1;
        } else {
            inner.holds = inner.holds.saturating_sub(1);
        }
        self.reconcile(&mut inner, Instant::now(), on);
    }

    /// 登录开始：占一份保活（再次登录沿用同一份），记下开始时间。
    fn hold_for_login(&self) {
        let now = self.now();
        let mut inner = lock(&self.inner);
        if inner.login_hold.is_none() {
            inner.holds += 1;
        }
        inner.login_hold = Some(now);
        self.reconcile(&mut inner, Instant::now(), true);
    }

    /// 放掉登录保活（没有则不动），并按设置收回。
    fn release_login_hold_locked(&self, inner: &mut Inner) {
        if inner.login_hold.take().is_some() {
            inner.holds = inner.holds.saturating_sub(1);
            self.reconcile(inner, Instant::now(), false);
        }
    }

    fn release_login_hold(&self) {
        self.release_login_hold_locked(&mut lock(&self.inner));
    }

    /// 登录保活超过 [`LOGIN_HOLD_MAX`] 就放掉（监护节拍里查）。
    fn expire_login_hold(&self, now: Instant) {
        let mut inner = lock(&self.inner);
        if inner
            .login_hold
            .is_some_and(|t| now.saturating_duration_since(t) >= LOGIN_HOLD_MAX)
        {
            self.release_login_hold_locked(&mut inner);
        }
    }

    /// 转发命令并同步等回执；`timeout` 为 None 时等到回执或链路断开。不记 `args`（可能含同步密钥）。
    fn forward(&self, op: Op, args: Value, timeout: Option<Duration>) -> Result<Value, String> {
        if !self.wait_for_link() {
            return Err("同步进程未运行".into());
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        // 先登记再发送：回执可能比发送调用返回得还早。
        lock(&self.pending).insert(id, tx);
        let sent = {
            let inner = lock(&self.inner);
            match &inner.link {
                Some(l) => l.tx.send(ToSync::Command { id, op, args }).is_ok(),
                None => false,
            }
        };
        if !sent {
            lock(&self.pending).remove(&id);
            return Err("同步进程未运行".into());
        }
        let got = match timeout {
            Some(t) => rx.recv_timeout(t).ok(),
            None => rx.recv().ok(),
        };
        match got {
            Some(r) => r,
            None => {
                lock(&self.pending).remove(&id);
                Err(FORWARD_TIMEOUT.into())
            }
        }
    }
}

/// 拉起同步进程的命令（stdio、日志、Job 由监护器配）。
fn sync_command() -> Result<Command, String> {
    let exe = sync_exe_path().ok_or("取本进程路径失败")?;
    if !exe.is_file() {
        return Err(format!("找不到 {}", exe.display()));
    }
    let mut cmd = Command::new(exe);
    wind_supervise::die_with_parent_on(&mut cmd);
    Ok(cmd)
}

#[cfg(test)]
#[path = "sync_tests.rs"]
mod tests;
