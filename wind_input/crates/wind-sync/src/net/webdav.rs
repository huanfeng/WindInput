//! WebDAV 后端：Basic 认证；PROPFIND Depth:1 逐层递归列目录；写入前逐级 MKCOL。

use super::{host_of, new_agent, parse_http_date, read_body};
use crate::backend::{Backend, BackendError, ObjMeta, ProviderUsage};
use base64::Engine as _;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use quick_xml::Reader;
use quick_xml::events::Event;
use std::collections::HashSet;
use std::sync::Mutex;

#[derive(Debug, Clone)]
pub struct WebDavConfig {
    /// 同步根目录的 URL（如 `https://dav.example.com/dav/windinput`），该目录须已存在。
    pub url: String,
    pub username: String,
    pub password: String,
    /// 是否读取环境代理（`HTTP_PROXY` / `HTTPS_PROXY`）。
    pub proxy_from_env: bool,
    /// 不校验服务器证书（自签名证书的自建服务）。
    pub skip_cert_verify: bool,
}

pub struct WebDavBackend {
    /// 去掉结尾 `/` 的根 URL
    base: String,
    /// 根 URL 的路径部分（已解码、无首尾 `/`），用于把 href 还原成相对键
    base_path: String,
    auth: String,
    agent: ureq::Agent,
    /// 已确认存在的集合（相对路径）；坚果云等对 PROPFIND/MKCOL 频率敏感，实例内只探一次。
    known_dirs: Mutex<HashSet<String>>,
}

/// 保留 `-._~`，其余非字母数字都转义（`/` 由调用方按段处理）。
const SEG: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

fn encode_path(rel: &str) -> String {
    rel.split('/')
        .map(|s| utf8_percent_encode(s, SEG).to_string())
        .collect::<Vec<_>>()
        .join("/")
}

/// URL 的路径部分（去掉 `scheme://host`）。
fn url_path(url: &str) -> &str {
    match url.find("://") {
        Some(i) => {
            let rest = &url[i + 3..];
            rest.find('/').map_or("", |j| &rest[j..])
        }
        None => url,
    }
}

fn decode(s: &str) -> String {
    percent_decode_str(s).decode_utf8_lossy().into_owned()
}

