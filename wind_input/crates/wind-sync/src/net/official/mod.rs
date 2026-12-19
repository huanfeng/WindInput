//! 官方同步后端（设计 `docs/design/sync-official.md`）。
//!
//! 业务接口（`/v1/sync/*`）带设备令牌；对象读写先向 `/v1/sync/sign` 申报，再按返回的
//! `{url, method, headers}` 直接传输。签名按 `(操作, 键[, md5])` 缓存，`prepare` 一次签一批。
//! 两层错误分开映射：业务接口按错误码（`api_error`），直传按存储的 HTTP 状态码。
//! 错误文本与日志里不带签名 URL 和令牌。

#[cfg(any(test, feature = "fake-cloud"))]
pub mod fake;
pub mod loopback;
pub mod oauth;

use super::{host_of, map_transport, new_agent, parse_iso_date, read_body};
use crate::backend::{
    AccountState, AccountStatus, Backend, BackendError, LevelOutcome, ObjMeta, PlannedOp,
    ProviderUsage, QuotaReason, RELOGIN,
};
use crate::manifest;
use base64::Engine;
use md5::{Digest, Md5};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const DEFAULT_API: &str = "https://api.windinput.com";

/// 每批签名的最多项数。
pub const SIGN_BATCH: usize = 100;

/// 签名 URL 在 `expires_at` 前这么多秒即视为失效。
const EXPIRY_MARGIN_SECS: u64 = 30;

/// `retry_after` 不超过这个秒数才原地等一次再试；更长的交给退避。
const MAX_INLINE_WAIT_SECS: u64 = 10;

const RATE_LIMITED: &str = "请求过于频繁，稍后重试";

/// 客户端版本头：`<平台>/<版本>`（docs/design/sync-format-compat.md §9.1）。
pub const CLIENT_HEADER: &str = "X-Wind-Client";
/// 本机支持的远端格式级别。
pub const LEVEL_HEADER: &str = "X-Wind-Format-Level";

/// 本客户端的版本号（`docs/VERSION`）。
pub fn client_version() -> &'static str {
    env!("WIND_APP_VERSION")
}

/// 发往官方服务（业务接口与 OAuth 端点）的每个请求都带的版本头；直传存储不带。
pub(crate) fn with_client_headers(req: ureq::Request) -> ureq::Request {
    req.set(
        CLIENT_HEADER,
        &format!("{}/{}", oauth::platform(), client_version()),
    )
    .set(LEVEL_HEADER, &crate::crypto::FORMAT_LEVEL.to_string())
}

/// 官方同步的端点只认 https，或本机回环上的 http（测试用）：设备令牌与授权码不能走明文，也不能发往带凭据的地址。
pub(crate) fn is_secure_endpoint(url: &str) -> bool {
    let Ok(u) = url.trim().parse::<url::Url>() else {
        return false;
    };
    if !u.username().is_empty() || u.password().is_some() {
        return false;
    }
    match (u.scheme(), u.host()) {
        ("https", Some(_)) => true,
        ("http", Some(url::Host::Domain(d))) => d.eq_ignore_ascii_case("localhost"),
        ("http", Some(url::Host::Ipv4(ip))) => ip.is_loopback(),
        ("http", Some(url::Host::Ipv6(ip))) => ip.is_loopback(),
        _ => false,
    }
}

/// API 根地址：`WIND_SYNC_API` 优先（测试用，须满足 [`is_secure_endpoint`]，否则忽略），否则 [`DEFAULT_API`]。
pub fn api_base() -> String {
    api_base_from(std::env::var("WIND_SYNC_API").ok().as_deref())
}

fn api_base_from(env: Option<&str>) -> String {
    match env.map(str::trim).filter(|v| !v.is_empty()) {
        Some(v) if is_secure_endpoint(v) => v.trim_end_matches('/').to_string(),
        Some(_) => {
            eprintln!("[wind-sync] 忽略 WIND_SYNC_API：只接受 https 或本机回环的 http");
            DEFAULT_API.to_string()
        }
        None => DEFAULT_API.to_string(),
    }
}

