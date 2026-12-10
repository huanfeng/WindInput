//! 数据同步门面：在输入法进程内跑 `wind_sync_host` 的 [`Runner`]（设计 docs/design/sync-messaging.md §3a.2）。
//!
//! 与桌面 `sync.*` RPC 语义一致，全部用 JSON 字符串进出，绑定层原样透传：
//!
//! - 设置文件、同步状态、机密都在 `<状态目录>/sync/`（机密为 0600 文件，由宿主排除出系统备份）。
//! - 不监听文件、不按间隔自行调度（`on_demand`）：何时同步由宿主定，见 [`MobileSync::sync_if_due`]。
//! - 设备类别固定为 `mobile`：主题只与别的手机互通，词库与方案与桌面共用；设置按设备组同步。
//! - 加入已有同步库后与桌面一样等宿主确认身份（`claim_device` / `join_group` / `confirm_identity`），确认前不同步。
//! - 同步写入文件后的重载走 [`InProcLink`]，直接调核心（与桌面 RPC 共用 `external_files`）。
//! - 局域网剪贴板（docs/design/sync-clipboard.md §5.3）：引擎与桌面同一份（`wind_sync_host::clip`），
//!   只在键盘显示期间运行（[`MobileSync::clip_start`] / [`MobileSync::clip_stop`]，何时调由宿主定：Android 收起后
//!   延迟停、熄屏与不在 Wi-Fi 时停，见设计 §5.4）；配对不受此限。
//!   本机复制由宿主经 [`MobileSync::on_local_copy`] 送来；收到的内容进核心内存历史并交给宿主的 [`ClipSink`]。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use wind_coordinator::clip_history::{ClipEntry, ClipImage};
use wind_coordinator::external_files;
use wind_sync::DeviceClass;
pub use wind_sync_host::DeviceHint;
use wind_sync_host::clip::{ClipWriter, FileSource, LanEnv, SendError, SendWhat};
use wind_sync_host::secrets;
use wind_sync_host::{BackendFactory, Config, CoreLink, Input, NetFactory, Runner, Timing};
use wind_sync_ipc::{
    ClipNotice, ClipNotify, Direction, FromSync, Op, Status, SyncSettings, ToSync, TransferKind,
    TransferState,
};

use crate::MobileCore;

/// 命令等回执的上限：加入同步库含网络往返。
const COMMAND_TIMEOUT: Duration = Duration::from_secs(60);
/// 导入配置文本等回执的上限：连接、核对密钥加一次口令派生，慢网络下可能很久。
const IMPORT_TIMEOUT: Duration = Duration::from_secs(180);
/// 导入超时：Runner 可能仍在导入，稍后会把结果写进设置与状态。
pub use wind_sync_ipc::LINK_IMPORT_UNKNOWN as IMPORT_UNKNOWN;
/// 配置文本、清除配置与未知存储类型的错误原文（整串比对用）及授权回跳地址，绑定层只能经本 crate 拿核心，在此再导出。
pub use wind_sync_ipc::{
    APP_REDIRECT, BACKEND_UNKNOWN, CLEAR_BUSY, CLEAR_UNKNOWN, LINK_ERR_BAD_PASSPHRASE,
    LINK_ERR_BROKEN, LINK_ERR_NEED_PASSPHRASE, LINK_ERR_OTHER_ACCOUNT, LINK_ERR_TOO_NEW,
    LINK_IMPORT_ADOPT_FAILED, LINK_IMPORT_BUSY, LINK_NEED_LOGIN, RELOGIN,
};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// 收到剪贴板的提示：这段时间内连到的只提示第一条（与桌面一致）。
const CLIP_TOAST_MERGE: Duration = Duration::from_secs(3);

/// 宿主一侧的剪贴板收件与写入。在同步线程上调用（**非主线程**），宿主自行切线程。
pub trait ClipSink: Send + Sync {
    /// 收到一条同步来的剪贴板（已按 `id` 去重）。`notify` 为该不该提示：
    /// [`CLIP_TOAST_MERGE`] 内连到的只有第一条为真。提示不得带正文。
    fn received(&self, id: &str, from_name: &str, text: &str, notify: bool);
    /// `clip.auto_write` 时把收到的内容写进系统剪贴板。调用前引擎已登记其指纹，
    /// 写入随即触发的本机复制不会被发回去。
    fn write_clipboard(&self, text: &str) -> Result<(), String>;
    /// 收到一张图片的预告（只有缩略图，≤ 16 KiB PNG，只放内存）。原图在用户点选后经
    /// [`MobileSync::fetch_image`] 取回、交给 [`Self::write_image`]。`notify` 同 [`Self::received`]。
    fn received_image(&self, id: &str, from_name: &str, size: u32, thumb_png: &[u8], notify: bool);
    /// 用户点选的图片取回来了（PNG）：插入当前输入框或写进系统剪贴板。调用前引擎已登记其指纹。
    fn write_image(&self, png: &[u8]) -> Result<(), String>;
    /// 给用户的一句提示（图片只在局域网同步、超过上限等），不含内容。
    fn notice(&self, text: &str);
    /// 互传收妥。文件类已落在宿主给的接收目录（应用私有）里的 `path`，由宿主转存并提示；
    /// `to_clipboard` 为短文本，已经 [`Self::write_clipboard`] 写进剪贴板，`path` 为空。`kind` 见 [`TRANSFER_KIND_FILE`] 等。
    #[allow(clippy::too_many_arguments)]
    fn transfer_done(
        &self,
        id: &str,
        from_name: &str,
        name: &str,
        size: u64,
        kind: u8,
        path: &str,
        to_clipboard: bool,
    );
    /// 互传没收成；`reason` 可直接展示，不含内容。
    fn transfer_failed(&self, from_name: &str, reason: &str);
    /// 有文件待用户确认（开关 `any-file`）：超出自动接收上限，或 `risky`（可执行类，界面须加警示）。
    /// `expires_at_ms`（unix 毫秒）之后作废。由 [`MobileSync::transfer_accept`] / [`MobileSync::transfer_reject`] 处理。
    #[allow(clippy::too_many_arguments)]
    fn transfer_pending(
        &self,
        id: &str,
        from_name: &str,
        name: &str,
        size: u64,
        expires_at_ms: u64,
        risky: bool,
    );
    /// 任意文件的传输进度；`outgoing` 为本机发出。
    fn transfer_progress(&self, id: &str, done: u64, total: u64, outgoing: bool);
    /// 任意文件的状态变化（`state` 见 [`TRANSFER_STATE_PENDING`] 等）；`reason` 为失败 / 拒绝 / 取消的原因，没有为空串。
    /// 每次都带名字、大小与对端设备名：自动接收的文件没有待确认事件，凭这一条就能列出。
    #[allow(clippy::too_many_arguments)]
    fn transfer_state(
        &self,
        id: &str,
        state: u8,
        reason: &str,
        name: &str,
        size: u64,
        peer: &str,
        outgoing: bool,
    );
}

