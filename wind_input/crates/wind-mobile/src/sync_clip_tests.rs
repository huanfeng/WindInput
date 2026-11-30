//! 局域网剪贴板在输入法进程内的接入：键盘显示期间才监听、收件交给核心与宿主、自动写入防回弹。

use super::*;
use std::net::TcpStream;
use wind_lan::{BrowseFilter, ClipItem, Discovery, FakeNet, Msg, PeerEvent, SecureChannel};
use wind_sync::Dek;
use wind_sync_host::clip::{ClipEngine, CopyFlags, LanEnv};
use wind_sync_ipc::ClipSettings;

/// 宿主侧记录：收到了什么、提示了几次、写过哪些系统剪贴板。
#[derive(Default)]
struct Sink {
    got: Mutex<Vec<(String, String, String, bool)>>,
    writes: Mutex<Vec<String>>,
    /// 模拟 Android：写入系统剪贴板会立刻触发本机的复制监听。
    echo_to: Mutex<Option<std::sync::Weak<MobileSync>>>,
}

impl Sink {
    fn texts(&self) -> Vec<String> {
        lock(&self.got).iter().map(|g| g.2.clone()).collect()
    }
}

impl ClipSink for Sink {
    fn received(&self, id: &str, from_name: &str, text: &str, notify: bool) {
        lock(&self.got).push((id.into(), from_name.into(), text.into(), notify));
    }
    fn write_clipboard(&self, text: &str) -> Result<(), String> {
        lock(&self.writes).push(text.into());
        if let Some(s) = lock(&self.echo_to).as_ref().and_then(|w| w.upgrade()) {
            s.on_local_copy(text, false);
        }
        Ok(())
    }
}

/// 对端（桌面）引擎收到的正文。
#[derive(Default)]
struct PeerLink(Mutex<Vec<String>>);

impl PeerLink {
    fn has(&self, text: &str) -> bool {
        lock(&self.0).iter().any(|t| t == text)
    }
}

impl CoreLink for PeerLink {
    fn request(&self, _: &str, _: Value) -> Result<Value, String> {
        Err("不支持".into())
    }
    fn send(&self, msg: FromSync) {
        if let FromSync::ClipReceived { text, .. } = msg {
            lock(&self.0).push(text);
        }
    }
}

struct Phone {
    sync: Arc<MobileSync>,
    core: Arc<MobileCore>,
    sink: Arc<Sink>,
    dev: String,
    dek: Dek,
    user: PathBuf,
}

/// 无存储、只开剪贴板的手机，接在假网络上。
fn phone(tag: &str, net: &FakeNet, auto_write: bool) -> Phone {
    let (core, user) = core(tag);
    let state = local_dir(&user);
    let _ = std::fs::remove_dir_all(&state);
    let sync = MobileSync::with_parts(
        &user,
        &state,
        core.clone(),
        DeviceHint::default(),
        Box::new(MemFactory(MemBackend::new())),
        Some(LanEnv::fake(net.clone())),
    );
    let sink = Arc::new(Sink::default());
    sync.set_clip_sink(sink.clone());
    sync.set_settings(
        &json!({ "clip": { "enabled": true, "auto_write": auto_write } }).to_string(),
    )
    .unwrap();
    let r: Value = serde_json::from_str(&sync.command("create_key_local", "").unwrap()).unwrap();
    let dev = r["device"].as_str().unwrap().to_string();
    let key: Value = serde_json::from_str(&sync.command("export_key", "").unwrap()).unwrap();
    let dek = Dek::from_key_string(key["key"].as_str().unwrap()).unwrap();
    Phone {
        sync,
        core,
        sink,
        dev,
        dek,
        user,
    }
}

fn desktop(net: &FakeNet, dek: &Dek) -> (ClipEngine, Arc<PeerLink>) {
    let link = Arc::new(PeerLink::default());
    let e = ClipEngine::new(
        "desk".into(),
        dek,
        ClipSettings {
            enabled: true,
            ..ClipSettings::default()
        },
        Box::new(net.node()),
        link.clone(),
    );
    (e, link)
}

