//! 局域网设备发现（设计 docs/design/sync-clipboard.md §3.1、§5）。
//!
//! 剪贴板服务 `_windinput-clip._tcp.local.` 在 TXT 里带 `dev`（设备号）与 `tag`（[`group_tag`] 的 hex）；
//! 另有 `v`（协议版本）、`min`（最低兼容版本）、`cap`（能力令牌，逗号分隔），缺省按 1 / 1 / 基线，
//! 读端忽略不认识的键（设计 docs/design/sync-lan-compat.md）；
//! 同圈判定 = 标签相同，浏览端丢弃标签不同的服务，也不报告自己。「自己」按实例号认（每进程一个随机号，
//! 进 TXT `inst`），不按设备号：同型号的 Android 设备号可能相同，撞号的别台设备必须看得见。配对服务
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
use crate::proto::{Caps, PROTO_MIN, PROTO_VERSION};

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
    pub proto: u16,
    pub min: u16,
    pub caps: Caps,
}

impl Announce {
    /// 本机当前版本与全部能力。
    pub fn new(dev: impl Into<String>, port: u16, kind: ServiceKind) -> Self {
        Self {
            dev: dev.into(),
            port,
            kind,
            proto: PROTO_VERSION,
            min: PROTO_MIN,
            caps: Caps::local(),
        }
    }
}

/// 发现到的对端。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    pub dev: String,
    pub addr: SocketAddr,
    pub kind: ServiceKind,
    /// 对端进程的实例号：区分设备号相同的两台设备、认出自己。
    pub inst: String,
    /// 对端公告的协议版本、最低兼容版本与能力（TXT 缺省 ⇒ 1 / 1 / 基线）。
    pub proto: u16,
    pub min: u16,
    pub caps: Caps,
}

