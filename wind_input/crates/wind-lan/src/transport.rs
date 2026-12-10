//! Noise PSK 加密通道（`Noise_NNpsk0_25519_ChaChaPoly_SHA256`）。
//!
//! PSK 为 `lan` 子密钥：PSK 不同的一方在第一条握手消息上即解密失败（`LanError::Auth`），
//! 拿不到对端设备号，更收不到任何消息。两条握手消息的载荷各带发送方的自我介绍（都已被
//! PSK 派生的密钥加密）。载荷是 JSON 自我介绍（[`Hello`]：设备号、协议版本、能力令牌），握手完成后
//! 双方各自判定版本是否兼容（不兼容即 `LanError::Incompatible`，两端对称）。
//!
//! 线上每条 Noise 消息 = `u16 BE 长度` + 密文（≤ 65535 字节）。一帧明文（见 [`crate::frame`]）
//! 按 [`MAX_CHUNK`] 切片逐片加密，接收方按首片里的帧长度重组。

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use snow::{Builder, HandshakeState, TransportState};
use wind_sync::crypto::LanPsk;

use crate::LanError;
use crate::deadline::DeadlineRef;
use crate::frame::{self, Msg};
use crate::proto::Hello;

const PATTERN: &str = "Noise_NNpsk0_25519_ChaChaPoly_SHA256";
/// 单条 Noise 消息（密文）上限。
pub(crate) const MAX_NOISE: usize = 65535;
/// ChaChaPoly 认证标签长度。
const TAG: usize = 16;
/// 单片明文上限。
const MAX_CHUNK: usize = MAX_NOISE - TAG;
/// 设备号上限（字节）。
const MAX_DEV: usize = 256;

/// 已认证的加密通道。阻塞 I/O，内部不设超时：调用方须在传入前给套接字设好读写超时；
/// `send`/`recv` 任一出错后通道状态不再可信，丢弃整个通道、重新握手。
pub struct SecureChannel {
    stream: TcpStream,
    noise: TransportState,
    peer: Hello,
    /// 总时限与单次读写上限（[`Self::set_deadline`]）；没设时只靠套接字自己的超时。
    deadline: Option<(Instant, Duration)>,
}

impl std::fmt::Debug for SecureChannel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecureChannel")
            .field("peer", &self.peer.dev)
            .finish_non_exhaustive()
    }
}

fn noise_err(e: snow::Error) -> LanError {
    match e {
        snow::Error::Decrypt => LanError::Auth,
        _ => LanError::Frame,
    }
}

fn builder(psk: &LanPsk) -> Builder<'_> {
    Builder::new(PATTERN.parse().expect("固定的 Noise 模式串")).psk(0, psk.expose())
}

fn check_dev(dev: &[u8]) -> Result<String, LanError> {
    if dev.is_empty() || dev.len() > MAX_DEV {
        return Err(LanError::Frame);
    }
    String::from_utf8(dev.to_vec()).map_err(|_| LanError::Frame)
}

pub(crate) fn read_noise<R: Read>(r: &mut R) -> Result<Vec<u8>, LanError> {
    let mut len = [0u8; 2];
    r.read_exact(&mut len)?;
    let n = u16::from_be_bytes(len) as usize;
    if n == 0 {
        return Err(LanError::Frame);
    }
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf)?;
    Ok(buf)
}

pub(crate) fn write_noise<W: Write>(w: &mut W, msg: &[u8]) -> Result<(), LanError> {
    debug_assert!(msg.len() <= MAX_NOISE);
    let mut out = Vec::with_capacity(2 + msg.len());
    out.extend_from_slice(&(msg.len() as u16).to_be_bytes());
    out.extend_from_slice(msg);
    w.write_all(&out)?;
    Ok(())
}

fn send_hs<W: Write>(
    stream: &mut W,
    hs: &mut HandshakeState,
    payload: &[u8],
) -> Result<(), LanError> {
    let mut buf = vec![0u8; MAX_NOISE];
    let n = hs.write_message(payload, &mut buf).map_err(noise_err)?;
    write_noise(stream, &buf[..n])
}

fn recv_hs<R: Read>(stream: &mut R, hs: &mut HandshakeState) -> Result<Hello, LanError> {
    let msg = read_noise(stream)?;
    let mut buf = vec![0u8; msg.len()];
    let n = hs.read_message(&msg, &mut buf).map_err(noise_err)?;
    let hello = Hello::decode(&buf[..n])?;
    check_dev(hello.dev.as_bytes())?;
    Ok(hello)
}

impl SecureChannel {
    /// 发起端握手。
    /// `local` 可直接传设备号（`&str`，用本机当前版本与全部能力）或完整的 [`Hello`]。
    pub fn connect(
        stream: TcpStream,
        psk: &LanPsk,
        local: impl Into<Hello>,
    ) -> Result<Self, LanError> {
        let local = local.into();
        let payload = local.encode()?;
        Self::connect_payload(stream, psk, &local, &payload)
    }

    /// 同 [`Self::connect`]，握手载荷由调用方给定（测试用：伪造旧版或未来版本的对端）。
    pub(crate) fn connect_payload(
        mut stream: TcpStream,
        psk: &LanPsk,
        local: &Hello,
        payload: &[u8],
    ) -> Result<Self, LanError> {
        check_dev(local.dev.as_bytes())?;
        let mut hs = builder(psk).build_initiator().map_err(noise_err)?;
        send_hs(&mut stream, &mut hs, payload)?;
        let peer = recv_hs(&mut stream, &mut hs)?;
        let noise = hs.into_transport_mode().map_err(noise_err)?;
        local.check_compat(&peer)?;
        Ok(Self {
            stream,
            noise,
            peer,
            deadline: None,
        })
    }

