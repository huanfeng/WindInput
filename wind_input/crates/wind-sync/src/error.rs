use crate::backend::BackendError;
use crate::crypto::CryptoError;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SyncError {
    #[error("后端: {0}")]
    Backend(#[from] BackendError),
    #[error("加密: {0}")]
    Crypto(#[from] CryptoError),
    #[error("本地存储: {0}")]
    Local(String),
    #[error("远端未初始化")]
    NotInitialized,
    #[error("远端已初始化")]
    AlreadyInitialized,
    #[error("同步已停止，等待用户处理: {0}")]
    Halted(String),
    #[error("另一台设备在使用相同设备号（{0}），请给本机改号")]
    DeviceIdConflict(String),
    /// 远端格式级别高于本机（docs/design/sync-format-compat.md §4）：等用户更新程序，不算失败。
    #[error("{0}")]
    NeedsUpdate(String),
}

/// 读到更高版本写出的对象时的提示。
pub const UPDATE_REQUIRED: &str = "同步数据来自更新的版本，请把清风输入法更新到最新版本";
/// 远端 `read_level` 高于本机。
pub const UPDATE_TO_READ: &str = "远端同步库已被新版本升级，请把清风输入法更新到最新版本后继续同步";
/// 远端 `write_level` 高于本机：只拉取。
pub const UPDATE_TO_WRITE: &str =
    "只能接收其他设备的改动；把清风输入法更新到最新版本后才能上传本机改动";

/// 大批量删除护栏触发时 `Halted` 消息的固定前缀（apps 侧据此识别并提示用户确认）。
pub const MASS_DELETION_PREFIX: &str = "检测到大批量删除";

impl SyncError {
    /// 大批量删除护栏：本轮要发布 `count` 个删除，而已同步文件共 `total` 个。
    /// 归入 `Halted`（需用户确认；确认后清除停止态并以 `allow_mass_delete` 重跑）。
    pub fn mass_deletion(count: usize, total: usize) -> Self {
        SyncError::Halted(format!(
            "{MASS_DELETION_PREFIX}：本次将删除 {count} 个文件（已同步共 {total} 个），\
             请确认本机用户目录完好后再继续"
        ))
    }

    /// 需要更新程序才能继续：远端级别过高、对象版本不认识、官方服务判定版本过旧。
    pub fn is_update_required(&self) -> bool {
        matches!(
            self,
            SyncError::NeedsUpdate(_)
                | SyncError::Crypto(CryptoError::TooNew)
                | SyncError::Backend(BackendError::ClientOutdated(_))
        )
    }

    pub fn is_mass_deletion(&self) -> bool {
        matches!(self, SyncError::Halted(m) if m.starts_with(MASS_DELETION_PREFIX))
    }

    /// 是否值得自动退避重试。认证失败、同步密钥错误、远端格式不认识都要等用户处理。
    pub fn retryable(&self) -> bool {
        match self {
            SyncError::Backend(e) => e.retryable(),
            SyncError::Local(_) => true,
            _ => false,
        }
    }
}
