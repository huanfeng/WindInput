//! 核心服务进程的自动拉起。
//!
//! IBus 前端只是薄壳：服务不在就什么都输入不了，而 Linux 上没人替我们保活
//! （systemd 用户单元需要用户自己启用）。连不上 `bridge.sock` 时由这里拉起一次。
//!
//! 重复拉起是安全的：服务自己持 flock 单例，后来者直接退出。唯一要防的是
//! 「服务起不来 → 每个按键都 fork 一次」，所以按 20s 节流。

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// 两次拉起尝试之间的最小间隔。
const MIN_INTERVAL: Duration = Duration::from_secs(20);

static LAST_ATTEMPT: Mutex<Option<Instant>> = Mutex::new(None);

/// 服务可执行文件：`WIND_INPUT_SERVICE` 环境变量优先，其次与前端同目录/兄弟目录、系统包、用户安装。
pub fn service_program_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("WIND_INPUT_SERVICE")
        && !p.is_empty()
    {
        let path = PathBuf::from(p);
        if path.is_file() {
            return Some(path);
        }
        tracing::warn!("WIND_INPUT_SERVICE 指向的文件不存在: {}", path.display());
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let mut candidates = vec![dir.join("wind_input")];
    if let Some(parent) = dir.parent() {
        candidates.push(parent.join("windinput/wind_input"));
    }
    candidates.push(PathBuf::from("/usr/lib/windinput/wind_input"));
    candidates.push(PathBuf::from("/usr/local/lib/windinput/wind_input"));
    if let Ok(home) = std::env::var("HOME") {
        candidates.push(PathBuf::from(home).join(".local/lib/windinput/wind_input"));
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// 连不上服务时尝试拉起；节流期内直接返回 `false`。返回是否成功 spawn。
pub fn ensure_service_started() -> bool {
    let now = Instant::now();
    {
        let mut last = LAST_ATTEMPT.lock().unwrap_or_else(|e| e.into_inner());
        if !should_launch(*last, now, MIN_INTERVAL) {
            return false;
        }
        *last = Some(now);
    }
    let Some(path) = service_program_path() else {
        tracing::warn!("连不上 core 服务，也找不到 wind_input 可执行文件");
        return false;
    };
    spawn_detached(&path)
}

fn should_launch(last: Option<Instant>, now: Instant, min_interval: Duration) -> bool {
    match last {
        None => true,
        Some(t) => now.saturating_duration_since(t) >= min_interval,
    }
}

/// 脱离 IBus 启动：新会话（setsid）、stdio 接 /dev/null、退出后由独立线程回收。
///
/// 不等待就绪：服务自己 bind socket，由 `connect_bridge` 短轮询等待。
fn spawn_detached(path: &std::path::Path) -> bool {
    let mut cmd = Command::new(path);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: pre_exec 里只调用 async-signal-safe 的 setsid。
    unsafe {
        use std::os::unix::process::CommandExt;
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    match cmd.spawn() {
        Ok(mut child) => {
            tracing::info!("已拉起 core 服务: {}", path.display());
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            true
        }
        Err(e) => {
            tracing::warn!("拉起 {} 失败: {e}", path.display());
            false
        }
    }
}

#[cfg(test)]
#[path = "launcher_tests.rs"]
mod tests;
