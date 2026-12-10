use super::*;
use std::time::Instant;
use wind_config::Config;
use wind_coordinator::web_host::WebDataHost;
use wind_coordinator::{Coordinator, InputProfile};
use wind_sync::engine::{SyncCtx, sync_once};
use wind_sync::{MemBackend, MemLocal, SyncState, remote};
use wind_sync_host::testing::MemFactory;

fn test_ns() -> wind_sync::scope::Namespace {
    wind_sync::scope::Namespace::new(wind_sync::DeviceClass::Desktop, "g")
}

const WAIT: Duration = Duration::from_secs(15);
const T0: u64 = 1_795_478_400;
const UD: &str = "data/pinyin/user.dict.yaml";

/// 直接拼 [`MobileCore`]（不挂环境变量与默认目录）。⚠️ 目录名带 pid：并行会话共用 temp 时固定名会互删。
fn core(tag: &str) -> (Arc<MobileCore>, PathBuf) {
    let user = std::env::temp_dir().join(format!("wind_mobile_sy_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&user);
    std::fs::create_dir_all(&user).unwrap();
    let (coord, _rx) =
        Coordinator::new_session(Config::default(), None, Some(&user), InputProfile::mobile());
    let core = Arc::new(MobileCore {
        coord,
        warming: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        data_dir: user.clone(),
        auto_spaced: std::sync::atomic::AtomicBool::new(false),
        auto_space: std::sync::atomic::AtomicBool::new(true),
        touch_quick_trigger: std::sync::atomic::AtomicBool::new(false),
        touch_bindings: Default::default(),
    });
    (core, user)
}

fn settings_json() -> String {
    json!({
        "enabled": true,
        "backend": {"type": "webdav", "url": "http://127.0.0.1/dav", "user": "u"},
    })
    .to_string()
}

/// 本地目录放在用户目录之外，与 Android 的 `localRoot` / `userRoot` 布局一致（见 [`MobileSync::with_parts`]）。
fn local_dir(user: &Path) -> PathBuf {
    let mut s = user.as_os_str().to_os_string();
    s.push("_local");
    PathBuf::from(s)
}

/// 删掉测试的用户目录与它的本地目录。
fn cleanup(user: &Path) {
    let _ = std::fs::remove_dir_all(local_dir(user));
    let _ = std::fs::remove_dir_all(user);
}

fn mobile(tag: &str, remote: &MemBackend) -> (Arc<MobileSync>, Arc<MobileCore>, PathBuf) {
    mobile_with(tag, remote, DeviceHint::default())
}

fn mobile_with(
    tag: &str,
    remote: &MemBackend,
    device: DeviceHint,
) -> (Arc<MobileSync>, Arc<MobileCore>, PathBuf) {
    let (core, user) = core(tag);
    let state = local_dir(&user);
    let _ = std::fs::remove_dir_all(&state);
    let sync = MobileSync::with_parts(
        &user,
        &state,
        core.clone(),
        device,
        Box::new(MemFactory(remote.clone())),
        None,
        None,
        None,
    );
    (sync, core, user)
}

fn phase(s: &MobileSync) -> Value {
    serde_json::from_str(&s.status()).unwrap()
}

fn wait(what: &str, s: &MobileSync, f: impl Fn(&Value) -> bool) -> Value {
    let t = Instant::now();
    loop {
        let v = phase(s);
        if f(&v) {
            return v;
        }
        assert!(t.elapsed() < WAIT, "等待「{what}」超时: {v}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// `key` 为 `None` 时在空远端生成同步密钥，否则粘贴该密钥加入。
fn join(s: &MobileSync, key: Option<&str>) {
    s.set_settings(&settings_json()).unwrap();
    s.command("set_secret", r#"{"password":"pw"}"#).unwrap();
    match key {
        None => s.command("create_key", "").unwrap(),
        Some(k) => s
            .command("import_key", &json!({ "key": k }).to_string())
            .unwrap(),
    };
}

/// 跑一轮并等它结束（先见 syncing 或 last_ok 前进）。
fn sync_now(s: &MobileSync) -> Value {
    let before = phase(s)["last_ok"].as_i64();
    s.command("sync_now", "").unwrap();
    wait("同步结束", s, |v| {
        v["phase"] == "idle" && v["last_ok"].as_i64() > before || v["phase"] == "error"
    })
}

/// 模拟另一台桌面设备：用引擎直接上传文件。
struct Desktop {
    local: MemLocal,
    state: SyncState,
    dek: wind_sync::Dek,
    key: String,
}

impl Desktop {
    fn new(remote: &MemBackend) -> Desktop {
        let dek = remote::init_remote(remote).unwrap();
        Desktop {
            local: MemLocal::new(),
            state: SyncState::new("desk0"),
            key: dek.to_key_string(),
            dek,
        }
    }
    fn sync(&mut self, remote: &MemBackend) {
        let mut ctx = SyncCtx::new(T0, test_ns());
        ctx.force = true;
        sync_once(remote, &mut self.local, &mut self.state, &self.dek, &ctx).unwrap();
    }
}

/// 用真核心产出一份带词的用户词库文本（格式与落盘一致）。
fn dict_text_with(word_code: &str, word: &str) -> String {
    let (donor, dir) = core("donor");
    donor.user_word_add("pinyin", word_code, word).unwrap();
    donor.coord.user_store().unwrap().flush_user_data().unwrap();
    let text = std::fs::read_to_string(dir.join(UD)).expect("用户词库应已落盘");
    let _ = std::fs::remove_dir_all(dir);
    text
}

#[test]
fn desktop_dict_reaches_mobile_core_and_config_stays_apart() {
    let remote = MemBackend::new();
    let mut desk = Desktop::new(&remote);
    desk.local.set(UD, &dict_text_with("ni hao", "你好"));
    desk.local.set("config.toml", "[ui]\nfont_size = 99\n");
    desk.sync(&remote);

    let (sync, core, user) = mobile("join", &remote);
    assert_eq!(phase(&sync)["phase"], "disabled");
    join(&sync, Some(&desk.key));
    wait("待确认身份", &sync, |v| v["needs_identity"] == true);
    assert!(!sync.sync_if_due(0), "身份未确认不同步");
    sync.command("confirm_identity", "{}").unwrap();
    wait("确认身份", &sync, |v| {
        v["joined"] == true && v["needs_identity"] == false && v["group"] == v["device"]
    });
    let v = sync_now(&sync);
    assert_eq!(v["phase"], "idle", "{v}");

    let words = core.user_words("pinyin", "", 0, 50);
    assert!(
        words.items.iter().any(|w| w.text == "你好"),
        "桌面上传的词应已进入核心: {words:?}"
    );
    assert!(user.join(UD).is_file());
    assert!(
        !user.join("config.toml").exists(),
        "桌面的 config.toml 不得落到手机"
    );
    sync.shutdown();
    cleanup(&user);
}

/// 设备号由宿主给的名称派生：设备名是全中文时改用型号；同型号两台同库，第二台撞号改用 `<号>-2`。
#[test]
fn same_model_phones_get_readable_ids() {
    let remote = MemBackend::new();
    let hint = || DeviceHint {
        name: "我的手机".into(),
        model: "Google Pixel 8".into(),
        ..Default::default()
    };
    let (a, _ca, ua) = mobile_with("ida", &remote, hint());
    assert_eq!(phase(&a)["device"], "google-pixel-8");
    assert_eq!(phase(&a)["device_name"], "我的手机", "状态带本机显示名");
    join(&a, None);
    let v = wait("a 已加入", &a, |v| v["joined"] == true);
    assert_eq!(v["device"], "google-pixel-8");
    let key: Value = serde_json::from_str(&a.command("export_key", "").unwrap()).unwrap();

    let (b, _cb, ub) = mobile_with("idb", &remote, hint());
    join(&b, key["key"].as_str());
    let v = wait("b 待确认", &b, |v| v["needs_identity"] == true);
    // 同型号：本机号与 A 相同，但不建议恢复为 A（那会顶替 A 的身份）
    assert_eq!(v["device"], "google-pixel-8");
    assert_eq!(v["same_id_default"], "new_device");
    let list: Value = serde_json::from_str(&b.command("list_devices", "").unwrap()).unwrap();
    assert_eq!(list["devices"][0]["is_self"], false);
    b.command("confirm_identity", "{}").unwrap();
    let v = wait("b 确认身份", &b, |v| v["needs_identity"] == false);
    assert_eq!(v["device"], "google-pixel-8-2");

    let list: Value = serde_json::from_str(&a.command("list_devices", "").unwrap()).unwrap();
    let names: Vec<&str> = list["devices"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|d| d["name"].as_str())
        .collect();
    assert_eq!(names, ["我的手机", "我的手机"], "显示名取宿主给的设备名");
    for (s, u) in [(a, ua), (b, ub)] {
        s.shutdown();
        cleanup(&u);
    }
}

/// 手机经配置文本加入：门面的设置副本跟上 Runner 写好的设置文件，确认身份后照常同步。
#[test]
fn import_link_sets_up_a_fresh_phone() {
    let remote = MemBackend::new();
    let (a, _ca, ua) = mobile("lka", &remote);
    join(&a, None);
    wait("a 已加入", &a, |v| v["joined"] == true);
    let rep: Value = serde_json::from_str(&a.command("export_link", "").unwrap()).unwrap();
    let link = rep["link"].as_str().unwrap();

    let (b, _cb, ub) = mobile("lkb", &remote);
    b.command("import_link", &json!({ "link": link }).to_string())
        .unwrap();
    let got: Value = serde_json::from_str(&b.get_settings()).unwrap();
    let want: Value = serde_json::from_str(&settings_json()).unwrap();
    assert_eq!(got["settings"]["backend"], want["backend"]);
    assert_eq!(got["settings"]["enabled"], true);
    assert_eq!(got["has_secret"], true);
    let file = local_dir(&ub)
        .join("sync")
        .join(wind_sync_ipc::SETTINGS_FILE);
    assert_eq!(
        serde_json::to_value(wind_sync_ipc::load_settings_file(&file).unwrap()).unwrap(),
        got["settings"]
    );
    wait("待确认身份", &b, |v| v["needs_identity"] == true);
    b.command("confirm_identity", "{}").unwrap();
    assert_eq!(sync_now(&b)["phase"], "idle");
    for (s, u) in [(a, ua), (b, ub)] {
        s.shutdown();
        cleanup(&u);
    }
}

/// 在 `open` 之前阻塞建后端的工厂：模拟慢网络。
struct Gate(MemBackend, Arc<(Mutex<bool>, std::sync::Condvar)>);

impl BackendFactory for Gate {
    fn build(&self, _: &SyncSettings, _: &str) -> Result<Box<dyn wind_sync::Backend>, String> {
        let (m, cv) = &*self.1;
        let mut open = m.lock().unwrap();
        while !*open {
            open = cv.wait(open).unwrap();
        }
        Ok(Box::new(self.0.clone()))
    }
}

/// 导入等不到回执：回「结果未知」而非失败；Runner 迟些完成后门面的设置副本仍跟上磁盘。
#[test]
fn slow_import_reports_unknown_then_settings_catch_up() {
    let remote = MemBackend::new();
    let (a, _ca, ua) = mobile("slowa", &remote);
    join(&a, None);
    wait("a 已加入", &a, |v| v["joined"] == true);
    let rep: Value = serde_json::from_str(&a.command("export_link", "").unwrap()).unwrap();

    let (core, ub) = core("slowb");
    let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let b = MobileSync::with_parts(
        &ub,
        &local_dir(&ub),
        core,
        DeviceHint::default(),
        Box::new(Gate(remote.clone(), gate.clone())),
        None,
        None,
        None,
    );
    b.import_timeout_ms.store(100, Ordering::Relaxed);
    let e = b
        .command("import_link", &json!({ "link": rep["link"] }).to_string())
        .unwrap_err();
    assert_eq!(e, IMPORT_UNKNOWN);
    let got: Value = serde_json::from_str(&b.get_settings()).unwrap();
    assert_eq!(got["settings"]["enabled"], false);
    {
        let (m, cv) = &*gate;
        *m.lock().unwrap() = true;
        cv.notify_all();
    }
    let t = Instant::now();
    loop {
        let got: Value = serde_json::from_str(&b.get_settings()).unwrap();
        if got["settings"]["enabled"] == true {
            break;
        }
        assert!(t.elapsed() < WAIT, "设置副本没有跟上: {got}");
        std::thread::sleep(Duration::from_millis(10));
    }
    wait("待确认身份", &b, |v| v["needs_identity"] == true);
    for (s, u) in [(a, ua), (b, ub)] {
        s.shutdown();
        cleanup(&u);
    }
}

/// 同步线程被慢网络的命令占着时，在途份数答不上来：回「未知」（None），不能当 0 让宿主提前收会话。
#[test]
fn share_pending_unknown_while_runner_busy() {
    let remote = MemBackend::new();
    let (a, _ca, ua) = mobile("pend_busy_a", &remote);
    join(&a, None);
    wait("a 已加入", &a, |v| v["joined"] == true);
    let rep: Value = serde_json::from_str(&a.command("export_link", "").unwrap()).unwrap();

    let (core, ub) = core("pend_busy_b");
    let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let b = MobileSync::with_parts(
        &ub,
        &local_dir(&ub),
        core,
        DeviceHint::default(),
        Box::new(Gate(remote.clone(), gate.clone())),
        None,
        None,
        None,
    );
    // 空闲、没有引擎：真 0
    assert_eq!(b.clip_share_pending(), Some(0));
    b.import_timeout_ms.store(100, Ordering::Relaxed);
    assert_eq!(
        b.command("import_link", &json!({ "link": rep["link"] }).to_string())
            .unwrap_err(),
        IMPORT_UNKNOWN
    );
    assert_eq!(b.clip_share_pending(), None);
    {
        let (m, cv) = &*gate;
        *m.lock().unwrap() = true;
        cv.notify_all();
    }
    b.shutdown();
    // 同步线程已退出：真 0
    assert_eq!(b.clip_share_pending(), Some(0));
    a.shutdown();
    cleanup(&ua);
    cleanup(&ub);
}

/// 导入进行中拒绝改设置与改配置的命令（`LINK_IMPORT_BUSY`），结束后恢复。
#[test]
fn settings_changes_are_refused_while_importing() {
    let remote = MemBackend::new();
    let (a, _ca, ua) = mobile("busya", &remote);
    join(&a, None);
    wait("a 已加入", &a, |v| v["joined"] == true);
    let rep: Value = serde_json::from_str(&a.command("export_link", "").unwrap()).unwrap();

    let (core, ub) = core("busyb");
    let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let b = MobileSync::with_parts(
        &ub,
        &local_dir(&ub),
        core,
        DeviceHint::default(),
        Box::new(Gate(remote.clone(), gate.clone())),
        None,
        None,
        None,
    );
    let call = {
        let b = b.clone();
        let link = rep["link"].as_str().unwrap().to_string();
        std::thread::spawn(move || b.command("import_link", &json!({ "link": link }).to_string()))
    };
    let t = Instant::now();
    while lock(&b.shared.exclusive).is_empty() {
        assert!(t.elapsed() < WAIT);
        std::thread::sleep(Duration::from_millis(5));
    }
    let busy = wind_sync_ipc::LINK_IMPORT_BUSY;
    assert_eq!(b.set_settings(&settings_json()).unwrap_err(), busy);
    for op in ["set_secret", "import_link", "confirm_identity"] {
        assert_eq!(b.command(op, "{}").unwrap_err(), busy, "{op}");
    }
    {
        let (m, cv) = &*gate;
        *m.lock().unwrap() = true;
        cv.notify_all();
    }
    call.join().unwrap().unwrap();
    assert!(lock(&b.shared.exclusive).is_empty());
    let mut s: Value = serde_json::from_str(&b.get_settings()).unwrap();
    s["settings"]["interval_min"] = 30.into();
    b.set_settings(&s["settings"].to_string()).unwrap();
    for (s, u) in [(a, ua), (b, ub)] {
        s.shutdown();
        cleanup(&u);
    }
}

#[test]
fn mobile_config_is_not_applied_on_desktop() {
    let remote = MemBackend::new();
    let mut desk = Desktop::new(&remote);
    desk.sync(&remote);
    let (sync, _core, user) = mobile("cfg", &remote);
    std::fs::write(user.join("config.toml"), "[ui]\nfont_size = 7\n").unwrap();
    join(&sync, Some(&desk.key));
    sync.command("confirm_identity", "{}").unwrap();
    sync_now(&sync);
    desk.sync(&remote);
    assert!(desk.local.text("config.toml").is_none());
    assert!(
        !desk.state.files.contains_key("mobile/config.toml"),
        "别的类别的条目不进本机状态"
    );
    sync.shutdown();
    cleanup(&user);
}

#[test]
fn sync_if_due_respects_interval_and_configuration() {
    let remote = MemBackend::new();
    let (sync, _core, user) = mobile("due", &remote);
    assert!(!sync.sync_if_due(0), "未启用不同步");
    join(&sync, None);
    let v = sync_now(&sync);
    let last = v["last_ok"].as_i64().unwrap();
    assert!(!sync.sync_if_due(600), "刚成功过，间隔未到");
    let started = sync.sync_if_due(0);
    assert!(started, "间隔为 0 应起一轮");
    wait("第二轮结束", &sync, |v| {
        v["phase"] == "idle" && v["last_ok"].as_i64().unwrap() >= last
    });
    assert!(!sync.sync_if_due(600), "刚尝试过，间隔未到");
    sync.shutdown();
    assert!(!sync.sync_if_due(0), "关闭后不再起");
    assert!(sync.command("sync_now", "").is_err());
    cleanup(&user);
}

#[test]
fn settings_round_trip_and_validation() {
    let remote = MemBackend::new();
    let (sync, _core, user) = mobile("set", &remote);
    assert!(
        sync.set_settings(r#"{"enabled": true}"#).is_err(),
        "启用须有后端"
    );
    sync.set_settings(&settings_json()).unwrap();
    let got: Value = serde_json::from_str(&sync.get_settings()).unwrap();
    assert_eq!(got["settings"]["enabled"], true);
    assert_eq!(got["has_secret"], false);
    assert!(local_dir(&user).join("sync/settings.toml").is_file());
    assert!(sync.command("nope", "").is_err());
    sync.shutdown();
    cleanup(&user);
}

/// 粘贴密钥加入后不自动确认身份，确认前不同步；不能恢复为桌面设备。
#[test]
fn joined_mobile_waits_for_identity_and_cannot_claim_desktop() {
    let remote = MemBackend::new();
    let mut desk = Desktop::new(&remote);
    desk.sync(&remote);
    let (sync, _core, user) = mobile("idn", &remote);
    sync.set_settings(&settings_json()).unwrap();
    sync.command("set_secret", r#"{"password":"pw"}"#).unwrap();
    sync.command("import_key", &json!({ "key": desk.key }).to_string())
        .unwrap();
    wait("未确认", &sync, |v| v["needs_identity"] == true);
    assert!(!sync.sync_if_due(0));
    let desk_info = wind_sync::devices::DeviceInfo {
        name: "台式机".into(),
        platform: "linux".into(),
        app_version: String::new(),
        caps: Vec::new(),
        last_seen: 0,
        group: "desk0".into(),
        group_name: String::new(),
        group_name_at: 0,
        level: 1,
    };
    wind_sync::devices::put_device_info(&remote, &desk.dek.devinfo_key(), "desk0", &desk_info)
        .unwrap();
    let e = sync
        .command("claim_device", &json!({ "dev": "desk0" }).to_string())
        .unwrap_err();
    assert!(e.contains("不是同一类设备"), "{e}");
    sync.command("confirm_identity", "{}").unwrap();
    wait("已确认", &sync, |v| v["needs_identity"] == false);
    assert!(sync.sync_if_due(0));
    sync.shutdown();
    cleanup(&user);
}

/// 手机没有软键盘文件重载路径与扩展：这几个请求是成功的空操作（同步写入扩展 / 软键盘文件时会发）。
#[test]
fn desktop_only_reload_requests_are_noops_on_mobile() {
    let (core, user) = core("noop");
    let link = InProcLink {
        core,
        shared: Arc::new(Shared::default()),
    };
    for m in [
        "softkeyboard.reload",
        "extensions.suspend",
        "extensions.resume",
    ] {
        assert!(link.request(m, json!({ "ids": ["k"] })).is_ok(), "{m}");
    }
    cleanup(&user);
}

/// 认领另一台设备时同步进程发 `stats.replaceMonths`：本机统计换成给定月表，累计随之重算。
#[test]
fn replace_months_request_swaps_stats() {
    let (core, user) = core("stats_replace");
    let link = InProcLink {
        core: core.clone(),
        shared: Arc::new(Shared::default()),
    };
    let months =
        json!({ "months": { "2020-01": "version = 1\n[days.\"2020-01-05\"]\nchinese = 7\n" } });
    assert_eq!(
        link.request("stats.replaceMonths", months).unwrap()["written"],
        1
    );
    assert_eq!(core.stats_summary().unwrap().total_chars, 7);
    assert!(
        link.request("stats.replaceMonths", json!({ "months": { "2020-1": "" } }))
            .is_err()
    );
    cleanup(&user);
}

/// Runner 已结束的轮次数（状态帧里有，门面 JSON 不透出）。
fn rounds(s: &MobileSync) -> u64 {
    lock(&s.shared.status).round
}

/// 等 `before` 之后的一轮结束。
fn wait_round_after(s: &MobileSync, before: u64) {
    let t = Instant::now();
    while rounds(s) <= before || phase(s)["phase"] == "syncing" {
        assert!(t.elapsed() < WAIT, "等待一轮结束超时: {}", s.status());
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// 手动立即同步一轮并等它结束。
fn manual_round(s: &MobileSync) {
    let before = rounds(s);
    s.command("sync_now", "").unwrap();
    wait_round_after(s, before);
}

fn record(core: &MobileCore, n: u32) {
    let store = core.coord.user_store().unwrap();
    for _ in 0..n {
        store.record_freq("pinyin", "ni", "你").unwrap();
    }
    store.flush_user_data().unwrap();
}

fn freq(core: &MobileCore) -> u32 {
    let store = core.coord.user_store().unwrap();
    store
        .get_freq("pinyin", "ni", "你")
        .unwrap()
        .map_or(0, |r| r.count)
}

/// 两台手机同库：学习数据经同步到达对方并计数相加，且进入核心内存（`data.beginEdit/endEdit` 对学习文件可用）。
/// 键盘弹出触发的一轮（`sync_if_due`）不强制：30 分钟内不再交换学习数据，手动立即同步仍交换。
#[test]
fn learned_data_syncs_between_phones_and_popup_round_is_not_forced() {
    let remote = MemBackend::new();
    let (a, core_a, user_a) = mobile("lrn_a", &remote);
    join(&a, None);
    record(&core_a, 3);
    manual_round(&a);
    let key: Value = serde_json::from_str(&a.command("export_key", "").unwrap()).unwrap();
    let key = key["key"].as_str().unwrap().to_string();

    let (b, core_b, user_b) = mobile("lrn_b", &remote);
    join(&b, Some(&key));
    b.command("confirm_identity", "{}").unwrap();
    wait("b 已确认", &b, |v| v["needs_identity"] == false);
    record(&core_b, 2);
    manual_round(&b);
    assert_eq!(freq(&core_b), 5, "{}", b.status());
    manual_round(&a);
    assert_eq!(freq(&core_a), 5, "{}", a.status());

    record(&core_a, 1);
    let before = rounds(&a);
    assert!(a.sync_if_due(0));
    wait_round_after(&a, before);
    manual_round(&b);
    assert_eq!(freq(&core_b), 5, "弹出触发的一轮不该提前交换学习数据");

    manual_round(&a);
    manual_round(&b);
    assert_eq!(freq(&core_b), 6, "手动立即同步强制交换");
    // 引擎状态与同步私有状态都不该当用户文件互传：两机首次配对也不出冲突副本
    for s in [&a, &b] {
        assert_eq!(phase(s)["conflicts"], 0, "{}", s.status());
    }

    a.shutdown();
    b.shutdown();
    cleanup(&user_a);
    cleanup(&user_b);
}

/// 门面状态与桌面 `sync.status` 同形：已移除设备、空间占用与统计中/失败原因都透出，空时省略。
#[test]
fn status_carries_removed_devices_and_usage() {
    let remote = MemBackend::new();
    let (sync, _core, user) = mobile("st_usage", &remote);
    let v = phase(&sync);
    for k in ["removed_with_data", "usage", "usage_busy", "usage_error"] {
        assert!(v.get(k).is_none(), "空时省略 {k}: {v}");
    }
    // 先停 Runner，免得它的状态帧覆盖下面手填的状态
    sync.shutdown();
    {
        let mut st = lock(&sync.shared.status);
        st.removed_with_data = vec!["old".into()];
        st.usage = Some(wind_sync_ipc::Usage {
            total: 42,
            ..Default::default()
        });
        st.usage_busy = true;
        st.usage_error = Some("断网".into());
    }
    let v = phase(&sync);
    assert_eq!(v["removed_with_data"], json!(["old"]));
    assert_eq!(v["usage"]["total"], 42);
    assert_eq!(v["usage_busy"], true);
    assert_eq!(v["usage_error"], "断网");
    assert_eq!(v["phase"], "disabled");
    cleanup(&user);
}

/// 按设备看统计：设备列表即有他机统计的设备号；`all`/`self`/设备号三种口径，未知设备报错；原接口即 `all`。
#[test]
fn stats_by_device() {
    let (core, user) = core("stats_dev");
    let store = core.coord.user_store().unwrap().clone();
    assert!(core.stats_devices().is_empty());
    store
        .put_daily_stat(
            "2020-01-05",
            &wind_store::stats::DailyStats {
                chinese: 7,
                ..Default::default()
            },
        )
        .unwrap();
    let d = store.stats_dir().join("devices/phone");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(
        d.join("2020-01.toml"),
        "version = 1\n[days.\"2020-01-05\"]\nchinese = 3\n",
    )
    .unwrap();
    assert_eq!(core.stats_devices(), ["phone"]);
    let total = |dev: &str| {
        core.stats_summary_for(dev)
            .unwrap()
            .map(|s| s.total_chars)
            .unwrap()
    };
    assert_eq!(total("phone"), 3);
    assert_eq!(total("all"), core.stats_summary().unwrap().total_chars);
    assert!(core.stats_summary_for("tablet").is_err());
    let day = |dev: &str| {
        core.stats_daily_for("2020-01-05", "2020-01-05", dev)
            .unwrap()[0]
            .total
    };
    assert_eq!(day("phone"), 3);
    assert_eq!(
        day("all"),
        core.stats_daily("2020-01-05", "2020-01-05")[0].total
    );
    assert!(
        core.stats_daily_for("2020-01-05", "2020-01-05", "tablet")
            .is_err()
    );
    cleanup(&user);
}

/// 撞号停止时状态是 `error`，`sync_if_due` 的阶段闸门会放行；弹出触发的 auto 不得解除这个停止态、也不起轮。
#[test]
fn popup_sync_does_not_clear_device_id_conflict() {
    let remote = MemBackend::new();
    let (sync, _core, user) = mobile("halt", &remote);
    join(&sync, None);
    manual_round(&sync);
    let dev = phase(&sync)["device"].as_str().unwrap().to_string();
    let key: Value = serde_json::from_str(&sync.command("export_key", "").unwrap()).unwrap();
    let dek = wind_sync::Dek::from_key_string(key["key"].as_str().unwrap()).unwrap();
    // 另一处用同一个设备号连写两代清单，本机的清单链就接不上了
    let mut other = SyncState::new(&dev);
    let ns = wind_sync::scope::Namespace::new(wind_sync::DeviceClass::Mobile, &dev);
    for _ in 0..2 {
        let mut ctx = SyncCtx::new(T0, ns.clone());
        ctx.force = true;
        sync_once(&remote, &mut MemLocal::new(), &mut other, &dek, &ctx).unwrap();
    }
    manual_round(&sync);
    let v = phase(&sync);
    assert_eq!(v["phase"], "error", "{v}");
    let before = rounds(&sync);
    assert!(sync.sync_if_due(0), "阶段闸门放行，交给 Runner 判停止态");
    // 命令按序处理：这条回来时 auto 已处理完
    sync.command("export_key", "").unwrap();
    assert_eq!(phase(&sync)["phase"], "error", "停止态下 auto 不起轮");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(rounds(&sync), before, "停止态下 auto 不起轮");
    assert_eq!(phase(&sync)["last_error"], v["last_error"]);
    sync.shutdown();
    cleanup(&user);
}

/// 清除同步配置：设置副本回到默认，密码、密钥与同步状态都删掉（学习数据基线留着），用户文件留着；关闭后也不写回设备号。
#[test]
fn clear_config_returns_to_unconfigured() {
    let remote = MemBackend::new();
    let (s, _core, user) = mobile("clear", &remote);
    join(&s, None);
    wait("已加入", &s, |v| v["joined"] == true);
    std::fs::write(user.join("config.toml"), "[ui]\nfont_size = 7\n").unwrap();
    sync_now(&s);
    let sync_dir = local_dir(&user).join("sync");
    assert!(sync_dir.join("state.json").exists());

    assert!(s.command("clear_config", "{}").is_err(), "缺确认");
    let rep: Value =
        serde_json::from_str(&s.command("clear_config", r#"{"confirm":true}"#).unwrap()).unwrap();
    assert_eq!(rep, json!({ "ok": true }));

    let got: Value = serde_json::from_str(&s.get_settings()).unwrap();
    assert_eq!(got["settings"], json!(SyncSettings::default()));
    let v = phase(&s);
    assert_eq!(
        (&v["enabled"], &v["has_secret"], &v["joined"]),
        (&json!(false), &json!(false), &json!(false))
    );
    let left: Vec<String> = std::fs::read_dir(&sync_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        left.iter().all(|n| n == "learn"),
        "只留学习数据基线: {left:?}"
    );
    assert!(user.join("config.toml").exists());
    s.shutdown();
    assert!(!sync_dir.join("state.json").exists());
    cleanup(&user);
}

/// 清除进行中一律拒绝（含只读命令与改设置）；导入进行中只放行只读命令。
#[test]
fn busy_reason_while_clearing_or_importing() {
    let clearing = HashMap::from([(1, Op::ClearConfig)]);
    for op in [None, Some(Op::ExportKey), Some(Op::ImportLink)] {
        assert_eq!(busy_reason(&clearing, op), Some(CLEAR_BUSY), "{op:?}");
    }
    let importing = HashMap::from([(1, Op::ImportLink)]);
    assert_eq!(busy_reason(&importing, Some(Op::ExportKey)), None);
    for op in [None, Some(Op::ClearConfig), Some(Op::SetSecret)] {
        assert_eq!(
            busy_reason(&importing, op),
            Some(LINK_IMPORT_BUSY),
            "{op:?}"
        );
    }
    assert_eq!(busy_reason(&HashMap::new(), Some(Op::ClearConfig)), None);
}

/// 降级打开：设置文件是更新版本的存储类型。只改间隔被拒、文件不动，状态不报已加入；换成认识的存储可以。
#[test]
fn unknown_backend_settings_are_kept_until_reconfigured() {
    let (core, user) = core("unknown");
    let state = local_dir(&user);
    let _ = std::fs::remove_dir_all(&state);
    let file = state.join("sync/settings.toml");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let text = "enabled = false\ninterval_min = 15\n[backend]\ntype = \"future_cloud\"\n";
    std::fs::write(&file, text).unwrap();
    let sync = MobileSync::with_parts(
        &user,
        &state,
        core,
        DeviceHint::default(),
        Box::new(MemFactory(MemBackend::new())),
        None,
        None,
        None,
    );
    let got: Value = serde_json::from_str(&sync.get_settings()).unwrap();
    assert_eq!(got["settings"]["backend"]["type"], "unknown");
    let err = sync
        .set_settings(&json!({ "enabled": false, "interval_min": 30 }).to_string())
        .unwrap_err();
    assert_eq!(err, wind_sync_ipc::BACKEND_UNKNOWN);
    let err = sync.set_settings(&got["settings"].to_string()).unwrap_err();
    assert_eq!(err, wind_sync_ipc::BACKEND_UNKNOWN);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    assert_eq!(phase(&sync)["joined"], false);
    sync.set_settings(&settings_json()).unwrap();
    assert!(std::fs::read_to_string(&file).unwrap().contains("webdav"));
    sync.shutdown();
    cleanup(&user);
}

#[path = "sync_clip_tests.rs"]
mod clip;
