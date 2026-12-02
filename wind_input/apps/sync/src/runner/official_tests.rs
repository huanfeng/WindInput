//! 官方同步后端接入：经假服务端跑完整的 Runner。

use super::*;
use crate::backends::NetFactory;
use crate::secrets::{FileSecretStore, Secrets};
use crate::testing::FakeCore;
use wind_sync::net::official::fake::FakeCloud;
use wind_sync::net::official::{OfficialBackend, OfficialConfig};

const ACCOUNT: &str = "a***@example.com";
const FILE: &str = "themes/t/a.toml";
const FREQ: &str = "data/pinyin/freq.table.yaml";
const FREQ_TEXT: &str = "---\ncolumns: [code, text, count, last_used]\nwind:\n  kind: freq\n  code_spacing: syllable\n  escape: true\n...\n# no comment\nni hao\t你好\t3\t100\n";

fn official(id: &str, account: &str) -> Target {
    Target::Official {
        account_id: id.into(),
        account: account.into(),
    }
}

fn settings(id: &str) -> SyncSettings {
    SyncSettings {
        enabled: true,
        backend: Some(official(id, ACCOUNT)),
        ..Default::default()
    }
}

/// 存储为 u1 的官方同步、机密里预置令牌的 Runner。
fn runner(dir: &Path, fake: &FakeCloud, name: &str) -> (Runner, Receiver<Input>) {
    std::fs::create_dir_all(dir.join("user")).unwrap();
    let state_dir = dir.join("state");
    let store = FileSecretStore::new(state_dir.join(crate::secrets::FILE_NAME));
    Secrets {
        password: Some(fake.token()),
        backend_id: backend_fingerprint(Some(&official("u1", ACCOUNT))),
        ..Default::default()
    }
    .save(&store)
    .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let cfg = Config {
        userdata_dir: dir.join("user"),
        secrets: Box::new(store),
        settings_file: state_dir.join(wind_sync_ipc::SETTINGS_FILE),
        state_dir,
        settings: SyncSettings {
            device_name: name.into(),
            ..settings("u1")
        },
        link: Arc::new(FakeCore::default()),
        factory: Box::new(NetFactory::new(fake.base())),
        timing: Timing::default(),
        watch: false,
        class: DeviceClass::Desktop,
        portable: false,
        device_hint: DeviceHint::default(),
        on_demand: false,
        api_base: fake.base(),
    };
    (Runner::new(cfg, tx), rx)
}

fn wait_round(rx: &Receiver<Input>) -> Box<Round> {
    loop {
        if let Input::RoundDone(x) = rx.recv_timeout(Duration::from_secs(20)).unwrap() {
            return x;
        }
    }
}

fn round(r: &mut Runner, rx: &Receiver<Input>) {
    r.start_round();
    let x = wait_round(rx);
    r.finish_round(*x);
}

