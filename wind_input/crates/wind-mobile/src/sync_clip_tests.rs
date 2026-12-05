//! 局域网剪贴板在输入法进程内的接入：键盘显示期间才监听、收件交给核心与宿主、自动写入防回弹。

use super::*;
use std::net::TcpStream;
use wind_lan::{BrowseFilter, ClipItem, Discovery, FakeNet, Msg, PeerEvent, SecureChannel};
use wind_sync::Dek;
use wind_sync_host::clip::{ClipEngine, CopyFlags, LanEnv};
use wind_sync_ipc::ClipSettings;

/// 收到的图片预告：(id, 来源, 大小, 缩略图长度, 是否提示)。
type ImageGot = (String, String, u32, usize, bool);
/// 互传收妥：(id, 来源, 名字, 大小, 种类, 路径, 进剪贴板)。
type DoneGot = (String, String, String, u64, u8, String, bool);

/// 宿主侧记录：收到了什么、提示了几次、写过哪些系统剪贴板。
#[derive(Default)]
struct Sink {
    got: Mutex<Vec<(String, String, String, bool)>>,
    writes: Mutex<Vec<String>>,
    images: Mutex<Vec<ImageGot>>,
    image_writes: Mutex<Vec<Vec<u8>>>,
    notices: Mutex<Vec<String>>,
    dones: Mutex<Vec<DoneGot>>,
    fails: Mutex<Vec<(String, String)>>,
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
    fn received_image(&self, id: &str, from_name: &str, size: u32, thumb: &[u8], notify: bool) {
        lock(&self.images).push((id.into(), from_name.into(), size, thumb.len(), notify));
    }
    fn write_image(&self, png: &[u8]) -> Result<(), String> {
        lock(&self.image_writes).push(png.to_vec());
        // 模拟 Android：写剪贴板立刻触发本机复制监听
        if let Some(s) = lock(&self.echo_to).as_ref().and_then(|w| w.upgrade()) {
            s.on_local_image_copy(png.to_vec());
        }
        Ok(())
    }
    fn notice(&self, text: &str) {
        lock(&self.notices).push(text.into());
    }
    fn transfer_done(
        &self,
        id: &str,
        from_name: &str,
        name: &str,
        size: u64,
        kind: u8,
        path: &str,
        to_clipboard: bool,
    ) {
        lock(&self.dones).push((
            id.into(),
            from_name.into(),
            name.into(),
            size,
            kind,
            path.into(),
            to_clipboard,
        ));
    }
    fn transfer_failed(&self, from_name: &str, reason: &str) {
        lock(&self.fails).push((from_name.into(), reason.into()));
    }
}

/// 对端（桌面）引擎收到的正文；图片预告记为 `[图片 id]`。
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
        match msg {
            FromSync::ClipReceived { text, .. } => lock(&self.0).push(text),
            FromSync::ClipImageOffer { id, .. } => lock(&self.0).push(format!("[图片 {id}]")),
            FromSync::TransferDone {
                to_clipboard: true, ..
            } => lock(&self.0).push("[互传入剪贴板]".into()),
            _ => {}
        }
    }
}

/// 桌面写系统剪贴板也记进来（互传的短文本写剪贴板）。
impl wind_sync_host::clip::ClipWriter for PeerLink {
    fn write_text(&self, text: &str) -> Result<(), String> {
        lock(&self.0).push(text.into());
        Ok(())
    }
}

struct Phone {
    sync: Arc<MobileSync>,
    core: Arc<MobileCore>,
    sink: Arc<Sink>,
    dev: String,
    dek: Dek,
    user: PathBuf,
    /// 宿主给的互传接收目录。
    recv: PathBuf,
    state: PathBuf,
}

/// 无存储、只开剪贴板的手机，接在假网络上。
fn phone(tag: &str, net: &FakeNet, auto_write: bool) -> Phone {
    let (core, user) = core(tag);
    let state = local_dir(&user);
    let _ = std::fs::remove_dir_all(&state);
    let recv = state.join("transfer");
    let sync = MobileSync::with_parts(
        &user,
        &state,
        core.clone(),
        DeviceHint::default(),
        Box::new(MemFactory(MemBackend::new())),
        Some(LanEnv::fake(net.clone())),
        Some(recv.to_string_lossy().into_owned()),
        Some(
            state
                .join("sync")
                .join(wind_sync_host::transfer::record::LOG_FILE)
                .to_string_lossy()
                .into_owned(),
        ),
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
        recv,
        state,
    }
}

