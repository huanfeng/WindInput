//! 局域网设备发现（设计 docs/design/sync-clipboard.md §3.1、§5）。
//!
//! 剪贴板服务 `_windinput-clip._tcp.local.` 在 TXT 里带 `dev`（设备号）与 `tag`（[`group_tag`] 的 hex）；
//! 同圈判定 = 标签相同，浏览端丢弃标签不同的服务，也不报告自己。配对服务
//! `_windinput-pair._tcp.local.` 不带标签（新设备尚无 DEK），不过滤，由用户在界面上挑。
//!
//! 后端：[`MdnsDiscovery`]（`mdns-sd`，自带线程，经转发线程接到 `std::sync::mpsc`）与
//! [`FakeDiscovery`]（进程内总线，供各层测试，不碰网络）。
//!
//! 真网络用例标了 `#[ignore]`，需要本机能多播，手动验证：
//! `cargo test -p wind-lan discover::tests::real -- --ignored --nocapture`
//! 两台机器的互通可各跑一份 announce/browse 小程序观察 `Up`/`Down`。

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use hmac::{Hmac, Mac};
use sha2::Sha256;
use wind_sync::crypto::LanPsk;

use crate::LanError;

const CLIP_TYPE: &str = "_windinput-clip._tcp.local.";
const PAIR_TYPE: &str = "_windinput-pair._tcp.local.";

/// 服务种类。`Clip` 带同圈标签；`Pair` 无标签。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceKind {
    Clip { tag: [u8; 8] },
    Pair,
}

/// 本机要公告的服务。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Announce {
    pub dev: String,
    pub port: u16,
    pub kind: ServiceKind,
}

/// 发现到的对端。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    pub dev: String,
    pub addr: SocketAddr,
    pub kind: ServiceKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeerEvent {
    Up(Peer),
    /// 对端的某项服务消失。带种类：同一设备可同时公告剪贴板与配对服务，
    /// 关掉配对窗口不等于这台设备下线。
    Down {
        dev: String,
        kind: ServiceKind,
    },
}

/// 浏览端的过滤依据：自己的设备号（不报告自己）与自己的同圈标签。
/// `own_tag` 为 `None`（如尚未有 DEK 的加入方）时不接受任何 `Clip` 服务，只看 `Pair`。
#[derive(Debug, Clone)]
pub struct BrowseFilter {
    pub own_dev: String,
    pub own_tag: Option<[u8; 8]>,
}

impl BrowseFilter {
    pub fn accepts(&self, p: &Peer) -> bool {
        if p.dev == self.own_dev {
            return false;
        }
        match p.kind {
            ServiceKind::Pair => true,
            ServiceKind::Clip { tag } => self.own_tag == Some(tag),
        }
    }
}

pub trait Discovery {
    fn announce(&mut self, a: &Announce) -> Result<(), LanError>;
    fn browse(&mut self, filter: BrowseFilter) -> Result<Receiver<PeerEvent>, LanError>;
    /// 撤销公告并停止浏览；对端会收到 `Down`。
    fn stop(&mut self);
}

/// 同圈标签：HMAC-SHA256(lan PSK, "windinput-lan/disc") 前 8 字节。
/// 只用于过滤，泄露它不泄露 PSK；真正的认证仍在握手。
pub fn group_tag(psk: &LanPsk) -> [u8; 8] {
    let mut mac =
        <Hmac<Sha256> as Mac>::new_from_slice(psk.expose()).expect("HMAC 接受任意长度密钥");
    mac.update(b"windinput-lan/disc");
    let out = mac.finalize().into_bytes();
    let mut t = [0u8; 8];
    t.copy_from_slice(&out[..8]);
    t
}

fn to_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn tag_from_hex(s: &str) -> Option<[u8; 8]> {
    if s.len() != 16 || !s.is_ascii() {
        return None;
    }
    let mut t = [0u8; 8];
    for (i, b) in t.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(t)
}

