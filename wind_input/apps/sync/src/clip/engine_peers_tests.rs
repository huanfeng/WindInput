//! 对端能力表与按能力发送（设计 docs/design/sync-lan-compat.md）：发送前先看对端公告的能力，
//! 公告还没更新时靠拒收码兜底并记进表里。对端用可编排的假设备，能模拟旧基线版本、能力变化与硬不兼容。

use std::sync::atomic::{AtomicUsize, Ordering};

use super::image_tests::{IMG, Node, node, png};
use super::send_to_tests::{key_of, texts, wait_peers, wait_until};
use super::*;
use wind_lan::{CAP_FILES, CAP_TEXT, FakeDiscovery, FakeNet, PeerEvent};

const PLAIN: CopyFlags = CopyFlags { excluded: false };

fn caps(t: &[&str]) -> Caps {
    Caps::from_tokens(t.iter().copied())
}

fn full() -> Caps {
    caps(&[CAP_TEXT, CAP_FILES])
}

#[derive(Default)]
struct Seen {
    clips: Vec<String>,
    image_offers: Vec<String>,
    file_offers: Vec<String>,
}

struct Shared {
    /// 它实际执行的能力：没有 text 就对 Clip / ImageOffer 回 `code:text_off`，没有 files 就对 FileOffer 回 `code:files_off`。
    caps: Mutex<Caps>,
    /// 握手里自报的能力：与公告同步更新（[`Script::announce`]），所以改了 `caps` 没公告前，本机的表就是过时的。
    hello_caps: Mutex<Caps>,
    seen: Mutex<Seen>,
    /// 收到的 Clip / 预告总数（含被拒的）。
    attempts: AtomicUsize,
}

/// 可编排的同圈对端：能力、版本可调，按 `caps` 回执或拒收。
struct Script {
    sh: Arc<Shared>,
    node: FakeDiscovery,
    dev: String,
    port: u16,
    tag: [u8; 8],
    ver: (u16, u16),
}

impl Script {
    /// 以 `caps` 起一台对端并公告；`ver` 是（proto, min）。
    fn new(net: &FakeNet, dek: &Dek, dev: &str, c: Caps, ver: (u16, u16)) -> Script {
        let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = l.local_addr().unwrap().port();
        let sh = Arc::new(Shared {
            caps: Mutex::new(c.clone()),
            hello_caps: Mutex::new(c),
            seen: Mutex::default(),
            attempts: AtomicUsize::new(0),
        });
        let (shc, psk, name) = (sh.clone(), dek.lan_psk(), dev.to_string());
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let (sh, psk, name) = (shc.clone(), psk.clone(), name.clone());
                std::thread::spawn(move || serve_script(s, &psk, &name, ver, &sh));
            }
        });
        let mut me = Script {
            sh,
            node: net.node(),
            dev: dev.to_string(),
            port,
            tag: group_tag(&dek.lan_psk()),
            ver,
        };
        me.announce();
        me
    }

    fn peer(net: &FakeNet, dek: &Dek, dev: &str, c: Caps) -> Script {
        Script::new(net, dek, dev, c, (PROTO_VERSION, PROTO_MIN))
    }

    /// 把当前能力公告出去（握手自报也随之更新）。
    fn announce(&mut self) {
        let c = lock(&self.sh.caps).clone();
        *lock(&self.sh.hello_caps) = c.clone();
        let mut a = Announce::new(&self.dev, self.port, ServiceKind::Clip { tag: self.tag });
        (a.proto, a.min, a.caps) = (self.ver.0, self.ver.1, c);
        self.node.announce(&a).unwrap();
    }

    /// 只改它实际执行的能力，不公告：模拟 mDNS 传播延迟。
    fn set_caps_silently(&self, c: Caps) {
        *lock(&self.sh.caps) = c;
    }

    fn set_caps(&mut self, c: Caps) {
        self.set_caps_silently(c);
        self.announce();
    }

    fn clips(&self) -> Vec<String> {
        lock(&self.sh.seen).clips.clone()
    }

    fn image_offers(&self) -> usize {
        lock(&self.sh.seen).image_offers.len()
    }

    fn file_offers(&self) -> usize {
        lock(&self.sh.seen).file_offers.len()
    }

    fn attempts(&self) -> usize {
        self.sh.attempts.load(Ordering::SeqCst)
    }

    /// 以 `hello` 向 `a` 拨一条连接发文字（它作为发送方）。
    fn send_clip(&self, a: &ClipEngine, dek: &Dek, hello: Hello, text: &str) {
        let s = TcpStream::connect(("127.0.0.1", a.port().unwrap())).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut ch = SecureChannel::connect(s, &dek.lan_psk(), hello).unwrap();
        let id = format!("{}-1-{}", self.dev, text.len());
        ch.send(&Msg::Clip(ClipItem {
            id: id.clone(),
            from: self.dev.clone(),
            ts: 1,
            text: text.into(),
        }))
        .unwrap();
        assert_eq!(ch.recv().unwrap(), Msg::Ack { id });
    }
}

