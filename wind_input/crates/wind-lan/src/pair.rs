//! 局域网配对码：新设备凭 6 位数字码从已有设备拿到 DEK（设计 docs/design/sync-clipboard.md §3.2、§3.5）。
//!
//! 协议（线上每条消息沿用 [`crate::transport`] 的 `u16 BE 长度` + 字节）：
//!
//! 1. join → host：SPAKE2 消息（Ed25519 群，对称模式，口令 = 码，身份 = [`IDENTITY`]）。
//! 2. host → join：SPAKE2 消息。双方得到会话密钥；码不同则密钥不同，但此时谁也看不出来。
//! 3. join → host：确认标签 `HMAC(k_join, transcript)`。host 常量时间比对，不符即按错码
//!    计一次、断开，**不再发出任何字节**——错码方拿到的只有 host 的 SPAKE2 消息。
//! 4. host → join：确认标签 `HMAC(k_host, transcript)`，随后是 ChaCha20-Poly1305 加密的
//!    [`PairGrant`]。join 先验标签再解密。
//!
//! 三把密钥都由 HKDF-SHA256 从会话密钥派生（salt = transcript），transcript 为两条
//! SPAKE2 消息按序拼接后的 SHA-256。
//!
//! 本模块不设任何超时：调用方须传入带总时限的流（[`crate::DeadlineStream`]），任何错误后丢弃连接。
//! 只设单次读超时不够：慢吐字节能把一次配对拖上几分钟。

use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use spake2::{Ed25519Group, Identity, Password, Spake2};

use crate::LanError;
use crate::transport::{read_noise, write_noise};

/// SPAKE2 对称模式的身份串，两端固定相同。
pub const IDENTITY: &[u8] = b"windinput-pair";
/// 配对码有效期。
pub const CODE_TTL: Duration = Duration::from_secs(5 * 60);
/// 单个码允许的错误次数。
pub const MAX_ATTEMPTS: u8 = 3;

/// SPAKE2 消息长度：1 字节侧标 + 32 字节群元素。
const SPAKE_MSG: usize = 33;
/// 确认标签长度（HMAC-SHA256）。
const TAG_LEN: usize = 32;
/// 授权明文上限（DEK 与设备号，远小于此）。
const MAX_GRANT: usize = 4096;

type HmacSha256 = Hmac<Sha256>;

/// 配对错误。错码与「对端在确认阶段出的任何错」不作区分，一律 `BadCode`。
#[derive(Debug, thiserror::Error)]
pub enum PairError {
    #[error("配对码错误")]
    BadCode,
    /// 尝试次数用尽：调用方须关闭配对窗口。
    #[error("配对码已作废")]
    Exhausted,
    /// 配对窗口已关闭（到期或被取消）：没有发出授权。
    #[error("配对窗口已关闭")]
    Closed,
    #[error("配对 I/O 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("配对消息格式错误")]
    Frame,
}

impl From<LanError> for PairError {
    fn from(e: LanError) -> Self {
        match e {
            LanError::Io(e) => PairError::Io(e),
            LanError::Auth
            | LanError::Frame
            | LanError::TooLarge
            | LanError::Busy
            | LanError::Incompatible { .. }
            | LanError::Unsupported
            | LanError::TextOff
            | LanError::FilesOff => PairError::Frame,
        }
    }
}

/// 配对成功后新设备拿到的东西：只有 DEK 与发码端设备号，不含任何存储凭据（§3.2）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairGrant {
    pub dek_b64: String,
    pub host_device: String,
}

impl std::fmt::Debug for PairGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairGrant")
            .field("dek_b64", &"<redacted>")
            .field("host_device", &self.host_device)
            .finish()
    }
}

/// 一个配对窗口的码。一次有效：配对成功或尝试用尽后，调用方丢弃它并关闭窗口。
#[derive(Debug)]
pub struct PairOffer {
    pub code: String,
    created: Instant,
}

impl PairOffer {
    pub fn new() -> Self {
        Self {
            code: new_code(),
            created: Instant::now(),
        }
    }

