//! 官方同步后端对测试用假服务端（feature `fake-cloud`）的行为。
#![cfg(feature = "fake-cloud")]

use std::time::{Duration, Instant};
use wind_sync::backend::{
    AccountState, Backend, BackendError, PlannedOp, ProviderUsage, QuotaReason, RELOGIN,
};
use wind_sync::net::official::fake::FakeCloud;
use wind_sync::net::official::{OfficialBackend, OfficialConfig};

const P: &str = "windinput-sync/v1/";

fn backend(fake: &FakeCloud) -> OfficialBackend {
    OfficialBackend::new(&OfficialConfig {
        api_base: fake.base(),
        token: fake.token(),
        proxy_from_env: false,
    })
}

fn k(rest: &str) -> String {
    format!("{P}{rest}")
}

fn md5_b64(bytes: &[u8]) -> String {
    use base64::Engine;
    use md5::{Digest, Md5};
    base64::engine::general_purpose::STANDARD.encode(Md5::digest(bytes))
}

#[test]
fn roundtrip_put_get_list_stat_delete() {
    let fake = FakeCloud::start();
    fake.set_list_page(2);
    let b = backend(&fake);
    let keys = [k("blobs/a"), k("blobs/b c"), k("devices/d1/manifest.1")];
    for (i, key) in keys.iter().enumerate() {
        b.put(key, format!("v{i}").as_bytes()).unwrap();
    }
    for (i, key) in keys.iter().enumerate() {
        assert_eq!(b.get(key).unwrap(), Some(format!("v{i}").into_bytes()));
    }
    let mut want: Vec<String> = keys.to_vec();
    want.sort();
    assert_eq!(fake.keys(), want);

    let listed: Vec<String> = b.list(P).unwrap().into_iter().map(|o| o.key).collect();
    assert_eq!(listed, want);
    let blobs: Vec<String> = b
        .list(&k("blobs/"))
        .unwrap()
        .into_iter()
        .map(|o| o.key)
        .collect();
    assert_eq!(blobs, vec![k("blobs/a"), k("blobs/b c")]);

    let m = b.stat(&keys[0]).unwrap().unwrap();
    assert_eq!(m.key, keys[0]);
    assert_eq!(m.size, 2);
    assert!(m.modified.is_some());
    assert_eq!(b.stat(&k("blobs/none")).unwrap(), None);

    b.delete(&keys[0]).unwrap();
    assert_eq!(b.get(&keys[0]).unwrap(), None);
    b.delete(&keys[0]).unwrap();
}

#[test]
fn prepare_signs_once_per_100_then_uses_cache() {
    let fake = FakeCloud::start();
    let b = backend(&fake);
    let data: Vec<(String, Vec<u8>)> = (0..150)
        .map(|i| (k(&format!("blobs/{i:03}")), format!("x{i}").into_bytes()))
        .collect();
    let ops: Vec<PlannedOp<'_>> = data
        .iter()
        .map(|(key, bytes)| PlannedOp::Put { key, bytes })
        .collect();
    b.prepare(&ops).unwrap();
    assert_eq!(fake.sign_batches(), vec![100, 50]);
    for (key, bytes) in &data {
        b.put(key, bytes).unwrap();
    }
    assert_eq!(fake.sign_batches(), vec![100, 50]);
    assert_eq!(fake.keys().len(), 150);

    // 已缓存的不再签；get 另签
    b.prepare(&ops).unwrap();
    assert_eq!(fake.sign_batches(), vec![100, 50]);
    let gets: Vec<PlannedOp<'_>> = data.iter().map(|(key, _)| PlannedOp::Get(key)).collect();
    b.prepare(&gets[..3]).unwrap();
    assert_eq!(fake.sign_batches(), vec![100, 50, 3]);
    assert_eq!(b.get(&data[0].0).unwrap(), Some(data[0].1.clone()));
    assert_eq!(fake.sign_batches(), vec![100, 50, 3]);
}

#[test]
fn expired_url_resigns_once_then_transient() {
    let fake = FakeCloud::start();
    let b = backend(&fake);
    fake.expire_next_signed(1);
    b.put(&k("blobs/a"), b"1").unwrap();
    assert_eq!(fake.sign_batches().len(), 2);

    fake.expire_next_signed(1);
    assert_eq!(b.get(&k("blobs/a")).unwrap(), Some(b"1".to_vec()));
    assert_eq!(fake.sign_batches().len(), 4);

    fake.expire_next_signed(2);
    let e = b.put(&k("blobs/b"), b"2").unwrap_err();
    assert!(matches!(e, BackendError::Transient(_)), "{e:?}");
    assert_eq!(fake.sign_batches().len(), 6);
    assert!(!fake.keys().contains(&k("blobs/b")));
}

