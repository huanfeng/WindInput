//! 局域网剪贴板同步与配对（设计 docs/design/sync-clipboard.md）。
//!
//! 剪贴板内容只在内存里经过本进程：不落盘、不写日志（日志只记 id 与长度）。

pub mod backlog;
pub(crate) mod engine;
pub mod filter;
pub mod image;
pub mod image_cache;
pub mod image_share;
pub mod pairing;
mod peers;
pub mod watch;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use wind_lan::{Discovery, FakeNet, MdnsDiscovery};

pub use backlog::ClipBacklog;
pub use engine::{
    ClipEngine, ClipSender, ClipWriter, FileSource, NoWriter, PeerInfo, RECENT_IDS, SendError,
    SendWhat, TRANSFER_DISABLED, display_name,
};
pub use filter::CopyFlags;
pub use pairing::{Clock, PairWindow, WindowState};
pub use peers::PeerTable;

/// 造一个发现后端实例（引擎、配对窗口、加入方浏览各用各的）。
pub type DiscoveryFactory = Arc<dyn Fn() -> Box<dyn Discovery + Send> + Send + Sync>;

/// 局域网能力：桌面同步进程给真实 mDNS，测试给进程内假网络；没有它（移动端进程内运行）就不起局域网。
#[derive(Clone)]
pub struct LanEnv {
    pub discovery: DiscoveryFactory,
    pub clock: Clock,
    /// `clip.auto_write` 时把收到的内容写进系统剪贴板。监听启动成功时改用监听一侧的写入。
    pub writer: Arc<dyn ClipWriter>,
    /// 系统剪贴板监听；None（测试、移动端）则不监听本机复制。
    pub watcher: Option<watch::WatcherFactory>,
    /// 单张图片上限的封顶（MB）：设置里更大的值按它算。None = 只按设置（桌面）。
    pub image_cap_mb: Option<u32>,
    /// 互传的默认接收目录（设置 `clip.recv_dir` 配了时以设置为准）；两者都没有时文件类内容收不了（报失败），
    /// 短文本照常写剪贴板。
    pub receive_dir: Option<PathBuf>,
    /// 传输记录文件（JSON Lines）；None 不记。
    pub transfer_log: Option<PathBuf>,
    /// 收一份文件要占几份它的大小（磁盘检查按「大小 × 份数 + 余量」）：桌面 1；手机 2（私有副本 + 转存到下载目录的副本）。
    pub space_copies: u64,
}

impl LanEnv {
    pub fn real() -> LanEnv {
        LanEnv {
            discovery: Arc::new(|| Box::new(MdnsDiscovery::new())),
            clock: Arc::new(Instant::now),
            writer: Arc::new(NoWriter),
            watcher: Some(Arc::new(watch::new_watcher)),
            image_cap_mb: None,
            receive_dir: None,
            transfer_log: None,
            space_copies: 1,
        }
    }

    /// 收一份文件按 `n` 份大小查磁盘（手机为 2）。
    pub fn space_copies(mut self, n: u64) -> LanEnv {
        self.space_copies = n.max(1);
        self
    }

    /// 单张图片上限封顶到 `mb`（手机）。
    pub fn image_cap(mut self, mb: u32) -> LanEnv {
        self.image_cap_mb = Some(mb);
        self
    }

    /// 进程内假网络：同一个 `net` 造出的节点互相可见，连接走本机回环。
    pub fn fake(net: FakeNet) -> LanEnv {
        LanEnv {
            discovery: Arc::new(move || Box::new(net.node())),
            clock: Arc::new(Instant::now),
            writer: Arc::new(NoWriter),
            watcher: None,
            image_cap_mb: None,
            receive_dir: None,
            transfer_log: None,
            space_copies: 1,
        }
    }
}
