# DirectSwitchHotkeys（activate_ime 热键）

`activate_ime` 热键靠 Windows TSF 的「直接切换热键」表实现，代码在
`wind_input/crates/wind-coordinator/src/direct_switch.rs`。本文记录这张表的宿主行为。

## 机制

`HKCU\Software\Microsoft\CTF\DirectSwitchHotkeys` 下每个子键是一条热键。ctfmon 监听这张表，
按下热键时由系统把当前前台应用的输入法切到指定 TIP（per-app，不波及整个会话）。
本进程不参与该热键的按键分发。

ctfmon 的注册表监听在它启动时建立：根键此前不存在（用户从未配置过系统输入法热键）时，
本次新建后写入的条目可能要注销重登后才生效。代码在新建根键时记 WARN。

## 值格式

全部 `REG_SZ`（与系统设置 UI 写入一致；DWORD 不被识别）：

| 值名 | 内容 |
|---|---|
| `CLSID` | 本输入法 TIP CLSID（随构建变体） |
| `Profile` | 本输入法 guidProfile（随构建变体） |
| `PreservedKeyId` | 条目标识 GUID，Win10 必需 |
| `LangId` | `00000804`（简体中文） |
| `Modifiers` | `0000c0XX`：0xC000 固定高位 \| TF 修饰位（Alt=0x01 / Ctrl=0x02 / Shift=0x04） |
| `VirtualKey` | `000000XX`：Windows 虚拟键码 |

子键名是 8 位十六进制 slot 编号。

## PreservedKeyId：Win10 / Win11 分水岭

- Win10（msctf.dll 10.0.19041）：msctf.dll 与 input.dll 都读该值。不写则热键完全不响应，
  系统「高级键设置」里该行显示「无」。
- Win11（msctf.dll 10.0.26100）：两个 DLL 都不含该字符串，写了只是被忽略。

故无条件写入。系统 UI 每次配置都用 `UuidCreate()` 现场生成新的 v1 GUID（同一 profile 反复
禁用/启用得到的值各不相同），说明它只是条目唯一标识、不承载语义，也不要求 TIP 经
`ITfKeystrokeMgr::PreserveKey` 注册过对应的保留键。本仓用每变体一个固定常量（变体 GUID 系列的
`x5`，`x0..x4` 已被 wind_tsf `Globals.cpp` 占用），使条目可预测、可反认自家残留。

## 系统设置页的行为（Win11 26300 实测，2026-12）

- 同一 TIP 挂两条热键（不同 slot、不同键），**两条都能切换**：ctfmon 不要求一 TIP 一条。
- 设置页「输入语言热键」只显示其中一条（实测显示的是 slot 编号较大的那条）。
- 在设置页点确定 / 应用，系统会**整表重写**：每个 TIP 只留它显示的那一条（另一条被删）、
  所有条目的 `PreservedKeyId` 被去掉、指向未安装 TIP 的条目被删；留下的条目 slot 编号不变。
  只打开设置页、不点确定不会动表。
- 设置页新写的条目不带 `PreservedKeyId`。

Win10 上设置页是否同样整表重写、重写时 `PreservedKeyId` 是保留、去掉还是换新，尚待实测。

## 写入策略

- 归属只认 `PreservedKeyId`：等于本变体常量的才是自家条目，删掉重写。CLSID / Profile 指向
  本输入法但标记不同（或没有标记）的，是用户在系统设置页配的，**保留并与 `activate_ime` 并存**
  ——删掉它就是覆盖用户在 Windows 里的设置（#409 的问题）。与配置值同键时不重复写。
- 代价：v0.110–v0.112 写的旧条目没有标记，会被当成用户条目留下；它们在 v0.113 起的首次同步里
  多半已被清掉，残留时用户可在系统设置页删除。
- 用户在系统设置页点过确定后，自家条目可能被删或失去标记（见上节），下次启动 / 配置重载时补写；
  不想要 `activate_ime` 的热键就把它清空，同步只清理自家条目、不再写入。
- 新条目取 ≥ `0x1000` 的最小空闲 slot；取 max+1 会让反复保存配置时编号无限增长。
- 成功与清理记 INFO，以便用户反馈「配置了但不生效」时有据可查。注册表失败只记日志，
  不影响输入法主流程。
