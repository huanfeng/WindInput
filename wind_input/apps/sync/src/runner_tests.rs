use super::*;
use crate::secrets::{FileSecretStore, Secrets};
use crate::testing::{FakeCore, MemFactory};
use wind_sync::MemBackend;
use wind_sync::backend::{BackendError, ObjMeta};

const TEST_URL: &str = "http://127.0.0.1/x";

fn test_target(url: &str) -> Target {
    Target::Webdav {
        url: url.into(),
        user: "u".into(),
    }
}

fn runner_with(
    dir: &std::path::Path,
    factory: Box<dyn BackendFactory>,
    dek: Option<Dek>,
    device_name: &str,
) -> (Runner, Receiver<Input>) {
    runner_at(dir, factory, dek, device_name, TEST_URL, TEST_URL)
}

/// `saved_url`：保存凭据时的存储地址；`url`：本次启动的设置里的存储地址。
fn runner_at(
    dir: &std::path::Path,
    factory: Box<dyn BackendFactory>,
    dek: Option<Dek>,
    device_name: &str,
    saved_url: &str,
    url: &str,
) -> (Runner, Receiver<Input>) {
    std::fs::create_dir_all(dir.join("user")).unwrap();
    let state_dir = dir.join("state");
    let store = FileSecretStore::new(state_dir.join(crate::secrets::FILE_NAME));
    let dek_set = dek.is_some();
    Secrets {
        dek: dek.map(|d| d.to_base64()),
        password: Some("pw".into()),
        backend_id: backend_fingerprint(Some(&test_target(saved_url))),
        dek_backend_id: dek_set
            .then(|| backend_fingerprint(Some(&test_target(saved_url))))
            .flatten(),
        key_shared: dek_set,
    }
    .save(&store)
    .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let cfg = Config {
        userdata_dir: dir.join("user"),
        secrets: Box::new(store),
        state_dir,
        settings: SyncSettings {
            enabled: true,
            backend: Some(test_target(url)),
            device_name: device_name.into(),
            ..Default::default()
        },
        link: Arc::new(FakeCore::default()),
        factory,
        timing: Timing::default(),
        watch: false,
        class: DeviceClass::Desktop,
        portable: false,
        device_hint: DeviceHint::default(),
        settings_file: dir.join("state").join(wind_sync_ipc::SETTINGS_FILE),
        on_demand: false,
        api_base: String::new(),
    };
    (Runner::new(cfg, tx), rx)
}

fn runner(dir: &std::path::Path) -> (Runner, Receiver<Input>) {
    runner_with(
        dir,
        Box::new(MemFactory(MemBackend::new())),
        Some(Dek::generate()),
        "",
    )
}

fn retired(r: &Runner) -> Vec<&str> {
    r.state.retired_ids.iter().map(|x| x.id.as_str()).collect()
}

fn wait_round(rx: &Receiver<Input>) -> Box<Round> {
    loop {
        if let Input::RoundDone(x) = rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            return x;
        }
    }
}

/// 跑完整一轮（起工作线程、等结果、收尾）。
fn round(r: &mut Runner, rx: &Receiver<Input>) {
    r.start_round();
    let x = wait_round(rx);
    r.finish_round(*x);
}

/// 回声记录在下一轮扫描之后清掉，本轮重新写过的保留。
#[test]
fn echo_entries_from_earlier_rounds_are_dropped_after_the_next_scan() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, rx) = runner(d.path());
    lock(&r.echo).insert("config.toml".into(), "h1".into());
    r.start_round();
    let round = wait_round(&rx);
    // 工作线程里改写了的条目（模拟本轮写入）不得被清
    lock(&r.echo).insert("themes/t/a.toml".into(), "h2".into());
    r.finish_round(*round);
    let e = lock(&r.echo);
    assert!(!e.contains_key("config.toml"), "旧条目应被清: {e:?}");
    assert_eq!(e.get("themes/t/a.toml").map(String::as_str), Some("h2"));
}

fn info_at(t: u64) -> DeviceInfo {
    local_info(
        &SyncSettings::default(),
        &DeviceHint::default(),
        &SyncState::new("pc"),
        t,
    )
}

/// 设备信息：没写过必写；同一整点小时内不重写；跨小时才刷新；改名随时写。
#[test]
fn device_info_refresh_rules() {
    let h0 = 500_000 * INFO_REFRESH_SECS;
    let written = info_at(h0 + 100);
    assert!(info_stale(None, &info_at(h0), true));
    assert!(!info_stale(
        Some(&written),
        &info_at(h0 + INFO_REFRESH_SECS - 101),
        true
    ));
    assert!(info_stale(
        Some(&written),
        &info_at(h0 + INFO_REFRESH_SECS),
        true
    ));
    assert!(!info_stale(
        Some(&written),
        &info_at(h0 + 50 * INFO_REFRESH_SECS),
        false
    ));
    let mut renamed = info_at(h0 + 200);
    renamed.name = "别名".into();
    assert!(info_stale(Some(&written), &renamed, false));
    let mut caps = info_at(h0 + 200);
    caps.caps.push("clip".into());
    assert!(info_stale(Some(&written), &caps, false));
}

/// 名册条目带上本机的组号与组名。
#[test]
fn device_info_carries_group() {
    let mut st = SyncState::new("pc");
    st.group = "home".into();
    st.group_name = "家".into();
    st.group_name_at = 7;
    let i = local_info(&SyncSettings::default(), &DeviceHint::default(), &st, 1);
    assert_eq!(
        (i.group.as_str(), i.group_name.as_str(), i.group_name_at),
        ("home", "家", 7)
    );
    // 组号为空时按单机组（= 设备号）
    let i = local_info(
        &SyncSettings::default(),
        &DeviceHint::default(),
        &SyncState::new("pc"),
        1,
    );
    assert_eq!(i.group, "pc");
}

fn runner_hinted(dir: &std::path::Path, name: &str, hint: DeviceHint) -> Runner {
    fresh_runner(dir, name, hint, Box::new(MemFactory(MemBackend::new()))).0
}

/// 没配置过同步的设备（无存储设置、无机密）。
fn fresh_runner(
    dir: &std::path::Path,
    name: &str,
    hint: DeviceHint,
    factory: Box<dyn BackendFactory>,
) -> (Runner, Receiver<Input>) {
    std::fs::create_dir_all(dir.join("user")).unwrap();
    let state_dir = dir.join("state");
    let (tx, rx) = std::sync::mpsc::channel();
    let cfg = Config {
        userdata_dir: dir.join("user"),
        secrets: Box::new(FileSecretStore::new(
            state_dir.join(crate::secrets::FILE_NAME),
        )),
        settings_file: state_dir.join(wind_sync_ipc::SETTINGS_FILE),
        state_dir,
        settings: SyncSettings {
            device_name: name.into(),
            ..Default::default()
        },
        link: Arc::new(FakeCore::default()),
        factory,
        timing: Timing::default(),
        watch: false,
        class: DeviceClass::Mobile,
        portable: false,
        device_hint: hint,
        on_demand: true,
        api_base: String::new(),
    };
    (Runner::new(cfg, tx), rx)
}

/// 新设备的号：型号优先，派生不出再用显示名（设置里的名字、宿主给的设备名）；都不行才随机。
/// 显示名：设置里的名字、设备名、型号依次取。已有状态的设备不改号。
#[test]
fn default_id_and_name_come_from_host_hint() {
    let hint = |name: &str, model: &str| DeviceHint {
        name: name.into(),
        model: model.into(),
        ..Default::default()
    };
    use IdSource::*;
    let cases = [
        (
            "",
            hint("Pixel 8 Pro", "Google Pixel 8 Pro"),
            "google-pixel-8",
            "Pixel 8 Pro",
            Model,
        ),
        (
            "",
            hint("我的手机", "Xiaomi 14"),
            "xiaomi-14",
            "我的手机",
            Model,
        ),
        ("", hint("", "Xiaomi 14"), "xiaomi-14", "Xiaomi 14", Model),
        (
            "work",
            hint("Tom's phone", "Xiaomi 14"),
            "xiaomi-14",
            "work",
            Model,
        ),
        (
            "",
            hint("Tom's phone", "小米"),
            "tom-s-phone",
            "Tom's phone",
            DeviceName,
        ),
        ("work", hint("Tom's phone", "小米"), "work", "work", Name),
        ("work", DeviceHint::default(), "work", "work", Name),
    ];
    for (name, h, id, shown, source) in cases {
        let d = tempfile::tempdir().unwrap();
        let r = runner_hinted(d.path(), name, h);
        assert_eq!(r.state.device, id);
        assert_eq!(display_name(&r.settings, &r.cfg.device_hint), shown);
        assert_eq!(r.status().device_name, shown);
        assert_eq!(r.state.id_source, source, "{id}");
        // 只有同步设置里起的名字（或非默认主机名）派生的号，同号才建议恢复
        let want = if source == Name {
            "restore"
        } else {
            "new_device"
        };
        assert_eq!(r.status().same_id_default, want, "{id}");
    }
    // 型号、设置名、设备名都派生不出时才轮到主机名、再不行才随机；主机名由运行机器决定，
    // 所以随机这一支走注入主机名的纯函数钉，不经 runner_hinted。
    let (id, source) =
        default_device_id_with_host(&SyncSettings::default(), &hint("小米", "小米"), false, None);
    assert_eq!(id.len(), 4, "派生不出时随机");
    assert_eq!(source, Random);
    let d = tempfile::tempdir().unwrap();
    let r = runner_hinted(d.path(), "", hint("小米", "小米"));
    r.save_state();
    let again = runner_hinted(d.path(), "", hint("Pixel", "Pixel"));
    assert_eq!(again.state.device, r.state.device, "已有状态不改号");
}

/// 已有同步库的远端与它的同步密钥。
fn initialized_remote() -> (MemBackend, String) {
    let mem = MemBackend::new();
    let key = remote::init_remote(&mem).unwrap().to_key_string();
    (mem, key)
}

/// 用同步密钥加入已有远端后不同步，确认身份后才发布清单。
#[test]
fn joined_device_does_not_sync_until_identity_confirmed() {
    let d = tempfile::tempdir().unwrap();
    let (mem, key) = initialized_remote();
    let (mut r, rx) = runner_with(d.path(), Box::new(MemFactory(mem.clone())), None, "pc");
    r.command(Op::ImportKey, &json!({"key": key})).unwrap();
    let st = r.status();
    assert!(st.needs_identity, "{st:?}");
    assert_eq!(st.device, "pc");
    let e = r.command(Op::SyncNow, &Value::Null).unwrap_err();
    assert!(e.contains("请先确认本机身份"), "{e}");
    assert!(r.next_wake(Instant::now()).is_none(), "未确认不自动调度");
    assert!(mem.keys(&manifest::device_dir_prefix("pc")).is_empty());

    let rep = r.command(Op::ConfirmIdentity, &Value::Null).unwrap();
    assert_eq!(rep["device"], "pc");
    let st = r.status();
    assert!(!st.needs_identity);
    assert_eq!(st.group, "pc");
    r.command(Op::SyncNow, &Value::Null).unwrap();
    round(&mut r, &rx);
    assert!(mem.raw_get(&manifest::manifest_key("pc", 1)).is_some());
}

/// 确认身份时号已被别的设备占用：取首个空闲的带序号的号，且不把别人的号当旧号删除。
#[test]
fn confirm_identity_picks_a_free_suffix_when_id_is_taken() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let dek = remote::init_remote(&mem).unwrap();
    for id in ["pc", "pc-2"] {
        put_device_info(
            &mem,
            &dek.devinfo_key(),
            id,
            &local_info(
                &SyncSettings::default(),
                &DeviceHint::default(),
                &SyncState::new(id),
                1,
            ),
        )
        .unwrap();
    }
    let (mut r, _rx) = runner_with(d.path(), Box::new(MemFactory(mem.clone())), None, "pc");
    r.command(Op::ImportKey, &json!({"key": dek.to_key_string()}))
        .unwrap();
    let rep = r.command(Op::ConfirmIdentity, &Value::Null).unwrap();
    assert_eq!(rep["device"], "pc-3");
    assert_eq!(r.status().device, "pc-3");
    assert_eq!(r.status().group, "pc-3");
    assert!(r.state.retired_ids.is_empty(), "{:?}", r.state.retired_ids);
}

/// 内存后端，可让某个键片段下的删除失败。
#[derive(Clone)]
struct Flaky {
    inner: MemBackend,
    fail_delete: Arc<Mutex<Option<String>>>,
}

impl Backend for Flaky {
    fn list(&self, prefix: &str) -> Result<Vec<ObjMeta>, BackendError> {
        self.inner.list(prefix)
    }
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, BackendError> {
        self.inner.get(key)
    }
    fn put(&self, key: &str, bytes: &[u8]) -> Result<(), BackendError> {
        self.inner.put(key, bytes)
    }
    fn delete(&self, key: &str) -> Result<(), BackendError> {
        if let Some(f) = lock(&self.fail_delete).as_deref()
            && key.contains(f)
        {
            return Err(BackendError::Transient("删除失败（桩）".into()));
        }
        self.inner.delete(key)
    }
}

struct FlakyFactory(Flaky);

impl BackendFactory for FlakyFactory {
    fn build(&self, _: &SyncSettings, _: &str) -> Result<Box<dyn Backend>, String> {
        Ok(Box::new(self.0.clone()))
    }
}

/// 改号后的一轮删掉远端旧号目录；删除失败则旧号留在待删列表，下一轮再删。
#[test]
fn renamed_device_removes_old_id_after_a_round_and_retries_on_failure() {
    let d = tempfile::tempdir().unwrap();
    let flaky = Flaky {
        inner: MemBackend::new(),
        fail_delete: Arc::new(Mutex::new(None)),
    };
    let mem = flaky.inner.clone();
    let (mut r, rx) = runner_with(d.path(), Box::new(FlakyFactory(flaky.clone())), None, "pc");
    let rep = r.command(Op::CreateKey, &Value::Null).unwrap();
    assert!(rep["key"].as_str().is_some_and(|k| k.len() == 64));
    std::fs::write(d.path().join("user/config.toml"), "a = 1\n").unwrap();
    round(&mut r, &rx);
    assert!(mem.raw_get(&manifest::manifest_key("pc", 1)).is_some());

    *lock(&flaky.fail_delete) = Some("/devices/pc/".into());
    r.command(Op::RenameDevice, &json!({"id": "home"})).unwrap();
    assert_eq!(r.status().device, "home");
    round(&mut r, &rx);
    assert_eq!(retired(&r), ["pc"]);
    assert!(!mem.keys(&manifest::device_dir_prefix("pc")).is_empty());
    assert!(mem.raw_get(&manifest::manifest_key("home", 1)).is_some());

    *lock(&flaky.fail_delete) = None;
    round(&mut r, &rx);
    assert!(r.state.retired_ids.is_empty());
    assert!(mem.keys(&manifest::device_dir_prefix("pc")).is_empty());
}

/// 撞号停止显示为错误态；改号后解除，且不删除与别人共用的旧号。
#[test]
fn device_id_conflict_is_an_error_until_renamed() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let (mut r, _rx) = runner_with(d.path(), Box::new(MemFactory(mem)), None, "pc");
    r.command(Op::CreateKey, &Value::Null).unwrap();
    let msg = sync_error(&SyncError::DeviceIdConflict("pc".into()));
    r.state.retry.halted = Some(msg.clone());
    r.state.retry.last_error = Some(msg.clone());
    let st = r.status();
    assert_eq!(st.phase, "error");
    assert_eq!(st.last_error.as_deref(), Some(msg.as_str()));
    assert!(r.next_wake(Instant::now()).is_none());

    r.command(Op::RenameDevice, &json!({"id": "pc-b"})).unwrap();
    assert!(r.state.retry.halted.is_none());
    assert!(r.next_wake(Instant::now()).is_some());
    assert!(r.state.retired_ids.is_empty(), "旧号仍属另一台设备");
}

/// 重新导入本机已持有的同步密钥不会让身份回到未确认。
#[test]
fn reimporting_the_held_key_keeps_identity() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = runner_with(
        d.path(),
        Box::new(MemFactory(MemBackend::new())),
        None,
        "pc",
    );
    r.command(Op::CreateKey, &Value::Null).unwrap();
    let key = r.command(Op::ExportKey, &Value::Null).unwrap()["key"]
        .as_str()
        .unwrap()
        .to_string();
    r.command(Op::ImportKey, &json!({"key": key})).unwrap();
    assert!(!r.status().needs_identity);
    assert_eq!(r.status().device, "pc");
    // 已确认时再确认是空操作，不改组
    r.state.group = "home".into();
    let rep = r.command(Op::ConfirmIdentity, &Value::Null).unwrap();
    assert_eq!(
        (&rep["device"], &rep["group"]),
        (&json!("pc"), &json!("home"))
    );
}

/// 已确认身份的设备认领别的号后，原号在下一轮从远端删除。
#[test]
fn claiming_another_id_retires_the_previous_one() {
    let mem = MemBackend::new();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut a, rxa) = runner_with(da.path(), Box::new(MemFactory(mem.clone())), None, "pc");
    a.command(Op::CreateKey, &Value::Null).unwrap();
    round(&mut a, &rxa);
    let (mut b, rxb) = runner_with(db.path(), Box::new(MemFactory(mem.clone())), None, "lap");
    let key = a.dek().unwrap().to_key_string();
    b.command(Op::ImportKey, &json!({"key": key})).unwrap();
    b.command(Op::ConfirmIdentity, &Value::Null).unwrap();
    round(&mut b, &rxb);
    assert!(!mem.keys(&manifest::device_dir_prefix("lap")).is_empty());

    b.command(Op::ClaimDevice, &json!({"dev": "pc"})).unwrap();
    assert_eq!(retired(&b), ["lap"]);
    round(&mut b, &rxb);
    assert!(mem.keys(&manifest::device_dir_prefix("lap")).is_empty());
}

fn assert_needs_identity(r: &mut Runner) {
    assert!(r.status().needs_identity, "{:?}", r.status());
    let e = r.command(Op::SyncNow, &Value::Null).unwrap_err();
    assert!(e.contains("请先确认本机身份"), "{e}");
}

/// 新设备粘贴同步密钥加入：按加入处理，须先确认身份。
#[test]
fn importing_key_on_a_new_device_needs_identity() {
    let d = tempfile::tempdir().unwrap();
    let (mem, key) = initialized_remote();
    let (mut r, _rx) = runner_with(d.path(), Box::new(MemFactory(mem)), None, "pc");
    r.command(Op::ImportKey, &json!({"key": key})).unwrap();
    assert_needs_identity(&mut r);
}

