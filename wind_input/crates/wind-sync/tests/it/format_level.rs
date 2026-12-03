//! 远端格式级别（docs/design/sync-format-compat.md）与 blob 压缩（sync-compression.md）。

use wind_sync::backend::MemBackend;
use wind_sync::crypto::{Dek, FORMAT_LEVEL, Meta};
use wind_sync::devices;
use wind_sync::engine::{SyncCtx, SyncReport, sync_once};
use wind_sync::error::{SyncError, UPDATE_TO_READ, UPDATE_TO_WRITE};
use wind_sync::local::MemLocal;
use wind_sync::manifest;
use wind_sync::remote;
use wind_sync::state::SyncState;

const T0: u64 = 1_795_478_400;

fn ns() -> wind_sync::scope::Namespace {
    wind_sync::scope::Namespace::new(wind_sync::DeviceClass::Desktop, "g")
}

struct Dev {
    local: MemLocal,
    state: SyncState,
    dek: Dek,
}

impl Dev {
    fn new(name: &str, dek: &Dek) -> Dev {
        Dev {
            local: MemLocal::new(),
            state: SyncState::new(name),
            dek: dek.clone(),
        }
    }
    fn sync(&mut self, b: &MemBackend) -> Result<SyncReport, SyncError> {
        let mut ctx = SyncCtx::new(T0, ns());
        ctx.force = true;
        sync_once(b, &mut self.local, &mut self.state, &self.dek, &ctx)
    }
}

fn setup() -> (MemBackend, Dek) {
    let b = MemBackend::new();
    let dek = remote::init_remote(&b).unwrap();
    (b, dek)
}

fn set_levels(b: &MemBackend, read: u32, write: u32) {
    let mut m = Meta::from_json(&b.raw_get(&manifest::meta_key()).unwrap()).unwrap();
    m.read_level = read;
    m.write_level = write;
    b.raw_put(&manifest::meta_key(), m.to_json());
}

fn blob_versions(b: &MemBackend) -> Vec<u8> {
    b.keys(&manifest::blobs_prefix())
        .iter()
        .map(|k| b.raw_get(k).unwrap()[0])
        .collect()
}

fn dict() -> String {
    "nihao\t你好\t100\n".repeat(300)
}

#[test]
fn level_one_library_writes_plain_blobs() {
    let (b, dek) = setup();
    let mut a = Dev::new("a", &dek);
    a.local.set("data/user.dict.yaml", &dict());
    a.sync(&b).unwrap();
    assert_eq!(blob_versions(&b), vec![1]);
}

#[test]
fn level_two_library_writes_compressed_blobs_readable_elsewhere() {
    let (b, dek) = setup();
    assert!(remote::raise_level(&b, &dek, 2).unwrap());
    let mut a = Dev::new("a", &dek);
    a.local.set("data/user.dict.yaml", &dict());
    a.local.set("config.toml", "a = 1\n");
    a.sync(&b).unwrap();
    let mut v = blob_versions(&b);
    v.sort();
    assert_eq!(v, vec![1, 2], "小文件仍是 v1，大文本压缩成 v2");
    let mut c = Dev::new("c", &dek);
    c.sync(&b).unwrap();
    assert_eq!(c.local.text("data/user.dict.yaml").unwrap(), dict());
    assert_eq!(c.local.text("config.toml").unwrap(), "a = 1\n");
}

#[test]
fn mixed_plain_and_compressed_blobs_sync_together() {
    let (b, dek) = setup();
    let mut a = Dev::new("a", &dek);
    a.local.set("data/a.dict.yaml", &dict());
    a.sync(&b).unwrap();
    remote::raise_level(&b, &dek, 2).unwrap();
    a.local.set("data/b.dict.yaml", &format!("{}x\n", dict()));
    a.sync(&b).unwrap();
    let mut v = blob_versions(&b);
    v.sort();
    assert_eq!(v, vec![1, 2]);
    let mut c = Dev::new("c", &dek);
    let r = c.sync(&b).unwrap();
    assert_eq!(r.downloaded.len(), 2);
}

#[test]
fn read_level_above_ours_stops_the_round_without_writing() {
    let (b, dek) = setup();
    let mut a = Dev::new("a", &dek);
    a.local.set("config.toml", "a = 1\n");
    set_levels(&b, FORMAT_LEVEL + 1, FORMAT_LEVEL + 1);
    b.reset_calls();
    let e = a.sync(&b).unwrap_err();
    assert_eq!(e, SyncError::NeedsUpdate(UPDATE_TO_READ.into()));
    assert!(e.is_update_required());
    assert_eq!(b.calls().put, 0);
    // 不计失败、不停止：更新后下一轮照常
    assert_eq!(a.state.retry.failures, 0);
    assert!(a.state.retry.halted.is_none());
    assert!(a.state.retry.due(T0));
}

