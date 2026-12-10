//! 待补发：对端不在线时的复制，等它上线后按序补发（设计 §4、§5.3）；入站握手总时限；来源名清洗。

use super::*;
use crate::testing::FakeCore;
use std::io::Write;
use wind_lan::FakeNet;

const ON: ClipSettings = ClipSettings {
    enabled: true,
    text: true,
    files: true,
    auto_write: false,
    images: false,
    notify: wind_sync_ipc::ClipNotify::Full,
    image_max_mb: wind_sync_ipc::CLIP_IMAGE_DEFAULT_MB,
    recv_dir: String::new(),
    auto_accept_mb: wind_sync_ipc::CLIP_AUTO_ACCEPT_DEFAULT_MB,
    file_max_mb: wind_sync_ipc::CLIP_FILE_MAX_DEFAULT_MB,
};
const PLAIN: CopyFlags = CopyFlags { excluded: false };

fn engine_with(
    net: &FakeNet,
    dev: &str,
    dek: &Dek,
    backlog: &Arc<ClipBacklog>,
) -> (ClipEngine, Arc<FakeCore>) {
    let core = Arc::new(FakeCore::default());
    let e = ClipEngine::build(
        dev.into(),
        dek,
        ON,
        Box::new(net.node()),
        core.clone(),
        Arc::new(NoWriter),
        Some(backlog.clone()),
        HANDSHAKE_DEADLINE,
    );
    (e, core)
}

fn fresh(net: &FakeNet, dev: &str, dek: &Dek) -> (ClipEngine, Arc<FakeCore>) {
    engine_with(net, dev, dek, &Arc::default())
}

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

fn names(core: &FakeCore) -> Vec<String> {
    core.sent
        .lock()
        .unwrap()
        .iter()
        .filter_map(|m| match m {
            FromSync::ClipReceived { from_name, .. } => Some(from_name.clone()),
            _ => None,
        })
        .collect()
}

/// 电脑先复制两条、手机键盘后弹出（引擎后上线）：两条都按序收到。
#[test]
fn copies_made_while_peer_offline_are_delivered_in_order_when_it_comes_up() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (mut a, _) = fresh(&net, "pc-a", &dek);
    a.on_local_copy("账号 alice", PLAIN);
    a.on_local_copy("密码 s3cret", PLAIN);
    a.on_local_copy("密码管理器的", CopyFlags { excluded: true });
    let (_b, core_b) = fresh(&net, "phone", &dek);
    wait_until("phone 收到两条", || texts(&core_b).len() >= 2);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(texts(&core_b), ["账号 alice", "密码 s3cret"]);
}

/// 已确认收到的设备重新上线（键盘收起又弹出）：不再收到旧条目，只收新的。
#[test]
fn peer_that_acked_does_not_get_items_again() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (mut a, _) = fresh(&net, "pc-a", &dek);
    let (b, core_b) = fresh(&net, "phone", &dek);
    wait_until("a 发现 phone", || {
        a.peers().contains(&"phone".to_string())
    });
    a.on_local_copy("X", PLAIN);
    wait_until("phone 收到 X", || texts(&core_b) == ["X"]);
    drop(b);
    let (_b2, core_b2) = fresh(&net, "phone", &dek);
    wait_until("a 发现重建的 phone", || {
        a.peers().contains(&"phone".to_string())
    });
    std::thread::sleep(Duration::from_millis(400));
    assert!(texts(&core_b2).is_empty(), "已确认的不补发");
    a.on_local_copy("Y", PLAIN);
    wait_until("phone 收到 Y", || !texts(&core_b2).is_empty());
    assert_eq!(texts(&core_b2), ["Y"]);
}

/// 队列跨引擎重建保留（移动端键盘收起即停引擎）：重建后对端上线照样补发。
#[test]
fn backlog_survives_engine_rebuild() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let backlog = Arc::new(ClipBacklog::default());
    let (mut a, _) = engine_with(&net, "phone", &dek, &backlog);
    a.on_local_copy("键盘收起前复制的", PLAIN);
    drop(a);
    // 引擎停着时的复制直接排进队列（Runner 走这条）
    assert!(backlog.queue_local("phone", "键盘收起时复制的", PLAIN, Instant::now()));
    let (_pc, core_pc) = fresh(&net, "pc", &dek);
    let (_a2, _) = engine_with(&net, "phone", &dek, &backlog);
    wait_until("pc 收到两条", || texts(&core_pc).len() >= 2);
    assert_eq!(texts(&core_pc), ["键盘收起前复制的", "键盘收起时复制的"]);
}

