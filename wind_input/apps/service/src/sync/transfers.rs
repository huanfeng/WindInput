//! 互传的当前与最近项目（只在内存里）：由同步进程的 `Transfer*` 事件拼出，随 `sync.status` 的
//! `transfers` 字段给设置端；只在 [`wind_sync_ipc::ANY_FILE`] 开启时维护。
//! 历史记录以同步进程的传输记录（`transfer_list`）为准，这里只管界面要实时看的那部分。

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use wind_sync_ipc::{Direction, FromSync, TransferState};

/// 最多保留的条目数。
pub(super) const KEEP_MAX: usize = 50;
/// 已结束的条目保留这么久。
pub(super) const KEEP_ENDED_FOR: Duration = Duration::from_secs(60 * 60);
/// 进度引起的广播至多这么久一次（状态变化不节流）。
pub(super) const PROGRESS_EMIT_EVERY: Duration = Duration::from_secs(1);
/// 记住已提示过的 id 数（同一 id 只提示、拉起一次）。
pub(super) const PROMPTED_MAX: usize = 256;
/// 拉起确认小窗：全局两次之间至少隔这么久。
pub(super) const LAUNCH_GAP: Duration = Duration::from_secs(5);
/// 拉起确认小窗：同一对端在这段时间里至多 [`LAUNCH_PEER_MAX`] 次。
pub(super) const LAUNCH_PEER_WINDOW: Duration = Duration::from_secs(60);
pub(super) const LAUNCH_PEER_MAX: usize = 3;
/// 同步进程退出时仍未结束的条目的原因。
pub(super) const SYNC_EXITED: &str = "同步进程已退出";

/// 设置端看到的一项。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TransferItem {
    pub id: String,
    /// 清洗后的文件名。
    pub name: String,
    pub size: u64,
    /// 对端设备名。
    pub peer: String,
    pub dir: Direction,
    pub state: TransferState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// 已收发的字节数。
    pub done: u64,
    /// 待确认的作废时刻（毫秒时间戳）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<u64>,
    /// 可执行类文件。
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub risky: bool,
}

struct Entry {
    item: TransferItem,
    /// 报来这一项的同步进程代次：该进程退出时仍未结束的记为失败。
    epoch: u64,
    ended: Option<Instant>,
}

fn is_ended(s: TransferState) -> bool {
    !matches!(s, TransferState::Pending | TransferState::Active)
}

#[derive(Default)]
pub(super) struct TransferBoard {
    /// 最近在前（按第一次见到的先后）。
    entries: Vec<Entry>,
    /// 拉起确认小窗的限频。
    pub(super) launches: LaunchLimiter,
    prompted: VecDeque<String>,
    progress_emitted: Option<Instant>,
}

impl TransferBoard {
    /// 吸收一条事件，回是否要立即广播。非 `Transfer*` 的事件不理。
    pub(super) fn apply(&mut self, epoch: u64, msg: &FromSync, now: Instant) -> bool {
        self.prune(now);
        match msg {
            FromSync::TransferPending {
                id,
                from_name,
                name,
                size,
                expires_at_ms,
                risky,
                ..
            } => {
                let e = self.upsert(id, epoch);
                e.item.name = name.clone();
                e.item.size = *size;
                e.item.peer = from_name.clone();
                e.item.dir = Direction::In;
                e.item.state = TransferState::Pending;
                e.item.expires_at_ms = Some(*expires_at_ms);
                e.item.risky = *risky;
                e.ended = None;
                self.trim();
                true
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
                let e = self.upsert(id, epoch);
                e.item.name = name.clone();
                e.item.size = *size;
                e.item.peer = peer.clone();
                e.item.dir = *dir;
                e.item.state = *state;
                e.item.reason = reason.clone();
                if *state != TransferState::Pending {
                    e.item.expires_at_ms = None;
                }
                if *state == TransferState::Done {
                    e.item.done = *size;
                }
                e.ended = is_ended(*state).then_some(e.ended.unwrap_or(now));
                self.trim();
                true
            }
            FromSync::TransferProgress { id, done, .. } => {
                let Some(e) = self
                    .entries
                    .iter_mut()
                    .find(|e| e.item.id == *id && e.ended.is_none())
                else {
                    return false;
                };
                e.item.done = *done;
                e.epoch = epoch;
                let due = self
                    .progress_emitted
                    .is_none_or(|t| now.saturating_duration_since(t) >= PROGRESS_EMIT_EVERY);
                if due {
                    self.progress_emitted = Some(now);
                }
                due
            }
            _ => false,
        }
    }

    /// 这一代同步进程报来的项里还有没结束的。
    pub(super) fn has_open(&self, epoch: u64) -> bool {
        self.entries
            .iter()
            .any(|e| e.epoch == epoch && e.ended.is_none())
    }

    /// 同步进程退出：它报来的、还没结束的项，记录文件里已有结局的（`recorded`，见
    /// [`recorded_states`]）按记录收尾——结局事件可能没来得及送到；其余记为失败。回是否有改动。
    pub(super) fn close_epoch(
        &mut self,
        epoch: u64,
        now: Instant,
        recorded: &HashMap<String, TransferState>,
    ) -> bool {
        let mut changed = false;
        for e in self
            .entries
            .iter_mut()
            .filter(|e| e.epoch == epoch && e.ended.is_none())
        {
            match recorded.get(&e.item.id).copied().filter(|s| is_ended(*s)) {
                Some(s) => {
                    e.item.state = s;
                    e.item.reason = None;
                    if s == TransferState::Done {
                        e.item.done = e.item.size;
                    }
                }
                None => {
                    e.item.state = TransferState::Failed;
                    e.item.reason = Some(SYNC_EXITED.into());
                }
            }
            e.item.expires_at_ms = None;
            e.ended = Some(now);
            changed = true;
        }
        changed
    }