/// 断言错误分类。
type Check = fn(&BackendError) -> bool;

fn err_of<T: std::fmt::Debug>(r: Result<T, BackendError>) -> BackendError {
    r.unwrap_err()
}

#[test]
fn error_codes_map() {
    let fake = FakeCloud::start();
    let b = backend(&fake);
    let key = k("blobs/q");

    // 配额 / 只读在签名阶段回来
    fake.set_usage(100, 100);
    let put = [PlannedOp::Put {
        key: &key,
        bytes: b"x",
    }];
    assert_eq!(
        err_of(b.prepare(&put)),
        BackendError::Quota(QuotaReason::Full)
    );
    assert_eq!(
        err_of(b.put(&key, b"x")),
        BackendError::Quota(QuotaReason::Full)
    );
    fake.set_usage(0, 100);
    fake.set_state("read_only");
    assert_eq!(
        err_of(b.prepare(&put)),
        BackendError::Quota(QuotaReason::ReadOnly)
    );
    // 只读期纯 get 批次照常放行
    b.prepare(&[PlannedOp::Get(&key)]).unwrap();
    fake.set_state("active");

    for code in ["invalid_key", "too_large", "bad_request"] {
        fake.fail_next(
            400,
            &format!(r#"{{"error":{{"code":"{code}","message":"m"}}}}"#),
        );
        let e = err_of(b.put(&key, b"x"));
        assert!(matches!(e, BackendError::Fatal(_)), "{code}: {e:?}");
    }
    // 服务端按键校验，非同步根下的键回 invalid_key
    let e = err_of(b.put(".wind-sync-probe", b"x"));
    assert!(matches!(e, BackendError::Fatal(_)), "{e:?}");

    // 同步已关闭（与关闭并发的请求）：按登录失效处理
    fake.fail_next(
        403,
        r#"{"error":{"code":"sync_disabled","message":"官方同步已关闭"}}"#,
    );
    let e = err_of(b.put(&key, b"x"));
    assert_eq!(e, BackendError::Auth(RELOGIN.into()));

    // 兜底：未知码按状态码，非 JSON 体
    let cases: [(u16, &str, Check); 6] = [
        (401, "gateway", |e| *e == BackendError::Auth(RELOGIN.into())),
        (
            403,
            r#"{"error":{"code":"forbidden","message":"m"}}"#,
            |e| matches!(e, BackendError::Fatal(_)),
        ),
        (
            415,
            r#"{"error":{"code":"bad_content_type","message":"m"}}"#,
            |e| matches!(e, BackendError::Fatal(_)),
        ),
        (500, r#"{"error":{"code":"internal","message":"m"}}"#, |e| {
            matches!(e, BackendError::Transient(_))
        }),
        (502, "<html>bad gateway</html>", |e| {
            matches!(e, BackendError::Transient(_))
        }),
        (
            418,
            r#"{"error":{"code":"something_new","message":"m"}}"#,
            |e| matches!(e, BackendError::Fatal(_)),
        ),
    ];
    for (status, body, ok) in cases {
        fake.fail_next(status, body);
        let e = err_of(b.list(P));
        assert!(ok(&e), "{status} {body}: {e:?}");
    }

    assert_eq!(b.stat(&k("blobs/none")).unwrap(), None);

    // not_found 只在 stat / delete 表示不存在，其它端点按 Fatal，不把 NotFound 漏给引擎
    let nf = r#"{"error":{"code":"not_found","message":"m"}}"#;
    fake.fail_next(404, nf);
    let e = err_of(b.list(P));
    assert!(matches!(e, BackendError::Fatal(_)), "{e:?}");
    fake.fail_next(404, nf);
    let e = err_of(b.usage());
    assert!(matches!(e, BackendError::Fatal(_)), "{e:?}");
    fake.fail_next(404, nf);
    let e = err_of(b.put(&key, b"x"));
    assert!(matches!(e, BackendError::Fatal(_)), "{e:?}");
    fake.fail_next(404, nf);
    b.delete(&key).unwrap();

    fake.revoke_all();
    for e in [
        err_of(b.list(P)),
        err_of(b.put(&key, b"y")),
        err_of(b.stat(&key)),
        err_of(b.delete(&key)),
        err_of(b.usage()),
        err_of(b.account()),
    ] {
        assert_eq!(e, BackendError::Auth(RELOGIN.into()));
    }
}

#[test]
fn list_rejects_prefix_outside_root() {
    let fake = FakeCloud::start();
    let b = backend(&fake);
    for p in ["", ".wind-sync-probe", "windinput-sync/v1", "other/"] {
        let e = err_of(b.list(p));
        assert!(matches!(e, BackendError::Fatal(_)), "{p:?}: {e:?}");
    }
    assert!(fake.requests().is_empty(), "{:?}", fake.requests());
}

