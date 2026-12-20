//! 发送方的图片缓存（设计 docs/design/sync-clipboard.md §7）：本机复制的图片留在这里，
//! 接收方点选时经局域网来取。24 小时过期、总量有上限，满了先丢最旧的。
//!
//! 放在同步进程的本机状态目录（不在用户目录、不进同步范围）。剪贴板内容不得明文落盘，
//! 故每个文件都用本进程启动时随机生成、只在内存里的密钥加密；进程退出后旧文件无法再解开，
//! 新建缓存时一并清掉。

use std::collections::VecDeque;
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};

use crate::log::log;

/// 单张图片的绝对上限（设置里可设的最大值）；实际单张上限随设置，见 [`ImageCache::set_single_limit`]。
pub const MAX_IMAGE: usize = (wind_sync_ipc::CLIP_IMAGE_MAX_MB as usize) << 20;
/// 缓存总量上限的出厂值（下限：单张上限调大时放宽到它的两倍）。
pub const DEFAULT_MAX_TOTAL: u64 = 100 * 1024 * 1024;
/// 过期时间的出厂值。
pub const DEFAULT_TTL: Duration = Duration::from_secs(24 * 3600);

const NONCE_LEN: usize = 12;

/// 缓存里一张图给谁取。随条目一起淘汰，所以不会出现「图还在、限制没了」。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Audience {
    /// 本机复制的图片：同圈设备凭预告的 id 取（图片同步开着时）。
    Circle,
    /// 「发送到」的图片：只给目标设备取，不看图片开关。`ip` 只在同圈有同号设备时记下，用来区分它们；
    /// 不撞号时只认设备号（对端可能从另一块网卡连过来）。
    Only {
        dev: String,
        inst: String,
        ip: Option<IpAddr>,
    },
    /// 收到的「发送到」图片，预取到本机：只供本机点选，不对外给。
    Received,
}

struct Entry {
    id: String,
    file: PathBuf,
    size: u64,
    at: Instant,
    aud: Audience,
}

pub struct ImageCache {
    dir: PathBuf,
    /// 建缓存时给的总量上限；实际总量上限不低于单张上限的两倍。
    base_total: u64,
    max_total: u64,
    max_file: usize,
    ttl: Duration,
    cipher: ChaCha20Poly1305,
    /// 旧的在前。
    entries: VecDeque<Entry>,
    /// 本实例文件名的随机前缀：别的程序猜不到文件名，两个实例也不撞名。
    prefix: String,
    next: u64,
}

fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    if getrandom::getrandom(&mut b).is_err() {
        // 随机源不可用极罕见；退回时间派生，只影响本进程内的临时加密
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        for (i, x) in b.iter_mut().enumerate() {
            *x = (t >> ((i % 16) * 8)) as u8 ^ i as u8;
        }
    }
    b
}

