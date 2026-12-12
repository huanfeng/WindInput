//! `launcher.rs` 的节流与路径解析测试。
//!
//! 节流是「服务起不来时每个按键 fork 一次」的唯一防线；路径解析错了则服务永远拉不起来。

use super::*;
use std::time::Duration;

#[test]
fn first_attempt_always_launches() {
    assert!(should_launch(None, Instant::now(), MIN_INTERVAL));
}

#[test]
fn throttled_within_interval() {
    let now = Instant::now();
    assert!(!should_launch(
        Some(now),
        now + Duration::from_secs(5),
        MIN_INTERVAL
    ));
    assert!(should_launch(
        Some(now),
        now + Duration::from_secs(20),
        MIN_INTERVAL
    ));
}

#[test]
fn spawn_failure_is_not_reported_as_started() {
    // 不存在的服务路径必须返回 false；否则调用方会白等一轮启动轮询。
    let missing =
        std::env::temp_dir().join(format!("wind_ibus_missing_service_{}", std::process::id()));
    assert!(!spawn_detached(&missing));
}

/// 环境变量用例合成一个函数跑：同进程内并行改同一个变量会互相踩。
#[test]
fn env_override_precedence() {
    let dir = std::env::temp_dir().join(format!("wind_ibus_launcher_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fake = dir.join("wind_input");
    std::fs::write(&fake, b"").unwrap();

    let key = "WIND_INPUT_SERVICE";
    let old = std::env::var_os(key);
    // SAFETY: 本用例是唯一读写该变量的测试。
    unsafe { std::env::set_var(key, &fake) };
    assert_eq!(service_program_path().as_deref(), Some(fake.as_path()));

    // 指到不存在的文件：只许回落到候选列表，不许 panic。
    unsafe { std::env::set_var(key, "/nonexistent/wind_input") };
    let _ = service_program_path();

    match old {
        Some(v) => unsafe { std::env::set_var(key, v) },
        None => unsafe { std::env::remove_var(key) },
    }
    let _ = std::fs::remove_dir_all(&dir);
}
