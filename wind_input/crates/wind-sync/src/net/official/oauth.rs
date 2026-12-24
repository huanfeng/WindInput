//! 官方同步登录：OAuth 2.0 公开客户端（设计 `docs/design/sync-official.md` §2、§7.3）。
//!
//! 授权码 + PKCE（S256）为主，设备码兜底。OAuth 端点的错误按 RFC 平铺 `{error, error_description}`
//! 解析，与业务接口的嵌套错误体分开。令牌、授权码、`code_verifier` 不进错误文案。

use super::super::{host_of, map_status, map_transport, new_agent, transport_text};
use super::is_secure_endpoint;
use crate::backend::BackendError;
use crate::crypto::random_bytes;
use base64::Engine;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::time::Duration;

pub const CLIENT_ID: &str = "windinput";
pub use wind_sync_ipc::APP_REDIRECT;
const SCOPE: &str = "sync";
const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
/// 设备名最多这么多字符（服务端同样截断）。
const DEVICE_NAME_MAX: usize = 64;
const DEVICE_NAME_FALLBACK: &str = "本机";
/// 设备码响应没给 `interval` 时的轮询间隔（秒，RFC 8628）。
const DEFAULT_INTERVAL: u64 = 5;
/// `slow_down` 时间隔加这么多秒。
const SLOW_DOWN_STEP: u64 = 5;
const REVOKE_TIMEOUT: Duration = Duration::from_secs(5);
/// 设备码轮询单次令牌请求的超时。
const POLL_TIMEOUT: Duration = Duration::from_secs(15);
/// 轮询遇网络错误或服务端故障时间隔翻倍，最多到这么多秒。
const BACKOFF_MAX_INTERVAL: u64 = 60;
const WHAT: &str = "官方同步 登录";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LoginError {
    #[error("设备数已满，请到账号中心移除不用的设备后重试")]
    DeviceLimit,
    #[error("已取消授权")]
    Denied,
    #[error("验证码已过期，请重新获取")]
    Expired,
    #[error("已取消登录")]
    Cancelled,
    #[error("等待授权超时，请重试")]
    TimedOut,
    #[error("{}", wind_sync_ipc::LINK_ERR_OTHER_ACCOUNT)]
    OtherAccount,
    /// 服务端判定本机版本过旧（`client_outdated`），文案来自服务端。
    #[error("{0}")]
    Outdated(String),
    #[error("{0}")]
    Network(String),
    #[error("{0}")]
    Server(String),
}

/// 授权页与设备码请求里的设备标识。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceLabel {
    pub name: String,
    pub platform: &'static str,
}

impl DeviceLabel {
    /// 设备名去控制字符、trim 后为空时依次回退主机名、「本机」；按字符截断到 64。
    pub fn new(name: &str, host_name: Option<&str>) -> DeviceLabel {
        let clean = |s: &str| -> String {
            let s: String = s.chars().filter(|c| !c.is_control()).collect();
            s.trim().chars().take(DEVICE_NAME_MAX).collect()
        };
        let name = [Some(name), host_name]
            .into_iter()
            .flatten()
            .map(clean)
            .find(|s| !s.is_empty())
            .unwrap_or_else(|| DEVICE_NAME_FALLBACK.to_string());
        DeviceLabel {
            name,
            platform: platform(),
        }
    }
}

/// 授权请求里的 `platform`。服务端白名单只有 windows / macos / linux / android，鸿蒙暂报
/// `android`（同为手机）；服务端收下 `harmonyos` 后再改。
pub fn platform() -> &'static str {
    if cfg!(any(target_os = "android", target_env = "ohos")) {
        "android"
    } else if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

/// 授权服务器元数据里用到的端点（绝对 URL）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthMeta {
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub device_authorization_endpoint: String,
}

/// `client_outdated` 没给说明时的文案。
const OUTDATED_LOGIN: &str = "请把清风输入法更新到最新版本后再登录";

