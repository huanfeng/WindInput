//! 到核心服务的 IPC 客户端：请求/响应通道（`bridge.sock`）+ 推送通道（`bridge_push.sock`）。
//!
//! 两条硬约定：
//! 1. **异步命令必须带 `ASYNC_FLAG`**（`IpcHeader::new_async`）。服务端据此不回 ACK；
//!    漏了它 ACK 会留在连接里，被下一次请求误读成回包，从此帧序全错。
//! 2. 默认读超时 2s；连接探测与候选快照用更短的独立超时。服务端卡住时前端不能陪着
//!    卡死（IBus 主线程卡住 = 整个桌面打不出字）。
//!
//! 端点路径与 `wind-bridge/src/endpoint.rs` 逐条对齐。

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use wind_ipc::{
    ASYNC_FLAG, CMD_UIELEMENT_QUERY, IpcHeader, PROTOCOL_VERSION, VERSION_MASK, encode_header,
};

const CONNECT_TIMEOUT_MS: u64 = 2000;
pub const READ_TIMEOUT: Duration = Duration::from_secs(2);
const SERVICE_START_TIMEOUT: Duration = Duration::from_millis(500);
const SERVICE_RETRY_INTERVAL: Duration = Duration::from_millis(20);
const PROTOCOL_PROBE_TIMEOUT: Duration = Duration::from_millis(300);

/// 变体后缀：dev 树用 `Dev` / `_dev`，正式版为空。
///
/// 运行时环境变量 `WIND_VARIANT` 优先（`dev` 不区分大小写 → dev，其它非空值 → 正式），
/// 未设置时取编译期 `WIND_VARIANT_DEV`——与 C++ addon 的 `variantSuffix()` 同规则。
pub fn variant_suffix() -> &'static str {
    match std::env::var("WIND_VARIANT") {
        Ok(v) if !v.is_empty() => {
            if v.eq_ignore_ascii_case("dev") {
                "Dev"
            } else {
                ""
            }
        }
        _ => {
            if option_env!("WIND_VARIANT_DEV").is_some() {
                "Dev"
            } else {
                ""
            }
        }
    }
}

/// 运行时目录：`WIND_INPUT_RUNTIME_DIR` → `$XDG_RUNTIME_DIR/WindInput{Dev}` → `/tmp/wind_input{_dev}-<uid>`。
///
/// socket 是运行时状态：`.deb` 安装后由 systemd 用户单元提供 `XDG_RUNTIME_DIR`；
/// 没有会话目录时退到 `/tmp`，并与服务端用同一套命名（含 uid，防串用户）。
pub fn runtime_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("WIND_INPUT_RUNTIME_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    if let Some(rt) = std::env::var_os("XDG_RUNTIME_DIR")
        && !rt.is_empty()
    {
        return PathBuf::from(rt).join(format!("WindInput{}", variant_suffix()));
    }
    let pipe = if variant_suffix() == "Dev" {
        "_dev"
    } else {
        ""
    };
    PathBuf::from(format!("/tmp/wind_input{pipe}-{}", current_uid()))
}

/// 请求/响应 socket。
pub fn default_bridge_socket_path() -> PathBuf {
    runtime_dir().join("bridge.sock")
}

/// 下行推送 socket（服务端单写、前端只读）。
pub fn default_push_socket_path() -> PathBuf {
    runtime_dir().join("bridge_push.sock")
}

/// 连上 `bridge.sock`；连不上时先尝试拉起核心服务，再短轮询等待 socket 就绪。
pub fn connect_bridge() -> Result<UnixStream> {
    let path = default_bridge_socket_path();
    match try_connect(&path) {
        Ok(stream) => complete_connection(stream),
        Err(first) => {
            if !crate::launcher::ensure_service_started() {
                return Err(first).with_context(|| {
                    format!(
                        "连不上 wind_input 服务，且本次未执行拉起（{}）",
                        path.display()
                    )
                });
            }
            let stream = retry_connect(&path, SERVICE_START_TIMEOUT).with_context(|| {
                format!(
                    "拉起后仍连不上 wind_input 服务（{}）；首次错误：{first:#}",
                    path.display()
                )
            })?;
            complete_connection(stream)
        }
    }
}

/// 服务启动期间短轮询；一旦 socket 可连立即返回，不固定付满等待时间。
fn retry_connect(path: &std::path::Path, timeout: Duration) -> Result<UnixStream> {
    let started = Instant::now();
    loop {
        match try_connect(path) {
            Ok(stream) => return Ok(stream),
            Err(e) if started.elapsed() >= timeout => return Err(e),
            Err(_) => {}
        }
        let remaining = timeout.saturating_sub(started.elapsed());
        std::thread::sleep(SERVICE_RETRY_INTERVAL.min(remaining));
    }
}

