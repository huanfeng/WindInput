//! 同步引擎的边界情况：大批删除需确认、列举失败不当作空、崩溃重跑的 lamport 单调、并发建库、blob 已存在时的刷新与存在性查询、同日第二份冲突副本、吸收关系的传递、重置时跳过越界键。

use wind_sync::backend::{Backend, BackendError, MemBackend, ObjMeta};
use wind_sync::crypto::Dek;
use wind_sync::engine::{SyncCtx, SyncReport, sync_once};
use wind_sync::error::SyncError;
use wind_sync::local::{LocalError, LocalStore, MemLocal};
use wind_sync::manifest;
use wind_sync::remote;
use wind_sync::state::SyncState;

fn test_ns() -> wind_sync::scope::Namespace {
    wind_sync::scope::Namespace::new(wind_sync::DeviceClass::Desktop, "g")
}

const T0: u64 = 1_795_478_400; // 2026-11-24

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
    fn sync_with(&mut self, b: &MemBackend, ctx: &SyncCtx) -> Result<SyncReport, SyncError> {
        sync_once(b, &mut self.local, &mut self.state, &self.dek, ctx)
    }
    fn sync(&mut self, b: &MemBackend) -> Result<SyncReport, SyncError> {
        let mut ctx = SyncCtx::new(T0, test_ns());
        ctx.force = true;
        self.sync_with(b, &ctx)
    }
    fn ok(&mut self, b: &MemBackend) -> SyncReport {
        self.sync(b).expect("同步应成功")
    }
}

fn setup(n: usize) -> (MemBackend, Vec<Dev>) {
    let b = MemBackend::new();
    let dek = remote::init_remote(&b).unwrap();
    let devs = (0..n).map(|i| Dev::new(&format!("dev{i}"), &dek)).collect();
    (b, devs)
}

// ───────── 1. 大批量删除护栏 ─────────

#[test]
fn mass_deletion_is_halted_until_confirmed() {
    let (b, mut d) = setup(2);
    for i in 0..30 {
        d[0].local
            .set(&format!("themes/t{i}.json"), &format!("{i}"));
    }
    d[0].ok(&b);
    d[1].ok(&b);
    assert_eq!(d[1].local.files.len(), 30);

    d[0].local.files.clear(); // 用户目录被卸载/迁移
    let gens_before = b.keys(&manifest::devices_prefix());
    let e = d[0].sync(&b).unwrap_err();
    assert!(e.is_mass_deletion(), "{e:?}");
    assert_eq!(
        b.keys(&manifest::devices_prefix()),
        gens_before,
        "不得发墓碑"
    );
    d[1].ok(&b);
    assert_eq!(d[1].local.files.len(), 30, "其它设备不受影响");

    // 用户确认：解除停止态并放行
    d[0].state.retry.clear_halt();
    let mut ctx = SyncCtx::new(T0, test_ns());
    ctx.force = true;
    ctx.allow_mass_delete = true;
    let r = d[0].sync_with(&b, &ctx).unwrap();
    assert_eq!(r.deleted_remote.len(), 30);
}

#[test]
fn small_deletion_is_not_guarded() {
    let (b, mut d) = setup(1);
    for i in 0..5 {
        d[0].local.set(&format!("themes/t{i}.json"), "x");
    }
    d[0].ok(&b);
    d[0].local.files.clear();
    assert_eq!(d[0].ok(&b).deleted_remote.len(), 5);
}

struct FailList;
impl LocalStore for FailList {
    fn list(&self) -> Result<Vec<String>, LocalError> {
        Err(LocalError("磁盘不可读".into()))
    }
    fn read(&self, _: &str) -> Result<Option<Vec<u8>>, LocalError> {
        Ok(None)
    }
    fn write_batch(&mut self, _: &[(String, Vec<u8>)]) -> Result<(), LocalError> {
        Ok(())
    }
    fn delete(&mut self, _: &[String]) -> Result<(), LocalError> {
        Ok(())
    }
}

#[test]
fn local_list_failure_is_an_error_not_empty() {
    let (b, mut d) = setup(1);
    d[0].local.set("themes/a.json", "x");
    d[0].ok(&b);
    let mut ctx = SyncCtx::new(T0, test_ns());
    ctx.force = true;
    let dek = d[0].dek.clone();
    let r = sync_once(&b, &mut FailList, &mut d[0].state, &dek, &ctx);
    assert!(matches!(r, Err(SyncError::Local(_))));
    assert!(d[0].state.files.values().all(|e| !e.deleted));
}

