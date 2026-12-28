//! 发送一侧的时限与隔离：每次推送有总时限，一台慢 / 恶意的设备拖不住发给别的设备，引擎停掉时进行中的推送立即中断，
//! 失败过的设备退避、上线即恢复（设计 docs/design/sync-clipboard.md §5.3「连接时限」）。

use super::*;
use crate::testing::FakeCore;
use std::io::{Read, Write};
use wind_lan::{FakeDiscovery, FakeNet};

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

fn engine(net: &FakeNet, dev: &str, dek: &Dek) -> (ClipEngine, Arc<FakeCore>) {
    let core = Arc::new(FakeCore::default());
    let e = ClipEngine::new(dev.into(), dek, ON, Box::new(net.node()), core.clone());
    (e, core)
}

fn wait_until(what: &str, limit: Duration, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + limit;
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

/// 假对端：在 FakeNet 上以同圈标签公告一个剪贴板服务，每条进来的连接交给 `conn` 处理；回节点（可再公告）、已接受的连接数与端口。
fn fake_peer(
    net: &FakeNet,
    dek: &Dek,
    dev: &str,
    conn: impl Fn(TcpStream) + Send + Sync + 'static,
) -> (FakeDiscovery, Arc<AtomicUsize>, u16) {
    let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = l.local_addr().unwrap().port();
    let accepted = Arc::new(AtomicUsize::new(0));
    let (n, conn) = (accepted.clone(), Arc::new(conn));
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            n.fetch_add(1, Ordering::SeqCst);
            let conn = conn.clone();
            std::thread::spawn(move || conn(s));
        }
    });
    let mut node = net.node();
    announce(&mut node, dek, dev, port);
    (node, accepted, port)
}

fn announce(node: &mut FakeDiscovery, dek: &Dek, dev: &str, port: u16) {
    node.announce(&Announce::new(
        dev,
        port,
        ServiceKind::Clip {
            tag: group_tag(&dek.lan_psk()),
        },
    ))
    .unwrap();
}

/// 没有密钥的设备重放发现标签：接受连接后声明一条 65535 字节的握手消息，再每 100 ms 吐一个字节（单次读超时永远到不了）。
/// 连接被关掉时置 `closed`。
fn dripper(closed: Arc<AtomicBool>) -> impl Fn(TcpStream) + Send + Sync + 'static {
    move |mut s: TcpStream| {
        let mut first = [0u8; 2];
        let _ = s.read_exact(&mut first);
        let mut ok = s.write_all(&[0xff, 0xff]).is_ok();
        while ok {
            std::thread::sleep(Duration::from_millis(100));
            ok = s.write_all(&[0]).is_ok();
        }
        closed.store(true, Ordering::SeqCst);
    }
}

/// 握手阶段慢吐字节的对端排在前面，也不耽误发给另一台同圈设备：各台设备并行推送，慢的那台只占它自己的时限。
#[test]
fn dripping_peer_does_not_delay_delivery_to_other_peer() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (mut a, _) = engine(&net, "pc-a", &dek);
    a.set_deliver_deadline(Duration::from_secs(2));
    let (_bad, accepted, _) = fake_peer(&net, &dek, "evil", dripper(Arc::default()));
    wait_until("a 发现 evil", Duration::from_secs(5), || {
        a.peers().contains(&"evil".to_string())
    });
    let (_b, core_b) = engine(&net, "pc-b", &dek);
    wait_until("a 发现 b", Duration::from_secs(5), || {
        a.peers().contains(&"pc-b".to_string())
    });
    let t0 = Instant::now();
    a.on_local_copy("给 b 的", PLAIN);
    wait_until("b 收到", Duration::from_secs(10), || {
        !texts(&core_b).is_empty()
    });
    assert!(
        t0.elapsed() < Duration::from_millis(1500),
        "发给 b 被慢对端拖了 {:?}",
        t0.elapsed()
    );
    // 各对端并行投递，b 收到时慢对端那条连接可能还没被接受，所以要等。
    wait_until("慢对端也被尝试过", Duration::from_secs(5), || {
        accepted.load(Ordering::SeqCst) >= 1
    });
}

/// 已认证的对端收了条目却从不回 Ack、只不停发 Ping：到推送总时限即断开，发送线程不被困住。
#[test]
fn peer_spamming_ping_without_ack_is_cut_at_deadline() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (mut a, _) = engine(&net, "pc-a", &dek);
    a.set_deliver_deadline(Duration::from_millis(800));
    let psk = dek.lan_psk();
    let held = Arc::new(Mutex::new(None::<Duration>));
    let held2 = held.clone();
    let (_pinger, _, _) = fake_peer(&net, &dek, "pinger", move |s| {
        let start = Instant::now();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let Ok(mut ch) = SecureChannel::accept(s, &psk, "pinger") else {
            return;
        };
        if !matches!(ch.recv(), Ok(Msg::Clip(_))) {
            return;
        }
        while ch.send(&Msg::Ping).is_ok() {
            std::thread::sleep(Duration::from_millis(50));
        }
        *held2.lock().unwrap() = Some(start.elapsed());
    });
    wait_until("a 发现 pinger", Duration::from_secs(5), || {
        a.peers().contains(&"pinger".to_string())
    });
    a.on_local_copy("不会被确认", PLAIN);
    wait_until("连接被断开", Duration::from_secs(6), || {
        held.lock().unwrap().is_some()
    });
    let d = held.lock().unwrap().unwrap();
    assert!(d < Duration::from_millis(2000), "连接被占了 {d:?}");
}