/// 未确认身份时再次粘贴同一密钥不会顺带确认身份。
#[test]
fn reimporting_key_while_unconfirmed_keeps_needing_identity() {
    let d = tempfile::tempdir().unwrap();
    let (mem, key) = initialized_remote();
    let (mut r, _rx) = runner_with(d.path(), Box::new(MemFactory(mem)), None, "pc");
    r.command(Op::ImportKey, &json!({"key": key.clone()}))
        .unwrap();
    r.command(Op::ImportKey, &json!({"key": key})).unwrap();
    assert_needs_identity(&mut r);
}

/// 空远端生成同步密钥：身份自动确认，可直接同步，导出的密钥与回执一致。
#[test]
fn create_key_on_empty_remote_confirms_identity() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = runner_with(
        d.path(),
        Box::new(MemFactory(MemBackend::new())),
        None,
        "pc",
    );
    let rep = r.command(Op::CreateKey, &Value::Null).unwrap();
    let key = rep["key"].as_str().unwrap().to_string();
    assert!(Dek::from_key_string(&key).is_ok());
    assert!(!r.status().needs_identity);
    assert!(r.status().joined);
    assert_eq!(
        r.command(Op::ExportKey, &Value::Null).unwrap()["key"],
        json!(key)
    );
    r.command(Op::SyncNow, &Value::Null).unwrap();
}

/// 没配存储、只开剪贴板的 Runner。
fn clip_only_runner(dir: &std::path::Path) -> (Runner, Receiver<Input>) {
    let (mut r, rx) = runner_with(dir, Box::new(MemFactory(MemBackend::new())), None, "pc");
    r.settings.backend = None;
    r.settings.clip.enabled = true;
    (r, rx)
}

/// 无存储时本地生成同步密钥：回设备号与密钥校验值，不绑定任何存储。
#[test]
fn create_key_local_without_backend() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = clip_only_runner(d.path());
    let rep = r.command(Op::CreateKeyLocal, &Value::Null).unwrap();
    assert!(!rep["device"].as_str().unwrap().is_empty());
    assert!(!rep["key_check"].as_str().unwrap().is_empty());
    assert!(r.secrets.dek.is_some());
    assert!(r.secrets.dek_backend_id.is_none());
}

/// 已有密钥时幂等：不重新生成。
#[test]
fn create_key_local_is_idempotent() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = clip_only_runner(d.path());
    let a = r.command(Op::CreateKeyLocal, &Value::Null).unwrap();
    let dek = r.secrets.dek.clone();
    let b = r.command(Op::CreateKeyLocal, &Value::Null).unwrap();
    assert_eq!(a, b);
    assert_eq!(r.secrets.dek, dek);
}

/// 之后再配存储建库：沿用本地密钥，并绑定到该存储。
#[test]
fn later_backend_reuses_local_dek() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = clip_only_runner(d.path());
    let a = r.command(Op::CreateKeyLocal, &Value::Null).unwrap();
    let dek = r.secrets.dek.clone();
    r.settings.backend = Some(test_target(TEST_URL));
    r.command(Op::CreateKey, &Value::Null).unwrap();
    assert_eq!(r.secrets.dek, dek);
    assert_eq!(
        r.secrets.dek_backend_id,
        backend_fingerprint(Some(&test_target(TEST_URL)))
    );
    assert_eq!(
        r.command(Op::CreateKeyLocal, &Value::Null).unwrap()["key_check"],
        a["key_check"]
    );
}

/// 远端已有同步库时不能再生成密钥。
#[test]
fn create_key_on_existing_remote_is_rejected() {
    let d = tempfile::tempdir().unwrap();
    let (mem, _key) = initialized_remote();
    let (mut r, _rx) = runner_with(d.path(), Box::new(MemFactory(mem)), None, "pc");
    let e = r.command(Op::CreateKey, &Value::Null).unwrap_err();
    assert_eq!(e, "远端已有同步库，请粘贴同步密钥加入");
    assert!(!r.status().joined);
}

/// 同步密钥错、格式坏、远端没有同步库：各自的提示，且不动本机。
#[test]
fn import_key_rejects_wrong_malformed_and_missing_remote() {
    let d = tempfile::tempdir().unwrap();
    let (mem, key) = initialized_remote();
    let (mut r, _rx) = runner_with(d.path(), Box::new(MemFactory(mem)), None, "pc");
    for bad in [Dek::generate().to_key_string(), "AAAA".into(), "".into()] {
        let e = r.command(Op::ImportKey, &json!({"key": bad})).unwrap_err();
        assert_eq!(e, "同步密钥不对");
    }
    assert!(!r.status().joined);
    r.command(Op::ImportKey, &json!({"key": key.to_uppercase()}))
        .unwrap();
    assert!(r.status().joined);

    let d2 = tempfile::tempdir().unwrap();
    let (mut empty, _rx2) = runner_with(
        d2.path(),
        Box::new(MemFactory(MemBackend::new())),
        None,
        "pc",
    );
    let e = empty
        .command(Op::ImportKey, &json!({"key": key}))
        .unwrap_err();
    assert_eq!(e, "远端还没有同步库");
}

/// 重置远端：换新密钥并回执，旧密钥不能再加入，本机身份确认。
#[test]
fn reset_remote_issues_a_new_key_and_confirms_identity() {
    let d = tempfile::tempdir().unwrap();
    let (mem, old) = initialized_remote();
    let (mut r, _rx) = runner_with(d.path(), Box::new(MemFactory(mem.clone())), None, "pc");
    r.command(Op::ImportKey, &json!({"key": old.clone()}))
        .unwrap();
    assert!(r.status().needs_identity);
    let e = r.command(Op::ResetRemote, &json!({})).unwrap_err();
    assert!(e.contains("confirm"), "{e}");
    let rep = r
        .command(Op::ResetRemote, &json!({"confirm": true}))
        .unwrap();
    let fresh = rep["key"].as_str().unwrap().to_string();
    assert_ne!(fresh, old);
    assert!(!r.status().needs_identity);
    let b = mem.clone();
    assert!(remote::join_with_key(&b, &old).is_err());
    assert!(remote::join_with_key(&b, &fresh).is_ok());
}

fn put_info(mem: &MemBackend, dek: &Dek, id: &str, group: &str, platform: &str) {
    let mut st = SyncState::new(id);
    st.group = group.into();
    let mut info = local_info(&SyncSettings::default(), &DeviceHint::default(), &st, 1);
    info.platform = platform.into();
    put_device_info(mem, &dek.devinfo_key(), id, &info).unwrap();
}

/// 不能恢复为另一类设备（桌面认领手机）：报错、不备份、不动本机。
#[test]
fn claim_rejects_cross_class_device() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let dek = remote::init_remote(&mem).unwrap();
    put_info(&mem, &dek, "phone", "phones", "android");
    let (mut r, _rx) = runner_with(d.path(), Box::new(MemFactory(mem)), None, "pc");
    r.command(Op::ImportKey, &json!({"key": dek.to_key_string()}))
        .unwrap();
    let e = r
        .command(Op::ClaimDevice, &json!({"dev": "phone"}))
        .unwrap_err();
    assert!(e.contains("不是同一类设备"), "{e}");
    assert!(r.status().needs_identity);
    assert!(!d.path().join("user/data/.backup").exists());
}

/// 加入不存在或跨类别的组：报错且不动本机。
#[test]
fn join_group_rejects_missing_or_cross_class_groups() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let dek = remote::init_remote(&mem).unwrap();
    put_info(&mem, &dek, "phone", "phones", "android");
    put_info(&mem, &dek, "desk", "office", "linux");
    let (mut r, _rx) = runner_with(d.path(), Box::new(MemFactory(mem)), None, "pc");
    std::fs::write(d.path().join("user/config.toml"), "mine = 1\n").unwrap();
    r.command(Op::ImportKey, &json!({"key": dek.to_key_string()}))
        .unwrap();
    for g in ["nope", "phones"] {
        let e = r
            .command(Op::JoinGroup, &json!({"group": g, "mode": "theirs"}))
            .unwrap_err();
        assert!(e.contains("不存在"), "{g}: {e}");
    }
    assert_eq!(
        std::fs::read_to_string(d.path().join("user/config.toml")).unwrap(),
        "mine = 1\n"
    );
    assert!(!d.path().join("user/data/.backup").exists());
    assert!(r.status().needs_identity);
    assert_eq!(r.status().device, "pc");
    // 同类别的组可以加入
    r.command(Op::JoinGroup, &json!({"group": "office", "mode": "mine"}))
        .unwrap();
    assert_eq!(r.status().group, "office");
}

/// 旧号在改号后被别处继续发布：本机不删它，并移出待删列表。
#[test]
fn retired_id_reused_elsewhere_is_not_deleted() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let (mut r, rx) = runner_with(d.path(), Box::new(MemFactory(mem.clone())), None, "pc");
    r.command(Op::CreateKey, &Value::Null).unwrap();
    std::fs::write(d.path().join("user/config.toml"), "a = 1\n").unwrap();
    round(&mut r, &rx);
    let copy = r.state.clone();
    r.command(Op::RenameDevice, &json!({"id": "home"})).unwrap();
    // 复制出的目录以旧号接着发布
    let dek = r.dek().unwrap();
    let mut other = copy;
    let mut local = wind_sync::MemLocal::new();
    local.set("config.toml", "a = 1\n");
    local.set("schemas/x.schema.toml", "x = 1\n");
    let mut ctx = SyncCtx::new(now_unix(), Namespace::new(DeviceClass::Desktop, "pc"));
    ctx.force = true;
    sync_once(&mem, &mut local, &mut other, &dek, &ctx).unwrap();
    assert_eq!(other.gen_, 2);

    round(&mut r, &rx);
    assert!(r.state.retired_ids.is_empty());
    assert!(
        mem.raw_get(&manifest::manifest_key("pc", 2)).is_some(),
        "不删别处的清单"
    );
}

/// 认领的设备没有名册条目：回退的组号已被他人使用时改取空闲组号，且不覆盖本机设置。
#[test]
fn claim_fallback_group_is_deduplicated() {
    let mem = MemBackend::new();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut a, rxa) = runner_with(da.path(), Box::new(MemFactory(mem.clone())), None, "c");
    a.command(Op::CreateKey, &Value::Null).unwrap();
    std::fs::write(da.path().join("user/config.toml"), "a = 1\n").unwrap();
    round(&mut a, &rxa);
    let dek = a.dek().unwrap();
    mem.delete(&manifest::device_info_key("c")).unwrap();
    put_info(&mem, &dek, "x", "c", "linux");

    let (mut b, _rxb) = runner_with(db.path(), Box::new(MemFactory(mem.clone())), None, "lap");
    std::fs::write(db.path().join("user/config.toml"), "b = 1\n").unwrap();
    b.command(Op::ImportKey, &json!({"key": dek.to_key_string()}))
        .unwrap();
    let rep = b.command(Op::ClaimDevice, &json!({"dev": "c"})).unwrap();
    assert_eq!(rep["group"], "c-2");
    assert_eq!(b.status().device, "c");
    assert_eq!(
        std::fs::read_to_string(db.path().join("user/config.toml")).unwrap(),
        "b = 1\n"
    );
}

/// 身份未确认的本机号在名册里属于别人、组号恰为回退号：回退取别的组号。
#[test]
fn claim_fallback_group_checks_own_roster_entry() {
    let mem = MemBackend::new();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut a, rxa) = runner_with(da.path(), Box::new(MemFactory(mem.clone())), None, "c");
    a.command(Op::CreateKey, &Value::Null).unwrap();
    std::fs::write(da.path().join("user/config.toml"), "a = 1\n").unwrap();
    round(&mut a, &rxa);
    let dek = a.dek().unwrap();
    mem.delete(&manifest::device_info_key("c")).unwrap();
    put_info(&mem, &dek, "lap", "c", "linux");

    let (mut b, _rxb) = runner_with(db.path(), Box::new(MemFactory(mem.clone())), None, "lap");
    b.command(Op::ImportKey, &json!({"key": dek.to_key_string()}))
        .unwrap();
    let rep = b.command(Op::ClaimDevice, &json!({"dev": "c"})).unwrap();
    assert_ne!(rep["group"], "c");
}

struct FailFactory;

impl BackendFactory for FailFactory {
    fn build(&self, _: &SyncSettings, _: &str) -> Result<Box<dyn Backend>, String> {
        Err("连接被拒绝".into())
    }
}

fn setup_pc(r: &mut Runner) {
    r.command(Op::CreateKey, &Value::Null).unwrap();
    r.command(Op::ConfirmIdentity, &Value::Null).ok();
}

#[test]
fn sync_now_returns_ticket_and_round_advances() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, rx) = runner_with(
        d.path(),
        Box::new(MemFactory(MemBackend::new())),
        None,
        "pc",
    );
    setup_pc(&mut r);
    std::fs::write(d.path().join("user/config.toml"), "a = 1\n").unwrap();
    let before = r.status().round;
    let rep = r.command(Op::SyncNow, &Value::Null).unwrap();
    assert_eq!(rep["queued"], true);
    assert_eq!(rep["ticket"], before + 1);
    round(&mut r, &rx);
    let st = r.status();
    assert_eq!(st.round, before + 1);
    let last = st.last_round.unwrap();
    assert!(last.ok && last.forced, "{last:?}");
    assert_eq!(last.uploaded, 1);
    assert_eq!(last.error, None);
}

/// 宿主自动触发（`auto`）排一轮但不强制：学习数据守 30 分钟间隔，到期才跑；手动仍强制。
#[test]
fn auto_sync_now_runs_learn_only_when_due() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, rx) = runner_with(
        d.path(),
        Box::new(MemFactory(MemBackend::new())),
        None,
        "pc",
    );
    setup_pc(&mut r);
    write_freq(d.path(), 3);
    let auto = json!({"auto": true});
    assert_eq!(r.command(Op::SyncNow, &auto).unwrap()["queued"], true);
    assert!(!r.force_now, "auto 不强制");
    assert!(r.next_wake(Instant::now()).is_some(), "auto 也要排上一轮");
    round(&mut r, &rx);
    assert!(r.learn_last_ok > 0, "首轮学习数据到期，应跑");
    assert!(!r.status().last_round.unwrap().forced);

    let recent = now_unix() - 60;
    r.learn_last_ok = recent;
    r.command(Op::SyncNow, &auto).unwrap();
    round(&mut r, &rx);
    assert_eq!(r.learn_last_ok, recent, "未满 30 分钟的学习轮不跑");

    r.command(Op::SyncNow, &Value::Null).unwrap();
    round(&mut r, &rx);
    assert!(r.learn_last_ok > recent, "手动立即同步强制跑学习轮");
    assert!(r.status().last_round.unwrap().forced);
}

/// auto 轮进行中来手动立即同步：本轮后补一轮强制轮（学习数据照样交换），并照旧在本轮后解除停止态。
#[test]
fn manual_sync_now_during_auto_round_queues_forced_round() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, rx) = runner_with(
        d.path(),
        Box::new(MemFactory(MemBackend::new())),
        None,
        "pc",
    );
    setup_pc(&mut r);
    write_freq(d.path(), 3);
    let recent = now_unix() - 60;
    r.learn_last_ok = recent;
    r.command(Op::SyncNow, &json!({"auto": true})).unwrap();
    r.start_round();
    let rep = r.command(Op::SyncNow, &Value::Null).unwrap();
    assert_eq!(rep["queued"], true);
    assert_eq!(rep["ticket"], r.status().round + 2);
    assert!(r.clear_halt_after_round);
    let x = wait_round(&rx);
    r.finish_round(*x);
    assert_eq!(r.learn_last_ok, recent, "auto 轮本身不跑学习轮");
    assert!(r.next_wake(Instant::now()).is_some(), "应补排一轮");
    round(&mut r, &rx);
    let st = r.status();
    assert_eq!(st.round, 2);
    assert!(st.last_round.unwrap().forced);
    assert!(r.learn_last_ok > recent, "补的强制轮交换学习数据");
}

/// auto 轮受文件同步的失败退避约束：退避期内跳过，不上传。
#[test]
fn auto_sync_now_respects_backoff() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let (mut r, rx) = runner_with(d.path(), Box::new(MemFactory(mem.clone())), None, "pc");
    setup_pc(&mut r);
    r.state.retry.failures = 1;
    r.state.retry.next_at = now_unix() + 3600;
    std::fs::write(d.path().join("user/config.toml"), "a = 1\n").unwrap();
    r.command(Op::SyncNow, &json!({"auto": true})).unwrap();
    round(&mut r, &rx);
    assert!(
        mem.raw_get(&manifest::manifest_key("pc", 1)).is_none(),
        "退避期内不应同步"
    );
}

/// auto 不解除停止态，也不排轮；手动立即同步照旧解除。
#[test]
fn auto_sync_now_keeps_halt() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = runner_with(
        d.path(),
        Box::new(MemFactory(MemBackend::new())),
        None,
        "pc",
    );
    setup_pc(&mut r);
    r.state.retry.halted = Some("出错了".into());
    let rep = r.command(Op::SyncNow, &json!({"auto": true})).unwrap();
    assert_eq!(rep["queued"], false);
    assert_eq!(r.state.retry.halted.as_deref(), Some("出错了"));
    assert!(r.next_wake(Instant::now()).is_none());
    r.command(Op::SyncNow, &Value::Null).unwrap();
    assert!(r.state.retry.halted.is_none());
    assert!(r.force_now);
}

/// 同步进行中再来 auto：不另排、也不在本轮结束后解除停止态。
#[test]
fn auto_sync_now_while_syncing_is_dropped() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, rx) = runner_with(
        d.path(),
        Box::new(MemFactory(MemBackend::new())),
        None,
        "pc",
    );
    setup_pc(&mut r);
    r.command(Op::SyncNow, &Value::Null).unwrap();
    r.start_round();
    let rep = r.command(Op::SyncNow, &json!({"auto": true})).unwrap();
    assert_eq!(rep["busy"], true);
    assert!(!r.clear_halt_after_round);
    let x = wait_round(&rx);
    r.finish_round(*x);
    assert!(!r.auto_now && !r.force_now, "不应再排一轮");
}

#[test]
fn sync_now_while_syncing_reports_busy() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, rx) = runner_with(
        d.path(),
        Box::new(MemFactory(MemBackend::new())),
        None,
        "pc",
    );
    setup_pc(&mut r);
    r.command(Op::SyncNow, &Value::Null).unwrap();
    r.start_round();
    let rep = r.command(Op::SyncNow, &Value::Null).unwrap();
    assert_eq!(rep["queued"], false);
    assert_eq!(rep["busy"], true);
    assert_eq!(rep["ticket"], r.status().round + 1);
    let x = wait_round(&rx);
    r.finish_round(*x);
    assert!(!r.force_now, "不应再排一轮");
    assert_eq!(r.status().round, 1);
}