/// [`ClipSink::transfer_state`] 的 `state`。
pub const TRANSFER_STATE_PENDING: u8 = 0;
pub const TRANSFER_STATE_ACTIVE: u8 = 1;
pub const TRANSFER_STATE_DONE: u8 = 2;
pub const TRANSFER_STATE_REJECTED: u8 = 3;
pub const TRANSFER_STATE_CANCELLED: u8 = 4;
pub const TRANSFER_STATE_FAILED: u8 = 5;

fn state_code(s: TransferState) -> u8 {
    match s {
        TransferState::Pending => TRANSFER_STATE_PENDING,
        TransferState::Active => TRANSFER_STATE_ACTIVE,
        TransferState::Done => TRANSFER_STATE_DONE,
        TransferState::Rejected => TRANSFER_STATE_REJECTED,
        TransferState::Cancelled => TRANSFER_STATE_CANCELLED,
        TransferState::Failed => TRANSFER_STATE_FAILED,
    }
}

/// [`ClipSink::transfer_done`] 的 `kind`。
pub const TRANSFER_KIND_FILE: u8 = 0;
pub const TRANSFER_KIND_IMAGE: u8 = 1;
pub const TRANSFER_KIND_TEXT: u8 = 2;

fn kind_code(k: TransferKind) -> u8 {
    match k {
        TransferKind::File => TRANSFER_KIND_FILE,
        TransferKind::Image => TRANSFER_KIND_IMAGE,
        TransferKind::Text => TRANSFER_KIND_TEXT,
    }
}

/// 手机上接收目录只由宿主给（应用私有），设置里的 `clip.recv_dir` 不认。
fn mobile_settings(mut s: SyncSettings) -> SyncSettings {
    s.clip.recv_dir.clear();
    s
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Runner 与门面之间共享的状态：最新状态帧、等回执的命令、同步设置的副本。
#[derive(Default)]
struct Shared {
    status: Mutex<Status>,
    pending: Mutex<HashMap<u64, Sender<Result<Value, String>>>>,
    settings_file: PathBuf,
    settings: Mutex<SyncSettings>,
    /// 进行中的导入 / 清除配置命令：回执到达时（哪怕门面已等超时）重读设置文件；期间拒绝改设置。
    exclusive: Mutex<HashMap<u64, Op>>,
    /// 宿主的剪贴板收件；未接上时收到的内容只进核心历史。
    clip_sink: Mutex<Option<Arc<dyn ClipSink>>>,
    /// 上次提示「收到剪贴板」的时刻。
    clip_toast_at: Mutex<Option<Instant>>,
}

/// 引擎的写入端：转给宿主的 [`ClipSink`]。
struct SinkWriter(Arc<Shared>);

impl ClipWriter for SinkWriter {
    fn write_text(&self, text: &str) -> Result<(), String> {
        let sink = lock(&self.0.clip_sink).clone();
        match sink {
            Some(s) => s.write_clipboard(text),
            None => Ok(()),
        }
    }
    fn write_image(&self, png: &[u8]) -> Result<(), String> {
        let sink = lock(&self.0.clip_sink).clone();
        match sink {
            Some(s) => s.write_image(png),
            None => Err("输入法没有接上剪贴板".into()),
        }
    }
}

/// 导入或清除进行中时拒绝 `op` 的原因；`None` 为放行。导入期间只放行只读命令，清除期间一律拒绝。
fn busy_reason(exclusive: &HashMap<u64, Op>, op: Option<Op>) -> Option<&'static str> {
    if exclusive.values().any(|o| *o == Op::ClearConfig) {
        Some(wind_sync_ipc::CLEAR_BUSY)
    } else if !exclusive.is_empty() && !op.is_some_and(wind_sync_ipc::allowed_while_importing) {
        Some(wind_sync_ipc::LINK_IMPORT_BUSY)
    } else {
        None
    }
}

impl Shared {
    /// 导入 / 清除命令结束：设置文件可能已由 Runner 改写或删除，不论成败都以磁盘为准。
    fn after_import(&self, r: Result<Value, String>) -> Result<Value, String> {
        match wind_sync_ipc::load_settings_file(&self.settings_file) {
            Ok(s) => {
                *lock(&self.settings) = mobile_settings(s);
                r
            }
            Err(e) => {
                tracing::warn!("导入后重读同步设置失败: {e}");
                r.and(Err(format!(
                    "{}：{e}",
                    wind_sync_ipc::LINK_IMPORT_ADOPT_FAILED
                )))
            }
        }
    }
}

/// 进程内的 [`CoreLink`]：Runner 的状态 / 回执直接落到 [`Shared`]，重载请求直接调核心。
struct InProcLink {
    core: Arc<MobileCore>,
    shared: Arc<Shared>,
}

fn ids_param(params: &Value) -> Result<Option<Vec<String>>, String> {
    match params.get("ids") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(a)) => a
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| "ids 须为字符串数组".to_string())
            })
            .collect::<Result<_, _>>()
            .map(Some),
        Some(_) => Err("ids 须为字符串数组".into()),
    }
}

fn path_param(params: &Value) -> Result<&str, String> {
    params
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| "缺少参数 path".to_string())
}

