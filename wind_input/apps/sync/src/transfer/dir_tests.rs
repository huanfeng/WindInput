use super::*;

#[cfg(unix)]
#[test]
fn resolve_prefers_configured() {
    assert_eq!(resolve("/x"), Some(PathBuf::from("/x")));
    assert_eq!(resolve("  /x  "), Some(PathBuf::from("/x")));
}

#[cfg(windows)]
#[test]
fn resolve_prefers_configured() {
    assert_eq!(resolve(r"C:\x"), Some(PathBuf::from(r"C:\x")));
}

#[test]
fn resolve_empty_or_relative_falls_back_to_default() {
    assert_eq!(resolve(""), default_receive_dir());
    assert_eq!(resolve("   "), default_receive_dir());
    assert_eq!(resolve("rel"), resolve(""));
    assert_eq!(resolve("a/b"), resolve(""));
}

#[cfg(not(target_os = "android"))]
#[test]
fn default_dir_ends_with_sub() {
    if let Some(p) = default_receive_dir() {
        assert_eq!(p.file_name().unwrap(), RECEIVE_SUBDIR);
        assert!(p.is_absolute(), "{p:?}");
    }
}

#[cfg(all(unix, not(target_os = "macos"), not(target_os = "android")))]
#[test]
fn xdg_user_dirs_parse() {
    let home = std::path::Path::new("/home/u");
    let text = "# comment\nXDG_DESKTOP_DIR=\"$HOME/Desktop\"\nXDG_DOWNLOAD_DIR=\"$HOME/下载\"\n";
    assert_eq!(
        parse_user_dirs(text, home),
        Some(PathBuf::from("/home/u/下载"))
    );
    let abs = "XDG_DOWNLOAD_DIR=\"/data/dl\"\n";
    assert_eq!(parse_user_dirs(abs, home), Some(PathBuf::from("/data/dl")));
    // 相对路径与缺项都不认
    assert_eq!(parse_user_dirs("XDG_DOWNLOAD_DIR=\"dl\"\n", home), None);
    assert_eq!(parse_user_dirs("XDG_DESKTOP_DIR=\"$HOME/D\"\n", home), None);
    // 指向 $HOME 本身的视为未设置（xdg 约定）
    assert_eq!(parse_user_dirs("XDG_DOWNLOAD_DIR=\"$HOME/\"\n", home), None);
}

#[test]
fn configured_dir_only_takes_absolute() {
    assert_eq!(configured_dir(""), None);
    assert_eq!(configured_dir("rel"), None);
    let abs = std::env::temp_dir();
    assert_eq!(configured_dir(&abs.to_string_lossy()), Some(abs));
}
