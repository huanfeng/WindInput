use super::*;
use crate::testing::FakeCore;
use std::time::Instant;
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

fn engine(net: &FakeNet, dev: &str, dek: &Dek, s: ClipSettings) -> (ClipEngine, Arc<FakeCore>) {
    let core = Arc::new(FakeCore::default());
    let e = ClipEngine::new(dev.into(), dek, s, Box::new(net.node()), core.clone());
    (e, core)
}

fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < end, "等待超时: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// 收到的剪贴板：(来源, id, 正文)。
fn received(core: &FakeCore) -> Vec<(String, String, String)> {
    core.sent
        .lock()
        .unwrap()
        .iter()
        .filter_map(|m| match m {
            FromSync::ClipReceived {
                from_dev, id, text, ..
            } => Some((from_dev.clone(), id.clone(), text.clone())),
            _ => None,
        })
        .collect()
}

fn texts(core: &FakeCore) -> Vec<String> {
    received(core).into_iter().map(|(_, _, t)| t).collect()
}

fn sees(e: &ClipEngine, dev: &str) -> bool {
    e.peers().iter().any(|d| d == dev)
}

#[test]
fn two_rapid_copies_both_delivered_in_order() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (mut a, _) = engine(&net, "pc-a", &dek, ON);
    let (_b, core_b) = engine(&net, "pc-b", &dek, ON);
    wait_until("a 发现 b", || sees(&a, "pc-b"));
    a.on_local_copy("账号 alice", PLAIN);
    a.on_local_copy("密码 s3cret", PLAIN);
    wait_until("b 收到两条", || received(&core_b).len() >= 2);
    let got = received(&core_b);
    assert_eq!(texts(&core_b), ["账号 alice", "密码 s3cret"]);
    for (from, id, _) in &got {
        assert_eq!(from, "pc-a");
        // <dev>-<毫秒时间戳>-<4 位随机 hex>
        let rest = id.strip_prefix("pc-a-").expect(id);
        let (ts, rnd) = rest.rsplit_once('-').expect(id);
        assert!(ts.parse::<u64>().is_ok(), "{id}");
        assert_eq!(rnd.len(), 4, "{id}");
        assert!(rnd.bytes().all(|c| c.is_ascii_hexdigit()), "{id}");
    }
    assert_ne!(got[0].1, got[1].1);
}

#[test]
fn received_text_is_not_echoed_back() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (mut a, core_a) = engine(&net, "pc-a", &dek, ON);
    let (mut b, core_b) = engine(&net, "pc-b", &dek, ON);
    wait_until("互相发现", || sees(&a, "pc-b") && sees(&b, "pc-a"));
    a.on_local_copy("从 A 来的", PLAIN);
    wait_until("b 收到", || received(&core_b).len() == 1);
    // B 把它写进系统剪贴板，监听随即报上来同一内容：不得发回
    b.written_by_us("从 A 来的");
    b.on_local_copy("从 A 来的", PLAIN);
    // 之后的新内容照常发出；队列按序，若回弹会先于它到达
    b.on_local_copy("B 自己的", PLAIN);
    wait_until("a 收到 B 自己的", || !received(&core_a).is_empty());
    assert_eq!(texts(&core_a), ["B 自己的"]);
    // 自己重复复制同一内容也不重复发
    b.on_local_copy("B 自己的", PLAIN);
    b.on_local_copy("B 第三条", PLAIN);
    wait_until("a 收到第三条", || received(&core_a).len() >= 2);
    assert_eq!(texts(&core_a), ["B 自己的", "B 第三条"]);
}

#[test]
fn duplicate_id_processed_once() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (mut b, core_b) = engine(&net, "pc-b", &dek, ON);
    let item = ClipItem {
        id: "pc-a-1700000000000-beef".into(),
        from: "pc-a".into(),
        ts: 1_700_000_000_000,
        text: "同一条".into(),
    };
    let ack = Some(Msg::Ack {
        id: item.id.clone(),
    });
    // 重复的也回 Ack：发送方不该因此重试
    assert_eq!(b.on_inbound("pc-a", Msg::Clip(item.clone())), ack);
    assert_eq!(b.on_inbound("pc-a", Msg::Clip(item.clone())), ack);
    assert_eq!(received(&core_b).len(), 1);
    // 冒充别的来源（通道认证的设备号与条目里的不符）不收
    let mut forged = item.clone();
    forged.id = "pc-c-1-0000".into();
    forged.from = "pc-c".into();
    assert_eq!(b.on_inbound("pc-a", Msg::Clip(forged)), None);
    assert_eq!(received(&core_b).len(), 1);
}

