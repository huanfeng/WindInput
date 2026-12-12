//! WindInput 的 IBus 前端（librush）。
//!
//! 本 crate 只负责「IBus ↔ 核心服务」的协议桥接，方案逻辑、候选排序、
//! 词库、数据同步全部在 core 里。
//!
//! 主循环见 [`engine::WindIbusEngine`]；核心推送（上屏 / 打开设置）在
//! [`push_listener`]。

pub mod protocol;
pub mod response;

#[cfg(unix)]
pub mod launcher;
#[cfg(unix)]
pub mod service_client;

#[cfg(all(feature = "ibus-engine", unix))]
pub mod candidates;
#[cfg(all(feature = "ibus-engine", unix))]
pub mod context;
#[cfg(all(feature = "ibus-engine", unix))]
pub mod engine;
#[cfg(all(feature = "ibus-engine", unix))]
pub mod engine_iface;
#[cfg(all(feature = "ibus-engine", unix))]
pub mod factory;
#[cfg(all(feature = "ibus-engine", unix))]
pub mod ibus_frontend;
#[cfg(all(feature = "ibus-engine", unix))]
pub mod keymap;
#[cfg(all(feature = "ibus-engine", unix))]
pub mod logging;
#[cfg(all(feature = "ibus-engine", unix))]
pub mod property;
#[cfg(all(feature = "ibus-engine", unix))]
pub mod push_listener;

/// 本 crate 的版本号（打包脚本与日志用）。
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
