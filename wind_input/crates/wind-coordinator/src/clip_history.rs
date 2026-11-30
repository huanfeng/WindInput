//! 同步来的剪贴板历史（设计 docs/design/sync-clipboard.md §6）。
//!
//! 只在内存：不落盘、不写日志（正文可能是密码）。同步进程已按 id 去重过一次，这里再去重一次，
//! 是因为同步进程重启后它的去重表是空的。

/// 一条收到的剪贴板文本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipEntry {
    pub id: String,
    pub text: String,
    /// 来源设备的显示名；取不到时为 `None`。
    pub from_name: Option<String>,
    /// 收到时刻（Unix 毫秒）。
    pub ts: u64,
}

/// 定长历史，新的在前；满了丢最旧的。
#[derive(Debug)]
pub struct ClipHistory {
    cap: usize,
    /// 新的在前。
    items: Vec<ClipEntry>,
    /// 累计收下的条数（重复的不算）。候选显示到选中之间又到了新条目时，靠它算出位次偏移。
    pushed: u64,
}

impl ClipHistory {
    pub fn new(cap: usize) -> ClipHistory {
        ClipHistory {
            cap: cap.max(1),
            items: Vec::new(),
            pushed: 0,
        }
    }

    /// 收下一条；同 id 已在历史里则忽略并返回 `false`。
    pub fn push(&mut self, e: ClipEntry) -> bool {
        if self.items.iter().any(|x| x.id == e.id) {
            return false;
        }
        self.items.insert(0, e);
        self.items.truncate(self.cap);
        self.pushed += 1;
        true
    }

    /// 新的在前。
    pub fn list(&self) -> &[ClipEntry] {
        &self.items
    }

    pub fn pushed(&self) -> u64 {
        self.pushed
    }
}

/// 桌面历史上限（设计 §6）。
pub const DESKTOP_CLIP_CAP: usize = 50;

/// 协调器持有的收件历史，外加「候选显示时历史推进到哪了」。
///
/// 候选显示「第 n 条」到用户按键选中之间可能又到了新条目（账号、密码连发），按选中那一刻的位次
/// 取会上屏另一条。记下显示时的 [`ClipHistory::pushed`]，选中时把这期间新到的条数补回位次。
#[derive(Debug)]
pub(crate) struct ReceivedClips {
    history: ClipHistory,
    shown_at: Option<u64>,
}

impl Default for ReceivedClips {
    fn default() -> Self {
        ReceivedClips {
            history: ClipHistory::new(DESKTOP_CLIP_CAP),
            shown_at: None,
        }
    }
}

impl ReceivedClips {
    pub(crate) fn push(&mut self, e: ClipEntry) -> bool {
        self.history.push(e)
    }

    #[cfg(test)]
    pub(crate) fn history(&self) -> &ClipHistory {
        &self.history
    }

    fn nth(&self, idx: Option<usize>) -> Option<(String, String)> {
        let e = self.history.list().get(idx?)?;
        Some((e.from_name.clone().unwrap_or_default(), e.text.clone()))
    }

    /// 候选显示用：第 n 条（1 起，新的在前），并记下此刻的历史位置。
    pub(crate) fn for_display(&mut self, n: i64) -> Option<(String, String)> {
        self.shown_at = Some(self.history.pushed());
        self.nth(usize::try_from(n).ok().and_then(|n| n.checked_sub(1)))
    }

    /// 上屏用：显示时的第 n 条。
    pub(crate) fn for_commit(&self, n: i64) -> Option<(String, String)> {
        let since = self
            .shown_at
            .map_or(0, |at| self.history.pushed().saturating_sub(at));
        let idx = usize::try_from(n)
            .ok()
            .and_then(|n| n.checked_sub(1))
            .and_then(|i| i.checked_add(usize::try_from(since).ok()?));
        self.nth(idx)
    }
}

impl crate::coordinator::Coordinator {
    /// 收下一条同步来的剪贴板（只进内存；是否写系统剪贴板由同步进程按 `clip.auto_write` 决定）。
    /// 同 id 已收过返回 `false`。
    pub fn push_received_clip(&self, e: ClipEntry) -> bool {
        self.received_clips
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(e)
    }

    /// 短语 display 侧的 `sync.clip*`：只读内存。
    pub(crate) fn sync_clip_for_display(&self, n: i64) -> Option<(String, String)> {
        self.received_clips
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .for_display(n)
    }

    /// 命令执行侧的 `sync.clip*`：取显示时的那一条。
    pub(crate) fn sync_clip_for_commit(&self, n: i64) -> Option<(String, String)> {
        self.received_clips
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .for_commit(n)
    }
}

#[cfg(test)]
#[path = "clip_history_tests.rs"]
mod tests;
