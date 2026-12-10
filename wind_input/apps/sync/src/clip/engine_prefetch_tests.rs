//! 定向图片的后台预取：忙时退避重试、点选同图等它、不占点选名额、停引擎即止、开关变了不写、不覆盖本机图片。

use super::image_tests::{IMG, Node, node, offers, png};
use super::send_to_tests::{cache_len, cached, wait_prefetched, wait_until};
use super::*;
use crate::clip::image_cache::Audience;
use wind_lan::{FakeDiscovery, FakeNet};

/// 假发送方对一次取图请求的回应。
enum Reply {
    /// 等 `.1` 再一块发出。
    Image(Vec<u8>, Duration),
    Busy,
    /// 握手后直接关。
    Close,
}

/// 假的图片发送方：以 `dev` 在 `net` 上公告，第 n 个取图请求（从 0 数）按 `f(id, n)` 回应。回节点与取图请求数。
fn fake_sender(
    net: &FakeNet,
    dek: &Dek,
    dev: &str,
    f: impl Fn(&str, usize) -> Reply + Send + Sync + 'static,
) -> (FakeDiscovery, Arc<AtomicUsize>) {
    let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = l.local_addr().unwrap().port();
    let gets = Arc::new(AtomicUsize::new(0));
    let (n, f, psk, me) = (gets.clone(), Arc::new(f), dek.lan_psk(), dev.to_string());
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let (n, f, psk, me) = (n.clone(), f.clone(), psk.clone(), me.clone());
            std::thread::spawn(move || {
                s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let Ok(mut ch) = SecureChannel::accept(s, &psk, &me) else {
                    return;
                };
                let Ok(Msg::ImageGet { id }) = ch.recv() else {
                    return;
                };
                let k = n.fetch_add(1, Ordering::SeqCst);
                match f(&id, k) {
                    Reply::Image(b, d) => {
                        std::thread::sleep(d);
                        let _ = ch.send(&Msg::ImageChunk {
                            id,
                            offset: 0,
                            total: b.len() as u64,
                            bytes: b,
                        });
                    }
                    Reply::Busy => {
                        let _ = ch.send(&Msg::Busy { id });
                    }
                    Reply::Close => {}
                }
            });
        }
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
    (node, gets)
}

fn offer(b: &mut Node, from: &str, id: &str, size: usize, direct: bool) {
    let r = b.e.on_inbound(
        from,
        Msg::ImageOffer(ImageOffer {
            id: id.into(),
            from: from.into(),
            ts: 1,
            size: size as u32,
            thumb_png: Vec::new(),
            direct,
        }),
    );
    assert!(matches!(r, Some(Msg::Ack { .. })));
}

fn receiver(net: &FakeNet, dek: &Dek, sender: &str) -> Node {
    let b = node(net, "pc-b", dek, IMG);
    b.e.set_prefetch_retry(Duration::from_millis(20));
    wait_until("b 发现发送方", || {
        b.e.peers().iter().any(|d| d == sender)
    });
    b
}

fn failures(b: &Node) -> usize {
    b.e.stats().prefetch_failures.load(Ordering::SeqCst)
}

fn notices(b: &Node) -> usize {
    b.core
        .sent
        .lock()
        .unwrap()
        .iter()
        .filter(|m| matches!(m, FromSync::ClipNotice { .. }))
        .count()
}

#[test]
fn prefetch_retries_when_sender_busy() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let img = png(60);
    let img2 = img.clone();
    let (_s, gets) = fake_sender(&net, &dek, "pc-a", move |_, n| {
        if n < 2 {
            Reply::Busy
        } else {
            Reply::Image(img2.clone(), Duration::ZERO)
        }
    });
    let mut b = receiver(&net, &dek, "pc-a");
    offer(&mut b, "pc-a", "pc-a-1-0001", img.len(), true);
    wait_prefetched(&b, "pc-a-1-0001");
    assert_eq!(gets.load(Ordering::SeqCst), 3);
}