#[derive(Debug, Clone)]
pub struct OfficialConfig {
    pub api_base: String,
    /// 设备令牌（机密，不进日志与错误文案）。
    pub token: String,
    pub proxy_from_env: bool,
}

/// 业务接口的错误体（嵌套形态 `{"error":{"code","message",…}}`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ApiError {
    /// 解析不了的体为 `None`。
    pub code: Option<String>,
    pub message: String,
    /// 先取 error 对象里的 `retry_after`，没有再取 `Retry-After` 头。
    pub retry_after: Option<u64>,
}

pub(crate) fn api_error(status: u16, body: &[u8], retry_after_header: Option<&str>) -> ApiError {
    let err = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| v.get("error").filter(|e| e.is_object()).cloned());
    let code = err
        .as_ref()
        .and_then(|e| e.get("code"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let message = err
        .as_ref()
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .map_or_else(|| format!("HTTP {status}"), str::to_string);
    let retry_after = err
        .as_ref()
        .and_then(|e| e.get("retry_after"))
        .and_then(Value::as_u64)
        .or_else(|| retry_after_header.and_then(|h| h.trim().parse().ok()));
    ApiError {
        code,
        message,
        retry_after,
    }
}

/// 时间字段：unix 秒整数或 RFC 3339（`Z` 结尾）字符串；`null` / 其它为 `None`。
pub(crate) fn parse_time(v: &Value) -> Option<u64> {
    match v {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => parse_iso_date(s),
        _ => None,
    }
}

/// 业务接口失败的分类结果。
enum ApiFail {
    /// 可原地等这么多秒再试一次。
    RateLimited(Option<u64>),
    /// 升级格式级别被拒：账号下还有版本不够的设备（文案来自服务端）。
    DevicesOutdated(String),
    Err(BackendError),
}

/// 本机版本过旧时服务端没给文案的兜底。
const OUTDATED_FALLBACK: &str = "请把清风输入法更新到最新版本";

/// 业务接口错误 → 分类：先按错误码，认不出的码按状态码兜底。
fn classify_api(status: u16, e: &ApiError, what: &str) -> ApiFail {
    let msg = || format!("{what}: {}", e.message);
    let err = match e.code.as_deref() {
        Some("unauthorized") => BackendError::Auth(RELOGIN.into()),
        // 用户在账号中心关闭了官方同步：令牌已被注销（这里只会在与关闭并发的请求上见到），
        // 按登录失效处理，界面给出「重新登录」；重新登录时授权页 / 令牌端点会说明是同步已关闭
        Some("sync_disabled") => BackendError::Auth(RELOGIN.into()),
        Some("quota_exceeded") => BackendError::Quota(QuotaReason::Full),
        Some("read_only") => BackendError::Quota(QuotaReason::ReadOnly),
        Some("rate_limited") => return ApiFail::RateLimited(e.retry_after),
        Some("devices_outdated") => return ApiFail::DevicesOutdated(e.message.clone()),
        Some("client_outdated") => BackendError::ClientOutdated(outdated_message(e)),
        Some("not_found") => BackendError::NotFound(msg()),
        Some("invalid_key" | "too_large" | "bad_request") => BackendError::Fatal(msg()),
        _ => match status {
            401 => BackendError::Auth(RELOGIN.into()),
            426 => BackendError::ClientOutdated(outdated_message(e)),
            429 => return ApiFail::RateLimited(e.retry_after),
            500..=599 => BackendError::Transient(msg()),
            _ if e.code.is_none() => BackendError::Transient(msg()),
            _ => BackendError::Fatal(msg()),
        },
    };
    ApiFail::Err(err)
}

/// 服务端给的更新提示原样展示（没有错误体时 message 是「HTTP 426」，换成兜底文案）。
fn outdated_message(e: &ApiError) -> String {
    if e.code.is_none() || e.message.trim().is_empty() {
        OUTDATED_FALLBACK.into()
    } else {
        e.message.clone()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Op {
    Get,
    Put,
}

/// 签名缓存的键：put 带 md5（同键不同内容要另签）。
type CacheKey = (Op, String, Option<String>);

/// 一项签名的结果。
#[derive(Debug, Clone)]
struct Signed {
    url: String,
    method: String,
    headers: Vec<(String, String)>,
    expires_at: Option<u64>,
}

/// 一项待签名的申报。
struct Item {
    op: Op,
    key: String,
    /// put 才有：(size, md5)
    put: Option<(u64, String)>,
}

impl Item {
    fn get(key: &str) -> Self {
        Item {
            op: Op::Get,
            key: key.to_string(),
            put: None,
        }
    }
    fn put(key: &str, bytes: &[u8]) -> Self {
        Item {
            op: Op::Put,
            key: key.to_string(),
            put: Some((bytes.len() as u64, md5_b64(bytes))),
        }
    }
    fn cache_key(&self) -> CacheKey {
        (
            self.op,
            self.key.clone(),
            self.put.as_ref().map(|p| p.1.clone()),
        )
    }
    fn to_json(&self) -> Value {
        match &self.put {
            None => json!({"op": "get", "key": self.key}),
            Some((size, md5)) => json!({"op": "put", "key": self.key, "size": size, "md5": md5}),
        }
    }
}

/// 上传字节的 MD5，带填充的标准 base64。
fn md5_b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(Md5::digest(bytes))
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// 直传失败的分类。
enum XferFail {
    /// 存储回 403：URL 过期或签名不符，重签一次。
    Forbidden,
    NotFound,
    Err(BackendError),
}

pub struct OfficialBackend {
    api: String,
    token: String,
    proxy_from_env: bool,
    /// 业务接口用的 agent（代理按 API 主机决定）。
    agent: ureq::Agent,
    /// 直传用的 agent，按签名 URL 的主机懒建（代理按存储主机决定）。
    storage_agents: Mutex<HashMap<String, ureq::Agent>>,
    cache: Mutex<HashMap<CacheKey, Signed>>,
}

impl OfficialBackend {
    pub fn new(cfg: &OfficialConfig) -> Self {
        let api = cfg.api_base.trim().trim_end_matches('/').to_string();
        Self {
            agent: new_agent(cfg.proxy_from_env, false, &host_of(&api)),
            proxy_from_env: cfg.proxy_from_env,
            storage_agents: Mutex::new(HashMap::new()),
            api,
            token: cfg.token.clone(),
            cache: Mutex::new(HashMap::new()),
        }
    }

    fn cache(&self) -> std::sync::MutexGuard<'_, HashMap<CacheKey, Signed>> {
        self.cache.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 直传目标主机的 agent。
    fn storage_agent(&self, url: &str) -> ureq::Agent {
        let host = host_of(url);
        let mut m = self
            .storage_agents
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        m.entry(host)
            .or_insert_with_key(|h| new_agent(self.proxy_from_env, false, h))
            .clone()
    }

    /// 业务请求；`not_found` 只有 stat / delete 认，其余端点按 `Fatal`。
    fn call_api(
        &self,
        method: &str,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&Value>,
        what: &str,
    ) -> Result<Vec<u8>, BackendError> {
        match self.request_api(method, path, query, body, what) {
            Err(BackendError::NotFound(m)) => Err(BackendError::Fatal(m)),
            r => r,
        }
    }

    /// 发一次业务请求，`not_found` 返回 `NotFound`；限流时 `retry_after` 不超过上限就等一次再试。
    fn request_api(
        &self,
        method: &str,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&Value>,
        what: &str,
    ) -> Result<Vec<u8>, BackendError> {
        self.request_api_inner(method, path, query, body, what)
            .map_err(|f| match f {
                Fail::Backend(e) => e,
                // 只有升级接口会回；别处出现按服务异常处理
                Fail::Outdated(m) => BackendError::Fatal(format!("{what}: {m}")),
            })
    }

    fn request_api_inner(
        &self,
        method: &str,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&Value>,
        what: &str,
    ) -> Result<Vec<u8>, Fail> {
        for attempt in 0..2 {
            let mut req = with_client_headers(
                self.agent
                    .request(method, &format!("{}{path}", self.api))
                    .set("Authorization", &format!("Bearer {}", self.token))
                    .set("Accept", "application/json"),
            );
            for (k, v) in query {
                req = req.query(k, v);
            }
            let r = match body {
                Some(b) => req
                    .set("Content-Type", "application/json")
                    .send_string(&b.to_string()),
                None => req.call(),
            };
            let (status, resp) = match r {
                Ok(resp) if (200..300).contains(&resp.status()) => {
                    return read_body(resp, what).map_err(Fail::Backend);
                }
                Ok(resp) => (resp.status(), resp),
                Err(ureq::Error::Status(code, resp)) => (code, resp),
                Err(ureq::Error::Transport(t)) => {
                    return Err(Fail::Backend(map_transport(&t, what)));
                }
            };
            let header = resp.header("Retry-After").map(str::to_string);
            let body = read_body(resp, what).map_err(Fail::Backend)?;
            let e = api_error(status, &body, header.as_deref());
            match classify_api(status, &e, what) {
                ApiFail::Err(err) => return Err(Fail::Backend(err)),
                ApiFail::DevicesOutdated(m) => return Err(Fail::Outdated(m)),
                ApiFail::RateLimited(Some(secs))
                    if attempt == 0 && secs <= MAX_INLINE_WAIT_SECS =>
                {
                    std::thread::sleep(Duration::from_secs(secs));
                }
                ApiFail::RateLimited(_) => {
                    return Err(Fail::Backend(BackendError::Transient(format!(
                        "{what}: {RATE_LIMITED}"
                    ))));
                }
            }
        }
        Err(Fail::Backend(BackendError::Transient(format!(
            "{what}: {RATE_LIMITED}"
        ))))
    }

    fn call_json(
        &self,
        method: &str,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&Value>,
        what: &str,
    ) -> Result<Value, BackendError> {
        parse_json(&self.call_api(method, path, query, body, what)?, what)
    }

    /// 签一批（≤ [`SIGN_BATCH`]）并写入缓存。
    fn sign(&self, items: &[Item]) -> Result<Vec<Signed>, BackendError> {
        let what = "官方同步 签名";
        let body = json!({"items": items.iter().map(Item::to_json).collect::<Vec<_>>()});
        let v = self.call_json("POST", "/v1/sync/sign", &[], Some(&body), what)?;
        let arr = v
            .get("items")
            .and_then(Value::as_array)
            .filter(|a| a.len() == items.len())
            .ok_or_else(|| BackendError::Fatal(format!("{what}: 响应项数不符")))?;
        let mut out = Vec::with_capacity(arr.len());
        let mut cache = self.cache();
        for (it, s) in items.iter().zip(arr) {
            let signed = parse_signed(s)
                .ok_or_else(|| BackendError::Fatal(format!("{what}: 响应缺少 url / method")))?;
            cache.insert(it.cache_key(), signed.clone());
            out.push(signed);
        }
        Ok(out)
    }

    /// 缓存里未失效的签名，没有就单独签一次。
    fn signed(&self, item: &Item) -> Result<Signed, BackendError> {
        let ck = item.cache_key();
        if let Some(s) = self.cache().get(&ck).filter(|s| fresh(s, now_secs())) {
            return Ok(s.clone());
        }
        self.sign(std::slice::from_ref(item))?
            .pop()
            .ok_or_else(|| BackendError::Fatal("官方同步 签名: 响应为空".into()))
    }

    /// 按签名结果直传。
    fn transfer(&self, s: &Signed, body: Option<&[u8]>, what: &str) -> Result<Vec<u8>, XferFail> {
        let mut req = self.storage_agent(&s.url).request(&s.method, &s.url);
        for (k, v) in &s.headers {
            // 正文长度由 ureq 按实际字节自带，避免重复头
            if !k.eq_ignore_ascii_case("content-length") {
                req = req.set(k, v);
            }
        }
        let r = match body {
            Some(b) => req.send_bytes(b),
            None => req.call(),
        };
        let code = match r {
            Ok(resp) if (200..300).contains(&resp.status()) => {
                return read_body(resp, what).map_err(XferFail::Err);
            }
            Ok(resp) => resp.status(),
            Err(ureq::Error::Status(code, _)) => code,
            Err(ureq::Error::Transport(t)) => return Err(XferFail::Err(map_transport(&t, what))),
        };
        let msg = format!("{what}: HTTP {code}");
        Err(match code {
            403 => XferFail::Forbidden,
            404 => XferFail::NotFound,
            400 | 408 | 429 | 500..=599 => XferFail::Err(BackendError::Transient(msg)),
            _ => XferFail::Err(BackendError::Fatal(msg)),
        })
    }

    /// 签名 + 直传；存储回 403 时清缓存重签一次，仍 403 归 `Transient`。404 返回 `Ok(None)`。
    fn signed_transfer(
        &self,
        item: &Item,
        body: Option<&[u8]>,
        what: &str,
    ) -> Result<Option<Vec<u8>>, BackendError> {
        let ck = item.cache_key();
        for _ in 0..2 {
            let s = self.signed(item)?;
            let r = self.transfer(&s, body, what);
            if r.is_err() {
                // 失败过的签名不再复用
                self.cache().remove(&ck);
            }
            match r {
                Ok(bytes) => return Ok(Some(bytes)),
                Err(XferFail::NotFound) => return Ok(None),
                Err(XferFail::Err(e)) => return Err(e),
                Err(XferFail::Forbidden) => {}
            }
        }
        Err(BackendError::Transient(format!(
            "{what}: 存储拒绝访问（签名失效）"
        )))
    }

    fn fetch_usage(&self) -> Result<AccountStatus, BackendError> {
        let what = "官方同步 用量";
        let v = self.call_json("GET", "/v1/sync/usage", &[], None, what)?;
        let num = |k: &str| v.get(k).and_then(Value::as_u64);
        let (Some(used), Some(quota)) = (num("used"), num("quota")) else {
            return Err(BackendError::Fatal(format!(
                "{what}: 响应缺少 used / quota"
            )));
        };
        let state = match v.get("state").and_then(Value::as_str).unwrap_or("") {
            "active" => AccountState::Active,
            "read_only" => AccountState::ReadOnly,
            "none" => AccountState::NotActivated,
            other => AccountState::Other(other.to_string()),
        };
        Ok(AccountStatus {
            used,
            quota,
            state,
            expires_at: v.get("expires_at").and_then(parse_time),
            purge_at: v.get("purge_at").and_then(parse_time),
            manage_url: v
                .get("manage_url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        })
    }
}

fn parse_json(bytes: &[u8], what: &str) -> Result<Value, BackendError> {
    serde_json::from_slice(bytes)
        .map_err(|e| BackendError::Transient(format!("{what}: 响应解析失败: {e}")))
}

fn fresh(s: &Signed, now: u64) -> bool {
    s.expires_at
        .is_none_or(|t| now.saturating_add(EXPIRY_MARGIN_SECS) < t)
}

fn parse_signed(v: &Value) -> Option<Signed> {
    let url = v.get("url")?.as_str()?.to_string();
    let method = v.get("method")?.as_str()?.to_ascii_uppercase();
    let headers = v
        .get("headers")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| match v {
                    Value::String(s) => Some((k.clone(), s.clone())),
                    Value::Number(n) => Some((k.clone(), n.to_string())),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    Some(Signed {
        url,
        method,
        headers,
        expires_at: v.get("expires_at").and_then(parse_time),
    })
}

fn obj_meta(key: &str, v: &Value) -> ObjMeta {
    ObjMeta {
        key: key.to_string(),
        size: v.get("size").and_then(Value::as_u64).unwrap_or(0),
        modified: v.get("modified").and_then(parse_time),
    }
}

impl Backend for OfficialBackend {
    fn list(&self, prefix: &str) -> Result<Vec<ObjMeta>, BackendError> {
        let root = format!("{}/", manifest::ROOT);
        if !prefix.starts_with(&root) {
            return Err(BackendError::Fatal(format!(
                "官方同步 list: 前缀须以 {root} 开头"
            )));
        }
        let what = "官方同步 list";
        let mut out = Vec::new();
        let mut after = String::new();
        loop {
            let mut q = vec![("prefix", prefix)];
            if !after.is_empty() {
                q.push(("after", after.as_str()));
            }
            let v = self.call_json("GET", "/v1/sync/list", &q, None, what)?;
            let objs = v
                .get("objects")
                .and_then(Value::as_array)
                .ok_or_else(|| BackendError::Fatal(format!("{what}: 响应缺少 objects")))?;
            for o in objs {
                if let Some(key) = o.get("key").and_then(Value::as_str) {
                    out.push(obj_meta(key, o));
                }
            }
            let next = v.get("next").and_then(Value::as_str).unwrap_or("");
            if next.is_empty() {
                break;
            }
            if next == after {
                return Err(BackendError::Fatal(format!("{what}: 翻页游标未前进")));
            }
            after = next.to_string();
        }
        Ok(out)
    }

    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, BackendError> {
        self.signed_transfer(&Item::get(key), None, &format!("官方同步 下载 {key}"))
    }

    fn put(&self, key: &str, bytes: &[u8]) -> Result<(), BackendError> {
        let what = format!("官方同步 上传 {key}");
        match self.signed_transfer(&Item::put(key, bytes), Some(bytes), &what)? {
            Some(_) => Ok(()),
            None => Err(BackendError::Fatal(format!("{what}: HTTP 404"))),
        }
    }

    fn delete(&self, key: &str) -> Result<(), BackendError> {
        let body = json!({"keys": [key]});
        match self.request_api(
            "POST",
            "/v1/sync/delete",
            &[],
            Some(&body),
            &format!("官方同步 删除 {key}"),
        ) {
            Ok(_) | Err(BackendError::NotFound(_)) => Ok(()),
            Err(e) => Err(e),
        }
    }

    fn stat(&self, key: &str) -> Result<Option<ObjMeta>, BackendError> {
        let what = format!("官方同步 stat {key}");
        match self.request_api("GET", "/v1/sync/stat", &[("key", key)], None, &what) {
            Ok(b) => Ok(Some(obj_meta(key, &parse_json(&b, &what)?))),
            Err(BackendError::NotFound(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// 不写探测对象：取一次用量、列一次元数据，只读期也能通过。
    fn test_connection(&self) -> Result<(), BackendError> {
        self.fetch_usage()?;
        self.list(&manifest::meta_key()).map(|_| ())
    }

    fn usage(&self) -> Result<Option<ProviderUsage>, BackendError> {
        let a = self.fetch_usage()?;
        Ok(Some(ProviderUsage {
            used: a.used,
            available: Some(a.quota.saturating_sub(a.used)),
            quota: Some(a.quota),
        }))
    }

    fn wants_prepare(&self) -> bool {
        true
    }

    fn prepare(&self, ops: &[PlannedOp<'_>]) -> Result<(), BackendError> {
        let now = now_secs();
        let mut seen = std::collections::HashSet::new();
        let pending: Vec<Item> = {
            let mut cache = self.cache();
            cache.retain(|_, s| fresh(s, now));
            ops.iter()
                .map(|o| match o {
                    PlannedOp::Get(k) => Item::get(k),
                    PlannedOp::Put { key, bytes } => Item::put(key, bytes),
                })
                .filter(|it| {
                    let ck = it.cache_key();
                    !cache.contains_key(&ck) && seen.insert(ck)
                })
                .collect()
        };
        for chunk in pending.chunks(SIGN_BATCH) {
            self.sign(chunk)?;
        }
        Ok(())
    }

    fn account(&self) -> Result<Option<AccountStatus>, BackendError> {
        self.fetch_usage().map(Some)
    }

    fn set_level(&self, read: u32, write: u32) -> Result<LevelOutcome, BackendError> {
        let body = json!({"read_level": read, "write_level": write});
        match self.request_api_inner(
            "POST",
            "/v1/sync/level",
            &[],
            Some(&body),
            "官方同步 升级格式级别",
        ) {
            Ok(_) => Ok(LevelOutcome::Accepted),
            Err(Fail::Outdated(m)) => Ok(LevelOutcome::DevicesOutdated(m)),
            Err(Fail::Backend(e)) => Err(e),
        }
    }
}

/// 业务请求的失败：带上「设备版本不够」这一种只有升级接口会回的结果。
enum Fail {
    Backend(BackendError),
    Outdated(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_base_env_override() {
        assert_eq!(api_base_from(None), DEFAULT_API);
        assert_eq!(api_base_from(Some("  ")), DEFAULT_API);
        assert_eq!(
            api_base_from(Some("http://127.0.0.1:8080/")),
            "http://127.0.0.1:8080"
        );
        assert_eq!(
            api_base_from(Some("https://apidemo.example.com/")),
            "https://apidemo.example.com"
        );
    }

    #[test]
    fn api_base_env_rejects_insecure() {
        for bad in [
            "http://evil.example.com",
            "http://192.168.1.5:8080",
            "http://127.0.0.1.evil.com",
            "ftp://127.0.0.1",
            "https://user:pw@api.example.com",
            "api.example.com",
            "https://",
        ] {
            assert_eq!(api_base_from(Some(bad)), DEFAULT_API, "{bad}");
        }
    }

    #[test]
    fn secure_endpoint_rules() {
        for ok in [
            "https://a.example.com/x",
            "http://127.0.0.1:1",
            "http://localhost:8080/",
            "http://LOCALHOST",
            "http://[::1]:9000",
        ] {
            assert!(is_secure_endpoint(ok), "{ok}");
        }
        for bad in [
            "http://a.example.com",
            "http://10.0.2.2:8080",
            "http://127.0.0.1@evil.com",
            "javascript:alert(1)",
            "",
        ] {
            assert!(!is_secure_endpoint(bad), "{bad}");
        }
    }

    #[test]
    fn api_error_nested_body() {
        let e = api_error(
            429,
            br#"{"error":{"code":"rate_limited","message":"slow","retry_after":3}}"#,
            Some("9"),
        );
        assert_eq!(e.code.as_deref(), Some("rate_limited"));
        assert_eq!(e.message, "slow");
        assert_eq!(e.retry_after, Some(3));
        let e = api_error(429, br#"{"error":{"code":"rate_limited"}}"#, Some("9"));
        assert_eq!(e.retry_after, Some(9));
        // 平铺形态不认
        let e = api_error(400, br#"{"error":"invalid_grant"}"#, None);
        assert_eq!(e.code, None);
        let e = api_error(502, b"<html>", None);
        assert_eq!((e.code, e.retry_after), (None, None));
    }

    /// 直传 agent 按签名 URL 的主机缓存；回环 API 与外部存储主机的代理判定不同。
    #[test]
    fn storage_agent_per_host() {
        let b = OfficialBackend::new(&OfficialConfig {
            api_base: "http://127.0.0.1:1".into(),
            token: "t".into(),
            proxy_from_env: true,
        });
        b.storage_agent("https://store.example.com/a?sig=1");
        b.storage_agent("https://store.example.com/b?sig=2");
        b.storage_agent("http://127.0.0.1:1/obj/c?sig=3");
        let mut hosts: Vec<String> = b.storage_agents.lock().unwrap().keys().cloned().collect();
        hosts.sort();
        assert_eq!(hosts, ["127.0.0.1", "store.example.com"]);
        let no_env = |_: &str| None;
        assert!(super::super::bypass_proxy(&host_of(&b.api), no_env));
        assert!(!super::super::bypass_proxy("store.example.com", no_env));
    }

    #[test]
    fn expired_signatures_purged_on_prepare() {
        let b = OfficialBackend::new(&OfficialConfig {
            api_base: "http://127.0.0.1:1".into(),
            token: "t".into(),
            proxy_from_env: false,
        });
        let signed = |expires_at| Signed {
            url: String::new(),
            method: "GET".into(),
            headers: vec![],
            expires_at,
        };
        let now = now_secs();
        b.cache()
            .insert(Item::get("old").cache_key(), signed(Some(now)));
        b.cache()
            .insert(Item::get("new").cache_key(), signed(Some(now + 3600)));
        b.prepare(&[]).unwrap();
        let keys: Vec<String> = b.cache().keys().map(|k| k.1.clone()).collect();
        assert_eq!(keys, ["new"]);
    }

    #[test]
    fn time_fields() {
        assert_eq!(parse_time(&json!(784111777)), Some(784111777));
        assert_eq!(parse_time(&json!("1994-11-06T08:49:37Z")), Some(784111777));
        assert_eq!(parse_time(&Value::Null), None);
        assert_eq!(parse_time(&json!("garbage")), None);
    }
}