impl CoreLink for InProcLink {
    fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        let c = self.core.coord.as_ref();
        let e = |e: &dyn std::fmt::Display| e.to_string();
        match method {
            "data.beginEdit" => {
                let s = external_files::begin_edit(c, path_param(&params)?).map_err(|x| e(&x))?;
                Ok(json!({
                    "path": s.path.to_string_lossy(),
                    "file": s.file,
                    "kind": s.kind.as_str(),
                }))
            }
            "data.endEdit" => {
                let r = external_files::end_edit(c, path_param(&params)?).map_err(|x| e(&x))?;
                // 数据问题（解析错误）是设置页词库窗的展示，同步不看它
                Ok(json!({ "changed": r.changed, "issues": [] }))
            }
            "data.editSessions" => Ok(Value::Array(
                external_files::edit_sessions(c)
                    .into_iter()
                    .map(|(file, d)| json!({ "file": file, "since_secs": d.as_secs() }))
                    .collect(),
            )),
            "dict.reload" => {
                let paths: Option<Vec<String>> =
                    params.get("paths").and_then(Value::as_array).map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(String::from))
                            .collect()
                    });
                let reloaded =
                    external_files::reload_dict_files(c, paths.as_deref()).map_err(|x| e(&x))?;
                Ok(json!({ "reloaded": reloaded }))
            }
            "config.reload" => {
                let failed = c.reload_user_config();
                Ok(json!({ "ok": !failed, "needsRestart": false }))
            }
            // 手机没有按应用的兼容规则表，可同步的 compat.toml 也不会被读取：成功的空操作。
            "compat.reload" => Ok(json!({ "ok": true })),
            // 手机没有软键盘文件重载路径，也没有扩展可暂停：同上，成功的空操作。
            "softkeyboard.reload" | "extensions.suspend" | "extensions.resume" => {
                Ok(json!({ "ok": true }))
            }
            "stats.replaceMonths" => {
                use wind_coordinator::web_host::WebDataHost;
                let months: std::collections::BTreeMap<String, String> =
                    serde_json::from_value(params.get("months").cloned().unwrap_or_default())
                        .map_err(|x| format!("months 须为「月份 → 月表原文」的对象：{x}"))?;
                let store = c.user_store().ok_or("用户数据未就绪")?;
                let n =
                    wind_store::stats_report::replace_months(store, c.stat_collector(), &months)
                        .map_err(|x| e(&x))?;
                Ok(json!({ "written": n }))
            }
            "schema.reloadFiles" => {
                let ids = external_files::reload_schema_files(c, ids_param(&params)?);
                Ok(json!({ "ok": true, "reloaded": ids }))
            }
            "theme.reloadFiles" => {
                let (ids, applied) =
                    external_files::reload_theme_files(c, ids_param(&params)?, &|_| {})
                        .map_err(|x| e(&x))?;
                Ok(json!({ "ok": true, "reloaded": ids, "applied": applied }))
            }
            other => Err(format!("不允许的请求: {other}")),
        }
    }

    fn send(&self, msg: FromSync) {
        match msg {
            FromSync::Status(s) => *lock(&self.shared.status) = s,
            FromSync::CommandReply { id, result, error } => {
                let mut r = match error {
                    Some(e) => Err(e),
                    None => Ok(result.unwrap_or_default()),
                };
                if lock(&self.shared.exclusive).remove(&id).is_some() {
                    r = self.shared.after_import(r);
                }
                if let Some(tx) = lock(&self.shared.pending).remove(&id) {
                    let _ = tx.send(r);
                }
            }
            FromSync::Request { .. } => {}
            FromSync::ClipReceived {
                from_name,
                from_dev,
                id,
                text,
                ..
            } => self.clip_received(from_name, from_dev, id, text),
            FromSync::ClipImageOffer {
                from_dev,
                from_name,
                id,
                size,
                thumb_png,
            } => self.image_offered(from_name, from_dev, id, size, thumb_png),
            FromSync::ClipNotice { kind } => {
                let text = match kind {
                    ClipNotice::ImageLanOnly => "图片仅在同一局域网内同步".to_string(),
                    ClipNotice::IdConflict => wind_sync_ipc::ID_CONFLICT_TEXT.to_string(),
                    ClipNotice::ImageTooLarge { max_mb } => {
                        wind_sync_ipc::image_too_large_text(max_mb)
                    }
                    ClipNotice::IncomingTooLarge { max_mb } => {
                        wind_sync_ipc::incoming_too_large_text(max_mb)
                    }
                };
                if let Some(s) = lock(&self.shared.clip_sink).clone() {
                    s.notice(&text);
                }
            }
            FromSync::TransferDone {
                id,
                from_name,
                name,
                size,
                kind,
                path,
                to_clipboard,
            } => {
                // 短文本已写进剪贴板：不提示时宿主无事可做；文件总要交给宿主转存
                if to_clipboard && lock(&self.shared.settings).clip.notify == ClipNotify::Off {
                    return;
                }
                tracing::info!("互传收妥 {id}（{size} 字节）");
                if let Some(s) = lock(&self.shared.clip_sink).clone() {
                    s.transfer_done(
                        &id,
                        &from_name,
                        &name,
                        size,
                        kind_code(kind),
                        &path,
                        to_clipboard,
                    );
                }
            }
            FromSync::TransferFailed { from_name, reason } => {
                if let Some(s) = lock(&self.shared.clip_sink).clone() {
                    s.transfer_failed(&from_name, &reason);
                }
            }
            FromSync::TransferPending {
                id,
                from_name,
                name,
                size,
                expires_at_ms,
                risky,
                ..
            } => {
                tracing::info!("互传待确认 {id}（{size} 字节）");
                if let Some(s) = lock(&self.shared.clip_sink).clone() {
                    s.transfer_pending(&id, &from_name, &name, size, expires_at_ms, risky);
                }
            }
            FromSync::TransferProgress {
                id,
                done,
                total,
                dir,
            } => {
                if let Some(s) = lock(&self.shared.clip_sink).clone() {
                    s.transfer_progress(&id, done, total, dir == Direction::Out);
                }
            }
            FromSync::TransferState {
                id,
                state,
                reason,
                name,
                size,
                peer,
                dir,
            } => {
                tracing::info!("互传 {id} → {state:?}");
                if let Some(s) = lock(&self.shared.clip_sink).clone() {
                    s.transfer_state(
                        &id,
                        state_code(state),
                        reason.as_deref().unwrap_or(""),
                        &name,
                        size,
                        &peer,
                        dir == Direction::Out,
                    );
                }
            }
        }
    }
}

