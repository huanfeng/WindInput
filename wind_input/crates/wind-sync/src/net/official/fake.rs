//! 测试用假服务端：在 `127.0.0.1` 随机端口上实现官方同步的公开接口。
//!
//! 只用 `std::net::TcpListener`，每个连接一个线程，HTTP/1.1 一律 `Connection: close`。
//! 签出的 URL 指回自己的 `/obj/<键>?sig=<序号>`，直传时要求带上签名响应 `headers` 里的
//! `x-fake-sig`（不符回 403）与正确的 `Content-MD5` / `Content-Length`（不符回 400）。
//! 错误码只用公开约定里的那些。
//!
//! OAuth：元数据、授权页（直接 302 回跳，不渲染页面）、令牌与设备码端点按 RFC 平铺错误；
//! 授权页对 `redirect_uri` 形态、必填参数从严校验，不符回 400。

use super::md5_b64;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

const ROOT: &str = "windinput-sync/v1/";
/// 签名 URL 的有效期（秒）。
const SIGN_TTL: u64 = 900;

/// 一次签名的记录。
struct Sig {
    method: &'static str,
    key: String,
    /// put：(size, 申报的 md5)
    put: Option<(u64, String)>,
    expired: bool,
    /// 签出时已发生的直传次数。
    issued_at: u64,
}

struct State {
    objects: BTreeMap<String, (Vec<u8>, u64)>,
    tokens: HashSet<String>,
    sigs: HashMap<u64, Sig>,
    next_sig: u64,
    used: u64,
    quota: u64,
    state: String,
    expires_at: Option<u64>,
    purge_at: Option<u64>,
    unix_times: bool,
    list_page: usize,
    expire_next: u32,
    /// 签名在其后满这么多次直传即失效（以直传次数模拟很快过期）。
    sign_life: Option<u64>,
    /// 已发生的直传次数。
    transfers: u64,
    /// 吊销请求先等这么久再处理（毫秒）。
    revoke_delay_ms: u64,
    corrupt_md5_next: bool,
    /// (retry_after, 是否只放在 Retry-After 头里)
    rate_limits: VecDeque<(u64, bool)>,
    fail_next: Option<(u16, String)>,
    account: (String, String),
    sign_batches: Vec<usize>,
    /// 申报过的 put 键（含被拒的申报）。
    put_requests: Vec<String>,
    put_md5_headers: Vec<Vec<String>>,
    requests: Vec<String>,
    /// 签出的授权码 → (code_challenge, redirect_uri)
    codes: HashMap<String, (String, String)>,
    device_codes: HashSet<String>,
    next_id: u64,
    pending_polls: u32,
    slow_down_next: bool,
    deny: Option<String>,
    revoked: Vec<String>,
    authorize_query: BTreeMap<String, String>,
    token_requests: Vec<BTreeMap<String, String>>,
    /// 账号同步库的格式级别（服务端把关，docs/design/sync-format-compat.md §9）。
    read_level: u32,
    write_level: u32,
    /// 设了就让 `POST /v1/sync/level` 回 `devices_outdated` 与这段文案。
    outdated_devices: Option<String>,
    /// 每个请求的 (`X-Wind-Client`, `X-Wind-Format-Level`)，缺失为空串。
    client_headers: Vec<(String, String)>,
}

pub struct FakeCloud {
    addr: String,
    st: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
}

/// 预置的有效令牌。
const TOKEN: &str = "fake-device-token";

