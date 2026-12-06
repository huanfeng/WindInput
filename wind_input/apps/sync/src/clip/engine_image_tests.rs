//! 图片：发送方缓存 + 预告、接收方点选才拉取（设计 §7）。

use super::*;
use crate::clip::image::{Rgba, encode_png};
use crate::clip::image_cache::{DEFAULT_MAX_TOTAL, DEFAULT_TTL, ImageCache};
use crate::testing::FakeCore;
use std::sync::OnceLock;
use wind_lan::FakeNet;
use wind_sync_ipc::ClipNotice;

pub(super) const IMG: ClipSettings = ClipSettings {
    enabled: true,
    auto_write: false,
    images: true,
    notify: wind_sync_ipc::ClipNotify::Full,
    image_max_mb: wind_sync_ipc::CLIP_IMAGE_DEFAULT_MB,
    recv_dir: String::new(),
    auto_accept_mb: wind_sync_ipc::CLIP_AUTO_ACCEPT_DEFAULT_MB,
    file_max_mb: wind_sync_ipc::CLIP_FILE_MAX_DEFAULT_MB,
};
const PLAIN: CopyFlags = CopyFlags { excluded: false };

pub(super) fn png(seed: u8) -> Vec<u8> {
    let px = (0..64 * 32 * 4)
        .map(|i| (i as u8).wrapping_mul(seed))
        .collect();
    encode_png(&Rgba { w: 64, h: 32, px }).unwrap()
}

/// 记下写进剪贴板的图片；`check` 在写入那一刻被调用（看防回弹是否已登记）。
#[derive(Default)]
pub(super) struct ImgRecorder {
    pub(super) images: Mutex<Vec<Vec<u8>>>,
    /// 模拟 X11：一次能写入的上限。
    max: Mutex<Option<usize>>,
    #[allow(clippy::type_complexity)]
    check: OnceLock<Box<dyn Fn(&[u8]) + Send + Sync>>,
}

impl ClipWriter for ImgRecorder {
    fn write_text(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn write_image(&self, png: &[u8]) -> Result<(), String> {
        if let Some(f) = self.check.get() {
            f(png);
        }
        self.images.lock().unwrap().push(png.to_vec());
        Ok(())
    }
    fn max_image_write(&self) -> Option<usize> {
        *self.max.lock().unwrap()
    }
}

pub(super) struct Node {
    pub(super) e: ClipEngine,
    pub(super) core: Arc<FakeCore>,
    pub(super) w: Arc<ImgRecorder>,
    _dir: tempfile::TempDir,
}

pub(super) fn node(net: &FakeNet, dev: &str, dek: &Dek, s: ClipSettings) -> Node {
    let core = Arc::new(FakeCore::default());
    let w = Arc::new(ImgRecorder::default());
    let mut e = ClipEngine::with_writer(
        dev.into(),
        dek,
        s,
        Box::new(net.node()),
        core.clone(),
        w.clone(),
    );
    let dir = tempfile::tempdir().unwrap();
    e.set_image_share(share_in(&dir));
    Node {
        e,
        core,
        w,
        _dir: dir,
    }
}

fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < end, "等待超时: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// 收到的图片预告：(来源, id, 大小, 缩略图)。
pub(super) fn offers(core: &FakeCore) -> Vec<(String, String, u32, Vec<u8>)> {
    core.sent
        .lock()
        .unwrap()
        .iter()
        .filter_map(|m| match m {
            FromSync::ClipImageOffer {
                from_dev,
                id,
                size,
                thumb_png,
                ..
            } => Some((from_dev.clone(), id.clone(), *size, thumb_png.clone())),
            _ => None,
        })
        .collect()
}

fn notices(core: &FakeCore) -> Vec<ClipNotice> {
    core.sent
        .lock()
        .unwrap()
        .iter()
        .filter_map(|m| match m {
            FromSync::ClipNotice { kind } => Some(*kind),
            _ => None,
        })
        .collect()
}

fn sees(e: &ClipEngine, dev: &str) -> bool {
    e.peers().iter().any(|d| d == dev)
}

#[test]
fn offer_without_lan_peer_is_not_sent_and_prompts_once() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = node(&net, "pc-a", &dek, IMG);
    a.e.on_local_image(&png(1), PLAIN);
    a.e.on_local_image(&png(2), PLAIN);
    assert_eq!(notices(&a.core), [ClipNotice::ImageLanOnly]);
    // 对端上线后照常发；不再提示
    let b = node(&net, "pc-b", &dek, IMG);
    wait_until("a 发现 b", || sees(&a.e, "pc-b"));
    a.e.on_local_image(&png(2), PLAIN);
    wait_until("b 收到预告", || offers(&b.core).len() == 1);
    assert_eq!(notices(&a.core), [ClipNotice::ImageLanOnly]);
}

#[test]
fn image_get_returns_cached_bytes() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = node(&net, "pc-a", &dek, IMG);
    let b = node(&net, "pc-b", &dek, IMG);
    wait_until("a 发现 b", || sees(&a.e, "pc-b"));
    let img = png(3);
    a.e.on_local_image(&img, PLAIN);
    wait_until("b 收到预告", || offers(&b.core).len() == 1);
    let (from, id, size, thumb) = offers(&b.core).remove(0);
    assert_eq!(from, "pc-a");
    assert_eq!(size as usize, img.len());
    assert!(!thumb.is_empty() && thumb.len() <= wind_lan::MAX_THUMB);
    // 预告只带缩略图：没点选就什么都没写
    assert!(b.w.images.lock().unwrap().is_empty());
    assert_eq!(b.e.image_fetcher().fetch(&id), Ok(img.len()));
    assert_eq!(*b.w.images.lock().unwrap(), [img]);
}

