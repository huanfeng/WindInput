//! 「发送到」：只发给选定的一台同圈设备，不广播、不进待补发队列（设计 docs/design/sync-clipboard-cloud-share.md §2）。
//! 发出的是 [`FileOffer`]，正文由目标按 id 取（docs/design/sync-transfer.md）；接收端落盘另有用例。

use super::image_tests::{IMG, Node, node, offers, png};
use super::*;
use crate::clip::image_cache::Audience;
use crate::testing::FakeCore;
use wind_lan::{FakeDiscovery, FakeNet, FileKind, FileOffer};

pub(super) const TEXT_ON: ClipSettings = ClipSettings {
    enabled: true,
    auto_write: false,
    images: false,
    notify: wind_sync_ipc::ClipNotify::Full,
    image_max_mb: wind_sync_ipc::CLIP_IMAGE_DEFAULT_MB,
    recv_dir: String::new(),
    auto_accept_mb: wind_sync_ipc::CLIP_AUTO_ACCEPT_DEFAULT_MB,
    file_max_mb: wind_sync_ipc::CLIP_FILE_MAX_DEFAULT_MB,
};

pub(super) fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < end, "等待超时: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub(super) fn texts(core: &FakeCore) -> Vec<String> {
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
pub(super) fn key_of(e: &ClipEngine, name: &str) -> String {
    let l = e.peer_list();
    let hits: Vec<_> = l.iter().filter(|p| p.name == name).collect();
    assert_eq!(hits.len(), 1, "{name} 应恰有一台");
    hits[0].key.clone()
}

pub(super) fn wait_peers(e: &ClipEngine, n: usize) {
    wait_until("发现对端", || e.peer_list().len() == n);
}

/// 缓存里这一条的用途；没有为 None。
pub(super) fn cached(n: &Node, id: &str) -> Option<Audience> {
    lock(&n.e.inbox.share().cache)
        .as_ref()
        .unwrap()
        .audience(id)
}

pub(super) fn cache_len(n: &Node) -> usize {
    lock(&n.e.inbox.share().cache).as_ref().unwrap().len()
}

pub(super) fn wait_prefetched(n: &Node, id: &str) {
    wait_until("预取到原图", || {
        cached(n, id) == Some(Audience::Received)
    });
}

/// 接受连接后一声不吭的同圈对端。
pub(super) fn mute_peer(net: &FakeNet, dek: &Dek, dev: &str) -> FakeDiscovery {
    let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let held: Vec<TcpStream> = l.incoming().flatten().collect();
        drop(held);
    });
    let mut node = net.node();
    node.announce(&Announce {
        dev: dev.into(),
        port,
        kind: ServiceKind::Clip {
            tag: group_tag(&dek.lan_psk()),
        },
    })
    .unwrap();
    node
}

/// 把一台对端直接记进 `e` 的设备表（不同地址、指定实例号）。
pub(super) fn inject(e: &ClipEngine, dek: &Dek, dev: &str, ip: [u8; 4], port: u16, inst: &str) {
    e.peers.apply(wind_lan::PeerEvent::Up(Peer {
        dev: dev.into(),
        addr: SocketAddr::from((ip, port)),
        kind: ServiceKind::Clip {
            tag: group_tag(&dek.lan_psk()),
        },
        inst: inst.into(),
    }));
}

/// 只收 [`FileOffer`] 并回执的假对端：不取正文（接收端落盘不在这里测），收到的预告记下来。
pub(super) struct Capture {
    pub(super) got: Arc<Mutex<Vec<FileOffer>>>,
    pub(super) port: u16,
    _node: Option<FakeDiscovery>,
}

impl Capture {
    pub(super) fn offers(&self) -> Vec<FileOffer> {
        self.got.lock().unwrap().clone()
    }
}

/// 在 `ip` 上起一台假对端；给了 `net` 就以 `dev` 公告（只在 127.0.0.1 上用），否则由调用方 [`inject`]。
pub(super) fn capture_peer(net: Option<&FakeNet>, dek: &Dek, dev: &str, ip: [u8; 4]) -> Capture {
    let l = TcpListener::bind(SocketAddr::from((ip, 0))).unwrap();
    let port = l.local_addr().unwrap().port();
    let got = Arc::new(Mutex::new(Vec::new()));
    let (g, psk, me) = (got.clone(), dek.lan_psk(), dev.to_string());
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let (g, psk, me) = (g.clone(), psk.clone(), me.clone());
            std::thread::spawn(move || {
                let Ok(mut ch) = SecureChannel::accept(s, &psk, &me) else {
                    return;
                };
                while let Ok(m) = ch.recv() {
                    if let Msg::FileOffer(o) = m {
                        let id = o.id.clone();
                        g.lock().unwrap().push(o);
                        if ch.send(&Msg::Ack { id }).is_err() {
                            return;
                        }
                    }
                }
            });
        }
    });
    let node = net.map(|net| {
        let mut node = net.node();
        node.announce(&Announce {
            dev: dev.into(),
            port,
            kind: ServiceKind::Clip {
                tag: group_tag(&dek.lan_psk()),
            },
        })
        .unwrap();
        node
    });
    Capture {
        got,
        port,
        _node: node,
    }
}

