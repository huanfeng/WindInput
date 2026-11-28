//! 桌面浏览器授权的回环监听：`127.0.0.1` 随机端口上等 `/callback`（设计 `sync-official.md` §2）。
//!
//! 非阻塞 accept，每 200 ms 看一次取消标志与截止时间；一次处理一个连接，单连接读请求头最多 2 秒。非回调路径回 404、
//! `state` 不符或缺 `code` 回错误页，都继续等；只有 `state` 相符的回调才结束等待。

use super::oauth::{Callback, LoginError, bad_state, classify_callback};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

/// 等待浏览器回调的总时长。
pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);
const POLL: Duration = Duration::from_millis(200);
/// 单个连接读完请求头的总时限（不超过整体截止）：空连接、滴流连接不能卡住取消与超时。
const CONN_TIMEOUT: Duration = Duration::from_secs(2);
/// 写响应的超时。
const WRITE_TIMEOUT: Duration = Duration::from_secs(1);
const MAX_HEAD: usize = 8 * 1024;

pub struct Loopback {
    listener: TcpListener,
    port: u16,
}

impl Loopback {
    pub fn bind() -> io::Result<Loopback> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        Ok(Loopback { listener, port })
    }

    pub fn redirect_uri(&self) -> String {
        format!("http://127.0.0.1:{}/callback", self.port)
    }

    /// 等到 `state` 相符的回调：返回授权码，或授权方报的错；取消 → `Cancelled`，过了 `deadline` → `TimedOut`。
    /// 返回时监听端口随 `self` 一起释放。
    pub fn wait(
        self,
        state: &str,
        deadline: Instant,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<String, LoginError> {
        loop {
            if cancelled() {
                return Err(LoginError::Cancelled);
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(LoginError::TimedOut);
            }
            match self.listener.accept() {
                Ok((conn, _)) => {
                    let until = deadline.min(now + CONN_TIMEOUT);
                    if let Some(r) = handle(conn, state, until, cancelled) {
                        return r;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                // WouldBlock 是常态；其它 accept 错误（连接被对端中止等）同样只是这一个连接的事
                Err(_) => std::thread::sleep(POLL.min(deadline - now)),
            }
        }
    }
}

/// 处理一个连接；回调结束等待时返回 `Some`。
fn handle(
    mut conn: TcpStream,
    state: &str,
    until: Instant,
    cancelled: &dyn Fn() -> bool,
) -> Option<Result<String, LoginError>> {
    let ok =
        conn.set_nonblocking(false).is_ok() && conn.set_write_timeout(Some(WRITE_TIMEOUT)).is_ok();
    if !ok {
        return None;
    }
    let target = read_target(&mut conn, until, cancelled)?;
    let path = target.split(['?', '#']).next().unwrap_or("");
    if path != "/callback" {
        respond(&mut conn, 404, "页面不存在");
        return None;
    }
    match classify_callback(&target, state) {
        Callback::Unrelated => {
            respond(&mut conn, 400, "不是有效的授权回调");
            None
        }
        Callback::BadState => {
            respond(&mut conn, 400, &bad_state().to_string());
            None
        }
        Callback::Code(code) => {
            respond(&mut conn, 200, "授权完成，可以关闭此页面");
            Some(Ok(code))
        }
        Callback::Error(e) => {
            respond(&mut conn, 200, &e.to_string());
            Some(Err(e))
        }
    }
}

/// 读请求头，取 `GET` 请求的目标；读不全、过了 `until`、被取消或不是 GET 为 `None`。
/// 每次最多阻塞 200 ms，期间查取消标志。
fn read_target(
    conn: &mut TcpStream,
    until: Instant,
    cancelled: &dyn Fn() -> bool,
) -> Option<String> {
    let mut head = Vec::new();
    let mut buf = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let now = Instant::now();
        if head.len() >= MAX_HEAD || now >= until || cancelled() {
            return None;
        }
        conn.set_read_timeout(Some(POLL.min(until - now))).ok()?;
        match conn.read(&mut buf) {
            Ok(0) => return None,
            Ok(n) => head.extend_from_slice(&buf[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(_) => return None,
        }
    }
    let line = std::str::from_utf8(&head).ok()?.lines().next()?;
    let mut parts = line.split_whitespace();
    if parts.next()? != "GET" {
        return None;
    }
    parts.next().map(str::to_string)
}

fn respond(conn: &mut TcpStream, status: u16, message: &str) {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        _ => "Not Found",
    };
    let body = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>清风输入法</title></head>\
         <body style=\"font-family:sans-serif;text-align:center;padding-top:4em\"><p>{}</p></body></html>",
        escape_html(message)
    );
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = conn.write_all(head.as_bytes());
    let _ = conn.write_all(body.as_bytes());
    let _ = conn.flush();
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn escapes_html() {
        assert_eq!(
            super::escape_html("<a&\"b\">"),
            "&lt;a&amp;&quot;b&quot;&gt;"
        );
    }
}
