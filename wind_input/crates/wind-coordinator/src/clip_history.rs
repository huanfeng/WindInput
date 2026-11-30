//! 同步来的剪贴板历史（设计 docs/design/sync-clipboard.md §6）。
//!
//! 只在内存：不落盘、不写日志（正文可能是密码），`Debug` 也不打正文。同步进程已按 id 去重过一次，
//! 这里再去重一次，是因为同步进程重启后它的去重表是空的。

/// 一条收到的剪贴板文本。
#[derive(Clone, PartialEq, Eq)]
pub struct ClipEntry {
    pub id: String,
    pub text: String,
    /// 来源设备的显示名；取不到时为 `None`。
    pub from_name: Option<String>,
    /// 收到时刻（Unix 毫秒）。
    pub ts: u64,
}

impl std::fmt::Debug for ClipEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClipEntry")
            .field("id", &self.id)
            .field("len", &self.text.len())
            .field("from_name", &self.from_name)
            .field("ts", &self.ts)
            .finish()
    }
}

/// 定长历史，新的在前；满了丢最旧的。
pub struct ClipHistory {
    cap: usize,
    /// 新的在前。
    items: Vec<ClipEntry>,
}

impl std::fmt::Debug for ClipHistory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClipHistory")
            .field("cap", &self.cap)
            .field("items", &self.items)
            .finish()
    }
}

impl ClipHistory {
    pub fn new(cap: usize) -> ClipHistory {
        ClipHistory {
            cap: cap.max(1),
            items: Vec::new(),
        }
    }

    /// 收下一条；同 id 已在历史里则忽略并返回 `false`。
    pub fn push(&mut self, e: ClipEntry) -> bool {
        if self.items.iter().any(|x| x.id == e.id) {
            return false;
        }
        self.items.insert(0, e);
        self.items.truncate(self.cap);
        true
    }

    /// 新的在前。
    pub fn list(&self) -> &[ClipEntry] {
        &self.items
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }
}

/// 桌面历史上限（设计 §6）。
pub const DESKTOP_CLIP_CAP: usize = 50;

/// 某次候选构建显示时的历史快照：哪个编码下显示的、当时由新到旧是哪些 id。
#[derive(Debug)]
struct Shown {
    input: String,
    ids: Vec<String>,
}

/// 协调器持有的收件历史，外加最近一次候选构建显示时的快照。
///
/// 候选显示「第 n 条」到用户按键选中之间可能又到了新条目（账号、密码连发），按选中那一刻的位次
/// 取会上屏另一条。故显示时记下当时的 id 序列，同一编码下选中时按 id 取；取不到（已被挤出）就为空。
/// 不经显示的执行（热键、菜单、别的码上的命令）编码对不上，按当前位次取，不拿旧快照。
#[derive(Debug)]
pub(crate) struct ReceivedClips {
    history: ClipHistory,
    shown: Option<Shown>,
}

impl Default for ReceivedClips {
    fn default() -> Self {
        ReceivedClips {
            history: ClipHistory::new(DESKTOP_CLIP_CAP),
            shown: None,
        }
    }
}

fn index_of(n: i64) -> Option<usize> {
    usize::try_from(n).ok()?.checked_sub(1)
}

impl ReceivedClips {
    pub(crate) fn push(&mut self, e: ClipEntry) -> bool {
        self.history.push(e)
    }

    pub(crate) fn clear(&mut self) {
        self.history.clear();
        self.shown = None;
    }

    #[cfg(test)]
    pub(crate) fn history(&self) -> &ClipHistory {
        &self.history
    }

    /// 新一轮候选构建：作废上一轮的快照。
    pub(crate) fn begin_build(&mut self) {
        self.shown = None;
    }

    fn pair(e: &ClipEntry) -> (String, String) {
        (e.from_name.clone().unwrap_or_default(), e.text.clone())
    }

    fn by_id(&self, id: &str) -> Option<(String, String)> {
        self.history
            .list()
            .iter()
            .find(|e| e.id == id)
            .map(Self::pair)
    }

    /// 候选显示用：第 n 条（1 起，新的在前）。本轮构建在该编码下第一次问时取快照，之后都按快照答。
    pub(crate) fn for_display(&mut self, input: &str, n: i64) -> Option<(String, String)> {
        if self.shown.as_ref().is_none_or(|s| s.input != input) {
            self.shown = Some(Shown {
                input: input.to_string(),
                ids: self.history.list().iter().map(|e| e.id.clone()).collect(),
            });
        }
        let id = self.shown.as_ref()?.ids.get(index_of(n)?)?.clone();
        self.by_id(&id)
    }

    /// 上屏用：同一编码下显示过就取显示时的那一条，否则按当前位次。
    pub(crate) fn for_commit(&self, input: &str, n: i64) -> Option<(String, String)> {
        let i = index_of(n)?;
        match &self.shown {
            Some(s) if s.input == input => self.by_id(s.ids.get(i)?),
            _ => self.history.list().get(i).map(Self::pair),
        }
    }
}

impl crate::coordinator::Coordinator {
    /// 收下一条同步来的剪贴板（只进内存；是否写系统剪贴板由同步进程按 `clip.auto_write` 决定）。
    /// 同 id 已收过返回 `false`。
    pub fn push_received_clip(&self, e: ClipEntry) -> bool {
        self.received_clips_lock().push(e)
    }

    /// 剪贴板同步关掉时清空内存历史。
    pub fn clear_received_clips(&self) {
        self.received_clips_lock().clear();
    }

    fn received_clips_lock(&self) -> std::sync::MutexGuard<'_, ReceivedClips> {
        self.received_clips
            .lock()
            .unwrap_or_else(|p| p.into_inner())
    }

    /// 每轮候选构建开头调用，见 [`ReceivedClips::begin_build`]。
    pub(crate) fn begin_received_clips_build(&self) {
        self.received_clips_lock().begin_build();
    }

    /// 短语 display 侧的 `sync.clip*`：只读内存。
    pub(crate) fn sync_clip_for_display(&self, input: &str, n: i64) -> Option<(String, String)> {
        self.received_clips_lock().for_display(input, n)
    }

    /// 命令执行侧的 `sync.clip*`：取显示时的那一条。
    pub(crate) fn sync_clip_for_commit(&self, input: &str, n: i64) -> Option<(String, String)> {
        self.received_clips_lock().for_commit(input, n)
    }
}

#[cfg(test)]
#[path = "clip_history_tests.rs"]
mod tests;