#[test]
fn failed_round_still_advances_round() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, rx) = runner_with(
        d.path(),
        Box::new(MemFactory(MemBackend::new())),
        None,
        "pc",
    );
    setup_pc(&mut r);
    r.factory = Arc::new(FailFactory);
    r.command(Op::SyncNow, &Value::Null).unwrap();
    round(&mut r, &rx);
    let st = r.status();
    assert_eq!(st.round, 1);
    let last = st.last_round.unwrap();
    assert!(!last.ok && last.forced, "{last:?}");
    assert!(last.error.unwrap().contains("连接被拒绝"));
}

#[test]
fn free_retry_round_does_not_advance_round() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, rx) = runner_with(
        d.path(),
        Box::new(MemFactory(MemBackend::new())),
        None,
        "pc",
    );
    setup_pc(&mut r);
    r.command(Op::SyncNow, &Value::Null).unwrap();
    r.start_round();
    let mut x = wait_round(&rx);
    x.result = Ok(Err(SyncError::Local(format!("{RETRY_TAG}文件正被编辑"))));
    r.finish_round(*x);
    assert_eq!(r.status().round, 0);
    assert_eq!(r.status().last_round, None);
    round(&mut r, &rx);
    let st = r.status();
    assert_eq!(st.round, 1);
    let last = st.last_round.unwrap();
    assert!(last.ok && last.forced, "{last:?}");
}

#[test]
fn skipped_round_does_not_advance_round() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, rx) = runner_with(
        d.path(),
        Box::new(MemFactory(MemBackend::new())),
        None,
        "pc",
    );
    setup_pc(&mut r);
    r.start_round();
    let mut x = wait_round(&rx);
    x.result = Ok(Ok(SyncReport {
        skipped: true,
        ..Default::default()
    }));
    r.finish_round(*x);
    assert_eq!(r.status().round, 0);
}

/// 命令改变了可报告状态时，Status 必须先于 CommandReply 发出（core 才不会拿旧的停摆态放弃票）。
#[test]
fn status_is_reported_before_command_reply() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = runner_with(
        d.path(),
        Box::new(MemFactory(MemBackend::new())),
        None,
        "pc",
    );
    setup_pc(&mut r);
    let core = Arc::new(FakeCore::default());
    r.cfg.link = core.clone();
    r.state.retry.halted = Some("停摆原因".into());
    r.report();
    assert_eq!(r.status().phase, "halted");
    r.handle(Input::Core(ToSync::Command {
        id: 7,
        op: Op::SyncNow,
        args: Value::Null,
    }));
    let sent = core.sent.lock().unwrap();
    let reply = sent
        .iter()
        .position(|m| matches!(m, FromSync::CommandReply { .. }))
        .expect("应有回执");
    assert!(
        matches!(&sent[reply - 1], FromSync::Status(s) if s.phase != "halted"),
        "回执前应先收到非停摆的状态: {sent:?}"
    );
}

/// 发布 meta 总是失败的内存后端。
#[derive(Clone)]
struct MetaPutFails(MemBackend);

impl Backend for MetaPutFails {
    fn list(&self, prefix: &str) -> Result<Vec<ObjMeta>, BackendError> {
        self.0.list(prefix)
    }
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, BackendError> {
        self.0.get(key)
    }
    fn put(&self, key: &str, bytes: &[u8]) -> Result<(), BackendError> {
        if key == manifest::meta_key() {
            return Err(BackendError::Transient("写 meta 失败（桩）".into()));
        }
        self.0.put(key, bytes)
    }
    fn delete(&self, key: &str) -> Result<(), BackendError> {
        self.0.delete(key)
    }
}

struct MetaPutFailsFactory(MetaPutFails);

impl BackendFactory for MetaPutFailsFactory {
    fn build(&self, _: &SyncSettings, _: &str) -> Result<Box<dyn Backend>, String> {
        Ok(Box::new(self.0.clone()))
    }
}

/// 写入总是失败的机密存储。
struct FailingStore;

impl crate::secrets::SecretStore for FailingStore {
    fn read(&self) -> std::io::Result<Option<Vec<u8>>> {
        Ok(None)
    }
    fn write(&self, _: &[u8]) -> std::io::Result<()> {
        Err(std::io::Error::other("磁盘已满（桩）"))
    }
    fn delete(&self) -> std::io::Result<()> {
        Ok(())
    }
}

/// 本机存不下密钥：不建库，远端保持为空。
#[test]
fn create_key_does_not_publish_when_local_save_fails() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let (mut r, _rx) = runner_with(d.path(), Box::new(MemFactory(mem.clone())), None, "pc");
    r.cfg.secrets = Box::new(FailingStore);
    assert!(r.command(Op::CreateKey, &Value::Null).is_err());
    assert!(mem.raw_get(&manifest::meta_key()).is_none());
    assert!(r.secrets.dek.is_none());
}

/// 发布 meta 失败：本机密钥退回原值，不留下用户没见过的密钥。
#[test]
fn create_key_rolls_back_local_key_when_publish_fails() {
    let d = tempfile::tempdir().unwrap();
    let f = MetaPutFails(MemBackend::new());
    let (mut r, _rx) = runner_with(d.path(), Box::new(MetaPutFailsFactory(f)), None, "pc");
    assert!(r.command(Op::CreateKey, &Value::Null).is_err());
    assert!(r.secrets.dek.is_none());
    assert!(!r.status().joined);
    // 磁盘上的也是旧值（重新从存储读）
    assert!(Secrets::load(&*r.cfg.secrets).unwrap().dek.is_none());
}

/// 重置时发布失败：本机仍持有原密钥。
#[test]
fn reset_remote_keeps_old_local_key_when_publish_fails() {
    let d = tempfile::tempdir().unwrap();
    let dek = Dek::generate();
    let old = dek.to_base64();
    let f = MetaPutFails(MemBackend::new());
    let (mut r, _rx) = runner_with(d.path(), Box::new(MetaPutFailsFactory(f)), Some(dek), "pc");
    assert!(
        r.command(Op::ResetRemote, &json!({"confirm": true}))
            .is_err()
    );
    assert_eq!(r.secrets.dek.as_deref(), Some(old.as_str()));
}

/// 重置时本机存不下新密钥：不动远端。
#[test]
fn reset_remote_does_not_touch_remote_when_local_save_fails() {
    let d = tempfile::tempdir().unwrap();
    let (mem, _key) = initialized_remote();
    mem.raw_put("windinput-sync/v1/blobs/x", vec![1]);
    let (mut r, _rx) = runner_with(d.path(), Box::new(MemFactory(mem.clone())), None, "pc");
    r.cfg.secrets = Box::new(FailingStore);
    assert!(
        r.command(Op::ResetRemote, &json!({"confirm": true}))
            .is_err()
    );
    assert!(mem.raw_get("windinput-sync/v1/blobs/x").is_some());
}

/// 停用期间改了存储地址：下次启动丢弃旧凭据，且不会拿它去连新地址；磁盘上也已清掉。
#[test]
fn startup_drops_password_when_backend_changed_while_disabled() {
    let d = tempfile::tempdir().unwrap();
    let (r, _rx) = runner_at(
        d.path(),
        Box::new(MemFactory(MemBackend::new())),
        Some(Dek::generate()),
        "pc",
        TEST_URL,
        "http://evil.example/x",
    );
    assert!(r.secrets.password.is_none());
    assert!(r.secrets.dek.is_some(), "同步密钥与存储位置无关，保留");
    assert!(r.fresh_backend(None).is_err(), "没有凭据可用");
    let store = FileSecretStore::new(d.path().join("state").join(crate::secrets::FILE_NAME));
    assert!(Secrets::load(&store).unwrap().password.is_none());
}

/// 存储位置没变：凭据保留。
#[test]
fn startup_keeps_password_when_backend_unchanged() {
    let d = tempfile::tempdir().unwrap();
    let (r, _rx) = runner(d.path());
    assert_eq!(r.secrets.password.as_deref(), Some("pw"));
}

/// 地址只差末尾斜杠：仍是同一存储位置，凭据保留、已加入的结论不作废。
#[test]
fn trailing_slash_in_storage_url_is_the_same_location() {
    let d = tempfile::tempdir().unwrap();
    let (r, _rx) = runner_at(
        d.path(),
        Box::new(MemFactory(MemBackend::new())),
        Some(Dek::generate()),
        "pc",
        "http://127.0.0.1/x/",
        "http://127.0.0.1/x",
    );
    assert_eq!(r.secrets.password.as_deref(), Some("pw"));
    assert!(r.joined());
    let mut slash = s3("a");
    if let Target::S3 { endpoint, .. } = &mut slash {
        endpoint.push('/');
    }
    assert_eq!(library_id(Some(&slash)), library_id(Some(&s3("a"))));
}

/// 旧版没有指纹的凭据按「对不上」处理。
#[test]
fn startup_drops_password_without_fingerprint() {
    let d = tempfile::tempdir().unwrap();
    let state_dir = d.path().join("state");
    let store = FileSecretStore::new(state_dir.join(crate::secrets::FILE_NAME));
    Secrets {
        dek: None,
        password: Some("pw".into()),
        backend_id: None,
        dek_backend_id: None,
        key_shared: false,
    }
    .save(&store)
    .unwrap();
    let mut s = Secrets::load(&store).unwrap();
    assert!(drop_password_if_backend_moved(
        &mut s,
        Some(&test_target(TEST_URL))
    ));
    assert!(s.password.is_none());
}

/// 换了存储：旧密钥对不上新库 -> 未加入；同一个库搬了地方 -> 自动已加入；新地址是空库 -> 未加入。
#[test]
fn test_connection_joined_needs_matching_remote_meta() {
    let d = tempfile::tempdir().unwrap();
    let old_remote = MemBackend::new();
    let dek = remote::init_remote(&old_remote).unwrap();
    let make = |remote: MemBackend, url: &str, dir: &std::path::Path| {
        runner_at(
            dir,
            Box::new(MemFactory(remote)),
            Some(Dek::from_base64(&dek.to_base64()).unwrap()),
            "pc",
            TEST_URL,
            url,
        )
    };
    // 别的库（有 meta 但密钥不同）
    let (mut r, _rx) = make(initialized_remote().0, "http://other.example/x", d.path());
    assert!(!r.status().joined, "地址变了，未核对前不算已加入");
    let t = r
        .command(Op::TestConnection, &json!({"password": "pw"}))
        .unwrap();
    assert_eq!(
        (t["remote_initialized"].as_bool(), t["joined"].as_bool()),
        (Some(true), Some(false))
    );
    assert!(!r.status().joined);

    // 同一个库换了地址：核对通过后自动已加入，密钥保留
    let d2 = tempfile::tempdir().unwrap();
    let (mut r, _rx) = make(old_remote.clone(), "http://moved.example/x", d2.path());
    assert!(!r.status().joined);
    let t = r
        .command(Op::TestConnection, &json!({"password": "pw"}))
        .unwrap();
    assert_eq!(t["joined"], true);
    assert!(r.status().joined);
    assert!(r.secrets.dek.is_some());

    // 空的新库
    let d3 = tempfile::tempdir().unwrap();
    let (mut r, _rx) = make(MemBackend::new(), "http://empty.example/x", d3.path());
    let t = r
        .command(Op::TestConnection, &json!({"password": "pw"}))
        .unwrap();
    assert_eq!(
        (t["remote_initialized"].as_bool(), t["joined"].as_bool()),
        (Some(false), Some(false))
    );
    assert!(!r.status().joined);
}

/// 存储目录是否存在可控、创建会记下的后端桩（模拟 WebDAV 上用户填了尚未建好的文件夹）。
#[derive(Clone)]
struct BaseBackend {
    inner: MemBackend,
    exists: Arc<Mutex<bool>>,
}

impl Backend for BaseBackend {
    fn list(&self, p: &str) -> Result<Vec<ObjMeta>, BackendError> {
        self.inner.list(p)
    }
    fn get(&self, k: &str) -> Result<Option<Vec<u8>>, BackendError> {
        self.inner.get(k)
    }
    fn put(&self, k: &str, b: &[u8]) -> Result<(), BackendError> {
        self.inner.put(k, b)
    }
    fn delete(&self, k: &str) -> Result<(), BackendError> {
        self.inner.delete(k)
    }
    fn base_exists(&self) -> Result<bool, BackendError> {
        Ok(*lock(&self.exists))
    }
    fn create_base(&self) -> Result<(), BackendError> {
        *lock(&self.exists) = true;
        Ok(())
    }
}

struct BaseFactory(BaseBackend);

impl BackendFactory for BaseFactory {
    fn build(&self, _: &SyncSettings, _: &str) -> Result<Box<dyn Backend>, String> {
        Ok(Box::new(self.0.clone()))
    }
}

/// 存储目录不存在：测试连接先报「存储目录不存在：地址」让界面询问；带 `create_base` 才创建并继续。
#[test]
fn test_connection_asks_before_creating_missing_base() {
    let d = tempfile::tempdir().unwrap();
    let b = BaseBackend {
        inner: MemBackend::new(),
        exists: Arc::new(Mutex::new(false)),
    };
    let (mut r, _rx) = runner_with(d.path(), Box::new(BaseFactory(b.clone())), None, "pc");
    let e = r
        .command(Op::TestConnection, &json!({"password": "pw"}))
        .unwrap_err();
    assert!(
        e.starts_with(wind_sync::backend::BASE_MISSING),
        "应报目录不存在: {e}"
    );
    assert!(!*lock(&b.exists), "没确认前不创建");

    let t = r
        .command(
            Op::TestConnection,
            &json!({"password": "pw", "create_base": true}),
        )
        .unwrap();
    assert_eq!(t["ok"], true);
    assert!(*lock(&b.exists), "确认后创建");

    // 目录已在：不需要也不会重复创建，照常通过
    let t = r
        .command(Op::TestConnection, &json!({"password": "pw"}))
        .unwrap();
    assert_eq!(t["ok"], true);
}

fn s3(prefix: &str) -> Target {
    Target::S3 {
        endpoint: "https://s3.example".into(),
        region: String::new(),
        bucket: "b".into(),
        prefix: prefix.into(),
        access_key_id: "k".into(),
        path_style: false,
    }
}

/// S3 同一端点与桶、前缀不同：库位置不同；凭据指纹不变。
#[test]
fn library_id_includes_s3_prefix_but_credential_fingerprint_does_not() {
    assert_ne!(library_id(Some(&s3("a"))), library_id(Some(&s3("b"))));
    assert_eq!(library_id(Some(&s3("a"))), library_id(Some(&s3("/a/"))));
    assert_eq!(
        backend_fingerprint(Some(&s3("a"))),
        backend_fingerprint(Some(&s3("b")))
    );
}

/// 核对结论只对核对时的位置有效，位置变了不被标成已核对。
#[test]
fn mark_verified_ignores_stale_library() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = runner_at(
        d.path(),
        Box::new(MemFactory(MemBackend::new())),
        Some(Dek::generate()),
        "pc",
        "http://old.example/x",
        "http://new.example/x",
    );
    assert!(!r.joined());
    r.mark_verified(library_id(Some(&test_target("http://old.example/x"))));
    assert!(!r.joined());
    r.mark_verified(library_id(Some(&test_target("http://new.example/x"))));
    assert!(r.joined());
}

/// 远端库没了或密钥对不上：之前的已加入结论作废（test_connection 与同步轮）。
#[test]
fn verified_flag_is_invalidated_by_missing_or_foreign_remote() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let dek = remote::init_remote(&mem).unwrap();
    let (mut r, rx) = runner_with(d.path(), Box::new(MemFactory(mem.clone())), Some(dek), "pc");
    assert!(r.joined());
    // 远端被别人重置成另一把密钥
    remote::reset_remote(&mem).unwrap();
    let t = r.command(Op::TestConnection, &Value::Null).unwrap();
    assert_eq!(t["joined"], false);
    assert!(!r.joined());
    let disk = Secrets::load(&*r.cfg.secrets).unwrap();
    assert!(disk.dek_backend_id.is_none());

    // 同步轮遇到 BadKey 同样作废
    let d2 = tempfile::tempdir().unwrap();
    let mem2 = MemBackend::new();
    let dek2 = remote::init_remote(&mem2).unwrap();
    let (mut r2, rx2) = runner_with(
        d2.path(),
        Box::new(MemFactory(mem2.clone())),
        Some(dek2),
        "pc",
    );
    r2.command(Op::ConfirmIdentity, &Value::Null).ok();
    remote::reset_remote(&mem2).unwrap();
    assert!(r2.joined());
    r2.command(Op::SyncNow, &Value::Null).ok();
    round(&mut r2, &rx2);
    assert!(!r2.joined());
    let _ = rx;
}

fn empty_round(r: &Runner, learn: Option<Result<(), String>>, now: u64) -> Round {
    Round {
        state: r.state.clone(),
        result: Err("x".into()),
        conflicts: Vec::new(),
        now,
        echo_before: HashMap::new(),
        failures_before: 0,
        library_id: None,
        info_written: None,
        learn,
        removed_with_data: None,
        usage: None,
        account: None,
        raise: None,
    }
}

#[test]
fn learn_skipped_within_30min() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = runner(d.path());
    r.learn_last_ok = 10_000;
    assert!(!r.learn_due(10_000 + LEARN_INTERVAL_SECS - 1, false));
    assert!(r.learn_due(10_000 + LEARN_INTERVAL_SECS, false));
}

#[test]
fn forced_round_runs_learn() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = runner(d.path());
    r.learn_last_ok = 10_000;
    assert!(r.learn_due(10_001, true));
}

#[test]
fn failed_learn_does_not_advance_last_ok() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = runner(d.path());
    r.learn_last_ok = 5;
    let x = empty_round(&r, Some(Err("boom".into())), 9_999);
    r.finish_round(x);
    assert_eq!(r.learn_last_ok, 5);
}

#[test]
fn failed_learn_backs_off_instead_of_retrying_every_round() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = runner(d.path());
    let t = 100_000;
    r.finish_round(empty_round(&r, Some(Err("boom".into())), t));
    assert!(!r.learn_due(t + 1, false), "失败后不在下一轮立刻重跑");
    assert!(r.learn_due(t + backoff_secs(1), false));
    assert!(r.learn_due(t + 1, true), "强制不受退避限制");
    let t2 = t + backoff_secs(1);
    r.finish_round(empty_round(&r, Some(Err("boom".into())), t2));
    assert!(
        !r.learn_due(t2 + backoff_secs(1), false),
        "连续失败退避加长"
    );
    assert!(r.learn_due(t2 + backoff_secs(2), false));
    r.finish_round(empty_round(&r, Some(Ok(())), t2 + backoff_secs(2)));
    assert_eq!((r.learn_failures, r.learn_retry_at), (0, 0));
}

#[test]
fn ok_learn_advances_last_ok() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = runner(d.path());
    let x = empty_round(&r, Some(Ok(())), 9_999);
    r.finish_round(x);
    assert_eq!(r.learn_last_ok, 9_999);
}

