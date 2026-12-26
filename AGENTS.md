# AGENTS.md — WindInput 协作约定

> 给在本仓工作的 AI/人类协作者。Rust 核心在 `wind_input/`（cargo workspace）。

## 仓库地图

本仓含三大组件，另有若干独立仓库与本仓协同（相对路径以本仓根为基准）：

| 位置 | 内容 | 文档 |
|---|---|---|
| `wind_input/` | Rust 核心服务（cargo workspace：19 个 crate + `apps/service`） | 本文档 + crate 级 AGENTS.md |
| `wind_tsf/` | C++17 TSF DLL：Windows 输入法接口层，经 Named Pipe 与 Rust 服务通信 | [AGENTS.md](wind_tsf/AGENTS.md) |
| `wind_macos/` | macOS IMKit `.app`（与 `wind_tsf/` 对位，开发中） | [AGENTS.md](wind_macos/AGENTS.md) |
| `flake.nix` + `wind_linux/nix/` | Linux 端 Nix 打包（服务 + Fcitx5 addon + 设置程序 + 词库数据；addon 由 `wind_linux/` 构建） | [AGENTS.md](wind_linux/nix/AGENTS.md) |
| `../wind-setting` | 设置 UI（**独立仓库**，经 JSON-RPC 与核心通信）；改设置界面去那边 | — |
| `../WindInputExtensions` | 官方扩展程序（按键音等，**独立仓库**）与扩展协议说明；依赖本仓的 `wind-hook` | — |
| `../wind-portable` | 绿色版启动器（独立仓库，不存在时构建脚本自动跳过） | — |
| `../WindInput-Go` | Go 旧版源码（只读参考；docs 旧文档里的 `../WindInput` 指的是它） | — |

## Crate 索引

> workspace 共 20 个 crate（均在 `wind_input/crates/`）。复杂 crate 已配 crate 级 `AGENTS.md`，改动前先读对应文档；新增/重构 crate 时参照同结构补文档。

| Crate | 职责 | crate 文档 |
|---|---|---|
| `wind-coordinator` | 输入法“大脑”：按键路由、状态机、候选与模式切换的中央协调器 | [AGENTS.md](wind_input/crates/wind-coordinator/AGENTS.md) |
| `wind-engine` | Schema 驱动的引擎工厂：拼音/码表/混输/英文四类引擎的构建、切换与候选分发 | [AGENTS.md](wind_input/crates/wind-engine/AGENTS.md) |
| `wind-ui` | 所有浮层窗口（候选窗/工具栏/菜单/状态泡/Toast/Tooltip）的渲染与鼠标交互 | [AGENTS.md](wind_input/crates/wind-ui/AGENTS.md) |
| `wind-ui-types` | 表现层协议（纯数据）：`UiCommand`/`UiEvent` 及载荷，协调器 ↔ 任意前端（桌面/macOS/Android）共用 | [AGENTS.md](wind_input/crates/wind-ui-types/AGENTS.md) |
| `wind-scene` | 浮层渲染的平台无关部分（View 盒模型、图片缓存、异形皮肤、文字公共类型与 `TextBackend`），自 wind-ui 抽出、原路径 `pub use`；不依赖 wind-config，为设置端预览 / 主题编辑器（wasm）共用铺路 | [AGENTS.md](wind_input/crates/wind-scene/AGENTS.md) |
| `wind-scene-wasm` | 主题编辑器的候选窗预览：wind-scene 编成 wasm（wasm-bindgen），文字回调浏览器 Canvas、内置主题编进产物；只准依赖 wind-scene / wind-theme / wind-ui-types；构建 `scripts/build-scene-wasm.sh`，检查 `dev.sh wk` | [AGENTS.md](wind_input/crates/wind-scene-wasm/AGENTS.md) |
| `wind-cmdbar` | 命令直通车：短语解析 → AST 求值 → 动作执行（纯逻辑） | [AGENTS.md](wind_input/crates/wind-cmdbar/AGENTS.md) |
| `wind-dict` | 多层复合词典引擎：DictLayer/CompositeDict 查询 + wdat mmap 二进制词库 | [AGENTS.md](wind_input/crates/wind-dict/AGENTS.md) |
| `wind-store` | 用户数据门面：用户词与学到的数据（临时词 / 草稿 / 词频 / 联想历史）委托 `wind-userdata`，真源都是 `<userdata>/data/<schema>/` 下的文本；短语 / Shadow / 覆盖表 / 补全 / 统计也在 `data/`（P5：复制用户目录即带走全部数据）；redb 只供迁移读；三个 Store 层也在这里 | [AGENTS.md](wind_input/crates/wind-store/AGENTS.md) |
| `wind-userdata` | 用户数据引擎（快照 + 按设备日志 + 增量表）+ 运行时领域 API `Runtime`；经 `wind-store` 门面接入（P1b）；设计见 docs/design/user-data-storage-redesign.md |
| `wind-wdict` | wdict（`.wdict.yaml`）交换格式读写与词条文本转义；原 `wind-store::wdict`，`wind-store` 原路径 re-export | [AGENTS.md](wind_input/crates/wind-wdict/AGENTS.md) | [AGENTS.md](wind_input/crates/wind-userdata/AGENTS.md) |
| `wind-rpc` | core ↔ 设置端 JSON-RPC IPC 双通道（ctrl 请求-响应 + events 广播） | [AGENTS.md](wind_input/crates/wind-rpc/AGENTS.md) |
| `wind-config` | 配置系统：TOML 三层合并、字段注册表 SSOT、热键编译、变体探测、运行时状态 | [AGENTS.md](wind_input/crates/wind-config/AGENTS.md) |
| `wind-theme` | 加载并求值 v3 主题，输出调色板 + 盒模型树供 wind-ui 渲染 | [AGENTS.md](wind_input/crates/wind-theme/AGENTS.md) |
| `wind-bridge` | Named Pipe 服务器 + Push 管道，桥接 Rust 服务与 C++ TSF DLL | [AGENTS.md](wind_input/crates/wind-bridge/AGENTS.md) |
| `wind-ipc` | IPC 协议定义与编解码（TSF 二进制协议 + JSON-RPC） | — |
| `wind-hook` | 扩展程序通道（纯逻辑）：协议消息与帧、授权档位、扩展清单与选项校验；宿主进程在 `apps/extension_host`（产物 `wind_input_ext`），设计见 docs/design/extension-hook-channel.md | — |
| `wind-sync` | 数据同步纯逻辑（加密、清单、裁决、合并；feature `net` 为 WebDAV/S3 后端）；进程外壳在 `apps/sync`（包 `wind_sync_host`，产物 `wind_input_sync`，带变体后缀），协议在 `wind-sync-ipc`，设计见 docs/design/data-sync.md | — |
| `wind-sync-ipc` | 同步进程与 core 的管道协议（帧、`Hello` / `Command` / `Status`，含冲突副本路径与 `joined`）；不含机密落盘 | — |
| `wind-supervise` | 子进程监护共享逻辑（拉起、收尸、退避重启、熔断、随父进程生死、stderr 日志轮转），扩展宿主与同步进程共用 | — |
| `wind-keys` | 键名/VK 映射、导航键分类（纯逻辑）+ 按键注入（平台层）；**VK 常量 SSOT** | — |
| `wind-candidate` | 候选词数据类型、排序与过滤 | — |
| `wind-phrase` | 短语系统：静态/动态模板展开 + cmdbar 双路径 | — |
| `wind-transfer` | 导入导出/备份还原底座：Bundle（manifest + zip）聚合打包与 Merge 合并策略（编解码在 wind-store）；方案包 `.wpkg` 与主题包 `.wtheme` 的格式定义都在这里 | — |
| `wind-quick-input` | 快捷输入的内置候选来源（纯逻辑）：`quick_input.calc` 算式（含幂 `^`）/ `.date` 日期年月 / `.number` 数字金额；另定义 `.repeat`（重复上屏，由协调器实现）的成员 id。开关与优先级 = `mix_modes.members` 的有无与顺序 | — |
| `wind-reverse` | 候选反查：五笔编码/拆字/拼音读音（悬停 tooltip） | — |
| `wind-aux-code` | 辅助码过滤：拼音后追加字形辅助码，按字形裁减候选字词（**出厂关闭**，`schema.pinyin.aux_code.enabled`） | [AGENTS.md](wind_input/crates/wind-aux-code/AGENTS.md) |
| `wind-punct` | 标点转换纯逻辑（中英标点/全半角/数字后智能） | — |
| `wind-transform` | 文本变换：标点、全角、自动配对、简繁 | — |