fn write(dir: &Path, rel: &str, text: &str) {
    let p = dir.join("user").join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn read(dir: &Path, rel: &str) -> Option<String> {
    std::fs::read_to_string(dir.join("user").join(rel)).ok()
}

/// A 建库并同步一轮，B 加入并同步一轮。
fn pair(
    fake: &FakeCloud,
    da: &Path,
    db: &Path,
) -> ((Runner, Receiver<Input>), (Runner, Receiver<Input>)) {
    let (mut a, rxa) = runner(da, fake, "pc");
    a.command(Op::CreateKey, &Value::Null).unwrap();
    round(&mut a, &rxa);
    let (mut b, rxb) = runner(db, fake, "lap");
    let key = a.dek().unwrap().to_key_string();
    b.command(Op::ImportKey, &json!({ "key": key })).unwrap();
    b.command(Op::ConfirmIdentity, &Value::Null).unwrap();
    round(&mut b, &rxb);
    ((a, rxa), (b, rxb))
}

fn api(fake: &FakeCloud) -> OfficialBackend {
    OfficialBackend::new(&OfficialConfig {
        api_base: fake.base(),
        token: fake.token(),
        proxy_from_env: false,
    })
}

#[test]
fn fingerprint_and_library_id_follow_account_id() {
    let t = official("u1", ACCOUNT);
    assert_eq!(
        backend_fingerprint(Some(&t)).as_deref(),
        Some("official\nu1")
    );
    assert_eq!(library_id(Some(&t)), backend_fingerprint(Some(&t)));
    assert_eq!(
        backend_fingerprint(Some(&official("u1", "b***@example.com"))),
        backend_fingerprint(Some(&t)),
        "显示名不算"
    );
}

/// 官方同步的指纹不当旧格式迁移：机密原样保留。
#[test]
fn official_fingerprint_not_migrated() {
    let t = official("u1", ACCOUNT);
    assert!(legacy_ids(Some(&t)).is_empty());
    let mut s = Secrets {
        password: Some("tok".into()),
        backend_id: Some("official\nu1".into()),
        dek_backend_id: Some("official\nu1".into()),
        ..Default::default()
    };
    let before = s.clone();
    assert!(!migrate_fingerprints(&mut s, Some(&t)));
    assert_eq!(s, before);
}

#[test]
fn round_syncs_through_official_backend() {
    let fake = FakeCloud::start();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut a, rxa) = runner(da.path(), &fake, "pc");
    a.command(Op::CreateKey, &Value::Null).unwrap();
    write(da.path(), FILE, "a = 1\n");
    round(&mut a, &rxa);
    assert!(a.last_round.as_ref().unwrap().ok, "{:?}", a.status());

    let (mut b, rxb) = runner(db.path(), &fake, "lap");
    let key = a.dek().unwrap().to_key_string();
    b.command(Op::ImportKey, &json!({ "key": key })).unwrap();
    b.command(Op::ConfirmIdentity, &Value::Null).unwrap();
    round(&mut b, &rxb);
    assert!(b.last_round.as_ref().unwrap().ok, "{:?}", b.status());
    assert_eq!(read(db.path(), FILE).as_deref(), Some("a = 1\n"));
    assert_eq!(b.status().official.unwrap().state, "active");
}

/// 只读期：A 的本机改动不上传，B 先前的远端改动照样拉到；不算失败；名册里缺的本机信息也不补写。
#[test]
fn read_only_round_pulls_without_writes() {
    let fake = FakeCloud::start();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let ((mut a, rxa), (mut b, rxb)) = pair(&fake, da.path(), db.path());
    write(db.path(), "themes/t/b.toml", "b = 1\n");
    round(&mut b, &rxb);

    fake.set_state("read_only");
    write(da.path(), FILE, "a = 2\n");
    write(da.path(), FREQ, FREQ_TEXT);
    let keys = fake.keys();
    let puts = fake.put_requests().len();
    // 强制轮：学习数据也跑
    a.command(Op::SyncNow, &Value::Null).unwrap();
    round(&mut a, &rxa);
    let last = a.last_round.clone().unwrap();
    assert!(last.ok, "{last:?}");
    assert_eq!(last.uploaded, 0);
    assert_eq!(
        read(da.path(), "themes/t/b.toml").as_deref(),
        Some("b = 1\n")
    );
    assert_eq!(fake.keys(), keys, "只读期不得写远端");
    assert_eq!(
        fake.put_requests()[puts..],
        [] as [String; 0],
        "连申报都不发"
    );
    assert!(a.status().last_error.is_none(), "{:?}", a.status());
    assert_eq!(a.status().official.unwrap().state, "read_only");

    // B 的设备信息被删掉：只读期的轮次与改名都不补写
    let info = manifest::device_info_key("lap");
    api(&fake).delete(&info).unwrap();
    round(&mut b, &rxb);
    assert!(b.last_round.as_ref().unwrap().ok);
    b.on_settings(SyncSettings {
        device_name: "新名字".into(),
        ..b.settings.clone()
    });
    assert!(!fake.keys().contains(&info), "{:?}", fake.keys());
    assert_eq!(fake.put_requests()[puts..], [] as [String; 0]);

    // 恢复后 A 的改动照常传上去
    fake.set_state("active");
    round(&mut a, &rxa);
    assert!(a.last_round.as_ref().unwrap().uploaded > 0);
    round(&mut b, &rxb);
    assert_eq!(read(db.path(), FILE).as_deref(), Some("a = 2\n"));
}

/// 未开通（`none`）同样只拉取，不撞写入失败。
#[test]
fn not_activated_round_is_pull_only() {
    let fake = FakeCloud::start();
    let da = tempfile::tempdir().unwrap();
    let (mut a, rxa) = runner(da.path(), &fake, "pc");
    a.command(Op::CreateKey, &Value::Null).unwrap();
    round(&mut a, &rxa);
    fake.set_state("none");
    write(da.path(), FILE, "a = 1\n");
    let (keys, puts) = (fake.keys(), fake.put_requests().len());
    round(&mut a, &rxa);
    assert!(a.last_round.as_ref().unwrap().ok, "{:?}", a.status());
    assert_eq!(fake.keys(), keys);
    assert_eq!(fake.put_requests().len(), puts);
    assert_eq!(a.status().official.unwrap().state, "none");
}