#[test]
fn learn_round_runs_when_any_content_on() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = runner(d.path());
    r.settings.content = wind_sync_ipc::SyncContent {
        learned: false,
        completion: true,
        stats: false,
        ..Default::default()
    };
    assert!(r.learn_wanted(LEARN_INTERVAL_SECS, false));
}

#[test]
fn learn_round_never_runs_when_all_content_off() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = runner(d.path());
    r.settings.content = wind_sync_ipc::SyncContent {
        learned: false,
        completion: false,
        stats: false,
        ..Default::default()
    };
    assert!(!r.learn_wanted(u64::MAX / 2, true));
}

/// 工作线程跑一轮学习数据：本机贡献发布到学习通道，成功时间记入私有状态，重启后载入。
#[test]
fn round_publishes_learned_data_and_restart_loads_last_ok() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let (mut r, rx) = runner_with(d.path(), Box::new(MemFactory(mem.clone())), None, "pc");
    setup_pc(&mut r);
    let freq = d.path().join("user/data/pinyin/freq.table.yaml");
    std::fs::create_dir_all(freq.parent().unwrap()).unwrap();
    std::fs::write(
        &freq,
        "---\ncolumns: [code, text, count, last_used]\nwind:\n  kind: freq\n  escape: true\n...\n# no comment\nni\t你\t3\t1\n",
    )
    .unwrap();
    r.command(Op::SyncNow, &Value::Null).unwrap();
    round(&mut r, &rx);
    assert!(r.learn_last_ok > 0);
    let prefix = wind_sync::manifest::learn_prefix(&r.state.device);
    assert!(
        mem.keys(&prefix).iter().any(|k| k.contains("/index.")),
        "{:?}",
        mem.keys(&prefix)
    );
    let last_ok = r.learn_last_ok;
    let dek = r.dek().unwrap();
    drop(r);
    let (r2, _rx2) = runner_with(d.path(), Box::new(MemFactory(mem)), Some(dek), "pc");
    assert_eq!(r2.learn_last_ok, last_ok);
}

// ── 学习数据：改号、移除、清除 ─────────────────────────

const FREQ_FILE: &str = "user/data/pinyin/freq.table.yaml";

fn write_freq(dir: &std::path::Path, n: u64) {
    let p = dir.join(FREQ_FILE);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(
        &p,
        format!("---\ncolumns: [code, text, count, last_used]\nwind:\n  kind: freq\n  escape: true\n...\n# no comment\nni\t你\t{n}\t1\n"),
    )
    .unwrap();
}

fn read_freq(dir: &std::path::Path) -> Option<u64> {
    use wind_sync::learn::{Key, LearnKind, norm_key, table};
    let b = std::fs::read(dir.join(FREQ_FILE)).ok()?;
    let f = table::parse(LearnKind::Freq, Some(&b)).unwrap();
    let nk = norm_key(LearnKind::Freq, &Key("ni".into(), "你".into()));
    f.rows.get(&nk).map(|r| r.1)
}

fn forced_round(r: &mut Runner, rx: &Receiver<Input>) {
    r.command(Op::SyncNow, &Value::Null).unwrap();
    round(r, rx);
}

fn has_learn(mem: &MemBackend, dev: &str) -> bool {
    !mem.keys(&wind_sync::manifest::learn_prefix(dev)).is_empty()
}

#[test]
fn rename_moves_prefix() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let (mut r, rx) = runner_with(d.path(), Box::new(MemFactory(mem.clone())), None, "pc");
    setup_pc(&mut r);
    write_freq(d.path(), 3);
    forced_round(&mut r, &rx);
    assert!(has_learn(&mem, "pc"));
    r.command(Op::RenameDevice, &json!({"id": "home"})).unwrap();
    assert!(
        !has_learn(&mem, "pc"),
        "{:?}",
        mem.keys("windinput-sync/v1/learn/")
    );
    assert!(has_learn(&mem, "home"));
    forced_round(&mut r, &rx);
    assert!(!has_learn(&mem, "pc"));
    assert_eq!(read_freq(d.path()), Some(3));
}

/// pc 3、lap 4 同步到 7。
struct Pair {
    da: tempfile::TempDir,
    a: Runner,
    rxa: Receiver<Input>,
    db: tempfile::TempDir,
    mem: MemBackend,
    b: Runner,
    rxb: Receiver<Input>,
}

fn learn_pair() -> Pair {
    let mem = MemBackend::new();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut a, rxa) = runner_with(da.path(), Box::new(MemFactory(mem.clone())), None, "pc");
    setup_pc(&mut a);
    write_freq(da.path(), 3);
    forced_round(&mut a, &rxa);
    let (mut b, rxb) = runner_with(db.path(), Box::new(MemFactory(mem.clone())), None, "lap");
    let key = a.dek().unwrap().to_key_string();
    b.command(Op::ImportKey, &json!({"key": key})).unwrap();
    b.command(Op::ConfirmIdentity, &Value::Null).unwrap();
    write_freq(db.path(), 4);
    forced_round(&mut b, &rxb);
    forced_round(&mut a, &rxa);
    assert_eq!(read_freq(da.path()), Some(7));
    assert_eq!(read_freq(db.path()), Some(7));
    Pair {
        da,
        a,
        rxa,
        db,
        mem,
        b,
        rxb,
    }
}

#[test]
fn remove_keeps_learn_data_and_counts() {
    let mut p = learn_pair();
    p.b.command(Op::RemoveDevice, &json!({"dev": "pc", "confirm": true}))
        .unwrap();
    assert!(has_learn(&p.mem, "pc"));
    assert_eq!(p.b.status().removed_with_data, ["pc"]);
    forced_round(&mut p.b, &p.rxb);
    assert_eq!(read_freq(p.db.path()), Some(7));
    assert_eq!(p.b.status().removed_with_data, ["pc"]);
}

#[test]
fn purge_drops_device_and_counts_fall() {
    let mut p = learn_pair();
    let e =
        p.b.command(Op::PurgeDevice, &json!({"device": "pc"}))
            .unwrap_err();
    assert!(e.contains("名册"), "{e}");
    p.b.command(Op::RemoveDevice, &json!({"dev": "pc", "confirm": true}))
        .unwrap();
    assert!(
        p.b.command(Op::PurgeDevice, &json!({"device": "lap"}))
            .is_err()
    );
    p.b.command(Op::PurgeDevice, &json!({"device": "pc"}))
        .unwrap();
    assert!(!has_learn(&p.mem, "pc"));
    assert!(p.b.status().removed_with_data.is_empty());
    forced_round(&mut p.b, &p.rxb);
    assert_eq!(read_freq(p.db.path()), Some(4));
}

#[test]
fn reset_remote_then_rejoin_keeps_totals() {
    let mut p = learn_pair();
    let key =
        p.a.command(Op::ResetRemote, &json!({"confirm": true}))
            .unwrap()["key"]
            .as_str()
            .unwrap()
            .to_string();
    forced_round(&mut p.a, &p.rxa);
    write_freq(p.db.path(), 9);
    p.b.command(Op::ImportKey, &json!({"key": key})).unwrap();
    p.b.command(Op::ConfirmIdentity, &Value::Null).unwrap();
    forced_round(&mut p.b, &p.rxb);
    forced_round(&mut p.a, &p.rxa);
    assert_eq!(read_freq(p.da.path()), Some(9));
    assert_eq!(read_freq(p.db.path()), Some(9));
}

#[test]
fn create_key_fails_when_learn_state_cannot_be_written() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let (mut r, _rx) = runner_with(d.path(), Box::new(MemFactory(mem.clone())), None, "pc");
    std::fs::write(d.path().join("state/learn"), "x").unwrap();
    let e = r.command(Op::CreateKey, &Value::Null).unwrap_err();
    assert!(e.contains("学习数据"), "{e}");
    assert!(mem.raw_get(&manifest::meta_key()).is_none(), "不建库");
    assert!(r.secrets.dek.is_none(), "本机密钥回滚");
}

#[test]
fn reset_failure_leaves_no_new_library_state() {
    let d = tempfile::tempdir().unwrap();
    let flaky = Flaky {
        inner: MemBackend::new(),
        fail_delete: Arc::new(Mutex::new(None)),
    };
    let (mut r, rx) = runner_with(d.path(), Box::new(FlakyFactory(flaky.clone())), None, "pc");
    setup_pc(&mut r);
    write_freq(d.path(), 3);
    forced_round(&mut r, &rx);
    let dirs = || -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(d.path().join("state/learn"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    };
    let before = dirs();
    *lock(&flaky.fail_delete) = Some("windinput-sync/".into());
    assert!(
        r.command(Op::ResetRemote, &json!({"confirm": true}))
            .is_err()
    );
    assert_eq!(dirs(), before);
}

#[test]
fn ids_with_learn_data_count_as_taken() {
    let mut p = learn_pair();
    p.b.command(Op::RemoveDevice, &json!({"dev": "pc", "confirm": true}))
        .unwrap();
    let e =
        p.b.command(Op::RenameDevice, &json!({"id": "pc"}))
            .unwrap_err();
    assert!(e.contains("不可用"), "{e}");
    let dc = tempfile::tempdir().unwrap();
    let (mut c, _rxc) = runner_with(dc.path(), Box::new(MemFactory(p.mem.clone())), None, "pc");
    let key = p.b.dek().unwrap().to_key_string();
    c.command(Op::ImportKey, &json!({"key": key})).unwrap();
    c.command(Op::ConfirmIdentity, &Value::Null).unwrap();
    assert_eq!(c.status().device, "pc-2");
}

#[test]
fn interrupted_reset_does_not_drop_devices() {
    let mem = MemBackend::new();
    let flaky = Flaky {
        inner: mem.clone(),
        fail_delete: Arc::new(Mutex::new(None)),
    };
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut a, rxa) = runner_with(da.path(), Box::new(FlakyFactory(flaky.clone())), None, "pc");
    setup_pc(&mut a);
    write_freq(da.path(), 3);
    forced_round(&mut a, &rxa);
    let (mut b, rxb) = runner_with(db.path(), Box::new(MemFactory(mem.clone())), None, "lap");
    let key = a.dek().unwrap().to_key_string();
    b.command(Op::ImportKey, &json!({"key": key})).unwrap();
    b.command(Op::ConfirmIdentity, &Value::Null).unwrap();
    write_freq(db.path(), 4);
    forced_round(&mut b, &rxb);
    forced_round(&mut a, &rxa);
    assert_eq!(read_freq(db.path()), Some(7));
    // 重置删到 learn/pc 之后、meta 之前的某个对象时失败
    mem.raw_put("windinput-sync/v1/learn/zz/obj/x", vec![1]);
    *lock(&flaky.fail_delete) = Some("/learn/zz/".into());
    assert!(
        a.command(Op::ResetRemote, &json!({"confirm": true}))
            .is_err()
    );
    assert!(!has_learn(&mem, "pc"));
    b.command(Op::SyncNow, &Value::Null).unwrap();
    round(&mut b, &rxb);
    assert_eq!(read_freq(db.path()), Some(7), "半毁的远端上不应丢设备");
}

fn replace_sent(core: &FakeCore) -> bool {
    core.methods().iter().any(|m| m == "stats.replaceMonths")
}

/// 已确认身份、原号有学习通道的设备认领别的号：本机统计换成被认领号的（原号继续作为他机计入）。
#[test]
fn claim_by_device_with_learn_lane_replaces_stats() {
    let mut p = learn_pair();
    let core = Arc::new(FakeCore::default());
    p.b.cfg.link = core.clone();
    p.b.command(Op::ClaimDevice, &json!({"dev": "pc"})).unwrap();
    assert!(replace_sent(&core));
}

/// 新装的设备（未确认身份）认领：本机统计按天合并，不整体替换。
#[test]
fn claim_by_new_device_merges_stats() {
    let p = learn_pair();
    let dc = tempfile::tempdir().unwrap();
    let (mut c, _rxc) = runner_with(dc.path(), Box::new(MemFactory(p.mem.clone())), None, "new");
    let core = Arc::new(FakeCore::default());
    c.cfg.link = core.clone();
    let key = p.a.dek().unwrap().to_key_string();
    c.command(Op::ImportKey, &json!({"key": key})).unwrap();
    c.command(Op::ClaimDevice, &json!({"dev": "pc"})).unwrap();
    assert!(!replace_sent(&core));
}

/// 重置、认领、换库之后新库的首轮学习数据同步不被旧库的节奏或退避推迟。
#[test]
fn learn_clock_resets_on_library_change() {
    let mut p = learn_pair();
    let stale = |r: &mut Runner| {
        r.learn_last_ok = now_unix();
        r.learn_failures = 3;
        r.learn_retry_at = u64::MAX;
    };
    let fresh = |r: &Runner| (r.learn_last_ok, r.learn_failures, r.learn_retry_at) == (0, 0, 0);
    stale(&mut p.b);
    p.b.command(Op::ClaimDevice, &json!({"dev": "pc"})).unwrap();
    assert!(fresh(&p.b), "认领");
    stale(&mut p.a);
    p.a.command(Op::ResetRemote, &json!({"confirm": true}))
        .unwrap();
    assert!(fresh(&p.a), "重置");
    stale(&mut p.a);
    let mut s = p.a.settings.clone();
    s.backend = Some(test_target("http://example.invalid/other"));
    p.a.on_settings(s);
    assert!(fresh(&p.a), "换存储位置即换库");
}

/// 关掉打字统计时删除本地的他机统计。
#[test]
fn stats_off_drops_local_peer_stats() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = runner(d.path());
    let peer = d.path().join("user/data/stats/devices/lap/2026-11.toml");
    std::fs::create_dir_all(peer.parent().unwrap()).unwrap();
    std::fs::write(&peer, "version = 1\n").unwrap();
    let mut s = r.settings.clone();
    s.content.learned = false;
    r.on_settings(s.clone());
    assert!(peer.exists(), "别的开关不动它");
    s.content.stats = false;
    r.on_settings(s);
    assert!(!d.path().join("user/data/stats/devices").exists());
}

// ── 空间占用 ───────────────────────────────────────────

const SYNC_ROOT: &str = "windinput-sync/v1/";

fn usage_runner(d: &std::path::Path, mem: &MemBackend) -> (Runner, Receiver<Input>) {
    let (mut r, rx) = runner_with(d, Box::new(MemFactory(mem.clone())), None, "pc");
    setup_pc(&mut r);
    (r, rx)
}

fn lib_of(r: &Runner) -> String {
    learn_library(&r.settings, &r.secrets).unwrap()
}

fn cached(r: &Runner, computed_at: i64) -> crate::usage::Cached {
    crate::usage::Cached {
        library: lib_of(r),
        usage: wind_sync_ipc::Usage {
            computed_at,
            total: 1,
            ..Default::default()
        },
    }
}

/// 没统计过就到期；距上次成功满 24 小时才再算；换了同步库立即到期；失败后的重试时间之前不算。
#[test]
fn usage_due_every_24_hours() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = usage_runner(d.path(), &MemBackend::new());
    let lib = lib_of(&r);
    let t = 1_000_000;
    assert!(r.usage_due(&lib, t));
    r.usage = Some(cached(&r, t as i64));
    assert!(!r.usage_due(&lib, t + crate::usage::INTERVAL_SECS - 1));
    assert!(r.usage_due(&lib, t + crate::usage::INTERVAL_SECS));
    assert!(r.usage_due("另一个库", t + 1));
    r.usage_retry_at = t + crate::usage::INTERVAL_SECS + 50;
    assert!(!r.usage_due(&lib, t + crate::usage::INTERVAL_SECS));
}

/// 首轮顺带统计并落盘；重启后状态里仍带缓存值；24 小时内的下一轮不再列同步根。
#[test]
fn round_computes_usage_once_a_day_and_caches_it() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    mem.set_provider_usage(Some(wind_sync::ProviderUsage {
        used: 4096,
        available: Some(1024),
        quota: None,
    }));
    let (mut r, rx) = usage_runner(d.path(), &mem);
    std::fs::write(d.path().join("user/config.toml"), "a = 1\n").unwrap();
    assert_eq!(r.status().usage, None);
    round(&mut r, &rx);
    let u = r.status().usage.expect("首轮应统计");
    assert!(u.total > 0 && u.blobs > 0, "{u:?}");
    assert!(u.computed_at > 0);
    assert_eq!(
        u.provider,
        Some(wind_sync_ipc::ProviderUsage {
            used: 4096,
            available: Some(1024),
            quota: None,
        })
    );
    assert!(!r.status().usage_busy);

    mem.reset_calls();
    round(&mut r, &rx);
    assert!(
        !mem.calls().list_prefixes.iter().any(|p| p == SYNC_ROOT),
        "24 小时内不重算: {:?}",
        mem.calls().list_prefixes
    );
    assert_eq!(r.status().usage.unwrap().computed_at, u.computed_at);

    let dek = r.dek().unwrap();
    drop(r);
    let (r2, _rx2) = runner_with(d.path(), Box::new(MemFactory(mem)), Some(dek), "pc");
    assert_eq!(r2.status().usage, Some(u), "重启后读缓存");
}

/// 只在列举同步根时失败的后端：文件同步照常成功，统计失败。
#[derive(Clone)]
struct RootListFails(MemBackend);

impl Backend for RootListFails {
    fn list(&self, prefix: &str) -> Result<Vec<ObjMeta>, BackendError> {
        if prefix == SYNC_ROOT {
            return Err(BackendError::Transient("超时".into()));
        }
        self.0.list(prefix)
    }
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, BackendError> {
        self.0.get(key)
    }
    fn put(&self, key: &str, bytes: &[u8]) -> Result<(), BackendError> {
        self.0.put(key, bytes)
    }
    fn delete(&self, key: &str) -> Result<(), BackendError> {
        self.0.delete(key)
    }
}

struct RootListFailsFactory(MemBackend);

impl BackendFactory for RootListFailsFactory {
    fn build(&self, _: &SyncSettings, _: &str) -> Result<Box<dyn Backend>, String> {
        Ok(Box::new(RootListFails(self.0.clone())))
    }
}

/// 统计失败：同步轮照常成功、不退避；不更新统计时间，记下原因，一小时内不重试。
#[test]
fn failed_usage_does_not_fail_the_round_or_advance_the_clock() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let (mut r, rx) = usage_runner(d.path(), &mem);
    let old = cached(&r, 5);
    r.usage = Some(old.clone());
    r.factory = Arc::new(RootListFailsFactory(mem));
    r.command(Op::SyncNow, &Value::Null).unwrap();
    round(&mut r, &rx);
    let st = r.status();
    assert!(st.last_round.unwrap().ok, "同步轮不受影响");
    assert_eq!(r.state.retry.failures, 0);
    assert_eq!(st.last_error, None);
    assert_eq!(st.usage, Some(old.usage), "缓存与时间不变");
    assert!(st.usage_error.unwrap().contains("超时"));
    assert!(!r.usage_due(&lib_of(&r), now_unix() + 60));
    assert!(r.usage_due(&lib_of(&r), now_unix() + crate::usage::RETRY_SECS + 1));
}

