use super::*;
use crate::clip::image::{Rgba, encode_png};

fn flag(on: bool) -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(on))
}

#[test]
fn display_choice() {
    assert_eq!(x11_display(Some(":0"), None), Ok(":0".to_string()));
    // XWayland：两者都有时走 X11
    assert_eq!(x11_display(Some(":1"), Some("wayland-0")), Ok(":1".into()));
    assert!(matches!(
        x11_display(None, Some("wayland-0")),
        Err(WatchError::Unsupported(_))
    ));
    assert!(matches!(
        x11_display(None, None),
        Err(WatchError::Unsupported(_))
    ));
    assert!(matches!(
        x11_display(Some(""), None),
        Err(WatchError::Unsupported(_))
    ));
}

/// 连不上 X 服务器：`start` 报 Unsupported、不起线程；写入同样报错而不是崩。
#[test]
fn unreachable_display_is_unsupported() {
    let mut w = X11Watcher::with_display(Some(":4321".into()), None);
    let (tx, _rx) = std::sync::mpsc::channel();
    assert!(matches!(
        w.start(tx, flag(false)),
        Err(WatchError::Unsupported(_))
    ));
    assert!(w.write_text("x").is_err());
    w.stop();
}

/// 没有图形会话（服务器上跑）：同上。
#[test]
fn no_session_is_unsupported() {
    let mut w = X11Watcher::with_display(None, None);
    let (tx, _rx) = std::sync::mpsc::channel();
    assert!(matches!(
        w.start(tx, flag(false)),
        Err(WatchError::Unsupported(_))
    ));
}

/// 真实 X 服务器上的用例共用同一个 CLIPBOARD，不能并行。
static REAL_DISPLAY: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 真实 X 服务器上的往返（需要 DISPLAY，例如 `Xvfb :9 & DISPLAY=:9 cargo test -- --ignored x11_roundtrip`）：
/// A 写入 → B 监听到同一文本；A 不把自己的写入报出来；B 能从 A 读出（A 应答了粘贴请求）。
#[test]
#[ignore]
fn x11_roundtrip_on_real_display() {
    let _g = REAL_DISPLAY.lock().unwrap_or_else(|e| e.into_inner());
    let (txa, rxa) = std::sync::mpsc::channel();
    let (txb, rxb) = std::sync::mpsc::channel();
    let mut a = X11Watcher::from_env();
    let mut b = X11Watcher::from_env();
    a.start(txa, flag(false)).unwrap();
    b.start(txb, flag(false)).unwrap();
    for text in ["第一条 clip", "second"] {
        a.write_text(text).unwrap();
        match rxb.recv_timeout(Duration::from_secs(3)).unwrap() {
            Input::ClipChanged {
                text: got,
                excluded,
            } => {
                assert!(!excluded);
                assert_eq!(got, text);
            }
            other => panic!("意外输入 {other:?}"),
        }
    }
    assert!(
        rxa.recv_timeout(Duration::from_millis(300)).is_err(),
        "自己写入的不报"
    );
    // B 写入后 A 看得见，A 失去所有权
    b.write_text("from b").unwrap();
    match rxa.recv_timeout(Duration::from_secs(3)).unwrap() {
        Input::ClipChanged { text, .. } => assert_eq!(text, "from b"),
        other => panic!("意外输入 {other:?}"),
    }
    a.stop();
    b.stop();
}

