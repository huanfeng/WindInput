use super::*;
use std::io::{Read, Write};
use std::net::Shutdown;
use std::sync::mpsc::Receiver;
use wind_lan::{BrowseFilter, FakeNet, Peer, PeerEvent};

const DEK: &str = "q0ZfT2xvY2tlZF9ERUtfYmFzZTY0X3NlY3JldF8xMjM0NTY=";

/// 可手动快进的时钟。
#[derive(Clone)]
struct FakeClock(Arc<Mutex<Instant>>);

impl FakeClock {
    fn new() -> Self {
        FakeClock(Arc::new(Mutex::new(Instant::now())))
    }
    fn clock(&self) -> Clock {
        let me = self.0.clone();
        Arc::new(move || *me.lock().unwrap())
    }
    fn advance(&self, d: Duration) {
        *self.0.lock().unwrap() += d;
    }
}

/// 新设备一侧：只看配对服务。
fn browse_pair(net: &FakeNet) -> (Box<dyn Discovery + Send>, Receiver<PeerEvent>) {
    let mut d: Box<dyn Discovery + Send> = Box::new(net.node());
    let rx = d
        .browse(BrowseFilter {
            own_dev: "joiner".into(),
            own_tag: None,
        })
        .unwrap();
    (d, rx)
}

fn next(rx: &Receiver<PeerEvent>) -> Option<PeerEvent> {
    rx.recv_timeout(Duration::from_secs(5)).ok()
}

fn up(rx: &Receiver<PeerEvent>) -> Peer {
    match next(rx) {
        Some(PeerEvent::Up(p)) => p,
        other => panic!("应先看到配对服务上线: {other:?}"),
    }
}

fn wait_down(rx: &Receiver<PeerEvent>) {
    match next(rx) {
        Some(PeerEvent::Down { dev, .. }) => assert_eq!(dev, "host"),
        other => panic!("应看到配对服务下线: {other:?}"),
    }
}

fn open(net: &FakeNet, clock: &FakeClock) -> PairWindow {
    PairWindow::open("host", DEK.into(), Box::new(net.node()), clock.clock()).unwrap()
}

fn wait_state(w: &PairWindow, want: WindowState) {
    let end = Instant::now() + Duration::from_secs(5);
    while w.state().0 != want {
        assert!(
            Instant::now() < end,
            "窗口状态 {:?}，应为 {want:?}",
            w.state()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wrong(code: &str) -> String {
    let n: u32 = code.parse().unwrap();
    format!("{:06}", (n + 1) % 1_000_000)
}

#[test]
fn no_pair_service_without_open_window() {
    let net = FakeNet::new();
    let (_d, rx) = browse_pair(&net);
    assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
    let clock = FakeClock::new();
    let w = open(&net, &clock);
    let p = up(&rx);
    assert_eq!((p.dev.as_str(), p.kind), ("host", ServiceKind::Pair));
    w.close();
    wait_down(&rx);
    // 关闭后端口不再接受连接
    assert!(TcpStream::connect(p.addr).is_err());
    assert!(join(p.addr, &w.code).is_err());
    assert_eq!(w.state().0, WindowState::Closed);
}

#[test]
fn code_is_single_use() {
    let net = FakeNet::new();
    let clock = FakeClock::new();
    let (_d, rx) = browse_pair(&net);
    let w = open(&net, &clock);
    let p = up(&rx);
    let g = join(p.addr, &w.code).unwrap();
    assert_eq!(g.dek_b64, DEK);
    assert_eq!(g.host_device, "host");
    wait_state(&w, WindowState::Paired);
    wait_down(&rx);
    assert!(join(p.addr, &w.code).is_err(), "同一个码不能再用");
}

#[test]
fn three_wrong_codes_close_the_window() {
    let net = FakeNet::new();
    let clock = FakeClock::new();
    let (_d, rx) = browse_pair(&net);
    let w = open(&net, &clock);
    let p = up(&rx);
    // 三次分别来自三条连接，共用一个预算
    for left in [2u8, 1] {
        assert!(join(p.addr, &wrong(&w.code)).is_err());
        // 加入方看到断开时，发码端可能还没记下这次
        let end = Instant::now() + Duration::from_secs(5);
        while w.state().1 != left && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(w.state(), (WindowState::Open, left));
    }
    assert!(join(p.addr, &wrong(&w.code)).is_err());
    wait_state(&w, WindowState::Exhausted);
    assert_eq!(w.state().1, 0);
    wait_down(&rx);
    assert!(join(p.addr, &w.code).is_err(), "作废后正确的码也不行");
}

#[test]
fn expired_window_rejects_pairing() {
    let net = FakeNet::new();
    let clock = FakeClock::new();
    let (_d, rx) = browse_pair(&net);
    let w = open(&net, &clock);
    let p = up(&rx);
    assert_eq!(w.expires_in(), CODE_TTL);
    clock.advance(CODE_TTL - Duration::from_secs(1));
    assert_eq!(w.state().0, WindowState::Open);
    clock.advance(Duration::from_secs(1));
    wait_state(&w, WindowState::Expired);
    wait_down(&rx);
    assert!(join(p.addr, &w.code).is_err());
}

/// 读一条 `u16 BE 长度 + 字节` 的消息（原样，含长度头）。
fn read_msg(s: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut len = [0u8; 2];
    s.read_exact(&mut len)?;
    let mut buf = vec![0u8; u16::from_be_bytes(len) as usize];
    s.read_exact(&mut buf)?;
    Ok([len.to_vec(), buf].concat())
}

#[test]
fn handshake_crossing_the_deadline_gets_no_dek() {
    let net = FakeNet::new();
    let clock = FakeClock::new();
    let (_d, rx) = browse_pair(&net);
    let w = open(&net, &clock);
    let host_addr = up(&rx).addr;

    // 中继：转发 join 的 PAKE 消息与 host 的回应；join 的确认标签到手后把时钟拨过到期时刻再转发，
    // 记下此后 host 发出的全部字节。
    let relay_l = TcpListener::bind("127.0.0.1:0").unwrap();
    let relay_addr = relay_l.local_addr().unwrap();
    let c = clock.clone();
    let relay = std::thread::spawn(move || {
        let (mut j, _) = relay_l.accept().unwrap();
        let mut h = TcpStream::connect(host_addr).unwrap();
        h.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        h.write_all(&read_msg(&mut j).unwrap()).unwrap();
        j.write_all(&read_msg(&mut h).unwrap()).unwrap();
        let confirm = read_msg(&mut j).unwrap();
        c.advance(CODE_TTL);
        h.write_all(&confirm).unwrap();
        let mut after = Vec::new();
        let _ = h.read_to_end(&mut after);
        let _ = j.shutdown(Shutdown::Both);
        after
    });
    let r = join(relay_addr, &w.code);
    let after = relay.join().unwrap();
    assert!(r.is_err(), "跨过到期时刻的握手不得成功");
    assert!(
        after.is_empty(),
        "host 不得再发出任何字节（确认标签与授权）"
    );
    wait_state(&w, WindowState::Expired);
}

#[test]
fn valid_code_is_six_digits() {
    assert!(valid_code("012345"));
    assert!(!valid_code("12345"));
    assert!(!valid_code("1234567"));
    assert!(!valid_code("12345a"));
    assert!(!valid_code("１２３４５６"));
}