impl FakeCloud {
    pub fn start() -> FakeCloud {
        let listener = TcpListener::bind("127.0.0.1:0").expect("绑定假服务端端口");
        let addr = format!("http://{}", listener.local_addr().expect("本地地址"));
        let st = Arc::new(Mutex::new(State {
            objects: BTreeMap::new(),
            tokens: HashSet::from([TOKEN.to_string()]),
            sigs: HashMap::new(),
            next_sig: 1,
            used: 0,
            quota: u64::MAX,
            state: "active".into(),
            expires_at: None,
            purge_at: None,
            unix_times: false,
            list_page: 1000,
            expire_next: 0,
            sign_life: None,
            transfers: 0,
            revoke_delay_ms: 0,
            corrupt_md5_next: false,
            rate_limits: VecDeque::new(),
            fail_next: None,
            account: ("u1".into(), "alice@example.com".into()),
            sign_batches: Vec::new(),
            put_requests: Vec::new(),
            put_md5_headers: Vec::new(),
            requests: Vec::new(),
            codes: HashMap::new(),
            device_codes: HashSet::new(),
            next_id: 1,
            pending_polls: 0,
            slow_down_next: false,
            deny: None,
            revoked: Vec::new(),
            authorize_query: BTreeMap::new(),
            token_requests: Vec::new(),
            read_level: 1,
            write_level: 1,
            outdated_devices: None,
            client_headers: Vec::new(),
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (st2, stop2, base) = (st.clone(), stop.clone(), addr.clone());
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                if stop2.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(conn) = conn else { continue };
                let (st, base) = (st2.clone(), base.clone());
                std::thread::spawn(move || serve(conn, &st, &base));
            }
        });
        FakeCloud { addr, st, stop }
    }

    pub fn base(&self) -> String {
        self.addr.clone()
    }

    /// 一个有效的设备令牌。
    pub fn token(&self) -> String {
        TOKEN.into()
    }

    fn g(&self) -> std::sync::MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_usage(&self, used: u64, quota: u64) {
        let mut g = self.g();
        g.used = used;
        g.quota = quota;
    }
    /// 当前 `(used, quota)`。
    pub fn usage(&self) -> (u64, u64) {
        let g = self.g();
        (g.used, g.quota)
    }
    /// `usage.state`：`active` / `read_only` / `purged` / `none`。
    pub fn set_state(&self, s: &str) {
        self.g().state = s.into();
    }
    pub fn set_dates(&self, expires_at: Option<u64>, purge_at: Option<u64>) {
        let mut g = self.g();
        g.expires_at = expires_at;
        g.purge_at = purge_at;
    }
    /// 时间字段用 unix 秒整数返回（默认 RFC 3339 字符串）。
    pub fn set_unix_times(&self, on: bool) {
        self.g().unix_times = on;
    }
    /// list 每页条数。
    pub fn set_list_page(&self, n: usize) {
        self.g().list_page = n.max(1);
    }
    /// 接下来签出的 `n` 个 URL 直传时回 403。
    pub fn expire_next_signed(&self, n: u32) {
        self.g().expire_next = n;
    }
    /// 吊销请求先等 `ms` 毫秒再处理（检验调用方是否等它完成）。
    pub fn set_revoke_delay_ms(&self, ms: u64) {
        self.g().revoke_delay_ms = ms;
    }
    /// 此后签出的 URL 在其后满 `n` 次直传即失效（模拟签名很快过期）。
    pub fn set_sign_life_transfers(&self, n: u64) {
        self.g().sign_life = Some(n);
    }
    /// 下一个 put 签名的 `headers` 给错的 `Content-MD5`。
    pub fn corrupt_next_put_md5(&self) {
        self.g().corrupt_md5_next = true;
    }
    /// 下一个 `/v1/sync/*` 请求回 `rate_limited`，`retry_after` 放在 error 对象里（另带头）。
    pub fn rate_limit_next(&self, retry_after: u64) {
        self.g().rate_limits.push_back((retry_after, false));
    }
    /// 同上，但只给 `Retry-After` 头。
    pub fn rate_limit_next_header(&self, retry_after: u64) {
        self.g().rate_limits.push_back((retry_after, true));
    }
    /// 下一个 `/v1/*` 请求原样回这个状态码与正文。
    pub fn fail_next(&self, status: u16, body: &str) {
        self.g().fail_next = Some((status, body.into()));
    }
    /// 吊销所有令牌：之后业务接口回 `unauthorized`。
    pub fn revoke_all(&self) {
        self.g().tokens.clear();
    }
    /// `GET /v1/account/me` 的账号。
    pub fn set_account(&self, id: &str, email: &str) {
        self.g().account = (id.into(), email.into());
    }
    /// 设备码轮询先回这么多次 `authorization_pending`。
    pub fn login_pending_polls(&self, n: u32) {
        self.g().pending_polls = n;
    }
    /// pending 用完后的下一次设备码轮询回 `slow_down`。
    pub fn slow_down_next(&self) {
        self.g().slow_down_next = true;
    }
    /// 下一次登录被拒：`access_denied` 作用在授权页（回跳带 `error`）或设备码轮询，
    /// 其它错误码（`device_limit` / `expired_token` / `invalid_grant` …）作用在令牌端点。
    pub fn deny_login(&self, error: &str) {
        self.g().deny = Some(error.into());
    }