impl ImageCache {
    /// 清掉 `dir` 里上次运行留下的文件（密钥已随进程丢失，解不开）。
    pub fn new(dir: PathBuf, max_total: u64, ttl: Duration) -> ImageCache {
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                let _ = std::fs::remove_file(e.path());
            }
        }
        let key = random::<32>();
        ImageCache {
            dir,
            base_total: max_total,
            max_total,
            max_file: MAX_IMAGE,
            ttl,
            cipher: ChaCha20Poly1305::new(Key::from_slice(&key)),
            entries: VecDeque::new(),
            prefix: random::<8>().iter().map(|b| format!("{b:02x}")).collect(),
            next: 0,
        }
    }

    /// 按设置的单张上限调整：单文件上限同之，总量上限取 `max(建缓存时的总量, 2 × 单张)`。
    /// 已存的不因调低而删，只在下次存入时按新的总量挤掉旧的。
    pub fn set_single_limit(&mut self, single: usize) {
        self.max_file = single.min(MAX_IMAGE);
        self.max_total = self.base_total.max(2 * self.max_file as u64);
    }

    /// 当前的总量上限（测试看放宽）。
    #[cfg(test)]
    pub(crate) fn max_total(&self) -> u64 {
        self.max_total
    }

    /// 存一张本机复制的图片（[`Audience::Circle`]）；超过单张上限或写盘失败返回错误。同 id 再存会替换。
    pub fn put(&mut self, id: &str, bytes: &[u8]) -> Result<(), String> {
        self.put_for(id, bytes, Audience::Circle)
    }

    /// 同 [`ImageCache::put`]，指定给谁取。
    /// 已有同 id 的本机图片（非 [`Audience::Received`]）时拒绝，不覆盖。
    pub fn put_for(&mut self, id: &str, bytes: &[u8], aud: Audience) -> Result<(), String> {
        if self.audience(id).is_some_and(|a| a != Audience::Received) {
            return Err("已有同 id 的本机图片".into());
        }
        if bytes.len() > self.max_file {
            return Err(format!("图片超过 {} MB", self.max_file >> 20));
        }
        self.remove(id);
        self.purge_expired(Instant::now());
        let size = bytes.len() as u64;
        while !self.entries.is_empty() && self.total() + size > self.max_total {
            self.drop_oldest();
        }
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("建图片缓存目录失败: {e}"))?;
        let nonce = random::<NONCE_LEN>();
        let mut out = nonce.to_vec();
        out.extend(
            self.cipher
                .encrypt(Nonce::from_slice(&nonce), bytes)
                .map_err(|_| "图片缓存加密失败".to_string())?,
        );
        self.next += 1;
        let file = self.dir.join(format!("{}-{}.bin", self.prefix, self.next));
        std::fs::write(&file, out).map_err(|e| format!("写图片缓存失败: {e}"))?;
        self.entries.push_back(Entry {
            id: id.to_string(),
            file,
            size,
            at: Instant::now(),
            aud,
        });
        Ok(())
    }

    /// 这张图给谁取；没有或已过期为 None。
    pub fn audience(&self, id: &str) -> Option<Audience> {
        let e = self.entries.iter().find(|e| e.id == id)?;
        (e.at.elapsed() < self.ttl).then(|| e.aud.clone())
    }

    /// 条目数（测试看撤回）。
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    /// 取原图；没有、已过期或文件读不回来为 None。
    pub fn get(&self, id: &str) -> Option<Vec<u8>> {
        let e = self.entries.iter().find(|e| e.id == id)?;
        if e.at.elapsed() >= self.ttl {
            return None;
        }
        let raw = std::fs::read(&e.file).ok()?;
        if raw.len() < NONCE_LEN {
            return None;
        }
        let (nonce, ct) = raw.split_at(NONCE_LEN);
        self.cipher.decrypt(Nonce::from_slice(nonce), ct).ok()
    }

    /// 丢掉在 `now` 时已过期的。
    pub fn purge_expired(&mut self, now: Instant) {
        while let Some(e) = self.entries.front() {
            if now.saturating_duration_since(e.at) < self.ttl {
                break;
            }
            self.drop_oldest();
        }
    }

    fn total(&self) -> u64 {
        self.entries.iter().map(|e| e.size).sum()
    }

    fn drop_oldest(&mut self) {
        if let Some(e) = self.entries.pop_front()
            && let Err(err) = std::fs::remove_file(&e.file)
        {
            log!("删除图片缓存 {} 失败: {err}", e.id);
        }
    }

    /// 删掉一张（没有就什么都不做）。
    pub fn remove(&mut self, id: &str) {
        if let Some(i) = self.entries.iter().position(|e| e.id == id)
            && let Some(e) = self.entries.remove(i)
        {
            let _ = std::fs::remove_file(&e.file);
        }
    }
}

impl Drop for ImageCache {
    fn drop(&mut self) {
        for e in self.entries.drain(..) {
            let _ = std::fs::remove_file(&e.file);
        }
    }
}

#[cfg(test)]
#[path = "image_cache_tests.rs"]
mod tests;
