//! Windows 包架构与原生架构：在线升级按它挑 x64 / ARM64 安装包（见 docs/design/windows-arm64.md）。
//!
//! 两个量必须分开：
//! - [`NativeArch`]：机器真实架构。ARM64 机器上的 x64 仿真进程也是 `Arm64`，
//!   `cfg!(target_arch)` 与 `IsWow64Process` 都判不出，只能问 `IsWow64Process2`。
//! - [`PkgArch`]：当前这份二进制自己的编译架构，即装的是哪个包。
//!
//! 取包规则是纯函数 [`pick_asset`]，网络与 JSON 解析留给调用方（wind-setting）。

/// 机器的真实（原生）CPU 架构。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeArch {
    X64,
    Arm64,
    /// 32 位 x86 与其余架构：只有 x64 包可用，按 x64 处理。
    Other,
}

/// 当前二进制所属的安装包架构。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PkgArch {
    X64,
    Arm64,
}

/// 升级元数据里该取哪一份安装包。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetPick {
    /// 顶层的 x64 字段（`exeUrl` / `sha256` / `size`）。
    X64,
    /// `exes.arm64`。
    Arm64,
    /// 元数据里没有适用于本机的包：视为无更新，不能退到别的架构。
    NoneForArch,
}

const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
const IMAGE_FILE_MACHINE_ARM64: u16 = 0xAA64;

/// `IsWow64Process2` 的 `nativeMachine` → [`NativeArch`]。
pub fn native_arch_from_machine(machine: u16) -> NativeArch {
    match machine {
        IMAGE_FILE_MACHINE_AMD64 => NativeArch::X64,
        IMAGE_FILE_MACHINE_ARM64 => NativeArch::Arm64,
        _ => NativeArch::Other,
    }
}

/// 当前二进制的包架构（编译期决定）。
pub fn running_pkg_arch() -> PkgArch {
    if cfg!(target_arch = "aarch64") {
        PkgArch::Arm64
    } else {
        PkgArch::X64
    }
}

/// 机器的原生架构。
///
/// Windows 上问 `IsWow64Process2`（ARM64 机器上的 x64 仿真进程也返回 `Arm64`）；
/// 取不到（Win10 1709 之前）时按本进程的编译架构兜底。非 Windows 平台恒按编译架构。
pub fn detect_native_arch() -> NativeArch {
    #[cfg(windows)]
    if let Some(m) = native_machine() {
        return native_arch_from_machine(m);
    }
    match running_pkg_arch() {
        PkgArch::Arm64 => NativeArch::Arm64,
        PkgArch::X64 => NativeArch::X64,
    }
}

#[cfg(windows)]
fn native_machine() -> Option<u16> {
    use std::ffi::c_void;

    type IsWow64Process2Fn = unsafe extern "system" fn(*mut c_void, *mut u16, *mut u16) -> i32;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn GetModuleHandleW(name: *const u16) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    }
    let kernel32: Vec<u16> = "kernel32.dll\0".encode_utf16().collect();
    // SAFETY: 参数均为以 NUL 结尾的有效字符串；kernel32 恒已加载，无需释放句柄。
    let proc = unsafe {
        let module = GetModuleHandleW(kernel32.as_ptr());
        if module.is_null() {
            return None;
        }
        // 运行时解析：IsWow64Process2 自 Win10 1709 才有，静态导入会让旧系统直接拒绝启动。
        GetProcAddress(module, c"IsWow64Process2".as_ptr().cast())
    };
    if proc.is_null() {
        return None;
    }
    // SAFETY: 该符号的签名即 IsWow64Process2Fn。
    let is_wow64_process2: IsWow64Process2Fn = unsafe { std::mem::transmute(proc) };
    let (mut process, mut native) = (0u16, 0u16);
    // SAFETY: 两个出参指向栈上有效的 u16；GetCurrentProcess 返回伪句柄，无需关闭。
    let ok = unsafe { is_wow64_process2(GetCurrentProcess(), &mut process, &mut native) };
    (ok != 0 && native != 0).then_some(native)
}

/// 按本机原生架构、本包架构与元数据里有无 ARM64 包挑安装包。
///
/// ARM64 包只升级到 ARM64 包；x64 仿真在 ARM64 机器上时，有 ARM64 包就迁过去，没有则继续 x64；
/// 其余机器一律 x64 包，不看 `exes`。
pub fn pick_asset(native: NativeArch, pkg: PkgArch, has_arm64_asset: bool) -> AssetPick {
    match (native, pkg) {
        (NativeArch::Arm64, PkgArch::Arm64) => {
            if has_arm64_asset {
                AssetPick::Arm64
            } else {
                AssetPick::NoneForArch
            }
        }
        (NativeArch::Arm64, PkgArch::X64) if has_arm64_asset => AssetPick::Arm64,
        _ => AssetPick::X64,
    }
}

impl PkgArch {
    /// 关于 / 升级页展示用的短名。
    pub fn label(self) -> &'static str {
        match self {
            PkgArch::X64 => "x64",
            PkgArch::Arm64 => "ARM64",
        }
    }
}

#[cfg(test)]
#[path = "win_arch_tests.rs"]
mod tests;
