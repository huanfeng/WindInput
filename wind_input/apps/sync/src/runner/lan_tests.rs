//! 局域网剪贴板与配对的 Runner 级用例：经假网络 + 本机回环，两台「设备」各一个 Runner。

use super::lan::{CLIP_IMAGE_DIR, capped_clip};
use super::*;
use crate::clip::watch::{ClipWatcher, WatchError};
use crate::secrets::FileSecretStore;
use crate::testing::FakeCore;
use std::sync::atomic::AtomicUsize;
use wind_lan::FakeNet;

/// 一台设备：`dek` 为 None 即新设备；`files` 为是否配了存储并开文件同步。
fn device(
    dir: &Path,
    dek: Option<&Dek>,
    files: bool,
    clip: bool,
) -> (Runner, Arc<FakeCore>, Receiver<Input>) {
    std::fs::create_dir_all(dir.join("user")).unwrap();
    let state_dir = dir.join("state");
    let store = FileSecretStore::new(state_dir.join(crate::secrets::FILE_NAME));
    Secrets {
        dek: dek.map(Dek::to_base64),
        ..Default::default()
    }
    .save(&store)
    .unwrap();
    let core = Arc::new(FakeCore::default());
    let (tx, rx) = std::sync::mpsc::channel();
    let mut settings = SyncSettings {
        enabled: files,
        ..Default::default()
    };
    if files {
        settings.backend = Some(Target::Webdav {
            url: "http://127.0.0.1/x".into(),
            user: "u".into(),
        });
    }
    settings.clip.enabled = clip;
    let cfg = Config {
        userdata_dir: dir.join("user"),
        secrets: Box::new(store),
        settings_file: state_dir.join(wind_sync_ipc::SETTINGS_FILE),
        state_dir,
        settings,
        link: core.clone(),
        factory: Box::new(crate::backends::NoFactory),
        timing: Timing::default(),
        watch: false,
        class: DeviceClass::Desktop,
        portable: false,
        device_hint: DeviceHint::default(),
        on_demand: false,
        api_base: String::new(),
    };
    (Runner::new(cfg, tx), core, rx)
}

fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < end, "等待超时: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn devs(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|p| p["dev"].as_str().unwrap().to_string())
        .collect()
}

fn persisted_device(dir: &Path) -> Option<String> {
    let b = std::fs::read(dir.join("state").join(statefile::FILE_NAME)).ok()?;
    let s: SyncState = serde_json::from_slice(&b).unwrap();
    Some(s.device)
}

fn clip_texts(core: &FakeCore) -> Vec<String> {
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

fn command(r: &mut Runner, op: Op, args: Value) -> Result<Value, String> {
    r.command(op, &args)
}

fn reply_of(core: &FakeCore, cmd: u64) -> Option<Result<Value, String>> {
    core.sent.lock().unwrap().iter().find_map(|m| match m {
        FromSync::CommandReply { id, result, error } if *id == cmd => Some(match error {
            Some(e) => Err(e.clone()),
            None => Ok(result.clone().unwrap_or_default()),
        }),
        _ => None,
    })
}

/// 经主循环同一条路径发 `pair_join`（握手在工作线程），把工作线程送回的输入交回 Runner，等回执。
fn pair_join(
    r: &mut Runner,
    core: &FakeCore,
    rx: &Receiver<Input>,
    args: Value,
) -> Result<Value, String> {
    static NEXT: AtomicUsize = AtomicUsize::new(90_000);
    let cmd = NEXT.fetch_add(1, Ordering::SeqCst) as u64;
    r.handle(Input::Core(ToSync::Command {
        id: cmd,
        op: Op::PairJoin,
        args,
    }));
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(rep) = reply_of(core, cmd) {
            return rep;
        }
        assert!(Instant::now() < end, "等 pair_join 回执超时");
        if let Ok(i) = rx.recv_timeout(Duration::from_millis(20)) {
            r.handle(i);
        }
    }
}

/// 新设备（无存储、开了剪贴板）凭配对码加入：拿到同一把密钥、设备号落盘、剪贴板开关不变、
/// 引擎随即启动并能与发码端互通；发码端除窗口关闭外什么都不变。
#[test]
fn pair_join_adopts_key_persists_device_and_starts_engine() {
    let net = FakeNet::new();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let dek = Dek::generate();
    let (mut a, core_a, _rxa) = device(da.path(), Some(&dek), true, true);
    a.state.device = "pc-a".into();
    a.set_lan(LanEnv::fake(net.clone()));
    let a_secrets = (a.secrets.dek.clone(), a.secrets.dek_backend_id.clone());

    let (mut b, core_b, rxb) = device(db.path(), None, false, true);
    b.state.device = "pc-b".into();
    b.set_lan(LanEnv::fake(net.clone()));
    assert!(b.clip.is_none(), "没有密钥时不起引擎");
    assert_eq!(persisted_device(db.path()), None);

    let code = command(&mut a, Op::PairOpen, Value::Null).unwrap()["code"]
        .as_str()
        .unwrap()
        .to_string();
    wait_until("b 发现 a 的配对服务", || {
        devs(&command(&mut b, Op::ClipPeers, Value::Null).unwrap()["pairing"])
            .contains(&"pc-a".to_string())
    });
    let rep = pair_join(
        &mut b,
        &core_b,
        &rxb,
        json!({ "code": code, "peer": "pc-a" }),
    )
    .unwrap();
    assert_eq!(rep["host_device"], "pc-a");
    assert_eq!(rep["renamed"], false);
    assert_eq!(rep["key_check"], json!(Meta::new(&dek).check));

    assert_eq!(b.secrets.dek, Some(dek.to_base64()));
    assert_eq!(b.secrets.dek_backend_id, None);
    // 机密已落盘
    let store = FileSecretStore::new(db.path().join("state").join(crate::secrets::FILE_NAME));
    assert_eq!(
        Secrets::load(&store).unwrap().dek,
        Some(dek.to_base64()),
        "密钥写进了机密存储"
    );
    assert_eq!(persisted_device(db.path()).as_deref(), Some("pc-b"));
    assert!(b.settings.clip.enabled);
    assert!(!b.settings.enabled);
    assert!(b.clip.is_some(), "引擎按新密钥启动");

    // 发码端：窗口关闭（已用掉），其余不变
    wait_until("a 的窗口关闭", || {
        command(&mut a, Op::ClipPeers, Value::Null).unwrap()["window"]["state"] == "paired"
    });
    assert_eq!(
        (a.secrets.dek.clone(), a.secrets.dek_backend_id.clone()),
        a_secrets
    );
    // 同一个码不能再用
    assert!(
        command(
            &mut b,
            Op::PairJoin,
            json!({ "code": code, "peer": "pc-a" })
        )
        .is_err()
    );

    // 两边已在同一互通圈：B 的复制经 Runner 输入送达 A
    wait_until("b 发现同圈的 a", || {
        devs(&command(&mut b, Op::ClipPeers, Value::Null).unwrap()["peers"])
            .contains(&"pc-a".to_string())
    });
    b.handle(Input::ClipChanged {
        text: "从新设备复制".into(),
        excluded: false,
    });
    b.handle(Input::ClipChanged {
        text: "密码管理器的".into(),
        excluded: true,
    });
    wait_until("a 收到", || !clip_texts(&core_a).is_empty());
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(clip_texts(&core_a), ["从新设备复制"]);
}