`—` = 暂无独立 `AGENTS.md`（多为纯逻辑/工具 crate，职责单一，看 `src/lib.rs` 顶部模块注释即可）。

**新功能动手前**先按 [docs/architecture/feature-placement-guide.md](docs/architecture/feature-placement-guide.md)
判定落点（属于哪些流程阶段、挂哪个槽位、要同步哪些平行路径），并遵守其中的「输入流程零读盘」规则（§6）。

核心输入链路（词库 → 五类引擎 → 候选后处理）的**现状架构文档**见
[docs/architecture/engine-candidate-pipeline.md](docs/architecture/engine-candidate-pipeline.md)
（含混输拼音否决、顶码/满码一致性、各模式流程对比）；改引擎/候选逻辑时同步更新该文档。
凡改动让用户能感知到候选的有无、先后、条数或上屏时机变化，同一分支里在
[docs/architecture/candidate-behavior-changelog.md](docs/architecture/candidate-behavior-changelog.md)
加一条（前后对比、触发条件、回退配置、钉住的测试）——用户反馈「以前不是这样」时靠它追查。

## 平台分层策略——平台/系统依赖放哪

Android 复用（进程内直调 headless coordinator）落地后，「平台代码放哪」是立约级问题。
新写任何 `cfg(windows)` / `cfg(target_os = …)` / 平台 crate 依赖之前，按下表定归属：

| 你要加的东西 | 归属 | 先例 |
|---|---|---|
| 协调器 ↔ 前端之间流转的**数据类型** | `wind-ui-types`（三条红线见其 AGENTS.md：仅纯数据、依赖过 android check、平台载荷走 target-specific + cfg 变体） | `UiCommand`；唯一平台载荷 `SetHostRender` |
| 引擎/词库/候选/配置等**纯逻辑** | 对应纯逻辑 crate，**零平台依赖**（引入前先问「Android 上编得过吗」） | wind-engine / wind-dict / wind-candidate 等全员 |
| 协调器逻辑中途要**同步 pull** 的平台能力，且 cfg 兜底值是语义错误 | `HostServices` trait 注入面（coordinator/src/host_services.rs，收录判据三条见模块文档） | 剪贴板三方法 |
| 平台状态有**事件推送通路**可注入 | 用注入路，**不要**造第二个 pull 真相源 | 宿主进程名走焦点事件喂 `pid_names` |
| cfg 兜底值在缺失平台**可接受**的探测函数 | 同名函数三平台并列 cfg + 兜底，不进 trait | `theme_style.rs::system_prefers_dark`（三实现范例）、`is_foreground_fullscreen`→false |
| **整模块**平台专属的功能 | `lib.rs` 处整模块 cfg（聚类，勿散落函数内） | `direct_switch`（windows）、`handle_cmdbar_macos`、wind-bridge 的 `*_unix`/`*_windows` 模块族 |
| **桌面渲染路径**（窗口/UI 线程/渲染注入） | wind-coordinator 的 `desktop-ui` feature（default 含）；`--no-default-features` 即 headless/Android 形态 | 生产构造器 `new`、`UiManager` |

编译门与防走样（命令即 `wind_input/.cargo/config.toml` 的 alias，CI 强制）：
`cargo check-headless`（host 无 wind-ui 形态）、`cargo check-android`（依赖闭包过
aarch64-linux-android；⚠ zstd-sys 等 C 依赖的 build script 需 NDK clang，本机无 NDK 时由
CI 承接）、CI 另有 `cargo tree` 断言 coordinator 无 wind-ui 依赖边。

已知 Android target 坑：bionic 无 POSIX SHM（`shared_memory_posix` 已 cfg 排除）；
「check 不链接故无需 NDK」对 `-sys` crate **不成立**（build script 要编 C 源）。

## 虚拟键码（VK）—— 用常量，禁止裸十六进制

所有 Windows 虚拟键码统一在 `wind_input/crates/wind-keys/src/keymap.rs` 定义为
`pub const VK_*`（`VK_ESCAPE`/`VK_BACK`/`VK_SPACE`/`VK_RETURN`/`VK_PRIOR`/`VK_NEXT`/
`VK_UP`/`VK_DOWN`/`VK_A..VK_Z`/`VK_0..VK_9`/`VK_SEMICOLON` 等）。

- **禁止**在 `match data.key_code` / 比较中写裸 `0x1B`、`0x21` 之类字面量；用 `keymap::VK_*`。
- 触发键名（配置里的 `"backslash"`/`"semicolon"`）→ VK：`keymap::key_name_to_vk(_with_letters)`，
  单一真相源 `KEY_TABLE`，新增键只改一处。
- **⚠️ 触发键名跨仓一致性**：设置界面（独立仓库 `../wind-setting`，见上方仓库列表）的
  `src/assets/settings_manifest.toml` 里各触发键选项的 `value` 必须与本表 `KEY_TABLE.names`
  字符串**逐字相同**——两仓无编译期/运行期校验，写错会静默失效（UI 显示"已选中"、保存不报错，
  内核 `key_name_to_vk` 返回 `None` 后被 `filter_map` 悄悄丢弃）。曾因 `wind-setting` 把方括号
  选项写成 `open_bracket`/`close_bracket`（本表实际是 `lbracket`/`rbracket`）导致临时英文/临时
  拼音/快捷输入的方括号触发键全部失效。改本表新增键或改名时，**必须同步 grep 检查
  `wind-setting/src/assets/settings_manifest.toml` 与 `wind-setting/src/key_conflict.rs` 的
  `key_symbol()`** 有没有过时或不一致的字符串。
- **注意类型**：`KeyEventData.prev_char`、`CommitRequestData.trigger_key` 是 **u16**
  （UTF-16 码元 / 协议字段），与 VK(`u32`) 比较前需 `as u32` 转换；prev_char 是字符码点不是 VK，
  别套 VK 常量（用数值区间，如 `(0x30..=0x39).contains(&prev_char)` 判数字字符）。

## 候选导航键（翻页 / 高亮 / 二三候选）—— 配置驱动 + 统一逻辑

这些键**都可配置**，且必须走**统一**入口，禁止各 handler 各写一套硬编码判断：

- 翻页 / 高亮：`keymap::NavKeys`（从 `keys.page_keys` / `keys.highlight_keys` 组名编译）+
  `Coordinator::apply_nav_key(state, data, include_printable)`。普通模式与所有候选模式共用。
  - `include_printable=true`（码表型：普通/特殊/mix/临拼）：`-`/`=`/`[`/`]` 可作翻页；
  - `include_printable=false`（文本/表达式型：临英/快捷输入）：上述键作输入，不当导航。
  - overlay handler 用 `handle_candidate_nav`（按 `state.active` 自判 `include_printable`）。