fn desktop(net: &FakeNet, dek: &Dek) -> (ClipEngine, Arc<PeerLink>) {
    let link = Arc::new(PeerLink::default());
    let e = ClipEngine::with_writer(
        "desk".into(),
        dek,
        ClipSettings {
            enabled: true,
            ..ClipSettings::default()
        },
        Box::new(net.node()),
        link.clone(),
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

    // 再弹出：恢复；收起期间电脑上复制的「二」随即补到，顺序不乱
    p.sync.clip_start();
    until("再次发现手机", || desk.peers().contains(&p.dev));
    desk.on_local_copy("三", CopyFlags::default());
    until("恢复接收", || p.sink.texts() == ["一", "二", "三"]);
    drop(p.sync);
    cleanup(&p.user);
}

/// 键盘收起时在别的应用里复制：排队，键盘弹出、发现到电脑后发出；密码管理器标记的不发。
#[test]
fn copy_while_keyboard_hidden_is_sent_after_clip_start() {
    let net = FakeNet::new();
    let p = phone("clip_hidden_copy", &net, false);
    let (_desk, link) = desktop(&net, &p.dek);
    p.sync.on_local_copy("密码", true);
    p.sync.on_local_copy("收起时复制的", false);
    never("键盘收起时发出", || !lock(&link.0).is_empty());
    p.sync.clip_start();
    until("电脑收到", || link.has("收起时复制的"));
    never("密码不发", || link.has("密码"));
    drop(p.sync);
    cleanup(&p.user);
}

/// 接收提示设为关闭：内容照样进核心与宿主，只是不提示。
#[test]
fn notify_off_delivers_without_prompt() {
    let net = FakeNet::new();
    let p = phone("clip_notify_off", &net, false);
    p.sync
        .set_settings(&json!({ "clip": { "enabled": true, "notify": "off" } }).to_string())
        .unwrap();
    p.sync.clip_start();
    let (mut desk, _) = desktop(&net, &p.dek);
    until("桌面发现手机", || desk.peers().contains(&p.dev));
    desk.on_local_copy("静默", CopyFlags::default());
    until("手机收到", || p.sink.texts() == ["静默"]);
    assert!(!lock(&p.sink.got)[0].3, "关掉提示后不提示");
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
                    image: None,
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
        image: None,
    };
    assert!(p.core.coord.push_received_clip(entry()));
    p.sync
        .set_settings(&json!({ "clip": { "enabled": false } }).to_string())
        .unwrap();
    assert!(p.core.coord.push_received_clip(entry()), "关掉后历史已清空");
    drop(p.sync);
    cleanup(&p.user);
}

fn test_png(seed: u8) -> Vec<u8> {
    use wind_sync_host::clip::image::{Rgba, encode_png};
    let px = (0..8 * 8 * 4)
        .map(|i: u32| (i as u8).wrapping_mul(seed))
        .collect();
    encode_png(&Rgba { w: 8, h: 8, px }).unwrap()
}

/// 桌面复制图片 → 手机面板收到缩略图预告（核心历史里也有一条图片）、不自动取；点选后取回原图交给宿主，
/// 宿主写剪贴板引起的本机「复制」不回弹；手机复制的图片桌面收到预告。
#[test]
fn image_offer_reaches_sink_and_fetch_writes_image() {
    let net = FakeNet::new();
    let p = phone("clip_image", &net, false);
    p.sync
        .set_settings(&json!({ "clip": { "enabled": true, "images": true } }).to_string())
        .unwrap();
    *lock(&p.sink.echo_to) = Some(Arc::downgrade(&p.sync));
    let (mut desk, desk_got) = desktop(&net, &p.dek);
    desk.set_settings(ClipSettings {
        enabled: true,
        images: true,
        ..ClipSettings::default()
    });
    let cache_dir = p.user.with_extension("deskcache");
    desk.set_image_share(wind_sync_host::clip::image_share::ImageShare::new(Some(
        wind_sync_host::clip::image_cache::ImageCache::new(
            cache_dir.clone(),
            1 << 30,
            Duration::from_secs(3600),
        ),
    )));
    p.sync.clip_start();
    until("桌面发现手机", || desk.peers().contains(&p.dev));
    until("手机发现桌面", || {
        p.sync.on_local_copy("探路", false);
        desk_got.has("探路")
    });
    let img = test_png(3);
    desk.on_local_image(&img, CopyFlags::default());
    until("手机收到预告", || !lock(&p.sink.images).is_empty());
    let (id, from, size, thumb_len, notify) = lock(&p.sink.images)[0].clone();
    assert_eq!((from.as_str(), size as usize), ("desk", img.len()));
    assert!(thumb_len > 0 && notify);
    never("自动取图", || !lock(&p.sink.image_writes).is_empty());
    // 键盘收起又弹出（引擎停掉再建）：先前收到的预告仍取得到
    p.sync.clip_stop();
    p.sync.clip_start();
    until("重建后取图", || p.sync.fetch_image(&id).is_ok());
    assert_eq!(*lock(&p.sink.image_writes), std::slice::from_ref(&img));
    never("取回的图回弹给桌面", || {
        lock(&desk_got.0).iter().any(|t| t.starts_with("[图片"))
    });
    p.sync.on_local_image_copy(test_png(5));
    until("桌面收到手机的图", || {
        lock(&desk_got.0).iter().any(|t| t.starts_with("[图片"))
    });
    assert!(p.sync.fetch_image("nope").is_err());
    drop(p.sync);
    cleanup(&p.user);
    let _ = std::fs::remove_dir_all(cache_dir);
}

