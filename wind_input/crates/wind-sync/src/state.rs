//! 本机同步状态（可序列化；持久化由 S4 负责）与重试退避。

use crate::backend::BackendError;
use crate::error::SyncError;
use crate::manifest::{Entry, Manifest};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const BACKOFF_BASE_SECS: u64 = 30;
pub const BACKOFF_MAX_SECS: u64 = 30 * 60;

/// 失败 n 次（n ≥ 1）后的等待秒数：30s 起倍增，上限 30min。
pub fn backoff_secs(failures: u32) -> u64 {
    let shift = failures.saturating_sub(1).min(16);
    (BACKOFF_BASE_SECS << shift).min(BACKOFF_MAX_SECS)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetryState {
    pub failures: u32,
    /// 下次允许自动重试的 unix 秒。
    pub next_at: u64,
    /// 不可自动恢复的错误（认证/同步密钥/格式）：停在这里等用户处理。
    pub halted: Option<String>,
    pub last_error: Option<String>,
}

impl RetryState {
    pub fn record_failure(&mut self, err: &SyncError, now: u64) {
        // 等用户更新程序：不计失败、不退避、不停止，每轮照常检查，更新后自动恢复
        if err.is_update_required() {
            self.last_error = Some(err.to_string());
            return;
        }
        self.failures = self.failures.saturating_add(1);
        self.last_error = Some(err.to_string());
        if matches!(err, SyncError::Backend(BackendError::Quota(_))) {
            self.next_at = now + BACKOFF_MAX_SECS;
        } else if err.retryable() {
            self.next_at = now + backoff_secs(self.failures);
        } else {
            self.halted = Some(err.to_string());
        }
    }
    pub fn record_success(&mut self) {
        *self = RetryState::default();
    }
    /// 用户处理完（改了凭据/同步密钥）后解除停止态。
    pub fn clear_halt(&mut self) {
        self.halted = None;
        self.next_at = 0;
    }
    pub fn due(&self, now: u64) -> bool {
        self.halted.is_none() && now >= self.next_at
    }
}

/// 待删的旧设备号与本机以它发布的最后一份清单的 nonce（删前据此核对号没有被别处接着用）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetiredId {
    pub id: String,
    pub nonce: String,
    /// 本机以它发布的最后一代清单（旧号清单被删到比它还小，说明是本机删了一半）。
    #[serde(default)]
    pub gen_: u64,
}

/// 设备号派生自哪里（新建状态时记下）。决定名册里有同号设备时能否默认「恢复为它」。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdSource {
    /// 未知（旧状态）：按不唯一处理。
    #[default]
    Unknown,
    /// 用户在同步设置里起的名字。
    Name,
    /// 宿主给的系统设备名（安卓 `DEVICE_NAME`，常是出厂的型号名）。
    DeviceName,
    /// 主机名。
    Host,
    /// 型号：同型号设备必然同号。
    Model,
    /// 随机码，或取不到名字时的兜底名（如安卓的「Android 设备」）。
    Random,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncState {
    /// 同步专用的随机设备号（进远端键，字母数字）。
    pub device: String,
    #[serde(default)]
    pub lamport: u64,
    /// 本设备最近一次写出的清单代数。
    #[serde(default)]
    pub gen_: u64,
    /// 本设备最近一份已提交清单的 nonce。
    #[serde(default)]
    pub last_nonce: String,
    /// 路径 → 上次同步后的条目（含删除标记）。
    #[serde(default)]
    pub files: BTreeMap<String, Entry>,
    /// 其它设备清单的缓存（按 gen 判断是否需重新下载）。
    #[serde(default)]
    pub remote_cache: BTreeMap<String, Manifest>,
    /// 最近一次已发布清单内容的摘要，用来跳过无变化的清单写入。
    #[serde(default)]
    pub published_digest: String,
    /// 尚未确认传完的路径（待传队列；失败后供状态展示，重跑时由扫描重新得出）。
    #[serde(default)]
    pub pending: Vec<String>,
    #[serde(default)]
    pub retry: RetryState,
    /// 最近一次成功同步的 unix 秒（由同步进程维护，供状态展示）。
    #[serde(default)]
    pub last_ok: Option<u64>,
    /// 所在设备组号；空表示尚未确定（调用方按默认处理）。
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub group_name: String,
    #[serde(default)]
    pub group_name_at: u64,
    /// 用户已确认设备号与组（首次启用向导走完）。
    #[serde(default)]
    pub identity_confirmed: bool,
    /// 改号后待从远端删除的旧设备号。
    #[serde(default)]
    pub retired_ids: Vec<RetiredId>,
    /// 设备号的来源；换库重建状态时沿用。
    #[serde(default)]
    pub id_source: IdSource,
    /// 上一轮因云端空间已满失败；下一轮开始先做紧回收。
    #[serde(default)]
    pub quota_hit: bool,
}

impl SyncState {
    pub fn new(device: impl Into<String>) -> Self {
        SyncState {
            device: device.into(),
            lamport: 0,
            gen_: 0,
            last_nonce: String::new(),
            files: BTreeMap::new(),
            remote_cache: BTreeMap::new(),
            published_digest: String::new(),
            pending: Vec::new(),
            retry: RetryState::default(),
            last_ok: None,
            group: String::new(),
            group_name: String::new(),
            group_name_at: 0,
            identity_confirmed: false,
            retired_ids: Vec::new(),
            id_source: IdSource::Unknown,
            quota_hit: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_and_caps() {
        assert_eq!(backoff_secs(1), 30);
        assert_eq!(backoff_secs(2), 60);
        assert_eq!(backoff_secs(3), 120);
        assert_eq!(backoff_secs(7), 1800);
        assert_eq!(backoff_secs(500), 1800);
    }

    #[test]
    fn halting_errors_do_not_retry() {
        let mut r = RetryState::default();
        r.record_failure(
            &SyncError::Backend(BackendError::Transient("x".into())),
            100,
        );
        assert_eq!(r.next_at, 130);
        assert!(r.halted.is_none() && !r.due(129) && r.due(130));
        r.record_failure(&SyncError::Backend(BackendError::Auth("x".into())), 200);
        assert!(r.halted.is_some() && !r.due(u64::MAX));
        r.clear_halt();
        assert!(r.due(0));
        r.record_success();
        assert_eq!(r, RetryState::default());
    }

    #[test]
    fn quota_failure_waits_max_backoff() {
        use crate::backend::QuotaReason;
        let mut r = RetryState::default();
        r.record_failure(
            &SyncError::Backend(BackendError::Quota(QuotaReason::Full)),
            100,
        );
        assert_eq!(r.next_at, 100 + BACKOFF_MAX_SECS);
        assert!(r.halted.is_none());
    }

    #[test]
    fn state_serde_roundtrip() {
        let mut s = SyncState::new("abc");
        s.lamport = 3;
        let j = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<SyncState>(&j).unwrap(), s);
    }
}
