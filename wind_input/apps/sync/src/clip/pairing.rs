//! 配对窗口（发码端）与加入（新设备），设计 docs/design/sync-clipboard.md §3.2、§3.5。
//!
//! 窗口只在用户主动打开时存在：此时才监听、才公告 `Pair` 服务；关闭（用掉、错满 3 次、5 分钟
//! 到期、用户取消）即停止监听并撤销公告。码从打开时起 5 分钟有效，握手跨过到期时刻的连接
//! 在发授权前被闸门拦下，拿不到 DEK。连接逐个处理，3 次尝试由同一窗口的所有连接共用。
//!
//! 每条配对连接（两端）都有总时限 [`HANDSHAKE_DEADLINE`]：没有码的人慢吐字节占不住窗口，
//! 也拖不住取消；取消时还会直接关掉进行中的连接。

use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use wind_lan::pair::{self, AttemptBudget, CODE_TTL, MAX_ATTEMPTS, PairError, PairGrant};
use wind_lan::{Announce, DeadlineStream, Discovery, ServiceKind};

use super::engine::{CONNECT_TIMEOUT, IO_TIMEOUT, POLL};
use crate::local::lock;
use crate::log::log;

/// 一条配对连接（发码端每条、加入端那一条）的总时限。
pub const HANDSHAKE_DEADLINE: Duration = Duration::from_secs(15);
/// 加入端的总时限（连接 + 握手）。
pub const JOIN_DEADLINE: Duration = HANDSHAKE_DEADLINE;

/// 可注入的时钟（测试快进用）。
pub type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

/// 授权已发给加入方时在发码端线程里调用一次（Runner 据此记下「密钥已交给别的设备」）。
pub type OnPaired = Box<dyn FnOnce() + Send>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowState {
    Open,
    /// 已有设备凭码拿到密钥。
    Paired,
    /// 错满 3 次。
    Exhausted,
    Expired,
    /// 用户取消。
    Closed,
}

impl WindowState {
    pub fn name(self) -> &'static str {
        match self {
            WindowState::Open => "open",
            WindowState::Paired => "paired",
            WindowState::Exhausted => "exhausted",
            WindowState::Expired => "expired",
            WindowState::Closed => "closed",
        }
    }
}

struct Shared {
    /// (状态, 剩余尝试次数)
    state: Mutex<(WindowState, u8)>,
    /// 用户取消。
    cancel: AtomicBool,
    /// 正在处理的连接（克隆的句柄）：取消时直接关掉，不等对端。
    conn: Mutex<Option<TcpStream>>,
}

impl Shared {
    fn cut(&self) {
        if let Some(c) = lock(&self.conn).as_ref() {
            let _ = c.shutdown(std::net::Shutdown::Both);
        }
    }

    fn finish(&self, end: WindowState) {
        let mut st = lock(&self.state);
        if st.0 == WindowState::Open {
            st.0 = end;
        }
    }
}

/// 一个打开的配对窗口。丢弃即关闭。
pub struct PairWindow {
    pub code: String,
    deadline: Instant,
    clock: Clock,
    shared: Arc<Shared>,
    /// 发码端线程；关闭时等它撤销公告后才返回。
    host: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl PairWindow {
    /// 生成新码、开始监听并公告 `Pair` 服务。`disc` 专供本窗口，窗口关闭时停掉。
    /// 授权发出后调用 `on_paired`。
    pub fn open(
        dev: &str,
        dek_b64: String,
        disc: Box<dyn Discovery + Send>,
        clock: Clock,
        on_paired: OnPaired,
    ) -> Result<PairWindow, String> {
        Self::open_with(dev, dek_b64, disc, clock, HANDSHAKE_DEADLINE, on_paired)
    }

    /// 同 [`PairWindow::open`]，另指定每条连接的总时限（测试用短时限）。
    pub(crate) fn open_with(
        dev: &str,
        dek_b64: String,
        mut disc: Box<dyn Discovery + Send>,
        clock: Clock,
        conn_deadline: Duration,
        on_paired: OnPaired,
    ) -> Result<PairWindow, String> {
        let code = pair::new_code();
        let deadline = clock() + CODE_TTL;
        let l = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0))
            .and_then(|l| l.set_nonblocking(true).map(|()| l))
            .map_err(|e| format!("配对监听失败: {e}"))?;
        let port = l.local_addr().map_err(|e| e.to_string())?.port();
        disc.announce(&Announce {
            dev: dev.to_string(),
            port,
            kind: ServiceKind::Pair,
        })
        .map_err(|e| format!("公告配对服务失败: {e}"))?;
        let shared = Arc::new(Shared {
            state: Mutex::new((WindowState::Open, MAX_ATTEMPTS)),
            cancel: AtomicBool::new(false),
            conn: Mutex::new(None),
        });
        let host = Host {
            code: code.clone(),
            dek_b64,
            assign: PairGrant {
                dek_b64: String::new(),
                host_device: dev.to_string(),
            },
            deadline,
            conn_deadline,
            clock: clock.clone(),
            shared: shared.clone(),
            on_paired,
        };
        let spawned = std::thread::Builder::new()
            .name("sync-pair-host".into())
            .spawn(move || host.run(l, disc));
        let host = spawned.map_err(|e| format!("配对线程启动失败: {e}"))?;
        log!("配对窗口已打开（端口 {port}）");
        Ok(PairWindow {
            code,
            deadline,
            clock,
            shared,
            host: Mutex::new(Some(host)),
        })
    }

    /// (状态, 剩余尝试次数)。
    pub fn state(&self) -> (WindowState, u8) {
        *lock(&self.shared.state)
    }

    /// 距到期的剩余时间。
    pub fn expires_in(&self) -> Duration {
        self.deadline.saturating_duration_since((self.clock)())
    }

    /// 取消：此后不再发出授权。进行中的连接直接关掉，再同步等发码端线程停掉监听、撤销公告后才返回
    /// （一次轮询之内）——紧接着再开的新窗口的公告不会被旧窗口迟到的下线抹掉。
    pub fn close(&self) {
        self.shared.cancel.store(true, Ordering::SeqCst);
        self.shared.finish(WindowState::Closed);
        self.shared.cut();
        if let Some(h) = lock(&self.host).take() {
            let _ = h.join();
        }
    }
}