/// 取图等回执长于引擎取图的总时限上限；其余命令仍按原超时。
#[test]
fn fetch_image_waits_longer_than_inner_deadline() {
    assert!(command_timeout(Op::ClipFetchImage) > wind_sync_ipc::CLIP_FETCH_MAX);
    assert_eq!(command_timeout(Op::ClipPeers), COMMAND_TIMEOUT);
}

/// 手机上单张图片上限封顶 50 MB（整张要在 Java 堆里过好几份）。
#[test]
fn mobile_lan_env_caps_image_size() {
    assert_eq!(
        mobile_lan_env().image_cap_mb,
        Some(wind_sync_ipc::CLIP_IMAGE_MOBILE_MAX_MB)
    );
    assert_eq!(wind_sync_ipc::CLIP_IMAGE_MOBILE_MAX_MB, 50);
}

/// 分享会话不依赖键盘：键盘收起时也能把引擎拉起来，会话结束就停。
#[test]
fn share_session_runs_engine_without_keyboard() {
    let net = FakeNet::new();
    let p = phone("share_no_kbd", &net, false);
    let (desk, _) = desktop(&net, &p.dek);
    never("没有会话时被发现", || desk.peers().contains(&p.dev));

    p.sync.clip_share_session_start();
    until("分享会话期间被发现", || {
        desk.peers().contains(&p.dev)
    });
    p.sync.clip_share_session_end();
    until("会话结束后下线", || !desk.peers().contains(&p.dev));
    drop(p.sync);
    cleanup(&p.user);
}

/// 引用计数式：wanted = 键盘 || 分享。会话结束不能误停键盘还在用的引擎，反过来也一样。
#[test]
fn share_session_end_stops_engine_unless_keyboard_wants_it() {
    let net = FakeNet::new();
    let p = phone("share_refcount", &net, false);
    let (desk, _) = desktop(&net, &p.dek);

    p.sync.clip_start();
    until("键盘显示时被发现", || desk.peers().contains(&p.dev));
    p.sync.clip_share_session_start();
    p.sync.clip_share_session_end();
    never("键盘仍显示，会话结束不该停", || {
        !desk.peers().contains(&p.dev)
    });

    // 键盘先收起：会话还在，引擎保持
    p.sync.clip_share_session_start();
    p.sync.clip_stop();
    never("会话还在，键盘收起不该停", || {
        !desk.peers().contains(&p.dev)
    });
    p.sync.clip_share_session_end();
    until("都不要了才停", || !desk.peers().contains(&p.dev));

    // 两个会话叠加：先结束一个不停；多调一次 end 不会把计数减成负数
    p.sync.clip_share_session_start();
    p.sync.clip_share_session_start();
    until("再次被发现", || desk.peers().contains(&p.dev));
    p.sync.clip_share_session_end();
    never("还剩一个会话", || !desk.peers().contains(&p.dev));
    p.sync.clip_share_session_end();
    p.sync.clip_share_session_end();
    until("全部结束后下线", || !desk.peers().contains(&p.dev));
    p.sync.clip_share_session_start();
    until("多余的 end 不影响下一次会话", || {
        desk.peers().contains(&p.dev)
    });
    drop(p.sync);
    cleanup(&p.user);
}

