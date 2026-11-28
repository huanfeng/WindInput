//! 官方同步登录（设计 `sync-official.md` §2）：浏览器回环、设备码、安卓回跳三种方式。
//!
//! 网络的前半段（取元数据、申请设备码）在命令里同步做完，回执直接带授权页或验证码；之后的等待放在
//! 登录线程里，结果经 [`Input::LoginDone`] 回主循环。登录结果先留在内存，设置切到这个账号时才写进机密，
//! 免得覆盖其它存储的密码。被丢弃的令牌在后台尽力吊销。令牌、授权码、verifier 不进日志。

use super::*;
use std::sync::Condvar;
use std::sync::mpsc;
use wind_sync::net::official::loopback::Loopback;
use wind_sync::net::official::oauth::{
    self, APP_REDIRECT, Account, DeviceLabel, LoginError, OAuthMeta, Pkce, TokenGrant,
};
use wind_sync_ipc::LoginStatus;

/// 浏览器 / 回跳方式等授权的总时长。
pub const LOGIN_TIMEOUT: Duration = wind_sync::net::official::loopback::LOGIN_TIMEOUT;

/// 登录成功、还没写进机密的令牌。
pub struct PendingLogin {
    pub account_id: String,
    /// 打码邮箱；导入配置文本时作显示名。
    pub account: String,
    token: String,
}

impl std::fmt::Debug for PendingLogin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingLogin")
            .field("account_id", &self.account_id)
            .finish_non_exhaustive()
    }
}

/// 可打断的等待：取消时立即唤醒正在睡的轮询。
#[derive(Default)]
pub(super) struct Stop {
    flag: Mutex<bool>,
    cv: Condvar,
}

impl Stop {
    fn cancel(&self) {
        *self.flag.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.cv.notify_all();
    }

    fn cancelled(&self) -> bool {
        *self.flag.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn sleep(&self, d: Duration) {
        let g = self.flag.lock().unwrap_or_else(|e| e.into_inner());
        let _ = self.cv.wait_timeout_while(g, d, |stopped| !*stopped);
    }
}

/// 进行中的登录。
pub(super) struct LoginSession {
    id: u64,
    expect_account: Option<String>,
    stop: Arc<Stop>,
    /// 安卓回跳方式：把回跳地址交给登录线程。丢掉即通知线程收手。
    callback: Option<mpsc::Sender<String>>,
}

impl LoginSession {
    fn cancel(self) {
        self.stop.cancel();
    }
}

/// 登录线程的结果。
pub struct LoginDone {
    id: u64,
    result: Result<(TokenGrant, Account), LoginError>,
}

impl LoginDone {
    /// 测试用：登录线程成功换到 `token`。
    #[cfg(test)]
    pub(super) fn ok_for_test(id: u64, token: &str) -> Self {
        let grant = TokenGrant {
            access_token: token.into(),
            account_id: "u1".into(),
        };
        let acct = Account {
            id: "u1".into(),
            masked: "a***@example.com".into(),
        };
        LoginDone {
            id,
            result: Ok((grant, acct)),
        }
    }