fn wait_usage(rx: &Receiver<Input>) -> Input {
    loop {
        let i = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        if matches!(i, Input::UsageDone(_)) {
            return i;
        }
    }
}

/// 手动刷新：后台立即算，期间带「统计中」、不起同步轮、拒绝会改状态的命令；算完写进状态。
#[test]
fn refresh_usage_computes_now_and_is_serial_with_rounds() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let (mut r, rx) = usage_runner(d.path(), &mem);
    r.usage = Some(cached(&r, now_unix() as i64));
    let rep = r.command(Op::RefreshUsage, &Value::Null).unwrap();
    assert_eq!(rep["queued"], true);
    assert!(r.status().usage_busy);
    assert_eq!(r.next_wake(Instant::now()), None, "统计期间不起同步轮");
    assert_eq!(
        r.command(Op::SetGroupName, &json!({ "name": "x" })),
        Err(BUSY_MSG.to_string())
    );
    let again = r.command(Op::RefreshUsage, &Value::Null).unwrap();
    assert_eq!(again["busy"], true);
    let done = wait_usage(&rx);
    r.handle(done);
    let st = r.status();
    assert!(!st.usage_busy);
    assert!(st.usage.unwrap().total > 0, "立即重算，不管 24 小时");
}

#[test]
fn refresh_usage_is_rejected_while_syncing() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, rx) = usage_runner(d.path(), &MemBackend::new());
    r.command(Op::SyncNow, &Value::Null).unwrap();
    r.start_round();
    assert_eq!(
        r.command(Op::RefreshUsage, &Value::Null),
        Err(BUSY_MSG.to_string())
    );
    let x = wait_round(&rx);
    r.finish_round(*x);
}

/// 换了同步库：旧库的缓存不再显示。
#[test]
fn usage_of_another_library_is_hidden() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = usage_runner(d.path(), &MemBackend::new());
    let mut c = cached(&r, 9);
    c.library = "旧库".into();
    r.usage = Some(c);
    assert_eq!(r.status().usage, None);
}

struct PanicFactory;

impl BackendFactory for PanicFactory {
    fn build(&self, _: &SyncSettings, _: &str) -> Result<Box<dyn Backend>, String> {
        panic!("统计线程里出错");
    }
}

/// 手动统计线程 panic：仍回一条失败，「统计中」清掉，同步轮照常能起。
#[test]
fn panicking_refresh_still_clears_busy() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, rx) = usage_runner(d.path(), &MemBackend::new());
    r.factory = Arc::new(PanicFactory);
    r.command(Op::RefreshUsage, &Value::Null).unwrap();
    assert!(r.usage_busy);
    let done = wait_usage(&rx);
    r.handle(done);
    let st = r.status();
    assert!(!st.usage_busy);
    assert_eq!(st.usage_error.as_deref(), Some(commands::USAGE_ABORTED));
    r.force_now = true;
    assert!(r.next_wake(Instant::now()).is_some(), "同步不停摆");
}

// ── 配置文本 ───────────────────────────────────────────────

/// 按存储地址给不同的内存后端，模拟两套存储。
struct ByUrl(Vec<(String, MemBackend)>);

impl BackendFactory for ByUrl {
    fn build(&self, s: &SyncSettings, _: &str) -> Result<Box<dyn Backend>, String> {
        let Some(Target::Webdav { url, .. }) = &s.backend else {
            return Err("未配置".into());
        };
        self.0
            .iter()
            .find(|(u, _)| u == url)
            .map(|(_, m)| Box::new(m.clone()) as Box<dyn Backend>)
            .ok_or_else(|| format!("没有 {url}"))
    }
}

/// 已建库的设备导出带口令的链接。
fn exporter(dir: &std::path::Path, mem: &MemBackend) -> (Runner, String) {
    let (mut a, _rx) = runner_with(dir, Box::new(MemFactory(mem.clone())), None, "pc");
    a.command(Op::CreateKey, &Value::Null).unwrap();
    let link = a
        .command(Op::ExportLink, &json!({"passphrase": "芝麻开门芝麻开门"}))
        .unwrap()["link"]
        .as_str()
        .unwrap()
        .to_string();
    (a, link)
}

fn fresh(dir: &std::path::Path, mem: &MemBackend) -> Runner {
    fresh_runner(
        dir,
        "pc",
        DeviceHint::default(),
        Box::new(MemFactory(mem.clone())),
    )
    .0
}

/// 导入链接后的本机与「手工填设置 + 存密码 + 粘贴密钥」完全一致：待确认身份，确认时撞号加序号。
#[test]
fn import_link_equals_manual_setup() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let (a, link) = exporter(&d.path().join("a"), &mem);

    let mut b = fresh(&d.path().join("b"), &mem);
    let e = b
        .command(Op::ImportLink, &json!({"link": link}))
        .unwrap_err();
    assert_eq!(
        e,
        wind_sync_ipc::LINK_ERR_NEED_PASSPHRASE,
        "命令错误整串等于常量"
    );
    let e = b
        .command(
            Op::ImportLink,
            &json!({"link": link, "passphrase": "芝麻开门芝麻关门"}),
        )
        .unwrap_err();
    assert_eq!(e, wind_sync_ipc::LINK_ERR_BAD_PASSPHRASE);
    let rep = b
        .command(
            Op::ImportLink,
            &json!({"link": link, "passphrase": "芝麻开门芝麻开门"}),
        )
        .unwrap();
    let want = SyncSettings {
        enabled: true,
        backend: a.settings.backend.clone(),
        device_name: "pc".into(),
        ..Default::default()
    };
    assert_eq!(b.settings, want);
    assert_eq!(rep["settings"], serde_json::to_value(&want).unwrap());
    assert_eq!(
        wind_sync_ipc::load_settings_file(&b.cfg.settings_file).unwrap(),
        want,
        "设置文件已写好"
    );

    let mut c = fresh(&d.path().join("c"), &mem);
    c.on_settings(want.clone());
    c.command(Op::SetSecret, &json!({"password": "pw"}))
        .unwrap();
    c.command(
        Op::ImportKey,
        &json!({"key": a.dek().unwrap().to_key_string()}),
    )
    .unwrap();
    assert_eq!(b.status(), c.status());
    assert_eq!(b.secrets, c.secrets);
    assert_eq!(b.state, c.state);
    let st = b.status();
    assert!(st.needs_identity && st.joined && st.has_secret, "{st:?}");

    let rep = b.command(Op::ConfirmIdentity, &Value::Null).unwrap();
    assert_eq!(rep["device"], "pc-2");
}

/// 导入失败（链接坏、缺口令、连不上、远端没有库、密钥不对、机密存不下）都不改本机。
#[test]
fn failed_import_leaves_no_partial_config() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let (_a, link) = exporter(&d.path().join("a"), &mem);
    let mut b = fresh(&d.path().join("b"), &mem);
    let old = SyncSettings {
        interval_min: 30,
        ..Default::default()
    };
    wind_sync_ipc::save_settings_file(&b.cfg.settings_file, &old).unwrap();
    b.settings = old.clone();
    let before = (b.settings.clone(), b.secrets.clone(), b.state.clone());
    let unchanged = |b: &Runner| {
        assert_eq!(
            (b.settings.clone(), b.secrets.clone(), b.state.clone()),
            before
        );
        assert_eq!(
            wind_sync_ipc::load_settings_file(&b.cfg.settings_file).unwrap(),
            old
        );
    };
    let ok = json!({"link": link, "passphrase": "芝麻开门芝麻开门"});

    let cut = &link[..wind_sync::link::PREFIX.len() + 30];
    for (args, msg) in [
        (
            json!({"link": cut, "passphrase": "芝麻开门芝麻开门"}),
            "配置文本不完整",
        ),
        (json!({"link": "windinput-sync#@@"}), "配置文本不完整"),
        (json!({"link": link, "passphrase": "错"}), "口令不对"),
        (json!({}), "缺少参数 link"),
    ] {
        let e = b.command(Op::ImportLink, &args).unwrap_err();
        assert!(e.contains(msg), "{e}");
        unchanged(&b);
    }

    mem.fail_all(Some(BackendError::Auth("HTTP 401".into())));
    let e = b.command(Op::ImportLink, &ok).unwrap_err();
    assert!(e.starts_with("认证失败"), "{e}");
    unchanged(&b);
    mem.fail_all(None);

    b.cfg.secrets = Box::new(FailingStore);
    let e = b.command(Op::ImportLink, &ok).unwrap_err();
    assert!(e.contains("磁盘已满"), "{e}");
    unchanged(&b);

    // 链接指向的存储没有同步库 / 密钥对不上
    let other = MemBackend::new();
    let mut c = fresh(&d.path().join("c"), &other);
    let e = c.command(Op::ImportLink, &ok).unwrap_err();
    assert_eq!(e, "远端还没有同步库");
    remote::init_remote(&other).unwrap();
    let e = c.command(Op::ImportLink, &ok).unwrap_err();
    assert_eq!(e, "同步密钥不对");
    assert!(!c.cfg.settings_file.exists());
    assert_eq!(c.secrets, Secrets::default());
}

/// 已在别的库里的设备导入链接：换存储、换密钥，旧基线作废，待确认身份；保留本机的间隔与名字。
#[test]
fn import_link_on_configured_device_switches_library() {
    let d = tempfile::tempdir().unwrap();
    let (m1, m2) = (MemBackend::new(), MemBackend::new());
    let url2 = "https://two.example.com/dav";
    let factory = || {
        Box::new(ByUrl(vec![
            (TEST_URL.into(), m1.clone()),
            (url2.into(), m2.clone()),
        ]))
    };
    let (mut a, _rx) = runner_at(&d.path().join("a"), factory(), None, "a", url2, url2);
    a.command(Op::CreateKey, &Value::Null).unwrap();
    let link = a.command(Op::ExportLink, &Value::Null).unwrap()["link"]
        .as_str()
        .unwrap()
        .to_string();

    let (mut x, rx) = runner_with(&d.path().join("x"), factory(), None, "x");
    x.command(Op::CreateKey, &Value::Null).unwrap();
    std::fs::write(d.path().join("x/user/config.toml"), "a = 1\n").unwrap();
    round(&mut x, &rx);
    x.settings.interval_min = 42;
    let old_dek = x.secrets.dek.clone();

    x.command(Op::ImportLink, &json!({"link": link})).unwrap();
    assert_eq!(x.settings.backend, Some(test_target(url2)));
    assert_eq!(
        (x.settings.interval_min, x.settings.device_name.as_str()),
        (42, "x")
    );
    assert_ne!(x.secrets.dek, old_dek);
    assert_eq!(
        x.secrets.backend_id,
        backend_fingerprint(Some(&test_target(url2)))
    );
    assert_eq!(
        x.secrets.dek_backend_id,
        library_id(Some(&test_target(url2)))
    );
    assert!(x.state.files.is_empty(), "旧库的基线作废");
    let st = x.status();
    assert!(st.needs_identity && st.joined, "{st:?}");
    assert_eq!(st.device, "x");
}

#[test]
fn export_link_requires_a_verified_setup() {
    let d = tempfile::tempdir().unwrap();
    let mut f = fresh(d.path(), &MemBackend::new());
    let e = f.command(Op::ExportLink, &Value::Null).unwrap_err();
    assert_eq!(e, "尚未配置存储后端");
    let (mut r, _rx) = runner_with(
        &d.path().join("r"),
        Box::new(MemFactory(MemBackend::new())),
        None,
        "pc",
    );
    let e = r.command(Op::ExportLink, &Value::Null).unwrap_err();
    assert!(e.contains("没有可导出的同步密钥"), "{e}");
    r.command(Op::CreateKey, &Value::Null).unwrap();
    r.secrets.dek_backend_id = None;
    let e = r.command(Op::ExportLink, &Value::Null).unwrap_err();
    assert!(e.contains("核对通过"), "{e}");
}

/// 明文链接里带着当前设置的存储、证书开关、密码与同步密钥。
#[test]
fn exported_link_carries_storage_secret_and_key() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = runner_with(
        d.path(),
        Box::new(MemFactory(MemBackend::new())),
        None,
        "pc",
    );
    r.command(Op::CreateKey, &Value::Null).unwrap();
    r.settings.skip_cert_verify = true;
    let link = r
        .command(Op::ExportLink, &json!({"passphrase": ""}))
        .unwrap()["link"]
        .as_str()
        .unwrap()
        .to_string();
    let p = wind_sync::link::decode(&link, None).unwrap();
    assert_eq!(p.backend, test_target(TEST_URL));
    assert!(p.skip_cert_verify);
    assert_eq!(p.secret.as_deref(), Some("pw"));
    assert_eq!(p.key, r.dek().unwrap().to_key_string());
}

/// 导入前的预览：只解析不连接，不回密码与密钥；解析失败回稳定错误码（缺口令 / 口令不对可区分）。
#[test]
fn inspect_link_previews_storage_without_secrets() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let (mut a, link) = exporter(&d.path().join("a"), &mem);
    mem.fail_all(Some(BackendError::Auth("不该连接".into())));
    let v = a.command(Op::InspectLink, &json!({"link": link})).unwrap();
    assert_eq!(
        v,
        json!({
            "encrypted": true,
            "error_code": "need_passphrase",
            "error": "这段配置文本设了口令，请输入口令",
        })
    );
    let v = a
        .command(
            Op::InspectLink,
            &json!({"link": link, "passphrase": "芝麻开门芝麻关门"}),
        )
        .unwrap();
    assert_eq!(v["error_code"], "bad_passphrase");
    assert_eq!(v["error"], "口令不对");
    // 截断的加密文本不带口令：先报不完整，不要口令
    let cut = &link[..link.len() - 3];
    let v = a.command(Op::InspectLink, &json!({"link": cut})).unwrap();
    assert_eq!(
        (v["encrypted"].as_bool(), v["error_code"].as_str()),
        (Some(true), Some("broken"))
    );
    let v = a
        .command(Op::InspectLink, &json!({"link": "windinput-sync#@@"}))
        .unwrap();
    assert_eq!(v["error_code"], "broken");
    assert!(v.get("encrypted").is_none());
    let v = a
        .command(
            Op::InspectLink,
            &json!({"link": link, "passphrase": "芝麻开门芝麻开门"}),
        )
        .unwrap();
    assert_eq!(
        v,
        json!({
            "encrypted": true,
            "backend": {"type": "webdav", "url": TEST_URL, "user": "u"},
            "skip_cert_verify": false,
        })
    );
    mem.fail_all(None);
    let plain = a.command(Op::ExportLink, &Value::Null).unwrap();
    assert_eq!(plain["encrypted"], false);
    let v = a
        .command(Op::InspectLink, &json!({"link": plain["link"]}))
        .unwrap();
    assert_eq!(v["encrypted"], false);
    assert!(!v.to_string().contains("pw"), "{v}");
    let e = a.command(Op::InspectLink, &json!({})).unwrap_err();
    assert_eq!(e, "缺少参数 link");
}

/// 口令：非空时至少 8 个字符；全空白视为不加；不是字符串报错而不是静默导出明文。
#[test]
fn export_link_passphrase_rules() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = runner_with(
        d.path(),
        Box::new(MemFactory(MemBackend::new())),
        None,
        "pc",
    );
    r.command(Op::CreateKey, &Value::Null).unwrap();
    let e = r
        .command(Op::ExportLink, &json!({"passphrase": "1234567"}))
        .unwrap_err();
    assert_eq!(e, "口令至少 8 个字符");
    let v = r
        .command(Op::ExportLink, &json!({"passphrase": "   "}))
        .unwrap();
    assert_eq!(v["encrypted"], false);
    assert!(!wind_sync::link::is_encrypted(v["link"].as_str().unwrap()).unwrap());
    let v = r
        .command(Op::ExportLink, &json!({"passphrase": "一二三四五六七八"}))
        .unwrap();
    assert_eq!(v["encrypted"], true);
    for op in [Op::ExportLink, Op::ImportLink, Op::InspectLink] {
        let e = r
            .command(op, &json!({"link": v["link"], "passphrase": 12345678}))
            .unwrap_err();
        assert_eq!(e, "参数 passphrase 须为字符串", "{op:?}");
    }
}

/// 配置文本里的存储设置过不了本机校验（公网明文 http、地址里带账号）：拒绝，不连接。
#[test]
fn import_link_rejects_invalid_storage() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let key = remote::init_remote(&mem).unwrap().to_key_string();
    let mut b = fresh(d.path(), &mem);
    for (url, msg) in [
        ("http://dav.example.com/x", "明文 http"),
        ("https://me:pw@dav.example.com/x", "user:pass@"),
    ] {
        let p = wind_sync::link::LinkPayload {
            v: wind_sync::link::VERSION,
            backend: test_target(url),
            skip_cert_verify: false,
            secret: Some("pw".into()),
            key: key.clone(),
        };
        let link = wind_sync::link::encode(&p, None);
        let e = b
            .command(Op::ImportLink, &json!({"link": link}))
            .unwrap_err();
        assert!(e.contains(msg), "{e}");
        assert!(!b.cfg.settings_file.exists());
    }
}

/// 同步进行中导入被拒；重复导入同一段配置文本身份不变。
#[test]
fn import_link_busy_and_reimport() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let (_a, link) = exporter(&d.path().join("a"), &mem);
    let mut b = fresh(&d.path().join("b"), &mem);
    let args = json!({"link": link, "passphrase": "芝麻开门芝麻开门"});
    b.syncing = true;
    assert_eq!(b.command(Op::ImportLink, &args).unwrap_err(), BUSY_MSG);
    b.syncing = false;
    b.command(Op::ImportLink, &args).unwrap();
    b.command(Op::ConfirmIdentity, &Value::Null).unwrap();
    let before = b.status();
    b.command(Op::ImportLink, &args).unwrap();
    let after = b.status();
    assert!(!after.needs_identity);
    assert_eq!((after.device, after.group), (before.device, before.group));
}

/// 名册里本机的「最后在线」取最近一次成功同步；未确认身份时同号条目不算本机。
#[test]
fn list_devices_self_last_seen_and_is_self() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let (mut a, rx) = runner_with(
        &d.path().join("a"),
        Box::new(MemFactory(mem.clone())),
        None,
        "pc",
    );
    a.command(Op::CreateKey, &Value::Null).unwrap();
    round(&mut a, &rx);
    a.state.last_ok = Some(u64::MAX / 2);
    let list = a.command(Op::ListDevices, &Value::Null).unwrap();
    let me = &list["devices"][0];
    assert_eq!(
        (me["id"].as_str(), me["is_self"].as_bool()),
        (Some("pc"), Some(true))
    );
    assert_eq!(me["last_seen"], u64::MAX / 2);

    let (mut b, _rx) = runner_with(
        &d.path().join("b"),
        Box::new(MemFactory(mem.clone())),
        None,
        "pc",
    );
    b.command(
        Op::ImportKey,
        &json!({"key": a.dek().unwrap().to_key_string()}),
    )
    .unwrap();
    let list = b.command(Op::ListDevices, &Value::Null).unwrap();
    assert_eq!(list["devices"][0]["is_self"], false, "未确认时同号是别人");
}