impl Peer {
    /// 本机当前版本与全部能力（测试夹具与默认值用）。
    pub fn new(
        dev: impl Into<String>,
        addr: SocketAddr,
        kind: ServiceKind,
        inst: impl Into<String>,
    ) -> Self {
        Self {
            dev: dev.into(),
            addr,
            kind,
            inst: inst.into(),
            proto: PROTO_VERSION,
            min: PROTO_MIN,
            caps: Caps::local(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeerEvent {
    /// 对端上线，或同一实例的公告内容变了（如能力变化）：调用方按「该设备信息更新」处理。
    Up(Peer),
    /// 对端的某项服务消失。带种类：同一设备可同时公告剪贴板与配对服务，
    /// 关掉配对窗口不等于这台设备下线。
    Down {
        dev: String,
        kind: ServiceKind,
        inst: String,
    },
}

/// 浏览端的过滤依据：自己的同圈标签。不报告自己由后端按实例号负责，不看设备号。
/// `own_tag` 为 `Some` 时只看同圈的 `Clip` 服务（剪贴板引擎），为 `None` 时只看 `Pair`（配对时的设备列表）：
/// 一次浏览只查一种服务，各自的查询报文少一半。
#[derive(Debug, Clone)]
pub struct BrowseFilter {
    pub own_tag: Option<[u8; 8]>,
}

impl BrowseFilter {
    pub fn accepts(&self, p: &Peer) -> bool {
        match p.kind {
            ServiceKind::Pair => self.own_tag.is_none(),
            ServiceKind::Clip { tag } => self.own_tag == Some(tag),
        }
    }
}

pub trait Discovery {
    fn announce(&mut self, a: &Announce) -> Result<(), LanError>;
    /// 本机公告内容变了（如能力变化）：重新公告同一个实例，浏览端收到 `Up`。默认等同再次 `announce`。
    fn update_announce(&mut self, a: &Announce) -> Result<(), LanError> {
        self.announce(a)
    }
    fn browse(&mut self, filter: BrowseFilter) -> Result<Receiver<PeerEvent>, LanError>;
    /// 撤销公告并停止浏览；对端会收到 `Down`。
    fn stop(&mut self);
    /// 后端的收发计数（如 mDNS 发出的查询数），只供调试日志；没有为空。可能阻塞片刻，只在停掉前调用。
    fn metrics(&self) -> Vec<(String, i64)> {
        Vec::new()
    }
    /// 实际在用的网卡数（过滤之后）；后端不知道时为 None。为 0 时发现不到也不会被发现。
    fn interface_count(&self) -> Option<usize> {
        None
    }
}

/// mDNS 守护线程多久查一次本机网卡地址变化（库默认 5 秒，手机上就是每 5 秒醒一次）。网络切换在 Android 上
/// 由宿主停启引擎跟上，桌面晚一分钟发现新地址可以接受。
pub const MDNS_IP_CHECK_SECS: u32 = 60;

/// 不在上面做 mDNS 的网卡：移动数据、VPN / 隧道、Wi-Fi 直连、容器与虚拟机的虚拟网卡。剪贴板只在局域网里直连，
/// 在这些网卡上收发组播只白费电（移动数据上还费流量）。按名字认，认不出的照常用：宁可多一块虚拟网卡，
/// 也不能误伤真实局域网——Windows 的 Hyper-V 外部交换机（`vEthernet (…)`）上挂的就是物理网卡的局域网地址，
/// 只按全名排除 WSL 与 Default Switch 两种内部交换机。热点 / USB 共享（`ap*`、`swlan*`、`rndis*`、`usb*`）照用。
pub fn is_non_lan_interface(name: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "rmnet",
        "rev_rmnet",
        "ccmni",
        "pdp",
        "v4-",
        "clat",
        "seth", // 移动数据（高通 / 联发科 / 展锐 / 464xlat）
        "tun",
        "ppp",
        "utun",
        "ipsec",
        "wg", // VPN / 隧道
        "p2p",
        "awdl",
        "llw", // Wi-Fi 直连
        "dummy",
        "docker",
        "virbr",
        "vboxnet",
        "vmnet", // 虚拟网卡
    ];
    let n = name.to_ascii_lowercase();
    // Docker 自建网络的网桥叫 `br-<12 位 hex>`；`br0`、`br-lan` 之类可能就是局域网，不算
    let docker_bridge = n
        .strip_prefix("br-")
        .is_some_and(|h| h.len() == 12 && h.bytes().all(|b| b.is_ascii_hexdigit()));
    // Linux 容器的 veth 对：`veth` 后只有字母数字（Windows 的 `vEthernet (…)` 带空格括号，不在此列）
    let linux_veth = n
        .strip_prefix("veth")
        .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_alphanumeric()));
    // 只认 Hyper-V 自建的内部交换机全名；用户自建的外部交换机名字里带 WSL 也照用
    const HYPERV_INTERNAL: &[&str] = &[
        "vethernet (wsl)",
        "vethernet (wsl (hyper-v firewall))",
        "vethernet (default switch)",
    ];
    let hyperv_internal = HYPERV_INTERNAL.contains(&n.as_str());
    docker_bridge || linux_veth || hyperv_internal || PREFIXES.iter().any(|p| n.starts_with(p))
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

/// 互通圈号：界面上显示的 6 位 hex，让用户一眼看出两台设备是否同圈（设计 sync-clipboard.md §3.4）。
///
/// 为什么可以公开显示：取 HMAC-SHA256(lan PSK, "windinput-lan/circle-id") 的前 3 字节。HMAC 单向，
/// 标签与 [`group_tag`] 不同（两者互不可推）；只有 24 位，同一个圈号对应约 2^232 把可能的密钥，
/// 拿它验证猜测也无从下手——要验证就得先猜中 256 位的 DEK。PSK 本身只用于握手，不外露。
pub fn circle_id(psk: &LanPsk) -> String {
    let mut mac =
        <Hmac<Sha256> as Mac>::new_from_slice(psk.expose()).expect("HMAC 接受任意长度密钥");
    mac.update(b"windinput-lan/circle-id");
    mac.finalize().into_bytes()[..3]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 本进程的实例号（8 位 hex，进程内固定）：公告进 TXT `inst`，浏览时据此认出自己。
pub fn instance_id() -> &'static str {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| {
        let mut b = [0u8; 4];
        if getrandom::getrandom(&mut b).is_err() {
            // 随机源不可用：退回时间与进程号，只用于区分实例，不涉及安全
            let t = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.subsec_nanos());
            b = (t ^ std::process::id()).to_le_bytes();
        }
        to_hex(&b)
    })
}

/// 是不是本进程公告的服务。
pub fn is_own_instance(inst: &str) -> bool {
    inst == instance_id()
}

/// mDNS 实例名：设备号加实例号，设备号相同的两台设备不会抢同一个名字。不超过 63 字节。
pub fn instance_name(a: &Announce) -> String {
    let suffix = format!("-{}", instance_id());
    let mut dev = a.dev.as_str();
    while dev.len() + suffix.len() > 63 {
        let mut cut = dev.len() - 1;
        while !dev.is_char_boundary(cut) {
            cut -= 1;
        }
        dev = &dev[..cut];
    }
    format!("{dev}{suffix}")
}