/// 设备号与本机相同的别台设备（同型号撞号）：通道已认证、本机从不连自己，照收；
/// 本机自己发出的 id 绕回来不收。
#[test]
fn same_dev_id_from_other_device_is_accepted() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (mut b, core_b) = engine(&net, "phone", &dek, ON);
    let other = clip("phone-1-0000", "phone", "撞号设备发来的");
    assert!(b.on_inbound("phone", other).is_some());
    assert_eq!(texts(&core_b), ["撞号设备发来的"]);
}

#[test]
fn own_item_coming_back_is_ignored() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let backlog = Arc::new(ClipBacklog::default());
    let core = Arc::new(FakeCore::default());
    let mut a = ClipEngine::build(
        "pc-a".into(),
        &dek,
        ON,
        Box::new(net.node()),
        core.clone(),
        Arc::new(NoWriter),
        Some(backlog.clone()),
        HANDSHAKE_DEADLINE,
    );
    a.on_local_copy("本机的", PLAIN);
    let id = backlog.pending_for("x", "pc-a", Instant::now())[0]
        .id
        .clone();
    a.on_inbound("pc-a", clip(&id, "pc-a", "本机的"));
    assert!(texts(&core).is_empty());
}

#[test]
fn recent_ids_window_is_bounded() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (mut b, core_b) = engine(&net, "pc-b", &dek, ON);
    let item = |i: usize| ClipItem {
        id: format!("pc-a-{i}-0000"),
        from: "pc-a".into(),
        ts: i as u64,
        text: format!("第 {i} 条"),
    };
    for i in 0..=RECENT_IDS {
        b.on_inbound("pc-a", Msg::Clip(item(i)));
    }
    // 第 0 条已被挤出最近 256 个，再到会再处理一次；最近的仍去重
    b.on_inbound("pc-a", Msg::Clip(item(RECENT_IDS)));
    b.on_inbound("pc-a", Msg::Clip(item(0)));
    assert_eq!(received(&core_b).len(), RECENT_IDS + 2);
}

#[test]
fn other_key_peer_is_ignored() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (mut a, _) = engine(&net, "pc-a", &dek, ON);
    let (_b, core_b) = engine(&net, "pc-b", &dek, ON);
    let (c, core_c) = engine(&net, "pc-c", &Dek::generate(), ON);
    wait_until("a 发现 b", || sees(&a, "pc-b"));
    a.on_local_copy("只给同圈", PLAIN);
    wait_until("b 收到", || received(&core_b).len() == 1);
    assert!(!sees(&a, "pc-c"), "别的密钥的设备不算同圈");
    assert!(!sees(&c, "pc-a"));
    assert!(received(&core_c).is_empty());

    // 别的密钥直接连上来：握手即失败，收不到也送不进任何东西
    let port = c.port().unwrap();
    let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let psk = dek.lan_psk();
    assert!(SecureChannel::connect(s, &psk, "pc-a").is_err());
    assert!(received(&core_c).is_empty());
}

#[test]
fn disabled_engine_sends_nothing() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let off = ClipSettings {
        enabled: false,
        ..ON
    };
    let (mut a, _) = engine(&net, "pc-a", &dek, off);
    let (b, core_b) = engine(&net, "pc-b", &dek, ON);
    a.on_local_copy("不该发出", PLAIN);
    // 关着的引擎不监听、不公告、不浏览
    assert_eq!(a.port(), None);
    std::thread::sleep(Duration::from_millis(300));
    assert!(!sees(&b, "pc-a"));
    assert!(a.peers().is_empty());
    assert!(received(&core_b).is_empty());
}

#[test]
fn filtered_copies_are_not_sent() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (mut a, _) = engine(&net, "pc-a", &dek, ON);
    let (_b, core_b) = engine(&net, "pc-b", &dek, ON);
    wait_until("a 发现 b", || sees(&a, "pc-b"));
    a.on_local_copy("密码管理器的", CopyFlags { excluded: true });
    a.on_local_copy("   ", PLAIN);
    a.on_local_copy(&"x".repeat(MAX_TEXT + 1), PLAIN);
    a.on_local_copy("正常的", PLAIN);
    wait_until("b 收到", || !received(&core_b).is_empty());
    assert_eq!(texts(&core_b), ["正常的"]);
}

/// 记下要写入系统剪贴板的内容。
#[derive(Default)]
struct Recorder(Mutex<Vec<String>>);

impl ClipWriter for Recorder {
    fn write_text(&self, text: &str) -> Result<(), String> {
        self.0.lock().unwrap().push(text.to_string());
        Ok(())
    }
}