impl InProcLink {
    /// 收到的剪贴板：进核心内存历史（`cojt` 候选），再交给宿主。日志只记 id 与长度。
    fn clip_received(&self, from_name: String, from_dev: String, id: String, text: String) {
        if !lock(&self.shared.settings).clip.text_active() {
            tracing::info!("剪贴板同步未开，丢弃 {id}（{} 字节）", text.len());
            return;
        }
        let from_name = Some(from_name).filter(|n| !n.trim().is_empty());
        let shown = from_name.clone().unwrap_or(from_dev);
        let fresh = self.core.coord.push_received_clip(ClipEntry {
            id: id.clone(),
            text: text.clone(),
            from_name,
            ts: now_ms(),
            image: None,
        });
        if !fresh {
            return;
        }
        tracing::info!("收到剪贴板 {id}（来自 {shown}，{} 字节）", text.len());
        let notify = self.clip_notify();
        let sink = lock(&self.shared.clip_sink).clone();
        if let Some(s) = sink {
            s.received(&id, &shown, &text, notify);
        }
    }

    /// 收到的图片预告：核心历史记一条图片（`cojt` 列出），缩略图交给宿主的剪贴板面板。不取原图。
    fn image_offered(
        &self,
        from_name: String,
        from_dev: String,
        id: String,
        size: u32,
        thumb: Vec<u8>,
    ) {
        if !lock(&self.shared.settings).clip.text_active() {
            tracing::info!("剪贴板同步未开，丢弃图片 {id}（{size} 字节）");
            return;
        }
        let from_name = Some(from_name).filter(|n| !n.trim().is_empty());
        let shown = from_name.clone().unwrap_or_else(|| from_dev.clone());
        let fresh = self.core.coord.push_received_clip(ClipEntry {
            id: id.clone(),
            text: String::new(),
            from_name,
            ts: now_ms(),
            image: Some(ClipImage { from_dev, size }),
        });
        if !fresh {
            return;
        }
        tracing::info!("收到图片预告 {id}（来自 {shown}，{size} 字节）");
        let notify = self.clip_notify();
        if let Some(s) = lock(&self.shared.clip_sink).clone() {
            s.received_image(&id, &shown, size, &thumb, notify);
        }
    }

    /// [`CLIP_TOAST_MERGE`] 内连到的只提示第一条；提示设为关闭时一律不提示（文案的完整 / 简短由宿主按设置定）。
    fn clip_notify(&self) -> bool {
        if lock(&self.shared.settings).clip.notify == wind_sync_ipc::ClipNotify::Off {
            return false;
        }
        let now = Instant::now();
        let mut at = lock(&self.shared.clip_toast_at);
        let merged = at.is_some_and(|t| now.saturating_duration_since(t) < CLIP_TOAST_MERGE);
        if !merged {
            *at = Some(now);
        }
        !merged
    }
}

/// 「发送到」页里可选的设备。`key` 是实例号（设备号可能撞），发送时原样传回。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharePeer {
    pub key: String,
    pub name: String,
    /// 列表只含在线设备；设备下线后下一次刷新就不在了。
    pub online: bool,
    /// 对方开着文件互传：「发送到」（文字、图片、文件）都走它，关着发不过去。
    pub files: bool,
    /// 版本兼容；false 表示对方版本太旧或太新，需升级清风输入法，此时 `files` 也为 false。
    pub compat: bool,
}

/// 「发送到」的内容。图片须是 PNG，别的格式由宿主先转好（否则回 `Failed`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShareWhat {
    Text(String),
    Image(Vec<u8>),
}

/// 「发送到」的结果，与引擎的 `SendError` 一一对应。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareResult {
    Ok,
    NoPeer,
    Offline,
    TooLarge {
        max_mb: u32,
    },
    TooLong {
        max_kb: u32,
    },
    Disabled,
    /// 本机关了文件互传（总开关开着）：「发送到」也走文件互传，发不了。
    FilesOff,
    /// 对方没开文件互传。
    PeerNoFiles,
    /// 对方版本与本机硬不兼容，请升级清风输入法。
    PeerIncompatible,
    NotRunning,
    Empty,
    Failed,
}

impl From<Result<(), SendError>> for ShareResult {
    fn from(r: Result<(), SendError>) -> Self {
        match r {
            Ok(()) => Self::Ok,
            Err(SendError::NoPeer) => Self::NoPeer,
            Err(SendError::Offline) => Self::Offline,
            Err(SendError::TooLarge { max_mb }) => Self::TooLarge { max_mb },
            Err(SendError::TooLong { max_kb }) => Self::TooLong { max_kb },
            Err(SendError::Disabled) => Self::Disabled,
            Err(SendError::FilesOff) => Self::FilesOff,
            Err(SendError::PeerNoFiles) => Self::PeerNoFiles,
            Err(SendError::PeerIncompatible) => Self::PeerIncompatible,
            Err(SendError::NotRunning) => Self::NotRunning,
            Err(SendError::Empty) => Self::Empty,
            Err(SendError::Failed) => Self::Failed,
        }
    }
}

/// 「发送文件」的结果：成功时 `id` 为这次传输的 id（取消、对上进度与状态用），否则为空。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareFileResult {
    pub result: ShareResult,
    pub id: String,
}

impl ShareFileResult {
    fn err(result: ShareResult) -> Self {
        Self {
            result,
            id: String::new(),
        }
    }
}

/// 接过宿主交来的文件描述符：从此只由本方（或引擎）关闭。负数不是描述符。
#[cfg(unix)]
fn take_fd(fd: i32) -> Option<std::fs::File> {
    use std::os::fd::FromRawFd;
    // SAFETY: 宿主已 detach，所有权整个交过来，别处不会再关它
    (fd >= 0).then(|| unsafe { std::fs::File::from_raw_fd(fd) })
}