// ───────── 2. 崩溃重跑不复用 lamport ─────────

#[test]
fn rerun_after_crash_does_not_reuse_lamport() {
    let (b, mut d) = setup(2);
    d[0].local.set("themes/x.json", "v1");
    let snapshot = d[0].state.clone();
    d[0].ok(&b); // 清单已写远端
    d[1].ok(&b);
    assert_eq!(d[1].local.text("themes/x.json").unwrap(), "v1");
    // 崩溃：状态库没提交；用户又改了内容
    d[0].state = snapshot;
    d[0].local.set("themes/x.json", "v2");
    d[0].ok(&b);
    d[1].ok(&b);
    assert_eq!(d[1].local.text("themes/x.json").unwrap(), "v2");
}

#[test]
fn crash_rerun_with_idle_observer_keeps_lamport_monotonic() {
    let (b, mut d) = setup(2);
    d[0].local.set("themes/x.json", "v1");
    let snapshot = d[0].state.clone();
    d[0].ok(&b);
    d[1].ok(&b); // Z 拉取，无本地改动
    // 抹掉 Z 的清单：只剩 A 自己的清单记录着已用过的 lamport
    for k in b.keys("windinput-sync/v1/devices/dev1/") {
        b.delete(&k).unwrap();
    }
    d[0].state = snapshot;
    d[0].local.set("themes/x.json", "v2");
    d[0].ok(&b);
    assert!(d[0].state.files["desktop/themes/x.json"].lamport >= 2);
    d[1].ok(&b);
    assert_eq!(d[1].local.text("themes/x.json").unwrap(), "v2");
}

// ───────── 3. 并发首次初始化 ─────────

/// 我方 put meta 之后，另一台设备紧接着覆盖它。
struct RacingMeta {
    inner: MemBackend,
}
impl Backend for RacingMeta {
    fn list(&self, p: &str) -> Result<Vec<ObjMeta>, BackendError> {
        self.inner.list(p)
    }
    fn get(&self, k: &str) -> Result<Option<Vec<u8>>, BackendError> {
        self.inner.get(k)
    }
    fn put(&self, k: &str, v: &[u8]) -> Result<(), BackendError> {
        self.inner.put(k, v)?;
        if k == manifest::meta_key() {
            let other = wind_sync::crypto::Meta::new(&Dek::generate()).to_json();
            self.inner.put(k, &other)?;
        }
        Ok(())
    }
    fn delete(&self, k: &str) -> Result<(), BackendError> {
        self.inner.delete(k)
    }
}

#[test]
fn concurrent_init_loser_gets_error() {
    let b = RacingMeta {
        inner: MemBackend::new(),
    };
    let r = remote::init_remote(&b);
    assert_eq!(r.unwrap_err(), SyncError::AlreadyInitialized);
}

// ───────── 4. GC 与跳过旧 blob ─────────

#[test]
fn old_existing_blob_is_refreshed_on_upload() {
    let (b, mut d) = setup(1);
    b.set_now(1000);
    d[0].local.set("themes/x.json", "v1");
    let snapshot = d[0].state.clone();
    d[0].ok(&b);
    d[0].state = snapshot; // 状态库没提交，重跑会再次上传同一 blob
    b.set_now(T0);
    d[0].ok(&b);
    let blobs = b.list(&manifest::blobs_prefix()).unwrap();
    assert_eq!(blobs.len(), 1);
    assert_eq!(blobs[0].modified, Some(T0), "旧 blob 要刷新时间，防被 GC");
}

fn blobs_listed(b: &MemBackend) -> usize {
    b.calls()
        .list_prefixes
        .iter()
        .filter(|p| **p == manifest::blobs_prefix())
        .count()
}

#[test]
fn few_blobs_use_stat_not_list() {
    let (b, mut d) = setup(1);
    for i in 0..3 {
        d[0].local
            .set(&format!("themes/t{i}.json"), &format!("v{i}"));
    }
    b.reset_calls();
    d[0].ok(&b);
    assert_eq!(blobs_listed(&b), 0, "少量 blob 不应列举 blobs/");
    assert_eq!(b.calls().stat, 3, "每个待传 blob 一次 stat");
    assert_eq!(b.keys(&manifest::blobs_prefix()).len(), 3);
}