#[test]
fn image_get_for_unknown_id_is_refused() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = node(&net, "pc-a", &dek, IMG);
    let b = node(&net, "pc-b", &dek, IMG);
    wait_until("a 发现 b", || sees(&a.e, "pc-b"));
    a.e.on_local_image(&png(4), PLAIN);
    wait_until("b 收到预告", || offers(&b.core).len() == 1);
    // 同圈设备要一个缓存里没有的 id：连接被关，什么都不给
    let port = a.e.port().unwrap();
    let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut ch = SecureChannel::connect(s, &dek.lan_psk(), "pc-b").unwrap();
    ch.send(&Msg::ImageGet {
        id: "pc-a-1-ffff".into(),
    })
    .unwrap();
    assert!(ch.recv().is_err());
    // 接收方没收到过预告的 id 也不去取
    assert!(b.e.image_fetcher().fetch("pc-a-1-ffff").is_err());
}

#[test]
fn image_data_larger_than_offer_is_rejected() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = node(&net, "pc-a", &dek, IMG);
    let b = node(&net, "pc-b", &dek, IMG);
    wait_until("a 发现 b", || sees(&a.e, "pc-b"));
    let img = png(5);
    a.e.on_local_image(&img, PLAIN);
    wait_until("b 收到预告", || offers(&b.core).len() == 1);
    let (_, id, _, _) = offers(&b.core).remove(0);
    // C 预告发出后才上线，没收到真的那份
    let mut c = node(&net, "pc-c", &dek, IMG);
    // C 拿到的预告把大小写小了：取回来的比预告大，拒收、不写剪贴板
    c.e.on_inbound(
        "pc-a",
        Msg::ImageOffer(wind_lan::ImageOffer {
            id: id.clone(),
            from: "pc-a".into(),
            ts: 1,
            size: 10,
            thumb_png: Vec::new(),
            direct: false,
        }),
    );
    wait_until("c 发现 a", || sees(&c.e, "pc-a"));
    assert!(c.e.image_fetcher().fetch(&id).is_err());
    assert!(c.w.images.lock().unwrap().is_empty());
}

#[test]
fn received_image_is_never_fetched_automatically() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = node(&net, "pc-a", &dek, IMG);
    let auto = ClipSettings {
        auto_write: true,
        ..IMG
    };
    let b = node(&net, "pc-b", &dek, auto);
    wait_until("a 发现 b", || sees(&a.e, "pc-b"));
    a.e.on_local_image(&png(6), PLAIN);
    wait_until("b 收到预告", || offers(&b.core).len() == 1);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(a.e.images_served(), 0);
    assert!(b.w.images.lock().unwrap().is_empty());
}

#[test]
fn image_write_registers_hash_before_writing() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = node(&net, "pc-a", &dek, IMG);
    let mut b = node(&net, "pc-b", &dek, IMG);
    wait_until("互相发现", || sees(&a.e, "pc-b") && sees(&b.e, "pc-a"));
    let fetcher = b.e.image_fetcher();
    let probe = fetcher.clone();
    let _ = b.w.check.set(Box::new(move |png| {
        assert!(probe.remembers(png), "写入剪贴板前须已登记指纹");
    }));
    let img = png(7);
    a.e.on_local_image(&img, PLAIN);
    wait_until("b 收到预告", || offers(&b.core).len() == 1);
    let (_, id, _, _) = offers(&b.core).remove(0);
    fetcher.fetch(&id).unwrap();
    // 监听随后报上来同一张：不发回
    b.e.on_local_image(&img, PLAIN);
    // 之后的新图照常发；若回弹会先于它到达
    b.e.on_local_image(&png(8), PLAIN);
    wait_until("a 收到 b 的新图", || !offers(&a.core).is_empty());
    assert_eq!(offers(&a.core).len(), 1);
    assert_eq!(offers(&a.core)[0].2 as usize, png(8).len());
}

#[test]
fn over_limit_not_offered() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let two = ClipSettings {
        image_max_mb: 2,
        ..IMG
    };
    let mut a = node(&net, "pc-a", &dek, two);
    let b = node(&net, "pc-b", &dek, IMG);
    wait_until("a 发现 b", || sees(&a.e, "pc-b"));
    a.e.on_local_image(&png_over(2, 9), PLAIN);
    assert_eq!(notices(&a.core), [ClipNotice::ImageTooLarge { max_mb: 2 }]);
    a.e.on_local_image(&png(10), PLAIN);
    wait_until("b 收到小图", || !offers(&b.core).is_empty());
    assert_eq!(offers(&b.core).len(), 1);
    assert_eq!(offers(&b.core)[0].2 as usize, png(10).len());
}

/// 比 `mb` MiB 大一点的「PNG」（PNG 头 + 填充）。
fn png_over(mb: usize, seed: u8) -> Vec<u8> {
    let mut b = png(seed);
    b.resize(mb * 1024 * 1024 + 1, seed);
    b
}

