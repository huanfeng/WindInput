//! 远端存储抽象。真实后端在 `net`（feature `net`）；这里是 trait 与带故障注入的内存后端。

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// 后端错误分类：决定上层是否重试。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BackendError {
    #[error("not found: {0}")]
    NotFound(String),
    /// 凭据被拒；不重试，等用户处理。
    #[error("auth: {0}")]
    Auth(String),
    /// 网络抖动、5xx：可退避重试。
    #[error("transient: {0}")]
    Transient(String),
    /// 存储服务限流（HTTP 429 / 503，或带限流说明的 403）：可稍后重试，批量操作应立即停下而不是继续请求。
    #[error("rate limited: {0}")]
    RateLimited(String),
    /// 远端格式不认识等：不重试。
    #[error("fatal: {0}")]
    Fatal(String),
    /// 云端空间已满或账号只读；扩容或续费后自动恢复，按最长间隔退避。
    #[error("{0}")]
    Quota(QuotaReason),
    /// 官方服务判定本机版本过旧（`client_outdated`）；文案由服务端给。
    #[error("{0}")]
    ClientOutdated(String),
}

/// 向服务端登记远端格式级别的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LevelOutcome {
    /// 已登记（或后端不需要登记）。
    Accepted,
    /// 服务端知道还有设备级别不够，拒绝升级；文案列出这些设备。
    DevicesOutdated(String),
}

/// 配额类失败的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaReason {
    Full,
    ReadOnly,
}

impl std::fmt::Display for QuotaReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            QuotaReason::Full => "云端空间已满",
            QuotaReason::ReadOnly => "官方同步已到期，云端数据只读",
        })
    }
}

/// 官方同步账号未开通（`usage.state = none`）时测试连接、初始化给的提示。
pub const NOT_ACTIVATED: &str = "尚未开通官方同步，请到账号中心查看";

/// 存储服务限流时给用户的提示前缀，后面接「（细节）」；界面可据此识别。
pub const RATE_LIMITED: &str = "存储服务限流，请稍后再试";

/// 存储目录（用户填的地址）不存在时测试连接给的提示前缀，后面接「：地址」；界面据此询问是否创建。
pub const BASE_MISSING: &str = "存储目录不存在";

/// 登录失效时 `Auth` 的固定文案；界面据此整串比对并引导重新登录。
pub use wind_sync_ipc::RELOGIN;

impl BackendError {
    pub fn retryable(&self) -> bool {
        matches!(
            self,
            BackendError::Transient(_) | BackendError::RateLimited(_) | BackendError::Quota(_)
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjMeta {
    pub key: String,
    pub size: u64,
    /// 修改时间（unix 秒）；后端给不出则为 None（回收时按「不够老」处理）。
    pub modified: Option<u64>,
}

/// 服务端给出的空间用量（WebDAV 配额、官方服务的计费口径）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderUsage {
    /// 服务端口径的已用（WebDAV 是同步目录的 `quota-used-bytes`）。
    pub used: u64,
    /// 剩余可用；服务端不给或不限量为 None。
    pub available: Option<u64>,
    /// 总容量；只有能给出账户配额的服务（官方同步服务）才填。
    pub quota: Option<u64>,
}

/// 即将发生的一批请求（供需要预先签名的后端批量准备）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlannedOp<'a> {
    Get(&'a str),
    Put { key: &'a str, bytes: &'a [u8] },
}

/// 官方同步账号的状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountState {
    Active,
    ReadOnly,
    /// 未开通（服务端 `none`）。
    NotActivated,
    Other(String),
}

/// 官方同步账号的用量与状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountStatus {
    pub used: u64,
    pub quota: u64,
    pub state: AccountState,
    pub expires_at: Option<u64>,
    pub purge_at: Option<u64>,
    pub manage_url: String,
}

/// 键为 `/` 分隔的相对路径。删除不存在的键视为成功。
pub trait Backend: Sync {
    fn list(&self, prefix: &str) -> Result<Vec<ObjMeta>, BackendError>;
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, BackendError>;
    fn put(&self, key: &str, bytes: &[u8]) -> Result<(), BackendError>;
    fn delete(&self, key: &str) -> Result<(), BackendError>;