- 二三候选键：`select_key_offset`（读 `keys.select_key_groups`，经 `hotkey::select_key_vks`）。
  - **可打印键组**（`;'` / `,.`）走 keydown：各模式 handler 自己调 `select_key_offset`。
  - **修饰键组**（`lrshift` / `lrctrl`）走 **keyup**：纯修饰键的 keydown 不能吃（宿主要看得见
    修饰键），且在 keydown 上判定会让 `Ctrl+A` 的第一下 Ctrl 误选候选。故它们注册进
    `key_up`（action=`select_candidate`），由 TSF 的轻敲机制（<500ms + 中途无别的键）转发
    keyup，协调器入口的 `handle_select_key_up` → `select_page_candidate` 按模式派发。
    与切换键撞键时：**有候选选词、无候选切换**；越界吞键（修饰键没有字符，不套 overflow）。
  - 因此 `is_toggle_mode_keycode` 必须按 action 过滤——key_up 表里不只有切换键了。
- 新增模式/按键时**复用**以上，不要再写 `0x21|0x22 =>` 之类分支。

## 跨组件硬约定（违反即复现历史 bug）

跨 crate / 跨语言边界的立约级不变量集中在此；crate 内部细节归 crate 级 `AGENTS.md`。

- **windui 按 crates.io 版本号依赖，先发版再更新下游**：`wind-setting`、`wind-installer`、
  `wind-portable`、`wind-dict` 都写版本号（如 `windui = "0.35"`），不得再用 path / git 指向
  `wind-ui-rust` 的最新代码。windui 有改动要用上，先在 `wind-ui-rust` 发版（`chore(release)` +
  标签，CI 发布到 crates.io），再改各下游的版本号并刷新 `Cargo.lock`。临时联调本地 windui 用
  `cargo … --config 'patch.crates-io.windui.path="../wind-ui-rust"'`（不能加 `--locked`，联调完
  `git checkout -- Cargo.lock`），**不得提交**；下游 `pre-commit` 钩子会拦住误提交。细节见
  `wind-ui-rust` 的 `AGENTS.md` §6.1。
- **C++ 吃键集必须 ⊆ Rust 出字集**：`wind_tsf` 在 `OnTestKeyDown` 就决定是否吃键，早于 IPC
  往返；Rust 侧事后回 PassThrough 已来不及。凡 C++ 吃掉而 Rust 最终不出字的键，在严格 TSF
  宿主上直接丢失（历史案例：全角模式丢键、密码框丢键；指纹＝「有些应用打不出、有些出半角」）。
  给 C++ 侧新增吃键条件前，先确认 Rust 侧在同条件下必定产出。
- **候选排序必须落到 weight**：协调器会按 weight 统一重排候选；引擎内部只调顺序、不改
  weight 的排序会被重排冲掉。顶码上屏取首选与候选窗展示必须共用同一排序函数。
- **用户短语数据只存 `user_data.db`**（wind-store，全局不分方案）：yaml 短语文件是系统种子，
  **不是**用户覆盖入口——旧设计文档里「yaml 用户目录覆盖」的说法已过时，勿据此实现。
- **自带数据文件一律经覆盖解析函数定位，禁止直接 `data_dir.join(...)`**：用户目录同名文件
  整体替代安装目录那份（`Config::resolve_data_file` / `resolve_schema_resource` /
  `EngineManager::resolve_schema_file` / `resolve_dict_file`）。绕过解析函数是这套机制历史上
  **全部**缺陷的唯一形态（`common_chars.txt`、`pinyin_map.txt`、`unigram_path` 均栽于此），
  且失败静默——找不到就退化，不报错。键级合并只有 `config.toml` 与 `compat.toml` 两处。
  完整矩阵与新增数据文件的约定见 `docs/architecture/user-override.md`。
- **出厂预置的绑定/开关，落点必须是用户能清空的载体**：配置四层（默认 < data < data_custom
  < user）与方案两层（`.schema.toml` < `schema_overrides`）用的都是**逐键深合并**
  （`merge_value` / `merge_toml`）——这个算子只能新增/覆盖，**表达不了删除**。所以把出厂值
  写进 map 类字段（`keys.key_actions`、`punct.custom_mappings` 那类）的某个子键，用户在设置页
  删掉后每次 `load()` 都会被合并回来，**永远关不掉**：软键盘 `ctrl+shift+k` 写在 L2 的
  `keys.key_actions` 里就是这么在 v0.120.0 报障的；更早一例是五处 `trigger_keys` 折算进
  `key_actions`，靠一次性物化（`Config::materialize_key_actions`）才收场。三条出路，按优先级：
  1. **出厂值放标量/数组字段**（`keys.softkeyboard`、`keys.toggle_toolbar` 那类）：清空即禁用，
     上层整体覆盖，天然可关。**新增内置功能的开关键一律先考虑这条。**
  2. 形态上进不了专用字段（「一键一功能」的 `key_actions` 就是）时，那张表的值域**必须**含一个
     表示禁用的显式值（本仓是 `"none"`），且它的**每条通路**都要认——组合键、单键、修饰键三条
     少认一条，那一档就还是关不掉。
  3. 整表替换（`merge_toml` 对 `custom_mappings` 的特判）：只在「这张表是一整份、不与任何层
     逐行混」时才成立。跨层叠加的表（`key_actions`）不能这么改，那会让方案升级后作者新增的
     条目透不过来。
  ⇒ 加任何出厂预置前先答这一句：**用户在 UI 上做的删除落到哪个键？那个键能否压制出厂值所在
  的那个键？** 答不出「能」，就是上面这个 bug。
- **`Config` / `Schema` 跨 crate 的 (反)序列化只走 wind-config 的非泛型入口**
  （`from_toml_value` / `to_toml_value` / `to_json_value`、`Schema::probe_and_patch`）：release
  不共享泛型，下游每写一处 `value.try_into::<Schema>()`、`serde_json::to_value(cfg)` 或
  `toml::from_str::<Schema>`，就在那个 crate 里把整棵类型树的 serde 代码再编一份（每份约
  0.2 MiB，曾累计 1.5 MiB）。编译器不报错，类型推断出来的 `.try_into()?` 也一样中招。
  同理，文本解析成 `toml::Value` / `toml::Table` 用 `text.parse()`（实例在 toml crate 里只有
  一份），别用 `toml::from_str`。

## 提交纪律（多会话共仓）

可能有多个 AI 会话同时在本仓工作。**提交只用显式路径**（`git add <具体文件>`），
**禁止 `git add -A` / `git add .`**——会把其它会话未提交的文件一起卷入提交。
提交前 `git status` 确认暂存区只含自己改的文件。

提交信息保持常规工程风格（`type(scope): 摘要`，中文正文）：**不要**添加
`Co-Authored-By`、`Generated with` 以及 `Constraint:` / `Confidence:` / `Tested:` 等
AI 附加 trailer。

提交信息以及进库的注释与文档**不要**带个人信息：真实姓名、邮箱、内网地址与主机名，
以及含用户名或个人目录布局的本机路径（如 `/home/<用户名>/…`、`C:\Users\<用户名>\…`、
`D:\Develop\…`）。引用文件一律写仓库相对路径。

## 本机目录与磁盘约定（多会话共机）

