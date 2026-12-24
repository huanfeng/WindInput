//! 应用规则初始状态（compat.toml `initial_mode` / `initial_punct`）的两份记忆：
//!
//! 1. `initial_timing = "first_entry"`：规则只在该进程启动后第一次切入时套用，之后切回来恢复
//!    离开前的状态。记忆按「进程实例 + 命中的窗口规则」存，进程重启即失效。
//! 2. 进入标点规则之前的标点态：离开时还原，免得规则设的标点留给下一个应用。
//!
//! 只记规则管着的那几项：规则没写 `initial_mode` 的应用，中英态仍走原来的全局 / 按应用逻辑。
//!
//! 锁：本模块的锁都是叶子锁，持有期间不取任何别的锁（调用方可以正持着 `state`）。
//! `get_current_mode`（DLL 同步阻塞路径）会走到这里，只许查表，不许查询进程。

use super::*;
use wind_config::app_compat::{AppCompatRule, InitialMode, InitialTiming, RuleId};

/// 规则写的初始值。记忆只对写下它时的规则有效：用户改了规则，下次切入按新规则重新套用。
type RuleValues = (Option<InitialMode>, Option<InitialMode>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SavedEntry {
    rule: RuleValues,
    pub(crate) chinese_mode: bool,
    pub(crate) chinese_punct: bool,
}

#[derive(Default)]
pub(crate) struct EntryState {
    saved: Mutex<HashMap<(u32, Vec<RuleId>), SavedEntry>>,
    /// pid → 进程启动时间，新连接时记下。对不上说明 pid 已换了进程。
    #[cfg(any(windows, test))]
    starts: Mutex<HashMap<u32, u64>>,
    /// 进入标点规则之前的标点态；不在标点规则应用里时为 `None`。
    punct_before_rule: Mutex<Option<bool>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn rule_values(rule: &AppCompatRule) -> RuleValues {
    (rule.initial_mode, rule.initial_punct)
}

/// 该规则是否要记住离开前的状态。
fn remembers(rule: &AppCompatRule) -> bool {
    rule.initial_timing == Some(InitialTiming::FirstEntry) && rule_values(rule) != (None, None)
}

impl EntryState {
    /// 该进程在这组规则下记住的状态；规则不要求记、没记过、或规则值已改都返回 `None`。
    pub(crate) fn get(
        &self,
        pid: u32,
        windows: &[RuleId],
        rule: Option<&AppCompatRule>,
    ) -> Option<SavedEntry> {
        let rule = rule.filter(|r| pid != 0 && remembers(r))?;
        lock(&self.saved)
            .get(&(pid, windows.to_vec()))
            .filter(|s| s.rule == rule_values(rule))
            .copied()
    }

    /// 记下该进程的当前状态；规则不要求记时改为删除旧记录。
    pub(crate) fn put(
        &self,
        pid: u32,
        windows: Vec<RuleId>,
        rule: Option<&AppCompatRule>,
        (chinese_mode, chinese_punct): (bool, bool),
    ) {
        if pid == 0 {
            return;
        }
        let mut saved = lock(&self.saved);
        match rule.filter(|r| remembers(r)) {
            Some(r) => {
                saved.insert(
                    (pid, windows),
                    SavedEntry {
                        rule: rule_values(r),
                        chinese_mode,
                        chinese_punct,
                    },
                );
            }
            None => {
                saved.remove(&(pid, windows));
            }
        }
    }

    /// 用户手动切换后更新已有记录；没有记录的进程不新建。
    fn update(&self, pid: u32, windows: Vec<RuleId>, (chinese_mode, chinese_punct): (bool, bool)) {
        if let Some(s) = lock(&self.saved).get_mut(&(pid, windows)) {
            s.chinese_mode = chinese_mode;
            s.chinese_punct = chinese_punct;
        }
    }

    pub(crate) fn forget_pid(&self, pid: u32) {
        lock(&self.saved).retain(|(p, _), _| *p != pid);
    }

    /// 新连接到来时核对进程身份：同一个 pid 换了启动时间 = 软件重启过，旧记忆作废。
    /// 只比进程名认不出「同一个软件重启后恰好拿到同一个 pid」。取不到启动时间时不动。
    #[cfg(any(windows, test))]
    pub(crate) fn note_process_start(&self, pid: u32, start: Option<u64>) {
        let Some(start) = start else { return };
        if lock(&self.starts)
            .insert(pid, start)
            .is_some_and(|old| old != start)
        {
            self.forget_pid(pid);
        }
    }

    /// 进入标点规则：记下进来之前的标点态。连续进入多个标点规则应用时只认最初那个。
    pub(crate) fn enter_punct_rule(&self, before: bool) {
        lock(&self.punct_before_rule).get_or_insert(before);
    }

    /// 离开标点规则：取出进来之前的标点态。
    pub(crate) fn leave_punct_rule(&self) -> Option<bool> {
        lock(&self.punct_before_rule).take()
    }
}

impl Coordinator {
    /// 用户手动切了中英 / 标点：同步进当前应用的记忆。必须在释放 `state` 锁后调用。
    pub(crate) fn note_entry_toggle(&self, now: (bool, bool)) {
        let (pid, windows) = {
            let m = self.mode_scope.lock().unwrap_or_else(|e| e.into_inner());
            (m.pid, m.entry_windows.clone())
        };
        self.entry_state.update(pid, windows, now);
    }

    /// 当前应用的初始状态规则刚被改过（右键菜单）且已立即生效：记忆按新规则重新开始。
    pub(crate) fn restart_entry_memory(&self, name: &str, win: &FocusWindow) {
        let pid = self
            .mode_scope
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pid;
        let now = {
            let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (s.chinese_mode, s.chinese_punct)
        };
        let resolved = self.resolve_compat(name, win);
        self.entry_state.forget_pid(pid);
        self.entry_state.put(
            pid,
            entry_window_key(&resolved),
            resolved.rule.as_ref(),
            now,
        );
    }
}

#[cfg(test)]
#[path = "entry_state_tests.rs"]
mod tests;