// ---------------------------------------------------------------- Fake

type Subscriber = (BrowseFilter, Sender<PeerEvent>);

#[derive(Default)]
struct Bus {
    /// 节点号 → 当前公告。
    announced: HashMap<usize, Announce>,
    subs: Vec<(usize, Subscriber)>,
    next_id: usize,
}

impl Bus {
    fn peer_of(a: &Announce) -> Peer {
        Peer {
            dev: a.dev.clone(),
            addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), a.port),
            kind: a.kind,
        }
    }
}

/// 进程内「网络」；同一个 `FakeNet` 造出的节点互相可见。
#[derive(Clone, Default)]
pub struct FakeNet(Arc<Mutex<Bus>>);

impl FakeNet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn node(&self) -> FakeDiscovery {
        let mut bus = self.0.lock().unwrap();
        let id = bus.next_id;
        bus.next_id += 1;
        FakeDiscovery {
            net: self.clone(),
            id,
        }
    }
}

/// 测试用发现后端，语义与 [`MdnsDiscovery`] 一致（含过滤、不报告自己、`stop` 发 `Down`）。
pub struct FakeDiscovery {
    net: FakeNet,
    id: usize,
}

impl Discovery for FakeDiscovery {
    fn announce(&mut self, a: &Announce) -> Result<(), LanError> {
        let mut bus = self.net.0.lock().unwrap();
        bus.announced.insert(self.id, a.clone());
        let peer = Bus::peer_of(a);
        for (owner, (f, tx)) in &bus.subs {
            if *owner != self.id && f.accepts(&peer) {
                let _ = tx.send(PeerEvent::Up(peer.clone()));
            }
        }
        Ok(())
    }

    fn browse(&mut self, filter: BrowseFilter) -> Result<Receiver<PeerEvent>, LanError> {
        let (tx, rx) = channel();
        let mut bus = self.net.0.lock().unwrap();
        for (owner, a) in &bus.announced {
            let peer = Bus::peer_of(a);
            if *owner != self.id && filter.accepts(&peer) {
                let _ = tx.send(PeerEvent::Up(peer));
            }
        }
        bus.subs.push((self.id, (filter, tx)));
        Ok(rx)
    }

    fn stop(&mut self) {
        let mut bus = self.net.0.lock().unwrap();
        bus.subs.retain(|(owner, _)| *owner != self.id);
        if let Some(a) = bus.announced.remove(&self.id) {
            let peer = Bus::peer_of(&a);
            for (_, (f, tx)) in &bus.subs {
                if f.accepts(&peer) {
                    let _ = tx.send(PeerEvent::Down {
                        dev: a.dev.clone(),
                        kind: a.kind,
                    });
                }
            }
        }
    }
}

// ---------------------------------------------------------------- mDNS

/// 真实 mDNS 后端。守护线程由 `mdns-sd` 自带，浏览事件经一个转发线程转成 `std::sync::mpsc`。
pub struct MdnsDiscovery {
    daemon: Option<mdns_sd::ServiceDaemon>,
    registered: Vec<String>,
}

impl MdnsDiscovery {
    pub fn new() -> Self {
        Self {
            daemon: None,
            registered: Vec::new(),
        }
    }

    fn daemon(&mut self) -> Result<&mdns_sd::ServiceDaemon, LanError> {
        if self.daemon.is_none() {
            let d = mdns_sd::ServiceDaemon::new().map_err(io_err)?;
            self.daemon = Some(d);
        }
        Ok(self.daemon.as_ref().expect("刚创建"))
    }
}

impl Default for MdnsDiscovery {
    fn default() -> Self {
        Self::new()
    }
}

fn io_err(e: mdns_sd::Error) -> LanError {
    LanError::Io(std::io::Error::other(e.to_string()))
}