/// 引擎停掉（键盘收起、关开关）时，卡在慢对端握手上的推送立即中断，不等推送时限。
#[test]
fn stopping_engine_interrupts_inflight_delivery() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (mut a, _) = engine(&net, "pc-a", &dek);
    a.set_deliver_deadline(Duration::from_secs(30));
    let closed = Arc::new(AtomicBool::new(false));
    let (_bad, accepted, _) = fake_peer(&net, &dek, "evil", dripper(closed.clone()));
    wait_until("a 发现 evil", Duration::from_secs(5), || {
        a.peers().contains(&"evil".to_string())
    });
    a.on_local_copy("发不出去", PLAIN);
    wait_until("evil 接到连接", Duration::from_secs(5), || {
        accepted.load(Ordering::SeqCst) == 1
    });
    std::thread::sleep(Duration::from_millis(200));
    assert!(!closed.load(Ordering::SeqCst));
    let t0 = Instant::now();
    drop(a);
    wait_until(
        "进行中的连接被关掉",
        Duration::from_secs(5),
        || closed.load(Ordering::SeqCst),
    );
    assert!(
        t0.elapsed() < Duration::from_millis(1500),
        "{:?}",
        t0.elapsed()
    );
}

/// 推送失败过的设备在退避期内不再尝试（不让每次复制都等它一次），它重新上线（mDNS `Up`）即解除退避并补发。
#[test]
fn failed_peer_is_backed_off_until_it_comes_up_again() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (mut a, _) = engine(&net, "pc-a", &dek);
    // 接受即关：握手立刻失败
    let (mut bad, accepted, port) = fake_peer(&net, &dek, "gone", drop);
    let (_b, core_b) = engine(&net, "pc-b", &dek);
    wait_until("a 发现两台", Duration::from_secs(5), || {
        a.peers().len() == 2
    });
    a.on_local_copy("第一条", PLAIN);
    wait_until("b 收到第一条", Duration::from_secs(5), || {
        texts(&core_b).len() == 1
    });
    wait_until("gone 被试过一次", Duration::from_secs(5), || {
        accepted.load(Ordering::SeqCst) == 1
    });
    a.on_local_copy("第二条", PLAIN);
    wait_until("b 收到第二条", Duration::from_secs(5), || {
        texts(&core_b).len() == 2
    });
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(accepted.load(Ordering::SeqCst), 1, "退避期内不该再连");
    // 同一实例重复公告（mDNS 缓存刷新时会再解析一次）不算重新上线，不解除退避
    announce(&mut bad, &dek, "gone", port);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(accepted.load(Ordering::SeqCst), 1, "重复的上线不该清退避");
    // 真的重新上线（换了进程、实例号不同，地址相同）：解除退避，补发它没确认的
    bad.stop();
    let mut again = net.node();
    announce(&mut again, &dek, "gone", port);
    wait_until("上线后补发", Duration::from_secs(5), || {
        accepted.load(Ordering::SeqCst) == 2
    });
}

fn peer_at(dev: &str, port: u16) -> Peer {
    Peer::new(
        dev,
        SocketAddr::from(([127, 0, 0, 1], port)),
        ServiceKind::Clip { tag: [0; 8] },
        "x",
    )
}

/// 退避逐次翻倍、封顶 60 秒；推成、或该设备重新上线即清零；只管失败的那台。
#[test]
fn backoff_doubles_caps_and_resets() {
    let (p, q) = (peer_at("gone", 1), peer_at("pc-b", 2));
    let t = Instant::now();
    let mut b = Backoff::default();
    assert!(!b.blocked(&p.addr, t));
    b.failed(&p, t);
    assert!(b.blocked(&p.addr, t + BACKOFF_BASE - Duration::from_millis(1)));
    assert!(!b.blocked(&p.addr, t + BACKOFF_BASE));
    assert!(!b.blocked(&q.addr, t), "别的设备不受影响");
    b.failed(&p, t);
    assert!(b.blocked(&p.addr, t + BACKOFF_BASE * 2 - Duration::from_millis(1)));
    for _ in 0..20 {
        b.failed(&p, t);
    }
    assert!(b.blocked(&p.addr, t + BACKOFF_MAX - Duration::from_millis(1)));
    assert!(!b.blocked(&p.addr, t + BACKOFF_MAX));
    b.ok(&p.addr);
    assert!(!b.blocked(&p.addr, t));
    b.failed(&p, t);
    b.failed(&q, t);
    b.reset_dev("gone");
    assert!(!b.blocked(&p.addr, t));
    assert!(b.blocked(&q.addr, t));
}

