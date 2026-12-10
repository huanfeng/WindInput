//! 接收目录所在磁盘的剩余空间（互传收文件前检查，设计 docs/design/sync-transfer.md §4）。

use std::io;
use std::path::Path;

/// 收下一份文件后至少还要留出的空间：64 MB。
pub const SPACE_MARGIN: u64 = 64 << 20;

/// 剩余 `free` 字节时能否收下 `size` 字节：须 ≥ size + [`SPACE_MARGIN`]。
pub fn enough(free: u64, size: u64) -> bool {
    free >= size.saturating_add(SPACE_MARGIN)
}

/// `dir` 所在磁盘上当前用户可用的字节数。
#[cfg(unix)]
pub fn free_bytes(dir: &Path) -> io::Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(dir.as_os_str().as_bytes())
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    // SAFETY: c 是以 NUL 结尾的路径，st 由 statvfs 填写
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return Err(io::Error::last_os_error());
    }
    #[allow(clippy::unnecessary_cast)]
    Ok((st.f_bavail as u64).saturating_mul(st.f_frsize as u64))
}

/// `dir` 所在磁盘上当前用户可用的字节数（含配额限制）。
#[cfg(windows)]
pub fn free_bytes(dir: &Path) -> io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows::core::PCWSTR;
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut free = 0u64;
    // SAFETY: wide 以 NUL 结尾，free 是有效的输出指针
    unsafe { GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut free), None, None) }
        .map_err(|e| io::Error::other(e.to_string()))?;
    Ok(free)
}

#[cfg(test)]
#[path = "space_tests.rs"]
mod tests;