    /// 超过 [`CODE_TTL`]：调用方须关闭窗口，拒绝一切配对请求。
    pub fn expired(&self) -> bool {
        self.created.elapsed() >= CODE_TTL
    }
}

impl Default for PairOffer {
    fn default() -> Self {
        Self::new()
    }
}

/// 一个配对码的剩余尝试次数（初始 [`MAX_ATTEMPTS`]）。
#[derive(Debug)]
pub struct AttemptBudget {
    left: u8,
}

impl AttemptBudget {
    pub fn new() -> Self {
        Self { left: MAX_ATTEMPTS }
    }

    pub fn left(&self) -> u8 {
        self.left
    }

    /// 用尽：调用方须关闭配对窗口。
    pub fn exhausted(&self) -> bool {
        self.left == 0
    }

    fn spend(&mut self) {
        self.left = self.left.saturating_sub(1);
    }
}

impl Default for AttemptBudget {
    fn default() -> Self {
        Self::new()
    }
}

/// 6 位数字码，系统 CSPRNG 均匀取样。
pub fn new_code() -> String {
    // 4_294_000_000 是 10^6 的倍数：拒绝其上的值即无取模偏差。
    const LIMIT: u32 = 4_294_000_000;
    loop {
        let mut b = [0u8; 4];
        getrandom::getrandom(&mut b).expect("系统随机源不可用");
        let n = u32::from_le_bytes(b);
        if n < LIMIT {
            return format!("{:06}", n % 1_000_000);
        }
    }
}

struct Keys {
    confirm_join: [u8; 32],
    confirm_host: [u8; 32],
    seal: [u8; 32],
}

fn transcript(join_msg: &[u8], host_msg: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"windinput-pair v1");
    h.update(join_msg);
    h.update(host_msg);
    h.finalize().into()
}

fn derive(session: &[u8], transcript: &[u8; 32]) -> Keys {
    let hk = Hkdf::<Sha256>::new(Some(transcript), session);
    let expand = |info: &[u8]| {
        let mut k = [0u8; 32];
        hk.expand(info, &mut k).expect("32 字节在 HKDF 输出上限内");
        k
    };
    Keys {
        confirm_join: expand(b"windinput-pair confirm join"),
        confirm_host: expand(b"windinput-pair confirm host"),
        seal: expand(b"windinput-pair seal"),
    }
}

fn mac(key: &[u8; 32], transcript: &[u8; 32]) -> HmacSha256 {
    let mut m = <HmacSha256 as Mac>::new_from_slice(key).expect("HMAC 接受任意长度密钥");
    m.update(transcript);
    m
}

fn tag(key: &[u8; 32], transcript: &[u8; 32]) -> Vec<u8> {
    mac(key, transcript).finalize().into_bytes().to_vec()
}

/// 常量时间比对。
fn verify(key: &[u8; 32], transcript: &[u8; 32], got: &[u8]) -> bool {
    got.len() == TAG_LEN && mac(key, transcript).verify_slice(got).is_ok()
}

fn cipher(keys: &Keys) -> ChaCha20Poly1305 {
    ChaCha20Poly1305::new(Key::from_slice(&keys.seal))
}

/// seal 密钥每次配对新派生、只加密这一条，零 nonce 安全。
const NONCE: [u8; 12] = [0u8; 12];

fn start(code: &str) -> (Spake2<Ed25519Group>, Vec<u8>) {
    Spake2::<Ed25519Group>::start_symmetric(
        &Password::new(code.as_bytes()),
        &Identity::new(IDENTITY),
    )
}

/// 发码端：在一条连接上走完一次配对。
///
/// 发出的授权以 `dek_b64` 为 DEK、`assign.host_device` 为发码端设备号（`assign.dek_b64` 不用）。
/// 对端完成 PAKE 后的任何失败（错码、伪造或缺失确认标签、中途断开）都消耗一次
/// `attempts` 并返回 `BadCode`，对外不区分原因；`attempts` 已用尽时直接返回 `Exhausted`，
/// 不读不写。返回 `Ok` 即码已用掉，调用方关闭窗口。
pub fn host(
    stream: TcpStream,
    code: &str,
    dek_b64: &str,
    assign: &PairGrant,
    attempts: &mut AttemptBudget,
) -> Result<(), PairError> {
    host_gated(stream, code, dek_b64, assign, attempts, &|| true)
}