#[test]
fn prefetch_gives_up_after_three_retries() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (_s, gets) = fake_sender(&net, &dek, "pc-a", |_, _| Reply::Busy);
    let mut b = receiver(&net, &dek, "pc-a");
    offer(&mut b, "pc-a", "pc-a-1-0002", 100, true);
    wait_until("预取放弃", || failures(&b) == 1);
    assert_eq!(gets.load(Ordering::SeqCst), 4);
    assert_eq!(notices(&b), 0);
}

/// 预取失败（发送方握手后就关）：只记日志，不提示、不留缓存。
#[test]
fn failed_prefetch_is_silent() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (_s, _) = fake_sender(&net, &dek, "pc-a", |_, _| Reply::Close);
    let mut b = receiver(&net, &dek, "pc-a");
    offer(&mut b, "pc-a", "pc-a-1-0003", 100, true);
    wait_until("预取失败", || failures(&b) == 1);
    assert_eq!(notices(&b), 0);
    assert_eq!(cache_len(&b), 0);
}

/// 点选的正是在预取的那张：等预取完成后直接用，不另取一次。
#[test]
fn click_during_prefetch_of_same_image_waits() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let img = png(61);
    let img2 = img.clone();
    let (_s, gets) = fake_sender(&net, &dek, "pc-a", move |_, _| {
        Reply::Image(img2.clone(), Duration::from_millis(600))
    });
    let mut b = receiver(&net, &dek, "pc-a");
    offer(&mut b, "pc-a", "pc-a-1-0004", img.len(), true);
    wait_until("预取在途", || gets.load(Ordering::SeqCst) == 1);
    assert_eq!(b.e.image_fetcher().fetch("pc-a-1-0004"), Ok(img.len()));
    assert_eq!(*b.w.images.lock().unwrap(), [img]);
    assert_eq!(gets.load(Ordering::SeqCst), 1);
}

/// 预取不占点选名额：预取一张大图期间点选另一张，照常取到。
#[test]
fn click_other_image_during_prefetch_is_not_refused() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (slow, fast) = (png(62), png(63));
    let (slow2, fast2) = (slow.clone(), fast.clone());
    let (_s, gets) = fake_sender(&net, &dek, "pc-a", move |id, _| {
        if id.ends_with("slow") {
            Reply::Image(slow2.clone(), Duration::from_millis(1500))
        } else {
            Reply::Image(fast2.clone(), Duration::ZERO)
        }
    });
    let mut b = receiver(&net, &dek, "pc-a");
    offer(&mut b, "pc-a", "pc-a-1-slow", slow.len(), true);
    wait_until("预取在途", || gets.load(Ordering::SeqCst) == 1);
    offer(&mut b, "pc-a", "pc-a-1-fast", fast.len(), false);
    let t0 = Instant::now();
    assert_eq!(b.e.image_fetcher().fetch("pc-a-1-fast"), Ok(fast.len()));
    assert!(
        t0.elapsed() < Duration::from_millis(1000),
        "{:?}",
        t0.elapsed()
    );
}

/// 引擎停掉后，排着的预取不再取。
#[test]
fn stopped_engine_does_not_continue_prefetch_queue() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let img = png(64);
    let img2 = img.clone();
    let (_s, gets) = fake_sender(&net, &dek, "pc-a", move |_, _| {
        Reply::Image(img2.clone(), Duration::from_millis(400))
    });
    let mut b = receiver(&net, &dek, "pc-a");
    offer(&mut b, "pc-a", "pc-a-1-0005", img.len(), true);
    wait_until("预取在途", || gets.load(Ordering::SeqCst) == 1);
    offer(&mut b, "pc-a", "pc-a-1-0006", img.len(), true);
    drop(b);
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(gets.load(Ordering::SeqCst), 1);
}