/// 发送：文字到达目标；引擎侧的各种失败映射成 ShareResult。
#[test]
fn clip_send_to_maps_errors() {
    let net = FakeNet::new();
    let p = phone("share_send", &net, false);
    let (desk, link) = desktop(&net, &p.dek);
    let text = |s: &str| ShareWhat::Text(s.into());

    // 没有会话、键盘也没显示：引擎没跑
    assert_eq!(
        p.sync.clip_send_to("x", text("你好")),
        ShareResult::NotRunning
    );
    assert!(p.sync.clip_share_peers().is_empty());

    p.sync.clip_share_session_start();
    // 没发现任何设备（桌面还没被手机浏览到之前的瞬间不稳，先看空白与超长这类不看设备的校验）
    assert_eq!(p.sync.clip_send_to("x", text("  ")), ShareResult::Empty);
    assert_eq!(
        p.sync.clip_send_to("x", text(&"字".repeat(20_000))),
        ShareResult::TooLong { max_kb: 16 }
    );
    assert_eq!(
        p.sync.clip_send_to("x", ShareWhat::Image(vec![1, 2, 3])),
        ShareResult::Failed
    );

    until("发现桌面", || !p.sync.clip_share_peers().is_empty());
    let peers = p.sync.clip_share_peers();
    assert_eq!(peers.len(), 1);
    assert_eq!(peers[0].name, "desk");
    assert!(peers[0].online);
    assert_eq!(
        p.sync.clip_send_to("不存在的实例", text("你好")),
        ShareResult::Offline
    );
    // 短文本经 FileOffer 发出，桌面取回后写进剪贴板
    assert_eq!(
        p.sync.clip_send_to(&peers[0].key, text("你好")),
        ShareResult::Ok
    );
    until("桌面收到", || link.has("[互传入剪贴板]"));
    assert!(link.has("你好"));

    // 关掉同步剪贴板：Disabled
    p.sync
        .set_settings(&json!({ "clip": { "enabled": false } }).to_string())
        .unwrap();
    until("引擎停掉", || !desk.peers().contains(&p.dev));
    assert_eq!(
        p.sync.clip_send_to(&peers[0].key, text("你好")),
        ShareResult::Disabled
    );
    p.sync.clip_share_session_end();
    drop(p.sync);
    cleanup(&p.user);
}

#[test]
fn share_result_covers_every_send_error() {
    use wind_sync_host::clip::SendError as E;
    let cases = [
        (Ok(()), ShareResult::Ok),
        (Err(E::NoPeer), ShareResult::NoPeer),
        (Err(E::Offline), ShareResult::Offline),
        (
            Err(E::TooLarge { max_mb: 7 }),
            ShareResult::TooLarge { max_mb: 7 },
        ),
        (
            Err(E::TooLong { max_kb: 16 }),
            ShareResult::TooLong { max_kb: 16 },
        ),
        (Err(E::Disabled), ShareResult::Disabled),
        (Err(E::NotRunning), ShareResult::NotRunning),
        (Err(E::Empty), ShareResult::Empty),
        (Err(E::Failed), ShareResult::Failed),
    ];
    for (r, want) in cases {
        assert_eq!(ShareResult::from(r), want);
    }
}

