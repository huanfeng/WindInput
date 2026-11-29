# Windows on ARM（ARM64）包

ARM64 作为**单独的 `-arm64` 安装包 / 便携包**发布，不做 x64 + ARM64 通用包；升级检测不混用两个包。

## 包内文件

| 文件 | 内容 |
|---|---|
| `wind_tsf[_dev].dll` | ARM64X 纯转发器，InprocServer32 注册的就是它 |
| `wind_tsf_arm64[_dev].dll` | ARM64 实现 |
| `wind_tsf_x64[_dev].dll` | x64 实现（x64 宿主进程经转发器进入这里） |
| `wind_tsf_x86[_dev].dll` | x86 实现，WOW6432Node 注册，不经转发器 |
| 其余 exe / data | 全部 ARM64 原生（服务、扩展宿主、同步进程、设置端、便携启动器） |

构建：`ARCH=arm64 dev.sh d1`（经编译机 `dev.ps1 -Arch arm64`），产物落 `build[_dev]_arm64/`。
打包：`ARCH=arm64 dev.sh 8`（安装包）/ `9`（便携包），**未签名**，产物名：

- 安装包 `WindInput-Setup-<版本>-arm64.exe`（dev：`WindInputDev-Setup-<版本>-arm64.exe`）
- 便携包 `WindInput-Portable-<版本>-arm64.zip`
- 各带 `.sha256`；升级元数据片段 `latest-arm64.json`（dev：`latest-dev-arm64.json`，见下）

安装器 / 卸载器 stub 目前仍是 x64 构建（Win11 ARM 经仿真运行），注册用的 regsvr32 仍是系统原生的那份。

## 转发器的 DLL 搜索路径

转发导出（`DllGetClassObject = wind_tsf_arm64.DllGetClassObject`）由加载器按**标准搜索路径**解析实现 DLL。实测（Win11 ARM，
探针 `wind_tsf/tests/win/forwarder_load_probe.c`，探针与转发器不同目录、PATH 不含转发器目录）：

| 加载方式 | ARM64 宿主 | x64 宿主 |
|---|---|---|
| COM 激活（`CoGetClassObject`） | 成功 | 成功 |
| `regsvr32` | 成功 | — |
| `LoadLibraryEx(LOAD_WITH_ALTERED_SEARCH_PATH)` | 成功 | 成功 |
| `LoadLibraryEx(LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR \| SEARCH_SYSTEM32)` | 成功 | 成功 |
| 纯 `LoadLibrary` | `LoadLibrary` 成功但 `GetProcAddress` 为 NULL（err 127） | 同左 |

结论：**转发器本身没法加固**，真实的加载路径（TSF → COM、regsvr32）都不受影响；不经 COM 的直接加载必须用上表里成功的两种 flag。

没有在转发器里放代码的原因：x64 宿主（绝大多数）加载 ARM64X 时走的是 x64 视图，那一半是 ARM64EC 代码，经典 x64 进程
执行不了；而纯转发器无代码，所以任何宿主都能加载。尝试过含 stub 的转发器：x64 视图要补齐 ARM64EC 运行时
（`__chkstk_arm64ec` 与 `__os_arm64x_dispatch_*` 一族，需要 CRT 库路径），且 x64 视图在经典 x64 宿主里能否执行**未实测**。
收益只覆盖「非 COM 的直接加载」这条理论路径，不值得拿所有 x64 宿主的加载风险去换，故放弃。

## 便携包（wind-portable）

- 槽位：`layout::PortableConfig` 的 `tsf_dll`（注册入口，ARM64 包里是转发器）+ `tsf_dll_arm64` / `tsf_dll_x64`（只认转发器同目录，
  含 `_dev` 名）+ `tsf_dll_x86`。x64 / x86 包没有后两个槽位，行为不变。
- `system_deploy`：先复制实现 DLL、最后复制转发器，再对 System32 副本跑 `regsvr32`；x86 实现照旧进 SysWOW64 并用
  SysWOW64 的 `regsvr32`。注销时转发器反注册之后再删实现。计划逻辑在 `deploy_plan.rs`（有单测）。

## 安装器（wind-installer）

清单 `[ime].dll_companions`：随 `dll_x64` 一并部署、不单独注册的伴随 DLL。ARM64 包的 `dll_x64 = "wind_tsf.dll"`（转发器），
`dll_companions = ["wind_tsf_arm64.dll", "wind_tsf_x64.dll"]`，二者也列入 `acl_dlls`（授权 + 卸载时删安装目录副本）。

- 安装：`system_subdir` 非空时，伴随 DLL 先于转发器复制进系统目录并授权，任一缺失则不注册转发器；回执记 `SystemFileCopied`，排在
  `ComRegistered` 之前，卸载逆序回放时晚于反注册再删。升级时旧版伴随副本在反注册后清掉。
- `dev.ps1 -Arch arm64` 生成清单时只在 ARM64 包里写 `dll_companions`；x64 包清单不变。
- x64 包装到 ARM64 机器：现状放行，不修改（x64 实现 DLL 无法被原生 regsvr32 加载，这条路径未验证、也不保证可用）。
- ARM64 包装到 x64 机器：**没有拦截**（ARM64X 转发器在 x64 Windows 上加载不了），目前只靠分发约定（`-arm64` 文件名）。

## 升级元数据（latest.json）

x64 的字段**不变**（`exeUrl` / `sha256` / `size`），新增可选的 `exes` 映射，键是包架构，值结构同 Linux 的 `debs.<架构>`：

```json
{
  "version": "0.134.0", "tag": "v0.134.0", "channel": "stable",
  "exeUrl": "https://dl.windinput.com/WindInput-Setup-0.134.0.exe",
  "sha256": "…", "size": 48234496,
  "exes": {
    "arm64": {
      "url": "https://dl.windinput.com/WindInput-Setup-0.134.0-arm64.exe",
      "sha256": "…", "size": 47000000
    }
  },
  "releaseNotesUrl": "…", "publishedAt": "…"
}
```

`latest-dev.json` 同构。旧客户端不认识 `exes`，行为不变；没有 `exes` 的旧清单对新客户端等同「只有 x64 包」。
`dev.ps1 -Arch arm64 8` 产出的 `latest[-dev]-arm64.json` 只含 `version` / `channel` / `exes.arm64` 片段，由发布流程并入 x64 的清单，
**不得覆盖顶层的 x64 字段**。

### 客户端取包规则（wind-setting 实现，见 `wind-config` 的 `win_arch`）

两个量要分清：

- **原生架构**：`IsWow64Process2` 的 `nativeMachine`。ARM64 机器上的 x64 仿真进程也是 `ARM64`（`IsWow64Process` 与
  `cfg!(target_arch)` 都判不出）。
- **包架构**：运行中的设置端自己的编译架构（`cfg!(target_arch)`），即当前装的是哪个包。

| 原生架构 | 包架构 | 取包 |
|---|---|---|
| ARM64 | ARM64 | 只取 `exes.arm64`；缺失 = 本版没有 ARM64 包，视为无更新，**不退到 x64 包** |
| ARM64 | x64（仿真） | 有 `exes.arm64` 取之（迁到原生包），没有则取顶层 x64 |
| x64 / x86 | 任意 | 顶层 x64，不看 `exes` |