/// 取图期间关掉了图片同步：取回的不写进缓存。
#[test]
fn prefetch_rechecks_switches_before_storing() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let img = png(65);
    let img2 = img.clone();
    let (_s, gets) = fake_sender(&net, &dek, "pc-a", move |_, _| {
        Reply::Image(img2.clone(), Duration::from_millis(500))
    });
    let mut b = receiver(&net, &dek, "pc-a");
    offer(&mut b, "pc-a", "pc-a-1-0007", img.len(), true);
    wait_until("预取在途", || gets.load(Ordering::SeqCst) == 1);
    b.e.set_settings(ClipSettings {
        images: false,
        ..IMG
    });
    wait_until("预取作罢", || failures(&b) == 1);
    assert_eq!(cache_len(&b), 0);
}

/// 预取的 id 与本机缓存里的图片撞了：不覆盖本机的。
#[test]
fn prefetch_does_not_overwrite_local_image() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let theirs = png(66);
    let theirs2 = theirs.clone();
    let (_s, _) = fake_sender(&net, &dek, "pc-a", move |_, _| {
        Reply::Image(theirs2.clone(), Duration::ZERO)
    });
    let mut b = receiver(&net, &dek, "pc-a");
    let mine = png(67);
    lock(&b.e.inbox.share().cache)
        .as_mut()
        .unwrap()
        .put("pc-a-1-0008", &mine)
        .unwrap();
    offer(&mut b, "pc-a", "pc-a-1-0008", theirs.len(), true);
    wait_until("预取作罢", || failures(&b) == 1);
    assert_eq!(cached(&b, "pc-a-1-0008"), Some(Audience::Circle));
    let got = lock(&b.e.inbox.share().cache)
        .as_ref()
        .unwrap()
        .get("pc-a-1-0008");
    assert_eq!(got, Some(mine));
}

/// 预取排队有上限：在途 1 张 + 排队 4 张，多出的丢弃（点选时再取）。
#[test]
fn prefetch_queue_is_capped() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let img = png(68);
    let img2 = img.clone();
    let (_s, gets) = fake_sender(&net, &dek, "pc-a", move |_, _| {
        Reply::Image(img2.clone(), Duration::from_millis(200))
    });
    let mut b = receiver(&net, &dek, "pc-a");
    offer(&mut b, "pc-a", "pc-a-1-q0", img.len(), true);
    wait_until("预取在途", || gets.load(Ordering::SeqCst) == 1);
    for i in 1..=6 {
        offer(&mut b, "pc-a", &format!("pc-a-1-q{i}"), img.len(), true);
    }
    wait_until("排队的取完", || gets.load(Ordering::SeqCst) == 5);
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(gets.load(Ordering::SeqCst), 5);
    assert_eq!(offers(&b.core).len(), 7, "都照常列出");
}

/// 还在预取队列里的图被先点选了：点选取到的原图留作预取结果，出队时不再取一遍。
#[test]
fn clicked_queued_image_is_not_fetched_again() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let img = png(69);
    let img2 = img.clone();
    let (_s, gets) = fake_sender(&net, &dek, "pc-a", move |id, _| {
        let d = if id.ends_with("q0") { 400 } else { 0 };
        Reply::Image(img2.clone(), Duration::from_millis(d))
    });
    let mut b = receiver(&net, &dek, "pc-a");
    offer(&mut b, "pc-a", "pc-a-1-q0", img.len(), true);
    wait_until("预取在途", || gets.load(Ordering::SeqCst) == 1);
    offer(&mut b, "pc-a", "pc-a-1-q1", img.len(), true);
    assert_eq!(b.e.image_fetcher().fetch("pc-a-1-q1"), Ok(img.len()));
    assert_eq!(gets.load(Ordering::SeqCst), 2);
    wait_prefetched(&b, "pc-a-1-q0");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(gets.load(Ordering::SeqCst), 2, "点选过的不该再取");
    assert_eq!(cached(&b, "pc-a-1-q1"), Some(Audience::Received));
}