一次完整的测试编译就是几十 GB，各会话各自起目录又没人收尾，磁盘会在两周内重新占满
（实际发生过：数百 GB 的 `target` 与缓存散落在家目录根下）。**新建任何目录前先按下表放，
不要在家目录根下自创 `tmp-*` / `cargo-target-*` / `cache` / `wi-tgt-*`。**

| 用途 | 位置 | 清理时机 |
|---|---|---|
| worktree | 本仓的平级目录 `wt-<任务名>/`（里面再放各仓同名子目录） | **分支合入 main 后当场** `git worktree remove` 并删其 target；分支本身留着 |
| 编译缓存（`CARGO_TARGET_DIR`） | `$HOME/build-cache/<任务名>/` | 随 worktree 一起删 |
| 测试临时目录（`TMPDIR`） | `$HOME/tmp/<任务名>/`，路径要短 | 任务结束即删 |
| 一次性脚本 / 日志 / 评测输出 | 会话的 scratchpad | 不入库，不保证留存 |

- `TMPDIR` 不用 scratchpad：路径过长会让 socket 类测试假红；所以走 `$HOME/tmp/`，
  代价是**必须自己删**。
- 同一份 target 不要给多个 worktree 共用，也不要每个会话各起一份：同一分支族共用
  一份 `build-cache/<任务名>/`。
- 测试里写出只读文件（如 WebDAV 模拟）的，收尾时 `chmod -R u+w` 再删；不要用 root 起容器往
  `$HOME/tmp` 里写，普通用户删不掉。
- 定期（或磁盘 >80% 时）跑 `scripts/clean-stale.sh`：默认只预览，`--apply` 才删；
  它会列出陈旧的 `tmp` / `build-cache` 条目、`target/debug/build` 里陈旧的测试产物目录，
  以及已合入 main 却还没移除的 worktree。
- 开发机上若要缩小单个测试二进制，可在个人 `~/.cargo/config.toml` 里设
  `[profile.dev] debug = "line-tables-only"`，不要改仓里的 profile。

## 格式化（强制）

仓库自带 `.githooks/pre-commit`（提交前自动跑 `cargo fmt --check`），默认未激活，
一次性执行 `./scripts/dev.sh hooks`（或 `.\scripts\dev.ps1 hooks`）激活；
纯本地 git config，不随仓库自动传播，每个 worktree/clone 都需单独激活一次。

**每次修改 Rust 文件后，验证通过前必须运行 `cargo fmt`**（在 `wind_input/` 目录下），
再把格式化结果作为独立提交：

```bash
cd wind_input
cargo fmt
# 确认只有格式改动，无逻辑变更
git add <修改过的 .rs 文件>
git commit -m "style(fmt): cargo fmt 统一格式化"
```

- **逻辑修改** 和 **fmt 修改** 必须分开提交，不能混在同一个 commit。
- 不要用 `git add -A`：只 stage 本次逻辑改动涉及的文件 + 对应 fmt 文件。
- `cargo fmt` 对整个 workspace 生效，若其他 crate 也被格式化，一并纳入 fmt 提交。
- 多会话协作下格式漂移容易累积（上一会话改完忘记提交 fmt 结果）：开始新一轮工作前，
  先跑一次 `git status` + `cargo fmt`，确认没有遗留的纯格式改动混入本次工作区，
  避免和自己本次的逻辑改动绞在一起难以拆分提交。

## 注释与测试组织

适用于所有语言（Rust 为主，C++ / Swift / Kotlin 同理）。

**注释写结论，不写过程。**

- `///` 写契约：是什么、调用方须知。`//` 写读代码看不出的「为什么」与不变量。各 1～3 句，
  最复杂的不变量也尽量不超过 6 行。
- 不进注释：排查过程、实测数据与时间线、改动前的样子、issue/论坛编号、★⚠ 之类强调符号与成片加粗。
  这些写进提交信息（`git blame` 可找回）；需要长期参考的背景写进 `docs/architecture/` 或
  `docs/design/`（先找对口文档补进去，没有再新建），注释里留一句「见 docs/…」。
- 要保留的：不变量、「改了会坏什么」的警告、已知代价与取舍（一两句）、`// SAFETY:`、
  `TODO`/`FIXME`、`#[allow]`/`#[expect]` 的理由。
- 「别改回去」靠回归测试守，注释只写「见 `test_xxx`」。
- pre-commit 会提示新增的超长注释块与带过程记录的注释（只提示不拦截）。

**用词：不用「出厂」，一律写「默认」。** 适用于代码注释、配置文件、设置界面文案、文档站与提交信息
（如「默认值」「默认关」「默认配置」）。新写的内容别再带「出厂」；碰到旧的顺手改。

**`data/config.toml` 的注释格式：**

- 注释写在选项**上方**，不写行尾；一个选项 1～3 行：它管什么、值域、默认值（默认值不重复写出来，
  键值本身就是）。
- 说明整段用途的注释紧贴 `[段]` 头上方；段内成对/同主题的选项相邻放置。
- 不用 ★⚠⛔ 等符号；只有「改错会出事」的少数几处用一个 `⚠`。
- 长篇论证、取舍与历史写进 `docs/design/`，此处留一句「见 docs/…」。

**注释要和代码一致，过时的当场处理。** 注释与代码矛盾时以代码为准；读到错的注释就在当前提交里改掉，
不要绕过去。改代码时同步检查：

- 改行为、改名、删函数/常量后，搜一遍引用它的注释与文档（`grep` 标识符），改写或删掉失效的说法；
- 描述已退役实现、引用已不存在的符号/文件/测试的注释，按现状改或删；
- 在两个条目之间插入新函数时，别把上方条目的 `///` 隔到新函数头上（错挂文档是本仓最常见的注释错误）；
- 只改注释的提交也要跑 `cargo clippy --all-targets -- -D warnings`：挪动或压短文档注释容易触发
  `clippy::doc_lazy_continuation`（列表项后直接接正文、续行以 `+`/`-` 开头）。

**测试放独立文件。** 新文件的单元测试一开始就写进同目录的 `*_tests.rs`；已有的内联 `mod tests`
长到约 50 行就外移（更短的可以留在原文件）：

```rust
#[cfg(test)]
#[path = "foo_tests.rs"] // mod.rs / lib.rs 用 "mod_tests.rs" / "lib_tests.rs"
mod tests;
```

文件名统一以 `_tests.rs` 结尾：扫源码的门禁（如 `wind-config/tests/resource_layer_gates.rs`）
按这个后缀跳过测试文件。外移后仍是子模块，`use super::*;` 照样访问私有项。不要放进 `tests/` 目录（那里只能看到
`pub` 项，且每个文件都会被 cargo 自动编成独立目标）。
例外：`src/bin/` 下的单文件程序别外移，同目录新增的 `.rs` 会被 cargo 当成另一个可执行目标。

测试注释同样从简：每个测试上方写「钉住什么行为、不这样会坏什么」，1～3 句；夹具取值不显然时留一句理由。
扫源码类门禁测试的 `//!` 文件头（扫什么、跳过什么、钉不住什么）是契约，可以写短但每条都要在。

### 集成测试组织（`tests/it/` 合并）

每个 `tests/*.rs` 都会被编成一个独立 exe，各自完整链接被测 crate 与全部依赖（几十到上百 MB）。
文件一多，改一行 lib 就要重链接几十上百个，写盘量大、增量编译慢、`target` 体积爆炸。
所以**无全局状态的集成测试合并成 `tests/it/` 单个二进制**（目录名固定为 `it`，入口 `tests/it/main.rs`
里一行 `mod <名>;` 一个文件）。已采用：`wind-coordinator`、`wind-engine`、`wind-sync`、`wind-config`、
`wind-userdata`、`wind-store`。