#[cfg(not(unix))]
fn take_fd(_fd: i32) -> Option<std::fs::File> {
    None
}

/// 查在途份数等同步线程回话的上限。
const PENDING_TIMEOUT: Duration = Duration::from_secs(2);

/// 等引擎回「发送到」结果的上限：引擎自己最迟约 8.5 秒交回，再留一点余量。
const SHARE_TIMEOUT: Duration = Duration::from_secs(10);

/// 进程内数据同步。构造即起 Runner 线程（空闲时只阻塞等输入），[`Self::shutdown`] 或丢弃时收尾。
pub struct MobileSync {
    shared: Arc<Shared>,
    core: Arc<MobileCore>,
    /// 导入等回执的上限（毫秒）；测试可调短。
    import_timeout_ms: AtomicU64,
    tx: Sender<Input>,
    handle: Mutex<Option<JoinHandle<()>>>,
    next_id: AtomicU64,
    /// 上次由 [`Self::sync_if_due`] 起一轮的时刻（unix 秒），失败后也据此限频。
    last_attempt: Mutex<Option<i64>>,
    /// 进行中的分享会话数；锁住它的同时下发 `ShareActive`，开关顺序不会乱。
    share_sessions: Mutex<u32>,
}

impl MobileSync {
    /// - `user_dir`：用户目录（与构造 [`MobileCore`] 的 `user_root` 同一个）
    /// - `state_dir`：本地状态目录；同步文件（状态、机密、学习数据基线）放在其下 `sync/`。
    ///   **不得位于 `user_dir` 之内**：同步按桌面布局推算要跳过的本机目录，推不出 `state_dir`，
    ///   放进用户目录会把私有状态与机密当用户文件同步出去。
    /// - `device`：宿主取的设备名与型号。设置里没填设备名时设备名作显示名；新设备的设备号优先由型号
    ///   派生（已有同步状态的设备不改号）。
    /// - `receive_dir`：互传文件先落在这里（应用私有，免权限），收妥后由宿主转存；传输记录放 `state_dir/sync/`。
    pub fn new(
        user_dir: &Path,
        state_dir: &Path,
        core: Arc<MobileCore>,
        device: DeviceHint,
        receive_dir: &Path,
    ) -> Arc<MobileSync> {
        let log = state_dir
            .join("sync")
            .join(wind_sync_host::transfer::record::LOG_FILE);
        Self::with_parts(
            user_dir,
            state_dir,
            core,
            device,
            Box::new(NetFactory::default()),
            Some(mobile_lan_env()),
            Some(receive_dir.to_string_lossy().into_owned()),
            Some(log.to_string_lossy().into_owned()),
        )
    }

    /// 可替换存储后端与局域网（测试用内存后端、假网络；`lan` 为 None 则没有剪贴板同步与配对）。
    /// `receive_dir` / `transfer_log` 填进 `lan`：互传接收目录与传输记录文件，None 为没有。
    /// 目录要求同 [`Self::new`]：`state_dir` 不得位于 `user_dir` 之内。
    #[allow(clippy::too_many_arguments)]
    pub fn with_parts(
        user_dir: &Path,
        state_dir: &Path,
        core: Arc<MobileCore>,
        device: DeviceHint,
        factory: Box<dyn BackendFactory>,
        lan: Option<LanEnv>,
        receive_dir: Option<String>,
        transfer_log: Option<String>,
    ) -> Arc<MobileSync> {
        let sync_dir = state_dir.join("sync");
        let settings_file = sync_dir.join(wind_sync_ipc::SETTINGS_FILE);
        let settings = wind_sync_ipc::load_settings_file(&settings_file).unwrap_or_else(|e| {
            tracing::warn!("{e}，按默认值处理");
            SyncSettings::default()
        });
        let settings = mobile_settings(settings);
        let shared = Arc::new(Shared {
            status: Mutex::default(),
            pending: Mutex::default(),
            settings_file: settings_file.clone(),
            settings: Mutex::new(settings.clone()),
            exclusive: Mutex::default(),
            clip_sink: Mutex::default(),
            clip_toast_at: Mutex::default(),
        });
        let link = Arc::new(InProcLink {
            core: core.clone(),
            shared: shared.clone(),
        });
        let (tx, rx) = mpsc::channel();
        let cfg = Config {
            userdata_dir: user_dir.to_path_buf(),
            secrets: secrets::default_store(&sync_dir),
            settings_file,
            state_dir: sync_dir,
            settings,
            link,
            factory,
            timing: Timing::default(),
            watch: false,
            class: DeviceClass::Mobile,
            portable: false,
            device_hint: device,
            on_demand: true,
            api_base: wind_sync::net::official::api_base(),
        };
        let mut runner = Runner::new(cfg, tx.clone());
        if let Some(mut env) = lan {
            // 本机复制由宿主送来（Android 只有输入法在前台时才读得到剪贴板），写入交给宿主
            env.watcher = None;
            env.writer = Arc::new(SinkWriter(shared.clone()));
            env.receive_dir = receive_dir.map(PathBuf::from);
            env.transfer_log = transfer_log.map(PathBuf::from);
            // 键盘收起时不监听：等 clip_start
            runner.set_clip_paused(true);
            runner.set_lan(env);
        }
        *lock(&shared.status) = runner.status();
        let handle = std::thread::Builder::new()
            .name("wind-sync".into())
            .spawn(move || runner.run(rx))
            .map_err(|e| tracing::error!("同步线程启动失败: {e}"))
            .ok();
        let me = Arc::new(MobileSync {
            shared,
            core,
            import_timeout_ms: AtomicU64::new(IMPORT_TIMEOUT.as_millis() as u64),
            tx,
            handle: Mutex::new(handle),
            next_id: AtomicU64::new(1),
            last_attempt: Mutex::new(None),
            share_sessions: Mutex::new(0),
        });
        // 在 `cojt` 里选中同步来的图片：后台线程去取，失败提示一句
        let weak = Arc::downgrade(&me);
        me.core.coord.set_clip_image_fetch(Box::new(move |id| {
            let (weak, id) = (weak.clone(), id.to_string());
            let _ = std::thread::Builder::new()
                .name("wind-clip-fetch".into())
                .spawn(move || {
                    let Some(s) = weak.upgrade() else { return };
                    if let Err(e) = s.fetch_image(&id)
                        && let Some(sink) = lock(&s.shared.clip_sink).clone()
                    {
                        sink.notice(&format!("图片获取失败：{e}"));
                    }
                });
        }));
        me
    }