#[test]
fn write_level_above_ours_pulls_only() {
    let (b, dek) = setup();
    let mut a = Dev::new("a", &dek);
    a.local.set("config.toml", "a = 1\n");
    a.sync(&b).unwrap();
    set_levels(&b, 1, FORMAT_LEVEL + 1);
    let mut c = Dev::new("c", &dek);
    c.local.set("themes/mine.toml", "x\n");
    b.reset_calls();
    let r = c.sync(&b).unwrap();
    assert_eq!(r.downloaded, vec!["config.toml".to_string()]);
    assert!(r.uploaded.is_empty());
    assert_eq!(r.update_notice.as_deref(), Some(UPDATE_TO_WRITE));
    assert_eq!(b.calls().put, 0, "只拉取：不传 blob、不写清单");
}

#[test]
fn too_new_blob_stops_instead_of_skipping_as_corrupt() {
    let (b, dek) = setup();
    let mut a = Dev::new("a", &dek);
    a.local.set("config.toml", "a = 1\n");
    a.sync(&b).unwrap();
    for k in b.keys(&manifest::blobs_prefix()) {
        let mut raw = b.raw_get(&k).unwrap();
        raw[0] = 9;
        b.raw_put(&k, raw);
    }
    let mut c = Dev::new("c", &dek);
    let e = c.sync(&b).unwrap_err();
    assert!(e.is_update_required(), "{e:?}");
    assert!(c.local.text("config.toml").is_none());
}

#[test]
fn raise_level_only_goes_up_and_checks_key() {
    let (b, dek) = setup();
    assert!(remote::raise_level(&b, &dek, 2).unwrap());
    assert!(!remote::raise_level(&b, &dek, 2).unwrap(), "幂等");
    assert!(!remote::raise_level(&b, &dek, 1).unwrap(), "不降级");
    let m = Meta::from_json(&b.raw_get(&manifest::meta_key()).unwrap()).unwrap();
    assert_eq!((m.read_level, m.write_level, m.format), (2, 2, 2));
    assert!(m.verify(&dek));
    assert!(remote::raise_level(&b, &Dek::generate(), 2).is_err());
    assert!(remote::raise_level(&b, &dek, FORMAT_LEVEL + 1).is_err());
}

#[test]
fn writing_commands_refuse_when_write_level_above_ours() {
    let (b, dek) = setup();
    let mut a = Dev::new("a", &dek);
    a.local.set("config.toml", "a = 1\n");
    a.sync(&b).unwrap();
    set_levels(&b, 1, FORMAT_LEVEL + 1);
    let before = b.keys("windinput-sync/");
    let need = |r: Result<_, SyncError>| r.unwrap_err().is_update_required();
    assert!(need(remote::reset_remote(&b).map(|_| ())));
    assert!(need(devices::remove_device(&b, "a").map(|_| ())));
    assert!(need(
        wind_sync::learn::lane::purge_device(&b, "a").map(|_| ())
    ));
    assert_eq!(b.keys("windinput-sync/"), before, "远端原样");
    // 设备信息照写（格式冻结，所有级别都读得懂）
    let info = devices::DeviceInfo {
        name: "a".into(),
        platform: "linux".into(),
        app_version: "0".into(),
        caps: vec![],
        last_seen: T0,
        group: String::new(),
        group_name: String::new(),
        group_name_at: 0,
        level: FORMAT_LEVEL,
    };
    devices::put_device_info(&b, &dek.devinfo_key(), "a", &info).unwrap();
}

fn info(level: u32) -> devices::DeviceInfo {
    devices::DeviceInfo {
        name: "x".into(),
        platform: "linux".into(),
        app_version: "0".into(),
        caps: vec![],
        last_seen: T0,
        group: String::new(),
        group_name: String::new(),
        group_name_at: 0,
        level,
    }
}

fn meta_levels(b: &MemBackend) -> (u32, u32) {
    let m = Meta::from_json(&b.raw_get(&manifest::meta_key()).unwrap()).unwrap();
    (m.read_level, m.write_level)
}

#[test]
fn raise_when_every_device_supports_the_level() {
    use wind_sync::level::{Raise, try_raise};
    let (b, dek) = setup();
    let mut a = Dev::new("a", &dek);
    a.local.set("config.toml", "a = 1\n");
    a.sync(&b).unwrap();
    // 本机 info 尚未写出：自己按已支持算
    devices::put_device_info(&b, &dek.devinfo_key(), "c", &info(FORMAT_LEVEL)).unwrap();
    assert_eq!(try_raise(&b, &dek, "a").unwrap(), Raise::Raised);
    assert_eq!(meta_levels(&b), (FORMAT_LEVEL, FORMAT_LEVEL));
    assert_eq!(
        b.levels_set(),
        vec![(FORMAT_LEVEL, FORMAT_LEVEL)],
        "先向服务端登记"
    );
    assert_eq!(try_raise(&b, &dek, "a").unwrap(), Raise::AtLevel);
}