/// 发送方按设置的单张上限拒发，提示里是设置的值；改设置不用重建引擎就生效。
#[test]
fn sender_limit_follows_settings_without_rebuild() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = node(&net, "pc-a", &dek, IMG);
    let b = node(&net, "pc-b", &dek, IMG);
    wait_until("a 发现 b", || sees(&a.e, "pc-b"));
    a.e.on_local_image(&png_over(1, 21), PLAIN);
    wait_until("b 收到 1 MB 多的图", || offers(&b.core).len() == 1);
    assert!(notices(&a.core).is_empty());
    a.e.set_settings(ClipSettings {
        image_max_mb: 1,
        ..IMG
    });
    a.e.on_local_image(&png_over(1, 22), PLAIN);
    assert_eq!(notices(&a.core), [ClipNotice::ImageTooLarge { max_mb: 1 }]);
    // 越界的 0 按 1 MB 夹住
    a.e.set_settings(ClipSettings {
        image_max_mb: 0,
        ..IMG
    });
    a.e.on_local_image(&png_over(1, 23), PLAIN);
    assert_eq!(
        notices(&a.core)[1..],
        [ClipNotice::ImageTooLarge { max_mb: 1 }]
    );
    a.e.set_settings(IMG);
    a.e.on_local_image(&png_over(2, 24), PLAIN);
    wait_until("b 收到 2 MB 多的图", || offers(&b.core).len() == 2);
}

/// 设置的上限同时决定缓存：单张随之、总量放宽到两倍（不低于 100 MiB）。
#[test]
fn cache_limits_follow_settings() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = node(&net, "pc-a", &dek, IMG);
    let total = |a: &Node| {
        lock(&a.e.inbox.share().cache)
            .as_ref()
            .map(|c| c.max_total())
            .unwrap()
    };
    assert_eq!(total(&a), 100 << 20);
    a.e.set_settings(ClipSettings {
        image_max_mb: 150,
        ..IMG
    });
    assert_eq!(total(&a), 300 << 20);
}

fn offer_of(id: &str, size: u32) -> Msg {
    Msg::ImageOffer(wind_lan::ImageOffer {
        id: id.into(),
        from: "pc-a".into(),
        ts: 1,
        size,
        thumb_png: Vec::new(),
        direct: false,
    })
}

/// 接收方上限比发送方低：超过本机上限的预告照常回执（对方不必重发），但不列出、不会去取，并提示一次；
/// 接收提示设为关闭时不提示。
#[test]
fn receiver_skips_offers_over_its_own_limit() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let small = ClipSettings {
        image_max_mb: 1,
        ..IMG
    };
    let mut b = node(&net, "pc-b", &dek, small);
    let r =
        b.e.on_inbound("pc-a", offer_of("pc-a-1-0001", 2 * 1024 * 1024));
    assert!(matches!(r, Some(Msg::Ack { .. })), "仍回执");
    assert!(offers(&b.core).is_empty());
    assert_eq!(
        notices(&b.core),
        [ClipNotice::IncomingTooLarge { max_mb: 1 }]
    );
    assert!(b.e.image_fetcher().fetch("pc-a-1-0001").is_err());
    // 上限内的照常列出
    b.e.on_inbound("pc-a", offer_of("pc-a-1-0002", 1024 * 1024));
    assert_eq!(offers(&b.core).len(), 1);
    // 调高上限后，对方补发的同一预告可以列出（没被记成已见过）
    b.e.set_settings(IMG);
    b.e.on_inbound("pc-a", offer_of("pc-a-1-0001", 2 * 1024 * 1024));
    assert_eq!(offers(&b.core).len(), 2);
    b.e.set_settings(ClipSettings {
        image_max_mb: 1,
        notify: wind_sync_ipc::ClipNotify::Off,
        ..IMG
    });
    b.e.on_inbound("pc-a", offer_of("pc-a-1-0003", 2 * 1024 * 1024));
    assert_eq!(notices(&b.core).len(), 1, "提示关着不再提示");
}

/// 超过单帧上限（12 MiB）的图分块送达，逐字节相同。
#[test]
fn image_over_frame_limit_arrives_in_chunks() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = node(&net, "pc-a", &dek, IMG);
    let b = node(&net, "pc-b", &dek, IMG);
    wait_until("a 发现 b", || sees(&a.e, "pc-b"));
    let img = png_over(13, 31);
    assert!(img.len() > wind_lan::MAX_FRAME);
    a.e.on_local_image(&img, PLAIN);
    wait_until("b 收到预告", || offers(&b.core).len() == 1);
    let (_, id, size, _) = offers(&b.core).remove(0);
    assert_eq!(size as usize, img.len());
    assert_eq!(b.e.image_fetcher().fetch(&id), Ok(img.len()));
    assert!(b.w.images.lock().unwrap()[0] == img, "逐字节相同");
}