/// 授权页与设备码请求附带的版本参数（浏览器打开授权页带不了请求头）。
fn version_params() -> [(&'static str, String); 2] {
    [
        ("client_version", super::client_version().to_string()),
        ("format_level", crate::crypto::FORMAT_LEVEL.to_string()),
    ]
}

fn agent(url: &str) -> ureq::Agent {
    new_agent(true, false, &host_of(url))
}

fn network(t: &ureq::Transport) -> LoginError {
    LoginError::Network(format!("{WHAT}: {}", transport_text(t)))
}

fn server(msg: &str) -> LoginError {
    LoginError::Server(format!("{WHAT}: {msg}"))
}

fn parse_json_body(resp: ureq::Response) -> Result<Value, LoginError> {
    let text = resp
        .into_string()
        .map_err(|e| LoginError::Network(format!("{WHAT}: 读取响应失败: {e}")))?;
    serde_json::from_str(&text).map_err(|_| server("响应解析失败"))
}

fn str_field(v: &Value, k: &str) -> Option<String> {
    v.get(k)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// `GET {api}/.well-known/oauth-authorization-server`。
pub fn discover(api: &str) -> Result<OAuthMeta, LoginError> {
    let url = format!(
        "{}/.well-known/oauth-authorization-server",
        api.trim_end_matches('/')
    );
    let resp = match super::with_client_headers(agent(&url).get(&url)).call() {
        Ok(r) => r,
        Err(ureq::Error::Status(code, _)) => return Err(server(&format!("HTTP {code}"))),
        Err(ureq::Error::Transport(t)) => return Err(network(&t)),
    };
    let v = parse_json_body(resp)?;
    let field = |k: &str| str_field(&v, k).ok_or_else(|| server(&format!("元数据缺少 {k}")));
    let meta = OAuthMeta {
        authorization_endpoint: field("authorization_endpoint")?,
        token_endpoint: field("token_endpoint")?,
        device_authorization_endpoint: field("device_authorization_endpoint")?,
    };
    validate_meta(api, &meta)?;
    Ok(meta)
}

/// 取回的端点不可信：都须 https（或本机回环 http）；换码与设备码端点还要与 API 同主机，授权页可在账号域名上。
fn validate_meta(api: &str, m: &OAuthMeta) -> Result<(), LoginError> {
    let insecure = || server("授权服务器元数据的端点不安全");
    if !is_secure_endpoint(api)
        || !is_secure_endpoint(&m.authorization_endpoint)
        || !is_secure_endpoint(&m.token_endpoint)
        || !is_secure_endpoint(&m.device_authorization_endpoint)
    {
        return Err(insecure());
    }
    let origin = |u: &str| {
        u.trim().parse::<url::Url>().ok().map(|u| {
            (
                u.host_str().unwrap_or_default().to_ascii_lowercase(),
                u.port_or_known_default(),
            )
        })
    };
    let api_origin = origin(api);
    if origin(&m.token_endpoint) != api_origin
        || origin(&m.device_authorization_endpoint) != api_origin
    {
        return Err(insecure());
    }
    Ok(())
}

fn b64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// PKCE 参数与防 CSRF 的 `state`。不实现 Debug，免得 verifier 进日志。
pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
    pub state: String,
}

impl Pkce {
    /// 32 字节随机数作 verifier，S256 作 challenge，均为 base64url 无填充。
    pub fn new() -> Pkce {
        let verifier = b64url(&random_bytes::<32>());
        let challenge = b64url(&Sha256::digest(verifier.as_bytes()));
        Pkce {
            verifier,
            challenge,
            state: b64url(&random_bytes::<32>()),
        }
    }
}

impl Default for Pkce {
    fn default() -> Self {
        Self::new()
    }
}

fn form(pairs: &[(&str, &str)]) -> String {
    let mut s = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        s.append_pair(k, v);
    }
    s.finish()
}

/// 授权页地址（浏览器打开）。
pub fn authorize_url(m: &OAuthMeta, p: &Pkce, redirect_uri: &str, d: &DeviceLabel) -> String {
    let [(vk, vv), (lk, lv)] = version_params();
    let q = form(&[
        ("response_type", "code"),
        ("client_id", CLIENT_ID),
        ("redirect_uri", redirect_uri),
        ("code_challenge", &p.challenge),
        ("code_challenge_method", "S256"),
        ("state", &p.state),
        ("scope", SCOPE),
        ("device_name", &d.name),
        ("platform", d.platform),
        (vk, &vv),
        (lk, &lv),
    ]);
    let sep = if m.authorization_endpoint.contains('?') {
        '&'
    } else {
        '?'
    };
    format!("{}{sep}{q}", m.authorization_endpoint)
}

/// 回调解析结果（回环监听要区分「state 不符」与授权方给的错误）。
pub(crate) enum Callback {
    /// 既无 `code` 也无 `error`。
    Unrelated,
    BadState,
    Code(String),
    Error(LoginError),
}

