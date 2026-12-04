## 下载

| 版本 | 适用场景 |
| --- | --- |
| Windows 安装版 `.exe` | **推荐**。向导式安装、自动配置输入法。ARM 设备（骁龙等）请选文件名带 `-arm64` 的专用包，与 x64 包不通用 |
| Windows 便携版 `.zip` | 免安装，解压即用，适合放 U 盘或绿色使用；同样分 x64 与 `-arm64` 两个包 |
| macOS 安装包 `.pkg` | 通用二进制，Apple 芯片与 Intel 机型通用 |
| Linux 安装包 `.deb` | Ubuntu 22.04+ / Deepin 25 等 Debian 系的 Fcitx5 输入法；`linux-amd64`（Intel/AMD）与 `linux-arm64`（ARM）各一个 |
| Linux 安装包 `.rpm`（实验性） | Fedora / openSUSE；`linux-x86_64` 与 `linux-aarch64` 各一个 |

每个安装包都附带同名 `.sha256` 校验文件，可用于核对下载完整性。

> 🌏 **国内网络**建议从 **[官网下载页](https://windinput.com/download)** 经 CDN 获取同一版本，速度更稳。
>
> 📦 **包管理器**（仅正式版）：Windows 可用 `winget install WindInput.WindInput`，或 Scoop（`scoop bucket add huanfeng https://github.com/huanfeng/scoop-bucket` 后 `scoop install windinput-np`）。
>
> ⚠️ **Windows**：安装时若 Windows 安全中心（SmartScreen）拦截，点「更多信息」→「仍要运行」即可继续。SmartScreen 要看下载量积累起来的信誉，新版本发布初期仍可能被拦。**升级安装后请重启电脑**，否则已启动的程序里仍是旧版组件，可能出现不生效或候选窗异常。
>
> ⚠️ **macOS**：本版本未经 Apple 公证，双击安装包会提示「无法验证开发者」。请改用 **右键 →「打开」→「打开」**，或在终端执行 `sudo installer -pkg <安装包路径> -target /`；安装包、设置程序、后台服务各会被拦一次，到「系统设置 → 隐私与安全性」逐个放行。装完后到「系统设置 → 键盘 → 文本输入 → 输入法 → 编辑 → +」里添加「清风输入法」，并在「隐私与安全性 → 辅助功能」授权，否则标点配对、按键合成等功能不生效。详见 [macOS 版文档](https://windinput.com/docs/reference/macos)。
>
> ⚠️ **Linux**：先 `sudo apt install ./<下载的 .deb 文件>`（rpm 用 `sudo dnf install ./<文件>`），**注销并重新登录**后，在 Fcitx5 配置的输入法列表里添加「清风输入法」（系统输入法框架须为 Fcitx5；升级只需 `fcitx5 -rd`）。支持 **X11** 与 **Wayland** 会话；GNOME 的 Wayland 会话要启用随包的 GNOME 扩展、KDE 的 Wayland 会话要在「虚拟键盘」里选 Fcitx 5，详见 [Linux 版文档](https://windinput.com/docs/reference/linux)。Arch 系可用社区维护的 AUR 包 `fcitx5-windinput-bin`（第三方维护，非官方发布）。
