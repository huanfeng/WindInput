//! 接收目录：配置非空用配置，否则按平台默认（下载目录下的「清风接收」）。
//! Android 由 MediaStore 落 `Download/清风接收`，这里不给默认。

use std::path::PathBuf;

/// 下载目录下的子目录名。
pub const RECEIVE_SUBDIR: &str = "清风接收";

/// 平台默认接收目录；取不到下载目录时为 None。
pub fn default_receive_dir() -> Option<PathBuf> {
    downloads_dir().map(|d| d.join(RECEIVE_SUBDIR))
}

/// 配置（去首尾空白后）是绝对路径就用配置；空或相对路径视为无效，用默认。
pub fn resolve(configured: &str) -> Option<PathBuf> {
    configured_dir(configured).or_else(default_receive_dir)
}

/// 配置里有效的接收目录（去首尾空白后的绝对路径）；空或相对路径为 None。
pub fn configured_dir(configured: &str) -> Option<PathBuf> {
    let c = PathBuf::from(configured.trim());
    c.is_absolute().then_some(c)
}

#[cfg(windows)]
fn downloads_dir() -> Option<PathBuf> {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_Downloads, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    // SAFETY: 成功返回的 PWSTR 由系统分配，读出后用 CoTaskMemFree 释放。
    unsafe {
        let p =
            SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, HANDLE::default()).ok()?;
        let s = p.to_string();
        CoTaskMemFree(Some(p.0 as *const _));
        s.ok().filter(|s| !s.is_empty()).map(PathBuf::from)
    }
}

#[cfg(target_os = "macos")]
fn downloads_dir() -> Option<PathBuf> {
    home().map(|h| h.join("Downloads"))
}

#[cfg(target_os = "android")]
fn downloads_dir() -> Option<PathBuf> {
    None
}

/// 环境变量 `XDG_DOWNLOAD_DIR`，否则 `user-dirs.dirs`，再否则 `~/Downloads`。
#[cfg(all(unix, not(target_os = "macos"), not(target_os = "android")))]
fn downloads_dir() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("XDG_DOWNLOAD_DIR").map(PathBuf::from)
        && p.is_absolute()
    {
        return Some(p);
    }
    let home = home()?;
    let cfg = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".config"));
    std::fs::read_to_string(cfg.join("user-dirs.dirs"))
        .ok()
        .and_then(|t| parse_user_dirs(&t, &home))
        .or_else(|| Some(home.join("Downloads")))
}

#[cfg(all(unix, not(target_os = "android")))]
fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

/// 解析 `user-dirs.dirs` 里的 `XDG_DOWNLOAD_DIR="$HOME/..."` 或绝对路径；指向 `$HOME` 本身视为未设置。
#[cfg(all(unix, not(target_os = "macos"), not(target_os = "android")))]
fn parse_user_dirs(text: &str, home: &std::path::Path) -> Option<PathBuf> {
    let v = text.lines().find_map(|l| {
        let v = l.trim().strip_prefix("XDG_DOWNLOAD_DIR=")?;
        Some(v.trim().trim_matches('"'))
    })?;
    let p = match v.strip_prefix("$HOME") {
        Some(rest) => {
            let rest = rest.trim_start_matches('/');
            if rest.is_empty() {
                return None;
            }
            home.join(rest)
        }
        None if v.starts_with('/') => PathBuf::from(v),
        None => return None,
    };
    Some(p)
}

#[cfg(test)]
#[path = "dir_tests.rs"]
mod tests;