/// 以 `dev` 的身份（从 127.0.0.1）向 `a` 取 `id` 的正文；被拒（关连接）为 None。
pub(super) fn fetch_as(a: &ClipEngine, dek: &Dek, dev: &str, id: &str) -> Option<Vec<u8>> {
    let s = TcpStream::connect(("127.0.0.1", a.port().unwrap())).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut ch = SecureChannel::connect(s, &dek.lan_psk(), dev).unwrap();
    ch.send(&Msg::ImageGet { id: id.into() }).unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    recv_image(&mut ch, id, MAX_IMAGE as u64, end).ok()
}

/// 名字形如 `<前缀><yyyyMMdd-HHmmss>.<ext>`。
fn stamped(name: &str, prefix: &str, ext: &str) -> bool {
    let Some(mid) = name
        .strip_prefix(prefix)
        .and_then(|r| r.strip_suffix(&format!(".{ext}")))
    else {
        return false;
    };
    let b = mid.as_bytes();
    b.len() == 15
        && b[8] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 8 || c.is_ascii_digit())
}

/// 最小的 JPEG 头加垃圾：嗅探认得、解不出缩略图。
fn jpeg(seed: u8) -> Vec<u8> {
    let mut b = b"\xff\xd8\xff\xe0".to_vec();
    b.extend((0..2000u32).map(|i| (i as u8).wrapping_mul(seed)));
    b
}

#[test]
fn send_to_text_reaches_only_target() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = node(&net, "pc-a", &dek, TEXT_ON);
    let b = capture_peer(Some(&net), &dek, "pc-b", [127, 0, 0, 1]);
    let c = capture_peer(Some(&net), &dek, "pc-c", [127, 0, 0, 1]);
    wait_peers(&a.e, 2);
    let key = key_of(&a.e, "pc-b");
    // 返回 Ok 即目标已回 Ack
    assert_eq!(a.e.send_to(&key, SendWhat::Text("给 b 的".into())), Ok(()));
    let got = b.offers();
    assert_eq!(got.len(), 1);
    let o = &got[0];
    assert_eq!(o.kind, FileKind::Text);
    assert_eq!(o.mime, "text/plain");
    assert_eq!(o.from, "pc-a");
    assert_eq!(o.size, "给 b 的".len() as u64);
    assert!(stamped(&o.name, "文本-", "txt"), "{}", o.name);
    assert!(o.thumb_png.is_empty());
    // 正文经取数路径给目标，别的设备拿着 id 也取不到
    assert_eq!(
        fetch_as(&a.e, &dek, "pc-b", &o.id),
        Some("给 b 的".as_bytes().to_vec())
    );
    assert_eq!(fetch_as(&a.e, &dek, "pc-c", &o.id), None);
    std::thread::sleep(Duration::from_millis(300));
    assert!(c.offers().is_empty(), "别的设备不该收到");
    // 不进待补发队列：后上线的设备也不补发
    let d = capture_peer(Some(&net), &dek, "pc-d", [127, 0, 0, 1]);
    wait_peers(&a.e, 3);
    std::thread::sleep(Duration::from_millis(300));
    assert!(d.offers().is_empty(), "定向发送不该补发给新上线的设备");
}

#[test]
fn send_to_rejects_empty_and_overlong_text() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = node(&net, "pc-a", &dek, TEXT_ON);
    let b = capture_peer(Some(&net), &dek, "pc-b", [127, 0, 0, 1]);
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
    assert!(b.offers().is_empty());
    assert_eq!(cache_len(&a), 0);
}

