# deepin / UOS 应用商店上架

商店包（`com.windinput.ime`）是通用 `.deb` 的**重排版本**，不重新编译；二进制与通用包完全相同。

## 产出与上传

- CI：`linux-build.yml` 的 `build` 任务在通用包核对通过后，对**正式版**（`x.y.z`）追加「打商店包并核对」，
  产物为 artifact `store-linux-<arch>`（保留 30 天，不进 `dist-*`，不挂 GitHub Release）。
- 本机：`scripts/linux/package-store-deb.sh [通用 deb]`，再 `scripts/linux/verify-store-deb.sh <商店 deb>`。
  不给通用 deb 时取 `dist/linux` 里最新的 amd64 包，arm64 用 `DEB_ARCH=arm64`；商店包的架构以源 deb 为准。
- 架构：amd64 与 arm64（deepin 的 aarch64）各一份，CI 矩阵里两个架构各自重排、各自核对，商店后台分别上传。
- 上传：人工从 Actions 下载 artifact，到开发者后台「应用分发」→「添加新应用 / 提交新版本」上传。商店没有 API。
- 更新时**包名不能变**（`com.windinput.ime`），否则已装用户无法覆盖升级。

## 与通用包的差异

| 项 | 通用包 | 商店包 |
|---|---|---|
| 包名 / 版本 | `windinput` / `0.136.0` | `com.windinput.ime` / `0.136.0.0`（四段纯数字，与 `info` 一致） |
| 安装根 | `/usr/lib/windinput` | `/opt/apps/<appid>/files`（`/usr/lib/windinput` 为包内符号链接） |
| maintainer 脚本 | 有 postinst / postrm | **无**（审核规范不允许） |
| 桌面入口 | 设置 + 导入两个 | 只有 `<appid>.desktop`，导入类 MimeType 并入，Exec 用 `%U` |
| 图标 | `windinput`，含 22/64 | 以 appid 命名，只留 16/24/32/48/128/256 |
| mime / doc | `/usr/share/{mime,doc}` | `entries/{mime,doc}`（商店映射） |
| GNOME 扩展 | 有 | 无（deepin 不用） |
| 应用内更新 | 取通用 `.deb` | 有，但只取**商店包**（`storeDebs`，见下节） |

## 应用内更新

商店审核对更新方式不严，所以商店版保留设置程序的在线升级，但**升级装上去的必须是商店包**：
通用包 `windinput` 与商店包 `com.windinput.ime` 互斥（`Conflicts` / `Replaces`），装错会把商店那份换掉，
布局（`/opt/apps/...`）也跟着变。

- 发布：商店包在 CI 里另存一份改名的 `WindInput-<版本>-linux-store-<arch>.deb`（+ `.sha256`），与上传商店后台的
  `com.windinput.ime_<版本>.0_<arch>.deb` **逐字节相同**，进 `dist-linux-store-<arch>`，随 Release 挂出，
  再由 `release-published.yml` 同步到 R2。只有正式版有（beta 没有商店包）。
- 元数据：`latest-linux.json` 在 `debs` 旁新增 `storeDebs.<amd64|arm64>`（`{url, sha256, size}`）；两个架构齐全才写。
  文档站的 `windinput.com/latest-linux.json` 由 `WindInputDocs/scripts/sync_release_notes.py` 按同口径生成。
- 设置程序：exe 在 `/opt/apps/` 下即商店版（`update::store_managed`），升级只读 `storeDebs`，
  下载、sha256 校验、`pkexec apt-get install` 与通用包同一条通路；`com.windinput.ime` 同名覆盖安装，包名不变。
- 这一版没有 `storeDebs`（商店包构建失败、或旧元数据）时，商店版视为「没有更新」，**不会**退到 `debs`。
- 升级后行为同「已知取舍」：没有 postinst，旧服务进程继续跑到重启 Fcitx5；设置程序装完会提示 `fcitx5 -rd`。

## 仍在商店白名单之外的路径（需官方认可）

`verify-store-deb.sh` 每次都会列出，搜狗输入法的商店包同样如此：

- `/usr/lib/<multiarch>/fcitx5/libwindinput.so`：Fcitx5 只扫描这个目录（包内符号链接指向 `files/lib/`）。
- `/usr/lib/windinput`：addon 编译进去的服务 / 设置程序路径（包内符号链接）。
- `/usr/share/fcitx5/{addon,inputmethod}/windinput.conf`：Fcitx5 只读这里，`entries` 没有对应映射。
- `/usr/share/X11/xkb/symbols/windinput`：Deepin 把输入法条目当键盘布局名，缺它会让 Chromium / Electron 启动崩溃。

## 已知取舍

- **升级不会结束旧服务进程**：没有 postinst，升级后旧 `wind_input` 继续跑到注销或重启 fcitx5（商店更新与在线升级都一样）。
- **数据目录沿用 `$XDG_*_HOME/WindInput`**，没有改成 `$XDG_*_HOME/<appid>`：改名会让现有用户的词库与配置失联，
  且服务 / 设置 / addon 三处共用该路径。规范只要求不直接写 `$HOME`，这一点满足。
- **permissions**：`trayicon`、`clipboard` 为 true，其余 false；`autostart` 为 false（自启由 fcitx5 负责，不是本程序）。
- 只做 amd64 / arm64；商店还支持 loongarch64 / mips64el / sw_64，暂无构建。