#[test]
fn many_blobs_use_one_list_not_stat() {
    let (b, mut d) = setup(1);
    for i in 0..40 {
        d[0].local
            .set(&format!("themes/t{i}.json"), &format!("v{i}"));
    }
    b.reset_calls();
    d[0].ok(&b);
    assert_eq!(blobs_listed(&b), 1, "超过阈值一次 list");
    assert_eq!(b.calls().stat, 0);
    assert_eq!(b.keys(&manifest::blobs_prefix()).len(), 40);
}

#[test]
fn fresh_existing_blob_is_not_reuploaded_by_stat_path() {
    let (b, mut d) = setup(1);
    b.set_now(T0);
    d[0].local.set("themes/x.json", "v1");
    let snapshot = d[0].state.clone();
    d[0].ok(&b);
    d[0].state = snapshot;
    let blob_puts = b.calls().put;
    b.reset_calls();
    d[0].ok(&b);
    assert_eq!(b.calls().stat, 1);
    // 只可能多出清单的 put，blob 不重传
    assert!(b.calls().put <= 1, "{:?} (前次 {blob_puts})", b.calls());
    let blobs = b.list(&manifest::blobs_prefix()).unwrap();
    assert_eq!(blobs[0].modified, Some(T0));
}

#[test]
fn old_existing_blob_is_refreshed_on_list_path() {
    // 超过阈值走 list 路径：旧 blob 同样要刷新
    let (b, mut d) = setup(1);
    b.set_now(1000);
    for i in 0..40 {
        d[0].local
            .set(&format!("themes/t{i}.json"), &format!("v{i}"));
    }
    let snapshot = d[0].state.clone();
    d[0].ok(&b);
    d[0].state = snapshot;
    b.set_now(T0);
    b.reset_calls();
    d[0].ok(&b);
    assert_eq!(blobs_listed(&b), 1);
    let blobs = b.list(&manifest::blobs_prefix()).unwrap();
    assert_eq!(blobs.len(), 40);
    assert!(
        blobs.iter().all(|o| o.modified == Some(T0)),
        "旧 blob 要刷新"
    );
}

// ───────── 5. 冲突副本不覆盖 ─────────

#[test]
fn second_same_day_conflict_does_not_overwrite_copy() {
    let (b, mut d) = setup(2);
    d[0].local.set("themes/x.json", "v0");
    d[0].ok(&b);
    d[1].ok(&b);
    d[0].local.set("themes/x.json", "from0");
    d[1].local.set("themes/x.json", "from1");
    d[0].ok(&b);
    d[1].ok(&b);
    d[0].ok(&b);
    d[0].local.set("themes/x.json", "from0b");
    d[0].ok(&b);
    d[1].local.set("themes/x.json", "from1b");
    d[1].ok(&b);
    let texts: Vec<String> = d[1]
        .local
        .files
        .iter()
        .filter(|(k, _)| k.contains("conflict"))
        .map(|(_, v)| String::from_utf8_lossy(v).into_owned())
        .collect();
    assert!(texts.contains(&"from0".to_string()), "{texts:?}");
    assert!(texts.contains(&"from0b".to_string()), "{texts:?}");
}

// ───────── 6. absorbed 传递 ─────────

#[test]
fn absorbed_is_transitive_across_later_edits() {
    let (b, mut d) = setup(3);
    d[0].local.set("themes/x.json", "v0");
    d[0].ok(&b);
    d[1].ok(&b);
    d[2].ok(&b);
    d[0].local.set("themes/x.json", "vA");
    d[0].ok(&b);
    d[2].local.set("themes/x.json", "vC");
    d[2].ok(&b); // 吸收 A，存副本
    d[2].local.set("themes/x.json", "vE");
    d[2].ok(&b);
    let r = d[1].ok(&b);
    assert!(r.conflicts.is_empty(), "{:?}", r.conflicts);
    assert_eq!(d[1].local.text("themes/x.json").unwrap(), "vE");
    assert_eq!(d[1].local.files.len(), 1, "C 当时生成的副本只留在 C 本机");
}

// ───────── 8. 键校验 ─────────

#[test]
fn reset_skips_traversal_keys() {
    let b = MemBackend::new();
    remote::init_remote(&b).unwrap();
    b.raw_put("windinput-sync/v1/../keep", vec![1]);
    b.raw_put("windinput-sync/v1/blobs/ok", vec![1]);
    remote::reset_remote(&b).unwrap();
    assert!(b.raw_get("windinput-sync/v1/../keep").is_some());
    assert!(b.raw_get("windinput-sync/v1/blobs/ok").is_none());
}

