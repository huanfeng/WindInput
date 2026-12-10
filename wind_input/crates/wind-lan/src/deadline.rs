//! 带总时限的套接字读写：每次读写前把超时设为「单次上限」与「距总时限的剩余」中较小者。
//!
//! 只设单次读超时挡不住慢吐字节：对端每 4.9 秒给一个字节，`read_exact` 就能被拖上几分钟。
//! 握手、配对这类有界交互一律包一层，过了总时限即 `TimedOut`。

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

pub struct DeadlineStream {
    s: TcpStream,
    end: Instant,
    io: Duration,
}

impl DeadlineStream {
    /// 从现在起 `total` 内必须完成全部读写；单次读写至多等 `io`。
    pub fn new(s: TcpStream, total: Duration, io: Duration) -> Self {
        Self {
            s,
            end: Instant::now() + total,
            io,
        }
    }

    pub fn get_ref(&self) -> &TcpStream {
        &self.s
    }

    pub fn into_inner(self) -> TcpStream {
        self.s
    }

    fn left(&self) -> io::Result<Duration> {
        let left = self.end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(left.min(self.io))
    }
}

impl Read for DeadlineStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.s.set_read_timeout(Some(self.left()?))?;
        match self.s.read(buf) {
            // 各平台超时报的种类不一（WouldBlock / TimedOut），统一成 TimedOut
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Err(io::ErrorKind::TimedOut.into()),
            r => r,
        }
    }
}

impl Write for DeadlineStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.s.set_write_timeout(Some(self.left()?))?;
        match self.s.write(buf) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Err(io::ErrorKind::TimedOut.into()),
            r => r,
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.s.flush()
    }
}

/// 借用版：给已有的套接字临时套上总时限（[`crate::SecureChannel::set_deadline`] 用）。
pub(crate) struct DeadlineRef<'a> {
    pub(crate) s: &'a mut TcpStream,
    pub(crate) end: Instant,
    pub(crate) io: Duration,
}

impl DeadlineRef<'_> {
    fn left(&self) -> io::Result<Duration> {
        let left = self.end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(left.min(self.io))
    }
}

impl Read for DeadlineRef<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.s.set_read_timeout(Some(self.left()?))?;
        match self.s.read(buf) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Err(io::ErrorKind::TimedOut.into()),
            r => r,
        }
    }
}

impl Write for DeadlineRef<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.s.set_write_timeout(Some(self.left()?))?;
        match self.s.write(buf) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Err(io::ErrorKind::TimedOut.into()),
            r => r,
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.s.flush()
    }
}

#[cfg(test)]
#[path = "deadline_tests.rs"]
mod tests;