    /// 直接放一个对象（不经签名），修改时间为 `modified`（unix 秒）。
    pub fn put_object(&self, key: &str, bytes: &[u8], modified: u64) {
        self.g()
            .objects
            .insert(key.to_string(), (bytes.to_vec(), modified));
    }

    /// 被 `DELETE /v1/oauth/token` 吊销的令牌。
    pub fn revoked(&self) -> Vec<String> {
        self.g().revoked.clone()
    }
    /// 最近一次授权页请求的查询参数。
    pub fn authorize_query(&self) -> BTreeMap<String, String> {
        self.g().authorize_query.clone()
    }
    /// 每次令牌请求的表单字段。
    pub fn token_requests(&self) -> Vec<BTreeMap<String, String>> {
        self.g().token_requests.clone()
    }

    /// 每次签名请求的项数。
    pub fn sign_batches(&self) -> Vec<usize> {
        self.g().sign_batches.clone()
    }
    /// 申报过 put 的键，按顺序，含被拒的申报（只读、空间满）。
    pub fn put_requests(&self) -> Vec<String> {
        self.g().put_requests.clone()
    }
    /// 已存的键（有序）。
    pub fn keys(&self) -> Vec<String> {
        self.g().objects.keys().cloned().collect()
    }
    /// 每次成功直传 put 请求里的全部 `Content-MD5` 头。
    pub fn put_md5_headers(&self) -> Vec<Vec<String>> {
        self.g().put_md5_headers.clone()
    }
    /// 账号同步库的格式级别。
    pub fn set_levels(&self, read: u32, write: u32) {
        let mut g = self.g();
        g.read_level = read;
        g.write_level = write;
    }
    pub fn levels(&self) -> (u32, u32) {
        let g = self.g();
        (g.read_level, g.write_level)
    }
    /// 让升级格式级别的请求回 `devices_outdated`。
    pub fn set_outdated_devices(&self, msg: Option<&str>) {
        self.g().outdated_devices = msg.map(str::to_string);
    }
    /// 每个请求带的版本头 (`X-Wind-Client`, `X-Wind-Format-Level`)。
    pub fn client_headers(&self) -> Vec<(String, String)> {
        self.g().client_headers.clone()
    }
    /// 收到的请求（`方法 路径`，不含查询串），按顺序。
    pub fn requests(&self) -> Vec<String> {
        self.g().requests.clone()
    }
}

impl Drop for FakeCloud {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // 唤醒阻塞在 accept 上的线程
        let _ = TcpStream::connect(self.addr.trim_start_matches("http://"));
    }
}

