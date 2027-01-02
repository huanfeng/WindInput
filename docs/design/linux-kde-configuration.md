# KDE Plasma 上使用 WindInput 的配置与排障

> 来源：2026-12-20 真机修复 KDE Wayland 全屏游戏（Dota2）候选词定位与候选窗缩放。
> 关联：`docs/design/linux-kde-input-method-v1.md`（v1 协议接入）、
> `docs/design/linux-port.md` §5g（Wayland 宿主行为）。

## 基础配置（与 README「已知限制」一致，此处只列 KDE 相关）

- 「系统设置 → 键盘 → 虚拟键盘」选「Fcitx 5」并重新登录：KWin 只把 input-method-v1
  交给它自己拉起的 Fcitx5。
- **不要**设 `QT_IM_MODULE` / `GTK_IM_MODULE`：设了的 Wayland 原生应用走 D-Bus 前端，
  候选窗落屏幕左上角。
- 多显示器 / HiDPI 屏（如 4K + 2K 混合）时注意下文的候选窗缩放一节。

## 全屏游戏（XWayland）候选词定位

KDE Wayland 会话里，全屏游戏（Dota2、CS2 等 SDL/Source 引擎游戏）以 XWayland 窗口
运行，候选窗走 `X11CandidatePanel`。两个已知问题及修复行为：

- **比赛内聊天框不上报 XIM 插入点**。Dota2 只在主菜单聊天时上报一次屏幕底部的旧坐标；
  比赛内完全不报。addon 现在对 `program == "dota2"` 且坐标为空的输入上下文，按活动窗口
  几何比例回退到比赛内聊天框（约窗口宽 34.7%、高 73.2% 处，行高 16px）。主菜单正常
  上报的坐标保持原样。
- **XIM 坐标按内部分辨率换算**。Dota2 的 XIM 坐标以 `video.txt` 里的内部渲染分辨率
  （`setting.defaultres` / `setting.defaultresheight`）为单位，addon 读取最新的
  `~/.local/share/Steam/userdata/<id>/570/local/cfg/video.txt` 与当前窗口尺寸比对，
  自动缩放（比例异常或恰好 1:1 时不缩放）。

这两条只对 `dota2` 生效，其他游戏不受影响；其他全屏游戏若也不上报插入点，属于游戏侧
未实现，目前没有兜底。

## 候选窗缩放（HiDPI 屏必读）

KDE 的 XWayland 屏**不继承合成器的缩放**：`RESOURCE_MANAGER` 里的 `Xft.dpi` 仍是 96，
而 Wayland 原生路径用输出的分数缩放。后果是 4K 物理屏上 X11 候选窗按 100% 光栅化，
候选字明显偏小（niri 会话的 XWayland 继承缩放，无此问题）。

修复方式：环境变量 `WIND_INPUT_HOST_SCALE` 强制候选窗光栅化倍数，取值如 `2`（4K 屏）、
`1.5`（2.5K 屏）。它优先于 `Xft.dpi` 与 `GDK_SCALE` 推导，只影响 X11 路径（Wayland
原生应用仍按输出缩放），Wayland 路径不受影响。

设置位置：fcitx5 启动环境。常用做法是写在 fcitx5 的启动脚本或
`~/.config/environment.d/*.conf`：

```ini
# ~/.config/environment.d/windinput-scale.conf
WIND_INPUT_HOST_SCALE=2
```

设置后重启 fcitx5（`killall fcitx5; fcitx5 -d`）生效。**重启 fcitx5 会断开已运行
XWayland 应用的 XIM 连接，游戏需要重启才能恢复输入。**

## 排障速查

| 症状 | 先查什么 | 定位手段 |
|---|---|---|
| 候选窗完全不出现 | fcitx5 是否在跑、输入法是否选中清风 | `fcitx5-diagnose`；addon 日志 |
| KDE 上候选窗落左上角 | 是否设了 `QT_IM_MODULE`/`GTK_IM_MODULE` | `busctl --user call org.fcitx.Fcitx5 /controller org.fcitx.Fcitx.Controller1 DebugInfo`，`frontend:dbus` 即中招 |
| 比赛内候选词钉在主菜单位置 | 版本是否含本次修复；`ic->program()` 是否为 `dota2` | addon 日志里「Dota2 空坐标回退」的 Debug 行 |
| 候选字偏小 | `WIND_INPUT_HOST_SCALE` 是否设置 | addon 启动日志「候选窗强制光栅化倍数」一行 |
| 改了 addon 不生效 | 加载的 .so 是不是刚装的这份 | addon 启动日志「WindInput addon 库 <路径>」；多份构建/多会话时先对这一行 |

addon 日志位置随发行版启动方式不同（systemd 捕获到 journal，手动启动在 stdout）；
自查时可以给 fcitx5 加 `FCITX_LOG_LEVEL=Debug`（或按发行版配置文件）打开 Debug 级别。
