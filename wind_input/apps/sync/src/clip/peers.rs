//! 发现到的在线设备表：由一个线程跟随 [`Discovery::browse`] 的事件更新，发送与界面查询读快照。

use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

use wind_lan::{Peer, PeerEvent, ServiceKind};

use crate::local::lock;
use crate::log::log;

fn is_pair(k: ServiceKind) -> bool {
    matches!(k, ServiceKind::Pair)
}

/// 按（实例, 服务种类）记录；同一设备可同时有剪贴板与配对两项服务。设备号可能撞（同型号设备），
/// 所以设备号相同而实例不同、地址也不同的两项分开记。
#[derive(Clone, Default)]
pub struct PeerTable(Arc<Mutex<Vec<Peer>>>);

impl PeerTable {
    /// 起线程跟随事件；浏览停止（发送端被丢弃）时线程退出。
    pub fn follow(rx: Receiver<PeerEvent>) -> PeerTable {
        Self::follow_notify(rx, |_| {})
    }

    /// 同 [`PeerTable::follow`]，另在剪贴板服务上线（记进表之后）时调用 `on_up`；表里已有同实例同地址的不算。
    pub fn follow_notify(
        rx: Receiver<PeerEvent>,
        on_up: impl Fn(&Peer) + Send + 'static,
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
                    if me.apply(ev)
                        && let Some(p) = up
                    {
                        on_up(&p);
                    }
                }
            });
        if let Err(e) = spawned {
            log!("局域网设备发现线程启动失败: {e}");
        }
        t
    }

    /// 回这条事件是否改变了表（重复的 `Up` 不算）。
    pub fn apply(&self, ev: PeerEvent) -> bool {
        let mut v = lock(&self.0);
        match ev {
            PeerEvent::Up(p) => {
                if v.iter().any(|x| x == &p) {
                    return false;
                }
                // 同一实例重新公告（换了端口），或同一设备换了进程（同号同地址）：替换旧项
                v.retain(|x| {
                    !(is_pair(x.kind) == is_pair(p.kind)
                        && (x.inst == p.inst || (x.dev == p.dev && x.addr.ip() == p.addr.ip())))
                });
                v.push(p);
                true
            }
            PeerEvent::Down { dev, kind, inst } => {
                let before = v.len();
                v.retain(|x| !(x.dev == dev && x.inst == inst && is_pair(x.kind) == is_pair(kind)));
                v.len() != before
            }
        }
    }

    /// 同圈的剪贴板服务（浏览端已按标签过滤）。
    pub fn clip(&self) -> Vec<Peer> {
        lock(&self.0)
            .iter()
            .filter(|p| !is_pair(p.kind))
            .cloned()
            .collect()
    }

    /// 正开着配对窗口的设备。
    pub fn pairing(&self) -> Vec<Peer> {
        lock(&self.0)
            .iter()
            .filter(|p| is_pair(p.kind))
            .cloned()
            .collect()
    }
}