/// 建议默认项只看号的来源；来源在换库重建状态时沿用。
#[test]
fn same_id_default_follows_recorded_source() {
    for (src, want) in [
        (IdSource::Name, "restore"),
        (IdSource::Host, "restore"),
        (IdSource::Model, "new_device"),
        (IdSource::DeviceName, "new_device"),
        (IdSource::Random, "new_device"),
        (IdSource::Unknown, "new_device"),
    ] {
        assert_eq!(same_id_default(src), want, "{src:?}");
    }
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let key = remote::init_remote(&mem).unwrap().to_key_string();
    let (mut r, _rx) = fresh_runner(
        d.path(),
        "",
        DeviceHint {
            name: "我的手机".into(),
            model: "Pixel 8".into(),
            ..Default::default()
        },
        Box::new(MemFactory(mem)),
    );
    r.on_settings(SyncSettings {
        device_name: "改了名".into(),
        backend: Some(test_target(TEST_URL)),
        ..r.settings.clone()
    });
    r.command(Op::SetSecret, &json!({"password": "pw"}))
        .unwrap();
    r.command(Op::ImportKey, &json!({"key": key})).unwrap();
    assert_eq!(r.state.id_source, IdSource::Model, "改名、换库都不改来源");
    assert_eq!(r.status().same_id_default, "new_device");
}

/// inspect 也跑设置校验：过不了时回 invalid_settings，地址里的账号密码遮掉；更新的加密格式标为加密。
#[test]
fn inspect_link_validates_and_masks() {
    let d = tempfile::tempdir().unwrap();
    let r = fresh(d.path(), &MemBackend::new());
    let key = Dek::generate().to_key_string();
    let link_for = |url: &str| {
        wind_sync::link::encode(
            &wind_sync::link::LinkPayload {
                v: wind_sync::link::VERSION,
                backend: test_target(url),
                skip_cert_verify: false,
                secret: Some("pw".into()),
                key: key.clone(),
            },
            None,
        )
    };
    let v = r
        .cmd_inspect_link(&json!({"link": link_for("http://dav.example.com/x")}))
        .unwrap();
    assert_eq!(v["error_code"], "invalid_settings");
    assert!(v["error"].as_str().unwrap().contains("明文 http"), "{v}");
    assert_eq!(v["backend"]["url"], "http://dav.example.com/x");
    let v = r
        .cmd_inspect_link(&json!({"link": link_for("https://me:secret@dav.example.com/x")}))
        .unwrap();
    assert_eq!(v["error_code"], "invalid_settings");
    assert_eq!(v["backend"]["url"], "https://***@dav.example.com/x");
    assert!(!v.to_string().contains("secret"), "{v}");

    let newer = format!("{}e2.AAAA", wind_sync::link::PREFIX);
    let v = r.cmd_inspect_link(&json!({"link": newer})).unwrap();
    assert_eq!(
        (v["encrypted"].as_bool(), v["error_code"].as_str()),
        (Some(true), Some("too_new"))
    );
}

/// 名册条目带 removable：与本机同号的条目（含未确认身份时别人的同号条目）不可移除，与 remove_device 一致。
#[test]
fn list_devices_marks_removable() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let (mut a, rx) = runner_with(
        &d.path().join("a"),
        Box::new(MemFactory(mem.clone())),
        None,
        "pc",
    );
    a.command(Op::CreateKey, &Value::Null).unwrap();
    round(&mut a, &rx);
    let key = a.dek().unwrap().to_key_string();
    let (mut c, rx) = runner_with(
        &d.path().join("c"),
        Box::new(MemFactory(mem.clone())),
        None,
        "other",
    );
    c.command(Op::ImportKey, &json!({"key": key})).unwrap();
    c.command(Op::ConfirmIdentity, &Value::Null).unwrap();
    round(&mut c, &rx);

    let (mut b, _rx) = runner_with(
        &d.path().join("b"),
        Box::new(MemFactory(mem.clone())),
        None,
        "pc",
    );
    b.command(Op::ImportKey, &json!({"key": key})).unwrap();
    let list = b.command(Op::ListDevices, &Value::Null).unwrap();
    let flags: Vec<(String, bool, bool)> = list["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            (
                d["id"].as_str().unwrap().to_string(),
                d["is_self"].as_bool().unwrap(),
                d["removable"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        flags,
        [("other".into(), false, true), ("pc".into(), false, false)]
    );
    assert!(
        b.command(Op::RemoveDevice, &json!({"dev": "pc", "confirm": true}))
            .is_err()
    );
}

/// 已同步过一轮的设备：建库、确认身份、上传一个用户文件。
fn synced_runner(dir: &std::path::Path, mem: &MemBackend) -> (Runner, Receiver<Input>) {
    let (mut r, rx) = runner_with(dir, Box::new(MemFactory(mem.clone())), None, "old-pc");
    r.command(Op::CreateKey, &Value::Null).unwrap();
    std::fs::write(dir.join("user").join("config.toml"), "a = 1\n").unwrap();
    wind_sync_ipc::save_settings_file(&r.cfg.settings_file, &r.settings).unwrap();
    round(&mut r, &rx);
    assert!(!r.state.files.is_empty(), "前提：已同步过");
    (r, rx)
}

/// 清除配置要显式确认：误调不得删掉密码与密钥。
#[test]
fn clear_config_requires_confirm() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = synced_runner(d.path(), &MemBackend::new());
    for args in [Value::Null, json!({}), json!({"confirm": false})] {
        assert!(r.command(Op::ClearConfig, &args).is_err(), "{args}");
    }
    assert!(r.ready() && r.cfg.settings_file.exists());
}

/// 清除后回到从未配置：设置、机密、状态目录全删，状态里不再有密钥与密码；本机用户文件与远端都不动，
/// 进程退出时也不把旧设备号写回去。
#[test]
fn clear_config_returns_to_unconfigured_and_keeps_user_data() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let (mut r, rx) = synced_runner(d.path(), &mem);
    let remote_before = mem.list("").unwrap().len();
    let state_dir = d.path().join("state");
    assert!(statefile::path(&state_dir).exists());

    assert_eq!(
        r.command(Op::ClearConfig, &json!({"confirm": true}))
            .unwrap(),
        json!({"ok": true})
    );

    let st = r.status();
    assert_eq!(st.phase, "not_configured");
    assert!(!st.has_secret && !st.joined && !st.needs_identity);
    assert_eq!(r.settings, SyncSettings::default());
    assert_eq!(Secrets::load(&*r.cfg.secrets).unwrap(), Secrets::default());
    assert!(r.state.files.is_empty() && !r.state.identity_confirmed);
    let left: Vec<String> = std::fs::read_dir(&state_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left, ["learn"], "只留学习数据基线");
    assert_eq!(
        std::fs::read_to_string(d.path().join("user").join("config.toml")).unwrap(),
        "a = 1\n"
    );
    assert_eq!(mem.list("").unwrap().len(), remote_before, "远端不动");

    drop(rx);
    r.save_state();
    assert!(
        !statefile::path(&state_dir).exists(),
        "未再配置前不落盘设备号"
    );
}

/// 清除后再配置：设备号按新设置重新派生，用上之后才落盘。
#[test]
fn device_id_is_regenerated_after_clear() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = synced_runner(d.path(), &MemBackend::new());
    assert_eq!(r.state.device, "old-pc");
    let key = r.command(Op::ExportKey, &Value::Null).unwrap()["key"].clone();
    r.command(Op::ClearConfig, &json!({"confirm": true}))
        .unwrap();
    r.on_settings(SyncSettings {
        enabled: true,
        backend: Some(test_target(TEST_URL)),
        device_name: "new-pc".into(),
        ..Default::default()
    });
    assert_eq!(r.state.device, "new-pc");
    r.command(Op::ImportKey, &json!({"key": key})).unwrap_err(); // 密码已清
    r.command(Op::SetSecret, &json!({"password": "pw"}))
        .unwrap();
    r.command(Op::ImportKey, &json!({"key": key})).unwrap();
    assert!(r.status().needs_identity, "旧号已不记得，要重新确认身份");
    assert!(statefile::path(&d.path().join("state")).exists());
}

/// 同步进行中拒绝清除：工作线程结束时会把旧状态写回来。
#[test]
fn clear_config_is_refused_while_syncing() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = synced_runner(d.path(), &MemBackend::new());
    r.syncing = true;
    assert_eq!(
        r.command(Op::ClearConfig, &json!({"confirm": true})),
        Err(BUSY_MSG.to_string())
    );
    assert!(r.ready());
}

/// 机密存储删除失败的包装：读写照常。
struct FailingDelete(FileSecretStore);

impl SecretStore for FailingDelete {
    fn read(&self) -> std::io::Result<Option<Vec<u8>>> {
        self.0.read()
    }
    fn write(&self, bytes: &[u8]) -> std::io::Result<()> {
        self.0.write(bytes)
    }
    fn delete(&self) -> std::io::Result<()> {
        Err(std::io::Error::other("钥匙串已锁定"))
    }
}

/// 机密删不掉（钥匙串锁定、拒绝授权）：回错误且什么都不删，否则记着 Keychain 条目名的文件被删、条目成孤儿。
#[test]
fn clear_config_touches_nothing_when_secrets_cannot_be_deleted() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = synced_runner(d.path(), &MemBackend::new());
    let state_dir = d.path().join("state");
    r.cfg.secrets = Box::new(FailingDelete(FileSecretStore::new(
        state_dir.join(crate::secrets::FILE_NAME),
    )));
    let e = r
        .command(Op::ClearConfig, &json!({"confirm": true}))
        .unwrap_err();
    assert!(e.contains("钥匙串已锁定"), "{e}");
    assert!(state_dir.join(crate::secrets::FILE_NAME).exists());
    assert!(statefile::path(&state_dir).exists());
    assert!(r.cfg.settings_file.exists());
    assert!(r.ready() && r.state.identity_confirmed, "内存也不动");
}

/// 清除保留学习数据基线：重新加入同一个库沿用它，不把已计入他机合计的本地学习数据当新设备再传一遍。
#[test]
fn clear_config_keeps_learn_baseline_for_rejoin() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = synced_runner(d.path(), &MemBackend::new());
    let state_dir = d.path().join("state");
    let lib = learn_library(&r.settings, &r.secrets).unwrap();
    assert!(learn_round::has_state(&state_dir, &lib), "前提：已有基线");
    let key = r.command(Op::ExportKey, &Value::Null).unwrap()["key"].clone();
    r.command(Op::ClearConfig, &json!({"confirm": true}))
        .unwrap();
    assert!(learn_round::has_state(&state_dir, &lib));

    r.on_settings(SyncSettings {
        enabled: true,
        backend: Some(test_target(TEST_URL)),
        ..Default::default()
    });
    r.command(Op::SetSecret, &json!({"password": "pw"}))
        .unwrap();
    r.command(Op::ImportKey, &json!({"key": key})).unwrap();
    assert_eq!(
        learn_library(&r.settings, &r.secrets).as_deref(),
        Some(lib.as_str())
    );
    assert_eq!(
        learn_round::import_joined(&state_dir, &lib),
        None,
        "沿用原基线"
    );
}

/// 落盘按旧算法记的指纹（地址 `saved_url` 原样），再以 `url` 启动。
fn runner_with_legacy_fingerprint(dir: &std::path::Path, saved_url: &str, url: &str) -> Runner {
    let (r, _rx) = runner_at(
        dir,
        Box::new(MemFactory(MemBackend::new())),
        Some(Dek::generate()),
        "pc",
        saved_url,
        saved_url,
    );
    drop(r);
    let store = FileSecretStore::new(dir.join("state").join(crate::secrets::FILE_NAME));
    let mut s = Secrets::load(&store).unwrap();
    let legacy = format!("webdav\n{saved_url}\nu");
    s.backend_id = Some(legacy.clone());
    s.dek_backend_id = Some(legacy);
    s.save(&store).unwrap();
    let (tx, _rx) = std::sync::mpsc::channel();
    Runner::new(
        Config {
            userdata_dir: dir.join("user"),
            secrets: Box::new(store),
            state_dir: dir.join("state"),
            settings: SyncSettings {
                enabled: true,
                backend: Some(test_target(url)),
                ..Default::default()
            },
            link: Arc::new(FakeCore::default()),
            factory: Box::new(MemFactory(MemBackend::new())),
            timing: Timing::default(),
            watch: false,
            class: DeviceClass::Desktop,
            portable: false,
            device_hint: DeviceHint::default(),
            settings_file: dir.join("state").join(wind_sync_ipc::SETTINGS_FILE),
            on_demand: false,
            api_base: String::new(),
        },
        tx,
    )
}

/// 测试包按旧算法（地址原样）记的指纹、地址末尾带 `/`：启动时认作同一位置，密码与已加入都保留，并改写成新指纹。
/// 宿主已把地址规范化（停用期间升级、再启用）后才启动也一样。
#[test]
fn legacy_fingerprint_with_trailing_slash_is_migrated() {
    let saved_url = "http://127.0.0.1/x/";
    for url in [saved_url, "http://127.0.0.1/x"] {
        let d = tempfile::tempdir().unwrap();
        let r = runner_with_legacy_fingerprint(d.path(), saved_url, url);
        assert_eq!(r.secrets.password.as_deref(), Some("pw"), "{url}");
        assert!(r.joined(), "{url}");
        let store = FileSecretStore::new(d.path().join("state").join(crate::secrets::FILE_NAME));
        let saved = Secrets::load(&store).unwrap();
        assert_eq!(
            saved.backend_id,
            backend_fingerprint(Some(&test_target(url)))
        );
        assert_eq!(saved.dek_backend_id, library_id(Some(&test_target(url))));
    }
}

/// S3：旧库标识带前缀，规范化后的端点也认得出旧写法。
#[test]
fn legacy_s3_fingerprint_is_migrated_after_normalization() {
    let mut t = s3("/p/");
    let mut secrets = Secrets {
        backend_id: Some("s3\nhttps://s3.example/\nb\nk".into()),
        dek_backend_id: Some("s3\nhttps://s3.example/\nb\nk\np".into()),
        ..Default::default()
    };
    assert!(migrate_fingerprints(&mut secrets, Some(&t)));
    assert_eq!(secrets.backend_id, backend_fingerprint(Some(&t)));
    assert_eq!(secrets.dek_backend_id, library_id(Some(&t)));
    // 别的位置不认
    if let Target::S3 { endpoint, .. } = &mut t {
        *endpoint = "https://other.example".into();
    }
    assert!(!migrate_fingerprints(&mut secrets.clone(), Some(&t)));
}

/// 更新版本写下的存储类型（降级打开）：不调度、不丢凭据，联网命令报需升级；清除照常。
#[test]
fn unknown_backend_is_inert_until_reconfigured_or_cleared() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = synced_runner(d.path(), &MemBackend::new());
    let secrets_before = Secrets::load(&*r.cfg.secrets).unwrap();
    std::fs::write(
        &r.cfg.settings_file,
        "enabled = true\n[backend]\ntype = \"future_cloud\"\n",
    )
    .unwrap();
    let mut s = r.settings.clone();
    s.backend = Some(Target::Unknown);
    r.on_settings(s);

    let st = r.status();
    assert_eq!(st.phase, "error");
    assert_eq!(
        st.last_error.as_deref(),
        Some(wind_sync_ipc::BACKEND_UNKNOWN)
    );
    assert!(!r.runnable());
    assert_eq!(
        Secrets::load(&*r.cfg.secrets).unwrap(),
        secrets_before,
        "凭据不动"
    );
    for (op, args) in [
        (Op::SyncNow, Value::Null),
        (Op::TestConnection, Value::Null),
        (Op::RefreshUsage, Value::Null),
        (Op::ExportLink, Value::Null),
        (Op::SetSecret, json!({"password": "x"})),
        (Op::SetSecret, json!({"password": null})),
    ] {
        assert_eq!(
            r.command(op, &args),
            Err(wind_sync_ipc::BACKEND_UNKNOWN.to_string()),
            "{op:?}"
        );
    }

    r.command(Op::ClearConfig, &json!({"confirm": true}))
        .unwrap();
    assert_eq!(r.status().phase, "not_configured");
    assert!(!r.cfg.settings_file.exists());
}

/// 启动时设置就是未知类型：已存的密码不因「没有指纹」被丢掉。
#[test]
fn unknown_backend_at_startup_keeps_secrets() {
    let d = tempfile::tempdir().unwrap();
    let state_dir = d.path().join("state");
    let store = FileSecretStore::new(state_dir.join(crate::secrets::FILE_NAME));
    let saved = Secrets {
        dek: Some(Dek::generate().to_base64()),
        password: Some("token".into()),
        backend_id: Some("official\nusr_1".into()),
        dek_backend_id: Some("official\nusr_1".into()),
        key_shared: true,
    };
    saved.save(&store).unwrap();
    std::fs::create_dir_all(d.path().join("user")).unwrap();
    let (tx, _rx) = std::sync::mpsc::channel();
    let cfg = Config {
        userdata_dir: d.path().join("user"),
        secrets: Box::new(store),
        state_dir: state_dir.clone(),
        settings: SyncSettings {
            enabled: true,
            backend: Some(Target::Unknown),
            ..Default::default()
        },
        link: Arc::new(FakeCore::default()),
        factory: Box::new(MemFactory(MemBackend::new())),
        timing: Timing::default(),
        watch: false,
        class: DeviceClass::Desktop,
        portable: false,
        device_hint: DeviceHint::default(),
        settings_file: state_dir.join(wind_sync_ipc::SETTINGS_FILE),
        on_demand: false,
        api_base: String::new(),
    };
    let r = Runner::new(cfg, tx);
    assert_eq!(Secrets::load(&*r.cfg.secrets).unwrap(), saved);
    assert_eq!(r.status().phase, "error");
}

fn pc_with_themes(d: &std::path::Path) -> (Runner, Receiver<Input>) {
    let (mut r, rx) = runner_with(d, Box::new(MemFactory(MemBackend::new())), None, "pc");
    setup_pc(&mut r);
    std::fs::create_dir_all(d.join("user/themes/t")).unwrap();
    std::fs::write(d.join("user/themes/t/theme.toml"), "a = 1\n").unwrap();
    std::fs::write(d.join("user/config.toml"), "a = 1\n").unwrap();
    (r, rx)
}

const THEME_REMOTE: &str = "desktop/themes/t/theme.toml";

