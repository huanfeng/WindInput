//! 图片：发送方缓存 + 预告、接收方点选才拉取（设计 §7）。

use super::*;
use crate::clip::image::{Rgba, encode_png};
use crate::clip::image_cache::{DEFAULT_MAX_TOTAL, DEFAULT_TTL, ImageCache};
use crate::testing::FakeCore;
use std::sync::OnceLock;
use wind_lan::FakeNet;
use wind_sync_ipc::ClipNotice;

const IMG: ClipSettings = ClipSettings {
    enabled: true,
    auto_write: false,
    images: true,
};
const PLAIN: CopyFlags = CopyFlags { excluded: false };

fn png(seed: u8) -> Vec<u8> {
    let px = (0..64 * 32 * 4)
        .map(|i| (i as u8).wrapping_mul(seed))
        .collect();
    encode_png(&Rgba { w: 64, h: 32, px }).unwrap()
}

/// 记下写进剪贴板的图片；`check` 在写入那一刻被调用（看防回弹是否已登记）。
#[derive(Default)]
struct ImgRecorder {
    images: Mutex<Vec<Vec<u8>>>,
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
}

struct Node {
    e: ClipEngine,
    core: Arc<FakeCore>,
    w: Arc<ImgRecorder>,
    _dir: tempfile::TempDir,
}

fn node(net: &FakeNet, dev: &str, dek: &Dek, s: ClipSettings) -> Node {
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
    e.set_image_cache(ImageCache::new(
        dir.path().join("img"),
        DEFAULT_MAX_TOTAL,
        DEFAULT_TTL,
    ));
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
fn offers(core: &FakeCore) -> Vec<(String, String, u32, Vec<u8>)> {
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
fn over_10mb_not_offered() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = node(&net, "pc-a", &dek, IMG);
    let b = node(&net, "pc-b", &dek, IMG);
    wait_until("a 发现 b", || sees(&a.e, "pc-b"));
    let mut big = png(9);
    big.resize(crate::clip::image_cache::MAX_IMAGE + 1, 0);
    a.e.on_local_image(&big, PLAIN);
    assert_eq!(notices(&a.core), [ClipNotice::ImageTooLarge]);
    a.e.on_local_image(&png(10), PLAIN);
    wait_until("b 收到小图", || !offers(&b.core).is_empty());
    assert_eq!(offers(&b.core).len(), 1);
    assert_eq!(offers(&b.core)[0].2 as usize, png(10).len());
}

#[test]
fn images_switch_off_neither_offers_nor_lists() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let text_only = ClipSettings {
        images: false,
        ..IMG
    };
    let mut a = node(&net, "pc-a", &dek, text_only);
    let b = node(&net, "pc-b", &dek, IMG);
    let mut c = node(&net, "pc-c", &dek, IMG);
    let d = node(&net, "pc-d", &dek, text_only);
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