struct Req {
    method: String,
    path: String,
    query: BTreeMap<String, String>,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Req {
    fn header(&self, name: &str) -> Option<&str> {
        self.header_all(name).into_iter().next()
    }
    fn header_all(&self, name: &str) -> Vec<&str> {
        self.headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
            .collect()
    }
}

struct Resp {
    status: u16,
    body: Vec<u8>,
    headers: Vec<(String, String)>,
}

impl Resp {
    fn json(status: u16, v: Value) -> Resp {
        Resp {
            status,
            body: v.to_string().into_bytes(),
            headers: vec![("Content-Type".into(), "application/json".into())],
        }
    }
    fn error(status: u16, code: &str) -> Resp {
        Resp::json(status, json!({"error": {"code": code, "message": code}}))
    }
    fn raw(status: u16, body: Vec<u8>) -> Resp {
        Resp {
            status,
            body,
            headers: vec![],
        }
    }
}

fn read_req(conn: &TcpStream) -> Option<Req> {
    let mut r = BufReader::new(conn);
    let mut line = String::new();
    r.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    let mut headers = Vec::new();
    loop {
        let mut h = String::new();
        r.read_line(&mut h).ok()?;
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    let len: usize = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0; len];
    r.read_exact(&mut body).ok()?;
    let (raw_path, raw_query) = target.split_once('?').unwrap_or((&target, ""));
    let path = percent_encoding::percent_decode_str(raw_path)
        .decode_utf8_lossy()
        .into_owned();
    let query = url::form_urlencoded::parse(raw_query.as_bytes())
        .into_owned()
        .collect();
    Some(Req {
        method,
        path,
        query,
        headers,
        body,
    })
}

fn serve(mut conn: TcpStream, st: &Mutex<State>, base: &str) {
    let Some(req) = read_req(&conn) else { return };
    if req.method == "DELETE" && req.path == "/v1/oauth/token" {
        let ms = st.lock().unwrap_or_else(|e| e.into_inner()).revoke_delay_ms;
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
    let resp = {
        let mut g = st.lock().unwrap_or_else(|e| e.into_inner());
        g.requests.push(format!("{} {}", req.method, req.path));
        route(&mut g, &req, base)
    };
    let mut out = format!(
        "HTTP/1.1 {} X\r\nContent-Length: {}\r\nConnection: close\r\n",
        resp.status,
        resp.body.len()
    );
    for (k, v) in &resp.headers {
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    out.push_str("\r\n");
    let _ = conn.write_all(out.as_bytes());
    let _ = conn.write_all(&resp.body);
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// unix 秒 → `YYYY-MM-DDTHH:MM:SSZ`。
fn rfc3339(t: u64) -> String {
    let days = (t / 86400) as i64;
    let secs = t % 86400;
    // civil_from_days（Howard Hinnant）
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    )
}

fn time_value(g: &State, t: Option<u64>) -> Value {
    match t {
        None => Value::Null,
        Some(t) if g.unix_times => json!(t),
        Some(t) => json!(rfc3339(t)),
    }
}

/// 版本过旧时服务端给的中文文案（旧版客户端会原样显示）。
const OUTDATED_MSG: &str = "同步数据已由新版本清风输入法升级，请把本机更新到最新版本";

fn outdated() -> Resp {
    Resp::json(
        426,
        json!({"error": {"code": "client_outdated", "message": OUTDATED_MSG}}),
    )
}

/// 请求方声明的格式级别：头或表单参数，缺失按 1（0.134/0.135）。
fn req_level(req: &Req, form: Option<&BTreeMap<String, String>>) -> u32 {
    req.header(super::LEVEL_HEADER)
        .map(str::to_string)
        .or_else(|| form.and_then(|f| f.get("format_level").cloned()))
        .and_then(|v| v.parse().ok())
        .filter(|&v| v >= 1)
        .unwrap_or(1)
}

fn route(g: &mut State, req: &Req, base: &str) -> Resp {
    if let Some(key) = req.path.strip_prefix("/obj/") {
        return object(g, req, key);
    }
    let hdr = |n: &str| req.header(n).unwrap_or("").to_string();
    g.client_headers
        .push((hdr(super::CLIENT_HEADER), hdr(super::LEVEL_HEADER)));
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/.well-known/oauth-authorization-server") => {
            return Resp::json(
                200,
                json!({
                    "issuer": base,
                    "authorization_endpoint": format!("{base}/oauth/authorize"),
                    "token_endpoint": format!("{base}/v1/oauth/token"),
                    "device_authorization_endpoint": format!("{base}/v1/oauth/device_authorization"),
                }),
            );
        }
        ("GET", "/oauth/authorize") => return authorize(g, req),
        _ => {}
    }
    if !req.path.starts_with("/v1/") {
        return Resp::raw(404, b"not found".to_vec());
    }
    if let Some((status, body)) = g.fail_next.take() {
        return Resp::raw(status, body.into_bytes());
    }
    match (req.method.as_str(), req.path.as_str()) {
        ("POST", "/v1/oauth/token") => {
            return with_form(req, |f| {
                if req_level(req, Some(&f)) < g.read_level {
                    return oauth_outdated();
                }
                token(g, &f)
            });
        }
        ("POST", "/v1/oauth/device_authorization") => {
            return with_form(req, |f| device_authorization(g, &f, base));
        }
        _ => {}
    }
    let token = req
        .header("Authorization")
        .and_then(|h| h.strip_prefix("Bearer "));
    if !token.is_some_and(|t| g.tokens.contains(t)) {
        return Resp::error(401, "unauthorized");
    }
    if req.path.starts_with("/v1/sync/")
        && let Some((secs, header_only)) = g.rate_limits.pop_front()
    {
        let mut r = if header_only {
            Resp::error(429, "rate_limited")
        } else {
            Resp::json(
                429,
                json!({"error": {"code": "rate_limited", "message": "rate_limited", "retry_after": secs}}),
            )
        };
        r.headers.push(("Retry-After".into(), secs.to_string()));
        return r;
    }
    let level = req_level(req, None);
    if req.path.starts_with("/v1/sync/") && level < g.read_level {
        return outdated();
    }
    match (req.method.as_str(), req.path.as_str()) {
        ("POST", "/v1/sync/level") => with_json(req, |v| {
            let get = |k: &str| v.get(k).and_then(Value::as_u64).map(|n| n as u32);
            let (Some(r), Some(w)) = (get("read_level"), get("write_level")) else {
                return Resp::error(400, "bad_request");
            };
            if r < 1 || w < r || w > level {
                return Resp::error(400, "bad_request");
            }
            if let Some(m) = &g.outdated_devices {
                return Resp::json(
                    409,
                    json!({"error": {"code": "devices_outdated", "message": m}}),
                );
            }
            g.read_level = g.read_level.max(r);
            g.write_level = g.write_level.max(w);
            Resp::json(
                200,
                json!({"read_level": g.read_level, "write_level": g.write_level}),
            )
        }),
        ("POST", "/v1/sync/delete") if level < g.write_level => outdated(),
        ("POST", "/v1/sync/sign")
            if level < g.write_level && req.body.windows(5).any(|w| w == b"\"put\"") =>
        {
            outdated()
        }
        ("GET", "/v1/sync/list") => list(g, req),
        ("GET", "/v1/sync/stat") => {
            let key = req.query.get("key").cloned().unwrap_or_default();
            match g.objects.get(&key) {
                Some((bytes, t)) => Resp::json(
                    200,
                    json!({"key": key, "size": bytes.len(), "modified": time_value(g, Some(*t))}),
                ),
                None => Resp::error(404, "not_found"),
            }
        }
        ("POST", "/v1/sync/delete") => with_json(req, |v| {
            let keys = v.get("keys").and_then(Value::as_array).cloned();
            let Some(keys) = keys else {
                return Resp::error(400, "bad_request");
            };
            for k in keys.iter().filter_map(Value::as_str) {
                g.objects.remove(k);
            }
            Resp::json(200, json!({}))
        }),
        ("POST", "/v1/sync/sign") => with_json(req, |v| sign(g, &v, base)),
        ("GET", "/v1/sync/usage") => Resp::json(
            200,
            json!({
                "used": g.used,
                "quota": g.quota,
                "state": g.state,
                "expires_at": time_value(g, g.expires_at),
                "purge_at": time_value(g, g.purge_at),
                "manage_url": format!("{base}/account"),
                "read_level": g.read_level,
                "write_level": g.write_level,
            }),
        ),
        ("DELETE", "/v1/oauth/token") => {
            if let Some(t) = token {
                let t = t.to_string();
                g.tokens.remove(&t);
                g.revoked.push(t);
            }
            Resp::raw(204, Vec::new())
        }
        ("GET", "/v1/account/me") => Resp::json(
            200,
            json!({"user": {"id": g.account.0, "email": g.account.1}}),
        ),
        _ => Resp::error(404, "not_found"),
    }
}

/// 带正文的请求要求 `Content-Type: application/json`。
fn with_json(req: &Req, f: impl FnOnce(Value) -> Resp) -> Resp {
    let ct = req.header("Content-Type").unwrap_or("");
    if !ct.starts_with("application/json") {
        return Resp::error(415, "bad_content_type");
    }
    match serde_json::from_slice::<Value>(&req.body) {
        Ok(v) => f(v),
        Err(_) => Resp::error(400, "bad_request"),
    }
}

/// OAuth 端点只收表单。
fn with_form(req: &Req, f: impl FnOnce(BTreeMap<String, String>) -> Resp) -> Resp {
    let ct = req.header("Content-Type").unwrap_or("");
    if !ct.starts_with("application/x-www-form-urlencoded") {
        return oauth_error("invalid_request");
    }
    f(url::form_urlencoded::parse(&req.body)
        .into_owned()
        .collect())
}

fn oauth_outdated() -> Resp {
    Resp::json(
        400,
        json!({"error": "client_outdated", "error_description": OUTDATED_MSG}),
    )
}

/// RFC 6749 平铺错误体，一律 400。
fn oauth_error(code: &str) -> Resp {
    Resp::json(400, json!({"error": code, "error_description": code}))
}

const PLATFORMS: [&str; 6] = [
    "windows",
    "macos",
    "linux",
    "android",
    "harmonyos",
    "harmonyos_pc",
];

/// `http://127.0.0.1:<端口>/callback`（端口无前导 0）或安卓固定回跳。
fn redirect_ok(uri: &str) -> bool {
    if uri == super::oauth::APP_REDIRECT {
        return true;
    }
    let Some(port) = uri
        .strip_prefix("http://127.0.0.1:")
        .and_then(|r| r.strip_suffix("/callback"))
    else {
        return false;
    };
    !port.is_empty()
        && !port.starts_with('0')
        && port.bytes().all(|b| b.is_ascii_digit())
        && port.parse::<u16>().is_ok()
}

/// RFC 7636：43–128 个 unreserved 字符。
fn challenge_ok(c: &str) -> bool {
    (43..=128).contains(&c.len())
        && c.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
}

fn s256(verifier: &str) -> String {
    use base64::Engine;
    use sha2::Digest;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier))
}