// ───────── 9. 批量签名钩子与配额 ─────────

#[test]
fn prepare_precedes_blob_uploads_in_batches() {
    let (b, mut d) = setup(1);
    b.set_wants_prepare(true);
    for i in 0..150 {
        d[0].local
            .set(&format!("themes/t{i}.json"), &format!("{i}"));
    }
    b.reset_calls();
    d[0].ok(&b);
    let calls = b.calls();
    let puts: Vec<&Vec<String>> = calls
        .prepare_batches
        .iter()
        .filter(|v| v.iter().all(|s| s.starts_with("put ")))
        .collect();
    let sizes: Vec<usize> = puts.iter().map(|v| v.len()).collect();
    assert_eq!(sizes, [100, 50]);
    // 每批预签名都紧挨在它那批 put 之前
    let marks: Vec<usize> = calls
        .ops
        .iter()
        .enumerate()
        .filter(|(_, o)| o.starts_with("prepare put "))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(marks.len(), 2, "{:?}", calls.ops);
    for (batch, at) in puts.iter().zip(&marks) {
        assert_eq!(calls.ops[*at], format!("prepare put {}", batch.len()));
        let following = &calls.ops[at + 1..at + 1 + batch.len()];
        let want: Vec<String> = batch.to_vec();
        assert_eq!(following, &want[..], "批次之后应依次 put 这批键");
    }
    assert_eq!(
        calls.ops.iter().filter(|o| o.contains("/blobs/")).count(),
        150
    );
}

#[test]
fn backend_without_prepare_uploads_one_by_one() {
    let (b, mut d) = setup(1);
    for i in 0..150 {
        d[0].local
            .set(&format!("themes/t{i}.json"), &format!("{i}"));
    }
    b.reset_calls();
    d[0].ok(&b);
    let calls = b.calls();
    assert!(
        !calls.ops.iter().any(|o| o.starts_with("prepare put ")),
        "{:?}",
        calls.prepare_batches
    );
    assert_eq!(
        calls
            .ops
            .iter()
            .filter(|o| o.starts_with("put ") && o.contains("/blobs/"))
            .count(),
        150
    );
}

/// 只看 blob 的 get 预签批次。
fn blob_get_batches(calls: &wind_sync::backend::Calls) -> Vec<Vec<String>> {
    calls
        .prepare_batches
        .iter()
        .filter(|v| {
            v.iter()
                .all(|s| s.starts_with("get ") && s.contains("/blobs/"))
        })
        .cloned()
        .collect()
}

#[test]
fn prepare_lists_blobs_to_download() {
    let (b, mut d) = setup(2);
    for i in 0..3 {
        d[0].local
            .set(&format!("themes/t{i}.json"), &format!("{i}"));
    }
    d[0].ok(&b);
    b.reset_calls();
    d[1].ok(&b);
    let calls = b.calls();
    let batches = blob_get_batches(&calls);
    assert_eq!(batches.len(), 1, "{:?}", calls.prepare_batches);
    let mut want: Vec<String> = b
        .keys(&manifest::blobs_prefix())
        .into_iter()
        .map(|k| format!("get {k}"))
        .collect();
    let mut got = batches[0].clone();
    want.sort();
    got.sort();
    assert_eq!(got.len(), 3);
    assert_eq!(got, want);
}

/// 大批下载按窗口预签：每批至多 SIGN_BATCH 个键，且紧挨在这批 get 之前，不在轮初一次签完。
#[test]
fn download_signing_is_windowed() {
    let (b, mut d) = setup(2);
    for i in 0..250 {
        d[0].local
            .set(&format!("themes/t{i}.json"), &format!("{i}"));
    }
    d[0].ok(&b);
    b.reset_calls();
    d[1].ok(&b);
    let calls = b.calls();
    let batches = blob_get_batches(&calls);
    let sizes: Vec<usize> = batches.iter().map(Vec::len).collect();
    assert_eq!(sizes, [100, 100, 50]);
    let marks: Vec<usize> = calls
        .ops
        .iter()
        .enumerate()
        .filter(|(_, o)| o.starts_with("prepare get ") && *o != "prepare get 1")
        .map(|(i, _)| i)
        .collect();
    assert_eq!(marks.len(), 3, "{:?}", calls.ops);
    for (batch, at) in batches.iter().zip(&marks) {
        let following = &calls.ops[at + 1..at + 1 + batch.len()];
        assert_eq!(following, &batch[..], "批次之后应依次 get 这批键");
    }
}