fn to_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// 从 TXT 取版本与能力：缺省或解析不了 ⇒ 版本 1、最低 1、能力按基线。不认识的键不看。
pub(crate) fn txt_proto<'a>(get: impl Fn(&str) -> Option<&'a str>) -> (u16, u16, Caps) {
    let num = |k: &str| get(k).and_then(|v| v.parse().ok()).unwrap_or(1);
    let caps = get("cap").map_or_else(Caps::baseline, Caps::from_csv);
    (num("v"), num("min"), caps)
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
    fn peer_of(owner: usize, a: &Announce) -> Peer {
        Peer {
            dev: a.dev.clone(),
            addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), a.port),
            kind: a.kind,
            inst: format!("fake{owner}"),
            proto: a.proto,
            min: a.min,
            caps: a.caps.clone(),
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
        let peer = Bus::peer_of(self.id, a);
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
            let peer = Bus::peer_of(*owner, a);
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
            let peer = Bus::peer_of(self.id, &a);
            for (_, (f, tx)) in &bus.subs {
                if f.accepts(&peer) {
                    let _ = tx.send(PeerEvent::Down {
                        dev: a.dev.clone(),
                        kind: a.kind,
                        inst: peer.inst.clone(),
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
            quiet(&d);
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

/// 省电配置：只在 IPv4 局域网网卡上收发（通道只按 IPv4 监听，IPv6 与回环上的报文用不上），网卡地址一分钟查一次。
/// 设置失败只是多耗点电，不影响发现，忽略。
fn quiet(d: &mdns_sd::ServiceDaemon) {
    use mdns_sd::{IfKind, IfPredicate};
    let _ = d.set_ip_check_interval(MDNS_IP_CHECK_SECS);
    let _ = d.disable_interface(vec![
        IfKind::IPv6,
        IfKind::LoopbackV4,
        IfKind::LoopbackV6,
        IfKind::Predicate(IfPredicate::new(|i| is_non_lan_interface(&i.name))),
    ]);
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
        props.push(("inst".to_string(), instance_id().to_string()));
        props.push(("v".to_string(), a.proto.to_string()));
        props.push(("min".to_string(), a.min.to_string()));
        props.push(("cap".to_string(), a.caps.to_csv()));
        // 实例名、主机名都带实例号：设备号相同的两台设备不抢同一个名字；地址交给 mdns-sd 自动填。
        let host = format!("wind-{}.local.", instance_id());
        let info = mdns_sd::ServiceInfo::new(ty, &instance_name(a), &host, "", a.port, &props[..])
            .map_err(io_err)?
            .enable_addr_auto();
        let full = info.get_fullname().to_string();
        self.daemon()?.register(info).map_err(io_err)?;
        // 同名再次注册即重新公告同一个实例（更新 TXT），不重复登记
        if !self.registered.contains(&full) {
            self.registered.push(full);
        }
        Ok(())
    }

    fn browse(&mut self, filter: BrowseFilter) -> Result<Receiver<PeerEvent>, LanError> {
        let (tx, rx) = channel();
        let ty = if filter.own_tag.is_some() {
            CLIP_TYPE
        } else {
            PAIR_TYPE
        };
        let src = self.daemon()?.browse(ty).map_err(io_err)?;
        std::thread::spawn(move || forward(src, filter, tx));
        Ok(rx)
    }

    fn interface_count(&self) -> Option<usize> {
        let rx = self.daemon.as_ref()?.status().ok()?;
        match rx
            .recv_timeout(std::time::Duration::from_millis(500))
            .ok()?
        {
            mdns_sd::DaemonStatus::Running(st) => Some(st.enabled_intfs().len()),
            _ => None,
        }
    }

    fn metrics(&self) -> Vec<(String, i64)> {
        let Some(d) = &self.daemon else {
            return Vec::new();
        };
        let Ok(rx) = d.get_metrics() else {
            return Vec::new();
        };
        let mut v: Vec<(String, i64)> = rx
            .recv_timeout(std::time::Duration::from_millis(200))
            .map(|m| m.into_iter().collect())
            .unwrap_or_default();
        v.sort();
        v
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
    // 全名 → (设备号, 种类, 实例号)，供 Removed 事件回查（Removed 只带全名）。
    let mut known: HashMap<String, (String, ServiceKind, String)> = HashMap::new();
    while let Ok(ev) = src.recv() {
        match ev {
            ServiceEvent::ServiceResolved(info) => {
                let Some(dev) = info.get_property_val_str("dev").map(str::to_owned) else {
                    continue;
                };
                let inst = info
                    .get_property_val_str("inst")
                    .unwrap_or_default()
                    .to_owned();
                if is_own_instance(&inst) {
                    continue;
                }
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
                let (proto, min, caps) = txt_proto(|k| info.get_property_val_str(k));
                let peer = Peer {
                    dev: dev.clone(),
                    addr: SocketAddr::new(ip.to_ip_addr(), info.get_port()),
                    kind,
                    inst: inst.clone(),
                    proto,
                    min,
                    caps,
                };
                if !filter.accepts(&peer) {
                    continue;
                }
                known.insert(info.get_fullname().to_string(), (dev, kind, inst));
                if tx.send(PeerEvent::Up(peer)).is_err() {
                    return;
                }
            }
            ServiceEvent::ServiceRemoved(_, full) => {
                if let Some((dev, kind, inst)) = known.remove(&full)
                    && tx.send(PeerEvent::Down { dev, kind, inst }).is_err()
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