fn until(what: &str, f: impl Fn() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < WAIT, "等待「{what}」超时");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// 一段时间内始终不成立。
fn never(what: &str, f: impl Fn() -> bool) {
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(400) {
        assert!(!f(), "不该发生：{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// 手机剪贴板服务的地址（经假网络浏览得到）。
fn phone_addr(net: &FakeNet, p: &Phone) -> std::net::SocketAddr {
    let mut node = net.node();
    let rx = node
        .browse(BrowseFilter {
            own_dev: "probe".into(),
            own_tag: Some(wind_lan::group_tag(&p.dek.lan_psk())),
        })
        .unwrap();
    loop {
        match rx.recv_timeout(WAIT).expect("没发现手机") {
            PeerEvent::Up(peer) if peer.dev == p.dev => return peer.addr,
            _ => {}
        }
    }
}

#[test]
fn clip_start_stop_gates_listener() {
    let net = FakeNet::new();
    let p = phone("clip_gate", &net, false);
    let (mut desk, _) = desktop(&net, &p.dek);

    // 键盘没弹出：不公告、不监听
    never("键盘收起时被发现", || desk.peers().contains(&p.dev));

    p.sync.clip_start();
    until("桌面发现手机", || desk.peers().contains(&p.dev));
    let addr = phone_addr(&net, &p);
    desk.on_local_copy("一", CopyFlags::default());
    until("手机收到", || p.sink.texts() == ["一"]);

    p.sync.clip_stop();
    until("手机下线", || !desk.peers().contains(&p.dev));
    until("监听端口关闭", || TcpStream::connect(addr).is_err());
    desk.on_local_copy("二", CopyFlags::default());
    never("键盘收起后还收到", || p.sink.texts().len() > 1);

    // 再弹出：恢复
    p.sync.clip_start();
    until("再次发现手机", || desk.peers().contains(&p.dev));
    desk.on_local_copy("三", CopyFlags::default());
    until("恢复接收", || p.sink.texts() == ["一", "三"]);
    drop(p.sync);
    cleanup(&p.user);
}

#[test]
fn received_item_reaches_store_once() {
    let net = FakeNet::new();
    let p = phone("clip_once", &net, false);
    p.sync.clip_start();
    let addr = phone_addr(&net, &p);

    let mut ch =
        SecureChannel::connect(TcpStream::connect(addr).unwrap(), &p.dek.lan_psk(), "desk")
            .unwrap();
    let item = |id: &str, text: &str| {
        Msg::Clip(ClipItem {
            id: id.into(),
            from: "desk".into(),
            ts: 1,
            text: text.into(),
        })
    };
    // 账号、密码连发，账号又被重发一次
    for (id, text) in [
        ("desk-1-0001", "账号"),
        ("desk-2-0002", "密码"),
        ("desk-1-0001", "账号"),
    ] {
        ch.send(&item(id, text)).unwrap();
        assert!(matches!(ch.recv().unwrap(), Msg::Ack { .. }));
    }
    until("两条都到", || p.sink.texts().len() >= 2);
    never("重复 id 再次回调", || p.sink.texts().len() > 2);
    let got = lock(&p.sink.got).clone();
    assert_eq!(p.sink.texts(), ["账号", "密码"]);
    assert_eq!(got[0].0, "desk-1-0001");
    assert_eq!(got[0].1, "desk", "来源设备名");
    // 3 秒内连到的只提示第一条
    assert_eq!(got.iter().map(|g| g.3).collect::<Vec<_>>(), [true, false]);
    // 核心的历史里已有这两条（同 id 再推返回 false）
    for (id, text) in [("desk-1-0001", "账号"), ("desk-2-0002", "密码")] {
        assert!(
            !p.core
                .coord
                .push_received_clip(wind_coordinator::clip_history::ClipEntry {
                    id: id.into(),
                    text: text.into(),
                    from_name: None,
                    ts: 0,
                })
        );
    }
    drop(p.sync);
    cleanup(&p.user);
}

#[test]
fn auto_write_registers_hash_before_writing() {
    let net = FakeNet::new();
    let p = phone("clip_autowrite", &net, true);
    *lock(&p.sink.echo_to) = Some(Arc::downgrade(&p.sync));
    let (mut desk, desk_got) = desktop(&net, &p.dek);
    p.sync.clip_start();
    until("互相发现", || desk.peers().contains(&p.dev));
    until("手机发现桌面", || {
        p.sync.on_local_copy("探路", false);
        desk_got.has("探路")
    });

    desk.on_local_copy("密码", CopyFlags::default());
    until("自动写入", || {
        lock(&p.sink.writes).as_slice() == ["密码"]
    });
    // 写入随即触发的本机复制不回弹
    never("回弹给桌面", || desk_got.has("密码"));

    // 宿主自己把同步来的内容写进剪贴板（如点选历史）：先登记，随后的复制不发
    p.sync.written_by_us("面板里点的");
    p.sync.on_local_copy("面板里点的", false);
    never("宿主写入后回弹", || desk_got.has("面板里点的"));

    // 正常复制照发；密码管理器标记的不发
    p.sync.on_local_copy("普通", false);
    p.sync.on_local_copy("机密", true);
    until("普通复制送达", || desk_got.has("普通"));
    never("标记内容被发出", || desk_got.has("机密"));
    drop(p.sync);
    cleanup(&p.user);
}

#[test]
fn turning_clip_off_clears_core_history() {
    let net = FakeNet::new();
    let p = phone("clip_off", &net, false);
    let entry = || wind_coordinator::clip_history::ClipEntry {
        id: "x-1-0001".into(),
        text: "t".into(),
        from_name: None,
        ts: 0,
    };
    assert!(p.core.coord.push_received_clip(entry()));
    p.sync
        .set_settings(&json!({ "clip": { "enabled": false } }).to_string())
        .unwrap();
    assert!(p.core.coord.push_received_clip(entry()), "关掉后历史已清空");
    drop(p.sync);
    cleanup(&p.user);
}
