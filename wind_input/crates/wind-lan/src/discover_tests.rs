use super::*;
use std::sync::mpsc::Receiver;
use std::time::Duration;

fn tag(b: u8) -> [u8; 8] {
    [b; 8]
}

fn clip(dev: &str, t: [u8; 8]) -> Announce {
    Announce {
        dev: dev.into(),
        port: 7000,
        kind: ServiceKind::Clip { tag: t },
    }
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
    host.announce(&Announce {
        dev: "h".into(),
        port: 7001,
        kind: ServiceKind::Pair,
    })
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

#[test]
fn filter_logic_matches_spec() {
    let f = filter("me", tag(1));
    let up = |dev: &str, kind| Peer {
        dev: dev.into(),
        addr: "127.0.0.1:1".parse().unwrap(),
        kind,
        inst: "other".into(),
    };
    assert!(f.accepts(&up("x", ServiceKind::Clip { tag: tag(1) })));
    assert!(!f.accepts(&up("x", ServiceKind::Clip { tag: tag(2) })));
    // 设备号与本机相同的别台设备照样报告（撞号要能被看见）；认自己靠实例号
    assert!(f.accepts(&up("me", ServiceKind::Clip { tag: tag(1) })));
    assert!(f.accepts(&up("x", ServiceKind::Pair)));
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
    c.announce(&Announce {
        dev: "same".into(),
        port: 7002,
        kind: ServiceKind::Pair,
    })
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
    let a = Announce {
        dev: "pixel-7".into(),
        port: 1,
        kind: ServiceKind::Pair,
    };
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