/// 同 [`host`]，另带窗口闸门 `open`：连接开始时与发出确认标签（及其后的授权）之前各查一次，
/// 关着就返回 `Closed`、不再写任何字节。握手跨过窗口到期时刻的连接因此拿不到 DEK。
pub fn host_gated<S: Read + Write>(
    mut stream: S,
    code: &str,
    dek_b64: &str,
    assign: &PairGrant,
    attempts: &mut AttemptBudget,
    open: &dyn Fn() -> bool,
) -> Result<(), PairError> {
    if attempts.exhausted() {
        return Err(PairError::Exhausted);
    }
    if !open() {
        return Err(PairError::Closed);
    }
    let join_msg = read_noise(&mut stream)?;
    if join_msg.len() != SPAKE_MSG {
        return Err(PairError::Frame);
    }
    let (spake, host_msg) = start(code);
    write_noise(&mut stream, &host_msg)?;

    // 对端已拿到我方 PAKE 消息：从这里起任何失败都算一次猜码。
    let confirmed = (|| {
        let session = spake.finish(&join_msg).ok()?;
        let t = transcript(&join_msg, &host_msg);
        let keys = derive(&session, &t);
        let got = read_noise(&mut stream).ok()?;
        verify(&keys.confirm_join, &t, &got).then_some((keys, t))
    })();
    let Some((keys, t)) = confirmed else {
        attempts.spend();
        return Err(PairError::BadCode);
    };

    if !open() {
        return Err(PairError::Closed);
    }
    let grant = PairGrant {
        dek_b64: dek_b64.to_string(),
        host_device: assign.host_device.clone(),
    };
    let plain = serde_json::to_vec(&grant).map_err(|_| PairError::Frame)?;
    if plain.len() > MAX_GRANT {
        return Err(PairError::Frame);
    }
    let sealed = cipher(&keys)
        .encrypt(
            Nonce::from_slice(&NONCE),
            Payload {
                msg: &plain,
                aad: &t,
            },
        )
        .map_err(|_| PairError::Frame)?;
    write_noise(&mut stream, &tag(&keys.confirm_host, &t))?;
    write_noise(&mut stream, &sealed)?;
    Ok(())
}

/// 加入端：用户输入的码连到发码端，成功则拿到 [`PairGrant`]。
///
/// 码错时发码端不发确认标签、直接断开，这里返回 `BadCode`。
pub fn join<S: Read + Write>(mut stream: S, code: &str) -> Result<PairGrant, PairError> {
    let (spake, join_msg) = start(code);
    write_noise(&mut stream, &join_msg)?;
    let host_msg = read_noise(&mut stream)?;
    if host_msg.len() != SPAKE_MSG {
        return Err(PairError::Frame);
    }
    let session = spake.finish(&host_msg).map_err(|_| PairError::Frame)?;
    let t = transcript(&join_msg, &host_msg);
    let keys = derive(&session, &t);
    write_noise(&mut stream, &tag(&keys.confirm_join, &t))?;

    let got = read_noise(&mut stream).map_err(|e| match e {
        // 发码端确认失败即断开：这正是错码的表现。
        LanError::Io(io)
            if matches!(
                io.kind(),
                ErrorKind::UnexpectedEof
                    | ErrorKind::ConnectionReset
                    | ErrorKind::ConnectionAborted
            ) =>
        {
            PairError::BadCode
        }
        e => e.into(),
    })?;
    if !verify(&keys.confirm_host, &t, &got) {
        return Err(PairError::BadCode);
    }
    let sealed = read_noise(&mut stream)?;
    let plain = cipher(&keys)
        .decrypt(
            Nonce::from_slice(&NONCE),
            Payload {
                msg: &sealed,
                aad: &t,
            },
        )
        .map_err(|_| PairError::Frame)?;
    serde_json::from_slice(&plain).map_err(|_| PairError::Frame)
}

#[cfg(test)]
#[path = "pair_tests.rs"]
mod tests;
