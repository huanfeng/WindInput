//! 官方同步登录（授权码 + PKCE、设备码、回环监听、吊销）对假服务端的行为。
#![cfg(feature = "fake-cloud")]

use base64::Engine;
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use wind_sync::backend::{Backend, BackendError, RELOGIN};
use wind_sync::net::official::fake::FakeCloud;
use wind_sync::net::official::loopback::Loopback;
use wind_sync::net::official::oauth::{self, DeviceLabel, LoginError, OAuthMeta, Pkce, TokenGrant};
use wind_sync::net::official::{OfficialBackend, OfficialConfig};

fn label() -> DeviceLabel {
    DeviceLabel::new("书房电脑", None)
}

fn browser() -> ureq::Agent {
    ureq::AgentBuilder::new().redirects(0).build()
}

/// 浏览器 GET：返回 (状态码, Location, 正文)。
fn get(url: &str) -> (u16, Option<String>, String) {
    let resp = match browser().get(url).call() {
        Ok(r) => r,
        Err(ureq::Error::Status(_, r)) => r,
        Err(e) => panic!("请求失败: {e}"),
    };
    let status = resp.status();
    let location = resp.header("Location").map(str::to_string);
    (status, location, resp.into_string().unwrap_or_default())
}

/// 跑一趟回环授权：浏览器打开授权页并跟随一次跳转，返回 wait 的结果与浏览器看到的页面。
fn loopback_login(meta: &OAuthMeta, pkce: &Pkce) -> (Result<String, LoginError>, String, String) {
    let lb = Loopback::bind().unwrap();
    let redirect = lb.redirect_uri();
    let state = pkce.state.clone();
    let waiter = std::thread::spawn(move || {
        lb.wait(&state, Instant::now() + Duration::from_secs(10), &|| false)
    });
    let (status, location, _) = get(&oauth::authorize_url(meta, pkce, &redirect, &label()));
    assert_eq!(status, 302, "授权页应跳转回回环地址");
    let (_, _, page) = get(&location.unwrap());
    (waiter.join().unwrap(), redirect, page)
}

fn s256(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

#[test]
fn loopback_pkce_flow() {
    let fake = FakeCloud::start();
    let meta = oauth::discover(&fake.base()).unwrap();
    let pkce = Pkce::new();
    let (code, redirect, page) = loopback_login(&meta, &pkce);
    let code = code.unwrap();
    assert!(page.contains("授权完成"), "{page}");
    let grant = oauth::exchange_code(&meta, &code, &pkce, &redirect).unwrap();
    assert_eq!(grant.account_id, "u1");
    let acc = oauth::me(&fake.base(), &grant).unwrap();
    assert_eq!(acc.id, "u1");
    assert_eq!(acc.masked, "a***@example.com");

    let q = fake.authorize_query();
    assert_eq!(q["response_type"], "code");
    assert_eq!(q["code_challenge_method"], "S256");
    assert_eq!(q["client_id"], "windinput");
    assert_eq!(q["scope"], "sync");
    assert_eq!(q["device_name"], "书房电脑");
    assert_eq!(q["platform"], oauth::platform());
    assert_eq!(q["state"], pkce.state);
    assert!(q["redirect_uri"].starts_with("http://127.0.0.1:"), "{q:?}");
    let reqs = fake.token_requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0]["grant_type"], "authorization_code");
    assert_eq!(s256(&reqs[0]["code_verifier"]), q["code_challenge"]);
    assert_eq!(pkce.challenge, q["code_challenge"]);
}

#[test]
fn loopback_ignores_noise_and_bad_state() {
    let lb = Loopback::bind().unwrap();
    let base = lb.redirect_uri();
    let root = base.trim_end_matches("/callback").to_string();
    let waiter = std::thread::spawn(move || {
        lb.wait(
            "good-state",
            Instant::now() + Duration::from_secs(10),
            &|| false,
        )
    });
    let (status, _, _) = get(&format!("{root}/favicon.ico"));
    assert_eq!(status, 404);
    let (status, _, page) = get(&format!("{base}?code=evil&state=bad-state"));
    assert_eq!(status, 400);
    assert!(!page.contains("授权完成"), "{page}");
    // 没有 code 也没有 error：不是回调
    let (status, _, _) = get(&format!("{base}?state=good-state"));
    assert_eq!(status, 400);
    let (status, _, page) = get(&format!("{base}?code=real&state=good-state"));
    assert_eq!(status, 200);
    assert!(page.contains("授权完成"), "{page}");
    assert_eq!(waiter.join().unwrap().unwrap(), "real");
}

