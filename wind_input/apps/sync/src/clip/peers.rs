//! 发现到的在线设备表：由一个线程跟随 [`Discovery::browse`] 的事件更新，发送与界面查询读快照。

use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

use wind_lan::{Peer, PeerEvent, ServiceKind};

use crate::local::lock;
use crate::log::log;

fn is_pair(k: ServiceKind) -> bool {
    matches!(k, ServiceKind::Pair)
}

/// 按（设备号, 服务种类）记录；同一设备可同时有剪贴板与配对两项服务。
#[derive(Clone, Default)]
pub struct PeerTable(Arc<Mutex<Vec<Peer>>>);

impl PeerTable {
    /// 起线程跟随事件；浏览停止（发送端被丢弃）时线程退出。
    pub fn follow(rx: Receiver<PeerEvent>) -> PeerTable {
        let t = PeerTable::default();
        let me = t.clone();
        let spawned = std::thread::Builder::new()
            .name("sync-lan-peers".into())
            .spawn(move || {
                while let Ok(ev) = rx.recv() {
                    me.apply(ev);
                }
            });
        if let Err(e) = spawned {
            log!("局域网设备发现线程启动失败: {e}");
        }
        t
    }

    pub fn apply(&self, ev: PeerEvent) {
        let mut v = lock(&self.0);
        match ev {
            PeerEvent::Up(p) => {
                v.retain(|x| !(x.dev == p.dev && is_pair(x.kind) == is_pair(p.kind)));
                v.push(p);
            }
            PeerEvent::Down { dev, kind } => {
                v.retain(|x| !(x.dev == dev && is_pair(x.kind) == is_pair(kind)));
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
