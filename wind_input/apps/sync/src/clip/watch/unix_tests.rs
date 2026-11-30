use super::*;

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
    assert!(matches!(w.start(tx), Err(WatchError::Unsupported(_))));
    assert!(w.write_text("x").is_err());
    w.stop();
}

/// 没有图形会话（服务器上跑）：同上。
#[test]
fn no_session_is_unsupported() {
    let mut w = X11Watcher::with_display(None, None);
    let (tx, _rx) = std::sync::mpsc::channel();
    assert!(matches!(w.start(tx), Err(WatchError::Unsupported(_))));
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
    a.start(txa).unwrap();
    b.start(txb).unwrap();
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
    w.start(tx).unwrap();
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