/// 无存储、开了剪贴板：本机生成密钥后，经真实的启动 / 处理路径把设备号写进状态文件。
#[test]
fn clip_only_device_id_is_persisted_after_local_key() {
    let net = FakeNet::new();
    let d = tempfile::tempdir().unwrap();
    let (mut r, _core, _rx) = device(d.path(), None, false, true);
    r.set_lan(LanEnv::fake(net.clone()));
    assert_eq!(persisted_device(d.path()), None);
    r.handle(Input::Core(ToSync::Command {
        id: 1,
        op: Op::CreateKeyLocal,
        args: Value::Null,
    }));
    let dev = r.status().device;
    assert!(!dev.is_empty());
    assert_eq!(persisted_device(d.path()), Some(dev.clone()));
    assert!(r.clip.is_some());

    // 重启：已有密钥与剪贴板开关，启动即起引擎，设备号沿用
    let dek = Dek::from_base64(r.secrets.dek.as_deref().unwrap()).unwrap();
    drop(r);
    let (mut r, _core, _rx) = device(d.path(), Some(&dek), false, true);
    r.set_lan(LanEnv::fake(net));
    assert!(r.clip.is_some());
    assert_eq!(r.status().device, dev);
}

/// 关掉剪贴板开关即停引擎（撤销公告）；再打开重新起。
#[test]
fn engine_follows_clip_switch() {
    let net = FakeNet::new();
    let d = tempfile::tempdir().unwrap();
    let dek = Dek::generate();
    let (mut r, _core, _rx) = device(d.path(), Some(&dek), false, true);
    r.set_lan(LanEnv::fake(net.clone()));
    assert!(r.clip.is_some());
    let mut s = r.settings.clone();
    s.clip.enabled = false;
    r.handle(Input::Core(ToSync::Settings(s.clone())));
    assert!(r.clip.is_none());
    s.clip.enabled = true;
    r.handle(Input::Core(ToSync::Settings(s)));
    assert!(r.clip.is_some());
}

#[test]
fn pair_open_needs_a_key_and_close_cancels() {
    let net = FakeNet::new();
    let d = tempfile::tempdir().unwrap();
    let (mut r, _core, _rx) = device(d.path(), None, false, true);
    r.set_lan(LanEnv::fake(net.clone()));
    assert!(command(&mut r, Op::PairOpen, Value::Null).is_err());
    command(&mut r, Op::CreateKeyLocal, Value::Null).unwrap();
    let rep = command(&mut r, Op::PairOpen, Value::Null).unwrap();
    assert_eq!(rep["code"].as_str().unwrap().len(), 6);
    assert_eq!(rep["expires_in"], 300);
    let w = &command(&mut r, Op::ClipPeers, Value::Null).unwrap()["window"];
    assert_eq!(
        (w["state"].clone(), w["attempts_left"].clone()),
        (json!("open"), json!(3))
    );
    command(&mut r, Op::PairClose, Value::Null).unwrap();
    assert_eq!(
        command(&mut r, Op::ClipPeers, Value::Null).unwrap()["window"]["state"],
        "closed"
    );
}

/// 码格式不对、找不到设备都报错（找不到要先等浏览跑一会儿才判）。
#[test]
fn pair_join_rejections() {
    let net = FakeNet::new();
    let d2 = tempfile::tempdir().unwrap();
    let (mut r, core, rx) = device(d2.path(), None, false, true);
    r.set_lan(LanEnv::fake(net));
    let e = pair_join(&mut r, &core, &rx, json!({ "code": "12a456", "peer": "x" })).unwrap_err();
    assert!(e.contains("6 位"), "{e}");
    let e = pair_join(&mut r, &core, &rx, json!({ "code": "123456", "peer": "x" })).unwrap_err();
    assert!(e.contains("没找到"), "{e}");
    assert!(r.secrets.dek.is_none());
}

/// 移动端进程内运行（没有局域网能力）：不起引擎，配对命令报不支持。
#[test]
fn without_lan_nothing_starts() {
    let d = tempfile::tempdir().unwrap();
    let dek = Dek::generate();
    let (mut r, _core, _rx) = device(d.path(), Some(&dek), false, true);
    r.reconcile_clip();
    assert!(r.clip.is_none());
    assert!(command(&mut r, Op::PairOpen, Value::Null).is_err());
}

/// 再开配对窗口（换新码）后，加入方仍能看见发码端并凭新码加入：旧窗口的下线不得抹掉新公告。
#[test]
fn reopened_window_stays_visible_and_joinable() {
    let net = FakeNet::new();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let dek = Dek::generate();
    let (mut a, _core_a, _rxa) = device(da.path(), Some(&dek), false, true);
    a.state.device = "pc-a".into();
    a.set_lan(LanEnv::fake(net.clone()));
    let (mut b, core_b, rxb) = device(db.path(), None, false, true);
    b.state.device = "pc-b".into();
    b.set_lan(LanEnv::fake(net.clone()));

    let sees_a = |b: &mut Runner| {
        devs(&command(b, Op::ClipPeers, Value::Null).unwrap()["pairing"])
            .contains(&"pc-a".to_string())
    };
    command(&mut a, Op::PairOpen, Value::Null).unwrap();
    wait_until("b 发现 a", || sees_a(&mut b));
    let code = command(&mut a, Op::PairOpen, Value::Null).unwrap()["code"]
        .as_str()
        .unwrap()
        .to_string();
    // 旧窗口的收尾（若是异步的）会在这段时间里到达
    std::thread::sleep(Duration::from_millis(300));
    assert!(sees_a(&mut b), "重开后仍应看见发码端");
    pair_join(
        &mut b,
        &core_b,
        &rxb,
        json!({ "code": code, "peer": "pc-a" }),
    )
    .unwrap();
    assert_eq!(b.secrets.dek, Some(dek.to_base64()));
}

/// 假监听：记录启停与写入；`unsupported` 时 `start` 报不可用。启动时立刻报一次复制。
#[derive(Clone, Default)]
struct FakeWatch {
    unsupported: bool,
    started: Arc<AtomicUsize>,
    stopped: Arc<AtomicUsize>,
    written: Arc<Mutex<Vec<String>>>,
    written_images: Arc<Mutex<Vec<Vec<u8>>>>,
    announce: Option<String>,
    /// 最近一次 `start` 拿到的图片开关。
    images: Arc<Mutex<Option<Arc<AtomicBool>>>>,
}

impl ClipWatcher for FakeWatch {
    fn start(&mut self, tx: Sender<Input>, images: Arc<AtomicBool>) -> Result<(), WatchError> {
        if self.unsupported {
            return Err(WatchError::Unsupported("测试".into()));
        }
        *self.images.lock().unwrap() = Some(images);
        self.started.fetch_add(1, Ordering::SeqCst);
        if let Some(t) = &self.announce {
            let _ = tx.send(Input::ClipChanged {
                text: t.clone(),
                excluded: false,
            });
        }
        Ok(())
    }
    fn stop(&mut self) {
        self.stopped.fetch_add(1, Ordering::SeqCst);
    }
    fn write_text(&self, text: &str) -> Result<(), WatchError> {
        self.written.lock().unwrap().push(text.to_string());
        Ok(())
    }
    fn write_image(&self, png: &[u8]) -> Result<(), WatchError> {
        self.written_images.lock().unwrap().push(png.to_vec());
        Ok(())
    }
}

impl FakeWatch {
    fn images_written(&self) -> Vec<Vec<u8>> {
        self.written_images.lock().unwrap().clone()
    }
}

fn env_with(net: FakeNet, w: &FakeWatch) -> LanEnv {
    let w = w.clone();
    let mut env = LanEnv::fake(net);
    env.watcher = Some(Arc::new(move || Box::new(w.clone())));
    env
}