pub(crate) fn classify_callback(url_or_query: &str, state: &str) -> Callback {
    let s = url_or_query.split('#').next().unwrap_or("");
    let query = s.split_once('?').map_or(s, |(_, q)| q);
    let mut code = None;
    let mut error = None;
    let mut description = None;
    let mut got_state = None;
    for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
        match k.as_ref() {
            "code" => code = Some(v.into_owned()),
            "error" => error = Some(v.into_owned()),
            "error_description" => description = Some(v.into_owned()),
            "state" => got_state = Some(v.into_owned()),
            _ => {}
        }
    }
    let code = code.filter(|c| !c.is_empty());
    if code.is_none() && error.is_none() {
        return Callback::Unrelated;
    }
    if got_state.as_deref() != Some(state) {
        return Callback::BadState;
    }
    match (error, code) {
        (Some(e), _) => Callback::Error(map_oauth_error(&e, description.as_deref())),
        (None, Some(c)) => Callback::Code(c),
        (None, None) => Callback::Unrelated,
    }
}

/// 解析授权回调（回环地址或 [`APP_REDIRECT`]）：不是回调 → `Ok(None)`；`state` 不符或授权方报错 → `Err`。
pub fn parse_callback(url_or_query: &str, state: &str) -> Result<Option<String>, LoginError> {
    match classify_callback(url_or_query, state) {
        Callback::Unrelated => Ok(None),
        Callback::Code(c) => Ok(Some(c)),
        Callback::BadState => Err(bad_state()),
        Callback::Error(e) => Err(e),
    }
}

pub(crate) fn bad_state() -> LoginError {
    server("授权回调校验失败（state 不符）")
}

/// OAuth 平铺错误码 → 登录错误（`authorization_pending` / `slow_down` 由轮询自己处理）。
fn map_oauth_error(error: &str, description: Option<&str>) -> LoginError {
    match error {
        "access_denied" => LoginError::Denied,
        "expired_token" => LoginError::Expired,
        "device_limit" => LoginError::DeviceLimit,
        "client_outdated" => LoginError::Outdated(
            description
                .filter(|d| !d.is_empty())
                .unwrap_or(OUTDATED_LOGIN)
                .to_string(),
        ),
        _ => server(description.filter(|d| !d.is_empty()).unwrap_or(error)),
    }
}

/// OAuth 端点的失败：4xx 平铺错误体、网络或服务端故障（可再试）、其它已归类的登录错误。
enum FormFail {
    OAuth(String, Option<String>),
    /// 网络错误、5xx、响应不是 JSON。
    Retryable(LoginError),
    Login(LoginError),
}

impl FormFail {
    fn into_login(self) -> LoginError {
        match self {
            FormFail::OAuth(e, d) => map_oauth_error(&e, d.as_deref()),
            FormFail::Retryable(e) | FormFail::Login(e) => e,
        }
    }
}

/// 向 OAuth 端点 POST 表单（`application/x-www-form-urlencoded`）。
fn post_form(
    url: &str,
    pairs: &[(&str, &str)],
    timeout: Option<Duration>,
) -> Result<Value, FormFail> {
    let mut req = super::with_client_headers(agent(url).post(url))
        .set("Content-Type", "application/x-www-form-urlencoded")
        .set("Accept", "application/json");
    if let Some(t) = timeout {
        req = req.timeout(t);
    }
    match req.send_string(&form(pairs)) {
        Ok(resp) => parse_json_body(resp).map_err(FormFail::Retryable),
        Err(ureq::Error::Status(code, resp)) => {
            let v = resp
                .into_string()
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok());
            let error = v.as_ref().and_then(|v| str_field(v, "error"));
            let description = v.as_ref().and_then(|v| str_field(v, "error_description"));
            match error {
                Some(e) if code < 500 => Err(FormFail::OAuth(e, description)),
                Some(e) => Err(FormFail::Retryable(map_oauth_error(
                    &e,
                    description.as_deref(),
                ))),
                None if code >= 500 => Err(FormFail::Retryable(server(&format!("HTTP {code}")))),
                None => Err(FormFail::Login(server(&format!("HTTP {code}")))),
            }
        }
        Err(ureq::Error::Transport(t)) => Err(FormFail::Retryable(network(&t))),
    }
}

/// 令牌响应：`account_id` 以此为准，`me` 只取邮箱打码。
#[derive(Clone, PartialEq, Eq)]
pub struct TokenGrant {
    pub access_token: String,
    pub account_id: String,
}