**新增集成测试怎么放：**

1. 默认建 `tests/it/<名>.rs`，并在 `tests/it/main.rs` 补 `mod <名>;`（保持字母序，`cargo fmt` 会查）。
2. 满足下列任一条的，**必须**仍放 `tests/<名>.rs` 独立成二进制——它们在同一进程里并行跑会互相踩：
   - 读写环境变量、当前目录：`set_var` / `remove_var` / `set_current_dir`；
   - 声明或使用进程级静态：`static` / `OnceLock` / `thread_local` / `lazy_static`；
   - **调用会改全局的 setter 或构造器**，这类最容易漏：`Config::set_dir_override`、各类 `set_*_hook`、
     `register_data_root`、`MobileCore::new`（构造时注入全局目录；`wind-mobile` 因此全部保持独立）；
   - 需要特定 feature 才有意义（`#![cfg(feature = "…")]`，或要在 `--no-default-features` 下编译，
     如 `headless_smoke`、`aux_continuous_eval`）。
3. 单个文件特别大（上千行）的可以留独立：合并后任何改动都会重编整个 `it` crate。
4. 跑 `scripts/check-it-tests.sh` 自检（`dev.sh t` / `tt` 会先自动跑）：命中上面第 2 条的写法就红；
   确属误报时在该文件里写一行 `// it-allow-global: <理由>` 放行。**它只认文本模式，认不全间接写全局的
   函数**——新写测试调用了某个会改全局的库函数时，要自己判断，拿不准就放独立文件。

**怎么跑：** 单跑一个文件 `dev.sh tt -p <crate> --test it <模块名>::`，单个用例 `… --test it <模块名>::<用例>`。
`--test <旧文件名>` 的写法对已合并的文件失效，改文档、脚本里的命令时记得同步。

**新 crate 的起点：** 集成测试文件预计 ≥ 5 个的，一开始就建 `tests/it/`；更少的不必折腾。已有 crate
合并时逐个核对：合并前后「用例总数、失败集合」逐项一致，并连跑数次排除偶发（先在无数据的 worktree
里跑会让依赖 `build_dev/data` 的用例静默跳过，要把数据整份拷进去再对比）。

## 日志规范

### 级别策略

| 级别 | 用途 | 隐私要求 |
|---|---|---|
| `error` | 不可恢复错误，影响功能 | 无用户数据 |
| `warn` | 可恢复异常，值得关注 | 无用户数据 |
| `info` | **生产默认级别**，关键生命周期事件 | **严禁**包含用户输入、词库词条、候选词等隐私数据 |
| `debug` | 诊断细节，开发时手动开启 | 可含调试上下文，部署时不应开启 |
| `trace` | 极细粒度追踪 | 仅本地调试 |

`info` 是正式部署时的唯一文件输出级别，开发者需在 `config.toml` 手动配置才能开启更详细级别：

```toml
[debug]
log_level = "debug"   # 或 "trace"
```

### 日志文件

- 滚动策略：**每次服务启动滚动一次**（`log_rotate::rotate_on_startup`，上次运行整体搬入
  历史文件），另按大小兜底（默认 10 MB/文件）；历史文件默认保留 10 个（`debug.log_max_files`）
- 文件命名：`wind_input.1.log`（本次运行）、`wind_input.2.log`（上次）… `wind_input.11.log`。
  **每份都带序号、数字越小越新**，与设置程序的 `wind_setting.N.log` 同一规则——早先当前那份
  叫 `wind_input.log`（无序号），用户打包发日志时认不出它才是最新的，发来的常常只有 `.1.log`。
  **序号在扩展名之前**，滚动后仍是 `.log`（编辑器可双击、按 `*.log` 可搜）；勿改回 `.log.N` 旧式，
  也别把当前那份改回无序号
- 时间戳为**本地时区**，格式与 `wind_tsf` 的 FileLogger 完全一致，两份日志按时间直接对齐排查；
  勿退回 tracing 默认的 UTC SystemTime timer