/// 五个 `/v1/sync/*` 端点各被限流一次：等 retry_after 后重试成功。
#[test]
fn rate_limited_honours_retry_after_once() {
    let fake = FakeCloud::start();
    let b = backend(&fake);
    let key = k("blobs/r");
    b.put(&key, b"r").unwrap();

    type Op = fn(&OfficialBackend, &str);
    let ops: [(&str, Op); 5] = [
        ("sign", |b, key| {
            b.prepare(&[PlannedOp::Get(key)]).unwrap();
        }),
        ("list", |b, _| {
            assert_eq!(b.list(P).unwrap().len(), 1);
        }),
        ("stat", |b, key| {
            assert!(b.stat(key).unwrap().is_some());
        }),
        ("delete", |b, _| {
            b.delete(&k("blobs/absent")).unwrap();
        }),
        ("usage", |b, _| {
            assert!(b.usage().unwrap().is_some());
        }),
    ];
    for (name, op) in ops {
        fake.rate_limit_next(1);
        let t = Instant::now();
        op(&b, &key);
        assert!(t.elapsed() >= Duration::from_secs(1), "{name}");
    }

    // 只给 Retry-After 头
    fake.rate_limit_next_header(1);
    let t = Instant::now();
    b.list(P).unwrap();
    assert!(t.elapsed() >= Duration::from_secs(1));

    // 连续两次被限流
    fake.rate_limit_next(1);
    fake.rate_limit_next(1);
    let e = err_of(b.list(P));
    assert!(matches!(e, BackendError::Transient(_)), "{e:?}");
}

#[test]
fn rate_limited_long_retry_after_does_not_sleep() {
    let fake = FakeCloud::start();
    let b = backend(&fake);
    fake.rate_limit_next(3600);
    let t = Instant::now();
    let e = err_of(b.list(P));
    assert!(matches!(e, BackendError::Transient(_)), "{e:?}");
    assert!(t.elapsed() < Duration::from_secs(5));
    assert_eq!(fake.requests().len(), 1);
}

#[test]
fn test_connection_writes_nothing() {
    let fake = FakeCloud::start();
    let b = backend(&fake);
    b.test_connection().unwrap();
    assert!(fake.keys().is_empty());
    assert!(fake.sign_batches().is_empty());
    assert!(fake.requests().iter().all(|r| r.starts_with("GET ")));
}

#[test]
fn usage_state_none() {
    let fake = FakeCloud::start();
    let b = backend(&fake);
    fake.set_state("none");
    assert_eq!(
        b.account().unwrap().unwrap().state,
        AccountState::NotActivated
    );
    fake.set_state("purged");
    assert_eq!(
        b.account().unwrap().unwrap().state,
        AccountState::Other("purged".into())
    );
}

#[test]
fn account_and_usage() {
    let (t1, t2) = (1_800_000_000, 1_802_592_000);
    for unix in [false, true] {
        let fake = FakeCloud::start();
        fake.set_unix_times(unix);
        fake.set_usage(90, 100);
        fake.set_state("read_only");
        fake.set_dates(Some(t1), Some(t2));
        let b = backend(&fake);
        let a = b.account().unwrap().unwrap();
        assert_eq!(a.state, AccountState::ReadOnly);
        assert_eq!((a.used, a.quota), (90, 100));
        assert_eq!((a.expires_at, a.purge_at), (Some(t1), Some(t2)));
        assert!(!a.manage_url.is_empty());
        assert_eq!(
            b.usage().unwrap(),
            Some(ProviderUsage {
                used: 90,
                available: Some(10),
                quota: Some(100),
            })
        );
        fake.set_dates(None, None);
        let a = b.account().unwrap().unwrap();
        assert_eq!((a.expires_at, a.purge_at), (None, None));
    }
}

#[test]
fn md5_header_sent() {
    let fake = FakeCloud::start();
    let b = backend(&fake);
    b.put(&k("blobs/m"), b"hello").unwrap();
    assert_eq!(fake.put_md5_headers(), vec![vec![md5_b64(b"hello")]]);

    fake.corrupt_next_put_md5();
    assert!(b.put(&k("blobs/n"), b"world").is_err());
    assert!(!fake.keys().contains(&k("blobs/n")));
    // 失败的签名不留在缓存里
    b.put(&k("blobs/n"), b"world").unwrap();
    assert_eq!(b.get(&k("blobs/n")).unwrap(), Some(b"world".to_vec()));
}