/// 监听只在引擎运行时开着：关剪贴板开关即停，再开重新起；进程退出也停。
#[test]
fn watcher_runs_only_with_engine() {
    let net = FakeNet::new();
    let d = tempfile::tempdir().unwrap();
    let dek = Dek::generate();
    let (mut r, _core, rx) = device(d.path(), Some(&dek), false, true);
    let w = FakeWatch {
        announce: Some("刚复制的".into()),
        ..Default::default()
    };
    r.set_lan(env_with(net, &w));
    assert_eq!(w.started.load(Ordering::SeqCst), 1);
    // 监听线程的变化经 Runner 的输入通道到达
    match rx.recv_timeout(Duration::from_secs(1)).unwrap() {
        Input::ClipChanged { text, excluded } => {
            assert_eq!(text, "刚复制的");
            assert!(!excluded);
        }
        other => panic!("意外输入 {other:?}"),
    }
    let mut s = r.settings.clone();
    s.clip.enabled = false;
    r.handle(Input::Core(ToSync::Settings(s.clone())));
    assert_eq!(w.stopped.load(Ordering::SeqCst), 1);
    s.clip.enabled = true;
    r.handle(Input::Core(ToSync::Settings(s)));
    assert_eq!(w.started.load(Ordering::SeqCst), 2);
    let (tx, rx2) = std::sync::mpsc::channel();
    tx.send(Input::Eof).unwrap();
    r.run(rx2);
    assert_eq!(w.stopped.load(Ordering::SeqCst), 2);
}

/// 本机剪贴板不可用（无图形会话等）：引擎照常运行（只收不发），不崩。
#[test]
fn unsupported_watcher_degrades_to_receive_only() {
    let net = FakeNet::new();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let dek = Dek::generate();
    let (mut a, core_a, _rxa) = device(da.path(), Some(&dek), false, true);
    a.state.device = "pc-a".into();
    let w = FakeWatch {
        unsupported: true,
        ..Default::default()
    };
    a.set_lan(env_with(net.clone(), &w));
    assert!(a.clip.is_some(), "引擎仍在，能收");
    let (mut b, _core_b, _rxb) = device(db.path(), Some(&dek), false, true);
    b.state.device = "pc-b".into();
    b.set_lan(LanEnv::fake(net));
    wait_until("b 发现 a", || {
        devs(&command(&mut b, Op::ClipPeers, Value::Null).unwrap()["peers"])
            .contains(&"pc-a".to_string())
    });
    b.handle(Input::ClipChanged {
        text: "发给只收端".into(),
        excluded: false,
    });
    wait_until("a 收到", || !clip_texts(&core_a).is_empty());
}

/// 开了自动写入：收到的内容经监听一侧写入系统剪贴板。
#[test]
fn auto_write_goes_through_the_watcher() {
    let net = FakeNet::new();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let dek = Dek::generate();
    let (mut a, _core_a, _rxa) = device(da.path(), Some(&dek), false, true);
    a.state.device = "pc-a".into();
    let mut s = a.settings.clone();
    s.clip.auto_write = true;
    a.handle(Input::Core(ToSync::Settings(s)));
    let w = FakeWatch::default();
    a.set_lan(env_with(net.clone(), &w));
    let (mut b, _core_b, _rxb) = device(db.path(), Some(&dek), false, true);
    b.state.device = "pc-b".into();
    b.set_lan(LanEnv::fake(net));
    wait_until("b 发现 a", || {
        devs(&command(&mut b, Op::ClipPeers, Value::Null).unwrap()["peers"])
            .contains(&"pc-a".to_string())
    });
    b.handle(Input::ClipChanged {
        text: "写进 a 的剪贴板".into(),
        excluded: false,
    });
    wait_until("a 写入", || !w.written.lock().unwrap().is_empty());
    assert_eq!(*w.written.lock().unwrap(), ["写进 a 的剪贴板"]);
}

impl FakeWatch {
    fn images_on(&self) -> Option<bool> {
        self.images
            .lock()
            .unwrap()
            .as_ref()
            .map(|f| f.load(Ordering::SeqCst))
    }
}

/// 图片：A 复制 → B 收到预告（不自动取）→ B 点选（`clip_fetch_image`）→ 原图经 B 的监听写入剪贴板；
/// 缓存只在 A 的同步状态目录，不在用户目录；监听的图片开关随设置走。
#[test]
fn image_offer_and_fetch_through_runner_across_engine_rebuild() {
    let net = FakeNet::new();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let dek = Dek::generate();
    let with_images = |r: &mut Runner| {
        let mut s = r.settings.clone();
        s.clip.images = true;
        r.handle(Input::Core(ToSync::Settings(s)));
    };
    let (mut a, core_a, _rxa) = device(da.path(), Some(&dek), false, true);
    a.state.device = "pc-a".into();
    with_images(&mut a);
    let wa = FakeWatch::default();
    a.set_lan(env_with(net.clone(), &wa));
    assert_eq!(wa.images_on(), Some(true));
    let (mut b, core_b, _rxb) = device(db.path(), Some(&dek), false, true);
    b.state.device = "pc-b".into();
    with_images(&mut b);
    let wb = FakeWatch::default();
    b.set_lan(env_with(net, &wb));
    wait_until("a 发现 b", || {
        devs(&command(&mut a, Op::ClipPeers, Value::Null).unwrap()["peers"])
            .contains(&"pc-b".to_string())
    });
    let px: Vec<u8> = (0..32 * 32 * 4).map(|i| (i * 7) as u8).collect();
    let png =
        crate::clip::image::encode_png(&crate::clip::image::Rgba { w: 32, h: 32, px }).unwrap();
    a.handle(Input::ClipImageChanged { png: png.clone() });
    let offer = || {
        core_b.sent.lock().unwrap().iter().find_map(|m| match m {
            FromSync::ClipImageOffer { id, size, .. } => Some((id.clone(), *size)),
            _ => None,
        })
    };
    wait_until("b 收到预告", || offer().is_some());
    let (id, size) = offer().unwrap();
    assert_eq!(size as usize, png.len());
    assert!(wb.images_written().is_empty(), "预告不自动拉取");
    let cache = da.path().join("state").join(CLIP_IMAGE_DIR);
    assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 1);
    assert!(!da.path().join("user").join(CLIP_IMAGE_DIR).exists());
    // 两端引擎都停掉再建（移动端键盘收起又弹出）：缓存文件不删、收到的预告仍可取
    for r in [&mut a, &mut b] {
        r.handle(Input::ClipActive(false));
        assert!(r.clip.is_none());
        r.handle(Input::ClipActive(true));
    }
    assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 1);
    wait_until("b 重新发现 a", || {
        devs(&command(&mut b, Op::ClipPeers, Value::Null).unwrap()["peers"])
            .contains(&"pc-a".to_string())
    });
    b.handle(Input::Core(ToSync::Command {
        id: 77,
        op: Op::ClipFetchImage,
        args: json!({ "id": id }),
    }));
    let reply = || {
        core_b.sent.lock().unwrap().iter().find_map(|m| match m {
            FromSync::CommandReply {
                id: 77,
                result,
                error,
            } => Some((result.clone(), error.clone())),
            _ => None,
        })
    };
    wait_until("取图回执", || reply().is_some());
    let (result, error) = reply().unwrap();
    assert_eq!(error, None);
    assert_eq!(result.unwrap()["size"], png.len());
    assert_eq!(wb.images_written(), [png]);
    // 关掉图片同步：监听不再读图片；没有引擎时取图直接报错
    let mut s = b.settings.clone();
    s.clip.images = false;
    b.handle(Input::Core(ToSync::Settings(s.clone())));
    assert_eq!(wb.images_on(), Some(false));
    s.clip.enabled = false;
    b.handle(Input::Core(ToSync::Settings(s)));
    b.handle(Input::Core(ToSync::Command {
        id: 78,
        op: Op::ClipFetchImage,
        args: json!({ "id": "x" }),
    }));
    assert!(core_b.sent.lock().unwrap().iter().any(|m| matches!(
        m,
        FromSync::CommandReply {
            id: 78,
            error: Some(_),
            ..
        }
    )));
    let _ = core_a;
}