/// 取图同时只取一张：上一张还在取时，再点选直接报忙、不去连。
#[test]
fn only_one_fetch_at_a_time() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let img = png(32);
    let _peer = fake_peer(
        &net,
        &dek,
        "pc-a",
        "pc-a",
        Duration::from_millis(800),
        whole(img.clone()),
    );
    let mut b = node(&net, "pc-b", &dek, IMG);
    inject_offer(&mut b, "pc-a", "pc-a-1-0001", img.len() as u32);
    inject_offer(&mut b, "pc-a", "pc-a-1-0002", img.len() as u32);
    wait_until("b 发现假对端", || sees(&b.e, "pc-a"));
    let f = b.e.image_fetcher();
    let t = std::thread::spawn(move || f.fetch("pc-a-1-0001"));
    std::thread::sleep(Duration::from_millis(300));
    let e = b.e.image_fetcher().fetch("pc-a-1-0002").unwrap_err();
    assert!(e.contains("另一张"), "{e}");
    assert_eq!(t.join().unwrap(), Ok(img.len()));
}

/// 对端发来的块有任何不符（不衔接、越过预告、总量前后不一、收不齐就断）：不写剪贴板。
#[test]
fn malformed_chunk_sequences_are_rejected() {
    let img = png(33);
    let n = img.len() as u64;
    let c = |offset: u64, total: u64, bytes: &[u8]| Msg::ImageChunk {
        id: "pc-a-1-0001".into(),
        offset,
        total,
        bytes: bytes.to_vec(),
    };
    let (head, tail) = img.split_at(img.len() / 2);
    let h = head.len() as u64;
    let cases: Vec<(&str, Vec<Msg>)> = vec![
        ("跳过一段", vec![c(0, n, head), c(h + 1, n, &tail[1..])]),
        (
            "重叠",
            vec![c(0, n, head), c(h - 1, n, &img[(h - 1) as usize..])],
        ),
        ("总量前后不一", vec![c(0, n, head), c(h, n + 1, tail)]),
        ("总量超过预告", vec![c(0, n + 1, &img)]),
        ("收不齐就断", vec![c(0, n, head)]),
        (
            "别的 id",
            vec![Msg::ImageChunk {
                id: "pc-a-1-9999".into(),
                offset: 0,
                total: n,
                bytes: img.clone(),
            }],
        ),
        ("不是块", vec![Msg::Ping]),
    ];
    for (what, replies) in cases {
        let net = FakeNet::new();
        let dek = Dek::generate();
        let _peer = fake_peer(&net, &dek, "pc-a", "pc-a", Duration::ZERO, replies);
        let mut b = node(&net, "pc-b", &dek, IMG);
        inject_offer(&mut b, "pc-a", "pc-a-1-0001", img.len() as u32);
        wait_until("b 发现假对端", || sees(&b.e, "pc-a"));
        assert!(b.e.image_fetcher().fetch("pc-a-1-0001").is_err(), "{what}");
        assert!(b.w.images.lock().unwrap().is_empty(), "{what}：不写剪贴板");
    }
}

/// 收到预告后才把上限调低：点选时不去取，说明原因。
#[test]
fn fetch_refuses_offer_over_lowered_limit() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut b = node(&net, "pc-b", &dek, IMG);
    b.e.on_inbound("pc-a", offer_of("pc-a-1-0001", 2 * 1024 * 1024));
    assert_eq!(offers(&b.core).len(), 1);
    b.e.set_settings(ClipSettings {
        image_max_mb: 1,
        ..IMG
    });
    let e = b.e.image_fetcher().fetch("pc-a-1-0001").unwrap_err();
    assert!(e.contains("上限 1 MB"), "{e}");
}

#[test]
fn images_switch_off_neither_offers_nor_lists() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let text_only = ClipSettings {
        images: false,
        ..IMG
    };
    let mut a = node(&net, "pc-a", &dek, text_only.clone());
    let b = node(&net, "pc-b", &dek, IMG);
    let mut c = node(&net, "pc-c", &dek, IMG);
    let d = node(&net, "pc-d", &dek, text_only.clone());
    wait_until("互相发现", || sees(&a.e, "pc-b") && sees(&c.e, "pc-d"));
    // 发送方图片开关关着：不预告、不提示
    a.e.on_local_image(&png(11), PLAIN);
    // 接收方关着：不交给 core
    c.e.on_local_image(&png(12), PLAIN);
    c.e.on_local_copy("文字照常", PLAIN);
    wait_until("d 收到文字", || {
        d.core
            .sent
            .lock()
            .unwrap()
            .iter()
            .any(|m| matches!(m, FromSync::ClipReceived { .. }))
    });
    wait_until("b 收到 c 的图", || offers(&b.core).len() == 1);
    assert_eq!(offers(&b.core)[0].0, "pc-c");
    assert!(offers(&d.core).is_empty());
    assert!(notices(&a.core).is_empty());
}

#[test]
fn excluded_or_duplicate_image_is_not_offered() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = node(&net, "pc-a", &dek, IMG);
    let b = node(&net, "pc-b", &dek, IMG);
    wait_until("a 发现 b", || sees(&a.e, "pc-b"));
    a.e.on_local_image(&png(13), CopyFlags { excluded: true });
    a.e.on_local_image(&png(14), PLAIN);
    a.e.on_local_image(&png(14), PLAIN);
    a.e.on_local_image(b"not a png", PLAIN);
    a.e.on_local_image(&png(15), PLAIN);
    wait_until("b 收到两张", || offers(&b.core).len() >= 2);
    std::thread::sleep(Duration::from_millis(100));
    let sizes: Vec<usize> = offers(&b.core).iter().map(|o| o.2 as usize).collect();
    assert_eq!(sizes, [png(14).len(), png(15).len()]);
}