fn serve_script(s: TcpStream, psk: &LanPsk, dev: &str, ver: (u16, u16), sh: &Shared) {
    let hello = Hello {
        dev: dev.into(),
        proto: ver.0,
        min: ver.1,
        caps: lock(&sh.hello_caps).clone(),
    };
    let Ok(mut ch) = SecureChannel::accept(s, psk, hello) else {
        return;
    };
    while let Ok(m) = ch.recv() {
        let c = lock(&sh.caps).clone();
        let (id, off, code) = match &m {
            Msg::Clip(i) => (
                i.id.clone(),
                !c.contains(CAP_TEXT),
                wind_lan::REJECT_TEXT_OFF,
            ),
            Msg::ImageOffer(o) => (
                o.id.clone(),
                !c.contains(CAP_TEXT),
                wind_lan::REJECT_TEXT_OFF,
            ),
            Msg::FileOffer(o) => (
                o.id.clone(),
                !c.contains(CAP_FILES),
                wind_lan::REJECT_FILES_OFF,
            ),
            _ => continue,
        };
        sh.attempts.fetch_add(1, Ordering::SeqCst);
        let reply = if off {
            Msg::Reject {
                id,
                reason: code.into(),
            }
        } else {
            let mut seen = lock(&sh.seen);
            match m {
                Msg::Clip(i) => seen.clips.push(i.text),
                Msg::ImageOffer(_) => seen.image_offers.push(id.clone()),
                _ => seen.file_offers.push(id.clone()),
            }
            Msg::Ack { id }
        };
        if ch.send(&reply).is_err() {
            return;
        }
    }
}

fn settle() {
    std::thread::sleep(Duration::from_millis(300));
}

fn info_of(e: &ClipEngine, name: &str) -> PeerInfo {
    e.peer_list().into_iter().find(|p| p.name == name).unwrap()
}

fn wait_info(e: &ClipEngine, name: &str, what: &str, f: impl Fn(&PeerInfo) -> bool) {
    wait_until(what, || {
        e.peer_list().iter().any(|p| p.name == name && f(p))
    });
}

fn a_node(net: &FakeNet, dek: &Dek) -> Node {
    node(net, "pc-a", dek, IMG)
}