    /// 删除 `prefix`（以 `/` 结尾的目录前缀）下的全部对象，没有对象也算成功。
    /// 默认逐个列举再删；能一次删整棵目录的后端（WebDAV 集合）应覆盖，且失败时回退到逐个删。
    fn delete_tree(&self, prefix: &str) -> Result<(), BackendError> {
        for o in self.list(prefix)? {
            if crate::manifest::listed_within(&o.key, prefix) {
                self.delete(&o.key)?;
            }
        }
        Ok(())
    }

    /// 单个对象的元信息；不存在返回 `None`。
    /// 默认用 `list(key)` 过滤出精确等于 key 的项（兼容自定义后端）；真实后端应覆盖为单对象请求。
    fn stat(&self, key: &str) -> Result<Option<ObjMeta>, BackendError> {
        Ok(self.list(key)?.into_iter().find(|o| o.key == key))
    }

    /// 连通性与读写权限检查：写入、读回并删除一个探测对象。
    /// 凭据错误返回 `Auth`，网络/超时返回 `Transient`，可据此给用户不同提示。
    fn test_connection(&self) -> Result<(), BackendError> {
        const PROBE: &str = ".wind-sync-probe";
        self.put(PROBE, b"ok")?;
        match self.get(PROBE)? {
            Some(v) if v == b"ok" => {}
            _ => return Err(BackendError::Fatal("探测对象读回不一致".into())),
        }
        self.delete(PROBE)
    }

    /// 存储目录（用户填的地址）是否存在。目录型后端（WebDAV）要在写入前确认，
    /// 其余后端（对象存储、官方同步）没有这个概念，恒为存在。
    fn base_exists(&self) -> Result<bool, BackendError> {
        Ok(true)
    }

    /// 创建存储目录（含缺失的上级目录）。只在用户确认后调用。
    fn create_base(&self) -> Result<(), BackendError> {
        Ok(())
    }

    /// 服务端的空间用量；给不出（不支持）返回 `Ok(None)`。
    fn usage(&self) -> Result<Option<ProviderUsage>, BackendError> {
        Ok(None)
    }

    /// 是否需要预先签名：为真时引擎按批密封上传并先调 `prepare`，否则逐份密封上传。
    fn wants_prepare(&self) -> bool {
        false
    }

    /// 即将进行的一批请求；需要预先签名的后端借此批量准备，其余后端无需处理。
    fn prepare(&self, _ops: &[PlannedOp<'_>]) -> Result<(), BackendError> {
        Ok(())
    }

    /// 账号状态；不是账号型后端返回 `Ok(None)`。
    fn account(&self) -> Result<Option<AccountStatus>, BackendError> {
        Ok(None)
    }

    /// 升级远端格式级别前向服务端登记（官方同步由服务端把关旧版本）。纯存储后端无需登记。
    fn set_level(&self, _read: u32, _write: u32) -> Result<LevelOutcome, BackendError> {
        Ok(LevelOutcome::Accepted)
    }
}

#[derive(Default)]
struct MemInner {
    objs: BTreeMap<String, (Vec<u8>, u64)>,
    now: u64,
    puts: u64,
    /// 各方法调用次数（含失败的）；list 另记前缀。
    calls: Calls,
    /// (还剩几次 put 后失败, 错误)：计到 1 时这一次 put 失败，且只失败一次。
    fail_put: Option<(u64, BackendError)>,
    /// 同 `fail_put`，针对 delete。
    fail_delete: Option<(u64, BackendError)>,
    fail_all: Option<BackendError>,
    provider: Option<ProviderUsage>,
    account: Option<AccountStatus>,
    wants_prepare: bool,
    /// `set_level` 的返回值（缺省 `Accepted`）与收到的参数。
    level_outcome: Option<LevelOutcome>,
    levels_set: Vec<(u32, u32)>,
}

/// 各方法的调用计数。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Calls {
    pub list: u64,
    pub get: u64,
    pub put: u64,
    pub delete: u64,
    pub stat: u64,
    /// 每次 `list` 的前缀，按调用顺序。
    pub list_prefixes: Vec<String>,
    /// 每次 `prepare` 的内容（元素为 `get <键>` / `put <键>`），按调用顺序。
    pub prepare_batches: Vec<Vec<String>>,
    /// get / put / delete / prepare 的调用顺序（`get <键>` / `put <键>` / `delete <键>`；
    /// prepare 记为 `prepare get|put|mixed <项数>`）。
    pub ops: Vec<String>,
}

