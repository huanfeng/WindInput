//! 命令短语 `ime.reload()` 的成败判定（#501）：配置已成功重载却提示「配置读取失败」。
//!
//! `Coordinator::reload_user_config` 返回的是「是否失败」，调用处曾按「是否成功」取反。
//! 要真读盘，用户目录经 `WIND_DATADIR_CONF` 重定向；一个进程只能重定向一次，故单开测试二进制。

use wind_config::Config;
use wind_coordinator::Coordinator;

#[test]
fn ime_reload_reports_success_and_applies_config() {
    // 目录名带 pid：并行跑测试时固定名会互删夹具。
    let tmp = std::env::temp_dir().join(format!("wind_ime_reload-{}", std::process::id()));
    let root = tmp.join("install");
    let user = tmp.join("UserData");
    let conf = tmp.join("datadir.conf");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(root.join("data")).unwrap();
    std::fs::create_dir_all(&user).unwrap();
    std::fs::write(&conf, user.to_string_lossy().as_bytes()).unwrap();

    // SAFETY: 本文件仅此一个测试，env 在任何 OnceLock 初始化之前设置，无并发读者。
    unsafe {
        std::env::set_var("WIND_DATADIR_CONF", &conf);
        std::env::set_var("WIND_INSTALL_ROOT", &root);
    }
    assert_eq!(
        Config::user_config_dir(),
        Some(user.clone()),
        "前置条件：用户目录须已重定向，否则本测试会读写真实用户配置"
    );

    let c = Coordinator::new_headless(Config::load(Config::data_dir().as_deref()).unwrap(), None);
    // 默认是开；改文件后重载，既要不报错，也要真的生效。
    assert!(c.debug_password_suppress().0, "默认应开");
    std::fs::write(
        user.join("config.toml"),
        "[input]\npassword_force_english = false\n",
    )
    .unwrap();
    c.debug_ime_reload().expect("重载成功不该报错");
    assert!(!c.debug_password_suppress().0, "重载后新值应生效");

    drop(c);
    let _ = std::fs::remove_dir_all(&tmp);
}