/// 缓存未命中的设备清单先预签一次；缓存命中后不再预签。
#[test]
fn uncached_manifests_are_prepared() {
    let (b, mut d) = setup(2);
    d[0].local.set("themes/a.json", "a");
    d[0].ok(&b);
    b.reset_calls();
    d[1].ok(&b);
    let manifest_batches = |calls: &wind_sync::backend::Calls| -> Vec<Vec<String>> {
        calls
            .prepare_batches
            .iter()
            .filter(|v| v.iter().all(|s| s.contains("/devices/")))
            .cloned()
            .collect()
    };
    let gens = b.keys(&manifest::devices_prefix());
    let dev0_top = gens
        .iter()
        .filter(|k| manifest::parse_manifest_key(k).is_some_and(|(dev, _)| dev == "dev0"))
        .max_by_key(|k| manifest::parse_manifest_key(k).map(|(_, g)| g))
        .unwrap()
        .clone();
    assert_eq!(
        manifest_batches(&b.calls()),
        vec![vec![format!("get {dev0_top}")]]
    );
    // dev1 刚写过自己的清单；dev0 没变，下一轮 dev0 命中缓存，只预签本设备的
    b.reset_calls();
    d[1].ok(&b);
    let batches = manifest_batches(&b.calls());
    assert_eq!(batches.len(), 1, "{batches:?}");
    assert!(
        batches[0].iter().all(|s| s.contains("/dev1/")),
        "{batches:?}"
    );
}

#[test]
fn quota_full_sets_flag_and_success_clears_it() {
    use wind_sync::backend::QuotaReason;
    let (b, mut d) = setup(1);
    d[0].local.set("themes/a.json", "a");
    b.fail_put_nth(1, BackendError::Quota(QuotaReason::Full));
    assert!(d[0].sync(&b).is_err());
    assert!(d[0].state.quota_hit);
    assert_eq!(d[0].state.retry.next_at, T0 + 1800);
    d[0].ok(&b);
    assert!(!d[0].state.quota_hit);
}

#[test]
fn quota_read_only_does_not_set_flag() {
    use wind_sync::backend::QuotaReason;
    let (b, mut d) = setup(1);
    d[0].local.set("themes/a.json", "a");
    b.fail_put_nth(1, BackendError::Quota(QuotaReason::ReadOnly));
    assert!(d[0].sync(&b).is_err());
    assert!(!d[0].state.quota_hit);
}

#[test]
fn quota_read_only_after_full_keeps_flag() {
    use wind_sync::backend::QuotaReason;
    let (b, mut d) = setup(1);
    d[0].local.set("themes/a.json", "a");
    b.fail_put_nth(1, BackendError::Quota(QuotaReason::Full));
    assert!(d[0].sync(&b).is_err());
    assert!(d[0].state.quota_hit);
    b.fail_put_nth(1, BackendError::Quota(QuotaReason::ReadOnly));
    assert!(d[0].sync(&b).is_err());
    assert!(d[0].state.quota_hit, "只读失败不能清掉满额标记");
}

fn blob_key_of(dek: &Dek, content: &str) -> String {
    let h = wind_sync::crypto::content_hash(content.as_bytes());
    manifest::blob_key(&wind_sync::crypto::blob_id(&dek.files_key(), &h))
}

#[test]
fn prepare_lists_base_and_remote_for_merge() {
    let (b, mut d) = setup(2);
    d[0].local.set("config.toml", "a = 1\n");
    d[0].ok(&b);
    d[1].ok(&b);
    d[0].local.set("config.toml", "a = 1\nb = 2\n");
    d[1].local.set("config.toml", "a = 1\nc = 3\n");
    d[0].ok(&b);
    b.reset_calls();
    let r = d[1].ok(&b);
    assert_eq!(r.merged, vec!["config.toml".to_string()]);
    let calls = b.calls();
    let gets = blob_get_batches(&calls);
    assert_eq!(gets.len(), 1, "{:?}", calls.prepare_batches);
    let dek = d[1].dek.clone();
    let mut want = vec![
        format!("get {}", blob_key_of(&dek, "a = 1\n")),
        format!("get {}", blob_key_of(&dek, "a = 1\nb = 2\n")),
    ];
    let mut got = gets[0].clone();
    want.sort();
    got.sort();
    assert_eq!(got, want);
}