/// 内存后端；`clone` 共享同一份存储（模拟多台设备连同一个远端）。
#[derive(Clone, Default)]
pub struct MemBackend {
    inner: Arc<Mutex<MemInner>>,
}

impl MemBackend {
    pub fn new() -> Self {
        Self::default()
    }
    fn g(&self) -> std::sync::MutexGuard<'_, MemInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// 之后写入对象的修改时间。
    pub fn set_now(&self, now: u64) {
        self.g().now = now;
    }
    /// 从现在起第 `n` 次（1 起）put 失败一次。
    pub fn fail_put_nth(&self, n: u64, err: BackendError) {
        self.g().fail_put = Some((n, err));
    }
    /// 从现在起第 `n` 次（1 起）delete 失败一次。
    pub fn fail_delete_nth(&self, n: u64, err: BackendError) {
        self.g().fail_delete = Some((n, err));
    }
    /// 所有操作都返回该错误，传 None 取消。
    pub fn fail_all(&self, err: Option<BackendError>) {
        self.g().fail_all = err;
    }
    /// `usage()` 的返回值。
    pub fn set_provider_usage(&self, u: Option<ProviderUsage>) {
        self.g().provider = u;
    }
    /// `wants_prepare()` 的返回值（模拟需要预签的后端）。
    pub fn set_wants_prepare(&self, on: bool) {
        self.g().wants_prepare = on;
    }
    /// `set_level()` 的返回值。
    pub fn set_level_outcome(&self, o: LevelOutcome) {
        self.g().level_outcome = Some(o);
    }
    /// 收到过的 `set_level` 参数，按调用顺序。
    pub fn levels_set(&self) -> Vec<(u32, u32)> {
        self.g().levels_set.clone()
    }
    /// `account()` 的返回值。
    pub fn set_account(&self, a: Option<AccountStatus>) {
        self.g().account = a;
    }
    /// 方法调用计数快照。
    pub fn calls(&self) -> Calls {
        self.g().calls.clone()
    }
    /// 计数清零（测试里隔开准备阶段与被测阶段）。
    pub fn reset_calls(&self) {
        self.g().calls = Calls::default();
    }
    pub fn put_count(&self) -> u64 {
        self.g().puts
    }
    pub fn keys(&self, prefix: &str) -> Vec<String> {
        self.g()
            .objs
            .keys()
            .filter(|k| k.starts_with(prefix))
            .cloned()
            .collect()
    }
    /// 绕过故障注入直接读写（测试篡改用）。
    pub fn raw_get(&self, key: &str) -> Option<Vec<u8>> {
        self.g().objs.get(key).map(|v| v.0.clone())
    }
    pub fn raw_put(&self, key: &str, bytes: Vec<u8>) {
        let now = self.g().now;
        self.g().objs.insert(key.to_string(), (bytes, now));
    }
}