#[test]
fn disabled_category_is_neither_uploaded_nor_tracked() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, rx) = pc_with_themes(d.path());
    r.settings.content.themes = false;
    round(&mut r, &rx);
    assert_eq!(
        r.status().last_round.unwrap().uploaded,
        1,
        "只传 config.toml"
    );
    assert!(!r.state.files.contains_key(THEME_REMOTE));
    assert!(d.path().join("user/themes/t/theme.toml").exists());
}

#[test]
fn turning_a_category_off_drops_it_from_state_without_deleting_anything() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, rx) = pc_with_themes(d.path());
    round(&mut r, &rx);
    assert!(r.state.files.contains_key(THEME_REMOTE));
    r.settings.content.themes = false;
    round(&mut r, &rx);
    assert!(!r.state.files.contains_key(THEME_REMOTE), "出状态出清单");
    assert!(d.path().join("user/themes/t/theme.toml").exists());
}

#[test]
fn re_enabling_a_category_does_not_publish_deletes_for_missing_local_files() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, rx) = pc_with_themes(d.path());
    round(&mut r, &rx);
    r.settings.content.themes = false;
    round(&mut r, &rx);
    // 关闭期间本机删了主题；重新打开不能把它当作「我删了」传出去
    std::fs::remove_dir_all(d.path().join("user/themes")).unwrap();
    r.settings.content.themes = true;
    round(&mut r, &rx);
    let e = r.state.files.get(THEME_REMOTE);
    assert!(e.is_none_or(|e| !e.deleted), "不应发布删除标记: {e:?}");
}

/// 开关映射的前缀必须与按路径判类别的函数一致：每个开关关闭后，该类别的探针路径都落在跳过前缀内。
#[test]
fn content_skip_prefixes_agree_with_resource_categories() {
    use wind_sync::Resource;
    use wind_sync::local::under_skip;
    let probes = [
        (Resource::Themes, "themes/a/theme.toml"),
        (Resource::Themes, "mobile/skins/x/skin.toml"),
        (Resource::Extensions, "extensions/k/extension.toml"),
        (Resource::Schemas, "schemas/w.schema.yaml"),
    ];
    let off = |r: Resource| wind_sync_ipc::SyncContent {
        themes: r != Resource::Themes,
        extensions: r != Resource::Extensions,
        schemas: r != Resource::Schemas,
        ..Default::default()
    };
    for (res, path) in probes {
        assert_eq!(wind_sync::scope::resource_of(path), Some(res));
        for other in [Resource::Themes, Resource::Extensions, Resource::Schemas] {
            let skipped = under_skip(&off(other).skip_prefixes(), path);
            assert_eq!(skipped, other == res, "{path} 在关闭 {other:?} 时");
        }
    }
}

/// 能跑同步的运行器（已建库、已确认身份），指定同步方式。
fn runner_in_mode(
    dir: &std::path::Path,
    mode: wind_sync_ipc::SyncMode,
) -> (Runner, Receiver<Input>) {
    let (mut r, rx) = runner(dir);
    r.command(Op::CreateKey, &Value::Null).unwrap();
    r.state.identity_confirmed = true;
    r.settings.mode = mode;
    (r, rx)
}

/// 写一个会被判为「相对上次同步有改动」的本机文件。
fn touch_user_file(r: &Runner, rel: &str) {
    let p = r.abs(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, format!("# {}\n", now_unix())).unwrap();
}

/// 定时与实时到点自行起一轮；手动只在被要求时（`sync_now`）才起。
#[test]
fn manual_mode_never_schedules_by_itself_but_obeys_sync_now() {
    use wind_sync_ipc::SyncMode::*;
    for (mode, scheduled) in [(Periodic, true), (Realtime, true), (Manual, false)] {
        let d = tempfile::tempdir().unwrap();
        let (mut r, _rx) = runner_in_mode(d.path(), mode);
        r.kick();
        assert_eq!(r.next_wake(Instant::now()).is_some(), scheduled, "{mode:?}");
    }
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = runner_in_mode(d.path(), Manual);
    r.command(Op::SyncNow, &json!({})).unwrap();
    assert!(r.next_wake(Instant::now()).is_some(), "手动点击要立即跑");
}

/// 只有实时模式把本机文件变化当触发；定时与手动忽略。
#[test]
fn only_realtime_mode_reacts_to_file_changes() {
    use wind_sync_ipc::SyncMode::*;
    for (mode, reacts) in [(Realtime, true), (Periodic, false), (Manual, false)] {
        let d = tempfile::tempdir().unwrap();
        let (mut r, _rx) = runner_in_mode(d.path(), mode);
        touch_user_file(&r, "config.toml");
        r.on_fs("config.toml");
        assert_eq!(r.debounce_until.is_some(), reacts, "{mode:?}");
    }
}

/// 在用户目录里放一对「当前文件 + 冲突副本」。
fn put_conflict(r: &Runner, orig: &str, current: &str, copy: &str) -> String {
    let copy_path = wind_sync::merge::conflict_copy_name(orig, "pc-b", "2026-11-24");
    for (p, body) in [(orig, current), (copy_path.as_str(), copy)] {
        let abs = r.abs(p);
        std::fs::create_dir_all(abs.parent().unwrap()).unwrap();
        std::fs::write(abs, body).unwrap();
    }
    copy_path
}

#[test]
fn resolve_conflict_keep_current_deletes_only_the_copy() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = runner_in_mode(d.path(), wind_sync_ipc::SyncMode::Manual);
    let copy = put_conflict(&r, "themes/t/a.toml", "cur", "other");
    let out = r
        .command(
            Op::ResolveConflict,
            &json!({"path": copy, "action": "keep_current"}),
        )
        .unwrap();
    assert_eq!(out["conflicts"], 0);
    assert_eq!(
        std::fs::read_to_string(r.abs("themes/t/a.toml")).unwrap(),
        "cur"
    );
    assert!(!r.abs(&copy).exists());
    assert_eq!(r.status().conflicts, 0, "状态里的冲突数同步更新");
}

#[test]
fn resolve_conflict_use_copy_overwrites_original_and_counts_as_a_local_change() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = runner_in_mode(d.path(), wind_sync_ipc::SyncMode::Manual);
    let copy = put_conflict(&r, "themes/t/a.toml", "cur", "other");
    r.command(
        Op::ResolveConflict,
        &json!({"path": copy, "action": "use_copy"}),
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(r.abs("themes/t/a.toml")).unwrap(),
        "other"
    );
    assert!(!r.abs(&copy).exists());
}

#[test]
fn resolve_conflict_rejects_anything_that_is_not_a_listed_copy() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = runner_in_mode(d.path(), wind_sync_ipc::SyncMode::Manual);
    let copy = put_conflict(&r, "themes/t/a.toml", "cur", "other");
    // 普通文件、越界路径、不存在的副本、未知动作都不得动任何文件
    for path in [
        "themes/t/a.toml",
        "../x.conflict-d-2026-11-24.toml",
        "themes/t/none.conflict-d-2026-11-24.toml",
    ] {
        let e = r
            .command(
                Op::ResolveConflict,
                &json!({"path": path, "action": "keep_current"}),
            )
            .unwrap_err();
        assert!(e.contains("不在了"), "{path}: {e}");
    }
    let e = r
        .command(
            Op::ResolveConflict,
            &json!({"path": copy, "action": "bogus"}),
        )
        .unwrap_err();
    assert!(e.contains("未知"), "{e}");
    assert!(r.abs("themes/t/a.toml").exists() && r.abs(&copy).exists());
}

#[test]
fn resolve_conflict_is_refused_while_syncing() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = runner_in_mode(d.path(), wind_sync_ipc::SyncMode::Manual);
    let copy = put_conflict(&r, "themes/t/a.toml", "cur", "other");
    r.syncing = true;
    let e = r
        .command(
            Op::ResolveConflict,
            &json!({"path": copy, "action": "keep_current"}),
        )
        .unwrap_err();
    assert_eq!(e, BUSY_MSG);
    assert!(r.abs(&copy).exists());
}

/// 取一次后台扫描的结果并落到运行器上。
fn apply_dirty_scan(r: &mut Runner, rx: &Receiver<Input>) {
    loop {
        if let i @ Input::LocalDirty(_) = rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            return r.handle(i);
        }
    }
}

/// 定时与手动模式下，本机文件变化计入「未同步改动」；改回已同步的内容（这里是删掉新文件）就不算了。
#[test]
fn local_changes_are_counted_outside_realtime_mode() {
    use wind_sync_ipc::SyncMode::*;
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = runner_in_mode(d.path(), Manual);
    assert_eq!(r.status().local_changes, 0);
    touch_user_file(&r, "config.toml");
    r.on_fs("config.toml");
    touch_user_file(&r, "compat.toml");
    r.on_fs("compat.toml");
    assert_eq!(r.status().local_changes, 2);
    std::fs::remove_file(r.abs("compat.toml")).unwrap();
    r.on_fs("compat.toml");
    assert_eq!(r.status().local_changes, 1, "回到与上次同步一致就不算");
    // 实时模式文件变化很快就会被同步，不单独统计
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = runner_in_mode(d.path(), Realtime);
    touch_user_file(&r, "config.toml");
    r.on_fs("config.toml");
    assert_eq!(r.status().local_changes, 0);
}

/// 启动或一轮同步后整体扫描一次：同步前能数出已有的改动，同步成功后清零。
#[test]
fn local_changes_scan_counts_before_a_round_and_clears_after() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, rx) = runner_in_mode(d.path(), wind_sync_ipc::SyncMode::Manual);
    touch_user_file(&r, "config.toml");
    touch_user_file(&r, "schemas/x.schema.yaml");
    // 范围外的文件不算
    touch_user_file(&r, "meta.toml");
    r.scan_local_dirty();
    apply_dirty_scan(&mut r, &rx);
    assert_eq!(r.status().local_changes, 2);

    round(&mut r, &rx);
    assert_eq!(r.status().local_changes, 0, "同步完没有未同步的改动");

    // 已同步过的文件被删掉，也是一项未同步的改动
    std::fs::remove_file(r.abs("config.toml")).unwrap();
    r.scan_local_dirty();
    apply_dirty_scan(&mut r, &rx);
    assert_eq!(r.status().local_changes, 1);
}

/// 过期的扫描结果（扫描期间又起了一次）不得盖掉新的。
#[test]
fn stale_local_dirty_scan_is_ignored() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = runner_in_mode(d.path(), wind_sync_ipc::SyncMode::Manual);
    r.scan_local_dirty();
    let current = r.dirty_epoch;
    r.handle(Input::LocalDirty(Box::new((
        current - 1,
        vec!["config.toml".into()],
    ))));
    assert_eq!(r.status().local_changes, 0);
}

/// 扫描在途时文件又变了：扫描结果（扫描时没看到这次变化）不得把增量盖掉。
#[test]
fn scan_result_does_not_overwrite_changes_seen_while_it_was_running() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = runner_in_mode(d.path(), wind_sync_ipc::SyncMode::Manual);
    r.scan_local_dirty();
    let epoch = r.dirty_epoch;
    // 扫描期间新改了一个文件；扫描结果里没有它
    touch_user_file(&r, "config.toml");
    r.on_fs("config.toml");
    r.handle(Input::LocalDirty(Box::new((epoch, vec![]))));
    assert_eq!(r.status().local_changes, 1, "扫描期间的变化不能丢");
    // 反过来：扫描结果里有、但扫描期间已经改回与上次同步一致（这里是文件又没了）的，要去掉
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = runner_in_mode(d.path(), wind_sync_ipc::SyncMode::Manual);
    r.scan_local_dirty();
    let epoch = r.dirty_epoch;
    r.on_fs("config.toml");
    r.handle(Input::LocalDirty(Box::new((
        epoch,
        vec!["config.toml".into()],
    ))));
    assert_eq!(r.status().local_changes, 0, "扫描期间改回一致的要去掉");
}

/// 一轮同步干净结束、期间用户没动文件：未同步改动直接清零，不必再整目录扫一遍。
#[test]
fn clean_round_clears_local_changes_without_rescanning() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, rx) = runner_in_mode(d.path(), wind_sync_ipc::SyncMode::Manual);
    touch_user_file(&r, "config.toml");
    r.scan_local_dirty();
    apply_dirty_scan(&mut r, &rx);
    assert_eq!(r.status().local_changes, 1);
    let epoch = r.dirty_epoch;
    round(&mut r, &rx);
    assert_eq!(r.status().local_changes, 0, "同步完立刻清零，不等扫描");
    assert!(
        !std::iter::from_fn(|| rx.try_recv().ok()).any(|i| matches!(i, Input::LocalDirty(_))),
        "没有触发新的扫描"
    );
    assert!(r.dirty_epoch > epoch, "在途的旧扫描作废");
}

/// 一轮同步期间用户又改了文件：结束后要重扫，不能当作全部已同步。
#[test]
fn round_with_edits_during_it_rescans_afterwards() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, rx) = runner_in_mode(d.path(), wind_sync_ipc::SyncMode::Manual);
    r.start_round();
    let x = wait_round(&rx);
    // 工作线程已经扫完之后用户才改了文件：这次改动一定没被这一轮同步出去
    touch_user_file(&r, "compat.toml");
    r.on_fs("compat.toml");
    r.finish_round(*x);
    apply_dirty_scan(&mut r, &rx);
    assert_eq!(r.status().local_changes, 1);
}

/// 同步失败的轮次：手动模式下也不自动重试（真的跑一次失败，而不是只摆个时间）。
#[test]
fn failed_round_schedules_a_retry_except_in_manual_mode() {
    use wind_sync_ipc::SyncMode::*;
    for (mode, retried) in [(Periodic, true), (Manual, false)] {
        let d = tempfile::tempdir().unwrap();
        let (mut r, _rx) = runner_in_mode(d.path(), mode);
        r.round_failed("网络不通");
        assert_eq!(r.next_wake(Instant::now()).is_some(), retried, "{mode:?}");
    }
}

// ── 远端格式级别（docs/design/sync-format-compat.md） ──

fn meta_of(mem: &MemBackend) -> Meta {
    Meta::from_json(&mem.raw_get(&manifest::meta_key()).unwrap()).unwrap()
}

fn set_meta_levels(mem: &MemBackend, read: u32, write: u32) {
    let mut m = meta_of(mem);
    m.read_level = read;
    m.write_level = write;
    mem.raw_put(&manifest::meta_key(), m.to_json());
}

fn pc_runner(d: &std::path::Path, mem: &MemBackend) -> (Runner, Receiver<Input>) {
    let (mut r, rx) = runner_with(d, Box::new(MemFactory(mem.clone())), None, "pc");
    setup_pc(&mut r);
    (r, rx)
}

#[test]
fn info_declares_our_format_level() {
    assert_eq!(info_at(1).level, FORMAT_LEVEL);
}

#[test]
fn sole_device_raises_the_remote_level_after_a_round() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let (mut r, rx) = pc_runner(d.path(), &mem);
    assert_eq!(meta_of(&mem).read_level, 1);
    r.command(Op::SyncNow, &Value::Null).unwrap();
    round(&mut r, &rx);
    let m = meta_of(&mem);
    assert_eq!((m.read_level, m.write_level), (FORMAT_LEVEL, FORMAT_LEVEL));
    assert!(r.level_settled.is_some() && r.level_due().is_none());
}

#[test]
fn old_device_in_roster_keeps_the_level_and_rechecks_later() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let (mut r, rx) = pc_runner(d.path(), &mem);
    let mut old = info_at(1);
    old.level = 1;
    put_device_info(&mem, &r.dek().unwrap().devinfo_key(), "old", &old).unwrap();
    r.command(Op::SyncNow, &Value::Null).unwrap();
    round(&mut r, &rx);
    assert_eq!(meta_of(&mem).read_level, 1);
    assert!(r.level_settled.is_none());
    assert!(r.level_due().is_none(), "一小时内不再查");
    let lib = r.level_checked.as_ref().unwrap().0.clone();
    r.level_checked = Some((lib, Instant::now() - Duration::from_secs(LEVEL_CHECK_SECS)));
    assert!(r.level_due().is_some());
}

#[test]
fn read_level_above_ours_waits_for_an_update_without_backoff() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let (mut r, rx) = pc_runner(d.path(), &mem);
    std::fs::write(d.path().join("user/config.toml"), "a = 1\n").unwrap();
    set_meta_levels(&mem, FORMAT_LEVEL + 1, FORMAT_LEVEL + 1);
    r.command(Op::SyncNow, &Value::Null).unwrap();
    round(&mut r, &rx);
    let st = r.status();
    assert_eq!(
        st.update_notice.as_deref(),
        Some(wind_sync::error::UPDATE_TO_READ)
    );
    assert_eq!(
        st.last_error.as_deref(),
        Some(wind_sync::error::UPDATE_TO_READ)
    );
    assert_eq!(r.state.retry.failures, 0);
    assert!(r.state.retry.halted.is_none());
    let dek = r.secrets.dek.clone();
    r.secrets.dek = Some(wind_sync::crypto::Dek::generate().to_base64());
    assert!(
        r.status().update_notice.is_none(),
        "换了同步库不再显示旧库的提示"
    );
    r.secrets.dek = dek;
    assert!(
        mem.keys(&manifest::device_dir_prefix("pc"))
            .iter()
            .all(|k| !k.contains("manifest"))
    );
    let wait = r.periodic_at.saturating_duration_since(Instant::now());
    assert!(
        wait > Duration::from_secs(60),
        "按同步间隔检查，不按 30 秒退避：{wait:?}"
    );
}

#[test]
fn write_level_above_ours_pulls_only_and_tells_the_user() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let (mut r, rx) = pc_runner(d.path(), &mem);
    std::fs::write(d.path().join("user/config.toml"), "a = 1\n").unwrap();
    set_meta_levels(&mem, 1, FORMAT_LEVEL + 1);
    r.command(Op::SyncNow, &Value::Null).unwrap();
    round(&mut r, &rx);
    let st = r.status();
    assert_eq!(
        st.update_notice.as_deref(),
        Some(wind_sync::error::UPDATE_TO_WRITE)
    );
    assert!(
        mem.raw_get(&manifest::manifest_key("pc", 1)).is_none(),
        "不发布清单"
    );
    assert_eq!(meta_of(&mem).write_level, FORMAT_LEVEL + 1, "不动 meta");
    // 不能重置、移除设备
    let e = r
        .command(Op::ResetRemote, &json!({"confirm": true}))
        .unwrap_err();
    assert!(e.contains("更新到最新版本"), "{e}");
}

#[test]
fn reset_remote_is_a_new_library_and_gets_raised_again() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let (mut r, rx) = pc_runner(d.path(), &mem);
    r.command(Op::SyncNow, &Value::Null).unwrap();
    round(&mut r, &rx);
    assert_eq!(meta_of(&mem).read_level, FORMAT_LEVEL);
    r.command(Op::ResetRemote, &json!({"confirm": true}))
        .unwrap();
    assert_eq!(meta_of(&mem).read_level, 1, "重置后的新库从级别 1 开始");
    assert!(r.level_due().is_some(), "换了库要重新检查");
    r.command(Op::SyncNow, &Value::Null).unwrap();
    round(&mut r, &rx);
    assert_eq!(meta_of(&mem).read_level, FORMAT_LEVEL);
}