    /// `{settings, installed, has_secret}`（同桌面 `sync.getSettings`）。绝不含机密。
    pub fn get_settings(&self) -> String {
        json!({
            "settings": &*lock(&self.shared.settings),
            "installed": true,
            "has_secret": lock(&self.shared.status).has_secret,
        })
        .to_string()
    }

    /// 入参是 `SyncSettings` 的 JSON（可包一层 `{"settings": …}`）。校验失败返回原因，不落盘。
    pub fn set_settings(&self, json_str: &str) -> Result<String, String> {
        let v: Value =
            serde_json::from_str(json_str).map_err(|e| format!("同步设置格式不对: {e}"))?;
        let raw = v.get("settings").unwrap_or(&v);
        let mut s: SyncSettings =
            serde_json::from_value(raw.clone()).map_err(|e| format!("同步设置格式不对: {e}"))?;
        s.normalize();
        let s = mobile_settings(s);
        // 查标志到写盘、下发都在这把锁里：之间插不进导入或清除，下发也排在它们的命令之前
        let exclusive = lock(&self.shared.exclusive);
        if let Some(why) = busy_reason(&exclusive, None) {
            return Err(why.into());
        }
        s.check_replaces(&lock(&self.shared.settings))?;
        s.validate()?;
        wind_sync_ipc::save_settings_file(&self.shared.settings_file, &s)?;
        let was_clip = std::mem::replace(&mut *lock(&self.shared.settings), s.clone())
            .clip
            .text_active();
        // 同桌面：剪贴板同步关掉时清空已收到的内容
        if was_clip && !s.clip.text_active() {
            self.core.coord.clear_received_clips();
        }
        self.tx
            .send(Input::Core(ToSync::Settings(s)))
            .map_err(|_| CLOSED.to_string())?;
        drop(exclusive);
        Ok(json!({ "ok": true }).to_string())
    }

    /// 同桌面 `sync.status`（[`wind_sync_ipc::status_view`]）。
    pub fn status(&self) -> String {
        let (enabled, unknown) = {
            let s = lock(&self.shared.settings);
            (s.enabled, s.backend_unknown())
        };
        let mut st = lock(&self.shared.status).clone();
        // 同桌面：未知存储类型一律不算已加入
        if unknown {
            st.joined = false;
        }
        let running = lock(&self.handle).is_some();
        let phase = if !enabled {
            "disabled"
        } else if st.phase.is_empty() {
            "starting"
        } else {
            st.phase.as_str()
        };
        let host = wind_sync_ipc::StatusHost {
            installed: true,
            enabled,
            running,
            phase,
            last_error: st.last_error.as_deref(),
        };
        wind_sync_ipc::status_view(&st, &host).to_string()
    }