// ── 跨引擎重建（移动端键盘收起 / 弹出）与取图的边界 ──

use crate::clip::image_share::ImageShare;
use wind_lan::{Announce, Discovery, FakeDiscovery, ServiceKind, group_tag};

/// 同一份跨重建状态上再建一个引擎（模拟键盘收起后再弹出）。
fn rebuild(net: &FakeNet, dev: &str, dek: &Dek, share: &Arc<ImageShare>) -> Node {
    let core = Arc::new(FakeCore::default());
    let w = Arc::new(ImgRecorder::default());
    let mut e = ClipEngine::with_writer(
        dev.into(),
        dek,
        IMG,
        Box::new(net.node()),
        core.clone(),
        w.clone(),
    );
    e.set_image_share(share.clone());
    Node {
        e,
        core,
        w,
        _dir: tempfile::tempdir().unwrap(),
    }
}

pub(super) fn share_in(dir: &tempfile::TempDir) -> Arc<ImageShare> {
    ImageShare::new(Some(ImageCache::new(
        dir.path().join("img"),
        DEFAULT_MAX_TOTAL,
        DEFAULT_TTL,
    )))
}

#[test]
fn offer_received_before_engine_rebuild_can_still_be_fetched() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = node(&net, "pc-a", &dek, IMG);
    let dir = tempfile::tempdir().unwrap();
    let share = share_in(&dir);
    let b = rebuild(&net, "pc-b", &dek, &share);
    wait_until("a 发现 b", || sees(&a.e, "pc-b"));
    let img = png(21);
    a.e.on_local_image(&img, PLAIN);
    wait_until("b 收到预告", || offers(&b.core).len() == 1);
    let (_, id, _, _) = offers(&b.core).remove(0);
    drop(b);
    let b2 = rebuild(&net, "pc-b", &dek, &share);
    wait_until("b2 发现 a", || sees(&b2.e, "pc-a"));
    assert_eq!(b2.e.image_fetcher().fetch(&id), Ok(img.len()));
    assert_eq!(*b2.w.images.lock().unwrap(), [img]);
}

#[test]
fn sender_cache_survives_engine_rebuild() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let dir = tempfile::tempdir().unwrap();
    let share = share_in(&dir);
    let mut a = rebuild(&net, "pc-a", &dek, &share);
    let b = node(&net, "pc-b", &dek, IMG);
    wait_until("a 发现 b", || sees(&a.e, "pc-b"));
    let img = png(22);
    a.e.on_local_image(&img, PLAIN);
    wait_until("b 收到预告", || offers(&b.core).len() == 1);
    let (_, id, _, _) = offers(&b.core).remove(0);
    drop(a);
    let a2 = rebuild(&net, "pc-a", &dek, &share);
    wait_until("b 发现重建后的 a", || {
        sees(&b.e, "pc-a") && a2.e.port().is_some()
    });
    // b 的设备表可能还留着旧端口：重试到新端口生效
    let t = Instant::now();
    let got = loop {
        match b.e.image_fetcher().fetch(&id) {
            Ok(n) => break n,
            Err(e) => {
                assert!(t.elapsed() < Duration::from_secs(10), "{e}");
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    };
    assert_eq!(got, img.len());
}

#[test]
fn lan_only_notice_is_once_across_rebuilds() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let dir = tempfile::tempdir().unwrap();
    let share = share_in(&dir);
    let mut a = rebuild(&net, "pc-a", &dek, &share);
    a.e.on_local_image(&png(23), PLAIN);
    assert_eq!(notices(&a.core), [ClipNotice::ImageLanOnly]);
    drop(a);
    let mut a2 = rebuild(&net, "pc-a", &dek, &share);
    a2.e.on_local_image(&png(24), PLAIN);
    assert!(notices(&a2.core).is_empty(), "重建后不再提示");
}

/// 整张图按 1 MiB 一块切成回复（id 固定为假对端的 `pc-a-1-0001`）。
fn whole(img: Vec<u8>) -> Vec<Msg> {
    let total = img.len() as u64;
    img.chunks(1 << 20)
        .scan(0u64, |off, part| {
            let m = Msg::ImageChunk {
                id: "pc-a-1-0001".into(),
                offset: *off,
                total,
                bytes: part.to_vec(),
            };
            *off += part.len() as u64;
            Some(m)
        })
        .collect()
}