#[test]
fn rename_device_is_refused_when_write_level_above_ours() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let (mut r, rx) = pc_runner(d.path(), &mem);
    r.command(Op::SyncNow, &Value::Null).unwrap();
    round(&mut r, &rx);
    set_meta_levels(&mem, 1, FORMAT_LEVEL + 1);
    let before = mem.keys("windinput-sync/");
    let e = r
        .command(Op::RenameDevice, &json!({"id": "pc2"}))
        .unwrap_err();
    assert!(e.contains("更新到最新版本"), "{e}");
    assert_eq!(r.state.device, "pc");
    assert_eq!(mem.keys("windinput-sync/"), before, "远端原样");
}

/// 名册里的手机平台（安卓、鸿蒙）归移动端，其余归电脑：鸿蒙设备不能被当成电脑拉进桌面组。
#[test]
fn phone_platforms_are_mobile_class() {
    assert_eq!(class_of_platform("android"), DeviceClass::Mobile);
    assert_eq!(class_of_platform("harmonyos"), DeviceClass::Mobile);
    assert_eq!(class_of_platform("harmonyos_pc"), DeviceClass::Mobile);
    for p in ["windows", "macos", "linux", ""] {
        assert_eq!(class_of_platform(p), DeviceClass::Desktop, "{p}");
    }
}

/// 鸿蒙的电脑形态在名册里另报平台名；别的平台不受「电脑形态」影响。
#[test]
fn harmonyos_desktop_form_reports_its_own_platform() {
    assert_eq!(roster_platform("harmonyos", true), "harmonyos_pc");
    assert_eq!(roster_platform("harmonyos", false), "harmonyos");
    assert_eq!(roster_platform("android", true), "android");
    assert_eq!(roster_platform("windows", false), "windows");
}

// ── 互通圈：key_shared 随每条密钥来路变化（设计 sync-clipboard.md §3.3） ──

fn stored_shared(r: &Runner) -> bool {
    Secrets::load(&*r.cfg.secrets).unwrap().key_shared
}

/// 本机生成的密钥是「自由」的；导入密钥、建库、重置远端都让它进圈（且落盘）；清除配置后归零。
#[test]
fn key_shared_follows_each_key_source() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = clip_only_runner(d.path());
    assert_eq!(r.status().key_state, "none");
    assert_eq!(r.status().circle, "");
    r.command(Op::CreateKeyLocal, &Value::Null).unwrap();
    assert!(
        !r.secrets.key_shared && !stored_shared(&r),
        "本机新生成：没给过别人"
    );
    assert_eq!(r.status().key_state, "free");

    // 有了存储后建库：密钥成了同步库的，别的设备凭它加入
    r.settings.backend = Some(test_target(TEST_URL));
    r.settings.enabled = true;
    r.command(Op::CreateKey, &Value::Null).unwrap();
    assert!(r.secrets.key_shared && stored_shared(&r), "建库");
    assert_eq!(r.status().key_state, "locked");

    r.command(Op::ResetRemote, &json!({"confirm": true}))
        .unwrap();
    assert!(
        r.secrets.key_shared && stored_shared(&r),
        "重置远端换的新钥也在库里"
    );

    r.command(Op::ClearConfig, &json!({"confirm": true}))
        .unwrap();
    assert!(!r.secrets.key_shared);
    assert_eq!(r.status().key_state, "none");
}

/// 导入同步密钥：密钥来自别的设备。
#[test]
fn import_key_marks_key_shared() {
    let d = tempfile::tempdir().unwrap();
    let (mem, key) = initialized_remote();
    let (mut r, _rx) = runner_with(d.path(), Box::new(MemFactory(mem)), None, "pc");
    r.command(Op::ImportKey, &json!({"key": key})).unwrap();
    assert!(r.secrets.key_shared && stored_shared(&r));
}

/// 导入配置文本：同上。
#[test]
fn import_link_marks_key_shared() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let (_a, link) = exporter(&d.path().join("a"), &mem);
    let mut b = fresh(&d.path().join("b"), &mem);
    b.command(
        Op::ImportLink,
        &json!({"link": link, "passphrase": "芝麻开门芝麻开门"}),
    )
    .unwrap();
    assert!(b.secrets.key_shared && stored_shared(&b));
}

/// 建库发布失败、退回旧密钥时，旧密钥的 key_shared 一并退回（本机生成的仍是「自由」）。
#[test]
fn failed_create_key_restores_key_shared() {
    let d = tempfile::tempdir().unwrap();
    let f = MetaPutFails(MemBackend::new());
    let (mut r, _rx) = runner_with(d.path(), Box::new(MetaPutFailsFactory(f)), None, "pc");
    r.settings.backend = None;
    r.command(Op::CreateKeyLocal, &Value::Null).unwrap();
    r.settings.backend = Some(test_target(TEST_URL));
    let before = r.secrets.clone();
    assert!(r.command(Op::CreateKey, &Value::Null).is_err());
    assert_eq!(r.secrets, before);
    assert!(!stored_shared(&r));
}

/// 圈号：同一把密钥恒定、由密钥单向派生；没有密钥为空。
#[test]
fn status_circle_is_derived_from_key() {
    let d = tempfile::tempdir().unwrap();
    let dek = Dek::generate();
    let (r, _rx) = runner_with(
        d.path(),
        Box::new(MemFactory(MemBackend::new())),
        Some(dek.clone()),
        "pc",
    );
    assert_eq!(r.status().circle, wind_lan::circle_id(&dek.lan_psk()));
    assert_eq!(r.status().circle.len(), 6);
}

fn weak_key() -> String {
    // base32 的 52 个 a 即 32 个零字节
    "a".repeat(52)
}

/// 建库用指定的密钥：回执与导出都是它；弱密钥被拒且不留任何本机状态。
#[test]
fn create_key_uses_given_key_and_rejects_weak() {
    let d = tempfile::tempdir().unwrap();
    let mem = MemBackend::new();
    let (mut r, _rx) = runner_with(d.path(), Box::new(MemFactory(mem.clone())), None, "pc");
    let e = r
        .command(Op::CreateKey, &json!({"key": weak_key()}))
        .unwrap_err();
    assert!(e.contains("太规律"), "{e}");
    assert!(r.secrets.dek.is_none() && !r.status().has_key);
    let e = r
        .command(Op::CreateKey, &json!({"key": "abc"}))
        .unwrap_err();
    assert!(e.contains("长度"), "{e}");

    let given = Dek::generate().to_key_string();
    let rep = r.command(Op::CreateKey, &json!({"key": given})).unwrap();
    assert_eq!(rep["key"], json!(given));
    assert_eq!(
        r.command(Op::ExportKey, &Value::Null).unwrap()["key"],
        json!(given)
    );
    assert!(r.status().joined);
}

/// 本机已有未绑定存储的密钥时，建库指定另一把：按换密钥处理，用指定的。
#[test]
fn create_key_given_differs_from_local_key() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = runner_with(
        d.path(),
        Box::new(MemFactory(MemBackend::new())),
        Some(Dek::generate()),
        "pc",
    );
    let given = Dek::generate().to_key_string();
    let rep = r.command(Op::CreateKey, &json!({"key": given})).unwrap();
    assert_eq!(rep["key"], json!(given));
}

/// 重置远端可指定新密钥；弱密钥在动任何状态前就被拒。
#[test]
fn reset_remote_uses_given_key_and_rejects_weak_before_any_change() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = runner_with(
        d.path(),
        Box::new(MemFactory(MemBackend::new())),
        None,
        "pc",
    );
    r.command(Op::CreateKey, &Value::Null).unwrap();
    let before = r.secrets.dek.clone();
    let e = r
        .command(
            Op::ResetRemote,
            &json!({"confirm": true, "key": weak_key()}),
        )
        .unwrap_err();
    assert!(e.contains("太规律"), "{e}");
    assert_eq!(r.secrets.dek, before);

    let given = Dek::generate().to_key_string();
    let rep = r
        .command(Op::ResetRemote, &json!({"confirm": true, "key": given}))
        .unwrap();
    assert_eq!(rep["key"], json!(given));
    assert_eq!(
        r.command(Op::ExportKey, &Value::Null).unwrap()["key"],
        json!(given)
    );
}

/// set_key：没有密钥 / 自由态直接设；相同不动；弱密钥拒绝且不改。
#[test]
fn set_key_none_and_free_set_directly() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = clip_only_runner(d.path());
    assert_eq!(r.status().key_state, "none");
    let e = r
        .command(Op::SetKey, &json!({"key": weak_key()}))
        .unwrap_err();
    assert!(e.contains("太规律"), "{e}");
    assert!(r.secrets.dek.is_none());

    let k1 = Dek::generate().to_key_string();
    let rep = r.command(Op::SetKey, &json!({"key": k1})).unwrap();
    assert_eq!(rep["same"], json!(false));
    assert_eq!(
        r.command(Op::ExportKey, &Value::Null).unwrap()["key"],
        json!(k1)
    );
    // 设了就算已共用
    assert_eq!(r.status().key_state, "circle");

    // 自由态（本机生成、没共用过）也直接设
    let d2 = tempfile::tempdir().unwrap();
    let (mut f, _rx) = clip_only_runner(d2.path());
    f.command(Op::CreateKeyLocal, &Value::Null).unwrap();
    assert_eq!(f.status().key_state, "free");
    f.command(Op::SetKey, &json!({"key": k1})).unwrap();
    assert_eq!(
        f.command(Op::ExportKey, &Value::Null).unwrap()["key"],
        json!(k1)
    );
}

/// 互联圈内换密钥要确认；相同密钥什么都不写；换后清掉存储核对结论。
#[test]
fn set_key_circle_needs_confirm_and_same_key_is_noop() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = clip_only_runner(d.path());
    let k1 = Dek::generate().to_key_string();
    r.command(Op::SetKey, &json!({"key": k1})).unwrap();
    assert_eq!(r.status().key_state, "circle");
    r.secrets.dek_backend_id = Some("lib".into());

    let rep = r.command(Op::SetKey, &json!({"key": k1})).unwrap();
    assert_eq!(rep, json!({"ok": true, "same": true}));
    assert_eq!(r.secrets.dek_backend_id.as_deref(), Some("lib"));

    let k2 = Dek::generate().to_key_string();
    let e = r.command(Op::SetKey, &json!({"key": k2})).unwrap_err();
    assert!(e.contains("confirm_leave_circle"), "{e}");
    assert_eq!(
        r.command(Op::ExportKey, &Value::Null).unwrap()["key"],
        json!(k1)
    );
    assert_eq!(r.secrets.dek_backend_id.as_deref(), Some("lib"));

    r.command(Op::SetKey, &json!({"key": k2, "confirm": true}))
        .unwrap();
    assert_eq!(
        r.command(Op::ExportKey, &Value::Null).unwrap()["key"],
        json!(k2)
    );
    assert!(r.secrets.dek_backend_id.is_none());
}

/// 锁定态（文件同步开着且有密钥）拒绝，并指明出路。
#[test]
fn set_key_locked_is_rejected_with_advice() {
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = runner(d.path());
    assert_eq!(r.status().key_state, "locked");
    let before = r.secrets.dek.clone();
    let e = r
        .command(Op::SetKey, &json!({"key": Dek::generate().to_key_string()}))
        .unwrap_err();
    assert!(e.contains("重置远端"), "{e}");
    assert_eq!(r.secrets.dek, before);
}

/// 取出明文链接（存储密码与同步密钥都在里面）。
fn plain_link(r: &mut Runner) -> String {
    r.command(Op::ExportLink, &json!({"passphrase": ""}))
        .unwrap()["link"]
        .as_str()
        .unwrap()
        .to_string()
}

/// `inspect_link` 默认不回密码与密钥；带 `reveal: true` 才额外回 `secret` 与 `key`，解析失败时不回。
#[test]
fn inspect_link_reveal_is_opt_in() {
    let d = tempfile::tempdir().unwrap();
    let (mut a, _rx) = runner_with(
        d.path(),
        Box::new(MemFactory(MemBackend::new())),
        None,
        "pc",
    );
    a.command(Op::CreateKey, &Value::Null).unwrap();
    let link = plain_link(&mut a);
    let key = a.dek().unwrap().to_key_string();

    let v = a.command(Op::InspectLink, &json!({"link": link})).unwrap();
    assert!(v.get("secret").is_none() && v.get("key").is_none(), "{v}");
    let v = a
        .command(Op::InspectLink, &json!({"link": link, "reveal": false}))
        .unwrap();
    assert!(v.get("secret").is_none() && v.get("key").is_none(), "{v}");

    let v = a
        .command(Op::InspectLink, &json!({"link": link, "reveal": true}))
        .unwrap();
    assert_eq!(v["secret"], "pw");
    assert_eq!(v["key"], json!(key));
    assert_eq!(v["backend"]["url"], TEST_URL);
    assert!(v["backend"].get("secret").is_none(), "{v}");

    let v = a
        .command(
            Op::InspectLink,
            &json!({"link": "windinput-sync#@@", "reveal": true}),
        )
        .unwrap();
    assert!(v.get("secret").is_none() && v.get("key").is_none(), "{v}");
}

/// 预览命令不写日志：密码与密钥只经回执回给本机界面。
#[test]
fn inspect_link_never_logs() {
    let src = include_str!("runner/commands.rs");
    let from = src.find("fn cmd_inspect_link").unwrap();
    let body = &src[from..from + src[from..].find("\n    }\n").unwrap()];
    assert!(!body.contains("log!"), "cmd_inspect_link 里不得写日志");
}

/// 导入时远端还没有库：报「远端还没有同步库」；界面用预览取到的密钥建库后，另一台凭它加入。
#[test]
fn revealed_key_creates_library_and_second_device_joins() {
    let d = tempfile::tempdir().unwrap();
    // 配置文本来自另一个远端（密钥与存储密码在里面）
    let (mut src, _rx) = runner_with(
        &d.path().join("src"),
        Box::new(MemFactory(MemBackend::new())),
        None,
        "src",
    );
    src.command(Op::CreateKey, &Value::Null).unwrap();
    let link = plain_link(&mut src);

    let empty = MemBackend::new();
    let (mut a, _rx_a) = runner_with(
        &d.path().join("a"),
        Box::new(MemFactory(empty.clone())),
        None,
        "a",
    );
    let e = a
        .command(Op::ImportLink, &json!({"link": link}))
        .unwrap_err();
    assert_eq!(e, "远端还没有同步库", "界面按这段文案识别");

    let v = a
        .command(Op::InspectLink, &json!({"link": link, "reveal": true}))
        .unwrap();
    let key = v["key"].as_str().unwrap().to_string();
    let rep = a.command(Op::CreateKey, &json!({"key": key})).unwrap();
    assert_eq!(rep["key"], json!(key), "沿用指定密钥");
    assert!(empty.raw_get(&manifest::meta_key()).is_some());

    let (mut b, _rx_b) = runner_with(
        &d.path().join("b"),
        Box::new(MemFactory(empty.clone())),
        None,
        "b",
    );
    b.command(Op::ImportKey, &json!({"key": key})).unwrap();
    assert!(b.status().joined);
}

/// 重置中途失败（meta 已删、新 meta 未写）：用同一把或新密钥再重置、或直接建库，都能成功。
#[test]
fn interrupted_reset_can_be_retried_or_replaced_by_create_key() {
    for retry_reset in [true, false] {
        let d = tempfile::tempdir().unwrap();
        let (mem, _key) = initialized_remote();
        for i in 0..5 {
            mem.raw_put(&format!("windinput-sync/v1/blobs/{i}"), vec![1]);
        }
        mem.raw_put("other/keep", vec![1]);
        let (mut r, _rx) = runner_with(d.path(), Box::new(MemFactory(mem.clone())), None, "pc");
        // 第 1 次 delete 是 meta，第 3 次落在逐个删对象的中途
        mem.fail_delete_nth(3, BackendError::Transient("断网（桩）".into()));
        let e = r
            .command(Op::ResetRemote, &json!({"confirm": true}))
            .unwrap_err();
        assert!(e.contains("断网"), "{e}");
        assert!(mem.raw_get(&manifest::meta_key()).is_none());
        assert!(r.secrets.dek.is_none(), "失败后本机密钥回滚");

        if retry_reset {
            let given = Dek::generate().to_key_string();
            let rep = r
                .command(Op::ResetRemote, &json!({"confirm": true, "key": given}))
                .unwrap();
            assert_eq!(rep["key"], json!(given));
        } else {
            r.command(Op::CreateKey, &Value::Null).unwrap();
        }
        assert!(mem.raw_get(&manifest::meta_key()).is_some());
        assert_eq!(mem.keys("other/").len(), 1);
        if retry_reset {
            assert!(mem.keys("windinput-sync/v1/blobs/").is_empty());
        }
    }
}

/// 存储限流：重置立即失败并给出限流文案（界面可据此提示稍后再试），本机密钥回滚。
#[test]
fn reset_remote_reports_rate_limit() {
    let d = tempfile::tempdir().unwrap();
    let (mem, _key) = initialized_remote();
    mem.raw_put("windinput-sync/v1/blobs/x", vec![1]);
    let (mut r, _rx) = runner_with(d.path(), Box::new(MemFactory(mem.clone())), None, "pc");
    mem.fail_delete_nth(2, BackendError::RateLimited("DELETE x: HTTP 429".into()));
    let e = r
        .command(Op::ResetRemote, &json!({"confirm": true}))
        .unwrap_err();
    assert!(e.starts_with(wind_sync::backend::RATE_LIMITED), "{e}");
    assert!(r.secrets.dek.is_none());
}

/// 长命令把阶段报给 core，结束后复位。
#[test]
fn long_commands_report_their_phase() {
    for (op, args, phase) in [
        (Op::ResetRemote, json!({"confirm": true}), "resetting"),
        (Op::CreateKey, Value::Null, "creating"),
    ] {
        let d = tempfile::tempdir().unwrap();
        let (mut r, _rx) = runner_with(
            d.path(),
            Box::new(MemFactory(MemBackend::new())),
            None,
            "pc",
        );
        let core = Arc::new(FakeCore::default());
        r.cfg.link = core.clone();
        r.handle(Input::Core(ToSync::Command { id: 1, op, args }));
        let phases: Vec<String> = core
            .sent
            .lock()
            .unwrap()
            .iter()
            .filter_map(|m| match m {
                FromSync::Status(s) => Some(s.phase.clone()),
                _ => None,
            })
            .collect();
        assert!(phases.iter().any(|p| p == phase), "{phase}: {phases:?}");
        assert_ne!(phases.last().map(String::as_str), Some(phase), "{phases:?}");
        assert_ne!(r.status().phase, phase);
    }
}