/// 旧基线对端（不带 caps ⇒ 只有 text）：文字照常双向；向它发文件在发送前就被拦下，也不影响随后的文字。
#[test]
fn baseline_peer_keeps_text_sync_and_refuses_files_upfront() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = a_node(&net, &dek);
    let old = Script::peer(&net, &dek, "old-b", caps(&[CAP_TEXT]));
    wait_peers(&a.e, 1);
    let i = info_of(&a.e, "old-b");
    assert!(i.text && !i.files && i.compat);

    a.e.on_local_copy("去程", PLAIN);
    wait_until("旧设备收到", || old.clips() == ["去程"]);
    old.send_clip(
        &a.e,
        &dek,
        Hello {
            caps: caps(&[CAP_TEXT]),
            ..Hello::local("old-b")
        },
        "回程",
    );
    wait_until("本机收到", || texts(&a.core) == ["回程"]);

    let key = key_of(&a.e, "old-b");
    for what in [SendWhat::Text("x".into()), SendWhat::Image(png(2))] {
        assert_eq!(a.e.send_to(&key, what), Err(SendError::PeerNoFiles));
    }
    assert_eq!(old.file_offers(), 0, "文件预告不该发过去");
    a.e.on_local_copy("再复制", PLAIN);
    wait_until("文字不受影响", || old.clips() == ["去程", "再复制"]);
}

/// 对端把文字关了（更新了公告）：不再发给它；再打开后补发窗口内的，已收到的不重复。
#[test]
fn peer_text_off_by_announce_skips_then_resumes_without_duplicates() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = a_node(&net, &dek);
    let mut p = Script::peer(&net, &dek, "pc-b", full());
    wait_peers(&a.e, 1);
    a.e.on_local_copy("一", PLAIN);
    wait_until("收到一", || p.clips() == ["一"]);

    p.set_caps(caps(&[CAP_FILES]));
    wait_info(&a.e, "pc-b", "本机得知对端关了文字", |i| {
        !i.text && i.files
    });
    a.e.on_local_copy("二", PLAIN);
    a.e.on_local_image(&png(3), PLAIN);
    settle();
    assert_eq!(p.clips(), ["一"]);
    assert_eq!(p.image_offers(), 0);
    assert_eq!(p.attempts(), 1, "关着的设备一次都不该试");

    p.set_caps(full());
    wait_until("补发窗口内的", || p.clips() == ["一", "二"]);
    settle();
    assert_eq!(p.clips(), ["一", "二"], "已收到的「一」不重复");
}

/// 公告还没更新（延迟）：发过去被回 `code:text_off`，本机记下、之后不再发，也不报格式错误。
#[test]
fn text_off_reject_is_recorded_and_stops_further_sends() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = a_node(&net, &dek);
    let mut p = Script::peer(&net, &dek, "pc-b", full());
    wait_peers(&a.e, 1);
    p.set_caps_silently(caps(&[CAP_FILES]));
    a.e.on_local_copy("被拒", PLAIN);
    wait_info(&a.e, "pc-b", "表里记为关", |i| !i.text);
    assert_eq!(p.attempts(), 1);
    a.e.on_local_copy("不再发", PLAIN);
    a.e.on_local_image(&png(4), PLAIN);
    settle();
    assert_eq!(p.attempts(), 1, "记为关之后不再发");
    assert!(p.clips().is_empty());
    // 迟到的「关」公告到了（与表里一致），之后对端再开启：不是连接故障、没进退避，立即补发
    p.set_caps(caps(&[CAP_FILES]));
    settle();
    assert_eq!(p.attempts(), 1);
    p.set_caps(full());
    wait_until("补发", || p.clips() == ["被拒", "不再发"]);
}

/// 同上，文件互传：回 `code:files_off` ⇒ `PeerNoFiles`，表里记为关，后续发送前就拦下。
#[test]
fn files_off_reject_maps_to_peer_no_files_and_is_recorded() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = a_node(&net, &dek);
    let p = Script::peer(&net, &dek, "pc-b", full());
    wait_peers(&a.e, 1);
    p.set_caps_silently(caps(&[CAP_TEXT]));
    let key = key_of(&a.e, "pc-b");
    assert_eq!(
        a.e.send_to(&key, SendWhat::Text("x".into())),
        Err(SendError::PeerNoFiles)
    );
    assert_eq!(p.attempts(), 1);
    wait_info(&a.e, "pc-b", "表里记为关", |i| !i.files && i.text);
    assert_eq!(
        a.e.send_to(&key, SendWhat::Image(png(5))),
        Err(SendError::PeerNoFiles)
    );
    assert_eq!(p.attempts(), 1, "第二次在发送前就拦下");
}

