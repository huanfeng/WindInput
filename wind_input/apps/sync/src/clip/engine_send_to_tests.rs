//! 「发送到」：只发给选定的一台同圈设备，不广播、不进待补发队列（设计 docs/design/sync-clipboard-cloud-share.md §2）。

use super::image_tests::{IMG, Node, node, offers, png};
use super::*;
use crate::testing::FakeCore;
use wind_lan::{FakeDiscovery, FakeNet};

const TEXT_ON: ClipSettings = ClipSettings {
    images: false,
    ..IMG
};

fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < end, "等待超时: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn texts(core: &FakeCore) -> Vec<String> {
    core.sent
        .lock()
        .unwrap()
        .iter()
        .filter_map(|m| match m {
            FromSync::ClipReceived { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// 在线设备里名字为 `name` 的实例键。
fn key_of(e: &ClipEngine, name: &str) -> String {
    let l = e.peer_list();
    let hits: Vec<_> = l.iter().filter(|p| p.name == name).collect();
    assert_eq!(hits.len(), 1, "{name} 应恰有一台");
    hits[0].key.clone()
}

fn wait_peers(e: &ClipEngine, n: usize) {
    wait_until("发现对端", || e.peer_list().len() == n);
}

#[test]
fn send_to_text_reaches_only_target() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = node(&net, "pc-a", &dek, TEXT_ON);
    let b = node(&net, "pc-b", &dek, TEXT_ON);
    let c = node(&net, "pc-c", &dek, TEXT_ON);
    wait_peers(&a.e, 2);
    let key = key_of(&a.e, "pc-b");
    // 返回 Ok 即目标已回 Ack
    assert_eq!(a.e.send_to(&key, SendWhat::Text("给 b 的".into())), Ok(()));
    assert_eq!(texts(&b.core), ["给 b 的"]);
    std::thread::sleep(Duration::from_millis(300));
    assert!(texts(&c.core).is_empty(), "别的设备不该收到");
    // 不进待补发队列：后上线的设备也不补发
    let d = node(&net, "pc-d", &dek, TEXT_ON);
    wait_peers(&a.e, 3);
    std::thread::sleep(Duration::from_millis(300));
    assert!(texts(&d.core).is_empty(), "定向发送不该补发给新上线的设备");
}

#[test]
fn send_to_rejects_empty_and_overlong_text() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = node(&net, "pc-a", &dek, TEXT_ON);
    let b = node(&net, "pc-b", &dek, TEXT_ON);
    wait_peers(&a.e, 1);
    let key = key_of(&a.e, "pc-b");
    assert_eq!(
        a.e.send_to(&key, SendWhat::Text(" \n ".into())),
        Err(SendError::Empty)
    );
    assert_eq!(
        a.e.send_to(&key, SendWhat::Text("长".repeat(MAX_TEXT))),
        Err(SendError::TooLong {
            max_kb: (MAX_TEXT / 1024) as u32
        })
    );
    assert_eq!(
        a.e.send_to(&key, SendWhat::Image(Vec::new())),
        Err(SendError::Empty)
    );
    std::thread::sleep(Duration::from_millis(200));
    assert!(texts(&b.core).is_empty());
}

#[test]
fn send_to_image_offer_only_target() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = node(&net, "pc-a", &dek, IMG);
    let b = node(&net, "pc-b", &dek, IMG);
    let c = node(&net, "pc-c", &dek, IMG);
    wait_peers(&a.e, 2);
    wait_until("b 发现 a", || b.e.peer_list().len() == 2);
    let img = png(31);
    let key = key_of(&a.e, "pc-b");
    assert_eq!(a.e.send_to(&key, SendWhat::Image(img.clone())), Ok(()));
    let got = offers(&b.core);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].2 as usize, img.len());
    std::thread::sleep(Duration::from_millis(300));
    assert!(offers(&c.core).is_empty(), "别的设备不该收到预告");
    // 目标点选后能取到原图
    assert_eq!(b.e.image_fetcher().fetch(&got[0].1), Ok(img.len()));
    assert_eq!(*b.w.images.lock().unwrap(), [img]);
}

/// 定向发出的图片只给目标取：同圈别的设备拿着 id 来要也不给。
#[test]
fn send_to_image_is_served_only_to_target() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = node(&net, "pc-a", &dek, IMG);
    let b = node(&net, "pc-b", &dek, IMG);
    wait_peers(&a.e, 1);
    let key = key_of(&a.e, "pc-b");
    assert_eq!(a.e.send_to(&key, SendWhat::Image(png(32))), Ok(()));
    let id = offers(&b.core)[0].1.clone();
    let s = TcpStream::connect(("127.0.0.1", a.e.port().unwrap())).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut ch = SecureChannel::connect(s, &dek.lan_psk(), "pc-c").unwrap();
    ch.send(&Msg::ImageGet { id }).unwrap();
    assert!(ch.recv().is_err());
    assert_eq!(a.e.images_served(), 0);
}

