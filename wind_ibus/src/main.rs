//! `windinput-ibus` 的可执行入口。
//!
//! 起 tokio 运行时（librush 的 D-Bus 调用是 async 的，且引擎方法里用
//! `block_in_place` 把同步 UDS 桥接回 async），然后注册引擎并常驻。
//! 由 IBus component XML 的 `<exec>` 拉起，不需要任何命令行参数。

#[cfg(all(feature = "ibus-engine", unix))]
fn main() -> anyhow::Result<()> {
    wind_ibus::logging::init();
    tracing::info!("windinput-ibus {}", wind_ibus::version());

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    rt.block_on(wind_ibus::ibus_frontend::run())
}

#[cfg(not(all(feature = "ibus-engine", unix)))]
fn main() {
    eprintln!("windinput-ibus 需要 ibus-engine feature，且只支持 unix");
    std::process::exit(1);
}