/// 恰好到单条上限的文字照发：缓存的单张上限不误拒。
#[test]
fn send_to_max_text_is_cached_and_served() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = node(&net, "pc-a", &dek, TEXT_ON);
    let b = capture_peer(Some(&net), &dek, "pc-b", [127, 0, 0, 1]);
    wait_peers(&a.e, 1);
    let text = "a".repeat(MAX_TEXT);
    assert_eq!(
        a.e.send_to(&key_of(&a.e, "pc-b"), SendWhat::Text(text.clone())),
        Ok(())
    );
    let o = &b.offers()[0];
    assert_eq!(o.size, MAX_TEXT as u64);
    assert_eq!(
        cached(&a, &o.id),
        Some(Audience::Only {
            dev: "pc-b".into(),
            inst: key_of(&a.e, "pc-b"),
            ip: None,
        })
    );
    assert_eq!(fetch_as(&a.e, &dek, "pc-b", &o.id), Some(text.into_bytes()));
}

/// 图片按魔数认格式，原样发出：JPEG 不转 PNG，名字按格式给扩展名；解不出缩略图就不带。
#[test]
fn send_to_jpeg_offers_sniffed_mime() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = node(&net, "pc-a", &dek, IMG);
    let b = capture_peer(Some(&net), &dek, "pc-b", [127, 0, 0, 1]);
    let c = capture_peer(Some(&net), &dek, "pc-c", [127, 0, 0, 1]);
    wait_peers(&a.e, 2);
    let img = jpeg(3);
    assert_eq!(
        a.e.send_to(&key_of(&a.e, "pc-b"), SendWhat::Image(img.clone())),
        Ok(())
    );
    let got = b.offers();
    assert_eq!(got.len(), 1);
    let o = &got[0];
    assert_eq!(o.kind, FileKind::Image);
    assert_eq!(o.mime, "image/jpeg");
    assert!(stamped(&o.name, "图片-", "jpg"), "{}", o.name);
    assert_eq!(o.size, img.len() as u64);
    assert!(o.thumb_png.is_empty());
    assert_eq!(fetch_as(&a.e, &dek, "pc-b", &o.id), Some(img));
    std::thread::sleep(Duration::from_millis(300));
    assert!(c.offers().is_empty(), "别的设备不该收到预告");
}

/// PNG 能解码：带缩略图。
#[test]
fn send_to_png_offer_has_thumbnail() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = node(&net, "pc-a", &dek, IMG);
    let b = capture_peer(Some(&net), &dek, "pc-b", [127, 0, 0, 1]);
    wait_peers(&a.e, 1);
    let img = png(31);
    assert_eq!(
        a.e.send_to(&key_of(&a.e, "pc-b"), SendWhat::Image(img.clone())),
        Ok(())
    );
    let o = &b.offers()[0];
    assert_eq!(o.mime, "image/png");
    assert!(stamped(&o.name, "图片-", "png"), "{}", o.name);
    assert!(!o.thumb_png.is_empty());
    assert_eq!(fetch_as(&a.e, &dek, "pc-b", &o.id), Some(img));
}

/// 认不出的字节不发：不预告、不留缓存。
#[test]
fn send_to_unknown_image_bytes_failed() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = node(&net, "pc-a", &dek, IMG);
    let b = capture_peer(Some(&net), &dek, "pc-b", [127, 0, 0, 1]);
    wait_peers(&a.e, 1);
    assert_eq!(
        a.e.send_to(&key_of(&a.e, "pc-b"), SendWhat::Image(vec![1, 2, 3, 4])),
        Err(SendError::Failed)
    );
    std::thread::sleep(Duration::from_millis(200));
    assert!(b.offers().is_empty());
    assert_eq!(cache_len(&a), 0);
}

/// 定向发出的图片只给目标取：同圈别的设备拿着 id 来要也不给。
#[test]
fn send_to_image_is_served_only_to_target() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = node(&net, "pc-a", &dek, IMG);
    let b = capture_peer(Some(&net), &dek, "pc-b", [127, 0, 0, 1]);
    wait_peers(&a.e, 1);
    let key = key_of(&a.e, "pc-b");
    assert_eq!(a.e.send_to(&key, SendWhat::Image(png(32))), Ok(()));
    let id = b.offers()[0].id.clone();
    assert_eq!(fetch_as(&a.e, &dek, "pc-c", &id), None);
    assert_eq!(a.e.images_served(), 0);
    assert_eq!(fetch_as(&a.e, &dek, "pc-b", &id), Some(png(32)));
    assert_eq!(a.e.images_served(), 1);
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
    let _mute = mute_peer(&net, &dek, "mute");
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
    let b = capture_peer(Some(&net), &dek, "pc-b", [127, 0, 0, 1]);
    wait_peers(&a.e, 1);
    let mut big = png(33);
    big.resize((1 << 20) + 1, 7);
    let key = key_of(&a.e, "pc-b");
    assert_eq!(
        a.e.send_to(&key, SendWhat::Image(big)),
        Err(SendError::TooLarge { max_mb: 1 })
    );
    std::thread::sleep(Duration::from_millis(200));
    assert!(b.offers().is_empty());
    assert_eq!(cache_len(&a), 0);
}

