use super::unix_endpoint_dir;

#[test]
fn macos_ignores_xdg_runtime_dir() {
    // 用户在 shell 里设了也不看：launchd 拉起的服务没有这个变量，两头必须算出同一处。
    assert_eq!(unix_endpoint_dir(Some("/var/run/me"), true), "/tmp");
    assert_eq!(unix_endpoint_dir(None, true), "/tmp");
}

#[test]
fn linux_uses_xdg_runtime_dir_unless_empty() {
    assert_eq!(
        unix_endpoint_dir(Some("/run/user/1000"), false),
        "/run/user/1000"
    );
    assert_eq!(unix_endpoint_dir(None, false), "/tmp");
    assert_eq!(unix_endpoint_dir(Some(""), false), "/tmp");
}
