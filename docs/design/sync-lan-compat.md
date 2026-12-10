# 局域网协议的版本与能力

状态：已实现（wind-lan）。适用于剪贴板同步与文件互传的局域网通道（背景见 [sync-clipboard.md](sync-clipboard.md) §5）。

## 原则

多台设备会装着不同版本同时在线：**新功能可以不被旧版支持，但绝不能影响已有功能；真正硬不兼容时明确提示升级，
而不是报「帧格式错误」这类不明错误。** 目前的线格式就是将来所有版本要兼容的基线。

## 只加不改

- 已有消息与字段的含义、类型永不改；只能**新增消息类型**或在已有消息上**新增可缺省的字段**。
- 读端一律忽略不认识的字段（serde 默认行为，禁用 `deny_unknown_fields`）；缺省值必须等价于旧版行为。
- 要改已有语义，等于新功能：新开一个消息类型或字段，用能力令牌区分，旧的照旧保留。

## 握手与能力

Noise 握手两条消息的载荷是 JSON：

```json
{"dev": "设备号", "proto": 1, "min": 1, "caps": ["text", "files"]}
```

- `proto`：对端说的协议版本（本机常量 `PROTO_VERSION`）；`min`：对端还兼容的最低版本（`PROTO_MIN`）。缺省都按 1。
- `caps`：能力令牌（字符串集合）。基线令牌 `text` = 文字与图片同步；`files` = 文件互传。
  **没带 `caps` ⇒ 按基线 `{"text"}`**；不认识的令牌原样保留、不报错；单个令牌 ≤ 32 字节、至多 32 个，不合规的丢弃。
- 握手后 `SecureChannel::peer_hello()` 给出对端的 `dev / proto / min / caps`；`peer_dev()` 仍返回设备号。
- mDNS 公告的 TXT 同样带 `v`（proto）、`min`、`cap`（逗号分隔令牌），缺省 1 / 1 / 基线，不认识的键忽略；
  本机能力变了用 `Discovery::update_announce` 重新公告同一实例，浏览端收到 `PeerEvent::Up`（视作该设备信息更新）。
  mdns-sd 对同名实例再次 `register` 会更新 TXT（实测：同一实例收到带新 `cap` / `v` 的 `Up`，没有先 `Down`）。

## 硬不兼容

握手完成后双方用同一规则各自判定：对端 `min > 本机 proto`（对方要求更新的版本），或 本机 `min > 对端 proto`
（本机不再兼容对方），即 `LanError::Incompatible { peer_proto, peer_min }`，文案固定为
**「对方版本不兼容，请升级清风输入法」**。先握手完、再判定、再关闭，所以两端都能报出这个原因，而不是一方看到 I/O 或帧错误。

## 不认识的消息

- 帧 JSON 里 `t` 不认识 ⇒ 解码为 `Msg::Unknown { t, id }`（`id` 尽力取自 JSON，附件丢弃）；`Unknown` 只来自解码、从不编码。
  **通道不断**，同一通道上随后的已知消息照常。已知类型带多余字段同样照常解码。
- 引擎收到 `Unknown`：有 `id` 回 `Reject { id, reason: "code:unsupported" }`，没有就忽略。
- 发送方收到对自己所发消息 id 的 `code:unsupported`，得到 `LanError::Unsupported`，文案
  **「对方版本不支持，请升级清风输入法」**（文件发送记为失败并带这句话）。

## Reject 原因码

`Reject.reason` 以 `code:` 前缀表示机器码，其余视为给用户看的文本（`reject_code()` 取码）：

| 常量 | 线上值 | 含义 |
|---|---|---|
| `REJECT_UNSUPPORTED` | `code:unsupported` | 对方不认识这条消息（已用） |
| `REJECT_TEXT_OFF` | `code:text_off` | 对方关了同步剪贴板：接收端对 `Clip` / `ImageOffer` 回它（已用） |
| `REJECT_FILES_OFF` | `code:files_off` | 对方关了文件互传：接收端对 `FileOffer` 回它（已用） |

文件传输里较早的几个裸码（`rejected` / `expired` / `cancelled` / `no_space` / `failed`）保持原样，接收端两种写法都认；新增的码一律带前缀。

## 对端能力表与按能力发送