/// 未开通时测试连接、初始化给「尚未开通」，不报「已到期只读」，也不建库。
#[test]
fn not_activated_test_and_init_say_not_activated() {
    let fake = FakeCloud::start();
    fake.set_state("none");
    let da = tempfile::tempdir().unwrap();
    let (mut a, _rx) = runner(da.path(), &fake, "pc");
    let e = a.command(Op::TestConnection, &Value::Null).unwrap_err();
    assert_eq!(e, wind_sync::backend::NOT_ACTIVATED);
    assert_eq!(a.status().official.unwrap().state, "none");
    let e = a.command(Op::CreateKey, &Value::Null).unwrap_err();
    assert_eq!(e, wind_sync::backend::NOT_ACTIVATED);
    assert!(fake.keys().is_empty());
    assert!(fake.put_requests().is_empty());
}

#[test]
fn quota_failure_backs_off_max_and_next_round_tight_gc() {
    let fake = FakeCloud::start();
    let da = tempfile::tempdir().unwrap();
    let (mut a, rxa) = runner(da.path(), &fake, "pc");
    a.command(Op::CreateKey, &Value::Null).unwrap();
    round(&mut a, &rxa);
    // 两小时前的无引用 blob：只有紧回收（1 小时）会删，平时的回收（7 天）不会
    let stale = manifest::blob_key(&"ab".repeat(32));
    fake.put_object(&stale, b"old", now_unix() - 7200);

    fake.set_usage(0, 1);
    write(da.path(), FILE, "a = 1\n");
    a.start_round();
    let x = wait_round(&rxa);
    let now = x.now;
    a.finish_round(*x);
    let err = a.status().last_error.unwrap_or_default();
    assert!(err.contains("云端空间已满"), "{err}");
    assert_eq!(a.state.retry.next_at - now, BACKOFF_MAX_SECS);
    assert!(a.state.quota_hit);
    assert!(
        a.periodic_at >= Instant::now() + Duration::from_secs(BACKOFF_MAX_SECS - 60),
        "空间满按最长间隔排下一轮"
    );
    assert!(fake.keys().contains(&stale), "失败轮不回收");

    fake.set_usage(0, u64::MAX);
    a.command(Op::SyncNow, &Value::Null).unwrap();
    round(&mut a, &rxa);
    assert!(a.last_round.as_ref().unwrap().ok, "{:?}", a.status());
    assert!(!fake.keys().contains(&stale), "{:?}", fake.keys());
    assert!(!a.state.quota_hit);
}

/// 用量达到九成时开头先紧回收。
#[test]
fn near_full_account_triggers_tight_gc() {
    let fake = FakeCloud::start();
    let da = tempfile::tempdir().unwrap();
    let (mut a, rxa) = runner(da.path(), &fake, "pc");
    a.command(Op::CreateKey, &Value::Null).unwrap();
    round(&mut a, &rxa);
    let stale = manifest::blob_key(&"cd".repeat(32));
    fake.put_object(&stale, b"old", now_unix() - 7200);
    round(&mut a, &rxa);
    assert!(fake.keys().contains(&stale), "用量不高时不紧回收");
    fake.set_usage(900, 1000);
    round(&mut a, &rxa);
    assert!(!fake.keys().contains(&stale));
}

#[test]
fn unauthorized_halts_with_relogin() {
    let fake = FakeCloud::start();
    let da = tempfile::tempdir().unwrap();
    let (mut a, rxa) = runner(da.path(), &fake, "pc");
    a.command(Op::CreateKey, &Value::Null).unwrap();
    round(&mut a, &rxa);
    fake.revoke_all();
    round(&mut a, &rxa);
    let st = a.status();
    assert_eq!(st.phase, "halted", "{st:?}");
    assert_eq!(st.last_error.as_deref(), Some(wind_sync::RELOGIN));
}