impl std::fmt::Debug for TokenGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenGrant")
            .field("account_id", &self.account_id)
            .finish_non_exhaustive()
    }
}

fn token_grant(v: &Value) -> Result<TokenGrant, LoginError> {
    match (str_field(v, "access_token"), str_field(v, "account_id")) {
        (Some(access_token), Some(account_id)) => Ok(TokenGrant {
            access_token,
            account_id,
        }),
        _ => Err(server("令牌响应缺少 access_token / account_id")),
    }
}

/// 授权码换令牌。
pub fn exchange_code(
    m: &OAuthMeta,
    code: &str,
    p: &Pkce,
    redirect_uri: &str,
) -> Result<TokenGrant, LoginError> {
    let v = post_form(
        &m.token_endpoint,
        &[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect_uri),
            ("client_id", CLIENT_ID),
            ("code_verifier", &p.verifier),
        ],
        None,
    )
    .map_err(FormFail::into_login)?;
    token_grant(&v)
}

/// 设备码响应（`verification_uri_complete` 不用）。
#[derive(Clone, PartialEq, Eq)]
pub struct DeviceCode {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub interval: u64,
    pub expires_in: u64,
}

impl std::fmt::Debug for DeviceCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceCode")
            .field("user_code", &self.user_code)
            .field("verification_uri", &self.verification_uri)
            .field("interval", &self.interval)
            .field("expires_in", &self.expires_in)
            .finish_non_exhaustive()
    }
}

pub fn start_device(m: &OAuthMeta, d: &DeviceLabel) -> Result<DeviceCode, LoginError> {
    let [(vk, vv), (lk, lv)] = version_params();
    let v = post_form(
        &m.device_authorization_endpoint,
        &[
            ("client_id", CLIENT_ID),
            ("scope", SCOPE),
            ("device_name", &d.name),
            ("platform", d.platform),
            (vk, &vv),
            (lk, &lv),
        ],
        None,
    )
    .map_err(FormFail::into_login)?;
    let field = |k: &str| str_field(&v, k).ok_or_else(|| server(&format!("设备码响应缺少 {k}")));
    Ok(DeviceCode {
        device_code: field("device_code")?,
        user_code: field("user_code")?,
        verification_uri: field("verification_uri")?,
        interval: v
            .get("interval")
            .and_then(Value::as_u64)
            .filter(|&i| i > 0)
            .unwrap_or(DEFAULT_INTERVAL),
        expires_in: v
            .get("expires_in")
            .and_then(Value::as_u64)
            .ok_or_else(|| server("设备码响应缺少 expires_in"))?,
    })
}

/// 按 `interval` 轮询令牌端点，每次请求前先等；`slow_down` 时间隔加 5 秒；网络错误、5xx、非 JSON 响应时
/// 间隔翻倍（上限 60 秒）继续；累计等待达到 `expires_in` 即过期。
pub fn poll_device(
    m: &OAuthMeta,
    dc: &DeviceCode,
    cancelled: &dyn Fn() -> bool,
    sleep: &dyn Fn(Duration),
) -> Result<TokenGrant, LoginError> {
    let mut interval = dc.interval.max(1);
    let mut waited = 0u64;
    loop {
        if cancelled() {
            return Err(LoginError::Cancelled);
        }
        if waited >= dc.expires_in {
            return Err(LoginError::Expired);
        }
        sleep(Duration::from_secs(interval));
        waited = waited.saturating_add(interval);
        if cancelled() {
            return Err(LoginError::Cancelled);
        }
        let r = post_form(
            &m.token_endpoint,
            &[
                ("grant_type", DEVICE_GRANT),
                ("device_code", &dc.device_code),
                ("client_id", CLIENT_ID),
            ],
            Some(POLL_TIMEOUT),
        );
        match r {
            Ok(v) => return token_grant(&v),
            Err(FormFail::OAuth(e, _)) if e == "authorization_pending" => {}
            Err(FormFail::OAuth(e, _)) if e == "slow_down" => interval += SLOW_DOWN_STEP,
            // 瞬断或服务端故障：过期前放慢继续轮询
            Err(FormFail::Retryable(_)) => {
                interval = interval
                    .saturating_mul(2)
                    .min(BACKOFF_MAX_INTERVAL)
                    .max(interval);
            }
            Err(f) => return Err(f.into_login()),
        }
    }
}

/// 登录的账号：`id` 来自令牌响应，`masked` 为打码邮箱。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub id: String,
    pub masked: String,
}