/// 假对端：以 `announce_dev` 公告剪贴板服务，握手时自称 `handshake_dev`，收到取图请求后等 `delay` 再依次发 `replies`。
fn fake_peer(
    net: &FakeNet,
    dek: &Dek,
    announce_dev: &str,
    handshake_dev: &'static str,
    delay: Duration,
    replies: Vec<Msg>,
) -> FakeDiscovery {
    let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = l.local_addr().unwrap().port();
    let psk = dek.lan_psk();
    std::thread::spawn(move || {
        let Ok((s, _)) = l.accept() else { return };
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let Ok(mut ch) = SecureChannel::accept(s, &psk, handshake_dev) else {
            return;
        };
        if let Ok(Msg::ImageGet { .. }) = ch.recv() {
            std::thread::sleep(delay);
            for m in &replies {
                let _ = ch.send(m);
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    });
    let mut d = net.node();
    d.announce(&Announce {
        dev: announce_dev.into(),
        port,
        kind: ServiceKind::Clip {
            tag: group_tag(&dek.lan_psk()),
        },
    })
    .unwrap();
    d
}

fn inject_offer(n: &mut Node, from: &str, id: &str, size: u32) {
    n.e.on_inbound(
        from,
        Msg::ImageOffer(wind_lan::ImageOffer {
            id: id.into(),
            from: from.into(),
            ts: 1,
            size,
            thumb_png: Vec::new(),
            direct: false,
        }),
    );
}

#[test]
fn image_data_after_deadline_is_not_written() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let img = png(25);
    let _peer = fake_peer(
        &net,
        &dek,
        "pc-a",
        "pc-a",
        Duration::from_millis(700),
        whole(img.clone()),
    );
    let mut b = node(&net, "pc-b", &dek, IMG);
    inject_offer(&mut b, "pc-a", "pc-a-1-0001", img.len() as u32);
    wait_until("b 发现假对端", || sees(&b.e, "pc-a"));
    let f =
        b.e.image_fetcher()
            .with_deadline(Duration::from_millis(300));
    assert!(f.fetch("pc-a-1-0001").is_err());
    assert!(
        b.w.images.lock().unwrap().is_empty(),
        "超时后迟到的原图不写剪贴板"
    );
}

#[test]
fn image_from_peer_with_other_identity_is_rejected() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let img = png(26);
    // 同圈密钥，但握手自报的设备号与发现到的不符
    let _peer = fake_peer(
        &net,
        &dek,
        "pc-a",
        "pc-x",
        Duration::ZERO,
        whole(img.clone()),
    );
    let mut b = node(&net, "pc-b", &dek, IMG);
    inject_offer(&mut b, "pc-a", "pc-a-1-0001", img.len() as u32);
    wait_until("b 发现假对端", || sees(&b.e, "pc-a"));
    assert!(b.e.image_fetcher().fetch("pc-a-1-0001").is_err());
    assert!(b.w.images.lock().unwrap().is_empty());
}

#[test]
fn other_key_device_cannot_fetch_images() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = node(&net, "pc-a", &dek, IMG);
    let b = node(&net, "pc-b", &dek, IMG);
    wait_until("a 发现 b", || sees(&a.e, "pc-b"));
    a.e.on_local_image(&png(27), PLAIN);
    wait_until("b 收到预告", || offers(&b.core).len() == 1);
    let (_, id, _, _) = offers(&b.core).remove(0);
    // 另一把密钥的设备直连 a 要这张图：握手即失败，a 一次都没应答
    let s = TcpStream::connect(("127.0.0.1", a.e.port().unwrap())).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let other = Dek::generate();
    match SecureChannel::connect(s, &other.lan_psk(), "pc-evil") {
        Err(_) => {}
        Ok(mut ch) => {
            let _ = ch.send(&Msg::ImageGet { id });
            assert!(ch.recv().is_err());
        }
    }
    assert_eq!(a.e.images_served(), 0);
}

/// 点选时预告方还没被（重新）发现：在时限内等它出现再取，不立刻报「不在线」。
#[test]
fn fetch_waits_for_offering_peer_to_appear() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let img = png(28);
    let mut b = node(&net, "pc-b", &dek, IMG);
    inject_offer(&mut b, "pc-a", "pc-a-1-0001", img.len() as u32);
    let f = b.e.image_fetcher();
    let t = std::thread::spawn(move || f.fetch("pc-a-1-0001"));
    std::thread::sleep(Duration::from_millis(500));
    let _peer = fake_peer(
        &net,
        &dek,
        "pc-a",
        "pc-a",
        Duration::ZERO,
        whole(img.clone()),
    );
    assert_eq!(t.join().unwrap(), Ok(img.len()));
}

#[test]
fn fetch_gives_up_when_peer_never_appears() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut b = node(&net, "pc-b", &dek, IMG);
    inject_offer(&mut b, "pc-a", "pc-a-1-0001", 100);
    let t = Instant::now();
    let e =
        b.e.image_fetcher()
            .with_peer_wait(Duration::from_millis(300))
            .fetch("pc-a-1-0001")
            .unwrap_err();
    assert!(e.contains("不在线"), "{e}");
    assert!(t.elapsed() < Duration::from_secs(2));
}

// ── 大图收发的时限、停止与并发（评审 Important 2/3、Minor） ──

/// 往发送方缓存里直接放一张图（不经预告）。
fn seed(n: &Node, id: &str, bytes: &[u8]) {
    lock(&n.e.inbox.share().cache)
        .as_mut()
        .unwrap()
        .put(id, bytes)
        .unwrap();
}

/// 以同圈设备身份连上 `n`、要图 `id`；读超时 5 秒。
fn ask_image(n: &Node, dek: &Dek, id: &str) -> SecureChannel {
    let s = TcpStream::connect(("127.0.0.1", n.e.port().unwrap())).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut ch = SecureChannel::connect(s, &dek.lan_psk(), "pc-b").unwrap();
    ch.send(&Msg::ImageGet { id: id.into() }).unwrap();
    ch
}