#[test]
fn status_has_official_after_test_connection() {
    let fake = FakeCloud::start();
    fake.set_usage(5, 100);
    fake.set_dates(Some(1_900_000_000), None);
    let da = tempfile::tempdir().unwrap();
    let (mut a, _rx) = runner(da.path(), &fake, "pc");
    assert!(a.status().official.is_none());
    a.command(Op::TestConnection, &Value::Null).unwrap();
    let o = a.status().official.unwrap();
    assert_eq!((o.used, o.quota), (5, 100));
    assert_eq!(o.account, ACCOUNT);
    assert_eq!(o.state, "active");
    assert_eq!(o.expires_at, Some(1_900_000_000));
    assert!(o.manage_url.ends_with("/account"), "{}", o.manage_url);
    assert!(o.checked_at > 0);

    // 换成别的存储：官方同步一块清掉
    a.on_settings(SyncSettings {
        enabled: true,
        backend: Some(Target::Webdav {
            url: "http://127.0.0.1/x".into(),
            user: "u".into(),
        }),
        ..Default::default()
    });
    assert!(a.status().official.is_none());
}

/// 刷新空间占用直接取服务端用量，不遍历同步根。
#[test]
fn refresh_usage_uses_account_not_listing() {
    let fake = FakeCloud::start();
    let da = tempfile::tempdir().unwrap();
    let (mut a, rxa) = runner(da.path(), &fake, "pc");
    a.command(Op::CreateKey, &Value::Null).unwrap();
    round(&mut a, &rxa);
    fake.set_usage(5, 100);
    let before = fake.requests().len();
    a.command(Op::RefreshUsage, &Value::Null).unwrap();
    loop {
        if let i @ Input::UsageDone(_) = rxa.recv_timeout(Duration::from_secs(20)).unwrap() {
            a.handle(i);
            break;
        }
    }
    let u = a.status().usage.unwrap();
    let p = u.provider.unwrap();
    assert_eq!((u.total, p.used, p.quota), (5, 5, Some(100)));
    let reqs = fake.requests()[before..].to_vec();
    assert!(
        reqs.iter().all(|r| !r.contains("/v1/sync/list")),
        "{reqs:?}"
    );
}

/// 本轮上传后外层用量就是上传后的值，明细与它一致（开头取的那次早于上传）。
#[test]
fn round_shows_usage_after_its_uploads() {
    let fake = FakeCloud::start();
    let da = tempfile::tempdir().unwrap();
    let (mut a, rxa) = runner(da.path(), &fake, "pc");
    a.command(Op::CreateKey, &Value::Null).unwrap();
    round(&mut a, &rxa);
    let before = a.status().official.unwrap().used;
    write(da.path(), FILE, &"x = 1\n".repeat(200));
    round(&mut a, &rxa);
    let st = a.status();
    let used = st.official.unwrap().used;
    assert!(used > before, "{before} -> {used}");
    assert_eq!(used, fake.usage().0, "与服务端此刻一致");
    let u = st.usage.unwrap();
    assert_eq!(
        (u.total, u.provider.unwrap().used),
        (used, used),
        "明细同源"
    );
}

/// 手动刷新也更新外层用量。
#[test]
fn refresh_usage_updates_account_line() {
    let fake = FakeCloud::start();
    let da = tempfile::tempdir().unwrap();
    let (mut a, rxa) = runner(da.path(), &fake, "pc");
    a.command(Op::CreateKey, &Value::Null).unwrap();
    round(&mut a, &rxa);
    fake.set_usage(4096, 100_000);
    a.command(Op::RefreshUsage, &Value::Null).unwrap();
    loop {
        if let i @ Input::UsageDone(_) = rxa.recv_timeout(Duration::from_secs(20)).unwrap() {
            a.handle(i);
            break;
        }
    }
    let st = a.status();
    assert_eq!(st.official.unwrap().used, 4096);
    assert_eq!(st.usage.unwrap().total, 4096);
}

#[test]
fn fingerprint_keeps_token_for_same_account_only() {
    let fake = FakeCloud::start();
    let da = tempfile::tempdir().unwrap();
    let (mut a, _rx) = runner(da.path(), &fake, "pc");
    a.on_settings(SyncSettings {
        backend: Some(official("u1", "b***@example.com")),
        ..a.settings.clone()
    });
    assert_eq!(a.secrets.password, Some(fake.token()), "只改显示名不丢令牌");
    a.on_settings(SyncSettings {
        backend: Some(official("u2", ACCOUNT)),
        ..a.settings.clone()
    });
    assert_eq!(a.secrets.password, None);
    assert_eq!(a.secrets.backend_id, None);
}