    /// 同桌面 `sync.command`：`op` 为 `sync_now` / `test_connection` / `create_key` / `import_key` /
    /// `export_key` / `reset_remote` / `set_secret` / `confirm_mass_delete` / `list_devices` /
    /// `remove_device` / `export_link` / `import_link` / `inspect_link` / `clear_config` 与设备组、身份类命令，
    /// `args_json` 为参数对象（空串当无参数）。阻塞到有回执（最多 60 秒，`import_link` 与清空远端、建库、导入密钥 180 秒），超时回「等待同步
    /// 回应超时」；导入、清除超时分别回 [`IMPORT_UNKNOWN`]、[`CLEAR_UNKNOWN`] 而非失败，回执到达前期间仍互斥。
    /// 宿主应在后台线程调用。回执 JSON 可能含同步密钥
    /// （`create_key` / `export_key` / `reset_remote` / `export_link`），不要记日志。
    pub fn command(&self, op: &str, args_json: &str) -> Result<String, String> {
        let op = Op::parse(op).ok_or_else(|| format!("未知的同步命令: {op}"))?;
        let args = if args_json.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str(args_json).map_err(|e| format!("命令参数不是 JSON: {e}"))?
        };
        Ok(self.send_command(op, args)?.to_string())
    }

    fn send_command(&self, op: Op, args: Value) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        // 导入 / 清除：回执到达时由链路重读设置文件（超时后迟到的回执也一样）
        let import = op == Op::ImportLink;
        {
            // 判定与登记在同一把锁里：两个并发导入 / 清除不会都放行
            let mut exclusive = lock(&self.shared.exclusive);
            // 互传的接受 / 拒绝 / 取消不碰同步设置，导入期间也放行
            if let Some(why) = busy_reason(&exclusive, Some(op))
                && !wind_sync_ipc::is_transfer_op(op)
            {
                return Err(why.into());
            }
            if import || op == Op::ClearConfig {
                exclusive.insert(id, op);
            }
        }
        let (tx, rx) = mpsc::channel();
        // 先登记再发送：回执可能比 send 返回得还早。
        lock(&self.shared.pending).insert(id, tx);
        if self
            .tx
            .send(Input::Core(ToSync::Command { id, op, args }))
            .is_err()
        {
            lock(&self.shared.pending).remove(&id);
            lock(&self.shared.exclusive).remove(&id);
            return Err(CLOSED.into());
        }
        let timeout = if import {
            Duration::from_millis(self.import_timeout_ms.load(Ordering::Relaxed))
        } else {
            command_timeout(op)
        };
        match rx.recv_timeout(timeout) {
            Ok(r) => r,
            Err(_) => {
                lock(&self.shared.pending).remove(&id);
                Err(match op {
                    Op::ImportLink => IMPORT_UNKNOWN,
                    Op::ClearConfig => wind_sync_ipc::CLEAR_UNKNOWN,
                    _ => "等待同步回应超时",
                }
                .into())
            }
        }
    }

    /// 已启用并配置好、距上次成功或上次尝试已超过 `min_interval_secs` 时，起一轮后台同步并立即返回 `true`；
    /// 其余情况（未配置、缺机密、身份未确认、正在同步、停在错误态、间隔未到）返回 `false`。
    /// 键盘弹出时调用，耗时可忽略。这一轮不强制（与手动「立即同步」不同）：不解除停止态，
    /// 学习数据最多每 30 分钟交换一次。
    pub fn sync_if_due(&self, min_interval_secs: u64) -> bool {
        {
            let s = lock(&self.shared.settings);
            if !s.files_enabled() {
                return false;
            }
        }
        let st = lock(&self.shared.status).clone();
        if st.needs_identity || !matches!(st.phase.as_str(), "idle" | "error") {
            return false;
        }
        let now = now_unix();
        let mut attempt = lock(&self.last_attempt);
        let last = st.last_ok.max(*attempt).unwrap_or(0);
        if now.saturating_sub(last) < min_interval_secs as i64 {
            return false;
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        // 不等回执：被拒（缺机密等）会体现在状态里。`auto` 不强制：学习数据仍守 30 分钟间隔，失败退避照常
        let sent = self
            .tx
            .send(Input::Core(ToSync::Command {
                id,
                op: Op::SyncNow,
                args: json!({ "auto": true }),
            }))
            .is_ok();
        if sent {
            *attempt = Some(now);
        }
        sent
    }

    /// 接上宿主的剪贴板收件与写入（进程内一次）。
    pub fn set_clip_sink(&self, sink: Arc<dyn ClipSink>) {
        *lock(&self.shared.clip_sink) = Some(sink);
    }

    /// 键盘显示：开着同步剪贴板且有同步密钥时起局域网监听、公告与发现。不阻塞（在同步线程上做）。
    pub fn clip_start(&self) {
        let _ = self.tx.send(Input::ClipActive(true));
    }

    /// 停掉局域网监听、撤销公告（宿主在键盘收起一段时间后、熄屏或离开 Wi-Fi 时调用）。重复调用无害；
    /// 配对窗口与加入方浏览不受影响。
    pub fn clip_stop(&self) {
        let _ = self.tx.send(Input::ClipActive(false));
    }

    /// 「发送到」页打开：键盘没显示也拉起引擎（需开着同步剪贴板且有同步密钥）。可叠加，
    /// 引擎在 键盘显示 或 还有会话 时保持运行。不阻塞。
    pub fn clip_share_session_start(&self) {
        let mut n = lock(&self.share_sessions);
        *n += 1;
        if *n == 1 {
            let _ = self.tx.send(Input::ShareActive(true));
        }
    }

    /// 「发送到」页关闭。多调无害；键盘仍显示时引擎继续运行。
    pub fn clip_share_session_end(&self) {
        let mut n = lock(&self.share_sessions);
        if *n == 0 {
            return;
        }
        *n -= 1;
        if *n == 0 {
            let _ = self.tx.send(Input::ShareActive(false));
        }
    }

    /// 当前在线的同圈设备；引擎没在运行为空。阻塞到同步线程回话（毫秒级），不等网络。
    pub fn clip_share_peers(&self) -> Vec<SharePeer> {
        let (reply, rx) = mpsc::channel();
        if self.tx.send(Input::ClipPeers { reply }).is_err() {
            return Vec::new();
        }
        rx.recv_timeout(Duration::from_secs(2))
            .unwrap_or_default()
            .into_iter()
            .map(|p| SharePeer {
                key: p.key,
                name: p.name,
                online: true,
                files: p.files,
                compat: p.compat,
            })
            .collect()
    }

    /// 「发送到」已发出、对方还没取完的份数（发送等回执期间已含本份；单份最多算 5 分钟）。宿主据此决定分享会话何时收尾。
    /// 引擎没在运行、同步线程已退出为 `Some(0)`；同步线程忙（如慢网络的命令占着）答不上来为 None，
    /// 宿主应当作仍有在途。最多阻塞约 [`PENDING_TIMEOUT`]，宿主应在后台线程调用。
    pub fn clip_share_pending(&self) -> Option<u32> {
        let (reply, rx) = mpsc::channel();
        if self.tx.send(Input::ClipPending { reply }).is_err() {
            return Some(0);
        }
        match rx.recv_timeout(PENDING_TIMEOUT) {
            Ok(n) => Some(u32::try_from(n).unwrap_or(u32::MAX)),
            Err(mpsc::RecvTimeoutError::Disconnected) => Some(0),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
        }
    }

    /// 把文字或 PNG 图片只发给 `key` 指的设备，等它回执（最多约 8.5 秒），宿主应在后台线程调用。
    /// 不持任何锁等待；正文不落盘、不写日志。
    pub fn clip_send_to(&self, key: &str, what: ShareWhat) -> ShareResult {
        let what = match what {
            ShareWhat::Text(t) => SendWhat::Text(t),
            ShareWhat::Image(b) => SendWhat::Image(b),
        };
        let (reply, rx) = mpsc::channel();
        let input = Input::ClipSend {
            target: key.to_string(),
            what,
            reply,
        };
        if self.tx.send(input).is_err() {
            return ShareResult::NotRunning;
        }
        rx.recv_timeout(SHARE_TIMEOUT)
            .unwrap_or(Err(SendError::Failed))
            .map(|_| ())
            .into()
    }

    /// 把宿主已打开的文件（`fd`，须是可随机读的普通文件，管道之类宿主先拷成临时文件）只发给 `key` 指的设备，
    /// 等对方回执预告（最多约 8.5 秒），宿主应在后台线程调用。`fd` 交来即归本方，**不论结果如何**都由这里或引擎关闭，
    /// 宿主 `detachFd` 后不得再关。`size` 是宿主看到的大小，与描述符实际长度不符时不发（`Failed`）。
    /// 正文由对方来取，进度与结局经 [`ClipSink::transfer_progress`] / [`ClipSink::transfer_state`] 报告；
    /// 开关 `any-file` 关闭时回 `Disabled`。
    pub fn clip_send_file(&self, key: &str, fd: i32, name: &str, size: u64) -> ShareFileResult {
        let Some(file) = take_fd(fd) else {
            return ShareFileResult::err(ShareResult::Failed);
        };
        if !wind_sync_ipc::ANY_FILE {
            return ShareFileResult::err(ShareResult::Disabled);
        }
        match file.metadata() {
            Ok(m) if m.is_file() && m.len() == size => {}
            Ok(m) if m.is_file() => {
                tracing::warn!("要发送的文件长度 {} 与声明的 {size} 不符，不发", m.len());
                return ShareFileResult::err(ShareResult::Failed);
            }
            _ => {
                tracing::warn!("要发送的不是普通文件，不发");
                return ShareFileResult::err(ShareResult::Failed);
            }
        }
        let (reply, rx) = mpsc::channel();
        let input = Input::ClipSend {
            target: key.to_string(),
            what: SendWhat::File {
                source: FileSource::Fd(file),
                name: name.to_string(),
            },
            reply,
        };
        if self.tx.send(input).is_err() {
            return ShareFileResult::err(ShareResult::NotRunning);
        }
        match rx.recv_timeout(SHARE_TIMEOUT) {
            Ok(Ok(id)) => ShareFileResult {
                result: ShareResult::Ok,
                id,
            },
            Ok(Err(e)) => ShareFileResult::err(ShareResult::from(Err::<(), _>(e))),
            Err(_) => ShareFileResult::err(ShareResult::Failed),
        }
    }

    /// 接受待确认的文件（[`ClipSink::transfer_pending`] 的 id）。已过期、磁盘不足、已处理时回原因（可直接展示）；
    /// 开关关闭时回「未启用」。要拨对端、查磁盘，宿主应在后台线程调用。
    pub fn transfer_accept(&self, id: &str) -> Result<(), String> {
        self.transfer_op(Op::TransferAccept, id)
    }

    /// 拒绝待确认的文件，对方随之得知。宿主应在后台线程调用。
    pub fn transfer_reject(&self, id: &str) -> Result<(), String> {
        self.transfer_op(Op::TransferReject, id)
    }

    /// 取消一份传输（收或发、待确认或进行中），对方随之得知。宿主应在后台线程调用。
    pub fn transfer_cancel(&self, id: &str) -> Result<(), String> {
        self.transfer_op(Op::TransferCancel, id)
    }

    fn transfer_op(&self, op: Op, id: &str) -> Result<(), String> {
        if !wind_sync_ipc::ANY_FILE {
            return Err(wind_sync_ipc::TRANSFER_DISABLED.into());
        }
        self.send_command(op, json!({ "id": id })).map(|_| ())
    }

    /// 本机复制了这段文本；`excluded` 为来源标了敏感（密码管理器等），不发送。
    /// 引擎没在运行时忽略。正文不落盘、不写日志。
    pub fn on_local_copy(&self, text: &str, excluded: bool) {
        let _ = self.tx.send(Input::ClipChanged {
            text: text.to_string(),
            excluded,
        });
    }

    /// 本机复制了图片（PNG，≤ 10 MB；宿主读剪贴板时已转好）。开了图片同步且引擎在运行时
    /// 缓存原图并向局域网同圈设备发预告。字节不落明文、不写日志。
    pub fn on_local_image_copy(&self, png: Vec<u8>) {
        let _ = self.tx.send(Input::ClipImageChanged { png });
    }

    /// 用户点选了同步来的图片：向来源设备取原图，成功后交给宿主的 [`ClipSink::write_image`]。
    /// 阻塞到取完（总时限按大小放宽，最多 10 分钟），宿主应在后台线程调用。
    pub fn fetch_image(&self, id: &str) -> Result<(), String> {
        self.send_command(Op::ClipFetchImage, json!({ "id": id }))
            .map(|_| ())
    }

    /// 宿主自己把这段文本写进了系统剪贴板（点选同步来的条目等）：随后报上来的同一内容不发出。
    /// 须在写入**之前**调用。
    pub fn written_by_us(&self, text: &str) {
        let _ = self.tx.send(Input::ClipWrittenByUs(text.to_string()));
    }

    /// 停止同步线程（等进行中的一轮收手，最多几秒）。幂等；之后各调用返回「已关闭」。
    pub fn shutdown(&self) {
        let Some(h) = lock(&self.handle).take() else {
            return;
        };
        let _ = self.tx.send(Input::Core(ToSync::Shutdown));
        let _ = h.join();
    }
}