fn try_connect(path: &std::path::Path) -> Result<UnixStream> {
    let stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(READ_TIMEOUT))?;
    stream.set_write_timeout(Some(Duration::from_millis(CONNECT_TIMEOUT_MS)))?;
    #[cfg(target_os = "linux")]
    {
        // 只有本用户的进程才可能是我们的服务；别把按键发给别人的监听者。
        let peer =
            peer_uid(&stream).ok_or_else(|| anyhow::anyhow!("取不到对端 uid（SO_PEERCRED）"))?;
        if peer != current_uid() {
            anyhow::bail!("对端 uid {peer} 不是本用户，拒绝连接");
        }
    }
    Ok(stream)
}

/// 建连后用既有候选查询交换协议版本，避免新增握手命令破坏旧核心兼容。
/// 响应在探测时消费，不会留下来污染下一次按键回包。
fn complete_connection(mut stream: UnixStream) -> Result<UnixStream> {
    stream.set_read_timeout(Some(PROTOCOL_PROBE_TIMEOUT))?;
    send_and_read(&mut stream, CMD_UIELEMENT_QUERY, &[])
        .context("核心协议版本探测失败；请确认 IBus 前端与核心来自兼容版本")?;
    stream.set_read_timeout(Some(READ_TIMEOUT))?;
    Ok(stream)
}

/// 主版本不同仍由 `decode_header` 拒绝；同主版本的次版本差异保留兼容，但明确告警。
fn warn_on_version_mismatch(raw_version: u16) {
    static MINOR_WARNED: AtomicBool = AtomicBool::new(false);
    static MAJOR_WARNED: AtomicBool = AtomicBool::new(false);
    let remote = raw_version & !ASYNC_FLAG;
    if remote == PROTOCOL_VERSION {
        return;
    }
    let major_mismatch = remote & VERSION_MASK != PROTOCOL_VERSION & VERSION_MASK;
    let warned = if major_mismatch {
        &MAJOR_WARNED
    } else {
        &MINOR_WARNED
    };
    if warned.swap(true, Ordering::Relaxed) {
        return;
    }
    if major_mismatch {
        tracing::warn!(
            "核心与 IBus 前端协议主版本不兼容：核心=0x{remote:04X}，前端=0x{PROTOCOL_VERSION:04X}，连接将断开；请让两端使用同一套发布包"
        );
    } else {
        tracing::warn!(
            "核心与 IBus 前端协议次版本不同：核心=0x{remote:04X}，前端=0x{PROTOCOL_VERSION:04X}，将尝试兼容；若无法输入，请让两端使用同一套发布包"
        );
    }
}

/// 写一帧：`IpcHeader`（8 字节 LE，异步命令带 `ASYNC_FLAG`）+ payload。
pub fn write_frame(
    stream: &mut UnixStream,
    command: u16,
    payload: &[u8],
    is_async: bool,
) -> Result<()> {
    let header = if is_async {
        IpcHeader::new_async(command, payload.len() as u32)
    } else {
        IpcHeader::new(command, payload.len() as u32)
    };
    stream.write_all(&encode_header(&header))?;
    if !payload.is_empty() {
        stream.write_all(payload)?;
    }
    Ok(())
}

/// 读下一帧：先 8 字节 header，再按 `header.length` 读 payload。
pub fn read_frame<R: Read>(stream: &mut R) -> Result<Vec<u8>> {
    let mut buf = [0u8; IpcHeader::SIZE];
    stream.read_exact(&mut buf)?;
    let raw_header = IpcHeader::from_bytes(&buf);
    warn_on_version_mismatch(raw_header.version);
    let header = wind_ipc::codec::decode_header(&buf)?;
    let mut frame = vec![0u8; IpcHeader::SIZE + header.length as usize];
    frame[..IpcHeader::SIZE].copy_from_slice(&buf);
    stream.read_exact(&mut frame[IpcHeader::SIZE..])?;
    Ok(frame)
}

/// 同步请求：写帧 + 读下一帧作为回包。只用于服务端一定会回包的命令。
pub fn send_and_read(stream: &mut UnixStream, command: u16, payload: &[u8]) -> Result<Vec<u8>> {
    write_frame(stream, command, payload, false)?;
    read_frame(stream)
}

/// 异步只写：命令标 `ASYNC_FLAG`，服务端不回 ACK，写了就返回。
pub fn send_async(stream: &mut UnixStream, command: u16, payload: &[u8]) -> Result<()> {
    write_frame(stream, command, payload, true)
}

/// 协议版本号（日志/诊断用）。
pub fn protocol_version() -> u16 {
    PROTOCOL_VERSION
}

fn current_uid() -> u32 {
    // SAFETY: getuid 无参数、不会失败。
    unsafe { libc::getuid() }
}

#[cfg(target_os = "linux")]
fn peer_uid(stream: &UnixStream) -> Option<u32> {
    use std::os::unix::io::AsRawFd;
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: fd 在 stream 存活期内有效，cred/len 指向本栈上大小匹配的缓冲。
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut cred as *mut libc::ucred as *mut libc::c_void,
            &mut len,
        )
    };
    (rc == 0 && len as usize == std::mem::size_of::<libc::ucred>()).then_some(cred.uid)
}

#[cfg(test)]
#[path = "service_client_tests.rs"]
mod tests;