/// 状态里的 `has_key` 只看有没有密钥：无存储时 `joined` 恒假，界面不能靠它判断「本机已有密钥」。
#[test]
fn status_has_key_reflects_local_key_without_storage() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _core, _rx) = device(d.path(), None, false, true);
    r.set_lan(LanEnv::fake(FakeNet::new()));
    assert!(!r.status().has_key, "还没有密钥");
    r.handle(Input::Core(ToSync::Command {
        id: 1,
        op: Op::CreateKeyLocal,
        args: Value::Null,
    }));
    let st = r.status();
    assert!(st.has_key && !st.joined, "本地密钥：has_key 真、joined 假");
    let v = wind_sync_ipc::status_view(
        &st,
        &wind_sync_ipc::StatusHost {
            installed: true,
            enabled: false,
            running: true,
            phase: "idle",
            last_error: None,
        },
    );
    assert_eq!(v["has_key"], true, "状态视图要带出 has_key");
}

/// 一台只开剪贴板、已有密钥的设备，设备号 `dev`。
fn clip_device(
    dir: &Path,
    dek: &Dek,
    dev: &str,
    net: &FakeNet,
) -> (Runner, Arc<FakeCore>, Receiver<Input>) {
    let (mut r, core, rx) = device(dir, Some(dek), false, true);
    r.state.device = dev.into();
    r.set_lan(LanEnv::fake(net.clone()));
    (r, core, rx)
}

/// 一个公告了配对服务、连上来后只慢吐字节的假发码端。
fn rogue_pair_host(net: &FakeNet, dev: &str) -> wind_lan::FakeDiscovery {
    use std::io::Write;
    use wind_lan::{Announce, Discovery, ServiceKind};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        while let Ok((mut s, _)) = l.accept() {
            std::thread::spawn(move || {
                let _ = s.write_all(&[0, 33]);
                while s.write_all(&[1]).is_ok() {
                    std::thread::sleep(Duration::from_millis(100));
                }
            });
        }
    });
    let mut d = net.node();
    d.announce(&Announce::new(dev, port, ServiceKind::Pair))
        .unwrap();
    d
}

/// 加入方连到慢吞吞的发码端：握手在工作线程里，主循环照常处理别的命令。
#[test]
fn pair_join_with_slow_host_does_not_block_runner() {
    let net = FakeNet::new();
    let d = tempfile::tempdir().unwrap();
    let _rogue = rogue_pair_host(&net, "rogue");
    let (mut b, core, _rx) = device(d.path(), None, false, true);
    b.set_lan(LanEnv::fake(net.clone()));
    wait_until("发现假发码端", || {
        devs(&command(&mut b, Op::ClipPeers, Value::Null).unwrap()["pairing"])
            .contains(&"rogue".to_string())
    });
    let t = Instant::now();
    b.handle(Input::Core(ToSync::Command {
        id: 7,
        op: Op::PairJoin,
        args: json!({ "code": "123456", "peer": "rogue" }),
    }));
    assert!(
        t.elapsed() < Duration::from_millis(500),
        "{:?}",
        t.elapsed()
    );
    assert!(command(&mut b, Op::ClipPeers, Value::Null).is_ok());
    assert!(reply_of(&core, 7).is_none(), "握手还没完");
    // 同时再来一个加入：直接回「正在加入」
    b.handle(Input::Core(ToSync::Command {
        id: 8,
        op: Op::PairJoin,
        args: json!({ "code": "123456", "peer": "rogue" }),
    }));
    let e = reply_of(&core, 8).unwrap().unwrap_err();
    assert!(e.contains("正在加入"), "{e}");
}

/// 发码端与本机设备号相同（同型号设备）：加入后本机改用带后缀的新号并落盘，两台互相能收到。
#[test]
fn pair_join_with_same_device_id_renames_joiner() {
    let net = FakeNet::new();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let dek = Dek::generate();
    let (mut a, core_a, _rxa) = clip_device(da.path(), &dek, "pixel", &net);
    let (mut b, core_b, rxb) = device(db.path(), None, false, true);
    b.state.device = "pixel".into();
    b.set_lan(LanEnv::fake(net.clone()));
    let code = command(&mut a, Op::PairOpen, Value::Null).unwrap()["code"]
        .as_str()
        .unwrap()
        .to_string();
    wait_until("b 看见同号的发码端", || {
        devs(&command(&mut b, Op::ClipPeers, Value::Null).unwrap()["pairing"])
            .contains(&"pixel".to_string())
    });
    let rep = pair_join(
        &mut b,
        &core_b,
        &rxb,
        json!({ "code": code, "peer": "pixel" }),
    )
    .unwrap();
    assert_eq!(rep["renamed"], true);
    let new = b.state.device.clone();
    assert_ne!(new, "pixel");
    assert!(new.starts_with("pixel-"), "{new}");
    assert_eq!(rep["device"], json!(new));
    assert_eq!(persisted_device(db.path()), Some(new.clone()));
    // 改号后双方互通
    wait_until("a 发现 b", || {
        a.clip.as_ref().unwrap().peers().contains(&new)
    });
    a.handle(Input::ClipChanged {
        text: "给新号".into(),
        excluded: false,
    });
    wait_until("b 收到", || clip_texts(&core_b) == ["给新号"]);
    let _ = core_a;
}

/// 同圈里两台设备号相同：`clip_peers` 报撞号。
#[test]
fn clip_peers_reports_id_conflict() {
    let net = FakeNet::new();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let dek = Dek::generate();
    let (mut a, _, _rxa) = clip_device(da.path(), &dek, "pixel", &net);
    assert_eq!(
        command(&mut a, Op::ClipPeers, Value::Null).unwrap()["id_conflict"],
        false
    );
    let (_b, _, _rxb) = clip_device(db.path(), &dek, "pixel", &net);
    wait_until("a 报撞号", || {
        command(&mut a, Op::ClipPeers, Value::Null).unwrap()["id_conflict"] == true
    });
}

/// 移动端键盘收起（引擎暂停）时的复制排进队列，键盘弹出、发现到电脑后发出；密码管理器标记的不发。
#[test]
fn copy_while_paused_is_sent_after_clip_start() {
    let net = FakeNet::new();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let dek = Dek::generate();
    let (mut phone, _, _rx) = clip_device(da.path(), &dek, "phone", &net);
    phone.set_clip_paused(true);
    assert!(phone.clip.is_none());
    phone.handle(Input::ClipActive(false));
    phone.handle(Input::ClipChanged {
        text: "密码".into(),
        excluded: true,
    });
    phone.handle(Input::ClipChanged {
        text: "收起时复制的".into(),
        excluded: false,
    });
    let (_pc, core_pc, _rxpc) = clip_device(db.path(), &dek, "pc", &net);
    std::thread::sleep(Duration::from_millis(300));
    assert!(clip_texts(&core_pc).is_empty(), "暂停时不发");
    phone.handle(Input::ClipActive(true));
    assert!(phone.clip.is_some());
    wait_until("pc 收到", || !clip_texts(&core_pc).is_empty());
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(clip_texts(&core_pc), ["收起时复制的"]);
}

/// 关掉同步剪贴板：排队待发的一并清掉，再打开也不会发出。
#[test]
fn turning_clip_off_drops_backlog() {
    let net = FakeNet::new();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let dek = Dek::generate();
    let (mut phone, _, _rx) = clip_device(da.path(), &dek, "phone", &net);
    phone.set_clip_paused(true);
    phone.handle(Input::ClipChanged {
        text: "关掉前复制的".into(),
        excluded: false,
    });
    phone.settings.clip.enabled = false;
    phone.reconcile_clip();
    phone.settings.clip.enabled = true;
    let (_pc, core_pc, _rxpc) = clip_device(db.path(), &dek, "pc", &net);
    phone.set_clip_paused(false);
    wait_until("phone 发现 pc", || {
        phone
            .clip
            .as_ref()
            .unwrap()
            .peers()
            .contains(&"pc".to_string())
    });
    std::thread::sleep(Duration::from_millis(300));
    assert!(clip_texts(&core_pc).is_empty());
}