/// 没有密钥的设备开 16 条连接慢吐字节：握手总时限一过即被关掉，同圈设备仍能连进来。
#[test]
fn trickling_connections_cannot_starve_inbound_slots() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let core = Arc::new(FakeCore::default());
    let b = ClipEngine::build(
        "pc-b".into(),
        &dek,
        ON,
        Box::new(net.node()),
        core.clone(),
        Arc::new(NoWriter),
        None,
        Duration::from_millis(800),
    );
    let port = b.port().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    for _ in 0..16 {
        let stop = stop.clone();
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        std::thread::spawn(move || {
            // 长度头 0xffff，之后每 100 ms 一个字节，永远凑不满
            while !stop.load(Ordering::SeqCst) && s.write_all(&[0xff]).is_ok() {
                std::thread::sleep(Duration::from_millis(100));
            }
        });
    }
    std::thread::sleep(Duration::from_millis(1500));
    let (mut a, _) = fresh(&net, "pc-a", &dek);
    wait_until("a 发现 b", || a.peers().contains(&"pc-b".to_string()));
    a.on_local_copy("挤得进来", PLAIN);
    wait_until("b 收到", || !texts(&core).is_empty());
    stop.store(true, Ordering::SeqCst);
}

/// 对端自报的设备号拿来显示前清洗：去控制字符、换行、双向控制符，截到 24 字。
#[test]
fn from_name_is_sanitized() {
    assert_eq!(display_name("pc\nevil\r\t"), "pcevil");
    assert_eq!(display_name("a\u{202E}gpj.exe"), "agpj.exe");
    assert_eq!(display_name("x\u{2066}y\u{200F}"), "xy");
    assert_eq!(display_name(&"长".repeat(40)).chars().count(), 24);
    assert_eq!(display_name("\n\u{7}"), "?");
    assert_eq!(display_name("pixel-7"), "pixel-7");
}

#[test]
fn received_from_name_reaches_core_sanitized() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (mut b, core) = fresh(&net, "pc-b", &dek);
    let from = "evil\nname\u{202E}";
    b.on_inbound(
        from,
        Msg::Clip(ClipItem {
            id: "evil-1-0000".into(),
            from: from.into(),
            ts: 1,
            text: "t".into(),
        }),
    );
    assert_eq!(names(&core), ["evilname"]);
}

/// 同圈里有设备号与本机相同的别台设备：引擎报撞号。
#[test]
fn same_dev_peer_is_reported_as_conflict() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (a, core) = fresh(&net, "pixel", &dek);
    assert!(!a.id_conflict());
    let (_b, _) = fresh(&net, "pixel", &dek);
    wait_until("a 看到撞号", || a.id_conflict());
    let conflicts = || {
        core.sent
            .lock()
            .unwrap()
            .iter()
            .filter(|m| {
                matches!(
                    m,
                    FromSync::ClipNotice {
                        kind: ClipNotice::IdConflict
                    }
                )
            })
            .count()
    };
    wait_until("提示撞号", || conflicts() == 1);
    // 同号设备重新上线不再重复提示
    let (_c, _) = fresh(&net, "pixel", &dek);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(conflicts(), 1);
}

/// 取原图的连接第一条就是 ImageGet，回复（大图逐块发）在慢网上要很久：一收到合规的第一条消息就算握手完成，
/// 不能被握手时限切断（这里时限 300 ms，接收方 1 秒后才开始读）。
#[test]
fn slow_image_reply_is_not_cut_by_handshake_deadline() {
    use crate::clip::image_cache::{DEFAULT_MAX_TOTAL, DEFAULT_TTL, ImageCache};
    let net = FakeNet::new();
    let dek = Dek::generate();
    let dir = tempfile::tempdir().unwrap();
    let share = ImageShare::new(Some(ImageCache::new(
        dir.path().join("img"),
        DEFAULT_MAX_TOTAL,
        DEFAULT_TTL,
    )));
    let big: Vec<u8> = (0..8 * 1024 * 1024).map(|i| (i * 31 % 251) as u8).collect();
    lock(&share.cache)
        .as_mut()
        .unwrap()
        .put("pc-a-1-0001", &big)
        .unwrap();
    let mut a = ClipEngine::build(
        "pc-a".into(),
        &dek,
        ClipSettings { images: true, ..ON },
        Box::new(net.node()),
        Arc::new(FakeCore::default()),
        Arc::new(NoWriter),
        None,
        Duration::from_millis(300),
    );
    a.set_image_share(share);
    let s = TcpStream::connect(("127.0.0.1", a.port().unwrap())).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut ch = SecureChannel::connect(s, &dek.lan_psk(), "pc-b").unwrap();
    ch.send(&Msg::ImageGet {
        id: "pc-a-1-0001".into(),
    })
    .unwrap();
    std::thread::sleep(Duration::from_millis(1000));
    let mut got = Vec::new();
    while got.len() < big.len() {
        match ch.recv() {
            Ok(Msg::ImageChunk { bytes, offset, .. }) if offset == got.len() as u64 => {
                got.extend_from_slice(&bytes)
            }
            other => panic!("原图被切断: {other:?}"),
        }
    }
    assert!(got == big);
}