fn next_id(g: &mut State, prefix: &str) -> String {
    let id = g.next_id;
    g.next_id += 1;
    format!("{prefix}-{id}")
}

fn authorize(g: &mut State, req: &Req) -> Resp {
    let q = req.query.clone();
    g.authorize_query = q.clone();
    let get = |k: &str| q.get(k).map(String::as_str).unwrap_or("");
    let state = get("state");
    let valid = get("response_type") == "code"
        && get("client_id") == super::oauth::CLIENT_ID
        && redirect_ok(get("redirect_uri"))
        && challenge_ok(get("code_challenge"))
        && get("code_challenge_method") == "S256"
        && !state.is_empty()
        && state.len() <= 256
        && get("scope") == "sync"
        && !get("device_name").trim().is_empty()
        && PLATFORMS.contains(&get("platform"));
    if !valid {
        return Resp::raw(400, b"invalid authorization request".to_vec());
    }
    let redirect = get("redirect_uri").to_string();
    let mut back = url::form_urlencoded::Serializer::new(String::new());
    if g.deny.as_deref() == Some("access_denied") {
        g.deny = None;
        back.append_pair("error", "access_denied");
    } else {
        let code = next_id(g, "code");
        g.codes.insert(
            code.clone(),
            (get("code_challenge").into(), redirect.clone()),
        );
        back.append_pair("code", &code);
    }
    back.append_pair("state", state);
    let mut r = Resp::raw(302, Vec::new());
    r.headers
        .push(("Location".into(), format!("{redirect}?{}", back.finish())));
    r
}