/// `GET /v1/account/me` 取邮箱打码；`user.id` 须与令牌响应的 `account_id` 一致。
pub fn me(api: &str, grant: &TokenGrant) -> Result<Account, LoginError> {
    let url = format!("{}/v1/account/me", api.trim_end_matches('/'));
    let r = super::with_client_headers(agent(&url).get(&url))
        .set("Authorization", &format!("Bearer {}", grant.access_token))
        .set("Accept", "application/json")
        .call();
    let resp = match r {
        Ok(r) => r,
        Err(ureq::Error::Status(code, resp)) => {
            let body = resp.into_string().unwrap_or_default();
            let e = super::api_error(code, body.as_bytes(), None);
            return Err(server(&e.message));
        }
        Err(ureq::Error::Transport(t)) => return Err(network(&t)),
    };
    let v = parse_json_body(resp)?;
    let user = v.get("user").cloned().unwrap_or(Value::Null);
    let id = str_field(&user, "id").ok_or_else(|| server("账号信息缺少 user.id"))?;
    if id != grant.account_id {
        return Err(server("账号信息与令牌不符"));
    }
    Ok(Account {
        id,
        masked: mask_email(&str_field(&user, "email").unwrap_or_default()),
    })
}

/// `alice@example.com` → `a***@example.com`；没有 `@` 或 `@` 在开头 → `***`。
pub fn mask_email(email: &str) -> String {
    match email.split_once('@') {
        Some((local, domain)) => match local.chars().next() {
            Some(first) => format!("{first}***@{domain}"),
            None => "***".into(),
        },
        None => "***".into(),
    }
}