impl Backend for MemBackend {
    fn list(&self, prefix: &str) -> Result<Vec<ObjMeta>, BackendError> {
        let mut g = self.g();
        g.calls.list += 1;
        g.calls.list_prefixes.push(prefix.to_string());
        if let Some(e) = &g.fail_all {
            return Err(e.clone());
        }
        Ok(g.objs
            .iter()
            .filter(|(k, _)| k.starts_with(prefix))
            .map(|(k, (v, t))| ObjMeta {
                key: k.clone(),
                size: v.len() as u64,
                modified: Some(*t),
            })
            .collect())
    }
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, BackendError> {
        let mut g = self.g();
        g.calls.get += 1;
        g.calls.ops.push(format!("get {key}"));
        if let Some(e) = &g.fail_all {
            return Err(e.clone());
        }
        Ok(g.objs.get(key).map(|v| v.0.clone()))
    }
    fn stat(&self, key: &str) -> Result<Option<ObjMeta>, BackendError> {
        let mut g = self.g();
        g.calls.stat += 1;
        if let Some(e) = &g.fail_all {
            return Err(e.clone());
        }
        Ok(g.objs.get(key).map(|(v, t)| ObjMeta {
            key: key.to_string(),
            size: v.len() as u64,
            modified: Some(*t),
        }))
    }
    fn put(&self, key: &str, bytes: &[u8]) -> Result<(), BackendError> {
        let mut g = self.g();
        g.calls.put += 1;
        g.calls.ops.push(format!("put {key}"));
        if let Some(e) = &g.fail_all {
            return Err(e.clone());
        }
        g.puts += 1;
        if let Some((n, e)) = g.fail_put.take() {
            if n <= 1 {
                return Err(e);
            }
            g.fail_put = Some((n - 1, e));
        }
        let now = g.now;
        g.objs.insert(key.to_string(), (bytes.to_vec(), now));
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<(), BackendError> {
        let mut g = self.g();
        g.calls.delete += 1;
        g.calls.ops.push(format!("delete {key}"));
        if let Some(e) = &g.fail_all {
            return Err(e.clone());
        }
        if let Some((n, e)) = g.fail_delete.take() {
            if n <= 1 {
                return Err(e);
            }
            g.fail_delete = Some((n - 1, e));
        }
        g.objs.remove(key);
        Ok(())
    }
    fn usage(&self) -> Result<Option<ProviderUsage>, BackendError> {
        let g = self.g();
        if let Some(e) = &g.fail_all {
            return Err(e.clone());
        }
        Ok(g.provider)
    }
    fn wants_prepare(&self) -> bool {
        self.g().wants_prepare
    }
    fn prepare(&self, ops: &[PlannedOp<'_>]) -> Result<(), BackendError> {
        let mut g = self.g();
        let gets = ops
            .iter()
            .filter(|o| matches!(o, PlannedOp::Get(_)))
            .count();
        let kind = match gets {
            0 => "put",
            n if n == ops.len() => "get",
            _ => "mixed",
        };
        g.calls.ops.push(format!("prepare {kind} {}", ops.len()));
        g.calls.prepare_batches.push(
            ops.iter()
                .map(|o| match o {
                    PlannedOp::Get(k) => format!("get {k}"),
                    PlannedOp::Put { key, .. } => format!("put {key}"),
                })
                .collect(),
        );
        if let Some(e) = &g.fail_all {
            return Err(e.clone());
        }
        Ok(())
    }
    fn account(&self) -> Result<Option<AccountStatus>, BackendError> {
        let g = self.g();
        if let Some(e) = &g.fail_all {
            return Err(e.clone());
        }
        Ok(g.account.clone())
    }
    fn set_level(&self, read: u32, write: u32) -> Result<LevelOutcome, BackendError> {
        let mut g = self.g();
        if let Some(e) = &g.fail_all {
            return Err(e.clone());
        }
        g.levels_set.push((read, write));
        Ok(g.level_outcome.clone().unwrap_or(LevelOutcome::Accepted))
    }
}

/// 列举时无视前缀、把全部对象都返回的后端（测试用）：模拟实现有误或被篡改的服务端。
#[cfg(test)]
pub struct ListIgnoresPrefix(pub MemBackend);

#[cfg(test)]
impl Backend for ListIgnoresPrefix {
    fn list(&self, _prefix: &str) -> Result<Vec<ObjMeta>, BackendError> {
        self.0.list("")
    }
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, BackendError> {
        self.0.get(key)
    }
    fn put(&self, key: &str, bytes: &[u8]) -> Result<(), BackendError> {
        self.0.put(key, bytes)
    }
    fn delete(&self, key: &str) -> Result<(), BackendError> {
        self.0.delete(key)
    }
}
