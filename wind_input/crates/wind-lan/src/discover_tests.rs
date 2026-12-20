use super::*;
use std::sync::mpsc::Receiver;
use std::time::Duration;

fn tag(b: u8) -> [u8; 8] {
    [b; 8]
}

fn clip(dev: &str, t: [u8; 8]) -> Announce {
    Announce::new(dev, 7000, ServiceKind::Clip { tag: t })
}

fn filter(_dev: &str, t: [u8; 8]) -> BrowseFilter {
    BrowseFilter { own_tag: Some(t) }
}

fn next(rx: &Receiver<PeerEvent>) -> Option<PeerEvent> {
    rx.recv_timeout(Duration::from_millis(200)).ok()
}

#[test]
fn same_tag_peers_see_each_other() {
    let net = FakeNet::new();
    let (mut a, mut b) = (net.node(), net.node());
    let rx_a = a.browse(filter("a", tag(1))).unwrap();
    let rx_b = b.browse(filter("b", tag(1))).unwrap();
    a.announce(&clip("a", tag(1))).unwrap();
    b.announce(&clip("b", tag(1))).unwrap();
    match next(&rx_a) {
        Some(PeerEvent::Up(p)) => assert_eq!(p.dev, "b"),
        other => panic!("{other:?}"),
    }
    match next(&rx_b) {
        Some(PeerEvent::Up(p)) => assert_eq!(p.dev, "a"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn late_browser_sees_existing_peers() {
    let net = FakeNet::new();
    let (mut a, mut b) = (net.node(), net.node());
    a.announce(&clip("a", tag(1))).unwrap();
    let rx_b = b.browse(filter("b", tag(1))).unwrap();
    assert!(matches!(next(&rx_b), Some(PeerEvent::Up(p)) if p.dev == "a"));
}

#[test]
fn other_dek_peers_are_filtered() {
    let net = FakeNet::new();
    let (mut a, mut b) = (net.node(), net.node());
    let rx_a = a.browse(filter("a", tag(1))).unwrap();
    b.announce(&clip("b", tag(2))).unwrap();
    assert!(next(&rx_a).is_none());
}

#[test]
fn down_event_on_stop() {
    let net = FakeNet::new();
    let (mut a, mut b) = (net.node(), net.node());
    let rx_a = a.browse(filter("a", tag(1))).unwrap();
    b.announce(&clip("b", tag(1))).unwrap();
    assert!(matches!(next(&rx_a), Some(PeerEvent::Up(_))));
    b.stop();
    match next(&rx_a) {
        Some(PeerEvent::Down { dev, kind, inst }) => {
            assert_eq!(dev, "b");
            assert_eq!(kind, ServiceKind::Clip { tag: tag(1) });
            assert!(!inst.is_empty());
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn self_is_not_reported() {
    let net = FakeNet::new();
    let mut a = net.node();
    let rx = a.browse(filter("a", tag(1))).unwrap();
    a.announce(&clip("a", tag(1))).unwrap();
    assert!(next(&rx).is_none());
}

#[test]
fn pair_peers_reported_unfiltered() {
    let net = FakeNet::new();
    let (mut host, mut joiner) = (net.node(), net.node());
    let rx = joiner.browse(BrowseFilter { own_tag: None }).unwrap();
    host.announce(&Announce::new("h", 7001, ServiceKind::Pair))
        .unwrap();
    // 无标签的浏览端看不到任何 Clip 服务，但能看到 Pair。
    let mut other = net.node();
    other.announce(&clip("c", tag(3))).unwrap();
    match next(&rx) {
        Some(PeerEvent::Up(p)) => {
            assert_eq!(p.dev, "h");
            assert_eq!(p.kind, ServiceKind::Pair);
            assert_eq!(p.addr.port(), 7001);
        }
        other => panic!("{other:?}"),
    }
    assert!(next(&rx).is_none());
}

#[test]
fn group_tag_depends_on_psk() {
    use wind_sync::crypto::{Dek, Purpose};
    let d1 = Dek::generate();
    let d2 = Dek::generate();
    assert_eq!(group_tag(&d1.lan_psk()), group_tag(&d1.lan_psk()));
    assert_ne!(group_tag(&d1.lan_psk()), group_tag(&d2.lan_psk()));
    let _ = Purpose::Lan;
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// 圈号：同一把密钥恒定、不同密钥不同、只有 6 位 hex；取自带专用标签的 HMAC，
/// 不是 PSK 原文、发现标签或 DEK 的前缀（拿到它推不出、也缩小不了密钥）。
#[test]
fn circle_id_is_short_keyed_hash_of_psk() {
    use wind_sync::crypto::Dek;
    let (d1, d2) = (Dek::generate(), Dek::generate());
    let c1 = circle_id(&d1.lan_psk());
    assert_eq!(c1, circle_id(&d1.lan_psk()), "同一把密钥圈号不变");
    assert_ne!(c1, circle_id(&d2.lan_psk()), "不同密钥圈号不同");
    assert_eq!(c1.len(), 6, "{c1}");
    assert!(
        c1.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );
    let psk = d1.lan_psk();
    let mut mac = <Hmac<sha2::Sha256> as Mac>::new_from_slice(psk.expose()).unwrap();
    mac.update(b"windinput-lan/circle-id");
    assert_eq!(c1, hex(&mac.finalize().into_bytes()[..3]));
    for material in [hex(psk.expose()), hex(&group_tag(&psk))] {
        assert!(!material.starts_with(&c1), "圈号不能是密钥材料的前缀");
    }
}

#[test]
fn filter_logic_matches_spec() {
    let f = filter("me", tag(1));
    let up = |dev: &str, kind| Peer::new(dev, "127.0.0.1:1".parse().unwrap(), kind, "other");
    assert!(f.accepts(&up("x", ServiceKind::Clip { tag: tag(1) })));
    assert!(!f.accepts(&up("x", ServiceKind::Clip { tag: tag(2) })));
    // 设备号与本机相同的别台设备照样报告（撞号要能被看见）；认自己靠实例号
    assert!(f.accepts(&up("me", ServiceKind::Clip { tag: tag(1) })));
    // 一次浏览只看一种服务：带标签的只看剪贴板，不带的只看配对
    assert!(!f.accepts(&up("x", ServiceKind::Pair)));
    let pair = BrowseFilter { own_tag: None };
    assert!(pair.accepts(&up("x", ServiceKind::Pair)));
    assert!(!pair.accepts(&up("x", ServiceKind::Clip { tag: tag(1) })));
}

/// 两台设备号相同的设备（同型号 Android 等）：互相看得见，实例号不同。
#[test]
fn same_dev_on_other_instance_is_reported() {
    let net = FakeNet::new();
    let (mut a, mut b) = (net.node(), net.node());
    let rx_a = a.browse(filter("same", tag(1))).unwrap();
    a.announce(&clip("same", tag(1))).unwrap();
    b.announce(&clip("same", tag(1))).unwrap();
    match next(&rx_a) {
        Some(PeerEvent::Up(p)) => {
            assert_eq!(p.dev, "same");
            assert!(!p.inst.is_empty());
        }
        other => panic!("{other:?}"),
    }
    assert!(next(&rx_a).is_none(), "自己不报告");
    // 配对服务同理
    let rx_pair = a.browse(BrowseFilter { own_tag: None }).unwrap();
    b.stop();
    let mut c = net.node();
    c.announce(&Announce::new("same", 7002, ServiceKind::Pair))
        .unwrap();
    assert!(matches!(next(&rx_pair), Some(PeerEvent::Up(p)) if p.dev == "same"));
}

/// 真 mDNS 后端按实例号认自己：本进程的实例号不报告，别的实例照报（不看设备号）。
#[test]
fn mdns_self_check_uses_instance() {
    let me = instance_id();
    assert_eq!(me.len(), 8);
    assert_eq!(me, instance_id(), "每进程固定");
    assert!(is_own_instance(me));
    assert!(!is_own_instance("00000000"));
    assert!(!is_own_instance(""));
}

#[test]
fn mdns_instance_name_is_unique_per_process() {
    let a = Announce::new("pixel-7", 1, ServiceKind::Pair);
    let name = instance_name(&a);
    assert!(name.starts_with("pixel-7-"), "{name}");
    assert!(name.ends_with(instance_id()), "{name}");
    let long = Announce {
        dev: "x".repeat(200),
        ..a
    };
    assert!(instance_name(&long).len() <= 63);
}

/// 真网络用例（需要多播，默认忽略）。手动：
/// `cargo test -p wind-lan tests::real -- --ignored --nocapture`
#[test]
#[ignore = "需要本机/局域网多播"]
fn real_mdns_roundtrip() {
    let (mut a, mut b) = (MdnsDiscovery::new(), MdnsDiscovery::new());
    let rx = b.browse(filter("rb", tag(9))).unwrap();
    a.announce(&clip("ra", tag(9))).unwrap();
    let got = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("mDNS 未发现");
    assert!(matches!(got, PeerEvent::Up(p) if p.dev == "ra"));
    a.stop();
    b.stop();
}

/// 剪贴板引擎的浏览只看同圈剪贴板服务，配对设备列表的浏览只看配对服务：各查各的，查询报文不翻倍。
#[test]
fn browse_sees_only_its_own_service_kind() {
    let net = FakeNet::new();
    let (mut a, mut b) = (net.node(), net.node());
    let rx_clip = a.browse(filter("a", tag(1))).unwrap();
    b.announce(&Announce::new("b", 7001, ServiceKind::Pair))
        .unwrap();
    assert!(next(&rx_clip).is_none(), "剪贴板引擎不该看到配对服务");
    let mut c = net.node();
    let rx_pair = c.browse(BrowseFilter { own_tag: None }).unwrap();
    assert!(matches!(next(&rx_pair), Some(PeerEvent::Up(p)) if p.kind == ServiceKind::Pair));
    b.stop();
    let mut d = net.node();
    d.announce(&clip("d", tag(1))).unwrap();
    assert!(
        matches!(next(&rx_pair), Some(PeerEvent::Down { .. })),
        "配对服务下线照报"
    );
    assert!(next(&rx_pair).is_none(), "配对列表不该看到剪贴板服务");
}

/// 移动数据、VPN、Wi-Fi 直连与虚拟网卡上不做 mDNS；常见的局域网网卡照用。
#[test]
fn non_lan_interfaces_are_recognized() {
    for n in [
        "rmnet_data0",
        "rmnet0",
        "ccmni1",
        "v4-rmnet_data0",
        "clat4",
        "tun0",
        "ppp0",
        "utun3",
        "wg0",
        "p2p-wlan0-0",
        "p2p0",
        "awdl0",
        "dummy0",
        "docker0",
        "veth12ab",
        "virbr0",
        "vboxnet0",
        "vmnet8",
        "seth_lte0",
        "veth1a2b3c",
        "vEthernet (WSL)",
        "vEthernet (WSL (Hyper-V firewall))",
        "vEthernet (Default Switch)",
        "VETHERNET (default switch)",
        "br-88fe53d49ffc",
    ] {
        assert!(is_non_lan_interface(n), "{n}");
    }
    for n in [
        "wlan0",
        "wlan1",
        "eth0",
        "en0",
        "en1",
        "enp3s0",
        "wlp2s0",
        "br0",
        "ap0",
        "swlan0",
        "Wi-Fi",
        "Ethernet",
        "以太网",
        "br-lan",
        "vmbr0",
        "rndis0",
        "usb0",
        // Hyper-V 外部交换机：物理网卡的局域网地址就挂在这块上
        "vEthernet (External Switch)",
        "vEthernet (Intel(R) Ethernet)",
        // 用户自建、名字带 WSL 的外部交换机（WSL 桥接模式常见）照用
        "vEthernet (WSLBridge)",
        "vEthernet (wsl-external)",
    ] {
        assert!(!is_non_lan_interface(n), "{n}");
    }
}

#[test]
fn announce_carries_version_and_caps_to_peers() {
    let net = FakeNet::new();
    let (mut a, mut b) = (net.node(), net.node());
    let rx = b.browse(filter("b", tag(1))).unwrap();
    let mut ann = clip("a", tag(1));
    ann.proto = 3;
    ann.min = 2;
    ann.caps = Caps::from_tokens(["text", "teleport"]);
    a.announce(&ann).unwrap();
    match next(&rx) {
        Some(PeerEvent::Up(p)) => {
            assert_eq!((p.proto, p.min), (3, 2));
            assert!(p.caps.contains("teleport"));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn update_announce_reemits_up_with_new_caps() {
    let net = FakeNet::new();
    let (mut a, mut b) = (net.node(), net.node());
    let rx = b.browse(filter("b", tag(1))).unwrap();
    let mut ann = clip("a", tag(1));
    ann.caps = Caps::baseline();
    a.announce(&ann).unwrap();
    assert!(matches!(next(&rx), Some(PeerEvent::Up(p)) if !p.caps.contains("files")));
    ann.caps = Caps::local();
    a.update_announce(&ann).unwrap();
    match next(&rx) {
        Some(PeerEvent::Up(p)) => {
            assert_eq!(p.dev, "a");
            assert!(p.caps.contains("files"));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn txt_missing_version_and_caps_default_to_baseline() {
    let none = |_: &str| None;
    assert_eq!(txt_proto(none), (1, 1, Caps::baseline()));
}

#[test]
fn txt_parses_values_and_ignores_unknown_keys() {
    let get = |k: &str| match k {
        "v" => Some("4"),
        "min" => Some("2"),
        "cap" => Some("text,files,teleport"),
        "future" => Some("whatever"),
        _ => None,
    };
    let (v, min, caps) = txt_proto(get);
    assert_eq!((v, min), (4, 2));
    assert_eq!(caps, Caps::from_tokens(["text", "files", "teleport"]));
}

#[test]
fn txt_garbage_numbers_fall_back_to_one() {
    let get = |k: &str| match k {
        "v" => Some("x"),
        "min" => Some("-3"),
        _ => None,
    };
    assert_eq!(txt_proto(get), (1, 1, Caps::baseline()));
}
