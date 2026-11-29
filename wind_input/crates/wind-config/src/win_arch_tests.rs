use super::*;

/// ARM64 机器上的 x64 仿真进程必须判为 ARM64：`IsWow64Process2` 给的 nativeMachine 才是真相。
#[test]
fn machine_codes_map_to_native_arch() {
    assert_eq!(native_arch_from_machine(0xAA64), NativeArch::Arm64);
    assert_eq!(native_arch_from_machine(0x8664), NativeArch::X64);
    assert_eq!(native_arch_from_machine(0x014c), NativeArch::Other);
    assert_eq!(native_arch_from_machine(0), NativeArch::Other);
}

/// ARM64 包只升级到 ARM64 包：元数据没有 ARM64 资产时不能退到 x64 包（那是降级架构）。
#[test]
fn arm64_package_never_falls_back_to_x64() {
    use NativeArch::*;
    assert_eq!(pick_asset(Arm64, PkgArch::Arm64, true), AssetPick::Arm64);
    assert_eq!(
        pick_asset(Arm64, PkgArch::Arm64, false),
        AssetPick::NoneForArch
    );
}

/// ARM64 机器上装着 x64 包：有 ARM64 资产就迁到原生包，没有则 x64 行为不变。
#[test]
fn x64_package_on_arm64_machine_migrates_when_possible() {
    assert_eq!(
        pick_asset(NativeArch::Arm64, PkgArch::X64, true),
        AssetPick::Arm64
    );
    assert_eq!(
        pick_asset(NativeArch::Arm64, PkgArch::X64, false),
        AssetPick::X64
    );
}

/// x64 / x86 机器不看 exes：新旧清单取到的都是顶层 x64 字段。
#[test]
fn non_arm_machines_always_take_x64_asset() {
    for native in [NativeArch::X64, NativeArch::Other] {
        for has in [false, true] {
            assert_eq!(pick_asset(native, PkgArch::X64, has), AssetPick::X64);
        }
    }
}

#[test]
fn package_arch_labels() {
    assert_eq!(PkgArch::X64.label(), "x64");
    assert_eq!(PkgArch::Arm64.label(), "ARM64");
}

/// 编译架构与包架构一致（本机 CI 为 x64 或 aarch64 Linux/mac 均成立）。
#[test]
fn running_pkg_arch_follows_target_arch() {
    let want = if cfg!(target_arch = "aarch64") {
        PkgArch::Arm64
    } else {
        PkgArch::X64
    };
    assert_eq!(running_pkg_arch(), want);
}
