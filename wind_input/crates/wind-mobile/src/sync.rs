//! 数据同步门面：在输入法进程内跑 `wind_sync_host` 的 [`Runner`]（设计 docs/design/sync-messaging.md §3a.2）。
//!
//! 与桌面 `sync.*` RPC 语义一致，全部用 JSON 字符串进出，绑定层原样透传：
//!
//! - 设置文件、同步状态、机密都在 `<状态目录>/sync/`（机密为 0600 文件，由宿主排除出系统备份）。
//! - 不监听文件、不按间隔自行调度（`on_demand`）：何时同步由宿主定，见 [`MobileSync::sync_if_due`]。
//! - 设备类别固定为 `mobile`：主题只与别的手机互通，词库与方案与桌面共用；设置按设备组同步。
//! - 加入已有同步库后与桌面一样等宿主确认身份（`claim_device` / `join_group` / `confirm_identity`），确认前不同步。
//! - 同步写入文件后的重载走 [`InProcLink`]，直接调核心（与桌面 RPC 共用 `external_files`）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use wind_coordinator::external_files;
use wind_sync::DeviceClass;
pub use wind_sync_host::DeviceHint;
use wind_sync_host::secrets;
use wind_sync_host::{BackendFactory, Config, CoreLink, Input, NetFactory, Runner, Timing};
use wind_sync_ipc::{FromSync, Op, Status, SyncSettings, ToSync};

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
                *lock(&self.settings) = s;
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
            // 移动端的局域网剪贴板另行接入
            FromSync::ClipReceived { .. } | FromSync::ClipImageOffer { .. } => {}
        }
    }
}

/// 进程内数据同步。构造即起 Runner 线程（空闲时只阻塞等输入），[`Self::shutdown`] 或丢弃时收尾。
pub struct MobileSync {
    shared: Arc<Shared>,
    /// 导入等回执的上限（毫秒）；测试可调短。
    import_timeout_ms: AtomicU64,
    tx: Sender<Input>,
    handle: Mutex<Option<JoinHandle<()>>>,
    next_id: AtomicU64,
    /// 上次由 [`Self::sync_if_due`] 起一轮的时刻（unix 秒），失败后也据此限频。
    last_attempt: Mutex<Option<i64>>,
}

impl MobileSync {
    /// - `user_dir`：用户目录（与构造 [`MobileCore`] 的 `user_root` 同一个）
    /// - `state_dir`：本地状态目录；同步文件（状态、机密、学习数据基线）放在其下 `sync/`。
    ///   **不得位于 `user_dir` 之内**：同步按桌面布局推算要跳过的本机目录，推不出 `state_dir`，
    ///   放进用户目录会把私有状态与机密当用户文件同步出去。
    /// - `device`：宿主取的设备名与型号。设置里没填设备名时设备名作显示名；新设备的设备号优先由型号
    ///   派生（已有同步状态的设备不改号）。
    pub fn new(
        user_dir: &Path,
        state_dir: &Path,
        core: Arc<MobileCore>,
        device: DeviceHint,
    ) -> Arc<MobileSync> {
        Self::with_parts(
            user_dir,
            state_dir,
            core,
            device,
            Box::new(NetFactory::default()),
        )
    }

    /// 可替换存储后端（测试用内存后端）。目录要求同 [`Self::new`]：`state_dir` 不得位于 `user_dir` 之内。
    pub fn with_parts(
        user_dir: &Path,
        state_dir: &Path,
        core: Arc<MobileCore>,
        device: DeviceHint,
        factory: Box<dyn BackendFactory>,
    ) -> Arc<MobileSync> {
        let sync_dir = state_dir.join("sync");
        let settings_file = sync_dir.join(wind_sync_ipc::SETTINGS_FILE);
        let settings = wind_sync_ipc::load_settings_file(&settings_file).unwrap_or_else(|e| {
            tracing::warn!("{e}，按默认值处理");
            SyncSettings::default()
        });
        let shared = Arc::new(Shared {
            status: Mutex::default(),
            pending: Mutex::default(),
            settings_file: settings_file.clone(),
            settings: Mutex::new(settings.clone()),
            exclusive: Mutex::default(),
        });
        let link = Arc::new(InProcLink {
            core,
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
        *lock(&shared.status) = runner.status();
        let handle = std::thread::Builder::new()
            .name("wind-sync".into())
            .spawn(move || runner.run(rx))
            .map_err(|e| tracing::error!("同步线程启动失败: {e}"))
            .ok();
        Arc::new(MobileSync {
            shared,
            import_timeout_ms: AtomicU64::new(IMPORT_TIMEOUT.as_millis() as u64),
            tx,
            handle: Mutex::new(handle),
            next_id: AtomicU64::new(1),
            last_attempt: Mutex::new(None),
        })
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
        // 查标志到写盘、下发都在这把锁里：之间插不进导入或清除，下发也排在它们的命令之前
        let exclusive = lock(&self.shared.exclusive);
        if let Some(why) = busy_reason(&exclusive, None) {
            return Err(why.into());
        }
        s.check_replaces(&lock(&self.shared.settings))?;
        s.validate()?;
        wind_sync_ipc::save_settings_file(&self.shared.settings_file, &s)?;
        *lock(&self.shared.settings) = s.clone();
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
    /// `args_json` 为参数对象（空串当无参数）。阻塞到有回执（最多 60 秒，`import_link` 180 秒），超时回「等待同步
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
            if let Some(why) = busy_reason(&exclusive, Some(op)) {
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
            COMMAND_TIMEOUT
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

impl Drop for MobileSync {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
#[path = "sync_tests.rs"]
mod tests;
