# wind_ibus — IBus 前端

清风输入法的 IBus 前端。负责 D-Bus 引擎接入、按键转发、候选窗与宿主编辑操作；
方案逻辑、候选排序、词库和用户数据全部由 `wind_input` 核心服务负责。

本 crate 复用 librush 的 IBus 类型、`LookupTable` 和按键类型；Factory / Engine 的
D-Bus 接口由本 crate 自行注册，以支持多实例。

## 架构

```text
IBus daemon
    │ CreateEngine / 按键 / 焦点事件（D-Bus）
    ▼
factory.rs → engine_iface.rs → engine.rs
                                  │ UnixStream — bridge.sock
                                  ▼
                           wind_input 服务
                                  │ UnixStream — bridge_push.sock
                                  ▼
push_listener.rs → ibus_frontend.rs（顺序队列）→ 当前活跃引擎
```

主要模块：

| 模块 | 职责 |
|---|---|
| `protocol.rs` / `response.rs` | 上行载荷编码、下行响应解析 |
| `service_client.rs` / `launcher.rs` | 连接、协议探测、超时与服务拉起 |
| `factory.rs` / `engine_iface.rs` | 多实例工厂与 IBus D-Bus 接口 |
| `engine.rs` | 按键处理、候选查询和宿主编辑操作 |
| `ibus_frontend.rs` / `push_listener.rs` | 推送路由、共享显示状态与设置程序启动 |
| `candidates.rs` / `property.rs` | IBus 候选表与顶栏中英状态属性 |

## 多实例与推送状态

- 每次 `CreateEngine` 分配递增 id，并注册到 `/org/freedesktop/IBus/Engine/N`。
- 每个实例使用独立 client token，避免不同输入上下文共用引擎状态。
- `focus_in` / `focus_in_id` 将推送目标切换到当前实例；这与核心服务向活跃上下文推送的语义一致。
- 按键路径与推送路径共享同一个 `EngineContext`，重复预编辑更新和重复隐藏会被去重。
- 推送帧由单一队列顺序处理，候选页只走同步查询，不在推送通道重复处理。

## 宿主上下文

- `ActiveSurroundingText` 已启用，daemon 会在焦点变化时请求周边文本；光标前字符用于核心的
  `prev_char` 判定。有选区、光标越界或非 BMP 尾字符时按未知处理。
- 提交、删除和光标移动后会使旧 surrounding text 失效，等待宿主的新快照，避免污染下一键。
- `FocusInId` 的 GTK 客户端名可提取应用名，例如 `gtk3-im:firefox`；Qt、XIM 和
  `gnome-shell` 代理类型不冒充具体应用。
- 密码与 PIN 输入目的（purpose 8 / 9）映射到核心的密码 scope；已聚焦时 content type
  变化会立即重报，不需要重新聚焦。
- 本端不伪造输入序列字符，`seq_char = 0` 让核心使用自己的上屏记录。

## 连接、版本与超时

- 桥接 socket 位于运行时目录；连接前校验对端 UID，只接受同用户服务。
- 连接失败时尝试拉起核心服务；实际拉起后每 20ms 轮询 socket，就绪即返回，最长 500ms。
- 未执行或未成功拉起服务时立即返回错误，不为每次按键固定等待。
- 首次连接复用 `CMD_UIELEMENT_QUERY` 交换协议版本，不要求旧核心支持新的握手命令。
- 协议主版本不同会拒绝连接；主版本相同、次版本不同会继续尝试兼容并输出 warning。
- 默认同步读超时为 2s；连接探测和候选快照查询使用独立的 300ms 读超时。
- 请求失败会丢弃当前连接，下次按键时重新连接。

## 异步回包约定

核心服务对以下命令**不会回包**：

- `CMD_IME_ACTIVATED` / `CMD_IME_DEACTIVATED`
- `CMD_COMPOSITION_TERMINATED`
- `CMD_FOCUS_GAINED` / `CMD_FOCUS_LOST`
- `CMD_TOGGLE_MODE` / `CMD_MODE_NOTIFY`

前端必须用 `service_client::send_async` 只写不等（帧头带 `ASYNC_FLAG`）；
对等待回包的命令继续用 `send_and_read`。如果把异步命令也同步等待，宿主 1500ms
超时会导致切换或退格卡顿。

## 候选与宿主编辑操作

- 候选与注释通过同步快照查询取得；旧核心不认识带注释查询时，自动回退到无注释查询。
- 核心实际分页与 IBus 候选表统一以 16 条为上限，避免两套分页跳过中间候选。
- `ReplaceBackward` 和 `DeletePair` 通过 `DeleteSurroundingText` 删除宿主文本。
- `MoveCursor` 与 `CommitTextWithCursor` 通过成对的 Left / Right 方向键事件移动光标。
- 光标移动和删除次数均有上限，异常载荷不会放大成大量宿主操作。

## 设置程序启动

`Ctrl+Shift+]` 触发核心的 `settings.open` 扩展（`CMD_EXT`，
`ext_kind::SETTINGS_OPEN`）。前端 `push_listener` 独立线程读取 `bridge_push.sock`，
用 `flock` 去重并通过 `setsid` 拉起设置程序。

设置程序路径按以下优先级解析：

1. 环境变量 `WIND_INPUT_SETTING`（文件存在才生效，否则 warning 后继续往下）
2. 可执行文件同级的 `wind_setting`
3. `../windinput/wind_setting`（便携布局）
4. `/usr/lib/windinput/wind_setting`（系统包）
5. `/usr/local/lib/windinput/wind_setting`
6. `$HOME/.local/lib/windinput/wind_setting`（用户级安装）

## 本地开发

先启动核心服务：

```bash
cd ../wind_input
cargo run --release --bin wind_input --features linux-host
```

再在另一个终端启动 IBus 前端：

```bash
cd ../wind_ibus
cargo run --release
```

本 crate 有独立的 release profile：启用 fat LTO、单 codegen 单元、符号剥离和
`panic = "abort"`。这些配置不会从 `wind_input` workspace 自动继承。

## 用户级安装

```bash
./scripts/install-user.sh
```

默认安装到 `$HOME/.local`，也可用 `--prefix` 指定其他前缀。用户级安装不需要 sudo。
脚本会安装：

- 二进制：`$PREFIX/lib/ibus/windinput-ibus`
- component XML：`$PREFIX/share/ibus/component/windinput.xml`

脚本只安装前端；核心服务（`wind_input`）需另行安装，或按上一节的「本地开发」自行构建。
XML 中的 `<exec>` 会替换为实际安装路径。安装后重启 IBus 或重新登录生效。

## 验证

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

模块单元测试放在同目录的 `*_tests.rs`，由 `#[cfg(test)]` 引入；正常 release 构建
不会编译这些测试文件。

## 系统包

本工程只包含前端源码与用户级安装脚本，仓库内不含 deb / rpm / 商店打包链路；
系统包由发行方按各自的发布流程另行打包。

## 已知限制

- IBus 面板每页最多 16 条（宿主硬限制）。前端连上核心后按此上限声明页长，核心按 `min(ui.candidate.per_page, 16)` 分页，配置大于 16 时候选也不会丢失；仅当核心不认识该声明（旧版核心）时，才只显示每页前 16 条、其余翻不到。
- 周边文本与 content type 依赖宿主能力；宿主不提供时，相关智能标点与密码框策略无法恢复。
- GTK 客户端通常能提供应用名；Qt、XIM 与 GNOME Wayland 代理路径可能仍只能按未知应用处理。
- 窗口类名仍为空，依赖窗口类名的精细兼容规则不能在 IBus 下完整复现。