/// 只关「同步剪贴板」子开关：暂停期间的复制不再排进待补发队列；子开关再开后照常排。
#[test]
fn text_off_does_not_queue_paused_copy() {
    let net = FakeNet::new();
    let da = tempfile::tempdir().unwrap();
    let dek = Dek::generate();
    let (mut phone, _, _rx) = clip_device(da.path(), &dek, "phone", &net);
    phone.set_clip_paused(true);
    let queued = |p: &Runner| {
        p.clip_backlog
            .pending_for("pc", &p.state.device, Instant::now())
            .len()
    };
    phone.settings.clip.text = false;
    phone.handle(Input::ClipChanged {
        text: "子开关关着时复制的".into(),
        excluded: false,
    });
    assert_eq!(queued(&phone), 0);
    phone.settings.clip.text = true;
    phone.handle(Input::ClipChanged {
        text: "子开关开着时复制的".into(),
        excluded: false,
    });
    assert_eq!(queued(&phone), 1);
}

/// 只关「文件互传」：引擎没跑时发送回「文件互传已关闭」而不是「没有运行」。
#[test]
fn files_off_reports_files_off_when_engine_absent() {
    let net = FakeNet::new();
    let da = tempfile::tempdir().unwrap();
    let dek = Dek::generate();
    let (mut phone, _, _rx) = clip_device(da.path(), &dek, "phone", &net);
    phone.set_clip_paused(true);
    assert!(phone.clip.is_none());
    let send = |phone: &mut Runner| {
        let (reply, rx) = std::sync::mpsc::channel();
        phone.handle(Input::ClipSend {
            target: "x".into(),
            what: crate::clip::SendWhat::Text("x".into()),
            reply,
        });
        rx.recv_timeout(Duration::from_secs(2)).unwrap()
    };
    assert_eq!(send(&mut phone), Err(crate::clip::SendError::NotRunning));
    phone.settings.clip.files = false;
    assert_eq!(send(&mut phone), Err(crate::clip::SendError::FilesOff));
}

/// 换号（配对加入撞号、改名）后：旧号排着的条目不再发，换号后的新复制照常送达；不换号时照旧。
#[test]
fn device_rename_drops_old_backlog_and_new_copies_flow() {
    let net = FakeNet::new();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let dek = Dek::generate();
    let (mut phone, _, _rx) = clip_device(da.path(), &dek, "phone", &net);
    phone.handle(Input::ClipChanged {
        text: "旧号复制的".into(),
        excluded: false,
    });
    phone.state.device = "phone-5".into();
    phone.reconcile_clip();
    let (_pc, core_pc, _rxpc) = clip_device(db.path(), &dek, "pc", &net);
    wait_until("phone 发现 pc", || {
        phone
            .clip
            .as_ref()
            .unwrap()
            .peers()
            .contains(&"pc".to_string())
    });
    phone.handle(Input::ClipChanged {
        text: "新号复制的".into(),
        excluded: false,
    });
    wait_until("pc 收到新的", || !clip_texts(&core_pc).is_empty());
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(clip_texts(&core_pc), ["新号复制的"]);
}

/// 手机等设了单张上限封顶的环境：设置里更大的值（比如从电脑导入）按封顶值交给引擎。
#[test]
fn image_cap_of_env_bounds_clip_settings() {
    use wind_sync_ipc::ClipSettings;
    let c = ClipSettings {
        image_max_mb: 200,
        ..ClipSettings::default()
    };
    assert_eq!(capped_clip(c.clone(), Some(50)).image_max_mb, 50);
    assert_eq!(capped_clip(c.clone(), None).image_max_mb, 200);
    let small = ClipSettings {
        image_max_mb: 8,
        ..c
    };
    assert_eq!(capped_clip(small, Some(50)).image_max_mb, 8);
    assert_eq!(
        LanEnv::fake(FakeNet::new()).image_cap(50).image_cap_mb,
        Some(50)
    );
}

/// 发现后端外包一层，数 `stop` 次数（看浏览何时真的停掉）。
struct CountStops(Box<dyn wind_lan::Discovery + Send>, Arc<AtomicUsize>);

impl wind_lan::Discovery for CountStops {
    fn announce(&mut self, a: &wind_lan::Announce) -> Result<(), wind_lan::LanError> {
        self.0.announce(a)
    }
    fn browse(
        &mut self,
        f: wind_lan::BrowseFilter,
    ) -> Result<Receiver<wind_lan::PeerEvent>, wind_lan::LanError> {
        self.0.browse(f)
    }
    fn stop(&mut self) {
        self.1.fetch_add(1, Ordering::SeqCst);
        self.0.stop();
    }
}

/// 设置页关掉后没人再查设备列表：配对服务的浏览（一个 mDNS 守护线程）到空闲时限就自己停，
/// 不等下一条输入——手机上收起设置页后可能很久都没有输入，守护线程会一直醒着收组播。
#[test]
fn idle_pair_scan_stops_without_further_input() {
    let net = FakeNet::new();
    let d = tempfile::tempdir().unwrap();
    let dek = Dek::generate();
    let (mut r, _core, _rx) = device(d.path(), Some(&dek), false, false);
    let stops = Arc::new(AtomicUsize::new(0));
    let (net2, stops2) = (net.clone(), stops.clone());
    let mut env = LanEnv::fake(net);
    env.discovery = Arc::new(move || {
        Box::new(CountStops(Box::new(net2.node()), stops2.clone()))
            as Box<dyn wind_lan::Discovery + Send>
    });
    r.set_lan(env);
    r.cmd_clip_peers().unwrap();
    assert!(r.pair_scan.is_some());
    // 最后一次查询已在空闲时限之前
    r.pair_scan.as_mut().unwrap().used = Instant::now().checked_sub(lan::PAIR_SCAN_IDLE).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let h = std::thread::spawn(move || r.run(rx));
    wait_until("浏览停掉", || stops.load(Ordering::SeqCst) == 1);
    tx.send(Input::Eof).unwrap();
    h.join().unwrap();
}

/// 两台设备开着文件同步的同一把密钥（同一个 WebDAV）：「加入」不换任何东西，回 `already_shared`。
fn files_pair(
    dek_a: &Dek,
    dek_b: &Dek,
) -> (
    FakeNet,
    [tempfile::TempDir; 2],
    Runner,
    Runner,
    Arc<FakeCore>,
    Receiver<Input>,
    String,
) {
    let net = FakeNet::new();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut a, _, _) = device(da.path(), Some(dek_a), true, true);
    a.state.device = "pc-a".into();
    a.set_lan(LanEnv::fake(net.clone()));
    let (mut b, core_b, rxb) = device(db.path(), Some(dek_b), true, true);
    b.state.device = "phone".into();
    b.set_lan(LanEnv::fake(net.clone()));
    let code = command(&mut a, Op::PairOpen, Value::Null).unwrap()["code"]
        .as_str()
        .unwrap()
        .to_string();
    (net, [da, db], a, b, core_b, rxb, code)
}

fn secrets_file(dir: &Path) -> Vec<u8> {
    std::fs::read(dir.join("state").join(crate::secrets::FILE_NAME)).unwrap()
}