#[test]
fn send_to_offline_peer_is_err() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = node(&net, "pc-a", &dek, TEXT_ON);
    assert_eq!(
        a.e.send_to("nobody", SendWhat::Text("x".into())),
        Err(SendError::NoPeer)
    );
    let b = node(&net, "pc-b", &dek, TEXT_ON);
    let _c = node(&net, "pc-c", &dek, TEXT_ON);
    wait_peers(&a.e, 2);
    let key = key_of(&a.e, "pc-b");
    drop(b);
    wait_peers(&a.e, 1);
    assert_eq!(
        a.e.send_to(&key, SendWhat::Text("x".into())),
        Err(SendError::Offline)
    );
}

/// 目标在发送中不应答：到推送时限返回失败，不卡住调用方。
#[test]
fn send_to_unresponsive_peer_fails_within_deadline() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = node(&net, "pc-a", &dek, TEXT_ON);
    a.e.set_deliver_deadline(Duration::from_millis(800));
    let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = l.local_addr().unwrap().port();
    // 接受连接后一声不吭
    std::thread::spawn(move || {
        let held: Vec<TcpStream> = l.incoming().flatten().collect();
        drop(held);
    });
    let mut mute: FakeDiscovery = net.node();
    mute.announce(&Announce {
        dev: "mute".into(),
        port,
        kind: ServiceKind::Clip {
            tag: group_tag(&dek.lan_psk()),
        },
    })
    .unwrap();
    wait_peers(&a.e, 1);
    let key = key_of(&a.e, "mute");
    let t0 = Instant::now();
    assert_eq!(
        a.e.send_to(&key, SendWhat::Text("x".into())),
        Err(SendError::Failed)
    );
    assert!(
        t0.elapsed() < Duration::from_millis(1500),
        "{:?}",
        t0.elapsed()
    );
}

#[test]
fn send_to_too_large_image_err() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let one = ClipSettings {
        image_max_mb: 1,
        ..IMG
    };
    let a = node(&net, "pc-a", &dek, one);
    let b = node(&net, "pc-b", &dek, IMG);
    wait_peers(&a.e, 1);
    let mut big = png(33);
    big.resize((1 << 20) + 1, 7);
    let key = key_of(&a.e, "pc-b");
    assert_eq!(
        a.e.send_to(&key, SendWhat::Image(big)),
        Err(SendError::TooLarge { max_mb: 1 })
    );
    std::thread::sleep(Duration::from_millis(200));
    assert!(offers(&b.core).is_empty());
}

/// 「同步图片」关着也能发（明确操作），目标也取得到原图。
#[test]
fn send_to_ignores_images_toggle() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = node(&net, "pc-a", &dek, TEXT_ON);
    let b = node(&net, "pc-b", &dek, IMG);
    wait_peers(&a.e, 1);
    wait_until("b 发现 a", || b.e.peer_list().len() == 1);
    let img = png(34);
    let key = key_of(&a.e, "pc-b");
    assert_eq!(a.e.send_to(&key, SendWhat::Image(img.clone())), Ok(()));
    let id = offers(&b.core)[0].1.clone();
    assert_eq!(b.e.image_fetcher().fetch(&id), Ok(img.len()));
}

#[test]
fn send_to_disabled_err() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let off = ClipSettings {
        enabled: false,
        ..IMG
    };
    let a = node(&net, "pc-a", &dek, off);
    let _b = node(&net, "pc-b", &dek, IMG);
    assert_eq!(
        a.e.send_to("x", SendWhat::Text("x".into())),
        Err(SendError::Disabled)
    );
    assert_eq!(
        a.e.send_to("x", SendWhat::Image(png(35))),
        Err(SendError::Disabled)
    );
}

/// 两台设备号相同的设备（同型号手机）：按实例定位，只有选中的那台收到。同号同地址在设备表里会合并成一项，
/// 所以第二台放在 127.0.0.2、直接记进设备表（两台不在 a 的假网络上）。
#[test]
#[cfg_attr(target_vendor = "apple", ignore = "macOS 回环默认只有 127.0.0.1")]
fn send_to_same_dev_id_picks_instance() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = node(&net, "pc-a", &dek, TEXT_ON);
    let other = FakeNet::new();
    let p1 = node(&other, "phone", &dek, TEXT_ON);
    let p2 = node(&other, "phone", &dek, TEXT_ON);
    let up = |n: &Node, ip: [u8; 4], inst: &str| {
        a.e.peers.apply(wind_lan::PeerEvent::Up(Peer {
            dev: "phone".into(),
            addr: SocketAddr::from((ip, n.e.port().unwrap())),
            kind: ServiceKind::Clip {
                tag: group_tag(&dek.lan_psk()),
            },
            inst: inst.into(),
        }));
    };
    up(&p1, [127, 0, 0, 1], "i1");
    up(&p2, [127, 0, 0, 2], "i2");
    let l = a.e.peer_list();
    assert_eq!(l.len(), 2);
    assert!(l.iter().all(|p| p.name == "phone"));
    assert_eq!(a.e.send_to("i2", SendWhat::Text("给二".into())), Ok(()));
    assert_eq!(texts(&p2.core), ["给二"]);
    assert_eq!(a.e.send_to("i1", SendWhat::Text("给一".into())), Ok(()));
    assert_eq!(texts(&p1.core), ["给一"]);
    assert_eq!(texts(&p2.core), ["给二"]);
}