fn issue_token(g: &mut State) -> Resp {
    let token = next_id(g, "token");
    g.tokens.insert(token.clone());
    Resp::json(
        200,
        json!({"access_token": token, "token_type": "Bearer", "scope": "sync",
               "account_id": g.account.0}),
    )
}

fn token(g: &mut State, f: &BTreeMap<String, String>) -> Resp {
    g.token_requests.push(f.clone());
    let get = |k: &str| f.get(k).map(String::as_str).unwrap_or("");
    if get("client_id") != super::oauth::CLIENT_ID {
        return oauth_error("invalid_client");
    }
    match get("grant_type") {
        "authorization_code" => {
            let Some((challenge, redirect)) = g.codes.remove(get("code")) else {
                return oauth_error("invalid_grant");
            };
            if redirect != get("redirect_uri") || s256(get("code_verifier")) != challenge {
                return oauth_error("invalid_grant");
            }
            if let Some(e) = g.deny.take() {
                return oauth_error(&e);
            }
            issue_token(g)
        }
        "urn:ietf:params:oauth:grant-type:device_code" => {
            if !g.device_codes.contains(get("device_code")) {
                return oauth_error("invalid_grant");
            }
            if let Some(e) = g.deny.take() {
                return oauth_error(&e);
            }
            if g.pending_polls > 0 {
                g.pending_polls -= 1;
                return oauth_error("authorization_pending");
            }
            if std::mem::take(&mut g.slow_down_next) {
                return oauth_error("slow_down");
            }
            g.device_codes.remove(get("device_code"));
            issue_token(g)
        }
        _ => oauth_error("unsupported_grant_type"),
    }
}