#[test]
fn pair_join_with_same_key_and_files_on_reports_already_shared() {
    let dek = Dek::generate();
    let (_net, dirs, _a, mut b, core_b, rxb, code) = files_pair(&dek, &dek);
    let before = (
        b.secrets.dek.clone(),
        b.secrets.dek_backend_id.clone(),
        b.settings.clone(),
        b.state.device.clone(),
    );
    let file_before = secrets_file(dirs[1].path());
    let rep = pair_join(
        &mut b,
        &core_b,
        &rxb,
        json!({ "code": code, "peer": "pc-a" }),
    )
    .unwrap();
    assert_eq!(rep["already_shared"], true, "{rep}");
    assert_eq!(
        (
            b.secrets.dek.clone(),
            b.secrets.dek_backend_id.clone(),
            b.settings.clone(),
            b.state.device.clone()
        ),
        before
    );
    assert_eq!(
        secrets_file(dirs[1].path()),
        file_before,
        "机密文件不该被重写"
    );
}

/// 文件同步开着、对方是另一把密钥：拿到授权后拒绝，本机密钥不变；文案不把「重置同步」当唯一办法。
#[test]
fn pair_join_with_other_key_and_files_on_is_refused() {
    let (dek_a, dek_b) = (Dek::generate(), Dek::generate());
    let (_net, _dirs, _a, mut b, core_b, rxb, code) = files_pair(&dek_a, &dek_b);
    let e = pair_join(
        &mut b,
        &core_b,
        &rxb,
        json!({ "code": code, "peer": "pc-a" }),
    )
    .unwrap_err();
    assert!(
        e.contains("另一把同步密钥") && e.contains("配置文本"),
        "{e}"
    );
    // 导入配置文本连存储设置一起换：说清这一代价
    assert!(e.contains("存储设置"), "{e}");
    assert_eq!(b.secrets.dek, Some(dek_b.to_base64()));
}

/// 配对浏览已停（设置页在后台超过空闲时限）时点「加入」：重新浏览并等对方出现，而不是立刻报「没找到」。
#[test]
fn pair_join_without_running_scan_waits_for_peer() {
    let net = FakeNet::new();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let dek = Dek::generate();
    let (mut a, _, _) = device(da.path(), Some(&dek), false, true);
    a.state.device = "pc-a".into();
    a.set_lan(LanEnv::fake(net.clone()));
    let code = command(&mut a, Op::PairOpen, Value::Null).unwrap()["code"]
        .as_str()
        .unwrap()
        .to_string();
    let (mut b, core_b, rxb) = device(db.path(), None, false, true);
    b.set_lan(LanEnv::fake(net));
    assert!(b.pair_scan.is_none());
    let rep = pair_join(
        &mut b,
        &core_b,
        &rxb,
        json!({ "code": code, "peer": "pc-a" }),
    )
    .unwrap();
    assert_eq!(rep["host_device"], "pc-a");
}

// ── 互通圈：A 自由 / B 在圈里 / C 锁定（设计 sync-clipboard.md §3） ──

fn stored(dir: &Path) -> Secrets {
    Secrets::load(&FileSecretStore::new(
        dir.join("state").join(crate::secrets::FILE_NAME),
    ))
    .unwrap()
}

/// 把 `rx` 里已到的输入交给 Runner（发码端靠它收到「授权已发出」）。
fn drain(r: &mut Runner, rx: &Receiver<Input>) {
    while let Ok(i) = rx.try_recv() {
        r.handle(i);
    }
}

/// 打开 `host` 的配对窗口，等 `joiner` 看见它，回配对码。
fn open_and_wait(host: &mut Runner, host_dev: &str, joiner: &mut Runner) -> String {
    let code = command(host, Op::PairOpen, Value::Null).unwrap()["code"]
        .as_str()
        .unwrap()
        .to_string();
    wait_until("加入方发现配对服务", || {
        devs(&command(joiner, Op::ClipPeers, Value::Null).unwrap()["pairing"])
            .contains(&host_dev.to_string())
    });
    code
}

/// 本机生成、没给过别人的密钥（A）发码：对方拿到后本机转为「在圈里」并落盘；加入方同样在圈里。
#[test]
fn host_grant_and_join_mark_key_shared() {
    let net = FakeNet::new();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let dek = Dek::generate();
    let (mut a, _core_a, rxa) = clip_device(da.path(), &dek, "pc-a", &net);
    assert_eq!(a.status().key_state, "free");
    let (mut b, core_b, rxb) = device(db.path(), None, false, true);
    b.state.device = "pc-b".into();
    b.set_lan(LanEnv::fake(net.clone()));
    assert_eq!(b.status().key_state, "none");

    let code = open_and_wait(&mut a, "pc-a", &mut b);
    pair_join(
        &mut b,
        &core_b,
        &rxb,
        json!({ "code": code, "peer": "pc-a" }),
    )
    .unwrap();
    assert!(b.secrets.key_shared && stored(db.path()).key_shared);
    assert_eq!(b.status().key_state, "circle");

    wait_until("发码端记下密钥已给出", || {
        drain(&mut a, &rxa);
        a.secrets.key_shared
    });
    assert!(stored(da.path()).key_shared, "发码端落盘");
    assert_eq!(a.status().key_state, "circle");
    assert_eq!(a.status().circle, b.status().circle, "同圈同号");
}

/// 文件同步开着（C）也能当发码端；授权发出后本机仍是 C，密钥不变。
#[test]
fn locked_device_can_host() {
    let net = FakeNet::new();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let dek = Dek::generate();
    let (mut a, _core_a, rxa) = device(da.path(), Some(&dek), true, true);
    a.state.device = "pc-a".into();
    a.set_lan(LanEnv::fake(net.clone()));
    assert_eq!(a.status().key_state, "locked");
    let (mut b, core_b, rxb) = device(db.path(), None, false, true);
    b.set_lan(LanEnv::fake(net.clone()));
    let code = open_and_wait(&mut a, "pc-a", &mut b);
    pair_join(
        &mut b,
        &core_b,
        &rxb,
        json!({ "code": code, "peer": "pc-a" }),
    )
    .unwrap();
    assert_eq!(b.secrets.dek, Some(dek.to_base64()));
    wait_until("发码端记下密钥已给出", || {
        drain(&mut a, &rxa);
        a.secrets.key_shared
    });
    assert_eq!(a.status().key_state, "locked");
    assert_eq!(a.secrets.dek, Some(dek.to_base64()));
}

/// A 态加入：本机生成的另一把密钥被直接换掉，之后在圈里。
#[test]
fn free_joiner_key_is_replaced() {
    let net = FakeNet::new();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (dek_a, dek_b) = (Dek::generate(), Dek::generate());
    let (mut a, _, _rxa) = clip_device(da.path(), &dek_a, "pc-a", &net);
    let (mut b, core_b, rxb) = clip_device(db.path(), &dek_b, "pc-b", &net);
    assert_eq!(b.status().key_state, "free");
    let code = open_and_wait(&mut a, "pc-a", &mut b);
    let rep = pair_join(
        &mut b,
        &core_b,
        &rxb,
        json!({ "code": code, "peer": "pc-a" }),
    )
    .unwrap();
    assert!(rep.get("already_shared").is_none(), "{rep}");
    assert_eq!(b.secrets.dek, Some(dek_a.to_base64()));
    assert_eq!(stored(db.path()).dek, Some(dek_a.to_base64()));
    assert!(stored(db.path()).key_shared);
    assert_eq!(b.status().key_state, "circle");
}