impl Discovery for MdnsDiscovery {
    fn announce(&mut self, a: &Announce) -> Result<(), LanError> {
        let (ty, mut props) = match a.kind {
            ServiceKind::Clip { tag } => (CLIP_TYPE, vec![("tag".to_string(), to_hex(&tag))]),
            ServiceKind::Pair => (PAIR_TYPE, Vec::new()),
        };
        props.push(("dev".to_string(), a.dev.clone()));
        // 实例名用设备号；主机名加前缀避免与别的主机名冲突，地址交给 mdns-sd 自动填。
        let host = format!("wind-{}.local.", to_hex(a.dev.as_bytes()));
        let info = mdns_sd::ServiceInfo::new(ty, &a.dev, &host, "", a.port, &props[..])
            .map_err(io_err)?
            .enable_addr_auto();
        let full = info.get_fullname().to_string();
        self.daemon()?.register(info).map_err(io_err)?;
        self.registered.push(full);
        Ok(())
    }

    fn browse(&mut self, filter: BrowseFilter) -> Result<Receiver<PeerEvent>, LanError> {
        let (tx, rx) = channel();
        let mut sources = vec![self.daemon()?.browse(PAIR_TYPE).map_err(io_err)?];
        if filter.own_tag.is_some() {
            sources.push(self.daemon()?.browse(CLIP_TYPE).map_err(io_err)?);
        }
        for src in sources {
            let (filter, tx) = (filter.clone(), tx.clone());
            std::thread::spawn(move || forward(src, filter, tx));
        }
        Ok(rx)
    }

    fn stop(&mut self) {
        if let Some(d) = self.daemon.take() {
            for full in self.registered.drain(..) {
                let _ = d.unregister(&full);
            }
            // 取回 shutdown 的确认，保证注销报文已发出再返回。
            if let Ok(rx) = d.shutdown() {
                let _ = rx.recv_timeout(std::time::Duration::from_secs(1));
            }
        }
    }
}

impl Drop for MdnsDiscovery {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 把 `mdns-sd` 的事件翻成 [`PeerEvent`]；发送端被丢弃或守护线程关闭时退出。
fn forward(
    src: mdns_sd::Receiver<mdns_sd::ServiceEvent>,
    filter: BrowseFilter,
    tx: Sender<PeerEvent>,
) {
    use mdns_sd::ServiceEvent;
    // 全名 → (设备号, 种类)，供 Removed 事件回查（Removed 只带全名）。
    let mut known: HashMap<String, (String, ServiceKind)> = HashMap::new();
    while let Ok(ev) = src.recv() {
        match ev {
            ServiceEvent::ServiceResolved(info) => {
                let Some(dev) = info.get_property_val_str("dev").map(str::to_owned) else {
                    continue;
                };
                let kind = if info.ty_domain == CLIP_TYPE {
                    match info.get_property_val_str("tag").and_then(tag_from_hex) {
                        Some(tag) => ServiceKind::Clip { tag },
                        None => continue,
                    }
                } else {
                    ServiceKind::Pair
                };
                // 优先 IPv4（局域网通道按 v4 监听）。
                let addrs = info.get_addresses();
                let Some(ip) = addrs
                    .iter()
                    .find(|a| a.to_ip_addr().is_ipv4())
                    .or_else(|| addrs.iter().next())
                else {
                    continue;
                };
                let peer = Peer {
                    dev: dev.clone(),
                    addr: SocketAddr::new(ip.to_ip_addr(), info.get_port()),
                    kind,
                };
                if !filter.accepts(&peer) {
                    continue;
                }
                known.insert(info.get_fullname().to_string(), (dev, kind));
                if tx.send(PeerEvent::Up(peer)).is_err() {
                    return;
                }
            }
            ServiceEvent::ServiceRemoved(_, full) => {
                if let Some((dev, kind)) = known.remove(&full)
                    && tx.send(PeerEvent::Down { dev, kind }).is_err()
                {
                    return;
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
#[path = "discover_tests.rs"]
mod tests;