// ───────── 10. 只拉取轮与紧回收 ─────────

fn remote_path(local: &str) -> String {
    wind_sync::scope::to_remote(local, &test_ns())
}

fn pull_only_ctx() -> SyncCtx {
    let mut ctx = SyncCtx::new(T0, test_ns());
    ctx.force = true;
    ctx.pull_only = true;
    ctx
}

fn orphan_blob() -> String {
    format!("{}{}", manifest::blobs_prefix(), "0".repeat(64))
}

/// d0 本机新增 c、改了 d；d1 远端改了 a、删了 b。之后 d0 跑一轮只拉取。
fn pull_only_scenario() -> (MemBackend, Vec<Dev>, String, SyncReport) {
    let (b, mut d) = setup(2);
    for f in ["a", "b", "d"] {
        d[0].local.set(&format!("themes/{f}.json"), "v0");
    }
    d[0].ok(&b);
    d[1].ok(&b);
    d[1].local.set("themes/a.json", "a1");
    d[1].local.files.remove("themes/b.json");
    d[1].ok(&b);
    d[0].local.set("themes/c.json", "c0");
    d[0].local.set("themes/d.json", "d1");
    let old_d = d[0].state.files[&remote_path("themes/d.json")].hash.clone();
    b.raw_put(&orphan_blob(), vec![1]); // 无引用且很旧
    b.reset_calls();
    let mut ctx = pull_only_ctx();
    ctx.tight_gc = true; // 只拉取轮不回收
    let r = d[0].sync_with(&b, &ctx).expect("只拉取轮应成功");
    (b, d, old_d, r)
}

#[test]
fn pull_only_applies_remote_changes_only() {
    let (b, d, old_d, _) = pull_only_scenario();
    let calls = b.calls();
    assert_eq!(calls.put, 0, "{:?}", calls.ops);
    assert_eq!(calls.delete, 0, "{:?}", calls.ops);
    assert!(b.raw_get(&orphan_blob()).is_some(), "只拉取轮不回收");
    assert_eq!(d[0].local.text("themes/a.json").unwrap(), "a1");
    assert!(!d[0].local.files.contains_key("themes/b.json"));
    assert_eq!(d[0].local.text("themes/c.json").unwrap(), "c0");
    assert_eq!(d[0].local.text("themes/d.json").unwrap(), "d1");
    let own: Vec<String> = b.keys(&format!("{}dev0/", manifest::devices_prefix()));
    assert_eq!(own.len(), 1, "不得写新清单代：{own:?}");
    let st = &d[0].state;
    assert!(!st.files.contains_key(&remote_path("themes/c.json")));
    assert_eq!(st.files[&remote_path("themes/d.json")].hash, old_d);
    assert!(st.files[&remote_path("themes/b.json")].deleted);
    assert_eq!(st.gen_, 1);
    let mut pending = st.pending.clone();
    pending.sort();
    assert_eq!(
        pending,
        vec![remote_path("themes/c.json"), remote_path("themes/d.json")]
    );
}

#[test]
fn pull_only_keeps_local_when_both_changed() {
    let (b, mut d) = setup(2);
    d[0].local.set("themes/x.json", "v0");
    d[0].ok(&b);
    d[1].ok(&b);
    d[1].local.set("themes/x.json", "remote");
    d[1].ok(&b);
    d[0].local.set("themes/x.json", "local");
    let before = d[0].state.files[&remote_path("themes/x.json")].clone();
    let r = d[0].sync_with(&b, &pull_only_ctx()).unwrap();
    assert!(r.conflicts.is_empty(), "{:?}", r.conflicts);
    assert_eq!(d[0].local.text("themes/x.json").unwrap(), "local");
    assert_eq!(d[0].local.files.len(), 1, "不出冲突副本");
    assert_eq!(d[0].state.files[&remote_path("themes/x.json")], before);
    assert_eq!(d[0].state.pending, vec![remote_path("themes/x.json")]);
}