/// B 态（已在别的圈里）加入：换成对方的密钥，仍在圈里（确认是界面的事）。
#[test]
fn circle_joiner_moves_to_the_new_circle() {
    let net = FakeNet::new();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (dek_a, dek_b) = (Dek::generate(), Dek::generate());
    let (mut a, _, _rxa) = clip_device(da.path(), &dek_a, "pc-a", &net);
    let (mut b, core_b, rxb) = clip_device(db.path(), &dek_b, "pc-b", &net);
    b.secrets.key_shared = true;
    b.save_secrets().unwrap();
    assert_eq!(b.status().key_state, "circle");
    let old_circle = b.status().circle;
    let code = open_and_wait(&mut a, "pc-a", &mut b);
    pair_join(
        &mut b,
        &core_b,
        &rxb,
        json!({ "code": code, "peer": "pc-a" }),
    )
    .unwrap();
    assert_eq!(b.secrets.dek, Some(dek_a.to_base64()));
    assert!(stored(db.path()).key_shared);
    assert_ne!(b.status().circle, old_circle);
    assert_eq!(b.status().circle, a.status().circle);
}

/// 两边本就是同一把密钥（没开文件同步也一样）：回 `already_shared`，什么都不写。
#[test]
fn same_key_without_files_reports_already_shared() {
    let net = FakeNet::new();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let dek = Dek::generate();
    let (mut a, _, _rxa) = clip_device(da.path(), &dek, "pc-a", &net);
    let (mut b, core_b, rxb) = clip_device(db.path(), &dek, "pc-b", &net);
    let before = (b.secrets.clone(), b.state.device.clone());
    let file_before = secrets_file(db.path());
    let code = open_and_wait(&mut a, "pc-a", &mut b);
    let rep = pair_join(
        &mut b,
        &core_b,
        &rxb,
        json!({ "code": code, "peer": "pc-a" }),
    )
    .unwrap();
    assert_eq!(rep["already_shared"], true, "{rep}");
    assert_eq!((b.secrets.clone(), b.state.device.clone()), before);
    assert_eq!(secrets_file(db.path()), file_before, "机密文件不该被重写");
}

/// C 态加入、对方是另一把密钥：拒绝，本机密钥与 key_shared 都不变，机密文件不重写；
/// 文案先给「导入配置文本」，不把「重置同步」当头一条办法。
#[test]
fn locked_joiner_with_other_key_keeps_key_and_flag() {
    let (dek_a, dek_b) = (Dek::generate(), Dek::generate());
    let (_net, dirs, _a, mut b, core_b, rxb, code) = files_pair(&dek_a, &dek_b);
    assert_eq!(b.status().key_state, "locked");
    let before = b.secrets.clone();
    let file_before = secrets_file(dirs[1].path());
    let e = pair_join(
        &mut b,
        &core_b,
        &rxb,
        json!({ "code": code, "peer": "pc-a" }),
    )
    .unwrap_err();
    assert_eq!(b.secrets, before);
    assert_eq!(secrets_file(dirs[1].path()), file_before);
    let import = e.find("配置文本").expect(&e);
    assert!(!e.contains("重置同步"), "{e}");
    assert!(e.find("关闭文件同步").is_some_and(|i| i > import), "{e}");
}

/// 局域网能力里给的接收目录与记录文件交到引擎：别的设备发来的图片落进该目录、记一条。
#[test]
fn transfer_lands_in_env_receive_dir() {
    let net = FakeNet::new();
    let d = tempfile::tempdir().unwrap();
    let dek = Dek::generate();
    let (mut b, core_b, _rx) = device(d.path(), Some(&dek), false, true);
    b.state.device = "pc-b".into();
    let mut env = LanEnv::fake(net.clone());
    let recv = d.path().join("收件");
    let log = d.path().join("transfer.jsonl");
    env.receive_dir = Some(recv.clone());
    env.transfer_log = Some(log.clone());
    b.set_lan(env);
    let mut a = crate::clip::ClipEngine::new(
        "pc-a".into(),
        &dek,
        wind_sync_ipc::ClipSettings {
            enabled: true,
            ..Default::default()
        },
        Box::new(net.node()),
        Arc::new(FakeCore::default()),
    );
    a.set_image_share(crate::clip::image_share::ImageShare::new(Some(
        crate::clip::image_cache::ImageCache::new(
            d.path().join("a-img"),
            crate::clip::image_cache::DEFAULT_MAX_TOTAL,
            crate::clip::image_cache::DEFAULT_TTL,
        ),
    )));
    wait_until("a 发现 b", || !a.peer_list().is_empty());
    let key = a.peer_list()[0].key.clone();
    let mut jpg = b"\xff\xd8\xff\xe0".to_vec();
    jpg.extend([9u8; 300]);
    assert_eq!(
        a.send_to(&key, crate::clip::SendWhat::Image(jpg.clone())),
        Ok(())
    );
    wait_until("b 收妥", || {
        core_b
            .sent
            .lock()
            .unwrap()
            .iter()
            .any(|m| matches!(m, FromSync::TransferDone { .. }))
    });
    let names: Vec<_> = std::fs::read_dir(&recv).unwrap().flatten().collect();
    assert_eq!(names.len(), 1);
    assert_eq!(std::fs::read(names[0].path()).unwrap(), jpg);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    // 记录由后台线程写
    wait_until("记录落定", || {
        let recs = crate::transfer::record::TransferLog::open(log.clone()).list(now);
        recs.len() == 1 && recs[0].state == crate::transfer::record::TransferState::Done
    });
}

/// 运行中改了接收目录设置即时生效（不重建引擎）；清空后回到默认目录（LanEnv 给的）。
#[test]
fn changed_recv_dir_takes_effect_while_running() {
    let net = FakeNet::new();
    let d = tempfile::tempdir().unwrap();
    let dek = Dek::generate();
    let (mut b, core_b, _rx) = device(d.path(), Some(&dek), false, true);
    b.state.device = "pc-b".into();
    let mut env = LanEnv::fake(net.clone());
    let default = d.path().join("默认");
    env.receive_dir = Some(default.clone());
    b.set_lan(env);
    let mut a = crate::clip::ClipEngine::new(
        "pc-a".into(),
        &dek,
        wind_sync_ipc::ClipSettings {
            enabled: true,
            ..Default::default()
        },
        Box::new(net.node()),
        Arc::new(FakeCore::default()),
    );
    a.set_image_share(crate::clip::image_share::ImageShare::new(Some(
        crate::clip::image_cache::ImageCache::new(
            d.path().join("a-img"),
            crate::clip::image_cache::DEFAULT_MAX_TOTAL,
            crate::clip::image_cache::DEFAULT_TTL,
        ),
    )));
    wait_until("a 发现 b", || !a.peer_list().is_empty());
    let key = a.peer_list()[0].key.clone();
    let done = |n: usize| {
        core_b
            .sent
            .lock()
            .unwrap()
            .iter()
            .filter(|m| matches!(m, FromSync::TransferDone { .. }))
            .count()
            >= n
    };
    let count = |p: &std::path::Path| std::fs::read_dir(p).map_or(0, |r| r.count());
    let send = |n: usize, byte: u8| {
        let mut jpg = b"\xff\xd8\xff\xe0".to_vec();
        jpg.extend([byte; 300]);
        assert_eq!(a.send_to(&key, crate::clip::SendWhat::Image(jpg)), Ok(()));
        wait_until("b 收妥", || done(n));
    };

    let custom = d.path().join("自选");
    let mut s = b.settings.clone();
    s.clip.recv_dir = custom.to_string_lossy().into_owned();
    b.handle(Input::Core(ToSync::Settings(s.clone())));
    assert!(b.clip.is_some());
    send(1, 1);
    assert_eq!(count(&custom), 1);
    assert_eq!(count(&default), 0);

    s.clip.recv_dir.clear();
    b.handle(Input::Core(ToSync::Settings(s)));
    send(2, 2);
    assert_eq!(count(&custom), 1);
    assert_eq!(count(&default), 1);
}