    /// 成功换到的令牌（关停时用来吊销）。
    pub(super) fn into_token(self) -> Option<String> {
        self.result.ok().map(|(g, _)| g.access_token)
    }
}

impl std::fmt::Debug for LoginDone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoginDone")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

/// 后台尽力吊销令牌，失败只记日志。尽力而为：进程若随即退出，请求可能来不及发出。
pub(super) fn revoke_in_background(api: &str, token: String) {
    let api = api.to_string();
    let spawned = std::thread::Builder::new()
        .name("sync-revoke".into())
        .spawn(move || revoke_now(&api, &token));
    if let Err(e) = spawned {
        log!("无法启动吊销令牌线程: {e}");
    }
}

fn revoke_now(api: &str, token: &str) {
    if let Err(e) = oauth::revoke(api, token) {
        log!("吊销令牌失败: {}", backend_error(&e));
    }
}

/// 并行同步吊销，最多等一个吊销超时。
pub(super) fn revoke_all_now(api: &str, tokens: &[String]) {
    std::thread::scope(|s| {
        for t in tokens {
            s.spawn(move || revoke_now(api, t));
        }
    });
}

/// 机密里的密码若是官方同步令牌（指纹为官方账号），后台吊销它。
pub(super) fn revoke_if_official(api: &str, backend_id: Option<&str>, password: Option<String>) {
    if let (Some(id), Some(token)) = (backend_id, password)
        && id.starts_with("official\n")
    {
        revoke_in_background(api, token);
    }
}

/// 换到令牌之后取账号；取不到时吊销这张令牌。
fn finish(api: &str, grant: TokenGrant) -> Result<(TokenGrant, Account), LoginError> {
    match oauth::me(api, &grant) {
        Ok(a) => Ok((grant, a)),
        Err(e) => {
            revoke_now(api, &grant.access_token);
            Err(e)
        }
    }
}

/// 安卓回跳方式：等设置端转来的回跳地址，取出授权码。取消时会话丢掉发送端，这里随即收手。
fn wait_app_callback(
    rx: &mpsc::Receiver<String>,
    state: &str,
    deadline: Instant,
) -> Result<String, LoginError> {
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(url) => {
                if let Some(code) = oauth::parse_callback(&url, state)? {
                    return Ok(code);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => return Err(LoginError::TimedOut),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(LoginError::Cancelled),
        }
    }
}

impl Runner {
    /// 登录状态里的错误（附方式）。
    fn login_error(&mut self, method: &str, e: &str) {
        log!("登录失败: {e}");
        self.login = Some(LoginStatus {
            id: self.login_seq,
            state: "error".into(),
            method: method.into(),
            error: e.into(),
            ..Default::default()
        });
    }

    /// 取消进行中的登录；返回是否有。
    fn cancel_login_session(&mut self) -> bool {
        match self.login_session.take() {
            Some(s) => {
                s.cancel();
                true
            }
            None => false,
        }
    }

    /// 丢弃没用上的令牌（后台吊销）；返回是否有。
    fn drop_pending_login(&mut self) -> bool {
        match self.pending_login.take() {
            Some(p) => {
                revoke_in_background(&self.cfg.api_base, p.token);
                true
            }
            None => false,
        }
    }

    /// 起登录线程；`run` 在线程里做等待与换令牌。
    fn spawn_login(
        &mut self,
        expect_account: Option<String>,
        stop: Arc<Stop>,
        callback: Option<mpsc::Sender<String>>,
        run: impl FnOnce(&Stop) -> Result<TokenGrant, LoginError> + Send + 'static,
    ) -> Result<(), String> {
        let id = self.login_seq;
        let (tx, api, st) = (self.tx.clone(), self.cfg.api_base.clone(), stop.clone());
        std::thread::Builder::new()
            .name("sync-login".into())
            .spawn(move || {
                let result = run(&st).and_then(|g| finish(&api, g));
                let _ = tx.send(Input::LoginDone(Box::new(LoginDone { id, result })));
            })
            .map_err(|e| format!("无法启动登录线程: {e}"))?;
        self.login_session = Some(LoginSession {
            id,
            expect_account,
            stop,
            callback,
        });
        Ok(())
    }

    pub(super) fn cmd_login_start(&mut self, args: &Value) -> Result<Value, String> {
        let method = str_arg(args, "method").unwrap_or_default().to_string();
        if !matches!(method.as_str(), "browser" | "device" | "app") {
            return Err("参数 method 须为 browser / device / app".into());
        }
        let expect = str_arg(args, "expect_account")
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        self.cancel_login_session();
        self.login_seq += 1;
        match self.login_start(&method, expect) {
            Ok(v) => Ok(v),
            Err(e) => {
                self.login_error(&method, &e);
                Err(e)
            }
        }
    }