#[test]
fn loopback_cancel_and_timeout() {
    let lb = Loopback::bind().unwrap();
    let redirect = lb.redirect_uri();
    let port: u16 = redirect
        .trim_start_matches("http://127.0.0.1:")
        .trim_end_matches("/callback")
        .parse()
        .unwrap();
    let flag = Arc::new(AtomicBool::new(false));
    let f2 = flag.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        f2.store(true, Ordering::SeqCst);
    });
    let t0 = Instant::now();
    let r = lb.wait("s", Instant::now() + Duration::from_secs(60), &|| {
        flag.load(Ordering::SeqCst)
    });
    assert_eq!(r, Err(LoginError::Cancelled));
    assert!(t0.elapsed() < Duration::from_secs(2), "{:?}", t0.elapsed());
    std::net::TcpListener::bind(("127.0.0.1", port)).expect("取消后端口应已释放");

    let lb = Loopback::bind().unwrap();
    assert_eq!(
        lb.wait("s", Instant::now(), &|| false),
        Err(LoginError::TimedOut)
    );
}

#[test]
fn authorize_error_redirect() {
    let fake = FakeCloud::start();
    fake.deny_login("access_denied");
    let meta = oauth::discover(&fake.base()).unwrap();
    let pkce = Pkce::new();
    let (r, _, page) = loopback_login(&meta, &pkce);
    assert_eq!(r, Err(LoginError::Denied));
    assert!(page.contains("已取消授权"), "{page}");
}

#[test]
fn code_exchange_device_limit() {
    let fake = FakeCloud::start();
    // device_limit 只出现在令牌端点，授权页照常跳转
    fake.deny_login("device_limit");
    let meta = oauth::discover(&fake.base()).unwrap();
    let pkce = Pkce::new();
    let (code, redirect, _) = loopback_login(&meta, &pkce);
    let r = oauth::exchange_code(&meta, &code.unwrap(), &pkce, &redirect);
    assert_eq!(r, Err(LoginError::DeviceLimit));
}

fn device_poll(fake: &FakeCloud) -> (Result<TokenGrant, LoginError>, Vec<u64>) {
    let meta = oauth::discover(&fake.base()).unwrap();
    let dc = oauth::start_device(&meta, &label()).unwrap();
    assert_eq!(dc.interval, 5);
    assert!(!dc.user_code.is_empty() && !dc.verification_uri.is_empty());
    let waits = RefCell::new(Vec::new());
    let r = oauth::poll_device(&meta, &dc, &|| false, &|d| {
        waits.borrow_mut().push(d.as_secs())
    });
    (r, waits.into_inner())
}

#[test]
fn device_flow_pending_then_slow_down() {
    let fake = FakeCloud::start();
    fake.login_pending_polls(2);
    fake.slow_down_next();
    let (r, waits) = device_poll(&fake);
    let grant = r.unwrap();
    assert_eq!(grant.account_id, "u1");
    // 每次轮询前先等 interval；slow_down 之后加 5 秒
    assert_eq!(waits, [5, 5, 5, 10]);
    let acc = oauth::me(&fake.base(), &grant).unwrap();
    assert_eq!(acc.masked, "a***@example.com");
    let reqs = fake.token_requests();
    assert!(reqs.iter().all(
        |q| q["grant_type"] == "urn:ietf:params:oauth:grant-type:device_code"
            && q["client_id"] == "windinput"
    ));
}

#[test]
fn device_flow_retries_server_failure() {
    let fake = FakeCloud::start();
    let meta = oauth::discover(&fake.base()).unwrap();
    let dc = oauth::start_device(&meta, &label()).unwrap();
    fake.fail_next(502, "<html>bad gateway</html>");
    let waits = RefCell::new(Vec::new());
    let r = oauth::poll_device(&meta, &dc, &|| false, &|d| {
        waits.borrow_mut().push(d.as_secs())
    });
    assert_eq!(r.unwrap().account_id, "u1");
    // 502 之后间隔翻倍
    assert_eq!(waits.into_inner(), [5, 10]);
}

#[test]
fn device_flow_expires_locally() {
    let fake = FakeCloud::start();
    fake.login_pending_polls(u32::MAX);
    let (r, waits) = device_poll(&fake);
    assert_eq!(r, Err(LoginError::Expired));
    assert_eq!(waits.iter().sum::<u64>(), 600);
}

