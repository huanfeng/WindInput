//! 登录命令：经假服务端跑三种登录方式、令牌何时写进机密、换账号与取消。

use super::*;
use crate::backends::NetFactory;
use crate::secrets::{FileSecretStore, Secrets};
use crate::testing::FakeCore;
use std::io::{Read as _, Write as _};
use wind_sync::net::official::fake::FakeCloud;
use wind_sync::net::official::oauth::APP_REDIRECT;

const ACCOUNT: &str = "a***@example.com";

fn official(id: &str) -> Target {
    Target::Official {
        account_id: id.into(),
        account: ACCOUNT.into(),
    }
}

fn webdav() -> Target {
    Target::Webdav {
        url: "http://127.0.0.1:9/dav".into(),
        user: "me".into(),
    }
}

fn settings(backend: Option<Target>) -> SyncSettings {
    SyncSettings {
        enabled: true,
        backend,
        device_name: "pc".into(),
        ..Default::default()
    }
}

/// 设置为 `backend`、机密为 `secrets` 的 Runner。
fn runner_with(
    dir: &Path,
    fake: &FakeCloud,
    backend: Option<Target>,
    secrets: Secrets,
) -> (Runner, Receiver<Input>) {
    std::fs::create_dir_all(dir.join("user")).unwrap();
    let state_dir = dir.join("state");
    let store = FileSecretStore::new(state_dir.join(crate::secrets::FILE_NAME));
    secrets.save(&store).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let cfg = Config {
        userdata_dir: dir.join("user"),
        secrets: Box::new(store),
        settings_file: state_dir.join(wind_sync_ipc::SETTINGS_FILE),
        state_dir,
        settings: settings(backend),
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

/// 存储为 u1 的官方同步、机密里有预置令牌。
fn official_runner(dir: &Path, fake: &FakeCloud) -> (Runner, Receiver<Input>) {
    let secrets = Secrets {
        password: Some(fake.token()),
        backend_id: backend_fingerprint(Some(&official("u1"))),
        ..Default::default()
    };
    runner_with(dir, fake, Some(official("u1")), secrets)
}

/// 本地机密文件里的内容（不经 Runner 的内存副本）。
fn stored(dir: &Path) -> Secrets {
    let store = FileSecretStore::new(dir.join("state").join(crate::secrets::FILE_NAME));
    Secrets::load(&store).unwrap()
}

/// 等登录线程的结果并交给 Runner 处理；其它输入照常处理。
fn wait_login(r: &mut Runner, rx: &Receiver<Input>) {
    loop {
        let i = rx
            .recv_timeout(Duration::from_secs(20))
            .expect("等不到登录结果");
        let done = matches!(i, Input::LoginDone(_));
        r.handle(i);
        if done {
            return;
        }
    }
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

fn wait_until(mut cond: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !cond() {
        assert!(Instant::now() < end, "等待条件超时");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// 极简的浏览器 GET（不跟随跳转）：返回 (状态码, Location)。
fn http_get(url: &str) -> (u16, Option<String>) {
    let rest = url.strip_prefix("http://").expect("只支持 http");
    let (host, path) = rest
        .split_once('/')
        .map_or((rest, "/".to_string()), |(h, p)| (h, format!("/{p}")));
    let mut s = std::net::TcpStream::connect(host).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut buf = Vec::new();
    let _ = s.read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf);
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    let location = text
        .lines()
        .take_while(|l| !l.is_empty())
        .find_map(|l| l.strip_prefix("Location: ").map(str::to_string));
    (status, location)
}

/// 扮演浏览器：打开授权页、跟到回调地址。
fn browse(url: &str) {
    let (status, location) = http_get(url);
    assert_eq!(status, 302, "授权页应回跳");
    let (status, _) = http_get(&location.unwrap());
    assert_eq!(status, 200, "回环应回授权完成页");
}

fn login_state(r: &Runner) -> wind_sync_ipc::LoginStatus {
    r.status().login.expect("应有登录状态")
}

#[test]
fn browser_login_then_bind_settings() {
    let fake = FakeCloud::start();
    let d = tempfile::tempdir().unwrap();
    let (mut r, rx) = runner_with(d.path(), &fake, None, Secrets::default());
    let v = r
        .command(Op::LoginStart, &json!({ "method": "browser" }))
        .unwrap();
    let url = v["url"].as_str().unwrap().to_string();
    let st = login_state(&r);
    assert_eq!(
        (st.state.as_str(), st.method.as_str()),
        ("waiting", "browser")
    );
    assert_eq!(st.url, url);
    assert_eq!(fake.authorize_query().len(), 0, "授权页由浏览器打开");
    browse(&url);
    wait_login(&mut r, &rx);
    let st = login_state(&r);
    assert_eq!(st.state, "ok", "{st:?}");
    assert_eq!(
        (st.account_id.as_str(), st.account.as_str()),
        ("u1", ACCOUNT)
    );
    assert_eq!(fake.authorize_query()["device_name"], "pc");
    assert!(
        stored(d.path()).password.is_none(),
        "设置没切过去之前不写机密"
    );
    assert!(r.secrets.password.is_none());

    r.on_settings(settings(Some(official("u1"))));
    let s = stored(d.path());
    assert!(
        s.password
            .as_deref()
            .is_some_and(|t| t.starts_with("token-"))
    );
    assert_eq!(s.backend_id.as_deref(), Some("official\nu1"));
    assert!(r.pending_login.is_none());
    r.command(Op::TestConnection, &Value::Null).unwrap();
}

/// 设置仍是 WebDAV 时登录成功：WebDAV 的密码不能被令牌覆盖。
#[test]
fn login_while_webdav_keeps_its_password() {
    let fake = FakeCloud::start();
    let d = tempfile::tempdir().unwrap();
    let secrets = Secrets {
        password: Some("dav-pass".into()),
        backend_id: backend_fingerprint(Some(&webdav())),
        ..Default::default()
    };
    let (mut r, rx) = runner_with(d.path(), &fake, Some(webdav()), secrets);
    let v = r
        .command(Op::LoginStart, &json!({ "method": "browser" }))
        .unwrap();
    browse(v["url"].as_str().unwrap());
    wait_login(&mut r, &rx);
    assert_eq!(login_state(&r).state, "ok");
    let s = stored(d.path());
    assert_eq!(s.password.as_deref(), Some("dav-pass"));
    assert_eq!(s.backend_id, backend_fingerprint(Some(&webdav())));
    // 设置里改个设备名之类的无关变更：令牌仍留在内存
    r.on_settings(SyncSettings {
        device_name: "pc2".into(),
        ..settings(Some(webdav()))
    });
    assert_eq!(stored(d.path()).password.as_deref(), Some("dav-pass"));
    assert!(r.pending_login.is_some());
}

#[test]
fn device_login_reports_code() {
    let fake = FakeCloud::start();
    fake.login_pending_polls(0);
    let d = tempfile::tempdir().unwrap();
    let (mut r, rx) = runner_with(d.path(), &fake, None, Secrets::default());
    let v = r
        .command(Op::LoginStart, &json!({ "method": "device" }))
        .unwrap();
    assert_eq!(v["user_code"], "WXYZ-2345");
    assert!(v["verification_uri"].as_str().unwrap().ends_with("/device"));
    assert_eq!(v["expires_in"], 600);
    let st = login_state(&r);
    assert_eq!(
        (st.state.as_str(), st.method.as_str()),
        ("waiting", "device")
    );
    assert_eq!(st.user_code, "WXYZ-2345");
    assert_eq!(st.verification_uri, v["verification_uri"]);
    assert!(st.expires_at > 0);
    wait_login(&mut r, &rx);
    assert_eq!(login_state(&r).state, "ok");
    assert_eq!(r.pending_login.as_ref().unwrap().account_id, "u1");
}

/// 回执与状态带同一个登录编号，每次登录换新编号；成功、失败、取消都沿用这次的编号。
#[test]
fn login_status_carries_reply_id() {
    let fake = FakeCloud::start();
    fake.login_pending_polls(0);
    let d = tempfile::tempdir().unwrap();
    let (mut r, rx) = runner_with(d.path(), &fake, None, Secrets::default());
    let v1 = r
        .command(Op::LoginStart, &json!({ "method": "device" }))
        .unwrap();
    let id1 = v1["id"].as_u64().unwrap();
    assert_eq!(login_state(&r).id, id1);
    wait_login(&mut r, &rx);
    assert_eq!(
        (login_state(&r).state.as_str(), login_state(&r).id),
        ("ok", id1)
    );

    let v2 = r
        .command(Op::LoginStart, &json!({ "method": "browser" }))
        .unwrap();
    let id2 = v2["id"].as_u64().unwrap();
    assert_ne!(id1, id2);
    assert_eq!(login_state(&r).id, id2);
    r.command(Op::LoginCancel, &Value::Null).unwrap();
    assert_eq!(
        (login_state(&r).state.as_str(), login_state(&r).id),
        ("error", id2)
    );
    wait_login(&mut r, &rx);
}

/// 设备码轮询的等待能被取消立刻打断。
#[test]
fn device_login_cancel_is_prompt() {
    let fake = FakeCloud::start();
    let d = tempfile::tempdir().unwrap();
    let (mut r, rx) = runner_with(d.path(), &fake, None, Secrets::default());
    r.command(Op::LoginStart, &json!({ "method": "device" }))
        .unwrap();
    let t = Instant::now();
    r.command(Op::LoginCancel, &Value::Null).unwrap();
    // 登录线程收手后照样回一次结果（已作废）
    wait_login(&mut r, &rx);
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    assert!(fake.token_requests().is_empty(), "取消后不再轮询");
    assert_eq!(login_state(&r).error, "已取消登录");
}

#[test]
fn app_login_via_callback() {
    let fake = FakeCloud::start();
    let d = tempfile::tempdir().unwrap();
    let (mut r, rx) = runner_with(d.path(), &fake, None, Secrets::default());
    let v = r
        .command(Op::LoginStart, &json!({ "method": "app" }))
        .unwrap();
    let url = v["url"].as_str().unwrap();
    let (status, location) = http_get(url);
    assert_eq!(status, 302);
    assert_eq!(fake.authorize_query()["redirect_uri"], APP_REDIRECT);
    let location = location.unwrap();
    assert!(
        location.starts_with("com.windinput.ime:/oauth/callback?"),
        "{location}"
    );
    r.command(Op::LoginCallback, &json!({ "url": location }))
        .unwrap();
    wait_login(&mut r, &rx);
    assert_eq!(login_state(&r).state, "ok");
}

#[test]
fn login_callback_without_app_session_fails() {
    let fake = FakeCloud::start();
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = runner_with(d.path(), &fake, None, Secrets::default());
    let cb = json!({ "url": format!("{APP_REDIRECT}?code=x&state=y") });
    assert!(r.command(Op::LoginCallback, &cb).is_err());
    let v = r
        .command(Op::LoginStart, &json!({ "method": "browser" }))
        .unwrap();
    assert!(v["url"].is_string());
    assert!(
        r.command(Op::LoginCallback, &cb).is_err(),
        "浏览器方式不收回跳"
    );
    r.command(Op::LoginCancel, &Value::Null).unwrap();
}

#[test]
fn relogin_same_account_clears_halt() {
    let fake = FakeCloud::start();
    let d = tempfile::tempdir().unwrap();
    let (mut r, rx) = official_runner(d.path(), &fake);
    r.command(Op::CreateKey, &Value::Null).unwrap();
    round(&mut r, &rx);
    let dek = stored(d.path()).dek;
    fake.revoke_all();
    round(&mut r, &rx);
    assert_eq!(r.status().phase, "halted");
    assert_eq!(r.status().last_error.as_deref(), Some(wind_sync::RELOGIN));

    let v = r
        .command(Op::LoginStart, &json!({ "method": "browser" }))
        .unwrap();
    browse(v["url"].as_str().unwrap());
    wait_login(&mut r, &rx);
    assert_eq!(login_state(&r).state, "ok");
    let s = stored(d.path());
    assert!(
        s.password
            .as_deref()
            .is_some_and(|t| t.starts_with("token-")),
        "令牌立即替换"
    );
    assert_eq!(s.backend_id.as_deref(), Some("official\nu1"));
    assert_eq!(s.dek, dek, "同步密钥没动");
    assert!(r.pending_login.is_none());
    assert!(r.state.retry.halted.is_none(), "停止态已解除");
    assert!(r.runnable());
    round(&mut r, &rx);
    assert!(r.last_round.as_ref().unwrap().ok, "{:?}", r.last_round);
    assert_eq!(r.status().phase, "idle");
}

#[test]
fn relogin_other_account_refused() {
    let fake = FakeCloud::start();
    let d = tempfile::tempdir().unwrap();
    let (mut r, rx) = official_runner(d.path(), &fake);
    let before = stored(d.path());
    fake.set_account("u2", "bob@example.com");
    let v = r
        .command(Op::LoginStart, &json!({ "method": "browser" }))
        .unwrap();
    browse(v["url"].as_str().unwrap());
    wait_login(&mut r, &rx);
    let st = login_state(&r);
    assert_eq!(st.state, "error");
    assert_eq!(st.error, wind_sync_ipc::LINK_ERR_OTHER_ACCOUNT);
    wait_until(|| fake.revoked().iter().any(|t| t.starts_with("token-")));
    assert!(!fake.revoked().contains(&fake.token()), "原令牌不动");
    assert_eq!(stored(d.path()), before, "机密不变");
    assert!(r.pending_login.is_none());
}

#[test]
fn expect_account_mismatch_refused() {
    let fake = FakeCloud::start();
    let d = tempfile::tempdir().unwrap();
    let (mut r, rx) = runner_with(d.path(), &fake, None, Secrets::default());
    let v = r
        .command(
            Op::LoginStart,
            &json!({ "method": "browser", "expect_account": "u9" }),
        )
        .unwrap();
    browse(v["url"].as_str().unwrap());
    wait_login(&mut r, &rx);
    assert_eq!(login_state(&r).error, wind_sync_ipc::LINK_ERR_OTHER_ACCOUNT);
    assert!(r.pending_login.is_none());
    wait_until(|| fake.revoked().len() == 1);
}

/// 当前是 u1、期望 u2、登录成 u2：期望虽相符，当前设置属于另一账号，照样拒绝。
#[test]
fn expect_matches_but_current_is_other_account_refused() {
    let fake = FakeCloud::start();
    let d = tempfile::tempdir().unwrap();
    let (mut r, rx) = official_runner(d.path(), &fake);
    let before = stored(d.path());
    fake.set_account("u2", "bob@example.com");
    let v = r
        .command(
            Op::LoginStart,
            &json!({ "method": "browser", "expect_account": "u2" }),
        )
        .unwrap();
    browse(v["url"].as_str().unwrap());
    wait_login(&mut r, &rx);
    assert_eq!(login_state(&r).error, wind_sync_ipc::LINK_ERR_OTHER_ACCOUNT);
    assert!(r.pending_login.is_none());
    wait_until(|| fake.revoked().iter().any(|t| t.starts_with("token-")));
    assert_eq!(stored(d.path()), before);
}

#[test]
fn cancel_releases_port_and_drops_pending() {
    let fake = FakeCloud::start();
    let d = tempfile::tempdir().unwrap();
    let (mut r, rx) = runner_with(d.path(), &fake, None, Secrets::default());
    // 先有一个登录成功但还没用上的令牌
    let v = r
        .command(Op::LoginStart, &json!({ "method": "browser" }))
        .unwrap();
    browse(v["url"].as_str().unwrap());
    wait_login(&mut r, &rx);
    assert!(r.pending_login.is_some());

    r.command(Op::LoginStart, &json!({ "method": "browser" }))
        .unwrap();
    let port: u16 = login_state(&r)
        .url
        .split("redirect_uri=http%3A%2F%2F127.0.0.1%3A")
        .nth(1)
        .and_then(|s| s.split('%').next())
        .and_then(|p| p.parse().ok())
        .expect("授权页地址里有回环端口");
    r.command(Op::LoginCancel, &Value::Null).unwrap();
    let st = login_state(&r);
    assert_eq!(st.state, "error");
    assert_eq!(st.error, "已取消登录");
    assert!(r.pending_login.is_none());
    wait_until(|| fake.revoked().len() == 1);
    wait_until(|| std::net::TcpListener::bind(("127.0.0.1", port)).is_ok());
    // 被取消的登录线程回来的结果作废
    wait_login(&mut r, &rx);
    assert_eq!(login_state(&r).error, "已取消登录");
}

/// 退出时没用上的令牌同步吊销（进程随即退出，后台吊销来不及发出）。
#[test]
fn eof_revokes_pending_login() {
    let fake = FakeCloud::start();
    let d = tempfile::tempdir().unwrap();
    let (mut r, rx) = runner_with(d.path(), &fake, None, Secrets::default());
    let v = r
        .command(Op::LoginStart, &json!({ "method": "browser" }))
        .unwrap();
    browse(v["url"].as_str().unwrap());
    wait_login(&mut r, &rx);
    assert!(r.pending_login.is_some());
    // 另起一个登录未完成：关停时一并取消
    r.command(Op::LoginStart, &json!({ "method": "device" }))
        .unwrap();
    // 吊销慢一点：退出前须等它完成
    fake.set_revoke_delay_ms(300);
    r.tx.send(Input::Eof).unwrap();
    r.run(rx);
    assert!(r.pending_login.is_none());
    assert!(r.login_session.is_none());
    let revoked = fake.revoked();
    assert_eq!(revoked.len(), 1, "{revoked:?}");
    assert_ne!(revoked[0], fake.token());
}

/// 关停等本轮结束时收到登录成功：令牌不会再用，同步吊销。
#[test]
fn wind_down_revokes_late_login_result() {
    let fake = FakeCloud::start();
    let d = tempfile::tempdir().unwrap();
    let (mut r, rx) = runner_with(d.path(), &fake, None, Secrets::default());
    r.syncing = true;
    // 借用预置的有效令牌充当登录线程换到的那张
    let late = fake.token();
    r.tx.send(Input::LoginDone(Box::new(login::LoginDone::ok_for_test(
        7, &late,
    ))))
    .unwrap();
    r.wind_down(&rx);
    assert_eq!(fake.revoked(), vec![late]);
}

#[test]
fn switching_away_from_official_revokes_token() {
    let fake = FakeCloud::start();
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = official_runner(d.path(), &fake);
    r.on_settings(settings(Some(webdav())));
    assert!(stored(d.path()).password.is_none());
    wait_until(|| fake.revoked() == vec![fake.token()]);
}

#[test]
fn clear_config_revokes_token() {
    let fake = FakeCloud::start();
    let d = tempfile::tempdir().unwrap();
    let (mut r, _rx) = official_runner(d.path(), &fake);
    r.command(Op::ClearConfig, &json!({ "confirm": true }))
        .unwrap();
    assert_eq!(fake.revoked(), vec![fake.token()]);
    assert!(stored(d.path()).password.is_none());
    assert!(r.secrets.password.is_none());

    // 服务端连不上也照样清除
    let d2 = tempfile::tempdir().unwrap();
    let (mut r2, _rx2) = official_runner(d2.path(), &fake);
    drop(fake);
    r2.command(Op::ClearConfig, &json!({ "confirm": true }))
        .unwrap();
    assert!(stored(d2.path()).password.is_none());
}

/// A 在假服务端上建库并导出；返回 (A 的目录, A, 配置文本)。
fn export_from_a(fake: &FakeCloud, dir: &Path) -> (Runner, String) {
    let (mut a, _rx) = official_runner(dir, fake);
    a.command(Op::CreateKey, &Value::Null).unwrap();
    let link = a.command(Op::ExportLink, &Value::Null).unwrap()["link"]
        .as_str()
        .unwrap()
        .to_string();
    (a, link)
}

fn login_as(r: &mut Runner, rx: &Receiver<Input>, expect: Option<&str>) {
    let mut args = json!({ "method": "browser" });
    if let Some(e) = expect {
        args["expect_account"] = e.into();
    }
    let v = r.command(Op::LoginStart, &args).unwrap();
    browse(v["url"].as_str().unwrap());
    wait_login(r, rx);
}

#[test]
fn export_official_link_omits_token() {
    let fake = FakeCloud::start();
    let d = tempfile::tempdir().unwrap();
    let (_a, link) = export_from_a(&fake, d.path());
    assert!(!link.contains(&fake.token()));
    let p = wind_sync::link::decode(&link, None).unwrap();
    assert_eq!(p.secret, None);
    assert!(matches!(p.backend, Target::Official { ref account_id, .. } if account_id == "u1"));
}

#[test]
fn import_official_requires_login() {
    let fake = FakeCloud::start();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (_a, link) = export_from_a(&fake, da.path());
    let (mut b, _rx) = runner_with(db.path(), &fake, None, Secrets::default());
    let e = b
        .command(Op::ImportLink, &json!({ "link": link }))
        .unwrap_err();
    assert_eq!(e, wind_sync_ipc::LINK_NEED_LOGIN);
    assert!(!b.cfg.settings_file.exists());
    assert!(stored(db.path()).password.is_none());
}

#[test]
fn import_official_after_login() {
    let fake = FakeCloud::start();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (_a, link) = export_from_a(&fake, da.path());
    let (mut b, rx) = runner_with(db.path(), &fake, None, Secrets::default());
    login_as(&mut b, &rx, Some("u1"));
    assert_eq!(login_state(&b).state, "ok");
    b.command(Op::ImportLink, &json!({ "link": link })).unwrap();
    assert!(matches!(
        b.settings.backend,
        Some(Target::Official { ref account_id, .. }) if account_id == "u1"
    ));
    let s = stored(db.path());
    assert!(
        s.password
            .as_deref()
            .is_some_and(|t| t.starts_with("token-"))
    );
    assert_eq!(s.backend_id.as_deref(), Some("official\nu1"));
    assert!(b.pending_login.is_none());
    b.command(Op::TestConnection, &Value::Null).unwrap();
}

#[test]
fn import_official_other_account_refused() {
    let fake = FakeCloud::start();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (_a, link) = export_from_a(&fake, da.path());
    let secrets = Secrets {
        password: Some("dav-pass".into()),
        backend_id: backend_fingerprint(Some(&webdav())),
        ..Default::default()
    };
    let (mut b, rx) = runner_with(db.path(), &fake, Some(webdav()), secrets);
    b.on_settings(settings(Some(webdav())));
    let file = b.cfg.settings_file.clone();
    let before = (std::fs::read(&file).ok(), stored(db.path()));
    fake.set_account("u2", "bob@example.com");
    login_as(&mut b, &rx, None);
    assert_eq!(login_state(&b).state, "ok");
    // 文本里是 u1：登录成别的账号后，导入拿不到 u1 的令牌
    let e = b
        .command(Op::ImportLink, &json!({ "link": link }))
        .unwrap_err();
    assert_eq!(e, wind_sync_ipc::LINK_NEED_LOGIN);
    // 按文本里的 id 再登录则被拒
    login_as(&mut b, &rx, Some("u1"));
    assert_eq!(login_state(&b).error, wind_sync_ipc::LINK_ERR_OTHER_ACCOUNT);
    assert_eq!((std::fs::read(&file).ok(), stored(db.path())), before);
}

#[test]
fn import_official_with_stored_token_needs_no_login() {
    let fake = FakeCloud::start();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (_a, link) = export_from_a(&fake, da.path());
    let (mut b, _rx) = official_runner(db.path(), &fake);
    assert!(b.pending_login.is_none());
    b.command(Op::ImportLink, &json!({ "link": link })).unwrap();
    assert_eq!(stored(db.path()).password, Some(fake.token()));
}