    fn login_start(&mut self, method: &str, expect: Option<String>) -> Result<Value, String> {
        let api = self.cfg.api_base.clone();
        let label = DeviceLabel::new(
            &self.status().device_name,
            crate::hostname::real_host_name().as_deref(),
        );
        let meta: OAuthMeta = oauth::discover(&api).map_err(|e| e.to_string())?;
        let stop = Arc::new(Stop::default());
        let now = now_unix() as i64;
        let timeout = LOGIN_TIMEOUT.as_secs() as i64;
        let id = self.login_seq;
        let waiting = |url: &str, expires_at: i64| LoginStatus {
            id,
            state: "waiting".into(),
            method: method.into(),
            url: url.into(),
            expires_at,
            ..Default::default()
        };
        let reply = match method {
            "browser" => {
                let lb = Loopback::bind().map_err(|e| format!("无法监听本机回调端口: {e}"))?;
                let pkce = Pkce::new();
                let redirect = lb.redirect_uri();
                let url = oauth::authorize_url(&meta, &pkce, &redirect, &label);
                let deadline = Instant::now() + LOGIN_TIMEOUT;
                self.spawn_login(expect, stop, None, move |st| {
                    let code = lb.wait(&pkce.state, deadline, &|| st.cancelled())?;
                    oauth::exchange_code(&meta, &code, &pkce, &redirect)
                })?;
                self.login = Some(waiting(&url, now + timeout));
                json!({ "id": id, "url": url })
            }
            "device" => {
                let dc = oauth::start_device(&meta, &label).map_err(|e| e.to_string())?;
                let reply = json!({
                    "id": id,
                    "user_code": dc.user_code,
                    "verification_uri": dc.verification_uri,
                    "expires_in": dc.expires_in,
                });
                self.login = Some(LoginStatus {
                    user_code: dc.user_code.clone(),
                    verification_uri: dc.verification_uri.clone(),
                    ..waiting("", now + dc.expires_in as i64)
                });
                self.spawn_login(expect, stop, None, move |st| {
                    oauth::poll_device(&meta, &dc, &|| st.cancelled(), &|d| st.sleep(d))
                })?;
                reply
            }
            _ => {
                let pkce = Pkce::new();
                let url = oauth::authorize_url(&meta, &pkce, APP_REDIRECT, &label);
                let deadline = Instant::now() + LOGIN_TIMEOUT;
                let (ctx, crx) = mpsc::channel::<String>();
                self.spawn_login(expect, stop, Some(ctx), move |_| {
                    let code = wait_app_callback(&crx, &pkce.state, deadline)?;
                    oauth::exchange_code(&meta, &code, &pkce, APP_REDIRECT)
                })?;
                self.login = Some(waiting(&url, now + timeout));
                json!({ "id": id, "url": url })
            }
        };
        log!("开始登录（{method}）");
        Ok(reply)
    }

    pub(super) fn cmd_login_callback(&mut self, args: &Value) -> Result<Value, String> {
        let url = str_arg(args, "url").ok_or("缺少参数 url")?;
        let tx = self
            .login_session
            .as_ref()
            .and_then(|s| s.callback.as_ref())
            .ok_or("没有进行中的应用内登录")?;
        tx.send(url.to_string())
            .map_err(|_| "登录已结束，请重新登录".to_string())?;
        Ok(json!({ "ok": true }))
    }

    pub(super) fn cmd_login_cancel(&mut self) -> Result<Value, String> {
        let had_session = self.cancel_login_session();
        let had_pending = self.drop_pending_login();
        if had_session || had_pending {
            let method = self
                .login
                .as_ref()
                .map(|l| l.method.clone())
                .unwrap_or_default();
            self.login_error(&method, &LoginError::Cancelled.to_string());
        }
        Ok(json!({ "ok": true }))
    }

