# 同步对象压缩

> 状态：已实施（分支 feat/sync-format-level），未合 main。目标版本 0.136。启用条件依赖 `sync-format-compat.md`（格式级别 2）。
> 相关：`data-sync.md` §4–5、`sync-learned-data.md`（学习数据通道已 deflate）。

## 1. 目标

文件同步的 blob 先压缩再加密，降低远端占用与首次同步/新设备加入的流量。日常增量仍是整文件重传，
压缩后这份重传约为原来的 40%；块级增量不在本期范围。

## 2. 依据（实测，`build_dev/data` 样本，压缩后占原大小）

| 样本 | deflate‑6 | zstd‑3 | zstd‑19 |
|---|---|---|---|
| 词库 yaml（20 KB / 500 KB） | 38% | 39–41% | 33–35% |
| 细胞词库 1.6 MB | 44% | 45% | 37% |
| config / compat / 短语 toml | 40–42% | 42–43% | 36–38% |
| 主题 toml / svg（<1 KB） | 66–79% | 70–83% | 67–81% |

PNG/APNG 等已压缩格式基本压不动。

**选 deflate（`miniz_oxide`，级别 6）**：已在依赖里（学习数据通道在用），纯 Rust，不加体积、不碍交叉编译；
zstd 需 `zstd-sys`（C），只多省约 5%。

## 3. 对象格式

现行 v1：`[0x01][nonce 24][密文+tag]`，AAD = `windinput-sync/v1/<kind>/<id>`。

新增 v2 = 明文先 deflate：`[0x02][nonce 24][密文+tag]`，AAD = v1 的 AAD 后接 `#deflate`。

- 版本字节不在认证范围内，让 AAD 随版本变化，改写版本字节即解密失败，不会把原文当压缩流解、反之亦然。
- 版本字节高于本机认识的报 `TooNew`（`sync-format-compat.md` §4 兜底），不再报「损坏」。
- 不压缩时仍写 v1。blob id、内容哈希都按**解压后的明文**算：去重、`fetch_blob` 的哈希核对、回收均不变。

## 4. 何时压缩

- **开关**：meta `read_level ≥ 2`（由 runner 在全部设备声明 `level ≥ 2` 后升级，见兼容文档 §5），经 `SyncCtx.compress` 传给引擎。
- 开启时：明文 ≥ 256 字节，且 deflate 结果 ≤ 明文的 90%，才写 v2；否则 v1。压不动的格式自动排除，不维护扩展名表。
- 解压用 `decompress_to_vec_with_limit`，上限 `MAX_FILE_BYTES`（64 MiB，与单文件同步上限一致），超限按解密失败处理。

## 5. 范围

| 对象 | 处理 |
|---|---|
| `blobs/*` | 级别 ≥ 2 时压缩 |
| `devices/<dev>/manifest.*` | 不压缩：有缓存、只在出新一代时拉，收益小，不值得多一处格式差异 |
| `devices/<dev>/info` | 不压缩：格式冻结，所有级别都要读得懂（兼容文档 §4 例外） |
| `learn/*` | 不变（已在通道层 deflate） |

存量 blob 不主动重压，内容变化或重新上传刷新时间（`BLOB_REFRESH_SECS`）时自然换成 v2。

## 6. 分阶段（兼容机制与压缩一起交付）

### Stage 1：格式级别机制（`wind-sync`）
**内容**：`FORMAT_LEVEL = 2`；`Meta` 加 `read_level`/`write_level`（缺省 1，序列化时为 1 则省略）且 `format` 保持 2；
`DeviceInfo.level`；`raise_level`（只升不降、回读核对）；引擎第 0 步判定 → `SyncError::NeedsUpdate{mode,have,need}` 或强制只拉取；
`CryptoError::TooNew` 与学习文件头 `FormatError::Version` 归入「需要更新」。
**测试**：旧 meta（无字段）解析为 1；高 `read_level` 整轮停、不写任何远端对象；高 `write_level` 只拉取、远端对象不变；
`raise_level` 并发与不降级；0.135 形态的 meta 字节被新版读写后旧解析器仍接受（`format: 2`）。
**状态**：Complete

### Stage 2：runner 接线与提示（`apps/sync`，设置端，Android）
**内容**：info 带 `level`；读名册时按兼容文档 §5 判定并升级；`NeedsUpdate` 为停止态（不退避、不计失败）；
`sync.status` 的 `update_notice`（提示原文）；设置端状态卡提示与设备页「需要更新」标记（`list_devices` 带 `level`/`outdated`）；Android 同步页同样提示。toast 未做：状态卡已足够，需要时再加。
**测试**（`runner_tests.rs` 及设置端）：全员 level 2 → 升级；有旧 info / 缺 info / 只有学习通道的设备 → 不升；
停止态不退避、更新后自动恢复；info 在停止态下仍写。
**状态**：Complete

### Stage 2b：官方同步上报与拦截（客户端 + 服务端仓）
**内容**：客户端：请求头与 OAuth 参数、`Backend::set_level`、`client_outdated` / `devices_outdated` 映射（`sync-format-compat.md` §9）。
服务端：按服务端仓设计实现，**须先于 0.136 客户端部署**。
**测试**：客户端用 `fake` 假服务端覆盖：请求都带头；`set_level` 被拒时不写 meta、不启用压缩；`client_outdated` 进入停止态；登录时报 `Outdated`。
**状态**：Complete

### Stage 3：压缩格式（`crypto.rs`）
**内容**：v2 读写、AAD 后缀、阈值、解压上限、`TooNew`。
**测试**：v1/v2 互读；可压文本写成 v2 且更小；随机字节与 <256 字节写 v1；改版本字节 1↔2 解密失败；
版本字节 3 报 `TooNew`；超限报错；换 kind/id 失败。
**状态**：Complete

### Stage 4：引擎接线（`engine.rs`）
**内容**：`SyncCtx.compress` 由 meta 级别得出；blob 上传两处按它选择。
**测试**（`tests/it/`）：级别 2 下远端 blob 为 v2、另一设备可还原、哈希核对通过；级别 1 与现状逐字节同构（nonce 除外）；v1/v2 混存的库正常同步。
**状态**：Complete

### Stage 5：文档与发版
**内容**：`data-sync.md` §4/§5 补级别字段与 v2；文档站同步指南「所有设备更新到 0.136 后自动启用压缩；旧版设备会提示更新」（Since 0.136）；
发版说明记压缩与「旧设备需更新」。
**状态**：In Progress（本仓设计文档已改；文档站与发版说明待办）

## 7. 已知局限

- 0.134/0.135 设备的局限见兼容文档 §8；官方同步由服务端拦截（§9），没有这条局限。
- 一台长期不开机的旧设备会让远端一直停在级别 1；在设备页移除它即可。
- 密文长度会多透露一点内容的可压缩性；服务端无法向明文里注入可控内容，不构成 CRIME 类攻击面，学习数据通道已有同样取舍。