/// 桌面「发送到」手机：图片落在宿主给的接收目录并交给宿主转存；设置里的 `recv_dir` 在手机上不认；
/// 短文本写剪贴板后告知宿主，不提示时不告知。
#[test]
fn transfer_lands_in_host_receive_dir() {
    let net = FakeNet::new();
    let p = phone("transfer_recv", &net, false);
    let elsewhere = p.user.with_extension("elsewhere");
    let _ = std::fs::remove_dir_all(&elsewhere);
    p.sync
        .set_settings(
            &json!({ "clip": { "enabled": true, "recv_dir": elsewhere.to_string_lossy() } })
                .to_string(),
        )
        .unwrap();
    let got: Value = serde_json::from_str(&p.sync.get_settings()).unwrap();
    assert!(got["settings"]["clip"].get("recv_dir").is_none());
    let (mut desk, _) = desktop(&net, &p.dek);
    let cache_dir = p.user.with_extension("deskcache");
    desk.set_image_share(wind_sync_host::clip::image_share::ImageShare::new(Some(
        wind_sync_host::clip::image_cache::ImageCache::new(
            cache_dir.clone(),
            1 << 30,
            Duration::from_secs(3600),
        ),
    )));
    p.sync.clip_start();
    until("桌面发现手机", || !desk.peer_list().is_empty());
    let key = desk.peer_list()[0].key.clone();

    let img = test_png(7);
    assert_eq!(desk.send_to(&key, SendWhat::Image(img.clone())), Ok(()));
    until("手机收妥", || !lock(&p.sink.dones).is_empty());
    let (_, from, name, size, kind, path, to_clip) = lock(&p.sink.dones)[0].clone();
    assert_eq!(
        (from.as_str(), size, kind, to_clip),
        ("desk", img.len() as u64, TRANSFER_KIND_IMAGE, false)
    );
    assert!(name.ends_with(".png"), "{name}");
    let path = PathBuf::from(path);
    assert_eq!(path.parent(), Some(p.recv.as_path()));
    assert_eq!(std::fs::read(&path).unwrap(), img);
    assert!(!elsewhere.exists(), "设置里的接收目录不该被用");
    assert!(
        p.state
            .join("sync")
            .join(wind_sync_host::transfer::record::LOG_FILE)
            .is_file()
    );

    // 短文本：写剪贴板，再告知宿主（path 为空）
    assert_eq!(desk.send_to(&key, SendWhat::Text("一句话".into())), Ok(()));
    until("写进剪贴板", || {
        lock(&p.sink.writes).iter().any(|t| t == "一句话")
    });
    until("告知宿主", || lock(&p.sink.dones).len() == 2);
    let d = lock(&p.sink.dones)[1].clone();
    assert_eq!((d.4, d.5.as_str(), d.6), (TRANSFER_KIND_TEXT, "", true));

    // 不提示：照写剪贴板，不再告知
    p.sync
        .set_settings(&json!({ "clip": { "enabled": true, "notify": "off" } }).to_string())
        .unwrap();
    until("新设置生效后再发", || {
        desk.send_to(&key, SendWhat::Text("第二句".into())).is_ok()
    });
    until("写进剪贴板", || {
        lock(&p.sink.writes).iter().any(|t| t == "第二句")
    });
    never("不提示时仍告知宿主", || {
        lock(&p.sink.dones).len() > 2
    });
    drop(p.sync);
    cleanup(&p.user);
    let _ = std::fs::remove_dir_all(cache_dir);
}

/// 只公告不浏览的发现：对端收得到预告、回执，但找不到发送方、取不了正文。
struct Deaf {
    inner: Box<dyn Discovery + Send>,
    _keep: Option<std::sync::mpsc::Sender<PeerEvent>>,
}

impl Discovery for Deaf {
    fn announce(&mut self, a: &wind_lan::Announce) -> Result<(), wind_lan::LanError> {
        self.inner.announce(a)
    }
    fn browse(
        &mut self,
        _: BrowseFilter,
    ) -> Result<std::sync::mpsc::Receiver<PeerEvent>, wind_lan::LanError> {
        let (tx, rx) = std::sync::mpsc::channel();
        self._keep = Some(tx);
        Ok(rx)
    }
    fn stop(&mut self) {
        self.inner.stop();
    }
}

/// 在途份数：没有引擎为 0；对方取完归零；对方回执了却一直不取时保持，会话结束（引擎停）归零。
#[test]
fn share_pending_counts_until_fetched() {
    let net = FakeNet::new();
    let p = phone("share_pending", &net, false);
    assert_eq!(p.sync.clip_share_pending(), Some(0));
    let (desk, link) = desktop(&net, &p.dek);
    p.sync.clip_share_session_start();
    until("发现桌面", || !p.sync.clip_share_peers().is_empty());
    let key = p.sync.clip_share_peers()[0].key.clone();
    assert_eq!(
        p.sync.clip_send_to(&key, ShareWhat::Text("取得到".into())),
        ShareResult::Ok
    );
    until("桌面收到", || link.has("取得到"));
    until("取完归零", || p.sync.clip_share_pending() == Some(0));
    drop(desk);

    // 换一台取不了正文的桌面
    let deaf = ClipEngine::with_writer(
        "deaf".into(),
        &p.dek,
        ClipSettings {
            enabled: true,
            ..ClipSettings::default()
        },
        Box::new(Deaf {
            inner: Box::new(net.node()),
            _keep: None,
        }),
        link.clone(),
        link.clone(),
    );
    until("发现另一台", || {
        p.sync.clip_share_peers().iter().any(|x| x.name == "deaf")
    });
    let key = p
        .sync
        .clip_share_peers()
        .into_iter()
        .find(|x| x.name == "deaf")
        .unwrap()
        .key;
    assert_eq!(
        p.sync.clip_send_to(&key, ShareWhat::Text("取不到".into())),
        ShareResult::Ok
    );
    assert_eq!(p.sync.clip_share_pending(), Some(1));
    never("没取就归零", || p.sync.clip_share_pending() == Some(0));
    p.sync.clip_share_session_end();
    until("引擎停后归零", || {
        p.sync.clip_share_pending() == Some(0)
    });
    drop(deaf);
    drop(p.sync);
    cleanup(&p.user);
}