    /// 发起端握手，握手与之后的全部收发都须在 `end` 前完成（单次读写至多等 `io`）：
    /// 对端在握手阶段慢吐字节或不应答也拖不过 `end`（见 [`Self::set_deadline`]）。
    pub fn connect_within(
        mut stream: TcpStream,
        psk: &LanPsk,
        local: impl Into<Hello>,
        end: Instant,
        io: Duration,
    ) -> Result<Self, LanError> {
        let local = local.into();
        check_dev(local.dev.as_bytes())?;
        let mut hs = builder(psk).build_initiator().map_err(noise_err)?;
        let peer = {
            let mut d = DeadlineRef {
                s: &mut stream,
                end,
                io,
            };
            send_hs(&mut d, &mut hs, &local.encode()?)?;
            recv_hs(&mut d, &mut hs)?
        };
        let noise = hs.into_transport_mode().map_err(noise_err)?;
        local.check_compat(&peer)?;
        Ok(Self {
            stream,
            noise,
            peer,
            deadline: Some((end, io)),
        })
    }

    /// 响应端握手。
    pub fn accept(
        stream: TcpStream,
        psk: &LanPsk,
        local: impl Into<Hello>,
    ) -> Result<Self, LanError> {
        let local = local.into();
        let payload = local.encode()?;
        Self::accept_payload(stream, psk, &local, &payload)
    }

    /// 同 [`Self::accept`]，握手载荷由调用方给定（测试用）。
    pub(crate) fn accept_payload(
        mut stream: TcpStream,
        psk: &LanPsk,
        local: &Hello,
        payload: &[u8],
    ) -> Result<Self, LanError> {
        check_dev(local.dev.as_bytes())?;
        let mut hs = builder(psk).build_responder().map_err(noise_err)?;
        let peer = recv_hs(&mut stream, &mut hs)?;
        send_hs(&mut stream, &mut hs, payload)?;
        let noise = hs.into_transport_mode().map_err(noise_err)?;
        local.check_compat(&peer)?;
        Ok(Self {
            stream,
            noise,
            peer,
            deadline: None,
        })
    }

    /// 对端设备号：由持有同一把 PSK 的一方自报，只说明它在同一互通圈内，
    /// 不能当作设备的唯一身份（同圈任何设备都能报任意设备号）。
    pub fn peer_dev(&self) -> &str {
        &self.peer.dev
    }

    /// 对端握手时的自我介绍（版本与能力；缺省项已按基线补齐）。
    pub fn peer_hello(&self) -> &Hello {
        &self.peer
    }

    /// 之后的全部收发须在 `end` 前完成，单次读写至多等 `io`：只设单次超时挡不住慢吐字节
    /// （对端每次都赶在超时前给一个字节，`read_exact` 就能被拖到任意长）。过了即 `TimedOut`。
    pub fn set_deadline(&mut self, end: Instant, io: Duration) {
        self.deadline = Some((end, io));
    }

    pub fn send(&mut self, m: &Msg) -> Result<(), LanError> {
        let plain = frame::encode(m)?;
        self.write_plain(&plain)
    }

    /// 发已编码好的整帧明文（含长度头；见 [`frame::raw_frame`]）。只供兼容夹具伪造本版本不会发的消息。
    #[doc(hidden)]
    pub fn send_raw_frame(&mut self, frame: &[u8]) -> Result<(), LanError> {
        self.write_plain(frame)
    }

    pub fn recv(&mut self) -> Result<Msg, LanError> {
        let first = self.read_chunk()?;
        let header = first.first_chunk::<4>().ok_or(LanError::Frame)?;
        let need = 4 + frame::body_len(*header)?;
        if first.len() > need {
            return Err(LanError::Frame);
        }
        let mut buf = Vec::with_capacity(need);
        buf.extend_from_slice(&first);
        while buf.len() < need {
            let chunk = self.read_chunk()?;
            if buf.len() + chunk.len() > need {
                return Err(LanError::Frame);
            }
            buf.extend_from_slice(&chunk);
        }
        frame::decode_body(&buf[4..])
    }

    /// 把一段明文按片加密写出（一帧一调用，片边界与帧对齐）。
    fn write_plain(&mut self, plain: &[u8]) -> Result<(), LanError> {
        let mut buf = vec![0u8; MAX_NOISE];
        for chunk in plain.chunks(MAX_CHUNK) {
            let n = self
                .noise
                .write_message(chunk, &mut buf)
                .map_err(noise_err)?;
            match self.deadline {
                Some((end, io)) => write_noise(
                    &mut DeadlineRef {
                        s: &mut self.stream,
                        end,
                        io,
                    },
                    &buf[..n],
                )?,
                None => write_noise(&mut self.stream, &buf[..n])?,
            }
        }
        Ok(())
    }

    fn read_chunk(&mut self) -> Result<Vec<u8>, LanError> {
        let msg = match self.deadline {
            Some((end, io)) => read_noise(&mut DeadlineRef {
                s: &mut self.stream,
                end,
                io,
            })?,
            None => read_noise(&mut self.stream)?,
        };
        let mut out = vec![0u8; msg.len()];
        let n = self.noise.read_message(&msg, &mut out).map_err(noise_err)?;
        // 发送端从不发空片；放行会让对端无限喂空片而不推进。
        if n == 0 {
            return Err(LanError::Frame);
        }
        out.truncate(n);
        Ok(out)
    }
}

#[cfg(test)]
#[path = "transport_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "compat_tests.rs"]
mod compat_tests;