**本机能力随设置走**：握手 `caps` 与 mDNS `cap` 由 `ClipSettings` 决定——`text_active()` 含 `text`，`files_active()` 含 `files`
（`caps_for`）。握手每次现取最新设置；子开关变了，`ClipEngine::set_settings` 用 `update_announce` 重新公告，能力没变不重复公告。

**对端能力表**：`PeerTable` 每项记对端的 `proto / min / caps`（公告或握手给的），再叠加「被拒收回执纠正为关」的令牌：
- 同实例同地址、只有版本或能力变了的 `Up` 是**就地更新**，不是新增一条，也不触发上线补发；仅当对端新获得 `text` 时，按上线补发它欠的积压（已确认的不重复）。
- 与对端每次握手成功（我们拨出或它拨进来），都以握手里的 `peer_hello()` 刷新该项（比 mDNS 新）。
- 能力纠正在该设备的公告或握手内容变化时作废；重复的、内容相同的 `Up`（mDNS 缓存刷新）不清它。
- `lookup(实例号或设备号)` 查当前信息；`compatible()` 即握手的硬不兼容判定（`peer.min > 本机 proto` 或 本机 `min > peer.proto`）。

**发送前先查表，不发过去再被丢**：
- 文字补发与图片预告只给 `takes_text` 的对端（兼容且含 `text`）；不含的跳过，不试连接、不记失败。窗口内的积压对它不丢，它重新开启后按上线补发。
- 「发送到」（文字、图片、文件都走文件互传）：目标不含 `files` ⇒ `SendError::PeerNoFiles`（「对方未开启文件互传」）；硬不兼容 ⇒ `SendError::PeerIncompatible`（「对方版本不兼容，请升级清风输入法」）；找不到目标仍是 `Offline` / `NoPeer`。

**拒收回执兜底**（mDNS 传播有延迟，表可能过时）：
- 接收端关了 `text`：对 `Clip` / `ImageOffer` 回 `Reject code:text_off`；关了 `files`：对 `FileOffer` 回 `Reject code:files_off`。
- 发送方收到后把该设备对应能力在表里标为关（直到它的公告或握手变化），不当作连接故障（不退避），不报「格式错误」。`Clip` / 图片预告不重试；文件发送返回 `PeerNoFiles`，发送记录写「对方未开启文件互传」。
- 老的裸码（`rejected` 等）照旧兼容。

**`clip_peers` 的 `peers`**：每项 `{dev, key, text, files, compat}`。`text` / `files` 为对方当前收不收（兼容且含对应令牌），
`compat=false` 表示硬不兼容、需升级，此时两项都为 false；硬不兼容的设备也在列表里。读端缺这三项（旧同步进程）按 `true` 处理。
移动端门面：`SharePeer { files, compat }`；`ShareResult` 新增 `FilesOff`（本机关了文件互传，不再并入 `Disabled`）、`PeerNoFiles`、`PeerIncompatible`。

## 演进清单

**加一个新消息类型 / 新功能**
1. `Wire` 与 `Msg` 加变体，只加不改；旧版收到会得到 `Unknown`，不影响已有功能。
2. 在 `proto.rs` 定义新令牌常量，`Caps::local()` 里加上；握手与 mDNS 公告自动带出。
3. 发送前看对端 `caps` 有没有该令牌（查对端能力表），没有就不发并提示对方需升级（别靠对方回 `unsupported` 兜底，那只是保险）。
4. 在 `compat_tests.rs` 补夹具：旧基线对端（不带 caps）面对新功能时行为不变。

**什么时候加 cap**：只要是「旧版不会做、但不做也不影响已有功能」的新能力，都加令牌，不动版本号。

**什么时候才允许提高 `PROTO_VERSION`**：已有消息的语义必须变、无法用新类型 / 新字段 + 令牌绕开，或安全上必须弃用旧握手 / 旧加密。
判断标准：能否让新旧两版在不换版本号的情况下各自照旧工作？能就不改版本号。提高 `PROTO_VERSION` 本身不会断开任何设备
（旧版 `min` 通常仍 ≤ 新版 `proto`）。

**什么时候才允许提高 `PROTO_MIN`**：本机确定不再维护与某个旧版本的兼容（删掉了旧语义的实现），且该旧版已无需支持。
提高它会让那些旧版设备与本机互相得到「请升级」，所以必须是最后手段，并在发版说明里写明破坏性变更。