impl Drop for PairWindow {
    fn drop(&mut self) {
        self.close();
    }
}

/// 发码端线程持有的东西。
struct Host {
    code: String,
    dek_b64: String,
    assign: PairGrant,
    deadline: Instant,
    /// 每条连接的总时限。
    conn_deadline: Duration,
    clock: Clock,
    shared: Arc<Shared>,
    on_paired: OnPaired,
}

impl Host {
    fn open(&self) -> bool {
        !self.shared.cancel.load(Ordering::SeqCst) && (self.clock)() < self.deadline
    }

    fn run(self, l: TcpListener, mut disc: Box<dyn Discovery + Send>) {
        let mut budget = AttemptBudget::new();
        let end = loop {
            if self.shared.cancel.load(Ordering::SeqCst) {
                break WindowState::Closed;
            }
            if (self.clock)() >= self.deadline {
                break WindowState::Expired;
            }
            let (s, addr) = match l.accept() {
                Ok(x) => x,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(POLL);
                    continue;
                }
                Err(e) => {
                    log!("配对监听 accept 出错: {e}");
                    std::thread::sleep(POLL);
                    continue;
                }
            };
            let Ok(ctl) = s.set_nonblocking(false).and_then(|()| s.try_clone()) else {
                continue;
            };
            *lock(&self.shared.conn) = Some(ctl);
            // 登记之后再看一次取消：close() 可能恰在登记前关过（那时还没有连接可关）
            if self.shared.cancel.load(Ordering::SeqCst) {
                self.shared.cut();
            }
            let r = pair::host_gated(
                DeadlineStream::new(s, self.conn_deadline, IO_TIMEOUT),
                &self.code,
                &self.dek_b64,
                &self.assign,
                &mut budget,
                &|| self.open(),
            );
            *lock(&self.shared.conn) = None;
            lock(&self.shared.state).1 = budget.left();
            match r {
                Ok(()) => {
                    log!("配对成功（{addr}）");
                    break WindowState::Paired;
                }
                Err(PairError::BadCode) => {
                    log!("配对码错误（{addr}，剩 {} 次）", budget.left());
                    if budget.exhausted() {
                        break WindowState::Exhausted;
                    }
                }
                Err(PairError::Exhausted) => break WindowState::Exhausted,
                // 窗口在握手中途关闭：回到循环顶部按取消 / 到期收尾
                Err(PairError::Closed) => {}
                Err(e) => log!("配对连接出错（{addr}）: {e}"),
            }
        };
        // 先停监听再撤公告：看到下线时端口已不再接受连接
        drop(l);
        disc.stop();
        self.shared.cancel.store(true, Ordering::SeqCst);
        self.shared.finish(end);
        log!("配对窗口已关闭：{}", end.name());
        if end == WindowState::Paired {
            (self.on_paired)();
        }
    }
}

/// 6 位数字。
pub fn valid_code(code: &str) -> bool {
    code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit())
}

/// 新设备：连到发码端并凭码取得授权。总时限 [`JOIN_DEADLINE`]：对方慢或恶意也不会拖得更久。
pub fn join(addr: SocketAddr, code: &str) -> Result<PairGrant, String> {
    join_within(addr, code, JOIN_DEADLINE)
}

pub(crate) fn join_within(
    addr: SocketAddr,
    code: &str,
    total: Duration,
) -> Result<PairGrant, String> {
    let s = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT.min(total))
        .map_err(|e| format!("连接配对设备失败: {e}"))?;
    pair::join(DeadlineStream::new(s, total, IO_TIMEOUT), code).map_err(|e| match e {
        PairError::BadCode => "配对码不对，或对方的配对窗口已关闭".to_string(),
        PairError::Io(io) if io.kind() == std::io::ErrorKind::TimedOut => {
            "配对超时，请确认两台设备在同一网络后重试".to_string()
        }
        e => format!("配对失败: {e}"),
    })
}

#[cfg(test)]
#[path = "pairing_tests.rs"]
mod tests;