/// 读到连接断开或收齐为止，回收到的字节数。
fn drain(ch: &mut SecureChannel) -> u64 {
    let mut got = 0u64;
    while let Ok(Msg::ImageChunk { bytes, .. }) = ch.recv() {
        got += bytes.len() as u64;
    }
    got
}

fn big(mb: usize) -> Vec<u8> {
    (0..mb * 1024 * 1024).map(|i| (i % 251) as u8).collect()
}

/// 对端握手后每 100 ms 给 1 字节（每次都赶在单次读超时之前）：取图在总时限附近失败，名额随之释放。
#[test]
fn slow_trickle_cannot_hold_the_fetch_slot() {
    use std::io::Write;
    let net = FakeNet::new();
    let dek = Dek::generate();
    let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = l.local_addr().unwrap().port();
    let psk = dek.lan_psk();
    std::thread::spawn(move || {
        while let Ok((s, _)) = l.accept() {
            let psk = psk.clone();
            std::thread::spawn(move || {
                let mut raw = s.try_clone().unwrap();
                let Ok(mut ch) = SecureChannel::accept(s, &psk, "pc-a") else {
                    return;
                };
                if ch.recv().is_err() {
                    return;
                }
                let _ = raw.write_all(&[0xFF, 0xFF]);
                for _ in 0..600 {
                    if raw.write_all(&[0]).is_err() {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            });
        }
    });
    let mut d = net.node();
    d.announce(&Announce {
        dev: "pc-a".into(),
        port,
        kind: ServiceKind::Clip {
            tag: group_tag(&dek.lan_psk()),
        },
    })
    .unwrap();
    let mut b = node(&net, "pc-b", &dek, IMG);
    inject_offer(&mut b, "pc-a", "pc-a-1-0001", 5000);
    inject_offer(&mut b, "pc-a", "pc-a-1-0002", 5000);
    wait_until("b 发现假对端", || sees(&b.e, "pc-a"));
    let t = Instant::now();
    let f =
        b.e.image_fetcher()
            .with_deadline(Duration::from_millis(800));
    assert!(f.fetch("pc-a-1-0001").is_err());
    assert!(
        t.elapsed() < Duration::from_secs(3),
        "被慢吐拖了 {:?}",
        t.elapsed()
    );
    let e = f.fetch("pc-a-1-0002").unwrap_err();
    assert!(!e.contains("另一张"), "名额应已释放: {e}");
    assert!(b.w.images.lock().unwrap().is_empty());
}

/// 发送中途引擎停了：不再写出后续块，对端收不齐。
#[test]
fn stopping_engine_interrupts_image_send() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = node(&net, "pc-a", &dek, IMG);
    let img = big(24);
    seed(&a, "pc-a-1-0001", &img);
    let mut ch = ask_image(&a, &dek, "pc-a-1-0001");
    assert!(matches!(ch.recv(), Ok(Msg::ImageChunk { .. })));
    drop(a);
    let got = (1 << 20) + drain(&mut ch);
    assert!(got < img.len() as u64, "停了还发完了整张（{got} 字节）");
}

/// 发送中途关掉图片同步：同样中断。
#[test]
fn turning_images_off_interrupts_image_send() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = node(&net, "pc-a", &dek, IMG);
    let img = big(24);
    seed(&a, "pc-a-1-0001", &img);
    let mut ch = ask_image(&a, &dek, "pc-a-1-0001");
    assert!(matches!(ch.recv(), Ok(Msg::ImageChunk { .. })));
    a.e.set_settings(ClipSettings {
        images: false,
        ..IMG
    });
    let got = (1 << 20) + drain(&mut ch);
    assert!(got < img.len() as u64, "关了还发完了整张（{got} 字节）");
}

/// 慢读的对端：发送方在总时限处断开，占不住线程与名额。
#[test]
fn slow_reader_is_cut_at_send_deadline() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = node(&net, "pc-a", &dek, IMG);
    a.e.image_fetcher()
        .set_send_deadline(Duration::from_millis(500));
    let img = big(24);
    seed(&a, "pc-a-1-0001", &img);
    let mut ch = ask_image(&a, &dek, "pc-a-1-0001");
    std::thread::sleep(Duration::from_millis(1500));
    let got = drain(&mut ch);
    assert!(got < img.len() as u64, "慢读也发完了整张（{got} 字节）");
    // 名额已还：再要一次能拿到第一块
    let mut ch2 = ask_image(&a, &dek, "pc-a-1-0001");
    assert!(matches!(ch2.recv(), Ok(Msg::ImageChunk { .. })));
}

/// 同时至多两条连接在发原图，第三条直接拒绝。
#[test]
fn at_most_two_image_sends_at_once() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = node(&net, "pc-a", &dek, IMG);
    seed(&a, "pc-a-1-0001", &big(24));
    let mut c1 = ask_image(&a, &dek, "pc-a-1-0001");
    let mut c2 = ask_image(&a, &dek, "pc-a-1-0001");
    assert!(matches!(c1.recv(), Ok(Msg::ImageChunk { .. })));
    assert!(matches!(c2.recv(), Ok(Msg::ImageChunk { .. })));
    let mut c3 = ask_image(&a, &dek, "pc-a-1-0001");
    assert!(
        !matches!(c3.recv(), Ok(Msg::ImageChunk { .. })),
        "第三条应被拒"
    );
}

