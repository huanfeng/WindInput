//! 跨引擎重建保留的剪贴板文本状态（设计 docs/design/sync-clipboard.md §4、§5.3）：
//!
//! - **待补发队列**：最近 [`MAX_ITEMS`] 条、[`TTL`] 内的本机复制，每条记下已确认收到的设备。
//!   对端上线（发现到它的剪贴板服务）时，发送线程把它还没确认的按序补发；接收方按 id 去重。
//! - **发送过滤**：上一次发出的内容、最近收到 / 写入系统剪贴板的指纹（防回弹）。
//! - **去重**：最近收到的 id。
//!
//! 由 Runner 持有（每进程一份），注入每次建起的引擎：移动端键盘收起即停引擎，此时的复制也排进来，
//! 引擎下次启动、发现到同圈设备时发出。只在内存；密码管理器标记的内容从不进队列。

use std::collections::{HashSet, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use wind_lan::ClipItem;

use super::engine::{RECENT_IDS, new_id, now_ms};
#[cfg(test)]
use super::filter::MAX_TEXT;
use super::filter::{self, CopyFlags};
use crate::local::lock;

/// 待补发至多留这么多条。
pub const MAX_ITEMS: usize = 10;
/// 待补发留多久。
pub const TTL: Duration = Duration::from_secs(10 * 60);
/// 防回弹记住的最近收到 / 写入条数：几条接近同时到达、先后写入剪贴板时都要挡住。
const RECENT_WRITES: usize = 8;

struct Entry {
    item: ClipItem,
    at: Instant,
    /// 已回 Ack 的设备号。
    acked: HashSet<String>,
}

#[derive(Default)]
struct Inner {
    items: VecDeque<Entry>,
    /// 最近收到或写入系统剪贴板的内容指纹：监听随后报上来同一内容时不发回。
    echo: VecDeque<u64>,
    /// 上一次发出的内容；收到别处的内容后清掉（剪贴板已被换过，再复制同文是新的一次）。
    last_sent: Option<String>,
    recent: VecDeque<String>,
    seen: HashSet<String>,
}

impl Inner {
    fn purge(&mut self, now: Instant) {
        self.items
            .retain(|e| now.saturating_duration_since(e.at) < TTL);
    }
}

#[derive(Default)]
pub struct ClipBacklog(Mutex<Inner>, AtomicBool);

impl ClipBacklog {
    /// 第一次调用回真，之后都回假：撞号提示每进程只给一次（跨引擎重建）。
    pub fn note_conflict(&self) -> bool {
        !self.1.swap(true, Ordering::SeqCst)
    }

    /// 排进一条要发的本机复制（已过滤）。满了丢最旧的，顺带清掉过期的。
    pub fn push(&self, item: ClipItem, now: Instant) {
        let mut g = lock(&self.0);
        g.purge(now);
        g.last_sent = Some(item.text.clone());
        g.items.push_back(Entry {
            item,
            at: now,
            acked: HashSet::new(),
        });
        while g.items.len() > MAX_ITEMS {
            g.items.pop_front();
        }
    }

    /// 本机复制过一遍发送过滤；该发就生成条目排进队列，回真。
    /// 引擎运行与否都走这里（移动端键盘收起时引擎停着，复制照样排进来）。
    pub fn queue_local(&self, dev: &str, text: &str, flags: CopyFlags, now: Instant) -> bool {
        let h = filter::text_hash(text);
        {
            let mut g = lock(&self.0);
            let echo = g.echo.contains(&h);
            if !echo {
                // 本机复制了不在其中的内容：剪贴板已不再是收到的那些
                g.echo.clear();
            }
            if !filter::should_send(text, flags, g.last_sent.as_deref(), echo.then_some(h)) {
                return false;
            }
        }
        let ts = now_ms();
        self.push(
            ClipItem {
                id: new_id(dev, ts),
                from: dev.to_string(),
                ts,
                text: text.to_string(),
            },
            now,
        );
        true
    }

    /// `peer` 还没确认收到的条目，按复制顺序。来源不是本机当前设备号 `own` 的（换号前排的）不给：
    /// 对端按来源与通道身份不符拒收，会堵住后面的条目。
    pub fn pending_for(&self, peer: &str, own: &str, now: Instant) -> Vec<ClipItem> {
        let mut g = lock(&self.0);
        g.purge(now);
        g.items
            .iter()
            .filter(|e| e.item.from == own && !e.acked.contains(peer))
            .map(|e| e.item.clone())
            .collect()
    }

    pub fn ack(&self, id: &str, peer: &str) {
        if let Some(e) = lock(&self.0).items.iter_mut().find(|e| e.item.id == id) {
            e.acked.insert(peer.to_string());
        }
    }

    /// 队列里有这个 id（本机发出的）。
    pub fn contains(&self, id: &str) -> bool {
        lock(&self.0).items.iter().any(|e| e.item.id == id)
    }

    /// 收到或写入了系统剪贴板的内容：记指纹防回弹，并忘掉上一次发出的内容。
    pub fn note_received(&self, h: u64) {
        let mut g = lock(&self.0);
        if !g.echo.contains(&h) {
            g.echo.push_back(h);
        }
        while g.echo.len() > RECENT_WRITES {
            g.echo.pop_front();
        }
        g.last_sent = None;
    }

    /// 只记防回弹指纹（宿主自己写入剪贴板等）。回是否新增了登记（原来没有）。
    pub fn note_written(&self, h: u64) -> bool {
        let mut g = lock(&self.0);
        let added = !g.echo.contains(&h);
        if added {
            g.echo.push_back(h);
        }
        while g.echo.len() > RECENT_WRITES {
            g.echo.pop_front();
        }
        added
    }

    /// 撤回一条 [`ClipBacklog::note_written`] 新增的登记（「发送到」没发成）。调用方只在那次确实新增时撤。
    pub fn forget_written(&self, h: u64) {
        lock(&self.0).echo.retain(|x| *x != h);
    }

    /// 本机复制了图片之类非文本：清掉防回弹指纹之外的「上次发出」。
    pub fn forget_last_sent(&self) {
        lock(&self.0).last_sent = None;
    }

    /// 本机复制的内容（图片等）不在最近收到的里：清空防回弹指纹。回它是不是回弹。
    pub fn check_echo(&self, h: u64) -> bool {
        let mut g = lock(&self.0);
        let echo = g.echo.contains(&h);
        if !echo {
            g.echo.clear();
        }
        echo
    }

    pub fn remembers(&self, h: u64) -> bool {
        lock(&self.0).echo.contains(&h)
    }

    /// 第一次见到这个 id 回真（并记下）；最近 [`RECENT_IDS`] 个内见过回假。
    pub fn first_sight(&self, id: &str) -> bool {
        let mut g = lock(&self.0);
        if g.seen.contains(id) {
            return false;
        }
        g.seen.insert(id.to_string());
        g.recent.push_back(id.to_string());
        while g.recent.len() > RECENT_IDS {
            if let Some(old) = g.recent.pop_front() {
                g.seen.remove(&old);
            }
        }
        true
    }

    /// 关掉同步剪贴板：待补发与过滤状态一并清掉。
    pub fn clear(&self) {
        *lock(&self.0) = Inner::default();
    }
}

#[cfg(test)]
#[path = "backlog_tests.rs"]
mod tests;