#[test]
fn old_or_unknown_devices_block_the_raise() {
    use wind_sync::level::{Raise, try_raise};
    let (b, dek) = setup();
    let mut a = Dev::new("a", &dek);
    a.local.set("config.toml", "a = 1\n");
    a.sync(&b).unwrap();
    let mut c = Dev::new("c", &dek);
    c.sync(&b).unwrap(); // 有清单、无 info
    devices::put_device_info(&b, &dek.devinfo_key(), "d", &info(1)).unwrap();
    b.raw_put("windinput-sync/v1/learn/e/index.1", vec![1]); // 只有学习通道
    assert_eq!(
        try_raise(&b, &dek, "a").unwrap(),
        Raise::Blocked(vec!["c".into(), "d".into(), "e".into()])
    );
    assert_eq!(meta_levels(&b), (1, 1));
    assert!(b.levels_set().is_empty());
}

#[test]
fn server_refusal_leaves_meta_untouched() {
    use wind_sync::backend::LevelOutcome;
    use wind_sync::level::{Raise, try_raise};
    let (b, dek) = setup();
    b.set_level_outcome(LevelOutcome::DevicesOutdated(
        "办公室电脑（0.135.0）".into(),
    ));
    assert_eq!(
        try_raise(&b, &dek, "a").unwrap(),
        Raise::Refused("办公室电脑（0.135.0）".into())
    );
    assert_eq!(meta_levels(&b), (1, 1));
}

#[test]
fn raise_level_keeps_fields_it_does_not_know() {
    let (b, dek) = setup();
    let mut v: serde_json::Value =
        serde_json::from_slice(&b.raw_get(&manifest::meta_key()).unwrap()).unwrap();
    v["future"] = serde_json::json!({"x": 1});
    b.raw_put(&manifest::meta_key(), serde_json::to_vec(&v).unwrap());
    assert!(remote::raise_level(&b, &dek, 2).unwrap());
    let v: serde_json::Value =
        serde_json::from_slice(&b.raw_get(&manifest::meta_key()).unwrap()).unwrap();
    assert_eq!(v["future"], serde_json::json!({"x": 1}));
    assert_eq!(
        (v["read_level"].as_u64(), v["write_level"].as_u64()),
        (Some(2), Some(2))
    );
}

/// 读到 meta 之后它被删掉（另一台正在重置）：放弃，不把旧 meta 写回去。
#[test]
fn raise_level_gives_up_when_meta_changes_underneath() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use wind_sync::backend::{Backend, BackendError, ObjMeta};

    struct ResetAfterFirstRead<'a> {
        inner: &'a MemBackend,
        reads: AtomicUsize,
    }
    impl Backend for ResetAfterFirstRead<'_> {
        fn list(&self, prefix: &str) -> Result<Vec<ObjMeta>, BackendError> {
            self.inner.list(prefix)
        }
        fn get(&self, key: &str) -> Result<Option<Vec<u8>>, BackendError> {
            let r = self.inner.get(key);
            if key == manifest::meta_key() && self.reads.fetch_add(1, Ordering::SeqCst) == 0 {
                self.inner.delete(key)?;
            }
            r
        }
        fn put(&self, key: &str, bytes: &[u8]) -> Result<(), BackendError> {
            self.inner.put(key, bytes)
        }
        fn delete(&self, key: &str) -> Result<(), BackendError> {
            self.inner.delete(key)
        }
    }

    let (b, dek) = setup();
    let w = ResetAfterFirstRead {
        inner: &b,
        reads: AtomicUsize::new(0),
    };
    assert!(remote::raise_level(&w, &dek, 2).is_err());
    assert!(
        b.raw_get(&manifest::meta_key()).is_none(),
        "没有写回旧 meta"
    );
}

/// 读不懂的远端不能拿来覆盖本机：加入设备组、认领设备号都先过读级别。
#[test]
fn join_and_claim_refuse_when_read_level_above_ours() {
    let (b, dek) = setup();
    let mut a = Dev::new("a", &dek);
    a.local.set("config.toml", "a = 1\n");
    a.sync(&b).unwrap();
    set_levels(&b, FORMAT_LEVEL + 1, FORMAT_LEVEL + 1);
    let mut c = Dev::new("c", &dek);
    c.local.set("config.toml", "mine\n");
    let e = wind_sync::identity::join_group(
        &b,
        &mut c.local,
        &mut c.state,
        &dek,
        &ns(),
        wind_sync::identity::Overwrite::Theirs,
    )
    .unwrap_err();
    assert!(e.is_update_required(), "{e:?}");
    assert_eq!(c.local.text("config.toml").as_deref(), Some("mine\n"));
    let e = wind_sync::identity::claim_device(&b, &mut c.state, &dek, "a").unwrap_err();
    assert!(e.is_update_required(), "{e:?}");
}

/// 远端写入级别高于本机的只拉取轮没写过远端，不清「空间已满」标记。
#[test]
fn level_pull_only_round_keeps_quota_hit() {
    let (b, dek) = setup();
    let mut a = Dev::new("a", &dek);
    a.local.set("config.toml", "a = 1\n");
    a.sync(&b).unwrap();
    set_levels(&b, 1, FORMAT_LEVEL + 1);
    let mut c = Dev::new("c", &dek);
    c.state.quota_hit = true;
    c.sync(&b).unwrap();
    assert!(c.state.quota_hit);
}