const CLOSED: &str = "同步已关闭";

/// 手机上的局域网环境：单张图片上限封顶 [`wind_sync_ipc::CLIP_IMAGE_MOBILE_MAX_MB`]；
/// 收文件按两份大小查磁盘（先落在私有目录，宿主再复制一份到下载目录）。
fn mobile_lan_env() -> LanEnv {
    LanEnv::real()
        .image_cap(wind_sync_ipc::CLIP_IMAGE_MOBILE_MAX_MB)
        .space_copies(MOBILE_SPACE_COPIES)
}

/// 手机收文件时磁盘检查按几份大小算。
const MOBILE_SPACE_COPIES: u64 = 2;

/// 等命令回执的上限。取图的总时限由同步引擎按大小定（封顶 [`wind_sync_ipc::CLIP_FETCH_MAX`]），
/// 这里须更长，免得外层先放弃而内层随后写了剪贴板。
fn command_timeout(op: Op) -> Duration {
    if op == Op::ClipFetchImage {
        wind_sync_ipc::CLIP_FETCH_MAX + Duration::from_secs(15)
    } else if matches!(op, Op::ResetRemote | Op::CreateKey | Op::ImportKey) {
        // 慢存储上清空远端、建库、核对密钥要逐个请求
        IMPORT_TIMEOUT
    } else {
        COMMAND_TIMEOUT
    }
}

impl Drop for MobileSync {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
#[path = "sync_tests.rs"]
mod tests;