#[cfg(feature = "any-file")]
#[test]
fn files_off_reject_writes_reason_into_file_transfer_state() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = a_node(&net, &dek);
    let p = Script::peer(&net, &dek, "pc-b", full());
    wait_peers(&a.e, 1);
    p.set_caps_silently(caps(&[CAP_TEXT]));
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("a.bin");
    std::fs::write(&f, b"abc").unwrap();
    let key = key_of(&a.e, "pc-b");
    let what = SendWhat::File {
        source: FileSource::Path(f),
        name: "a.bin".into(),
    };
    assert_eq!(a.e.send_to(&key, what), Err(SendError::PeerNoFiles));
    wait_until("发送记录写明原因", || {
        a.core.sent.lock().unwrap().iter().any(|m| {
            matches!(m, FromSync::TransferState { reason: Some(r), .. } if r == "对方未开启文件互传")
        })
    });
}

/// 硬不兼容的对端：仍在列表里（compat=false，text/files 都为 false）；向它发得到 `PeerIncompatible`；
/// 其它兼容对端的收发不受影响。
#[test]
fn incompatible_peer_is_listed_refused_and_does_not_disturb_others() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = a_node(&net, &dek);
    let future = Script::new(
        &net,
        &dek,
        "future",
        full(),
        (PROTO_VERSION + 1, PROTO_VERSION + 1),
    );
    let ok = Script::peer(&net, &dek, "pc-ok", full());
    wait_peers(&a.e, 2);
    let i = info_of(&a.e, "future");
    assert!(!i.compat && !i.text && !i.files);
    assert!(info_of(&a.e, "pc-ok").compat);

    a.e.on_local_copy("给兼容的", PLAIN);
    wait_until("兼容的收到", || ok.clips() == ["给兼容的"]);
    let key = key_of(&a.e, "future");
    assert_eq!(
        a.e.send_to(&key, SendWhat::Text("x".into())),
        Err(SendError::PeerIncompatible)
    );
    assert_eq!(
        a.e.send_to(&key_of(&a.e, "pc-ok"), SendWhat::Text("y".into())),
        Ok(())
    );
    assert_eq!(future.attempts(), 0);
    assert!(future.clips().is_empty());
}

/// 本机切换子开关后，公告的 `cap` 随之更新；设置没变不重复公告；新连接握手自报的能力也跟着变。
#[test]
fn local_caps_follow_settings_in_announce_and_hello() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = a_node(&net, &dek);
    let mut watcher = net.node();
    let rx = watcher
        .browse(BrowseFilter {
            own_tag: Some(group_tag(&dek.lan_psk())),
        })
        .unwrap();
    let next = |why: &str| match rx.recv_timeout(Duration::from_secs(5)) {
        Ok(PeerEvent::Up(p)) => p.caps,
        other => panic!("{why}: {other:?}"),
    };
    assert_eq!(next("初始"), full());

    let s = |text, files| ClipSettings { text, files, ..IMG };
    a.e.set_settings(s(true, false));
    assert_eq!(next("关文件"), caps(&[CAP_TEXT]));
    a.e.set_settings(s(false, true));
    assert_eq!(next("关文字"), caps(&[CAP_FILES]));
    a.e.set_settings(s(false, true));
    assert!(
        rx.recv_timeout(Duration::from_millis(300)).is_err(),
        "设置没变不该重复公告"
    );
    // 其它设置变了、能力没变：同样不公告
    a.e.set_settings(ClipSettings {
        auto_write: true,
        ..s(false, true)
    });
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());

    let st = TcpStream::connect(("127.0.0.1", a.e.port().unwrap())).unwrap();
    let ch = SecureChannel::connect(st, &dek.lan_psk(), "probe").unwrap();
    assert_eq!(ch.peer_hello().caps, caps(&[CAP_FILES]));
    a.e.set_settings(IMG);
    assert_eq!(next("全开"), full());
}

