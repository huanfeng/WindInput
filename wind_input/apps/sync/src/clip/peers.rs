//! 发现到的在线设备表：由一个线程跟随 [`Discovery::browse`] 的事件更新，发送与界面查询读快照。

use std::net::{IpAddr, SocketAddr};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

use wind_lan::{
    CAP_FILES, CAP_TEXT, Caps, Hello, PROTO_MIN, PROTO_VERSION, Peer, PeerEvent, ServiceKind,
};

use crate::local::lock;
use crate::log::log;

fn is_pair(k: ServiceKind) -> bool {
    matches!(k, ServiceKind::Pair)
}

/// 版本是否互相兼容：与握手的判定同一规则（对端 `min > 本机 proto` 或 本机 `min > 对端 proto` 即硬不兼容）。
pub fn compatible(p: &Peer) -> bool {
    p.min <= PROTO_VERSION && PROTO_MIN <= p.proto
}

/// 对端能收文字与图片：版本兼容且能力含 `text`。
pub fn takes_text(p: &Peer) -> bool {
    compatible(p) && p.caps.contains(CAP_TEXT)
}

/// 对端能收文件：版本兼容且能力含 `files`。
pub fn takes_files(p: &Peer) -> bool {
    compatible(p) && p.caps.contains(CAP_FILES)
}

/// 表里的一项：公告（或握手）给出的信息，加上被对端回执「关着」纠正过的能力令牌。
#[derive(Clone)]
struct Entry {
    peer: Peer,
    /// 被拒收码纠正为关的令牌；该设备的公告 / 握手内容一变就清掉。
    off: Vec<&'static str>,
}

impl Entry {
    fn new(peer: Peer) -> Self {
        Entry {
            peer,
            off: Vec::new(),
        }
    }

    /// 对外可见的样子：能力里去掉被纠正为关的。
    fn effective(&self) -> Peer {
        let mut p = self.peer.clone();
        if !self.off.is_empty() {
            p.caps = Caps::from_tokens(p.caps.iter().filter(|t| !self.off.contains(t)));
        }
        p
    }
}

/// 一条事件对表的影响。
#[derive(Debug, PartialEq, Eq)]
pub enum Change {
    /// 没变（如 mDNS 缓存刷新带来的重复 `Up`）。
    None,
    /// 新设备上线（或同设备换了实例 / 地址）。
    Added,
    /// 同实例同地址的设备公告变了（版本或能力）；带变化前的样子。
    Updated(Peer),
    /// 有设备下线。
    Removed,
}

/// 按（实例, 服务种类）记录；同一设备可同时有剪贴板与配对两项服务。设备号可能撞（同型号设备），
/// 所以设备号相同而实例不同、地址也不同的两项分开记。
#[derive(Clone, Default)]
pub struct PeerTable(Arc<Mutex<Vec<Entry>>>);

impl PeerTable {
    /// 起线程跟随事件；浏览停止（发送端被丢弃）时线程退出。
    pub fn follow(rx: Receiver<PeerEvent>) -> PeerTable {
        Self::follow_notify(rx, |_| {}, |_, _| {})
    }

    /// 同 [`PeerTable::follow`]，另在剪贴板服务上线（记进表之后）时调用 `on_up`；表里已有同实例同地址的不算。
    /// 同实例同地址但版本或能力变了的公告就地更新该项，不算上线，改调 `on_update(变化前, 变化后)`。
    pub fn follow_notify(
        rx: Receiver<PeerEvent>,
        on_up: impl Fn(&Peer) + Send + 'static,
        on_update: impl Fn(&Peer, &Peer) + Send + 'static,
    ) -> PeerTable {
        let t = PeerTable::default();
        let me = t.clone();
        let spawned = std::thread::Builder::new()
            .name("sync-lan-peers".into())
            .spawn(move || {
                while let Ok(ev) = rx.recv() {
                    let up = match &ev {
                        PeerEvent::Up(p) if !is_pair(p.kind) => Some(p.clone()),
                        _ => None,
                    };
                    // 同一实例同一地址的重复解析（mDNS 缓存刷新）不算上线：不触发补发、不清退避
                    match (me.apply(ev), up) {
                        (Change::Added, Some(p)) => on_up(&p),
                        (Change::Updated(old), Some(p)) => on_update(&old, &me.effective_of(&p)),
                        _ => {}
                    }
                }
            });
        if let Err(e) = spawned {
            log!("局域网设备发现线程启动失败: {e}");
        }
        t
    }