/// PROPFIND 返回的 href（绝对 URL 或绝对路径，可能百分号编码）→ 相对根的键；不在根下返回 None。
fn href_to_key(href: &str, base_path: &str) -> Option<String> {
    let p = decode(url_path(href.trim()));
    let p = p.trim_matches('/');
    let key = if base_path.is_empty() {
        p.to_string()
    } else if p == base_path {
        return Some(String::new());
    } else {
        p.strip_prefix(base_path)
            .and_then(|r| r.strip_prefix('/'))?
            .to_string()
    };
    // 服务端给的 href 不可信：空段、`.`、`..` 会让后续 delete/get 逃出同步根。
    if !key.is_empty() && !crate::manifest::safe_key(&key) {
        eprintln!("[wind-sync] 忽略不安全的 WebDAV href: {href:?}");
        return None;
    }
    Some(key)
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Entry {
    key: String,
    is_dir: bool,
    size: u64,
    modified: Option<u64>,
}

/// 解析 multistatus。href 不在 `base_path` 下的条目被忽略。
fn parse_multistatus(xml: &str, base_path: &str) -> Result<Vec<Entry>, BackendError> {
    #[derive(Default)]
    struct Raw {
        href: String,
        is_dir: bool,
        size: u64,
        modified: Option<u64>,
    }
    let bad =
        |e: &dyn std::fmt::Display| BackendError::Fatal(format!("PROPFIND 响应解析失败: {e}"));
    let mut rd = Reader::from_str(xml);
    let mut out = Vec::new();
    let mut cur: Option<Raw> = None;
    let mut stack: Vec<String> = Vec::new();
    loop {
        match rd.read_event().map_err(|e| bad(&e))? {
            Event::Start(e) => {
                let n = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                match n.as_str() {
                    "response" => cur = Some(Raw::default()),
                    "collection" => {
                        if let Some(c) = cur.as_mut() {
                            c.is_dir = true;
                        }
                    }
                    _ => {}
                }
                stack.push(n);
            }
            Event::Empty(e) => {
                if e.local_name().as_ref().eq_ignore_ascii_case(b"collection")
                    && let Some(c) = cur.as_mut()
                {
                    c.is_dir = true;
                }
            }
            Event::Text(t) => {
                if let (Some(c), Some(top)) = (cur.as_mut(), stack.last()) {
                    let v = t.unescape().map_err(|e| bad(&e))?;
                    let v = v.trim();
                    match top.as_str() {
                        "href" => c.href.push_str(v),
                        "getcontentlength" => c.size = v.parse().unwrap_or(0),
                        "getlastmodified" => c.modified = parse_http_date(v),
                        _ => {}
                    }
                }
            }
            Event::End(_) => {
                if stack.pop().as_deref() == Some("response")
                    && let Some(c) = cur.take()
                    && let Some(key) = href_to_key(&c.href, base_path)
                {
                    out.push(Entry {
                        key,
                        is_dir: c.is_dir || c.href.ends_with('/'),
                        size: c.size,
                        modified: c.modified,
                    });
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(out)
}

/// Depth:0 响应里取出 `key` 对应的文件条目；不是文件（集合或缺失）返回 None。
fn stat_from_multistatus(
    xml: &str,
    base_path: &str,
    key: &str,
) -> Result<Option<ObjMeta>, BackendError> {
    let want = key.trim_matches('/');
    Ok(parse_multistatus(xml, base_path)?
        .into_iter()
        .find(|e| e.key == want && !e.is_dir)
        .map(|e| ObjMeta {
            key: key.to_string(),
            size: e.size,
            modified: e.modified,
        }))
}

const PROPFIND_BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?><propfind xmlns="DAV:"><prop><resourcetype/><getcontentlength/><getlastmodified/></prop></propfind>"#;

const QUOTA_BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?><propfind xmlns="DAV:"><prop><quota-available-bytes/><quota-used-bytes/></prop></propfind>"#;

/// RFC 4331：`quota-used-bytes` 必须有；`quota-available-bytes` 为负（Nextcloud 的「不限 / 未知」）、
/// 超出 u64 或缺失时剩余为 None。总容量不合成（`used` 只是此目录的，与可用相加不是账户配额）。
/// 不支持的服务端回 404 propstat（空元素），得 None。
fn parse_quota(xml: &str) -> Option<ProviderUsage> {
    let mut rd = Reader::from_str(xml);
    let (mut used, mut avail): (Option<String>, Option<String>) = (None, None);
    let mut top = String::new();
    loop {
        match rd.read_event().ok()? {
            Event::Start(e) => {
                top = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
            }
            Event::End(_) => top.clear(),
            Event::Text(t) => {
                let v = t.unescape().ok()?.trim().to_string();
                match top.as_str() {
                    "quota-used-bytes" if used.is_none() => used = Some(v),
                    "quota-available-bytes" if avail.is_none() => avail = Some(v),
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    let used: u64 = used?.parse().ok()?;
    // 先按 u64 解析：负数（-1/-2/-3）与超大值都解析失败，即「不限 / 未知」
    let available = avail.and_then(|a| a.parse::<u64>().ok());
    Some(ProviderUsage {
        used,
        available,
        quota: None,
    })
}

/// 坚果云根（`/dav`）下只能放它的同步文件夹，直接把文件放进去会 409；用户只填到根时落到这个子目录。
const JIANGUOYUN_DEFAULT_DIR: &str = "WindInput";

/// 实际使用的 WebDAV 地址：去首尾空白与末尾 `/`；坚果云只填到根（`…/dav`）时补上 [`JIANGUOYUN_DEFAULT_DIR`]。
pub fn effective_url(url: &str) -> String {
    let base = url.trim().trim_end_matches('/').to_string();
    let at_root = host_of(&base).eq_ignore_ascii_case("dav.jianguoyun.com")
        && decode(url_path(&base))
            .trim_matches('/')
            .eq_ignore_ascii_case("dav");
    if at_root {
        format!("{base}/{JIANGUOYUN_DEFAULT_DIR}")
    } else {
        base
    }
}

/// 503 在 WebDAV 上多半是服务端限流或过载，归 `RateLimited`，批量操作遇到就停。
fn rate_limited_503(
    r: Result<ureq::Response, BackendError>,
) -> Result<ureq::Response, BackendError> {
    match r {
        Err(BackendError::Transient(m)) if m.ends_with("HTTP 503") => {
            Err(BackendError::RateLimited(m))
        }
        r => r,
    }
}

/// 发请求；见 [`rate_limited_503`]。
fn send(
    req: ureq::Request,
    body: Option<&[u8]>,
    what: &str,
) -> Result<ureq::Response, BackendError> {
    rate_limited_503(super::send(req, body, what))
}

/// GET 最多跟随的重定向跳数。
const MAX_REDIRECTS: usize = 5;

/// 重定向目标与原地址是否同源（协议、主机、端口都相同）。
fn same_origin(a: &url::Url, b: &url::Url) -> bool {
    a.origin() == b.origin()
}

/// 整棵目录一次 DELETE 的单次请求上限（目录大时服务端要花时间）。
const TREE_DELETE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(90);

/// 对象不存在：404；部分服务（坚果云）在上级目录缺失时对读取回 409，同样表示没有这个对象。
fn is_missing(e: &BackendError) -> bool {
    match e {
        BackendError::NotFound(_) => true,
        BackendError::Fatal(m) => m.ends_with("HTTP 409"),
        _ => false,
    }
}

impl WebDavBackend {
    pub fn new(cfg: &WebDavConfig) -> Result<Self, BackendError> {
        let base = effective_url(&cfg.url);
        if !(base.starts_with("http://") || base.starts_with("https://")) {
            return Err(BackendError::Fatal(format!("WebDAV 地址无效: {}", cfg.url)));
        }
        let agent = new_agent(cfg.proxy_from_env, cfg.skip_cert_verify, &host_of(&base));
        let cred = format!("{}:{}", cfg.username, cfg.password);
        Ok(Self {
            base_path: decode(url_path(&base)).trim_matches('/').to_string(),
            base,
            auth: format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(cred)
            ),
            agent,
            known_dirs: Mutex::new(HashSet::new()),
        })
    }

    fn url(&self, rel: &str) -> String {
        let rel = rel.trim_matches('/');
        if rel.is_empty() {
            self.base.clone()
        } else {
            format!("{}/{}", self.base, encode_path(rel))
        }
    }

    fn req(&self, method: &str, rel: &str) -> ureq::Request {
        self.agent
            .request(method, &self.url(rel))
            .set("Authorization", &self.auth)
    }

    /// GET 并跟随重定向（OpenList 等网盘代理把下载 302 到直链）。
    /// 同源跳转带凭据；跨源（CDN 直链）不带，免得凭据外泄。只用于 GET，写操作不跟随。
    fn get_following(&self, key: &str, what: &str) -> Result<ureq::Response, BackendError> {
        let base = url::Url::parse(&self.base).ok();
        let mut cur = self.url(key);
        for _ in 0..=MAX_REDIRECTS {
            let mut req = self.agent.request("GET", &cur);
            let cur_url = url::Url::parse(&cur).ok();
            if let (Some(b), Some(c)) = (&base, &cur_url)
                && same_origin(b, c)
            {
                req = req.set("Authorization", &self.auth);
            }
            let r = req.call();
            let next = match &r {
                Ok(resp) if matches!(resp.status(), 301 | 302 | 303 | 307 | 308) => resp
                    .header("Location")
                    .and_then(|l| cur_url.as_ref()?.join(l).ok())
                    .filter(|u| matches!(u.scheme(), "http" | "https")),
                _ => None,
            };
            match next {
                Some(u) => cur = u.to_string(),
                None => return rate_limited_503(super::classify(r, what)),
            }
        }
        Err(BackendError::Fatal(format!("{what}: 重定向次数过多")))
    }

    fn dirs(&self) -> std::sync::MutexGuard<'_, HashSet<String>> {
        self.known_dirs.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 列一层；目录不存在返回空。
    fn propfind(&self, dir: &str) -> Result<Vec<Entry>, BackendError> {
        let mut url_dir = dir.trim_matches('/').to_string();
        if !url_dir.is_empty() {
            url_dir.push('/');
        }
        let what = format!("PROPFIND {url_dir}");
        let req = self
            .agent
            .request(
                "PROPFIND",
                &format!("{}/{}", self.base, encode_path(&url_dir)),
            )
            .set("Authorization", &self.auth)
            .set("Depth", "1")
            .set("Content-Type", "application/xml; charset=utf-8");
        let resp = match send(req, Some(PROPFIND_BODY.as_bytes()), &what) {
            Ok(r) => r,
            Err(e) if is_missing(&e) => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let body = read_body(resp, &what)?;
        parse_multistatus(&String::from_utf8_lossy(&body), &self.base_path)
    }

    fn walk(&self, dir: &str, out: &mut Vec<ObjMeta>) -> Result<(), BackendError> {
        let me = dir.trim_matches('/');
        for e in self.propfind(dir)? {
            if e.key == me {
                continue; // 自身
            }
            if e.is_dir {
                self.dirs().insert(e.key.clone());
                self.walk(&e.key, out)?;
            } else {
                out.push(ObjMeta {
                    key: e.key,
                    size: e.size,
                    modified: e.modified,
                });
            }
        }
        Ok(())
    }

    /// 逐级 MKCOL 到 `dir`（相对路径，位于存储目录之下）；405 视为已存在。存储目录本身不在这里建，要用户确认（见 `create_base`）。
    fn ensure_dir(&self, dir: &str) -> Result<(), BackendError> {
        let mut acc = String::new();
        for seg in dir.split('/').filter(|s| !s.is_empty()) {
            if !acc.is_empty() {
                acc.push('/');
            }
            acc.push_str(seg);
            if self.dirs().contains(&acc) {
                continue;
            }
            let what = format!("MKCOL {acc}");
            let url = format!("{}/", self.url(&acc));
            let req = self
                .agent
                .request("MKCOL", &url)
                .set("Authorization", &self.auth);
            match send(req, None, &what) {
                Ok(_) => {}
                // 已存在：405（标准）；部分服务回 301/409 之外的 Fatal 不在此列
                Err(BackendError::Fatal(m)) if m.ends_with("HTTP 405") => {}
                Err(e) => return Err(e),
            }
            self.dirs().insert(acc.clone());
        }
        Ok(())
    }

    fn put_once(&self, key: &str, bytes: &[u8]) -> Result<(), BackendError> {
        if let Some((dir, _)) = key.rsplit_once('/') {
            self.ensure_dir(dir)?;
        }
        let req = self
            .req("PUT", key)
            .set("Content-Type", "application/octet-stream");
        send(req, Some(bytes), &format!("PUT {key}")).map(|_| ())
    }
}

impl Backend for WebDavBackend {
    fn list(&self, prefix: &str) -> Result<Vec<ObjMeta>, BackendError> {
        // 前缀按字符串匹配；先列到最后一个 `/` 所在的目录
        let dir = prefix.rsplit_once('/').map_or("", |(d, _)| d);
        let mut out = Vec::new();
        self.walk(dir, &mut out)?;
        out.retain(|o| o.key.starts_with(prefix));
        out.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(out)
    }

    fn stat(&self, key: &str) -> Result<Option<ObjMeta>, BackendError> {
        let what = format!("PROPFIND {key}");
        let req = self
            .req("PROPFIND", key)
            .set("Depth", "0")
            .set("Content-Type", "application/xml; charset=utf-8");
        let resp = match send(req, Some(PROPFIND_BODY.as_bytes()), &what) {
            Ok(r) => r,
            Err(e) if is_missing(&e) => return Ok(None),
            Err(e) => return Err(e),
        };
        let body = read_body(resp, &what)?;
        stat_from_multistatus(&String::from_utf8_lossy(&body), &self.base_path, key)
    }

    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, BackendError> {
        let what = format!("GET {key}");
        match self.get_following(key, &what) {
            Ok(r) => read_body(r, &what).map(Some),
            Err(e) if is_missing(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn put(&self, key: &str, bytes: &[u8]) -> Result<(), BackendError> {
        match self.put_once(key, bytes) {
            // 缓存的集合可能被外部删除：409（父集合缺失）/404 时清缓存重试一次
            Err(BackendError::Fatal(m)) | Err(BackendError::NotFound(m))
                if m.ends_with("HTTP 409") || m.ends_with("HTTP 404") =>
            {
                self.dirs().clear();
                self.put_once(key, bytes)
            }
            r => r,
        }
    }

    fn base_exists(&self) -> Result<bool, BackendError> {
        let req = self
            .agent
            .request("PROPFIND", &format!("{}/", self.base))
            .set("Authorization", &self.auth)
            .set("Depth", "0")
            .set("Content-Type", "application/xml; charset=utf-8");
        match send(req, Some(PROPFIND_BODY.as_bytes()), "PROPFIND 存储目录") {
            Ok(_) => Ok(true),
            Err(e) if is_missing(&e) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// 自上而下逐级 MKCOL 地址里的路径。前面的层级常是服务自己的入口（如坚果云的 `/dav`），
    /// 不允许创建或已存在，失败不拦；只有最后一级（用户要用的目录）必须建成或已存在。
    fn create_base(&self) -> Result<(), BackendError> {
        let origin = &self.base[..self.base.len() - url_path(&self.base).len()];
        let segs: Vec<&str> = self
            .base_path
            .split('/')
            .filter(|s| !s.is_empty())
            .collect();
        for (i, _) in segs.iter().enumerate() {
            let last = i + 1 == segs.len();
            let url = format!("{origin}/{}/", encode_path(&segs[..=i].join("/")));
            let req = self
                .agent
                .request("MKCOL", &url)
                .set("Authorization", &self.auth);
            match send(req, None, &format!("MKCOL {}", segs[..=i].join("/"))) {
                Ok(_) => {}
                Err(BackendError::Fatal(m)) if m.ends_with("HTTP 405") => {}
                Err(e @ BackendError::Transient(_)) => return Err(e),
                Err(e) if last => return Err(e),
                Err(_) => {}
            }
        }
        if self.base_exists()? {
            Ok(())
        } else {
            Err(BackendError::Fatal("MKCOL 后存储目录仍不存在".into()))
        }
    }

    /// 对集合 URL 一次 `DELETE`（RFC 4918 递归删除），成功或 404 即完成；服务端不支持、返回 207
    /// 部分失败或出错时回退逐个删除。限流不回退（再发几百个请求只会更糟），原样报出。
    fn delete_tree(&self, prefix: &str) -> Result<(), BackendError> {
        let dir = prefix.trim_matches('/');
        if prefix.ends_with('/') && !dir.is_empty() {
            let req = self
                .agent
                .request("DELETE", &format!("{}/", self.url(dir)))
                .set("Authorization", &self.auth)
                .timeout(TREE_DELETE_TIMEOUT);
            match send(req, None, &format!("DELETE {dir}/")) {
                Ok(resp) if resp.status() != 207 => {
                    self.dirs()
                        .retain(|d| d != dir && !d.starts_with(&format!("{dir}/")));
                    return Ok(());
                }
                Err(BackendError::NotFound(_)) => {
                    self.dirs()
                        .retain(|d| d != dir && !d.starts_with(&format!("{dir}/")));
                    return Ok(());
                }
                Err(e @ BackendError::RateLimited(_)) => return Err(e),
                _ => {}
            }
        }
        for o in self.list(prefix)? {
            if crate::manifest::listed_within(&o.key, prefix) {
                self.delete(&o.key)?;
            }
        }
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<(), BackendError> {
        match send(self.req("DELETE", key), None, &format!("DELETE {key}")) {
            Ok(_) | Err(BackendError::NotFound(_)) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// PROPFIND 根集合取配额；服务端不支持（404/405 等）返回 None。
    fn usage(&self) -> Result<Option<ProviderUsage>, BackendError> {
        let what = "PROPFIND 配额";
        let req = self
            .agent
            .request("PROPFIND", &format!("{}/", self.base))
            .set("Authorization", &self.auth)
            .set("Depth", "0")
            .set("Content-Type", "application/xml; charset=utf-8");
        let resp = match send(req, Some(QUOTA_BODY.as_bytes()), what) {
            Ok(r) => r,
            Err(BackendError::NotFound(_) | BackendError::Fatal(_)) => return Ok(None),
            Err(e) => return Err(e),
        };
        let body = read_body(resp, what)?;
        Ok(parse_quota(&String::from_utf8_lossy(&body)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<D:multistatus xmlns:D="DAV:">
 <D:response><D:href>/dav/wind%20input/</D:href>
  <D:propstat><D:prop><D:resourcetype><D:collection/></D:resourcetype></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>
 <D:response><D:href>http://h:80/dav/wind%20input/%E4%B8%AD%E6%96%87.txt</D:href>
  <D:propstat><D:prop><D:resourcetype/><D:getcontentlength>12</D:getcontentlength>
  <D:getlastmodified>Sun, 06 Nov 1994 08:49:37 GMT</D:getlastmodified></D:prop></D:propstat></D:response>
 <D:response><D:href>/dav/wind%20input/sub/</D:href>
  <D:propstat><D:prop><D:resourcetype><D:collection></D:collection></D:resourcetype></D:prop></D:propstat></D:response>
 <D:response><D:href>/elsewhere/x</D:href></D:response>
</D:multistatus>"#;

    #[test]
    fn parses_multistatus() {
        let v = parse_multistatus(XML, "dav/wind input").unwrap();
        assert_eq!(v.len(), 3);
        assert_eq!(v[0].key, "");
        assert!(v[0].is_dir);
        assert_eq!(v[1].key, "中文.txt");
        assert_eq!((v[1].size, v[1].modified), (12, Some(784111777)));
        assert!(!v[1].is_dir);
        assert_eq!(v[2].key, "sub");
        assert!(v[2].is_dir);
    }

    #[test]
    fn stat_picks_the_file_entry() {
        let m = stat_from_multistatus(XML, "dav/wind input", "中文.txt")
            .unwrap()
            .unwrap();
        assert_eq!(
            m,
            ObjMeta {
                key: "中文.txt".into(),
                size: 12,
                modified: Some(784111777)
            }
        );
        // 集合不算对象；响应里没有该键也是 None
        assert_eq!(
            stat_from_multistatus(XML, "dav/wind input", "sub").unwrap(),
            None
        );
        assert_eq!(
            stat_from_multistatus(XML, "dav/wind input", "no").unwrap(),
            None
        );
    }

    #[test]
    fn parses_unprefixed_namespace() {
        let x = r#"<multistatus xmlns="DAV:"><response><href>/a/b</href><propstat><prop><getcontentlength>3</getcontentlength></prop></propstat></response></multistatus>"#;
        let v = parse_multistatus(x, "").unwrap();
        assert_eq!(
            v,
            vec![Entry {
                key: "a/b".into(),
                is_dir: false,
                size: 3,
                modified: None
            }]
        );
    }

    #[test]
    fn parses_rfc4331_quota() {
        let x = r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:"><d:response><d:href>/dav/</d:href>
<d:propstat><d:prop><d:quota-available-bytes>900</d:quota-available-bytes><d:quota-used-bytes>100</d:quota-used-bytes></d:prop>
<d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#;
        assert_eq!(
            parse_quota(x),
            Some(ProviderUsage {
                used: 100,
                available: Some(900),
                quota: None,
            }),
            "不合成总容量"
        );
        // Nextcloud 不限量为负；超出 u64 的也当不知道
        for bad in [">-3<", ">99999999999999999999999<"] {
            let v = parse_quota(&x.replace(">900<", bad)).unwrap();
            assert_eq!((v.used, v.available, v.quota), (100, None, None), "{bad}");
        }
        let max = parse_quota(&x.replace(">900<", ">18446744073709551615<")).unwrap();
        assert_eq!(max.available, Some(u64::MAX));
    }

    #[test]
    fn unsupported_quota_is_none() {
        let x = r#"<?xml version="1.0"?><D:multistatus xmlns:D="DAV:"><D:response><D:href>/dav/</D:href>
<D:propstat><D:prop><D:quota-available-bytes/><D:quota-used-bytes/></D:prop>
<D:status>HTTP/1.1 404 Not Found</D:status></D:propstat></D:response></D:multistatus>"#;
        assert_eq!(parse_quota(x), None);
        assert_eq!(parse_quota("not xml <<"), None);
    }

    #[test]
    fn href_normalization() {
        assert_eq!(href_to_key("/dav/a%20b/c", "dav"), Some("a b/c".into()));
        assert_eq!(href_to_key("https://x/dav/", "dav"), Some("".into()));
        assert_eq!(href_to_key("/other/c", "dav"), None);
        assert_eq!(href_to_key("/davx/c", "dav"), None);
        assert_eq!(href_to_key("/c", ""), Some("c".into()));
        for bad in [
            "/dav/a/../b",
            "/dav/a/%2e%2e/b",
            "/dav/a//b",
            "/dav/./b",
            "/dav/a/..",
            "/dav/%2E",
        ] {
            assert_eq!(href_to_key(bad, "dav"), None, "{bad}");
        }
        assert_eq!(href_to_key("/a/../b", ""), None);
    }

    /// 地址末尾斜杠有无、多少都指向同一目录；填站点根时键直接挂在根下。
    #[test]
    fn url_trailing_slashes() {
        let b = |url: &str| {
            WebDavBackend::new(&WebDavConfig {
                url: url.into(),
                username: "u".into(),
                password: "p".into(),
                proxy_from_env: false,
                skip_cert_verify: false,
            })
            .unwrap()
        };
        for url in [
            "https://h:8443/dav",
            "https://h:8443/dav/",
            "https://h:8443/dav//",
        ] {
            let b = b(url);
            assert_eq!(
                (b.url("a/k"), b.base_path.as_str()),
                ("https://h:8443/dav/a/k".into(), "dav"),
                "{url}"
            );
        }
        for url in ["https://h:8443", "https://h:8443/", "https://h:8443//"] {
            let b = b(url);
            assert_eq!(
                (b.url("a/k"), b.base_path.as_str()),
                ("https://h:8443/a/k".into(), ""),
                "{url}"
            );
        }
    }

    #[test]
    fn url_building() {
        let b = WebDavBackend::new(&WebDavConfig {
            url: "https://h/dav/wind%20input/".into(),
            username: "u".into(),
            password: "p".into(),
            proxy_from_env: false,
            skip_cert_verify: false,
        })
        .unwrap();
        assert_eq!(b.base_path, "dav/wind input");
        assert_eq!(
            b.url("a b/中.txt"),
            "https://h/dav/wind%20input/a%20b/%E4%B8%AD.txt"
        );
        assert_eq!(b.url(""), "https://h/dav/wind%20input");
        assert!(
            WebDavBackend::new(&WebDavConfig {
                url: "ftp://x".into(),
                username: "".into(),
                password: "".into(),
                proxy_from_env: false,
                skip_cert_verify: false,
            })
            .is_err()
        );
    }

    #[test]
    fn jianguoyun_root_gets_default_dir() {
        for (input, want) in [
            (
                "https://dav.jianguoyun.com/dav",
                "https://dav.jianguoyun.com/dav/WindInput",
            ),
            (
                "https://dav.jianguoyun.com/dav/",
                "https://dav.jianguoyun.com/dav/WindInput",
            ),
            (
                " https://DAV.jianguoyun.com/dav// ",
                "https://DAV.jianguoyun.com/dav/WindInput",
            ),
            (
                "https://dav.jianguoyun.com/dav/我的",
                "https://dav.jianguoyun.com/dav/我的",
            ),
            (
                "https://dav.jianguoyun.com/dav/WindInput/",
                "https://dav.jianguoyun.com/dav/WindInput",
            ),
            (
                "https://nextcloud.example/dav/",
                "https://nextcloud.example/dav",
            ),
        ] {
            assert_eq!(effective_url(input), want, "{input}");
        }
    }

    /// 模拟坚果云的 WebDAV：`/dav` 是服务入口（已存在、不能建）；上级目录缺失时读写都回 409。
    mod fake {
        use std::collections::{HashMap, HashSet};
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};

        #[derive(Default)]
        pub struct State {
            pub dirs: HashSet<String>,
            pub files: HashMap<String, Vec<u8>>,
            /// 对集合的 DELETE 固定回这个状态码（None = 真删）。
            pub delete_dir: Option<u16>,
            /// 收到的请求（`方法 路径`），按顺序。
            pub reqs: Vec<String>,
            /// GET 这些路径时回 302，值是 Location。
            pub get_redirect: HashMap<String, String>,
            /// 每个请求是否带了 Authorization（`方法 路径`, 有无）。
            pub auth: Vec<(String, bool)>,
        }

        /// 目录 `dir` 的直接子项，拼成 multistatus（含自身）。
        fn listing(g: &State, dir: &str) -> String {
            let mut out = String::from("<d:multistatus xmlns:d=\"DAV:\">");
            out.push_str(&format!(
                "<d:response><d:href>{dir}/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat></d:response>"
            ));
            for d in &g.dirs {
                if parent(d) == dir && d != dir {
                    out.push_str(&format!(
                        "<d:response><d:href>{d}/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat></d:response>"
                    ));
                }
            }
            for (f, v) in &g.files {
                if parent(f) == dir {
                    out.push_str(&format!(
                        "<d:response><d:href>{f}</d:href><d:propstat><d:prop><d:resourcetype/><d:getcontentlength>{}</d:getcontentlength></d:prop></d:propstat></d:response>",
                        v.len()
                    ));
                }
            }
            out.push_str("</d:multistatus>");
            out
        }

        fn parent(p: &str) -> &str {
            p.rsplit_once('/').map_or("", |(d, _)| d)
        }

        pub fn serve() -> (String, Arc<Mutex<State>>) {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", l.local_addr().unwrap());
            let st = Arc::new(Mutex::new(State::default()));
            st.lock().unwrap().dirs.insert("/dav".into());
            let s2 = st.clone();
            std::thread::spawn(move || {
                for conn in l.incoming() {
                    let Ok(mut c) = conn else { continue };
                    let mut buf = vec![0u8; 65536];
                    let mut n = 0;
                    // 读到头部结束与完整正文
                    loop {
                        let k = c.read(&mut buf[n..]).unwrap_or(0);
                        if k == 0 {
                            break;
                        }
                        n += k;
                        let text = String::from_utf8_lossy(&buf[..n]).to_string();
                        if let Some(h) = text.find("\r\n\r\n") {
                            let len = text[..h]
                                .to_ascii_lowercase()
                                .lines()
                                .find_map(|l| {
                                    l.strip_prefix("content-length:")
                                        .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                                })
                                .unwrap_or(0);
                            if n >= h + 4 + len {
                                break;
                            }
                        }
                    }
                    let text = String::from_utf8_lossy(&buf[..n]).to_string();
                    let mut first = text.lines().next().unwrap_or("").split(' ');
                    let (method, raw) = (first.next().unwrap_or(""), first.next().unwrap_or(""));
                    let path = raw.trim_end_matches('/').to_string();
                    let body = text
                        .split("\r\n\r\n")
                        .nth(1)
                        .unwrap_or("")
                        .as_bytes()
                        .to_vec();
                    let mut g = s2.lock().unwrap();
                    let parent_ok = g.dirs.contains(parent(&path)) || parent(&path).is_empty();
                    g.reqs.push(format!("{method} {path}"));
                    let has_auth = text.to_ascii_lowercase().contains("\r\nauthorization:");
                    g.auth.push((format!("{method} {path}"), has_auth));
                    let loc = (method == "GET")
                        .then(|| g.get_redirect.get(&path).cloned())
                        .flatten();
                    let listed = listing(&g, &path);
                    let (code, out): (u16, &str) = match method {
                        "PROPFIND" if g.dirs.contains(&path) => (207, listed.as_str()),
                        "PROPFIND" if g.files.contains_key(&path) => {
                            (207, "<d:multistatus xmlns:d=\"DAV:\"/>")
                        }
                        "PROPFIND" | "GET" if !g.files.contains_key(&path) && !parent_ok => {
                            (409, "")
                        }
                        "PROPFIND" => (404, ""),
                        "MKCOL" if g.dirs.contains(&path) => (405, ""),
                        "MKCOL" if path == "/dav" => (405, ""),
                        "MKCOL" if parent_ok => {
                            g.dirs.insert(path.clone());
                            (201, "")
                        }
                        "MKCOL" => (409, ""),
                        "PUT" if parent_ok => {
                            g.files.insert(path.clone(), body);
                            (201, "")
                        }
                        "PUT" => (409, ""),
                        "GET" if g.files.contains_key(&path) => (200, "ok"),
                        "GET" => (404, ""),
                        "DELETE" if g.dirs.contains(&path) => match g.delete_dir {
                            Some(c) => (c, ""),
                            None => {
                                let under = format!("{path}/");
                                g.dirs.retain(|d| d != &path && !d.starts_with(&under));
                                g.files.retain(|f, _| !f.starts_with(&under));
                                (204, "")
                            }
                        },
                        "DELETE" => {
                            g.files.remove(&path);
                            (204, "")
                        }
                        _ => (405, ""),
                    };
                    if let Some(l) = loc {
                        let _ = write!(
                            c,
                            "HTTP/1.1 302 Found\r\nLocation: {l}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        continue;
                    }
                    let _ = write!(
                        c,
                        "HTTP/1.1 {code} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}",
                        out.len()
                    );
                }
            });
            (url, st)
        }
    }

    fn backend_at(url: &str) -> WebDavBackend {
        WebDavBackend::new(&super::super::WebDavConfig {
            url: url.into(),
            username: "u".into(),
            password: "p".into(),
            proxy_from_env: false,
            skip_cert_verify: false,
        })
        .unwrap()
    }

    /// GET 被 302 到同源的另一个路径（Workers 代理）：跟随并带凭据。
    #[test]
    fn get_follows_same_origin_redirect_with_auth() {
        let (url, st) = fake::serve();
        let b = backend_at(&format!("{url}/dav"));
        {
            let mut g = st.lock().unwrap();
            g.files.insert("/dav/real".into(), b"ok".to_vec());
            g.get_redirect
                .insert("/dav/probe".into(), "/dav/real".into());
        }
        assert_eq!(b.get("probe").unwrap(), Some(b"ok".to_vec()));
        let g = st.lock().unwrap();
        assert!(
            g.auth.contains(&("GET /dav/real".into(), true)),
            "{:?}",
            g.auth
        );
    }

    /// GET 被 302 到别的源（网盘 CDN 直链）：跟随，但不能把凭据带过去。
    #[test]
    fn get_follows_cross_origin_redirect_without_auth() {
        let (url, st) = fake::serve();
        let (cdn, cdn_st) = fake::serve();
        cdn_st
            .lock()
            .unwrap()
            .files
            .insert("/blob".into(), b"ok".to_vec());
        let b = backend_at(&format!("{url}/dav"));
        st.lock()
            .unwrap()
            .get_redirect
            .insert("/dav/probe".into(), format!("{cdn}/blob"));
        assert_eq!(b.get("probe").unwrap(), Some(b"ok".to_vec()));
        let g = cdn_st.lock().unwrap();
        assert!(
            g.auth.contains(&("GET /blob".into(), false)),
            "{:?}",
            g.auth
        );
    }

    /// 重定向成环：报错而不是一直跳。
    #[test]
    fn get_gives_up_on_redirect_loop() {
        let (url, st) = fake::serve();
        let b = backend_at(&format!("{url}/dav"));
        st.lock()
            .unwrap()
            .get_redirect
            .insert("/dav/a".into(), "/dav/a".into());
        let e = b.get("a").unwrap_err();
        assert!(
            matches!(&e, BackendError::Fatal(m) if m.contains("重定向")),
            "{e:?}"
        );
    }

    /// 坚果云行为：存储目录没建时，读取回 409 要当作「没有」；询问后创建，再写入才成功。
    #[test]
    fn missing_base_reads_as_absent_and_create_base_builds_it() {
        let (url, st) = fake::serve();
        let b = backend_at(&format!("{url}/dav/WindInput"));

        assert_eq!(b.get("windinput-sync/v1/meta.json").unwrap(), None);
        assert!(b.stat("windinput-sync/v1/meta.json").unwrap().is_none());
        assert!(b.list("windinput-sync/v1/").unwrap().is_empty());
        assert!(!b.base_exists().unwrap(), "目录还没建");

        // 没确认前写入不会偷偷建目录，错误是 409
        let e = b.put("windinput-sync/v1/meta.json", b"x").unwrap_err();
        assert!(
            matches!(&e, BackendError::Fatal(m) if m.ends_with("HTTP 409")),
            "{e:?}"
        );
        assert!(!st.lock().unwrap().dirs.contains("/dav/WindInput"));

        // /dav 回 405（入口已存在）不拦，最后一级建成
        b.create_base().unwrap();
        assert!(st.lock().unwrap().dirs.contains("/dav/WindInput"));
        assert!(b.base_exists().unwrap());
        b.put("windinput-sync/v1/meta.json", b"x").unwrap();
        assert!(
            st.lock()
                .unwrap()
                .files
                .contains_key("/dav/WindInput/windinput-sync/v1/meta.json")
        );
        // 重复创建幂等
        b.create_base().unwrap();
    }

    /// 多级路径的存储目录：上级一并建出来。
    #[test]
    fn create_base_builds_nested_path() {
        let (url, st) = fake::serve();
        let b = backend_at(&format!("{url}/dav/a/b"));
        assert!(!b.base_exists().unwrap());
        b.create_base().unwrap();
        let g = st.lock().unwrap();
        assert!(g.dirs.contains("/dav/a") && g.dirs.contains("/dav/a/b"));
    }

    fn seeded(url: &str) -> WebDavBackend {
        let b = backend_at(&format!("{url}/dav/WindInput"));
        b.create_base().unwrap();
        for k in ["meta.json", "devices/a/m", "blobs/b1", "blobs/b2"] {
            b.put(&format!("windinput-sync/v1/{k}"), b"x").unwrap();
        }
        b.put("other/keep", b"x").unwrap();
        b
    }

    fn reqs(st: &std::sync::Mutex<fake::State>) -> Vec<String> {
        st.lock().unwrap().reqs.clone()
    }

    /// 集合 DELETE 成功：一次请求清掉整棵目录，不逐个列举删除，目录外的对象不动，之后还能写。
    #[test]
    fn delete_tree_uses_one_collection_delete() {
        let (url, st) = fake::serve();
        let b = seeded(&url);
        st.lock().unwrap().reqs.clear();
        b.delete_tree("windinput-sync/v1/").unwrap();
        let r = reqs(&st);
        assert_eq!(r, vec!["DELETE /dav/WindInput/windinput-sync/v1"], "{r:?}");
        assert!(b.list("windinput-sync/v1/").unwrap().is_empty());
        assert_eq!(b.list("other/").unwrap().len(), 1);
        b.put("windinput-sync/v1/meta.json", b"y").unwrap();
    }

    /// 服务端不支持集合 DELETE（405 / 403 / 501）：回退逐个删，结果相同。
    #[test]
    fn delete_tree_falls_back_when_collection_delete_unsupported() {
        for code in [405u16, 403, 501] {
            let (url, st) = fake::serve();
            let b = seeded(&url);
            {
                let mut g = st.lock().unwrap();
                g.delete_dir = Some(code);
                g.reqs.clear();
            }
            b.delete_tree("windinput-sync/v1/").unwrap();
            let r = reqs(&st);
            let deletes = r.iter().filter(|x| x.starts_with("DELETE")).count();
            assert!(deletes >= 4, "{code}: {r:?}");
            assert!(b.list("windinput-sync/v1/").unwrap().is_empty(), "{code}");
            assert_eq!(b.list("other/").unwrap().len(), 1, "{code}");
        }
    }

    /// 限流（429 / 503）：立即报 RateLimited，不回退成逐个删（那会再发一大批请求）。
    #[test]
    fn delete_tree_stops_on_rate_limit() {
        for code in [429u16, 503] {
            let (url, st) = fake::serve();
            let b = seeded(&url);
            {
                let mut g = st.lock().unwrap();
                g.delete_dir = Some(code);
                g.reqs.clear();
            }
            let e = b.delete_tree("windinput-sync/v1/").unwrap_err();
            assert!(matches!(e, BackendError::RateLimited(_)), "{code}: {e:?}");
            assert!(e.retryable());
            assert_eq!(reqs(&st).len(), 1, "{code}");
            assert_eq!(b.list("windinput-sync/v1/").unwrap().len(), 4, "{code}");
        }
    }

    /// 目录本来就不存在（404）算成功。
    #[test]
    fn delete_tree_on_missing_dir_is_ok() {
        let (url, _st) = fake::serve();
        let b = backend_at(&format!("{url}/dav/WindInput"));
        b.create_base().unwrap();
        b.delete_tree("windinput-sync/v1/").unwrap();
    }
}