/// 取图期间引擎停了：取回来也不写剪贴板。
#[test]
fn fetch_completing_after_stop_does_not_write() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let img = png(41);
    let _peer = fake_peer(
        &net,
        &dek,
        "pc-a",
        "pc-a",
        Duration::from_millis(600),
        whole(img.clone()),
    );
    let mut b = node(&net, "pc-b", &dek, IMG);
    inject_offer(&mut b, "pc-a", "pc-a-1-0001", img.len() as u32);
    wait_until("b 发现假对端", || sees(&b.e, "pc-a"));
    let f = b.e.image_fetcher();
    let w = b.w.clone();
    let t = std::thread::spawn(move || f.fetch("pc-a-1-0001"));
    std::thread::sleep(Duration::from_millis(200));
    drop(b.e);
    assert!(t.join().unwrap().is_err());
    assert!(w.images.lock().unwrap().is_empty(), "停了之后不写剪贴板");
}

/// 本机剪贴板一次写不下（X11）：不去取，直接说明。
#[test]
fn fetch_skips_images_the_clipboard_cannot_take() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut b = node(&net, "pc-b", &dek, IMG);
    *b.w.max.lock().unwrap() = Some(16 << 20);
    inject_offer(&mut b, "pc-a", "pc-a-1-0001", 20 << 20);
    let e = b.e.image_fetcher().fetch("pc-a-1-0001").unwrap_err();
    assert!(e.contains("可写入"), "{e}");
}

/// 以 `dev` 公告一个假剪贴板服务，连接交给 `serve` 处理（每条连接一个线程）。
fn raw_peer(
    net: &FakeNet,
    dek: &Dek,
    dev: &str,
    serve: impl Fn(TcpStream) + Send + Sync + 'static,
) -> FakeDiscovery {
    let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = l.local_addr().unwrap().port();
    let serve = Arc::new(serve);
    std::thread::spawn(move || {
        while let Ok((s, _)) = l.accept() {
            let serve = serve.clone();
            std::thread::spawn(move || serve(s));
        }
    });
    let mut d = net.node();
    d.announce(&Announce {
        dev: dev.into(),
        port,
        kind: ServiceKind::Clip {
            tag: group_tag(&dek.lan_psk()),
        },
    })
    .unwrap();
    d
}

/// 握手阶段就慢吐（不需要密钥，重放发现标签即可冒充）或干脆不应答：取图都在总时限附近失败，名额随之释放。
#[test]
fn handshake_stall_cannot_hold_the_fetch_slot() {
    use std::io::Write;
    type Stall = fn(TcpStream);
    let trickle: Stall = |mut s| {
        let _ = s.write_all(&[0xFF, 0xFF]);
        for _ in 0..600 {
            if s.write_all(&[0]).is_err() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    let silent: Stall = |s| {
        std::thread::sleep(Duration::from_secs(60));
        drop(s);
    };
    for (what, stall) in [("握手慢吐", trickle), ("握手不应答", silent)] {
        let net = FakeNet::new();
        let dek = Dek::generate();
        let _peer = raw_peer(&net, &dek, "pc-a", stall);
        let mut b = node(&net, "pc-b", &dek, IMG);
        inject_offer(&mut b, "pc-a", "pc-a-1-0001", 5000);
        inject_offer(&mut b, "pc-a", "pc-a-1-0002", 5000);
        wait_until("b 发现假对端", || sees(&b.e, "pc-a"));
        let f =
            b.e.image_fetcher()
                .with_deadline(Duration::from_millis(800));
        let t = Instant::now();
        assert!(f.fetch("pc-a-1-0001").is_err(), "{what}");
        assert!(
            t.elapsed() < Duration::from_secs(3),
            "{what}：被拖了 {:?}",
            t.elapsed()
        );
        let e = f.fetch("pc-a-1-0002").unwrap_err();
        assert!(!e.contains("另一张"), "{what}：名额应已释放: {e}");
    }
}

/// 对端发送名额满了：明确回「忙」，取图方提示稍后再试，不说「可能已过期」。
#[test]
fn busy_sender_says_so() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let a = node(&net, "pc-a", &dek, IMG);
    seed(&a, "pc-a-1-0001", &big(24));
    let mut c1 = ask_image(&a, &dek, "pc-a-1-0001");
    let mut c2 = ask_image(&a, &dek, "pc-a-1-0001");
    assert!(matches!(c1.recv(), Ok(Msg::ImageChunk { .. })));
    assert!(matches!(c2.recv(), Ok(Msg::ImageChunk { .. })));
    let mut c3 = ask_image(&a, &dek, "pc-a-1-0001");
    assert!(matches!(c3.recv(), Ok(Msg::Busy { .. })), "第三条回忙");
    // 取图方的说法
    let mut b = node(&net, "pc-b", &dek, IMG);
    inject_offer(&mut b, "pc-a", "pc-a-1-0001", 24 << 20);
    wait_until("b 发现 a", || sees(&b.e, "pc-a"));
    let e = b.e.image_fetcher().fetch("pc-a-1-0001").unwrap_err();
    assert!(e.contains("正忙"), "{e}");
}