    /// 登录线程回来的结果。已被取消或被新登录取代的作废，令牌吊销。
    pub(super) fn on_login_done(&mut self, d: LoginDone) {
        if self.login_session.as_ref().map(|s| s.id) != Some(d.id) {
            if let Ok((g, _)) = d.result {
                revoke_in_background(&self.cfg.api_base, g.access_token);
            }
            return;
        }
        let Some(session) = self.login_session.take() else {
            return;
        };
        let method = self
            .login
            .as_ref()
            .map(|l| l.method.clone())
            .unwrap_or_default();
        let (grant, acct) = match d.result {
            Ok(r) => r,
            Err(e) => return self.login_error(&method, &e.to_string()),
        };
        let current = match &self.settings.backend {
            Some(Target::Official { account_id, .. }) if !account_id.is_empty() => {
                Some(account_id.clone())
            }
            _ => None,
        };
        let differs = |want: Option<&String>| want.is_some_and(|w| *w != grant.account_id);
        let other = differs(session.expect_account.as_ref()) || differs(current.as_ref());
        if other {
            revoke_in_background(&self.cfg.api_base, grant.access_token);
            return self.login_error(&method, &LoginError::OtherAccount.to_string());
        }
        log!("登录成功：账号 {}", grant.account_id);
        self.login = Some(LoginStatus {
            id: d.id,
            state: "ok".into(),
            method,
            account_id: grant.account_id.clone(),
            account: acct.masked.clone(),
            ..Default::default()
        });
        if current.as_deref() == Some(grant.account_id.as_str()) {
            // 当前就是这个账号（令牌失效后重新登录）：立刻换上新令牌并解除停止态
            self.drop_pending_login();
            self.commit_token(grant.access_token);
            if self.syncing {
                self.clear_halt_after_round = true;
            } else {
                self.after_user_fix();
            }
        } else {
            self.drop_pending_login();
            self.pending_login = Some(PendingLogin {
                account_id: grant.account_id,
                account: acct.masked,
                token: grant.access_token,
            });
        }
    }

    /// 导入官方账号配置文本时用的令牌与显示名：先取同账号刚登录的，再取机密里属于这个账号的。
    pub(super) fn import_token(&self, target: &Target) -> Result<(String, Option<String>), String> {
        let Target::Official { account_id, .. } = target else {
            return Err(wind_sync_ipc::LINK_NEED_LOGIN.to_string());
        };
        if let Some(p) = self
            .pending_login
            .as_ref()
            .filter(|p| p.account_id == *account_id)
        {
            return Ok((p.token.clone(), Some(p.account.clone())));
        }
        let fp = backend_fingerprint(Some(target));
        match (&self.secrets.backend_id, &self.secrets.password) {
            (Some(id), Some(t)) if Some(id) == fp.as_ref() => Ok((t.clone(), None)),
            _ => Err(wind_sync_ipc::LINK_NEED_LOGIN.to_string()),
        }
    }

    /// 设置已切到 `pending_login` 的账号：把令牌写进机密。
    pub(super) fn commit_pending_login(&mut self) {
        let Some(Target::Official { account_id, .. }) = &self.settings.backend else {
            return;
        };
        if self
            .pending_login
            .as_ref()
            .is_some_and(|p| p.account_id == *account_id)
            && let Some(p) = self.pending_login.take()
        {
            self.commit_token(p.token);
        }
    }

    /// 把令牌作为当前存储的密码写进机密；被换下的旧令牌后台吊销。
    fn commit_token(&mut self, token: String) {
        let fp = backend_fingerprint(self.settings.backend.as_ref());
        if self.secrets.backend_id == fp
            && let Some(old) = self.secrets.password.take()
            && old != token
        {
            revoke_in_background(&self.cfg.api_base, old);
        }
        self.secrets.password = Some(token);
        self.secrets.backend_id = fp;
        if let Err(e) = self.save_secrets() {
            log!("{e}");
        }
    }

    /// 退出前：取消登录，吊销没用上的令牌。与收尾本轮并行，调用方退出前 join（最多一个吊销超时）；
    /// 进程随即退出，不能交给后台吊销。
    pub(super) fn revoke_for_shutdown(&mut self) -> Option<std::thread::JoinHandle<()>> {
        self.cancel_login_session();
        let token = self.pending_login.take()?.token;
        let api = self.cfg.api_base.clone();
        std::thread::Builder::new()
            .name("sync-revoke".into())
            .spawn(move || revoke_now(&api, &token))
            .map_err(|e| log!("无法启动吊销令牌线程: {e}"))
            .ok()
    }

    /// 清除配置前：取消登录，同步吊销本机令牌与没用上的令牌（失败不阻塞）。
    pub(super) fn revoke_for_clear(&mut self) {
        self.cancel_login_session();
        self.login = None;
        let mut tokens: Vec<String> = self
            .pending_login
            .take()
            .map(|p| p.token)
            .into_iter()
            .collect();
        if let (Some(id), Some(token)) = (&self.secrets.backend_id, &self.secrets.password)
            && id.starts_with("official\n")
        {
            tokens.push(token.clone());
        }
        revoke_all_now(&self.cfg.api_base, &tokens);
    }
}