    pub fn apply(&self, ev: PeerEvent) -> Change {
        let mut v = lock(&self.0);
        match ev {
            PeerEvent::Up(p) => {
                if v.iter().any(|x| x.peer == p) {
                    return Change::None;
                }
                // 同实例同地址、只有版本或能力变了：就地更新，不当作新设备
                if let Some(e) = v.iter_mut().find(|x| {
                    x.peer.dev == p.dev
                        && x.peer.addr == p.addr
                        && x.peer.kind == p.kind
                        && x.peer.inst == p.inst
                }) {
                    let old = e.effective();
                    *e = Entry::new(p);
                    return Change::Updated(old);
                }
                // 同一实例重新公告（换了端口），或同一设备换了进程（同号同地址）：替换旧项
                v.retain(|x| {
                    !(is_pair(x.peer.kind) == is_pair(p.kind)
                        && (x.peer.inst == p.inst
                            || (x.peer.dev == p.dev && x.peer.addr.ip() == p.addr.ip())))
                });
                v.push(Entry::new(p));
                Change::Added
            }
            PeerEvent::Down { dev, kind, inst } => {
                let before = v.len();
                v.retain(|x| {
                    !(x.peer.dev == dev
                        && x.peer.inst == inst
                        && is_pair(x.peer.kind) == is_pair(kind))
                });
                if v.len() != before {
                    Change::Removed
                } else {
                    Change::None
                }
            }
        }
    }

    fn effective_of(&self, p: &Peer) -> Peer {
        lock(&self.0)
            .iter()
            .find(|x| x.peer.inst == p.inst && is_pair(x.peer.kind) == is_pair(p.kind))
            .map_or_else(|| p.clone(), Entry::effective)
    }

    /// 同圈的剪贴板服务（浏览端已按标签过滤）。能力是当前所知的：公告 / 握手给的，减去被对端回执纠正为关的。
    pub fn clip(&self) -> Vec<Peer> {
        lock(&self.0)
            .iter()
            .filter(|e| !is_pair(e.peer.kind))
            .map(Entry::effective)
            .collect()
    }

    /// 按实例号或设备号查同圈设备的当前信息（含版本与能力）；设备号撞了（不止一台）时为 None。
    pub fn lookup(&self, key: &str) -> Option<Peer> {
        let online = self.clip();
        if let Some(p) = online.iter().find(|p| p.inst == key) {
            return Some(p.clone());
        }
        let mut hits = online.into_iter().filter(|p| p.dev == key);
        let first = hits.next()?;
        hits.next().is_none().then_some(first)
    }

    /// 对端回执说它关了 `token` 对应的功能：在公告 / 握手更新它之前按关处理。
    pub fn mark_off(&self, addr: &SocketAddr, token: &'static str) {
        for e in lock(&self.0).iter_mut() {
            if !is_pair(e.peer.kind) && &e.peer.addr == addr && !e.off.contains(&token) {
                e.off.push(token);
            }
        }
    }

    /// 握手得到的对端自我介绍比 mDNS 更新、更准：刷新对应那一项的版本与能力。
    /// 对端以 `addr`（我们拨出去时）或 设备号 + 来源 IP（它拨进来时，须唯一）定位。
    pub fn refresh_hello(&self, addr: Option<&SocketAddr>, ip: Option<IpAddr>, h: &Hello) {
        let mut v = lock(&self.0);
        let mut hit: Vec<usize> = (0..v.len())
            .filter(|&i| {
                let p = &v[i].peer;
                !is_pair(p.kind)
                    && match addr {
                        Some(a) => &p.addr == a,
                        None => p.dev == h.dev && Some(p.addr.ip()) == ip,
                    }
            })
            .collect();
        if hit.len() != 1 {
            hit.clear();
        }
        for i in hit {
            let e = &mut v[i];
            if e.peer.dev != h.dev {
                continue;
            }
            if (e.peer.proto, e.peer.min, &e.peer.caps) != (h.proto, h.min, &h.caps) {
                e.peer.proto = h.proto;
                e.peer.min = h.min;
                e.peer.caps = h.caps.clone();
                e.off.clear();
            }
        }
    }

    /// 正开着配对窗口的设备。
    pub fn pairing(&self) -> Vec<Peer> {
        lock(&self.0)
            .iter()
            .filter(|e| is_pair(e.peer.kind))
            .map(|e| e.peer.clone())
            .collect()
    }
}
