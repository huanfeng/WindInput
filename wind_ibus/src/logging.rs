//! 日志初始化。
//!
//! IBus 引擎进程的 stdout/stderr 由 ibus-daemon 接管（落到 daemon 自己的日志里），
//! 所以直接写 stderr 即可；级别用 `RUST_LOG` 覆盖，默认 info（本 crate 的 debug）。

use tracing_subscriber::EnvFilter;

/// 安装全局 tracing subscriber（重复调用无副作用）。
pub fn init() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,wind_ibus=debug"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_target(false)
        .try_init();
}