- 路径（变体感知）：
  - 正常安装 release：`%LOCALAPPDATA%\WindInput\logs\`
  - 正常安装 dev：`%LOCALAPPDATA%\WindInputDev\logs\`
  - 便携模式：`<exe目录>\localdata\logs\`（以 exe 同目录存在 `portable_mode` 文件为标记；
    旧名 `wind_portable_mode` 仅保留读取兼容，新写入一律用新名）
- 可通过 `RUST_LOG` 环境变量覆盖级别（优先级最高，仅用于开发排查）

### 写日志准则

- `info!` 只记录系统事件（启动/关闭/加载/错误），**不得**记录用户键入的字符、候选词、词库内容
- `debug!` / `trace!` 可含诊断数据，但部署包中不应默认开启

## 构建 / 测试

两套开发脚本命令菜单对齐，按主机选择：

### Windows 本机（MSVC，`scripts\dev.ps1` / `dev.bat`）

- host 即 Windows 目标，无交叉编译限制：`cargo check` / `cargo test` 可直接跑全 workspace
  （含 `wind-coordinator`）。脚本快捷键：`k`=check、`l`=clippy、`t`=test、`f`=fmt、
  `ci`=fmt+clippy+test。
- 全构建：`1`（release → `build/`）/ `d1`（dev → `build_dev/`）；单模块 `m1..m4`（tsf/核心/
  setting/portable，前缀 `d` 为 dev）。系统安装：`p1`/`pd1`；安装包：`8`/`d8` → `dist\*-Setup.exe`。
- 部署目标默认 `C:\Program Files\WindInput[Dev]`，可在 `scripts\deploy.local.ps1` 覆盖。

### 远程编译机（可选，默认不生效）

本机编译吃满 CPU 时，可把构建整体转到另一台 **Windows** 机器，产物回传本机，**部署仍在本机**。
照 `scripts\build.local.ps1.example` 建出 `scripts\build.local.ps1` 即启用（该文件含内网地址与
账号，**不入库**）；不建则 `dev.ps1` 行为逐字不变，直接调 `remote-build.ps1` 也只会回落本机执行。

- **照常用 `dev.ps1`**：`dm1` / `d1` / `t` / `ci` 等构建检查类命令自动转发，产物落回 `build[_dev]\`。
- **细粒度 cargo**：`.\scripts\rc.ps1 test -p wind-coordinator`（直接敲 `cargo` 是在本机跑）。
- **任意命令**：`.\scripts\remote-build.ps1 -Raw "<命令>"`，在编译机的 `wind_input\` 下执行。
- **临时回落本机**：`$env:WIND_NO_REMOTE = "1"`（编译机关机 / 不在内网 / 要做 A-B 对照）。

⚠️ **编译机必须是 Windows + 原生 MSVC**：clang / cargo-xwin 交叉编译出的 `wind_tsf.dll` 在带
安全加固的宿主（企业微信 / TIM / UU 浏览器）里 COM 激活失败，已 A/B 实测锁定在工具链上
（`6dbc8595` 因此把发布链从 ubuntu 交叉编译改回 windows-latest）。Linux 编译机与 sccache-dist
（其 build server 官方只支持 Linux）都因此出局。

#### 同一台编译机同时只跑一个构建

看到 `[锁] 编译机正被另一个构建占用 (...), 等待...` 是正常的，它会自动排队并在对方结束后继续。
这道锁不是为了效率而是**正确性**：`Do-Full` 开头会清空 `build[_dev]/`，两个构建并发时后者
会把前者的产物整个删掉，而前者浑然不觉地走到打包——产出一个空安装包并报告「打包完成」，
全程零报错（实测：本该 20 MB 的包出了 2.3 MB）。锁按槽位隔离，不同 worktree 互不排队。
只读的 `-Raw` 查询可用 `-NoLock` 跳过排队；凡是会写 `target/` 或 `build/` 的命令都不要加。

⚠️ 并发还会让**任何性能测量失效**——同一条命令实测跑出过 83.8 / 96.5 / 103.4 / 135.9 s。
调优前先确认没有别人在用这台机器。

**Ctrl+C 中断构建后锁卡死怎么办**：陈旧判据仍是「锁文件创建时刻起 30 分钟未变」，Ctrl+C/断线
中断时锁不一定能立刻释放（本地进程如何退出不受脚本控制）。不想等 30 分钟：
`.\scripts\dev.ps1 runlock` 或 `.\scripts\remote-build.ps1 -Unlock`——只删锁文件，不碰源码/产物。
⚠️ 用前先确认没有其他会话正在用这台机器（见上一段），否则会打断真实在跑的构建。
（曾做过一版远程心跳自动续期/判陈旧的方案，机制验证有效，但对单人使用这台编译机而言过于
复杂，已撤回改回手动 `-Unlock`；设计与实测记录见项目记忆 `project_remote_build_machine`，
以后如果这台机器变成多人共用、手动清锁不够用了，可以按那份记录抄回来。）

#### 远程侧的构建是并行的

`remote-build.ps1` 会注入 `WIND_PARALLEL_BUILD=1`，让全构建的 core / tsf / setting / portable
四步并行（它们各写各的产物，且 setting 与 portable 用各自仓库的 `target/`）。**本机直接跑
`dev.ps1` 时默认关闭**——12 核机器上同时跑四个构建会把机器压死。想在本机试可自行设该环境变量。

实测并行度约 1.9x 而非 4x：三个 cargo 进程会在**全局 package cache 锁**上排队
（输出里的 `Blocking waiting for file lock on package cache`），这是 cargo 的固有行为。

#### worktree 必须各占一个槽位

多个 worktree 共用一台编译机时，若都同步到同一个远程目录会**无声地互相覆盖**——后一次解压
盖掉前一次的源码，产物属于哪个分支全看谁最后跑完。`remote-build.ps1` 因此按 **worktree 目录名
自动派生槽位**（主树派生不出槽位，行为与从前一致），也可用环境变量覆盖：

```powershell
$env:WIND_REMOTE_SLOT = "fx"     # → C:\build-fx\WindInput
$env:WIND_REMOTE_SLOT = "off"    # 关掉槽位，与主树共用目录（串台风险自负）
```

⚠️ 槽位换的是**父目录**，不是主仓的目录名。伴生仓与主仓平级，而 `wind-setting\Cargo.toml` 写死了
三条相对 path 依赖（`../WindInput/wind_input/crates/` 下的 `wind-ipc` / `wind-rpc` / `wind-config`）：
只改主仓目录名的话，wind-setting 仍会去 `..\WindInput` 取那三个 crate，**取到的是主树代码、
编译照样成功、错得毫无提示**。

⚠️ 每个槽位各带一份 `target\`（几十 GB），用完清掉：`remote-build.ps1 -Command <x> -Clean`。

#### 同步语义（三条容易误判的）

- 同步的是**工作树快照**（tar 打包文件系统），不是 git 提交。本地改了没提交的文件照样会过去
  ——包括被设了 `skip-worktree` 的 `docs/VERSION`。
- 反过来，**多会话并发改同一棵树时会抓拍到别人的半成品**。远程构建报的错若指向不在你改动集里
  的文件、且 `git status` 显示它干净，那就是撞上了中间态：别去改那份代码，也别反复重试（结果
  随机），等它收敛。开跑前可用 `rc.ps1 check --workspace --all-targets` 当门——不做 codegen，
  半分钟出结果。⚠️ `check -p <单个 crate>` **不能**当这个门：给枚举加变体时，报错的是所有
  `match` 它的下游 crate，`-p` 只覆盖其中一个。
- 同步是**镜像**：解压后会清掉编译机上多余的文件。这道清理不是洁癖——cargo 把 `tests/`、
  `benches/`、`examples/` 下的每个 `.rs` **自动发现**为独立编译目标，**不需要任何 `mod` 引用**，
  于是本机早已删除的测试文件会带着对已删字段的引用一起炸，而报错指向一个 `git` 和工作区里
  都找不到的文件。清理范围严格等于同步范围（同一份排除清单），`target/`、`build[_dev]/`、
  `dist/`、`.cache/` 一律不碰；只删文件不删目录。逃生口 `-NoPrune`，彻底重来 `-Clean`。

### Linux 交叉（MSVC / cargo-xwin，`scripts/dev.sh`）

⚠️ **本机不产出交付物**：凡会写进 `build[_dev]/` 或 `dist/` 的命令都自动转发到 Windows 编译机
（配置 `scripts/build.local`）。理由在工具链代码生成层——clang / cargo-xwin 交叉编出的
`wind_tsf.dll` 在带安全加固的宿主里 **COM 激活失败**（根因见提交 `6dbc8595`），原生 MSVC 编的
没这个问题。⇒ **发版与部署的产物一律走编译机**，本机交叉只用于「编不编得过 / 逻辑对不对」。
`WIND_BUILD_LOCAL=1` 可强行本机出二进制，那是用来看链接过不过的，**不能部署也不能发版**。

- 编译检查：`dev.sh k` / `l`（cargo-xwin，目标 `x86_64-pc-windows-msvc`）。
- host 单测：`cargo test`（Linux 原生跑，`windows` crate 是 `cfg(windows)` 依赖不参与编译）；
  `dev.sh t` 即全 workspace。注意 `build_dev/data` 的假绿判据（见下方「注意」）。
- 候选逻辑速验：`dev.sh r`（repl）。
- 部署 / 远程诊断：`dev.sh pd1`、`rproc`、`shot` 等（推的是编译机产出的产物）。

#### ARM64（Windows on ARM）交叉：`ak` / `ab` / `abr`

`ARCH=arm64`（缺省 `x64`，x64 行为与产物路径不变）让 `dev.sh` 交叉到 `aarch64-pc-windows-msvc`。
只用于「编不编得过 / 链得出 PE32+ AArch64」，不是交付链路。

| 命令 | 做什么 |
|---|---|
| `dev.sh ak` | ARM64 全 workspace check（等价 `ARCH=arm64 dev.sh k`，`l` / `sk` 同理） |
| `dev.sh ab` / `abr` | 构建服务 + 扩展宿主 + 同步进程 + wind-setting + wind-portable（dev / release），落 `.cache/arm64-cross/<profile>/`，并逐个校验 PE 机器类型 = `0xAA64` |

- **前置：`clang-19`**。`ring` 0.17 在 aarch64 Windows 上 build.rs 强制用 `clang`（clang-cl 不算数；
  依赖链 wind-sync → ureq → rustls → ring，wind_sync_host 与 wind-setting 都有）。cargo-xwin 给的
  `/imsvc` 参数 gnu 模式 clang 不认，`dev.sh` 在 `$XWIN_BIN/arm64-shim/` 放一个 `clang` 包装
  （把 `/imsvc` 换成 `-isystem`）并只在 arm64 时前置进 PATH，x64 与 pack-installer 共用的软链不动。
  缺 clang 时 `setup_arm64_env` 会报错。xwin 需有 aarch64 的 CRT/SDK（arm64 时 `XWIN_ARCH` 取
  `x86_64,aarch64`，可用 `XWIN_ARCH_ARM64` 覆盖）。
- `ARCH=arm64` 下本机交叉只做检查与链接验证；部署 / 发布中转 / 签名命令会被拒（交付物布局仍是 x64）。
- 邻仓不在 `../` 时用 `WIND_SETTING_DIR` / `WIND_PORTABLE_DIR` 指路（worktree 里常用）。
- 已验证（Linux 交叉）：核心三个 exe、wind-setting、wind-portable、wind-installer / uninstaller 均链接出
  `PE32+ Aarch64`。**未验证**：任何 ARM64 上的运行；编译机
  `dev.ps1 -Arch arm64` 的打包 / 部署 / sign。

编译机原生 MSVC 构建 ARM64 包：`ARCH=arm64 dev.sh dm1|dm2|dm3|dm4|d1`（或 Windows 上 `dev.ps1 -Arch arm64 <cmd>`，`remote-build.ps1 -Arch arm64` 同），产物落 `build[_dev]_arm64/`；TSF 一次出 ARM64X 转发器 `wind_tsf` + `wind_tsf_arm64` / `wind_tsf_x64` / `wind_tsf_x86` 三份实现，构建后按 PE 头校验（ARM64X 看 `.a64xrm` 节）。`8` / `9` 在编译机上出**未签名**的 `-arm64` 安装包 / 便携包（文件名与升级元数据约定见 [docs/design/windows-arm64.md](docs/design/windows-arm64.md)）；部署仍拒绝；`stage` / `unstage` / `sign` 已放开（仅 Windows 上的 `dev.ps1 -Arch arm64`，`ARCH=arm64 dev.sh` 仍拒；发版流程见「版本 / 发布」一节）。

#### 邻仓 wind-setting：交叉 + wine（`sk` / `st` / `sg`）

`wind-setting` 依赖的 `windui` 已有原生 Linux 后端（默认 X11，Wayland 桌面经 XWayland；Nix 包见
[wind_linux/AGENTS.md](wind_linux/AGENTS.md)），可直接 `cargo build`；下面这套 cargo-xwin + wine
用于在 Linux 上**构建、测试 Windows 产物**：

| 命令 | 做什么 | 要 wine |
|---|---|---|
| `dev.sh sk` | 交叉检查（`--all-targets`，含测试代码） | 否 |
| `dev.sh st` | 邻仓全量测试（实测 1041 passed / 0 failed，1.6s） | 是 |
| `dev.sh sg` | 重生成检入产物（capability 快照 / `mockdata/config.json`） | 是 |

装 wine：`sudo apt install wine64`（首次跑会建 `~/.wine` prefix，之后秒级；启动时那句
`wine32 is missing` 对 x64 目标无碍）。`sg` 取代了以前「tar 两个仓 → scp 编译机 → 独立槽位 →
跑完删 2.6G target」那条路。

⚠️ `sg` 跑完 `git diff` 只剩 `appVersion` 一行是**正常的**：它跟着 `docs/VERSION` 走，与配置
契约无关（邻仓守护测试刻意不比它）。别把它跟自己的改动一起提交。

#### 本机 wine 冒烟：核心 exe 的 CLI

交叉编出的 `wind_input.exe` 在 wine 下跑得起来，CLI 子命令可用（实测 `--help` 与
`config get <key>` 都正常）。适合快速验证「配置读写 / 数据层加载」这类不碰宿主的逻辑，
省掉一轮推靶机。

⛔ **不能**拿它验证 TSF：`wind_tsf.dll` 要真实 TSF 宿主加载 + COM 激活，而交叉编出来的那份
恰恰就卡在 COM 激活（本节开头那条）。输入链路的验证仍然只能上靶机。
⛔ 这份产物同样**不可发版、不可部署**，理由同上。

#### 改了 core 的配置注册表，先跑这条

```bash
cargo test -p wind-rpc --test wind_setting_assets
```

在 core 这边对账邻仓三份检入产物（capability 快照逐键比、`mockdata` 比键集合、设置清单覆盖
单向断言），**不编译 wind-setting、也不需要 wine**，秒级。找不到 `../wind-setting` 时整族跳过
并打印原因（`WIND_SETTING_DIR` 可指定位置）。它只管「core 这边看得见的事实」；值的策展偏离、
控件类型、选项文案仍由 `st` 那套把关，两者不重叠。

### macOS 本机（`scripts/mac/dev.sh`）

- host 即目标：`cargo check/test --workspace` 全 workspace 可直接跑（含 `wind-coordinator`
  ——`windows` crate 是 `cfg(windows)` 依赖，非 Windows 上不参与编译）。脚本快捷键与
  `dev.ps1` 对齐：`k`/`l`/`t`/`f`/`fmt-check`/`ci`/`hooks`/`clean`/`gd`/`r`。
- 模块映射：Win 的 `m1`(TSF DLL) ↔ mac 的 `m1`(`WindInput.app`，Swift/IMKit)；
  Win 的 `m2`(核心 exe) ↔ mac 的 `m2`(Rust 服务)。全构建 `1`/`d1`，系统安装 `p1`/`pd1`，
  安装包 `8`/`d8` → `.pkg`。
- `.app` 侧单测：`cd wind_macos && swift test`。
- 与 Windows 的功能差距（宿主层）登记在 `wind_macos/AGENTS.md`「与 Windows 的功能差距」。

### 靶机按键延迟探针（`scripts/perf/key-latency.sh`）

在靶机上直连服务 bridge 管道逐键发 KEY_EVENT 计往返耗时（Esc 撤销，不上屏不进词频），
可造 trim / purge 冷场景。子命令 `codes`（从日志取编码清单）/ `run`（跑各轮）/ `report`（汇总），
用法与注意事项（会闪候选窗、别在有人打字时跑）见脚本头部注释。

### 注意

- 部分集成测试依赖 `build_dev/` 下的数据（junction/词库）；**数据缺失时测试族静默跳过，
  0.0x 秒全绿＝假绿**，在 worktree 里跑测试尤其要核对耗时是否合理。
- **本机迭代跑测试用 `dev.sh tt <cargo test 参数>`，别动不动 `t` / `--workspace`**：全量会把所有
  测试二进制重新链接一遍（写盘量大、内核时间占 CPU 近一半）；`tt -p wind-coordinator --test it <模块名>::`
  只编 lib 加合并后的 `it`。全量 `t` 留给提交前 / CI 对齐。
- 集成测试的组织（哪些并进 `tests/it/`、哪些必须独立）见上文「集成测试组织」。
- **联想小模型 `assoc_nn.bin` 不入库**：gen-data 按 `scripts/lib/models.env` 钉死的地址与 sha256 从
  WindInputModels 的 Release 下载到 `.cache/models/`，组装时放进产物的 `data/assoc/`。缺了核心照常、
  只是不重排；发版校验拦下。换模型：发新 Release，改 `models.env`，同步 `wind_linux/nix/data.nix`。
- `t` / `tt` 经 `scripts/lib/cargo-slot.sh` 限制本机同时跑的数量（`WIND_CARGO_SLOTS`，默认 3，
  0 = 不限）：多个会话同时全量编译时机器负载会到数百，每个都慢数倍。直接敲 `cargo` 不受约束。

## 版本 / 发布

- 发版入口：Linux 走 `scripts/release.sh`（直接跑进交互菜单；子命令 `check` → `push`
  → `wait` → `sign-draft`，或用 `auto-sign` 等 CI 跑完自动接签名上传），
  Windows 走 `scripts/release.ps1`。签名只能在 Windows 编译机上做（云签名客户端与
  `signtool` 只有 Windows 有），故 Linux 侧把流程劈成「本机用 `gh` 收发、编译机只签名」
  两段。每一步的判据与检查点见 [docs/design/release-from-linux.md](docs/design/release-from-linux.md)
  —— 脚本固化的是命令，「为什么是这个顺序」只写在那里。
- 发版前先在 main 上手动触发一次 Release 工作流（`gh workflow run release.yml --ref main`）预热 rust-cache：
  缓存按 ref 隔离，tag 只读得到 main 的缓存，不预热则冷编译（实测 23 分 → 13 分）。
- 产品版本**唯一真源 = `docs/VERSION`**。构建脚本读取后分发到 5 类产物
  （`wind_input.exe` / `wind_tsf.dll` / `wind_setting.exe` / `wind_portable.exe` / 安装包），
  跨仓经环境变量 `WIND_APP_VERSION` 注入（不经脚本独立构建时各仓自行回退）。
  发版只改 `docs/VERSION` 一处，**不要**手改各仓 `Cargo.toml` 的 `version`。
- Linux 包（`.deb`，amd64 + arm64；另有试验性 `.rpm`，x86_64 + aarch64，设计见 [docs/design/linux-rpm.md](docs/design/linux-rpm.md)）由 `release.yml` 并行调 `linux-build.yml` 构建，与 Windows/macOS **同为硬依赖**（任一平台失败都不建草稿；rpm 不在其内，缺了只告警）；
  想先单独发 Linux：手动触发 `release-linux.yml`（可填 tag 挂到该 tag 的 Release）。设计与取舍见
  [docs/design/linux-port.md](docs/design/linux-port.md) §9；本机出包 `scripts/linux/package-deb.sh`（rpm：随后 `package-rpm.sh`），核对 `scripts/linux/verify-deb.sh` / `verify-rpm.sh`。
  deepin / UOS 商店包由通用 deb 重排而来（正式版 CI 产出 artifact `store-linux-<arch>`，人工传商店后台）：`scripts/linux/package-store-deb.sh` + `verify-store-deb.sh`（amd64 + arm64），规范对照与待官方认可项见 [docs/design/deepin-store.md](docs/design/deepin-store.md)。
  商店版保留在线升级，但只取同一份商店包（`latest-linux.json` 的 `storeDebs`，发布资产 `WindInput-<版本>-linux-store-<arch>.deb`，与传商店的逐字节相同）；改动该链路需三处同步：`linux-build.yml`、`release-published.yml`、文档仓 `sync_release_notes.py`，以及邻仓 wind-setting 的 `update::Artifact::StoreDeb`。
- Windows ARM64 是独立的 `-arm64` 正式包（`WindInput-Setup-<版本>-arm64.exe` / `WindInput-Portable-<版本>-arm64.zip`），与 x64 同版同发：
  `release.yml` 的 `build-windows-arm64`（windows-2022 + MSVC 交叉）是 `publish` 的硬依赖，`sign-draft` 同一次会话里签两个架构，
  升级清单以 `exes.arm64` 并入 `latest.json`（`scripts/merge_update_manifest.py`），签名后用 `scripts/pe_tool.py` 校验 ARM64X 转发器未被破坏。
  流程、检查点与未验证项见 [docs/design/windows-arm64.md](docs/design/windows-arm64.md) 的「CI 与发布」与 release-from-linux.md 的「ARM64 包」；脚本自测 `python3 -m unittest discover -s scripts/tests -p 'test_*.py'`。
- 预发布 `x.y.z-beta.N`（Release 勾 pre-release）是 opt-in 的测试版：进应用内升级（`latest*.json` 的可选 `beta` 子对象，
  用户在「检查更新」里开「接收测试版」），**不进** winget / Scoop；文档站只更新 `latest*.json` 的 `beta`，`releases.json` 仍只含正式版。
  发 beta 前基号须大于最新正式版（`release.sh` / `release.ps1` 校验）。契约见 [docs/design/beta-channel.md](docs/design/beta-channel.md)，
  发布 / 撤回 / 恢复步骤见 release-from-linux.md 第 11 节；首个 beta 之前先把 beta 通道合进 main（合并脚本从 main 取）。
  - 发 beta：`release.sh push 0.136.0-beta.1`（或菜单 5），其后 `wait` / `sign-draft` 与正式版一样；撤回坏 beta：`release.sh withdraw-beta 0.136.0-beta.1`（菜单 `w`）
    ——自动完成「预发布改回草稿 → 触发 `release-published.yml` 撤回 → 等文档仓撤回 PR 合并」，拒绝撤正式版。
  - 代理（agent）须知：beta 的发布、撤回都是**对外生效**的生产操作（改 R2 清单、通知文档站），只在用户明确要求时做，别为「验证」顺手发；
    要真实验证就用**不带 `v` 的临时 tag**（如 `0.136.0-beta.1`，不触发 `release.yml` 的 `v*` 全量构建）建预发布，跑完立即撤回并删 Release/tag；
    动手前先存一份生产 `latest*.json` 快照，撤回后逐字节比对。撤回后 CDN 仍会缓存已删的包一段时间，属正常。
  - 改 beta 相关的 `release-published.yml` / `merge_update_manifest.py` 须保持「顶层稳定字段逐字节不变」这条不变量，并跑 `python3 -m unittest discover -s scripts/tests -p 'test_*.py'`。
- 包管理器（winget `WindInput.WindInput` / Scoop `windinput-np`，在自有桶 huanfeng/scoop-bucket，Nonportable 待收录）只是调用标准安装包，
  清单开关绑定 wind-installer 的提权、退出码与 ARP 键名；契约与上架步骤见
  [docs/design/package-managers.md](docs/design/package-managers.md)。
- CI（release.yml）为 tag-first：以 tag 覆盖 `docs/VERSION` 再构建；仓库里的 `docs/VERSION`
  是开发占位。**切勿添加 `tag == docs/VERSION` 一致性校验**——会破坏手动触发的 `-dev` 占位流程。
- 草稿 Release 的正文由 `scripts/gen-release-notes.sh` 生成（模板在 `docs/release-notes/`）：
  基础信息 + 人工填写区 + 折叠的提交记录。人工填写区由 `<!-- user-facing:start/end -->`
  圈定，**两个下游按此标记取内容**——文档仓 `scripts/sync_release_notes.py`（官网更新记录）
  与 wind-setting `src/update/notes.rs`（应用内升级提示）。占位文本必须恰好是 `暂未填写`
  （Rust 侧按全等判定），前面加 `>` 之类修饰会让占位符被当成正文弹给用户。

## Agent skills

> 供 Matt Pocock 系列工程技能（`to-tickets` / `triage` / `to-spec` / `qa` / `wayfinder` 等）读取的仓级约定。改动这些约定改对应 `docs/agents/*.md`，无需重跑安装技能。

### Issue tracker

本地 markdown：issue 与 spec 存于 `.scratch/<feature>/`（一 feature 一目录，`issues/NN-<slug>.md` 一票一文件）。详见 `docs/agents/issue-tracker.md`。

### Triage labels

五个规范角色标签，标签名与角色名一致（`needs-triage` / `needs-info` / `ready-for-agent` / `ready-for-human` / `wontfix`），本地追踪器下写作 issue 文件顶部的 `Status:` 行。详见 `docs/agents/triage-labels.md`。

### Domain docs

单上下文：根 `CONTEXT.md` + `docs/adr/`（均按需惰性生成，缺失时静默跳过）；本仓另有 `AGENTS.md` 与 `docs/architecture/` 作为现状架构文档。详见 `docs/agents/domain.md`。