/// 经主循环发一条命令并等回执（工作线程直接回执，不经输入通道）。
fn command_async(
    r: &mut Runner,
    core: &FakeCore,
    cmd: u64,
    op: Op,
    args: Value,
) -> Result<Value, String> {
    r.handle(Input::Core(ToSync::Command { id: cmd, op, args }));
    wait_until("命令回执", || reply_of(core, cmd).is_some());
    reply_of(core, cmd).unwrap()
}

/// 开关关着：传输操作一律回「未启用」，主循环与命令入口都一样。
#[cfg(not(feature = "any-file"))]
#[test]
fn transfer_ops_are_disabled_without_feature() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, core, _rx) = device(d.path(), Some(&Dek::generate()), false, true);
    r.set_lan(LanEnv::fake(FakeNet::new()));
    let ops = [
        Op::TransferAccept,
        Op::TransferReject,
        Op::TransferCancel,
        Op::TransferList,
        Op::TransferSend,
        Op::TransferClear,
    ];
    for (i, op) in ops.into_iter().enumerate() {
        let args = json!({ "id": "x", "peer": "pc-b", "path": "/tmp/x" });
        assert_eq!(
            command(&mut r, op, args.clone()),
            Err("互传文件功能未启用".into())
        );
        assert_eq!(
            command_async(&mut r, &core, 600 + i as u64, op, args),
            Err("互传文件功能未启用".into())
        );
    }
}

/// 开关开着：经 Runner 按路径发文件、对方确认后收妥、两边都能列出记录。
#[cfg(feature = "any-file")]
#[test]
fn transfer_send_accept_and_list_through_runner() {
    let net = FakeNet::new();
    let dek = Dek::generate();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let node = |dir: &Path, dev: &str, auto_mb: u32| {
        let (mut r, core, rx) = device(dir, Some(&dek), false, true);
        r.state.device = dev.into();
        let mut s = r.settings.clone();
        s.clip.auto_accept_mb = auto_mb;
        r.handle(Input::Core(ToSync::Settings(s)));
        let mut env = LanEnv::fake(net.clone());
        env.receive_dir = Some(dir.join("收件"));
        env.transfer_log = Some(dir.join("transfer.jsonl"));
        r.set_lan(env);
        (r, core, rx)
    };
    let (mut a, core_a, _rxa) = node(da.path(), "pc-a", 20);
    let (mut b, core_b, _rxb) = node(db.path(), "pc-b", 1);
    wait_until("a 发现 b", || {
        devs(&command(&mut a, Op::ClipPeers, Value::Null).unwrap()["peers"])
            .contains(&"pc-b".to_string())
    });
    // 同圈设备带实例号，发送可以用它指定
    let peers = command(&mut a, Op::ClipPeers, Value::Null).unwrap()["peers"].clone();
    let key = peers[0]["key"].as_str().unwrap().to_string();
    assert!(!key.is_empty());
    let src = da.path().join("报告.pdf");
    let body: Vec<u8> = (0..(2 << 20)).map(|i: u32| ((i * 31) >> 3) as u8).collect();
    std::fs::write(&src, &body).unwrap();
    let r = command_async(
        &mut a,
        &core_a,
        501,
        Op::TransferSend,
        json!({ "peer": key, "path": src.to_string_lossy() }),
    )
    .unwrap();
    let id = r["id"].as_str().unwrap().to_string();
    wait_until("b 待确认", || {
        core_b
            .sent
            .lock()
            .unwrap()
            .iter()
            .any(|m| matches!(m, FromSync::TransferPending { id: i, .. } if *i == id))
    });
    assert_eq!(
        command_async(
            &mut b,
            &core_b,
            502,
            Op::TransferAccept,
            json!({ "id": id })
        ),
        Ok(json!({ "ok": true }))
    );
    wait_until("b 收妥", || {
        core_b
            .sent
            .lock()
            .unwrap()
            .iter()
            .any(|m| matches!(m, FromSync::TransferDone { .. }))
    });
    assert_eq!(
        std::fs::read(db.path().join("收件").join("报告.pdf")).unwrap(),
        body
    );
    for (r, dir) in [(&mut a, "out"), (&mut b, "in")] {
        wait_until("记录为完成", || {
            let l = command(r, Op::TransferList, Value::Null).unwrap();
            l[0]["id"] == id.as_str() && l[0]["state"] == "done" && l[0]["dir"] == dir
        });
    }
    // 不认得的 id、相对路径都回错误
    assert!(
        command_async(
            &mut b,
            &core_b,
            503,
            Op::TransferCancel,
            json!({ "id": "x" })
        )
        .is_err()
    );
    assert!(
        command_async(
            &mut a,
            &core_a,
            504,
            Op::TransferSend,
            json!({ "peer": "pc-b", "path": "相对/路径" })
        )
        .is_err()
    );
    // 引擎停了也能列记录、清记录
    let mut s = a.settings.clone();
    s.clip.enabled = false;
    a.handle(Input::Core(ToSync::Settings(s)));
    assert!(a.clip.is_none());
    let l = command(&mut a, Op::TransferList, Value::Null).unwrap();
    assert_eq!(l[0]["id"], id.as_str());
    assert_eq!(
        command(&mut a, Op::TransferClear, Value::Null),
        Ok(json!({ "removed": 1 }))
    );
    assert_eq!(
        command(&mut a, Op::TransferList, Value::Null),
        Ok(json!([]))
    );
    // 引擎在跑时同样可清
    assert_eq!(
        command(&mut b, Op::TransferClear, Value::Null),
        Ok(json!({ "removed": 1 }))
    );
}

/// `clip_peers` 的 `peers` 每项带 `text` / `files` / `compat`：对端关了文字后随公告更新，
/// 硬不兼容的对端也在列表里（三项能力为假）。
#[test]
fn clip_peers_reports_capabilities_and_incompatible_peers() {
    use wind_lan::{Announce, Discovery, ServiceKind, group_tag};
    let net = FakeNet::new();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let dek = Dek::generate();
    let (mut a, _ca, _rxa) = device(da.path(), Some(&dek), false, true);
    a.state.device = "pc-a".into();
    a.set_lan(LanEnv::fake(net.clone()));
    let (mut b, _cb, _rxb) = device(db.path(), Some(&dek), false, true);
    b.state.device = "pc-b".into();
    b.set_lan(LanEnv::fake(net.clone()));
    let find = |r: &mut Runner, dev: &str| {
        command(r, Op::ClipPeers, Value::Null).unwrap()["peers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["dev"] == dev)
            .cloned()
    };
    wait_until("a 发现 b", || find(&mut a, "pc-b").is_some());
    let p = find(&mut a, "pc-b").unwrap();
    assert_eq!(
        (&p["text"], &p["files"], &p["compat"]),
        (&json!(true), &json!(true), &json!(true))
    );
    assert!(!p["key"].as_str().unwrap().is_empty());

    let mut s = b.settings.clone();
    s.clip.text = false;
    b.handle(Input::Core(ToSync::Settings(s)));
    wait_until("a 得知 b 关了文字", || {
        find(&mut a, "pc-b").is_some_and(|p| p["text"] == false && p["files"] == true)
    });

    let mut future = net.node();
    let mut ann = Announce::new(
        "future",
        1,
        ServiceKind::Clip {
            tag: group_tag(&dek.lan_psk()),
        },
    );
    (ann.proto, ann.min) = (wind_lan::PROTO_VERSION + 1, wind_lan::PROTO_VERSION + 1);
    future.announce(&ann).unwrap();
    wait_until("a 列出不兼容的对端", || {
        find(&mut a, "future").is_some()
    });
    let f = find(&mut a, "future").unwrap();
    assert_eq!(
        (&f["text"], &f["files"], &f["compat"]),
        (&json!(false), &json!(false), &json!(false))
    );
}