/// 对端拨进来的握手比公告新：表里该设备的能力随之刷新。
#[test]
fn inbound_handshake_refreshes_peer_caps() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = a_node(&net, &dek);
    let p = Script::peer(&net, &dek, "pc-b", full());
    wait_peers(&a.e, 1);
    p.send_clip(
        &a.e,
        &dek,
        Hello {
            caps: caps(&[CAP_TEXT]),
            ..Hello::local("pc-b")
        },
        "x",
    );
    wait_info(&a.e, "pc-b", "握手刷新能力", |i| i.text && !i.files);
}

// ---- 设备表本身 ----

fn peer(inst: &str, ip: u8, port: u16, c: Caps) -> Peer {
    let mut p = Peer::new(
        "pc-b",
        SocketAddr::from(([127, 0, 0, ip], port)),
        ServiceKind::Clip { tag: [1; 8] },
        inst,
    );
    p.caps = c;
    p
}

#[test]
fn table_updates_caps_in_place_and_keeps_marks_across_identical_up() {
    use super::super::peers::Change;
    let t = PeerTable::default();
    let p = peer("i1", 1, 9000, full());
    assert_eq!(t.apply(PeerEvent::Up(p.clone())), Change::Added);
    assert_eq!(t.apply(PeerEvent::Up(p.clone())), Change::None);
    t.mark_off(&p.addr, CAP_TEXT);
    assert!(!t.clip()[0].caps.contains(CAP_TEXT));
    // mDNS 缓存刷新带来同样的公告：纠正不丢
    assert_eq!(t.apply(PeerEvent::Up(p.clone())), Change::None);
    assert!(!t.clip()[0].caps.contains(CAP_TEXT));
    // 公告内容变了：就地更新（不新增一条），纠正作废
    let q = peer("i1", 1, 9000, caps(&[CAP_TEXT]));
    match t.apply(PeerEvent::Up(q)) {
        Change::Updated(old) => assert!(!old.caps.contains(CAP_TEXT), "变化前是被纠正过的样子"),
        c => panic!("{c:?}"),
    }
    assert_eq!(t.clip().len(), 1);
    assert!(t.clip()[0].caps.contains(CAP_TEXT));
    assert!(!t.clip()[0].caps.contains(CAP_FILES));
}

#[test]
fn table_lookup_by_inst_or_unique_dev_and_refresh_by_hello() {
    let t = PeerTable::default();
    t.apply(PeerEvent::Up(peer("i1", 1, 9000, full())));
    assert_eq!(t.lookup("i1").unwrap().port_of(), 9000);
    assert_eq!(t.lookup("pc-b").unwrap().inst, "i1");
    t.apply(PeerEvent::Up(peer("i2", 2, 9001, full())));
    assert!(t.lookup("pc-b").is_none(), "设备号撞了不猜");
    assert!(t.lookup("i2").is_some());
    let h = Hello {
        caps: caps(&[CAP_TEXT]),
        ..Hello::local("pc-b")
    };
    t.refresh_hello(Some(&SocketAddr::from(([127, 0, 0, 2], 9001))), None, &h);
    assert!(!t.lookup("i2").unwrap().caps.contains(CAP_FILES));
    assert!(t.lookup("i1").unwrap().caps.contains(CAP_FILES));
    // 设备号不符的握手不刷新
    let other = Hello::local("someone-else");
    t.refresh_hello(
        Some(&SocketAddr::from(([127, 0, 0, 1], 9000))),
        None,
        &other,
    );
    assert!(t.lookup("i1").unwrap().caps.contains(CAP_FILES));
}

trait PortOf {
    fn port_of(&self) -> u16;
}

impl PortOf for Peer {
    fn port_of(&self) -> u16 {
        self.addr.port()
    }
}