/// 签名很快过期时大批下载仍按批预签：引擎在动作循环里分窗预签，不在轮初一次签完再逐个重签。
#[test]
fn bulk_download_with_short_lived_signatures_signs_in_batches() {
    use wind_sync::engine::{SyncCtx, sync_once};
    use wind_sync::local::MemLocal;
    use wind_sync::state::SyncState;

    let fake = FakeCloud::start();
    let b = backend(&fake);
    let dek = wind_sync::remote::init_remote(&b).unwrap();
    let ns = wind_sync::scope::Namespace::new(wind_sync::DeviceClass::Desktop, "g");
    let mut ctx = SyncCtx::new(1_795_478_400, ns);
    ctx.force = true;

    const N: usize = 250;
    let mut l0 = MemLocal::new();
    for i in 0..N {
        l0.set(&format!("themes/t{i}.json"), &format!("{i}"));
    }
    let mut s0 = SyncState::new("dev0");
    sync_once(&b, &mut l0, &mut s0, &dek, &ctx).unwrap();

    fake.set_sign_life_transfers(150);
    let before = fake.sign_batches().len();
    let mut l1 = MemLocal::new();
    let mut s1 = SyncState::new("dev1");
    let r = sync_once(&b, &mut l1, &mut s1, &dek, &ctx).unwrap();
    assert_eq!(r.downloaded.len(), N);
    let batches = fake.sign_batches()[before..].to_vec();
    let big: Vec<usize> = batches.iter().copied().filter(|n| *n > 1).collect();
    assert_eq!(big, [100, 100, 50], "{batches:?}");
    // 其余是元数据、清单这类单签，不随下载数增长
    assert!(batches.len() <= N.div_ceil(100) + 3, "{batches:?}");
}

// ── 版本上报与格式级别把关（docs/design/sync-format-compat.md §9） ──

#[test]
fn every_api_request_carries_client_version_and_level() {
    let fake = FakeCloud::start();
    let b = backend(&fake);
    b.put(&k("blobs/a"), b"x").unwrap();
    b.list(P).unwrap();
    let hs = fake.client_headers();
    assert!(!hs.is_empty());
    let want_client = format!(
        "{}/{}",
        wind_sync::net::official::oauth::platform(),
        wind_sync::net::official::client_version()
    );
    for (client, level) in &hs {
        assert_eq!(client, &want_client);
        assert_eq!(level, &wind_sync::crypto::FORMAT_LEVEL.to_string());
    }
}

#[test]
fn set_level_registers_and_reports_outdated_devices() {
    use wind_sync::backend::LevelOutcome;
    let fake = FakeCloud::start();
    let b = backend(&fake);
    let l = wind_sync::crypto::FORMAT_LEVEL;
    fake.set_outdated_devices(Some("以下设备需要更新：办公室电脑（0.135.0）"));
    assert_eq!(
        b.set_level(l, l).unwrap(),
        LevelOutcome::DevicesOutdated("以下设备需要更新：办公室电脑（0.135.0）".into())
    );
    assert_eq!(fake.levels(), (1, 1));
    fake.set_outdated_devices(None);
    assert_eq!(b.set_level(l, l).unwrap(), LevelOutcome::Accepted);
    assert_eq!(fake.levels(), (l, l));
    // 超过本机级别的请求被服务端拒绝
    assert!(matches!(
        b.set_level(l + 1, l + 1),
        Err(BackendError::Fatal(_))
    ));
}

#[test]
fn server_rejects_outdated_client_with_its_own_message() {
    let fake = FakeCloud::start();
    let b = backend(&fake);
    let l = wind_sync::crypto::FORMAT_LEVEL;
    fake.set_levels(l + 1, l + 1);
    let e = b.list(P).unwrap_err();
    assert_eq!(
        e,
        BackendError::ClientOutdated(
            "同步数据已由新版本清风输入法升级，请把本机更新到最新版本".into()
        )
    );
    assert!(!e.retryable());
    let se: wind_sync::SyncError = e.into();
    assert!(se.is_update_required());
}

#[test]
fn write_level_blocks_uploads_and_deletes_but_not_reads() {
    let fake = FakeCloud::start();
    let b = backend(&fake);
    b.put(&k("blobs/a"), b"x").unwrap();
    let l = wind_sync::crypto::FORMAT_LEVEL;
    fake.set_levels(1, l + 1);
    assert_eq!(b.get(&k("blobs/a")).unwrap(), Some(b"x".to_vec()));
    assert!(b.list(P).is_ok());
    assert!(matches!(
        b.put(&k("blobs/b"), b"y"),
        Err(BackendError::ClientOutdated(_))
    ));
    assert!(matches!(
        b.delete(&k("blobs/a")),
        Err(BackendError::ClientOutdated(_))
    ));
}

#[test]
fn bare_426_without_body_still_asks_for_an_update() {
    let fake = FakeCloud::start();
    let b = backend(&fake);
    fake.fail_next(426, "");
    assert_eq!(
        b.list(P).unwrap_err(),
        BackendError::ClientOutdated("请把清风输入法更新到最新版本".into())
    );
}