#[test]
fn auto_write_writes_received_text_and_blocks_its_echo() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let core = Arc::new(FakeCore::default());
    let w = Arc::new(Recorder::default());
    let auto = ClipSettings {
        auto_write: true,
        ..ON
    };
    let mut b = ClipEngine::with_writer(
        "pc-b".into(),
        &dek,
        auto,
        Box::new(net.node()),
        core.clone(),
        w.clone(),
    );
    let item = ClipItem {
        id: "pc-a-1-0001".into(),
        from: "pc-a".into(),
        ts: 1,
        text: "写进剪贴板".into(),
    };
    b.on_inbound("pc-a", Msg::Clip(item));
    assert_eq!(*w.0.lock().unwrap(), ["写进剪贴板"]);
    // 关掉自动写入：收到只交给 core，不写系统剪贴板
    b.set_settings(ON);
    let item2 = ClipItem {
        id: "pc-a-2-0002".into(),
        from: "pc-a".into(),
        ts: 2,
        text: "只进历史".into(),
    };
    b.on_inbound("pc-a", Msg::Clip(item2));
    assert_eq!(w.0.lock().unwrap().len(), 1);
    assert_eq!(received(&core).len(), 2);
    assert_eq!(
        written(&core),
        [true, false],
        "告诉 core 是否真写进了剪贴板"
    );
}

fn written(core: &FakeCore) -> Vec<bool> {
    core.sent
        .lock()
        .unwrap()
        .iter()
        .filter_map(|m| match m {
            FromSync::ClipReceived { written, .. } => Some(*written),
            _ => None,
        })
        .collect()
}

/// 写系统剪贴板失败（无 DISPLAY 等）：告诉 core 没写成，提示别说「已写入」。
#[test]
fn failed_auto_write_is_reported_as_not_written() {
    struct Broken;
    impl ClipWriter for Broken {
        fn write_text(&self, _: &str) -> Result<(), String> {
            Err("没有剪贴板".into())
        }
    }
    let net = FakeNet::new();
    let dek = Dek::generate();
    let core = Arc::new(FakeCore::default());
    let mut b = ClipEngine::with_writer(
        "pc-b".into(),
        &dek,
        ClipSettings {
            auto_write: true,
            ..ON
        },
        Box::new(net.node()),
        core.clone(),
        Arc::new(Broken),
    );
    b.on_inbound("pc-a", clip("pc-a-1-0001", "pc-a", "写不进去"));
    assert_eq!(written(&core), [false]);
}

#[test]
fn debug_of_input_hides_clip_text() {
    let i = crate::runner::Input::ClipChanged {
        text: "top-secret".into(),
        excluded: false,
    };
    assert!(!format!("{i:?}").contains("top-secret"));
}

fn clip(id: &str, from: &str, text: &str) -> Msg {
    Msg::Clip(ClipItem {
        id: id.into(),
        from: from.into(),
        ts: 1,
        text: text.into(),
    })
}

/// A 发出 X 后收到 Y（剪贴板被写成 Y），再复制 X：X 要重新发出。
#[test]
fn copy_again_after_receiving_other_text_is_sent() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (mut a, _) = engine(&net, "pc-a", &dek, ON);
    let (_b, core_b) = engine(&net, "pc-b", &dek, ON);
    wait_until("a 发现 b", || sees(&a, "pc-b"));
    a.on_local_copy("X", PLAIN);
    wait_until("b 收到 X", || received(&core_b).len() == 1);
    a.on_inbound("pc-b", clip("pc-b-1-0001", "pc-b", "Y"));
    a.written_by_us("Y");
    a.on_local_copy("Y", PLAIN);
    a.on_local_copy("X", PLAIN);
    wait_until("b 再收到 X", || received(&core_b).len() == 2);
    assert_eq!(texts(&core_b), ["X", "X"]);
}

/// 收到 X 后本机复制 Z，再从别处复制 X：X 要发出。
#[test]
fn copy_received_text_after_other_copy_is_sent() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (_a, core_a) = engine(&net, "pc-a", &dek, ON);
    let (mut b, _) = engine(&net, "pc-b", &dek, ON);
    wait_until("b 发现 a", || sees(&b, "pc-a"));
    b.on_inbound("pc-a", clip("pc-a-1-0001", "pc-a", "X"));
    b.on_local_copy("Z", PLAIN);
    b.on_local_copy("X", PLAIN);
    wait_until("a 收到两条", || received(&core_a).len() == 2);
    assert_eq!(texts(&core_a), ["Z", "X"]);
}

