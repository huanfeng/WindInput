//! 下行推送监听：接收核心的 `settings.open` 扩展信封并拉起设置程序。
//!
//! IBus 引擎本身只走请求/响应 socket，核心的「打开设置」走 `bridge_push.sock`
//! 广播（见 `wind-bridge` 的 PushServer）。这里全局只起一个读线程，按帧安静忽略
//! 未知消息；设置程序路径与 Fcitx5 addon 保持同一优先级。

use std::fs::{File, OpenOptions};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Once;
use std::time::Duration;

use wind_ipc::codec::{decode_ext, decode_header};
use wind_ipc::protocol::{CMD_EXT, IpcHeader, ext_kind};

use crate::service_client::{default_push_socket_path, read_frame, runtime_dir};

static START: Once = Once::new();

/// 在当前进程内启动一次推送监听线程。
pub fn ensure_started() {
    START.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("wind-ibus-push".into())
            .spawn(run);
    });
}

fn run() {
    let mut logged_connect_failure = false;
    loop {
        let path = default_push_socket_path();
        match std::os::unix::net::UnixStream::connect(&path) {
            Ok(mut stream) => {
                logged_connect_failure = false;
                tracing::info!("connected to wind_input push socket");
                while let Ok(frame) = read_frame(&mut stream) {
                    handle_frame(&frame);
                }
                tracing::warn!("wind_input push socket disconnected; retrying");
            }
            Err(e) => {
                if !logged_connect_failure {
                    tracing::debug!("connect wind_input push socket failed: {e}");
                    logged_connect_failure = true;
                }
            }
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn handle_frame(frame: &[u8]) {
    let Some(header_bytes) = frame.get(..IpcHeader::SIZE) else {
        return;
    };
    let Ok(header) = decode_header(header_bytes) else {
        return;
    };
    if header.command != CMD_EXT {
        // 上屏 / 预编辑 / 候选页等业务帧：交给 D-Bus 侧执行（异步，不阻塞本线程）。
        crate::ibus_frontend::dispatch_push_frame(frame);
        return;
    }
    let Some((kind, body)) = decode_ext(&frame[IpcHeader::SIZE..]) else {
        return;
    };
    if kind != ext_kind::SETTINGS_OPEN {
        return;
    }
    let Some(args) = parse_settings_args(body) else {
        tracing::warn!("settings.open 参数解析失败，不启动设置程序");
        return;
    };
    launch_settings(&args);
}

/// 解析 `settings.open` 的 body：只取字符串数组 `args`，缺省等价于空参数。
fn parse_settings_args(body: &[u8]) -> Option<Vec<String>> {
    const MAX_ARGS: usize = 64;
    const MAX_ARG_BYTES: usize = 4096;

    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    let Some(args) = value.get("args") else {
        return Some(Vec::new());
    };
    let args = args.as_array()?;
    if args.len() > MAX_ARGS {
        return None;
    }
    let mut out = Vec::with_capacity(args.len());
    for arg in args {
        let s = arg.as_str()?;
        if s.len() > MAX_ARG_BYTES || s.contains('\0') {
            return None;
        }
        out.push(s.to_string());
    }
    Some(out)
}

/// 设置程序路径：环境变量覆盖 > 可执行文件同级/兄弟目录 > 系统安装路径 > 用户安装路径。
fn settings_program_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("WIND_INPUT_SETTING")
        && !p.is_empty()
    {
        let path = PathBuf::from(p);
        if path.is_file() {
            return Some(path);
        }
        tracing::warn!("WIND_INPUT_SETTING 指向的文件不存在: {}", path.display());
    }

    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let mut candidates = vec![dir.join("wind_setting")];
    if let Some(parent) = dir.parent() {
        candidates.push(parent.join("windinput/wind_setting"));
    }
    candidates.push(PathBuf::from("/usr/lib/windinput/wind_setting"));
    candidates.push(PathBuf::from("/usr/local/lib/windinput/wind_setting"));
    if let Ok(home) = std::env::var("HOME") {
        candidates.push(PathBuf::from(home).join(".local/lib/windinput/wind_setting"));
    }
    candidates.into_iter().find(|p| p.is_file())
}

fn launch_settings(args: &[String]) {
    let Some(path) = settings_program_path() else {
        tracing::warn!("收到 settings.open，但找不到 wind_setting");
        return;
    };
    let Some(launch_lock) = claim_launch_slot() else {
        // 同一次广播会到达多个 IBus 引擎进程，只让抢到锁的那个拉起设置。
        return;
    };

    let mut cmd = Command::new(&path);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    unsafe {
        use std::os::unix::process::CommandExt;
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    match cmd.spawn() {
        Ok(mut child) => {
            tracing::info!("settings.open: launched {}", path.display());
            // 设置程序退出后要回收，否则 IBus 前端会成为僵尸进程的父进程。
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(e) => tracing::warn!("settings.open: launch {} failed: {e}", path.display()),
    }

    // 广播到达各 IBus 进程的间隔是毫秒级；短持锁挡住同一事件的重复拉起。
    std::thread::spawn(move || {
        let _guard = launch_lock;
        std::thread::sleep(Duration::from_millis(1500));
    });
}

fn claim_launch_slot() -> Option<File> {
    let dir = runtime_dir();
    let _ = std::fs::create_dir_all(&dir);
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(dir.join("settings_launch.lock"))
        .ok()?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            return None;
        }
    }
    Some(file)
}

#[cfg(test)]
mod tests {
    use super::parse_settings_args;

    #[test]
    fn parses_settings_args() {
        assert_eq!(
            parse_settings_args(br#"{"args":["--page=dict","--schema=wubi86"]}"#),
            Some(vec!["--page=dict".into(), "--schema=wubi86".into()])
        );
    }

    #[test]
    fn missing_args_is_empty() {
        assert_eq!(parse_settings_args(b"{}"), Some(Vec::new()));
    }

    #[test]
    fn rejects_non_string_args() {
        assert_eq!(parse_settings_args(br#"{"args":["--page=dict",1]}"#), None);
        assert_eq!(parse_settings_args(br#"{"args":"--page=dict"}"#), None);
    }
}