    /// 设置端清除了已结束的记录：列表里已结束的也一并去掉（否则保留期内又会列出）。回是否有改动。
    pub(super) fn clear_ended(&mut self) -> bool {
        let n = self.entries.len();
        self.entries.retain(|e| e.ended.is_none());
        self.entries.len() != n
    }

    /// 当前列表（最近在前），已结束满 [`KEEP_ENDED_FOR`] 的不列。
    pub(super) fn items(&self, now: Instant) -> Vec<TransferItem> {
        self.entries
            .iter()
            .filter(|e| !expired(e, now))
            .map(|e| e.item.clone())
            .collect()
    }

    /// 第一次为这个 id 提示时回真。
    pub(super) fn first_prompt(&mut self, id: &str) -> bool {
        if self.prompted.iter().any(|p| p == id) {
            return false;
        }
        if self.prompted.len() >= PROMPTED_MAX {
            self.prompted.pop_front();
        }
        self.prompted.push_back(id.to_string());
        true
    }

    fn upsert(&mut self, id: &str, epoch: u64) -> &mut Entry {
        let i = match self.entries.iter().position(|e| e.item.id == id) {
            Some(i) => i,
            None => {
                self.entries.insert(
                    0,
                    Entry {
                        item: TransferItem {
                            id: id.to_string(),
                            name: String::new(),
                            size: 0,
                            peer: String::new(),
                            dir: Direction::In,
                            state: TransferState::Pending,
                            reason: None,
                            done: 0,
                            expires_at_ms: None,
                            risky: false,
                        },
                        epoch,
                        ended: None,
                    },
                );
                0
            }
        };
        let e = &mut self.entries[i];
        e.epoch = epoch;
        e.item.reason = None;
        e
    }

    fn prune(&mut self, now: Instant) {
        self.entries.retain(|e| !expired(e, now));
    }

    /// 超出上限：先挤掉最老的已结束项，都没结束时挤最老的。
    fn trim(&mut self) {
        while self.entries.len() > KEEP_MAX {
            let i = self
                .entries
                .iter()
                .rposition(|e| e.ended.is_some())
                .unwrap_or(self.entries.len() - 1);
            self.entries.remove(i);
        }
    }
}

/// 记录文件里每个 id 的末行状态；读不到为空，坏行跳过。
pub(super) fn recorded_states(path: &Path) -> HashMap<String, TransferState> {
    #[derive(Deserialize)]
    struct Line {
        id: String,
        state: TransferState,
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        return HashMap::new();
    };
    text.lines()
        .filter_map(|l| serde_json::from_str::<Line>(l).ok())
        .map(|l| (l.id, l.state))
        .collect()
}

fn expired(e: &Entry, now: Instant) -> bool {
    e.ended
        .is_some_and(|t| now.saturating_duration_since(t) >= KEEP_ENDED_FOR)
}

/// 拉起确认小窗的限频（按 id 去重之外）：全局两次之间至少隔 [`LAUNCH_GAP`]，同一对端
/// [`LAUNCH_PEER_WINDOW`] 内至多 [`LAUNCH_PEER_MAX`] 次。超出的只提示、不拉起。
#[derive(Default)]
pub(super) struct LaunchLimiter {
    last: Option<Instant>,
    /// 最近的拉起：（对端, 时刻），旧的在前。
    recent: VecDeque<(String, Instant)>,
}

impl LaunchLimiter {
    /// 这次能否拉起；能则记下。
    pub(super) fn allow(&mut self, peer: &str, now: Instant) -> bool {
        while self
            .recent
            .front()
            .is_some_and(|(_, t)| now.saturating_duration_since(*t) >= LAUNCH_PEER_WINDOW)
        {
            self.recent.pop_front();
        }
        if self
            .last
            .is_some_and(|t| now.saturating_duration_since(t) < LAUNCH_GAP)
        {
            return false;
        }
        if self.recent.iter().filter(|(p, _)| p == peer).count() >= LAUNCH_PEER_MAX {
            return false;
        }
        self.last = Some(now);
        self.recent.push_back((peer.to_string(), now));
        true
    }
}

/// 收到待确认时做什么。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct PendingAction {
    /// 弹系统提示（不看提示设置：要用户决定的事必须让人看到）。
    pub toast: bool,
    /// 拉起设置端确认小窗 `--transfer <id>`。
    pub launch: bool,
}

/// `any_file`：开关；`first`：这个 id 第一次提示。id 不能安全放进命令行时只提示不拉起。
pub(super) fn pending_action(any_file: bool, first: bool, id: &str) -> PendingAction {
    if !any_file || !first {
        return PendingAction::default();
    }
    PendingAction {
        toast: true,
        launch: wind_sync_ipc::transfer_id_is_plain(id),
    }
}

#[cfg(test)]
#[path = "transfers_tests.rs"]
mod tests;