/// 两条几乎同时收到并先后写入剪贴板：监听报上来的两条都不发回。
#[test]
fn two_received_texts_are_both_blocked_from_echo() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (_a, core_a) = engine(&net, "pc-a", &dek, ON);
    let (mut b, _) = engine(&net, "pc-b", &dek, ON);
    wait_until("b 发现 a", || sees(&b, "pc-a"));
    b.on_inbound("pc-a", clip("pc-a-1-0001", "pc-a", "账号"));
    b.on_inbound("pc-a", clip("pc-a-2-0002", "pc-a", "密码"));
    b.on_local_copy("账号", PLAIN);
    b.on_local_copy("密码", PLAIN);
    b.on_local_copy("新的", PLAIN);
    wait_until("a 收到新的", || !received(&core_a).is_empty());
    assert_eq!(texts(&core_a), ["新的"]);
}

/// 没有在线对端时的复制不算「已发出」：对端上线后再复制同一内容要发出。
#[test]
fn copy_with_no_peers_does_not_block_later_send() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (mut a, _) = engine(&net, "pc-a", &dek, ON);
    a.on_local_copy("X", PLAIN);
    let (_b, core_b) = engine(&net, "pc-b", &dek, ON);
    wait_until("a 发现 b", || sees(&a, "pc-b"));
    a.on_local_copy("X", PLAIN);
    wait_until("b 收到 X", || received(&core_b).len() == 1);
    assert_eq!(texts(&core_b), ["X"]);
}

/// 未来版本的对端发来本机不认识的消息：带 id 的回 `code:unsupported`，不带 id 的忽略；
/// 通道不断，随后的剪贴板照常收下，握手载荷里的未知字段与能力不影响任何事。
#[test]
fn unknown_message_gets_unsupported_reject_and_channel_survives() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (a, core_a) = engine(&net, "pc-a", &dek, ON);
    let s = TcpStream::connect(("127.0.0.1", a.port().unwrap())).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let hello = wind_lan::Hello {
        dev: "pc-future".into(),
        proto: 3,
        min: 1,
        caps: wind_lan::Caps::from_tokens(["text", "files", "teleport"]),
    };
    let mut ch = SecureChannel::connect(s, &dek.lan_psk(), hello).unwrap();

    ch.send_raw_frame(&wind_lan::frame::raw_frame(
        r#"{"t":"hologram","id":"holo-1","depth":9}"#,
        b"blob",
    ))
    .unwrap();
    assert_eq!(
        ch.recv().unwrap(),
        Msg::Reject {
            id: "holo-1".into(),
            reason: wind_lan::REJECT_UNSUPPORTED.into()
        }
    );
    // 无 id：不回应；随后的 Clip 照常收到并回 Ack
    ch.send_raw_frame(&wind_lan::frame::raw_frame(
        r#"{"t":"weather","temp":3}"#,
        &[],
    ))
    .unwrap();
    ch.send(&clip("pc-future-1-0000", "pc-future", "还能用"))
        .unwrap();
    assert!(matches!(ch.recv().unwrap(), Msg::Ack { id } if id == "pc-future-1-0000"));
    wait_until("a 收到", || received(&core_a).len() == 1);
}

/// 对方是旧版、不认识我们发的消息而回 `code:unsupported`：发送方得到明确的「对方版本不支持」，
/// 而不是格式错误；回的是别的 id 时仍按格式错误处理。
#[test]
fn push_maps_unsupported_reject_to_upgrade_hint() {
    let dek = Dek::generate();
    let psk = dek.lan_psk();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let (s, _) = listener.accept().unwrap();
        let mut ch = SecureChannel::accept(s, &psk, "old-peer").unwrap();
        while let Ok(m) = ch.recv() {
            let id = match &m {
                Msg::FileOffer(o) => o.id.clone(),
                _ => continue,
            };
            let id = if id == "other" { "x".into() } else { id };
            let _ = ch.send(&Msg::Reject {
                id,
                reason: wind_lan::REJECT_UNSUPPORTED.into(),
            });
        }
    });
    let s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut ch = SecureChannel::connect(s, &dek.lan_psk(), "me").unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    let offer = |id: &str| {
        Msg::FileOffer(wind_lan::FileOffer {
            id: id.into(),
            from: "me".into(),
            ts: 1,
            name: "a.bin".into(),
            size: 1,
            mime: "application/octet-stream".into(),
            kind: wind_lan::FileKind::File,
            thumb_png: Vec::new(),
        })
    };
    let e = push(&mut ch, &offer("f1"), end).unwrap_err();
    assert!(matches!(e, LanError::Unsupported));
    assert_eq!(e.to_string(), "对方版本不支持，请升级清风输入法");
    assert!(matches!(
        push(&mut ch, &offer("other"), end),
        Err(LanError::Frame)
    ));
}