#[test]
fn device_flow_errors() {
    for (code, want) in [
        ("access_denied", LoginError::Denied),
        ("device_limit", LoginError::DeviceLimit),
        ("expired_token", LoginError::Expired),
    ] {
        let fake = FakeCloud::start();
        fake.deny_login(code);
        assert_eq!(device_poll(&fake).0, Err(want), "{code}");
    }
    let fake = FakeCloud::start();
    fake.deny_login("invalid_grant");
    assert!(
        matches!(device_poll(&fake).0, Err(LoginError::Server(_))),
        "invalid_grant"
    );
}

#[test]
fn device_flow_cancel() {
    let fake = FakeCloud::start();
    fake.login_pending_polls(100);
    let meta = oauth::discover(&fake.base()).unwrap();
    let dc = oauth::start_device(&meta, &label()).unwrap();
    let n = RefCell::new(0);
    let r = oauth::poll_device(&meta, &dc, &|| *n.borrow() >= 3, &|_| *n.borrow_mut() += 1);
    assert_eq!(r, Err(LoginError::Cancelled));
}

#[test]
fn me_rejects_mismatched_account() {
    let fake = FakeCloud::start();
    let grant = TokenGrant {
        access_token: fake.token(),
        account_id: "someone-else".into(),
    };
    assert!(matches!(
        oauth::me(&fake.base(), &grant),
        Err(LoginError::Server(_))
    ));
}

#[test]
fn revoke_marks_token() {
    let fake = FakeCloud::start();
    let token = fake.token();
    oauth::revoke(&fake.base(), &token).unwrap();
    assert!(fake.revoked().contains(&token));
    // 已失效的令牌再吊销一次也算成功
    oauth::revoke(&fake.base(), &token).unwrap();
    let b = OfficialBackend::new(&OfficialConfig {
        api_base: fake.base(),
        token,
        proxy_from_env: false,
    });
    assert_eq!(
        b.list("windinput-sync/v1/").unwrap_err(),
        BackendError::Auth(RELOGIN.into())
    );
}

/// 一个不发数据的连接不能卡住取消。
#[test]
fn loopback_idle_connection_does_not_block_cancel() {
    let lb = Loopback::bind().unwrap();
    let addr = lb
        .redirect_uri()
        .trim_start_matches("http://")
        .trim_end_matches("/callback")
        .to_string();
    let _idle = std::net::TcpStream::connect(&addr).unwrap();
    let flag = Arc::new(AtomicBool::new(false));
    let f2 = flag.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        f2.store(true, Ordering::SeqCst);
    });
    let t0 = Instant::now();
    let r = lb.wait("s", Instant::now() + Duration::from_secs(60), &|| {
        flag.load(Ordering::SeqCst)
    });
    assert_eq!(r, Err(LoginError::Cancelled));
    // 读请求头期间也查取消标志，不必等单连接时限
    assert!(
        t0.elapsed() < Duration::from_millis(900),
        "{:?}",
        t0.elapsed()
    );
}

#[test]
fn login_requests_carry_version_params_and_headers() {
    let fake = FakeCloud::start();
    let meta = oauth::discover(&fake.base()).unwrap();
    let pkce = Pkce::new();
    let _ = loopback_login(&meta, &pkce);
    let q = fake.authorize_query();
    assert_eq!(
        q.get("client_version").map(String::as_str),
        Some(wind_sync::net::official::client_version())
    );
    assert_eq!(
        q.get("format_level"),
        Some(&wind_sync::crypto::FORMAT_LEVEL.to_string())
    );
    oauth::start_device(&meta, &label()).unwrap();
    // 发往服务端的 OAuth 请求（元数据、设备码）都带版本头；浏览器打开的授权页不带
    let levels: Vec<String> = fake.client_headers().into_iter().map(|(_, l)| l).collect();
    assert!(
        levels.iter().filter(|l| !l.is_empty()).count() >= 2,
        "{levels:?}"
    );
}

#[test]
fn outdated_client_cannot_exchange_a_login_code() {
    let fake = FakeCloud::start();
    let l = wind_sync::crypto::FORMAT_LEVEL;
    fake.set_levels(l + 1, l + 1);
    let meta = oauth::discover(&fake.base()).unwrap();
    let pkce = Pkce::new();
    let (code, redirect, _) = loopback_login(&meta, &pkce);
    let r = oauth::exchange_code(&meta, &code.unwrap(), &pkce, &redirect);
    assert_eq!(
        r,
        Err(LoginError::Outdated(
            "同步数据已由新版本清风输入法升级，请把本机更新到最新版本".into()
        ))
    );
}