fn device_authorization(g: &mut State, f: &BTreeMap<String, String>, base: &str) -> Resp {
    let get = |k: &str| f.get(k).map(String::as_str).unwrap_or("");
    if get("client_id") != super::oauth::CLIENT_ID {
        return oauth_error("invalid_client");
    }
    if get("scope") != "sync"
        || get("device_name").trim().is_empty()
        || !PLATFORMS.contains(&get("platform"))
    {
        return oauth_error("invalid_request");
    }
    let device_code = next_id(g, "device");
    g.device_codes.insert(device_code.clone());
    Resp::json(
        200,
        json!({
            "device_code": device_code,
            "user_code": "WXYZ-2345",
            "verification_uri": format!("{base}/device"),
            "verification_uri_complete": format!("{base}/device?user_code=WXYZ-2345"),
            "interval": 5,
            "expires_in": 600,
        }),
    )
}

fn list(g: &State, req: &Req) -> Resp {
    let prefix = req.query.get("prefix").cloned().unwrap_or_default();
    if !prefix.starts_with(ROOT) {
        return Resp::error(400, "invalid_key");
    }
    let after = req.query.get("after").cloned().unwrap_or_default();
    if !after.is_empty() && !after.starts_with(&prefix) {
        return Resp::error(400, "bad_request");
    }
    let matching: Vec<(&String, &(Vec<u8>, u64))> = g
        .objects
        .iter()
        .filter(|(k, _)| k.starts_with(&prefix) && k.as_str() > after.as_str())
        .collect();
    let page = &matching[..matching.len().min(g.list_page)];
    let next = if matching.len() > page.len() {
        page.last().map(|(k, _)| k.as_str()).unwrap_or("")
    } else {
        ""
    };
    let objects: Vec<Value> = page
        .iter()
        .map(|(k, (b, t))| json!({"key": k, "size": b.len(), "modified": time_value(g, Some(*t))}))
        .collect();
    Resp::json(200, json!({"objects": objects, "next": next}))
}