/// 「同步图片」关着也能发（明确操作），目标也取得到原图。
#[test]
fn send_to_ignores_images_toggle() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = node(&net, "pc-a", &dek, TEXT_ON);
    let b = capture_peer(Some(&net), &dek, "pc-b", [127, 0, 0, 1]);
    wait_peers(&a.e, 1);
    let img = png(34);
    let key = key_of(&a.e, "pc-b");
    assert_eq!(a.e.send_to(&key, SendWhat::Image(img.clone())), Ok(()));
    let id = b.offers()[0].id.clone();
    assert_eq!(fetch_as(&a.e, &dek, "pc-b", &id), Some(img));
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
/// 所以第二台放在 127.0.0.2、直接记进设备表。
#[test]
#[cfg_attr(target_vendor = "apple", ignore = "macOS 回环默认只有 127.0.0.1")]
fn send_to_same_dev_id_picks_instance() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = node(&net, "pc-a", &dek, TEXT_ON);
    let p1 = capture_peer(None, &dek, "phone", [127, 0, 0, 1]);
    let p2 = capture_peer(None, &dek, "phone", [127, 0, 0, 2]);
    inject(&a.e, &dek, "phone", [127, 0, 0, 1], p1.port, "i1");
    inject(&a.e, &dek, "phone", [127, 0, 0, 2], p2.port, "i2");
    let l = a.e.peer_list();
    assert_eq!(l.len(), 2);
    assert!(l.iter().all(|p| p.name == "phone"));
    assert_eq!(a.e.send_to("i2", SendWhat::Text("给二".into())), Ok(()));
    assert_eq!(p2.offers().len(), 1);
    assert!(p1.offers().is_empty());
    assert_eq!(a.e.send_to("i1", SendWhat::Text("给一".into())), Ok(()));
    assert_eq!(p1.offers().len(), 1);
    assert_eq!(p2.offers().len(), 1);
}

/// 定向图片预告（`direct`）：发送端已改走 [`FileOffer`]，这里直接把原图放进 `a` 的缓存、把预告注入 `b`。
fn direct_offer(a: &Node, b: &mut Node, img: &[u8]) -> String {
    let id = new_id("pc-a", now_ms());
    let aud = Audience::Only {
        dev: "pc-b".into(),
        inst: key_of(&a.e, "pc-b"),
        ip: None,
    };
    lock(&a.e.inbox.share().cache)
        .as_mut()
        .unwrap()
        .put_for(&id, img, aud)
        .unwrap();
    let r = b.e.on_inbound(
        "pc-a",
        Msg::ImageOffer(ImageOffer {
            id: id.clone(),
            from: "pc-a".into(),
            ts: 1,
            size: img.len() as u32,
            thumb_png: Vec::new(),
            direct: true,
        }),
    );
    assert!(matches!(r, Some(Msg::Ack { .. })));
    id
}

/// 接收方收到定向预告即在后台把原图取到本机缓存：发送方随后停掉，点选照样写得进剪贴板。
#[test]
fn direct_offer_is_prefetched_and_fetchable_after_sender_stops() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = node(&net, "pc-a", &dek, IMG);
    let mut b = node(&net, "pc-b", &dek, IMG);
    wait_peers(&a.e, 1);
    wait_peers(&b.e, 1);
    let img = png(41);
    let id = direct_offer(&a, &mut b, &img);
    wait_prefetched(&b, &id);
    assert!(b.w.images.lock().unwrap().is_empty(), "预取不写剪贴板");
    drop(a);
    assert_eq!(b.e.image_fetcher().fetch(&id), Ok(img.len()));
    assert_eq!(*b.w.images.lock().unwrap(), [img]);
}