#[test]
fn writes_resume_after_pull_only() {
    let (b, mut d, _, _) = pull_only_scenario();
    let r = d[0].ok(&b);
    let mut up = r.uploaded.clone();
    up.sort();
    assert_eq!(up, vec!["themes/c.json", "themes/d.json"]);
    assert!(d[0].state.pending.is_empty());
    for c in ["c0", "d1"] {
        let k = blob_key_of(&d[0].dek, c);
        assert!(b.raw_get(&k).is_some(), "缺 blob {c}");
    }
    d[1].ok(&b);
    assert_eq!(d[1].local.text("themes/c.json").unwrap(), "c0");
    assert_eq!(d[1].local.text("themes/d.json").unwrap(), "d1");
    assert_eq!(d[1].local.text("themes/a.json").unwrap(), "a1");
}

#[test]
fn pull_only_success_keeps_quota_hit() {
    let (b, mut d) = setup(1);
    d[0].local.set("themes/a.json", "a");
    d[0].state.quota_hit = true;
    d[0].sync_with(&b, &pull_only_ctx()).unwrap();
    assert!(d[0].state.quota_hit);
    d[0].ok(&b);
    assert!(!d[0].state.quota_hit);
}

#[test]
fn tight_gc_runs_first_with_one_hour_age() {
    let (b, mut d) = setup(1);
    d[0].local.set("themes/a.json", "a");
    b.set_now(T0 - 7200);
    d[0].ok(&b); // 被清单引用、早于 T0-3601 的 blob
    let kept = blob_key_of(&d[0].dek, "a");
    let old = format!("{}{}", manifest::blobs_prefix(), "0".repeat(64));
    let young = format!("{}{}", manifest::blobs_prefix(), "1".repeat(64));
    b.set_now(T0 - 3601);
    b.raw_put(&old, vec![1]);
    b.set_now(T0 - 10);
    b.raw_put(&young, vec![1]);
    b.set_now(T0);
    d[0].local.set("themes/b.json", "b");
    b.reset_calls();
    let mut ctx = SyncCtx::new(T0, test_ns());
    ctx.force = true;
    ctx.tight_gc = true;
    let r = d[0].sync_with(&b, &ctx).unwrap();
    assert!(b.raw_get(&old).is_none(), "超过一小时的应回收");
    assert!(b.raw_get(&young).is_some(), "不到一小时的保留");
    assert!(b.raw_get(&kept).is_some(), "仍被引用的不回收");
    assert_eq!(r.gc_removed, 1);
    let ops = b.calls().ops;
    let first_del = ops.iter().position(|o| o.starts_with("delete ")).unwrap();
    let first_put = ops.iter().position(|o| o.starts_with("put ")).unwrap();
    assert!(first_del < first_put, "{ops:?}");
}

#[test]
fn needs_tight_gc_thresholds() {
    use wind_sync::backend::{AccountState, AccountStatus};
    use wind_sync::engine::needs_tight_gc;
    let acct = |used, quota| AccountStatus {
        used,
        quota,
        state: AccountState::Active,
        expires_at: None,
        purge_at: None,
        manage_url: String::new(),
    };
    assert!(needs_tight_gc(Some(&acct(90, 100)), false));
    assert!(!needs_tight_gc(Some(&acct(89, 100)), false));
    assert!(needs_tight_gc(Some(&acct(0, 100)), true));
    assert!(!needs_tight_gc(Some(&acct(0, 0)), false));
    assert!(!needs_tight_gc(None, false));
    assert!(needs_tight_gc(None, true));
    // 大配额不溢出
    assert!(!needs_tight_gc(Some(&acct(0, u64::MAX)), false));
    assert!(needs_tight_gc(Some(&acct(u64::MAX, u64::MAX)), false));
}

#[test]
fn pull_only_unless_account_active() {
    use wind_sync::backend::{AccountState, AccountStatus};
    use wind_sync::engine::needs_pull_only;
    let acct = |state| AccountStatus {
        used: 0,
        quota: 100,
        state,
        expires_at: None,
        purge_at: None,
        manage_url: String::new(),
    };
    assert!(!needs_pull_only(Some(&acct(AccountState::Active))));
    assert!(needs_pull_only(Some(&acct(AccountState::ReadOnly))));
    assert!(needs_pull_only(Some(&acct(AccountState::NotActivated))));
    assert!(needs_pull_only(Some(&acct(AccountState::Other(
        "purged".into()
    )))));
    assert!(!needs_pull_only(None), "非账号型后端照常读写");
}