/// `DELETE /v1/oauth/token` 吊销令牌，超时 5 秒；令牌已失效（401）也算成功。
pub fn revoke(api: &str, token: &str) -> Result<(), BackendError> {
    let what = "官方同步 吊销令牌";
    let url = format!("{}/v1/oauth/token", api.trim_end_matches('/'));
    let r = super::with_client_headers(agent(&url).delete(&url))
        .timeout(REVOKE_TIMEOUT)
        .set("Authorization", &format!("Bearer {token}"))
        .call();
    match r {
        Ok(_) | Err(ureq::Error::Status(401, _)) => Ok(()),
        Err(ureq::Error::Status(code, _)) => Err(map_status(code, what)),
        Err(ureq::Error::Transport(t)) => Err(map_transport(&t, what)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(auth: &str, token: &str, device: &str) -> OAuthMeta {
        OAuthMeta {
            authorization_endpoint: auth.into(),
            token_endpoint: token.into(),
            device_authorization_endpoint: device.into(),
        }
    }

    #[test]
    fn validate_meta_accepts_account_domain_for_authorize() {
        let api = "https://api.example.com";
        let m = meta(
            "https://account.example.com/authorize",
            "https://api.example.com/v1/oauth/token",
            "https://api.example.com/v1/oauth/device_authorization",
        );
        assert!(validate_meta(api, &m).is_ok());
        let local = "http://127.0.0.1:8080";
        let m = meta(
            "http://127.0.0.1:8080/oauth/authorize",
            "http://127.0.0.1:8080/v1/oauth/token",
            "http://127.0.0.1:8080/v1/oauth/device_authorization",
        );
        assert!(validate_meta(local, &m).is_ok());
    }

    #[test]
    fn validate_meta_rejects_untrusted_endpoints() {
        let api = "https://api.example.com";
        let good_t = "https://api.example.com/v1/oauth/token";
        let good_d = "https://api.example.com/v1/oauth/device_authorization";
        let good_a = "https://account.example.com/authorize";
        // 授权页走明文 / 非 https
        assert!(
            validate_meta(
                api,
                &meta("http://account.example.com/authorize", good_t, good_d)
            )
            .is_err()
        );
        // 换码端点换了主机、降级为明文、端口不同
        assert!(
            validate_meta(
                api,
                &meta(good_a, "https://evil.example.com/v1/oauth/token", good_d)
            )
            .is_err()
        );
        assert!(
            validate_meta(
                api,
                &meta(good_a, "http://api.example.com/v1/oauth/token", good_d)
            )
            .is_err()
        );
        assert!(
            validate_meta(
                api,
                &meta(
                    good_a,
                    "https://api.example.com:8443/v1/oauth/token",
                    good_d
                )
            )
            .is_err()
        );
        // 设备码端点换了主机
        assert!(validate_meta(api, &meta(good_a, good_t, "https://evil.example.com/d")).is_err());
        // API 自己不安全
        assert!(validate_meta("http://api.example.com", &meta(good_a, good_t, good_d)).is_err());
        // 带凭据的地址
        assert!(
            validate_meta(
                api,
                &meta("https://u:p@account.example.com/a", good_t, good_d)
            )
            .is_err()
        );
    }

    #[test]
    fn parse_callback_app_scheme() {
        let u = format!("{APP_REDIRECT}?code=x&state=s");
        assert_eq!(parse_callback(&u, "s"), Ok(Some("x".into())));
        assert!(parse_callback(&u, "t").is_err());
        assert_eq!(parse_callback(APP_REDIRECT, "s"), Ok(None));
        assert_eq!(parse_callback("code=&state=s", "s"), Ok(None));
        assert_eq!(
            parse_callback(&format!("{APP_REDIRECT}?error=access_denied&state=s"), "s"),
            Err(LoginError::Denied)
        );
        // 同步已关闭时授权页「取消」的回跳：error_description 是 URL 编码的中文，解码后原样展示
        assert_eq!(
            parse_callback(
                &format!(
                    "{APP_REDIRECT}?error=sync_disabled&error_description=%E5%AE%98%E6%96%B9%E5%90%8C%E6%AD%A5%E5%B7%B2%E5%85%B3%E9%97%AD%EF%BC%8C%E8%AF%B7%E5%85%88%E5%9C%A8%E8%B4%A6%E5%8F%B7%E4%B8%AD%E5%BF%83%E3%80%8C%E5%AE%98%E6%96%B9%E5%90%8C%E6%AD%A5%E3%80%8D%E9%A1%B5%E5%BC%80%E5%90%AF%E5%90%8E%E5%86%8D%E4%BD%BF%E7%94%A8&state=s"
                ),
                "s"
            ),
            Err(server(
                "官方同步已关闭，请先在账号中心「官方同步」页开启后再使用"
            ))
        );
        // 错误回跳的 state 不符同样拒绝
        assert_eq!(
            parse_callback("error=access_denied&state=x", "s"),
            Err(bad_state())
        );
    }

    #[test]
    fn mask_email_cases() {
        assert_eq!(mask_email("alice@example.com"), "a***@example.com");
        assert_eq!(mask_email("张三@例子.中国"), "张***@例子.中国");
        assert_eq!(mask_email("noat"), "***");
        assert_eq!(mask_email("@example.com"), "***");
        assert_eq!(mask_email(""), "***");
    }

    #[test]
    fn device_label_falls_back() {
        assert_eq!(DeviceLabel::new(" 书房 ", Some("host")).name, "书房");
        assert_eq!(DeviceLabel::new("  ", Some(" host ")).name, "host");
        assert_eq!(DeviceLabel::new("\u{7}", None).name, "本机");
        assert_eq!(DeviceLabel::new("", Some("")).name, "本机");
        let long = "长".repeat(100);
        assert_eq!(DeviceLabel::new(&long, None).name.chars().count(), 64);
        assert_eq!(DeviceLabel::new("x", None).platform, platform());
    }

    #[test]
    fn oauth_error_mapping() {
        assert_eq!(map_oauth_error("access_denied", None), LoginError::Denied);
        assert_eq!(map_oauth_error("expired_token", None), LoginError::Expired);
        assert_eq!(
            map_oauth_error("device_limit", None),
            LoginError::DeviceLimit
        );
        assert_eq!(
            map_oauth_error("invalid_grant", Some("码无效")),
            server("码无效")
        );
        assert_eq!(
            map_oauth_error("server_error", None),
            server("server_error")
        );
        // 同步已关闭：令牌端点或授权页「取消」回调都带说明，原样展示
        assert_eq!(
            map_oauth_error("sync_disabled", Some("官方同步已关闭")),
            server("官方同步已关闭")
        );
    }

    #[test]
    fn other_account_text_matches_ipc() {
        assert_eq!(
            LoginError::OtherAccount.to_string(),
            wind_sync_ipc::LINK_ERR_OTHER_ACCOUNT
        );
    }

    #[test]
    fn pkce_shape() {
        let p = Pkce::new();
        assert_eq!(p.verifier.len(), 43);
        assert_eq!(p.challenge, b64url(&Sha256::digest(p.verifier.as_bytes())));
        assert_ne!(p.state, Pkce::new().state);
    }
}