/// 预取到的原图只在本机用，不当作本机的图片给别人取。
#[test]
fn prefetched_image_is_not_served_onwards() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = node(&net, "pc-a", &dek, IMG);
    let mut b = node(&net, "pc-b", &dek, IMG);
    wait_peers(&a.e, 1);
    wait_peers(&b.e, 1);
    let id = direct_offer(&a, &mut b, &png(42));
    wait_prefetched(&b, &id);
    let s = TcpStream::connect(("127.0.0.1", b.e.port().unwrap())).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut ch = SecureChannel::connect(s, &dek.lan_psk(), "pc-c").unwrap();
    ch.send(&Msg::ImageGet { id }).unwrap();
    assert!(ch.recv().is_err());
    assert_eq!(b.e.images_served(), 0);
}

/// 广播的预告照旧：不预取。
#[test]
fn broadcast_offer_is_not_prefetched() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = node(&net, "pc-a", &dek, IMG);
    let b = node(&net, "pc-b", &dek, IMG);
    wait_peers(&a.e, 1);
    wait_peers(&b.e, 1);
    a.e.on_local_image(&png(43), CopyFlags::default());
    wait_until("b 收到预告", || offers(&b.core).len() == 1);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(cache_len(&b), 0);
    assert_eq!(a.e.images_served(), 0);
}

/// 接收方关着「同步图片」：定向预告照旧忽略（回执、不列出、不预取）。
#[test]
fn direct_offer_ignored_when_receiver_images_off() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = node(&net, "pc-a", &dek, IMG);
    let mut b = node(&net, "pc-b", &dek, TEXT_ON);
    wait_peers(&a.e, 1);
    direct_offer(&a, &mut b, &png(44));
    std::thread::sleep(Duration::from_millis(300));
    assert!(offers(&b.core).is_empty());
    assert_eq!(cache_len(&b), 0);
    assert_eq!(a.e.images_served(), 0);
}

/// 时限已过、没真正尝试的「发送到」：回失败，但不算推送失败、不让目标退避。
#[test]
fn expired_send_to_is_not_counted_as_failure() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = node(&net, "pc-a", &dek, TEXT_ON);
    let _mute = mute_peer(&net, &dek, "mute");
    let b = node(&net, "pc-b", &dek, TEXT_ON);
    wait_peers(&a.e, 2);
    // 广播卡在不应答的对端上 1.5 秒，期间排队的「发送到」只给 0.3 秒
    a.e.set_deliver_deadline(Duration::from_millis(1500));
    a.e.on_local_copy("广播", CopyFlags::default());
    std::thread::sleep(Duration::from_millis(50));
    a.e.set_deliver_deadline(Duration::from_millis(300));
    let key = key_of(&a.e, "pc-b");
    assert_eq!(
        a.e.send_to(&key, SendWhat::Text("定向".into())),
        Err(SendError::Failed)
    );
    wait_until("广播结束", || {
        a.e.stats().push_failures.load(Ordering::SeqCst) >= 1
    });
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(a.e.stats().push_failures.load(Ordering::SeqCst), 1);
    assert_eq!(texts(&b.core), ["广播"], "过期的不该再发出");
    // b 没被记退避：之后的广播立即到
    a.e.set_deliver_deadline(Duration::from_secs(8));
    a.e.on_local_copy("再广播", CopyFlags::default());
    wait_until("b 收到再广播", || texts(&b.core).len() == 2);
}

/// 定向图片按实例记目标：同号的另一台（不同地址）拿着 id 来取也不给。
#[test]
#[cfg_attr(target_vendor = "apple", ignore = "macOS 回环默认只有 127.0.0.1")]
fn direct_image_not_served_to_same_dev_other_instance() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = node(&net, "pc-a", &dek, IMG);
    let p1 = capture_peer(None, &dek, "phone", [127, 0, 0, 1]);
    let p2 = capture_peer(None, &dek, "phone", [127, 0, 0, 2]);
    inject(&a.e, &dek, "phone", [127, 0, 0, 1], p1.port, "i1");
    inject(&a.e, &dek, "phone", [127, 0, 0, 2], p2.port, "i2");
    assert_eq!(a.e.send_to("i2", SendWhat::Image(png(45))), Ok(()));
    let id = p2.offers()[0].id.clone();
    // 取数连接从 127.0.0.1 来，设备号同为 phone
    assert_eq!(fetch_as(&a.e, &dek, "phone", &id), None);
    assert_eq!(a.e.images_served(), 0);
    // 发给 127.0.0.1 那台的，从 127.0.0.1 来取：给
    assert_eq!(a.e.send_to("i1", SendWhat::Image(png(48))), Ok(()));
    let id = p1.offers()[0].id.clone();
    assert_eq!(fetch_as(&a.e, &dek, "phone", &id), Some(png(48)));
    assert_eq!(a.e.images_served(), 1);
}

