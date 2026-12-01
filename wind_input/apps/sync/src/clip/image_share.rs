//! 跨引擎重建保留的图片状态：本机图片缓存、收到的图片预告、「仅局域网」提示是否已给过。
//!
//! 移动端键盘每次收起都会停掉引擎、弹出再建，这些状态若随引擎走，收到的图片就取不了、
//! 发出的图片对方也取不到。故由 Runner 持有一份（每进程一份），注入每次建起的引擎。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::image_cache::ImageCache;

/// 收到的图片预告至多记这么多条，满了丢最旧的。
pub const MAX_OFFERS: usize = 32;
/// 收到的图片预告多久后作废（发送方缓存也只留这么久）。
pub const OFFER_TTL: Duration = Duration::from_secs(24 * 3600);

/// 收到的图片预告：(id, 来源设备号, 声明的大小, 收到的时刻)，新的在后。
pub struct OfferTable {
    max: usize,
    ttl: Duration,
    items: VecDeque<(String, String, u32, Instant)>,
}

impl OfferTable {
    pub fn new(max: usize, ttl: Duration) -> Self {
        Self {
            max,
            ttl,
            items: VecDeque::new(),
        }
    }

    /// 记下一条预告；同 id 已在表里就不重复记。顺带清掉过期的。
    pub fn push(&mut self, id: &str, from: &str, size: u32, now: Instant) {
        let ttl = self.ttl;
        self.items
            .retain(|(_, _, _, at)| now.saturating_duration_since(*at) < ttl);
        if self.items.iter().any(|(i, ..)| i == id) {
            return;
        }
        self.items.push_back((id.into(), from.into(), size, now));
        while self.items.len() > self.max {
            self.items.pop_front();
        }
    }

    /// 未过期的预告：(来源设备号, 声明的大小)。
    pub fn get(&self, id: &str, now: Instant) -> Option<(String, u32)> {
        self.items
            .iter()
            .find(|(i, _, _, at)| i == id && now.saturating_duration_since(*at) < self.ttl)
            .map(|(_, f, s, _)| (f.clone(), *s))
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// Runner 持有、注入引擎的图片状态。
pub struct ImageShare {
    /// 本机复制的图片；没有缓存（测试、未接）时复制图片不发。
    pub(crate) cache: Mutex<Option<ImageCache>>,
    pub(crate) offers: Mutex<OfferTable>,
    lan_only_noted: AtomicBool,
    /// 正在取一张图：同时只取一张（整张收在内存里，大图不能并发堆起来）。
    pub(crate) fetching: AtomicBool,
}

impl ImageShare {
    pub fn new(cache: Option<ImageCache>) -> Arc<Self> {
        Arc::new(Self {
            cache: Mutex::new(cache),
            offers: Mutex::new(OfferTable::new(MAX_OFFERS, OFFER_TTL)),
            lan_only_noted: AtomicBool::new(false),
            fetching: AtomicBool::new(false),
        })
    }

    /// 第一次调用回真，之后都回假：「仅局域网」提示每进程只给一次。
    pub fn note_lan_only(&self) -> bool {
        !self.lan_only_noted.swap(true, Ordering::SeqCst)
    }
}

#[cfg(test)]
#[path = "image_share_tests.rs"]
mod tests;