/// 假应用提供的 target 名 → 值。
type OwnerItems = Vec<(&'static str, Vec<u8>)>;

/// 测试用的另一个应用：持有 CLIPBOARD，按 `items`（target 名 → 值）应答，直到 `stop` 置位。
fn fake_owner(items: OwnerItems, stop: std::sync::Arc<AtomicBool>) -> std::thread::JoinHandle<()> {
    slow_owner(items, Vec::new(), stop)
}

/// 同 [`fake_owner`]，但对 `delays` 里的 target（含 TARGETS）先睡这么久再应答（模拟迟钝的应用）。
fn slow_owner(
    items: OwnerItems,
    delays: Vec<(&'static str, Duration)>,
    stop: std::sync::Arc<AtomicBool>,
) -> std::thread::JoinHandle<()> {
    use x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT;
    let (conn, screen) = x11rb::connect(None).unwrap();
    let atom = |n: &str| {
        conn.intern_atom(false, n.as_bytes())
            .unwrap()
            .reply()
            .unwrap()
            .atom
    };
    let clipboard = atom("CLIPBOARD");
    let targets = atom("TARGETS");
    let items: Vec<(Atom, Vec<u8>)> = items.into_iter().map(|(n, v)| (atom(n), v)).collect();
    let delays: Vec<(Atom, Duration)> = delays.into_iter().map(|(n, d)| (atom(n), d)).collect();
    let root = conn.setup().roots[screen].root;
    let win = conn.generate_id().unwrap();
    conn.create_window(
        COPY_DEPTH_FROM_PARENT,
        win,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        0,
        &CreateWindowAux::new(),
    )
    .unwrap();
    conn.set_selection_owner(win, clipboard, CURRENT_TIME)
        .unwrap();
    conn.flush().unwrap();
    std::thread::spawn(move || {
        while !stop.load(Ordering::SeqCst) {
            let Some(Event::SelectionRequest(r)) = conn.poll_for_event().unwrap() else {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            };
            if let Some((_, d)) = delays.iter().find(|(a, _)| *a == r.target) {
                std::thread::sleep(*d);
            }
            let ok = if r.target == targets {
                let mut list: Vec<Atom> = items.iter().map(|(a, _)| *a).collect();
                list.push(targets);
                conn.change_property32(
                    PropMode::REPLACE,
                    r.requestor,
                    r.property,
                    AtomEnum::ATOM,
                    &list,
                )
                .unwrap();
                true
            } else if let Some((a, v)) = items.iter().find(|(a, _)| *a == r.target) {
                conn.change_property8(PropMode::REPLACE, r.requestor, r.property, *a, v)
                    .unwrap();
                true
            } else {
                false
            };
            let ev = SelectionNotifyEvent {
                response_type: SELECTION_NOTIFY_EVENT,
                sequence: 0,
                time: r.time,
                requestor: r.requestor,
                selection: r.selection,
                target: r.target,
                property: if ok { r.property } else { NONE },
            };
            conn.send_event(false, r.requestor, EventMask::NO_EVENT, ev)
                .unwrap();
            conn.flush().unwrap();
        }
    })
}

/// 真实 X 服务器上：带 `x-kde-passwordManagerHint: secret` 的复制报为 excluded、不读正文；
/// 提示值不是 secret 的照常；只有图片的报为不可发送。
#[test]
#[ignore]
fn x11_password_hint_on_real_display() {
    let _g = REAL_DISPLAY.lock().unwrap_or_else(|e| e.into_inner());
    let (tx, rx) = std::sync::mpsc::channel();
    let mut w = X11Watcher::from_env();
    w.start(tx, flag(false)).unwrap();
    let cases: Vec<(OwnerItems, Option<&str>)> = vec![
        (
            vec![
                ("UTF8_STRING", b"hunter2".to_vec()),
                (formats::X11_PASSWORD_HINT, b"secret".to_vec()),
            ],
            None,
        ),
        (
            vec![
                ("UTF8_STRING", b"plain".to_vec()),
                (formats::X11_PASSWORD_HINT, b"other".to_vec()),
            ],
            Some("plain"),
        ),
        (vec![("image/png", vec![0x89, b'P'])], None),
        (
            vec![("UTF8_STRING", "中文".as_bytes().to_vec())],
            Some("中文"),
        ),
    ];
    for (items, want) in cases {
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let owner = fake_owner(items, stop.clone());
        let got = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        stop.store(true, Ordering::SeqCst);
        owner.join().unwrap();
        match got {
            Input::ClipChanged { text, excluded } => {
                assert_eq!(excluded, want.is_none(), "{text:?}");
                assert_eq!(text, want.unwrap_or(""));
            }
            other => panic!("意外输入 {other:?}"),
        }
    }
    w.stop();
}

/// 迟到的应答不能被当成后一次取数的应答：上一个应用的 TARGETS 应答超时后才到，恰好落在
/// 下一个（带密码提示的）应用的提示取数期间——提示判定不受污染，密码内容仍被排除。
#[test]
#[ignore]
fn x11_late_reply_does_not_answer_next_fetch() {
    let _g = REAL_DISPLAY.lock().unwrap_or_else(|e| e.into_inner());
    let (tx, rx) = std::sync::mpsc::channel();
    let mut w = X11Watcher::from_env();
    w.start(tx, flag(false)).unwrap();
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let first = slow_owner(
        vec![("UTF8_STRING", b"plain".to_vec())],
        vec![("TARGETS", FETCH_TIMEOUT + Duration::from_millis(500))],
        stop.clone(),
    );
    // 第一次取数超时：报不可发送
    match rx.recv_timeout(Duration::from_secs(3)).unwrap() {
        Input::ClipChanged { excluded, .. } => assert!(excluded),
        other => panic!("意外输入 {other:?}"),
    }
    // 密码应用接手；它的提示应答慢，第一个应用的迟到应答会先到
    let second = slow_owner(
        vec![
            ("UTF8_STRING", b"hunter2".to_vec()),
            (formats::X11_PASSWORD_HINT, b"secret".to_vec()),
        ],
        vec![(formats::X11_PASSWORD_HINT, Duration::from_millis(900))],
        stop.clone(),
    );
    let got = rx.recv_timeout(Duration::from_secs(4)).unwrap();
    stop.store(true, Ordering::SeqCst);
    first.join().unwrap();
    second.join().unwrap();
    w.stop();
    match got {
        Input::ClipChanged { text, excluded } => {
            assert!(excluded, "密码内容被发出: {text:?}");
            assert_eq!(text, "");
        }
        other => panic!("意外输入 {other:?}"),
    }
}

/// 应答匹配：请求方、选区、target、属性、时间都要对得上；拒绝（属性 NONE）与不回填时间的应答也认。
#[test]
fn reply_matching() {
    let req = Request {
        win: 7,
        selection: 100,
        target: 200,
        property: 300,
        time: 4242,
    };
    let ok = SelectionNotifyEvent {
        response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
        sequence: 0,
        time: 4242,
        requestor: 7,
        selection: 100,
        target: 200,
        property: 300,
    };
    assert!(req.answered_by(&ok));
    assert!(req.answered_by(&SelectionNotifyEvent {
        property: NONE,
        ..ok
    }));
    assert!(req.answered_by(&SelectionNotifyEvent {
        time: CURRENT_TIME,
        ..ok
    }));
    let wrong = [
        SelectionNotifyEvent { requestor: 8, ..ok },
        SelectionNotifyEvent {
            selection: 101,
            ..ok
        },
        SelectionNotifyEvent { target: 201, ..ok },
        SelectionNotifyEvent {
            property: 301,
            ..ok
        },
        SelectionNotifyEvent { time: 4000, ..ok },
    ];
    for n in wrong {
        assert!(!req.answered_by(&n), "{n:?}");
    }
}

/// 不可压缩的 PNG（约 `w*h*4` 字节）：大到要走 BIG-REQUESTS / INCR。
fn big_png(w: u32, h: u32) -> Vec<u8> {
    let mut x = 0x9e37_79b9u32;
    let px = (0..w * h * 4)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect();
    encode_png(&Rgba { w, h, px }).unwrap()
}

fn expect_image(rx: &std::sync::mpsc::Receiver<Input>) -> Vec<u8> {
    match rx.recv_timeout(Duration::from_secs(5)).unwrap() {
        Input::ClipImageChanged { png } => png,
        other => panic!("意外输入 {other:?}"),
    }
}

/// 真实 X 服务器上的图片往返：开了图片同步的 B 读到 A 写入的 PNG（约 1 MB，整块应答）；
/// 图片同步关着时同一张报为不可发送；A 不报自己的写入。
#[test]
#[ignore]
fn x11_image_roundtrip_on_real_display() {
    let _g = REAL_DISPLAY.lock().unwrap_or_else(|e| e.into_inner());
    let (txa, rxa) = std::sync::mpsc::channel();
    let (txb, rxb) = std::sync::mpsc::channel();
    let mut a = X11Watcher::from_env();
    let mut b = X11Watcher::from_env();
    let b_images = flag(true);
    a.start(txa, flag(true)).unwrap();
    b.start(txb, b_images.clone()).unwrap();
    let img = big_png(512, 512);
    assert!(img.len() > 1_000_000);
    a.write_image(&img).unwrap();
    assert_eq!(expect_image(&rxb), img);
    b_images.store(false, Ordering::SeqCst);
    a.write_text("换一下").unwrap();
    let _ = rxb.recv_timeout(Duration::from_secs(3)).unwrap();
    a.write_image(&img).unwrap();
    match rxb.recv_timeout(Duration::from_secs(3)).unwrap() {
        Input::ClipChanged { text, excluded } => assert!(excluded && text.is_empty()),
        other => panic!("意外输入 {other:?}"),
    }
    assert!(rxa.recv_timeout(Duration::from_millis(300)).is_err());
    a.stop();
    b.stop();
}

/// 别的应用用 INCR 分段给图片：逐段收齐。
#[test]
#[ignore]
fn x11_image_via_incr_on_real_display() {
    use x11rb::protocol::xproto::{ChangeWindowAttributesAux, SELECTION_NOTIFY_EVENT};
    let _g = REAL_DISPLAY.lock().unwrap_or_else(|e| e.into_inner());
    let (tx, rx) = std::sync::mpsc::channel();
    let mut w = X11Watcher::from_env();
    w.start(tx, flag(true)).unwrap();
    let img = big_png(300, 200);
    let (conn, screen) = x11rb::connect(None).unwrap();
    let atom = |n: &str| {
        conn.intern_atom(false, n.as_bytes())
            .unwrap()
            .reply()
            .unwrap()
            .atom
    };
    let (clipboard, targets, png, incr) = (
        atom("CLIPBOARD"),
        atom("TARGETS"),
        atom("image/png"),
        atom("INCR"),
    );
    let root = conn.setup().roots[screen].root;
    let win = conn.generate_id().unwrap();
    conn.create_window(
        COPY_DEPTH_FROM_PARENT,
        win,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        0,
        &CreateWindowAux::new(),
    )
    .unwrap();
    conn.set_selection_owner(win, clipboard, CURRENT_TIME)
        .unwrap();
    conn.flush().unwrap();
    let data = img.clone();
    let owner = std::thread::spawn(move || {
        // (请求方, 属性, 已发字节数)
        let mut sending: Option<(Window, Atom, usize)> = None;
        let end = Instant::now() + Duration::from_secs(8);
        while Instant::now() < end {
            let Some(ev) = conn.poll_for_event().unwrap() else {
                std::thread::sleep(Duration::from_millis(2));
                continue;
            };
            match ev {
                Event::SelectionRequest(r) => {
                    if r.target == targets {
                        conn.change_property32(
                            PropMode::REPLACE,
                            r.requestor,
                            r.property,
                            AtomEnum::ATOM,
                            &[targets, png],
                        )
                        .unwrap();
                    } else {
                        conn.change_window_attributes(
                            r.requestor,
                            &ChangeWindowAttributesAux::new()
                                .event_mask(EventMask::PROPERTY_CHANGE),
                        )
                        .unwrap();
                        conn.change_property32(
                            PropMode::REPLACE,
                            r.requestor,
                            r.property,
                            incr,
                            &[data.len() as u32],
                        )
                        .unwrap();
                        sending = Some((r.requestor, r.property, 0));
                    }
                    let ev = SelectionNotifyEvent {
                        response_type: SELECTION_NOTIFY_EVENT,
                        sequence: 0,
                        time: r.time,
                        requestor: r.requestor,
                        selection: r.selection,
                        target: r.target,
                        property: r.property,
                    };
                    conn.send_event(false, r.requestor, EventMask::NO_EVENT, ev)
                        .unwrap();
                    conn.flush().unwrap();
                }
                Event::PropertyNotify(p) if p.state == Property::DELETE => {
                    let Some((req, prop, sent)) = sending else {
                        continue;
                    };
                    if p.window != req || p.atom != prop {
                        continue;
                    }
                    let n = (data.len() - sent).min(64 * 1024);
                    conn.change_property8(PropMode::REPLACE, req, prop, png, &data[sent..sent + n])
                        .unwrap();
                    conn.flush().unwrap();
                    if n == 0 {
                        // 立刻断开连接时，Xvfb 上这条零长写入偶尔不产生通知；真实应用不会写完就退出
                        std::thread::sleep(Duration::from_millis(500));
                        return;
                    }
                    sending = Some((req, prop, sent + n));
                }
                _ => {}
            }
        }
        panic!("INCR 传输没有完成");
    });
    assert_eq!(expect_image(&rx), img);
    owner.join().unwrap();
    w.stop();
}

/// 写图片前按服务器的最大请求长度判断：放不进一个请求的大图直接报错，不假装写进去。
#[test]
fn x11_write_fits_single_request() {
    let max = 16 * 1024 * 1024;
    assert!(x11_fits(15 * 1024 * 1024, max));
    assert!(!x11_fits(max, max));
    assert!(!x11_fits(usize::MAX, max));
}
