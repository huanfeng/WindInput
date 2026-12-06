//! 本机主机名（不引入新依赖）：Windows 读 `COMPUTERNAME`，Unix 调 `gethostname`。

#[cfg(target_os = "android")]
const FALLBACK: &str = "Android 设备";
#[cfg(target_env = "ohos")]
const FALLBACK: &str = "鸿蒙设备";
#[cfg(not(any(target_os = "android", target_env = "ohos")))]
const FALLBACK: &str = "未命名设备";

pub fn host_name() -> String {
    real_host_name().unwrap_or_else(|| FALLBACK.into())
}

/// 取得到的真实主机名；取不到（含安卓）为 None。
pub fn real_host_name() -> Option<String> {
    raw()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

#[cfg(windows)]
fn raw() -> Option<String> {
    std::env::var("COMPUTERNAME").ok()
}

// Android / 鸿蒙的 gethostname 恒为 localhost，没有意义：宿主经 `DeviceHint` 传入设备名与型号。
#[cfg(any(target_os = "android", target_env = "ohos"))]
fn raw() -> Option<String> {
    None
}

#[cfg(all(unix, not(any(target_os = "android", target_env = "ohos"))))]
fn raw() -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: 缓冲区有效且长度如实传入；失败返回非 0。
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
    if rc != 0 {
        return None;
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    Some(String::from_utf8_lossy(&buf[..end]).into_owned())
}

#[cfg(not(any(windows, unix)))]
fn raw() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn host_name_is_never_empty() {
        assert!(!super::host_name().is_empty());
    }
}