/// 空闲的引擎（键盘显示着、没有连接也没有复制）不醒：监听阻塞在 accept 上，握手看门狗没有待查的连接就一直睡，
/// 发送线程阻塞等工作。轮询会让手机每秒醒几十次。停掉时监听立即退出、端口随之关闭。
#[test]
fn idle_engine_does_not_wake_and_stops_promptly() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (a, _) = engine(&net, "pc-a", &dek);
    let port = a.port().unwrap();
    std::thread::sleep(Duration::from_millis(600));
    let st = a.stats();
    assert_eq!(st.listen_wakeups.load(Ordering::SeqCst), 0, "监听在轮询");
    assert_eq!(
        st.watchdog_wakeups.load(Ordering::SeqCst),
        0,
        "看门狗在轮询"
    );
    assert_eq!(st.send_jobs.load(Ordering::SeqCst), 0);
    // 有连接进来才醒，到握手时限再醒一次
    let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    wait_until("监听醒来", Duration::from_secs(2), || {
        a.stats().listen_wakeups.load(Ordering::SeqCst) == 1
    });
    drop(s);
    let t0 = Instant::now();
    drop(a);
    wait_until("端口关闭", Duration::from_secs(2), || {
        TcpStream::connect_timeout(
            &SocketAddr::from(([127, 0, 0, 1], port)),
            Duration::from_millis(200),
        )
        .is_err()
    });
    assert!(
        t0.elapsed() < Duration::from_millis(500),
        "{:?}",
        t0.elapsed()
    );
}

/// accept 出错：只有资源耗尽才歇一秒，单条连接被对端掐断之类直接接下一条（否则一个捣乱的设备能让监听每次停一秒）。
#[test]
fn accept_pauses_only_on_resource_exhaustion() {
    use std::io::{Error, ErrorKind};
    #[cfg(unix)]
    let exhausted = [
        24,
        23,
        if cfg!(target_vendor = "apple") {
            55
        } else {
            105
        },
        12,
    ];
    #[cfg(windows)]
    let exhausted = [10024, 10055];
    for code in exhausted {
        assert!(
            accept_error_needs_pause(&Error::from_raw_os_error(code)),
            "{code}"
        );
    }
    assert!(accept_error_needs_pause(&Error::from(
        ErrorKind::OutOfMemory
    )));
    for k in [
        ErrorKind::ConnectionAborted,
        ErrorKind::ConnectionReset,
        ErrorKind::Interrupted,
        ErrorKind::WouldBlock,
    ] {
        assert!(!accept_error_needs_pause(&Error::from(k)), "{k:?}");
    }
}

/// 退避到期后，下一个不论什么工作（这里是图片预告）都顺带把它欠的文字补上，且排在预告之前。
#[test]
fn owed_backlog_rides_along_with_next_job_after_backoff() {
    use super::image_tests::{IMG, node, png};
    let net = FakeNet::new();
    let dek = Dek::generate();
    let mut a = node(&net, "pc-a", &dek, IMG);
    a.e.set_backoff_base(Duration::from_millis(200));
    let good = Arc::new(AtomicBool::new(false));
    let got = Arc::new(Mutex::new(Vec::<String>::new()));
    let (psk, good2, got2) = (dek.lan_psk(), good.clone(), got.clone());
    let (_flaky, accepted, _) = fake_peer(&net, &dek, "flaky", move |s| {
        if !good2.load(Ordering::SeqCst) {
            return;
        }
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let Ok(mut ch) = SecureChannel::accept(s, &psk, "flaky") else {
            return;
        };
        while let Ok(m) = ch.recv() {
            let (what, id) = match m {
                Msg::Clip(c) => (c.text, c.id),
                Msg::ImageOffer(o) => ("预告".to_string(), o.id),
                _ => continue,
            };
            got2.lock().unwrap().push(what);
            if ch.send(&Msg::Ack { id }).is_err() {
                return;
            }
        }
    });
    wait_until("a 发现 flaky", Duration::from_secs(5), || {
        a.e.peers().contains(&"flaky".to_string())
    });
    a.e.on_local_copy("欠的", PLAIN);
    wait_until("第一次失败", Duration::from_secs(5), || {
        accepted.load(Ordering::SeqCst) == 1
    });
    good.store(true, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(400));
    a.e.on_local_image(&png(3), PLAIN);
    wait_until("收到预告", Duration::from_secs(5), || {
        got.lock().unwrap().iter().any(|w| w == "预告")
    });
    assert_eq!(*got.lock().unwrap(), ["欠的", "预告"]);
}