/// 设备号不撞时只认设备号：目标从别的地址来取（多网卡）照样给。
#[test]
#[cfg_attr(target_vendor = "apple", ignore = "macOS 回环默认只有 127.0.0.1")]
fn direct_image_served_to_unique_target_from_other_address() {
    let dek = Dek::generate();
    let a = node(&FakeNet::new(), "pc-a", &dek, IMG);
    let b = capture_peer(None, &dek, "pc-b", [127, 0, 0, 2]);
    inject(&a.e, &dek, "pc-b", [127, 0, 0, 2], b.port, "ib");
    assert_eq!(a.e.send_to("ib", SendWhat::Image(png(46))), Ok(()));
    let id = b.offers()[0].id.clone();
    // 取数连接从 127.0.0.1 来
    assert_eq!(fetch_as(&a.e, &dek, "pc-b", &id), Some(png(46)));
    assert_eq!(a.e.images_served(), 1);
}

/// 发送失败：缓存条目一并撤回（图片与文字都是）。
#[test]
fn failed_send_rolls_back_cache() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = node(&net, "pc-a", &dek, IMG);
    a.e.set_deliver_deadline(Duration::from_millis(500));
    let _mute = mute_peer(&net, &dek, "mute");
    wait_peers(&a.e, 1);
    let key = key_of(&a.e, "mute");
    assert_eq!(
        a.e.send_to(&key, SendWhat::Image(png(47))),
        Err(SendError::Failed)
    );
    assert_eq!(cache_len(&a), 0);
    assert_eq!(
        a.e.send_to(&key, SendWhat::Text("撤回".into())),
        Err(SendError::Failed)
    );
    assert_eq!(cache_len(&a), 0);
}

/// 开关开着但引擎没在跑（发送线程没起来）：与「关了同步剪贴板」分开报。
#[test]
fn send_to_not_running_err() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = node(&net, "pc-a", &dek, IMG);
    let _b = node(&net, "pc-b", &dek, IMG);
    wait_peers(&a.e, 1);
    a.e.outbox = None;
    assert_eq!(
        a.e.send_to("x", SendWhat::Text("x".into())),
        Err(SendError::NotRunning)
    );
}

/// 「发送到」失败：撤回防回弹登记，之后本机复制同一段文字 / 同一张图照常广播。
#[test]
fn failed_send_undoes_echo_registration() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = node(&net, "pc-a", &dek, IMG);
    a.e.set_deliver_deadline(Duration::from_millis(500));
    let _mute = mute_peer(&net, &dek, "mute");
    let b = node(&net, "pc-b", &dek, IMG);
    wait_peers(&a.e, 2);
    let mute = key_of(&a.e, "mute");
    assert_eq!(
        a.e.send_to(&mute, SendWhat::Text("回滚".into())),
        Err(SendError::Failed)
    );
    a.e.on_local_copy("回滚", CopyFlags::default());
    wait_until("b 收到广播的文字", || texts(&b.core) == ["回滚"]);
    let img = png(52);
    assert_eq!(
        a.e.send_to(&mute, SendWhat::Image(img.clone())),
        Err(SendError::Failed)
    );
    a.e.on_local_image(&img, CopyFlags::default());
    wait_until("b 收到广播的图片预告", || {
        offers(&b.core).len() == 1
    });
}

/// 「发送到」失败只撤回它自己新增的防回弹登记：刚从别处收到的同一段文字仍挡着，不回弹。
#[test]
fn failed_send_keeps_echo_registered_elsewhere() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = node(&net, "pc-a", &dek, TEXT_ON);
    a.e.set_deliver_deadline(Duration::from_millis(500));
    let mut b = node(&net, "pc-b", &dek, TEXT_ON);
    let _mute = mute_peer(&net, &dek, "mute");
    wait_peers(&a.e, 2);
    wait_peers(&b.e, 2);
    b.e.on_local_copy("同一段", CopyFlags::default());
    wait_until("a 收到", || texts(&a.core) == ["同一段"]);
    let mute = key_of(&a.e, "mute");
    assert_eq!(
        a.e.send_to(&mute, SendWhat::Text("同一段".into())),
        Err(SendError::Failed)
    );
    // a 的剪贴板监听报上来收到的那段：仍是回弹，不发回 b
    a.e.on_local_copy("同一段", CopyFlags::default());
    std::thread::sleep(Duration::from_millis(800));
    assert!(texts(&b.core).is_empty(), "收到的内容被发回去了");
}