fn sign(g: &mut State, v: &Value, base: &str) -> Resp {
    let Some(items) = v.get("items").and_then(Value::as_array) else {
        return Resp::error(400, "bad_request");
    };
    let mut put_bytes = 0u64;
    let mut parsed = Vec::with_capacity(items.len());
    for it in items {
        let op = it.get("op").and_then(Value::as_str).unwrap_or("");
        let Some(key) = it.get("key").and_then(Value::as_str) else {
            return Resp::error(400, "bad_request");
        };
        if !key.starts_with(ROOT) {
            return Resp::error(400, "invalid_key");
        }
        let put = match op {
            "get" => None,
            "put" => {
                let size = it.get("size").and_then(Value::as_u64);
                let md5 = it.get("md5").and_then(Value::as_str);
                let (Some(size), Some(md5)) = (size, md5) else {
                    return Resp::error(400, "bad_request");
                };
                put_bytes = put_bytes.saturating_add(size);
                g.put_requests.push(key.to_string());
                Some((size, md5.to_string()))
            }
            _ => return Resp::error(400, "bad_request"),
        };
        parsed.push((key.to_string(), put));
    }
    let has_put = parsed.iter().any(|(_, p)| p.is_some());
    if has_put && g.state != "active" {
        return Resp::error(403, "read_only");
    }
    if has_put && g.used.saturating_add(put_bytes) > g.quota {
        return Resp::json(
            403,
            json!({"error": {"code": "quota_exceeded", "message": "quota_exceeded",
                             "used": g.used, "quota": g.quota}}),
        );
    }
    g.sign_batches.push(parsed.len());
    // 与真服务端一样：签上传时按申报大小预占用量
    g.used = g.used.saturating_add(put_bytes);
    let expires_at = time_value(g, Some(now_secs() + SIGN_TTL));
    let mut out = Vec::with_capacity(parsed.len());
    for (key, put) in parsed {
        let seq = g.next_sig;
        g.next_sig += 1;
        let expired = g.expire_next > 0;
        if expired {
            g.expire_next -= 1;
        }
        let method = if put.is_some() { "PUT" } else { "GET" };
        let mut headers = serde_json::Map::new();
        headers.insert("x-fake-sig".into(), json!(seq.to_string()));
        if let Some((size, md5)) = &put {
            let md5 = if std::mem::take(&mut g.corrupt_md5_next) {
                md5_b64(b"corrupted")
            } else {
                md5.clone()
            };
            headers.insert("Content-Length".into(), json!(size.to_string()));
            headers.insert("Content-MD5".into(), json!(md5));
        }
        let path = percent_encoding::utf8_percent_encode(&key, percent_encoding::NON_ALPHANUMERIC);
        out.push(json!({
            "url": format!("{base}/obj/{path}?sig={seq}"),
            "method": method,
            "headers": headers,
            "expires_at": expires_at,
        }));
        g.sigs.insert(
            seq,
            Sig {
                method,
                key,
                put,
                expired,
                issued_at: g.transfers,
            },
        );
    }
    Resp::json(200, json!({"items": out}))
}

/// 直传：校验签名序号、请求头与正文。
fn object(g: &mut State, req: &Req, key: &str) -> Resp {
    let done = g.transfers;
    g.transfers += 1;
    let seq: Option<u64> = req.query.get("sig").and_then(|s| s.parse().ok());
    let Some(sig) = seq.and_then(|s| g.sigs.get(&s)) else {
        return Resp::raw(403, b"denied".to_vec());
    };
    let sig_ok = req.header("x-fake-sig") == seq.map(|s| s.to_string()).as_deref();
    let stale = g.sign_life.is_some_and(|n| done - sig.issued_at >= n);
    if sig.expired || stale || !sig_ok || sig.method != req.method || sig.key != key {
        return Resp::raw(403, b"denied".to_vec());
    }
    match &sig.put {
        None => match g.objects.get(key) {
            Some((bytes, _)) => Resp::raw(200, bytes.clone()),
            None => Resp::raw(404, b"no such key".to_vec()),
        },
        Some((size, declared)) => {
            let md5s: Vec<String> = req
                .header_all("Content-MD5")
                .into_iter()
                .map(str::to_string)
                .collect();
            let len_ok = req.body.len() as u64 == *size
                && req.header("Content-Length") == Some(size.to_string().as_str());
            let actual = md5_b64(&req.body);
            if !len_ok || md5s.len() != 1 || md5s[0] != *declared || md5s[0] != actual {
                return Resp::raw(400, b"bad digest".to_vec());
            }
            g.put_md5_headers.push(md5s);
            g.objects
                .insert(key.to_string(), (req.body.clone(), now_secs()));
            Resp::raw(200, Vec::new())
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn challenge_shape() {
        assert!(super::challenge_ok(&"a".repeat(43)));
        assert!(super::challenge_ok(&"-._~Az9".repeat(19)[..128]));
        assert!(!super::challenge_ok(&"a".repeat(42)));
        assert!(!super::challenge_ok(&"a".repeat(129)));
        assert!(!super::challenge_ok(&format!("{}+", "a".repeat(43))));
    }

    #[test]
    fn rfc3339_format() {
        assert_eq!(super::rfc3339(784111777), "1994-11-06T08:49:37Z");
        assert_eq!(super::rfc3339(0), "1970-01-01T00:00:00Z");
    }
}
