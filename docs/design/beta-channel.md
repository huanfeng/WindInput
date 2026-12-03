# 测试版（beta）全流程支持

状态：已实施（2026-12-03），真机联调（第 6 节第 7 步）待做。方案：beta 并入 `latest*.json` 的 `beta` 子对象（非独立文件）。发布 / 撤回 / 恢复的操作步骤见 [release-from-linux.md](release-from-linux.md) 第 11 节。

## 1 背景与目标

大功能需要先给愿意尝鲜的用户测，但现状只有 GitHub 预发布：下载不便，无应用内升级，也不进下载站。直接发正式版又躲不开小 bug。

目标：

1. GitHub 上有 beta Release（沿用 pre-release）。
2. 下载站区分展示测试版。
3. 应用内检查更新支持「接收测试版」选项，Windows / macOS / Linux 一致。
4. 已选测试版的用户：beta → 下一个 beta → 正式版 → 下一个 beta 一路自动收到。
5. 同一版本号的 beta 转正后，beta 用户直接被升上来。
6. 正式版的更新记录以「相对上一个正式版的差异」为准。

非目标：

- 不做降级。关掉「接收测试版」只是不再收 beta，停在当前版本，等下一个正式版（配置格式可能已被 beta 改动，降级不安全）。
- 不新增 `Channel` 枚举值。Dev 是独立产品，beta 是正式版的一个可选层，二者不混。
- winget / Scoop 继续跳过预发布，不变。
- Android 本次不动（已有 `preview` 概念，走 GitHub 预发布）。

## 2 现状（已核实）

| 环节 | 现状 |
|---|---|
| 版本号 | `0.136.0-beta.N` 形态已被构建、脚本与 `release.sh` 支持（0.127.0-beta.1 发过）。比较走 `semver` crate，`beta.N < 正式版` 已成立。 |
| `release.yml` | 版本号带 `-` 即自动勾 pre-release。 |
| `release-published.yml` | `sync-to-r2` 对预发布整段跳过；notify-docs / winget / scoop 同。R2 只保留最新一版正式包。 |
| 元数据 | Windows `latest.json`、mac `latest-mac.json`、Linux `latest-linux.json`，各有 `-dev` 版（dev 链路另走 `dev.ps1`）。结构见 `wind-setting/src/update/source.rs` 的 `LatestJson`，无 `deny_unknown_fields`。 |
| 两个源 | 客户端先试 `windinput.com/latest*.json`（文档仓 `data/` 由 `sync_release_notes.py` 组装，构建期拷出），再试 `dl.windinput.com/latest*.json`（R2，CI 直推）。两份必须同构。 |
| 客户端 | `Channel::{Stable,Dev}` 由变体决定；`check_update` → `source::fetch_release_info` → `version::verdict`。`[update]` 偏好在 `wind-setting/src/setting_config.rs`。 |
| 更新记录 | `gen-release-notes.sh` 对正式版已跳过预发布 tag、从上一个正式 tag 算起。客户端 `changelog.rs` 拼 `(local, remote]` 区间，数据 `changelog.json` 只含正式版。 |
| 下载网关 | `WindInputSite/worker` 对 R2 缺失的安装包回落 GitHub Release 同名资产。 |

## 3 方案

### 3.1 元数据契约

顶层字段仍只描述最新**正式版**，字节级不变，老客户端无感。新增可选顶层键 `beta`，结构同顶层（去掉 `channel`，`tag` 保留），随平台沿用各自的包字段：

```json
{
  "version": "0.135.0", "tag": "v0.135.0", "channel": "stable",
  "exeUrl": "…", "sha256": "…", "size": 0,
  "exes": { "arm64": { "url": "…", "sha256": "…", "size": 0 } },
  "releaseNotesUrl": "…", "publishedAt": "…",
  "beta": {
    "version": "0.136.0-beta.2", "tag": "v0.136.0-beta.2",
    "exeUrl": "…", "sha256": "…", "size": 0,
    "exes": { "arm64": { "url": "…", "sha256": "…", "size": 0 } },
    "releaseNotesUrl": "…", "publishedAt": "…"
  }
}
```

- mac：`beta.pkgUrl`；Linux：`beta.debs` / `beta.rpms`。键名与顶层各平台一致，保持「串平台在解析阶段被拒」的性质。
- `beta` 是 `channel: "stable"` 文件里的一个字段，不引入新的 `channel` 取值，现有通道错配校验不变。

**不变量**（合并脚本与客户端都要守）：

1. `beta.version` 必须带预发布后缀，且严格大于顶层 `version`（semver）。不满足就不写入 / 客户端忽略。
2. 发布正式版 V 时：若 `beta.version <= V` 则删除 `beta`；否则保留。例：当前 beta 是 `0.136.0-beta.2`，中途发热修 `0.135.1`，`beta` 必须保留；发 `0.136.0` 时清掉。
3. 发布 beta B 时：B 必须大于顶层 `version`，否则拒绝；同时覆盖旧 `beta`。
4. 顶层字段在发 beta 时**一字不动**。

### 3.2 发布侧（WindInput 仓）

`merge_update_manifest.py` 扩展（已有 `exes.arm64` 合并先例，同风格、同样带校验）：

- 新增四个动作：`--beta-fragment`（把本次生成的清单作为片段写进 base 的 `beta`，写入前剥掉 `channel`）、`--drop-beta-le <版本>`（`beta.version <=` 该版本时删除）、`--clear-beta`（无条件删除）、`--carry-beta-from <旧清单>`（把旧清单里仍有效的 beta 带入 base）。
- 硬约束沿用：sha256 必须与实际包一致、size 为正整数、https、版本与渠道一致；加上 3.1 的不变量。
- 脚本自测并入 `scripts/tests/`，覆盖：发 beta、beta 递增、热修正版保留 beta、转正清 beta、beta 小于等于正式版被拒、三平台键名。

`release-published.yml` 的 `sync-to-r2`：

- 预发布不再整段跳过，按「勾了 pre-release 或版本号带 `-`」进 beta 模式（与 winget / Scoop 同判据）：上传 beta 安装包 / sidecar / Release.md 到 R2（先包后 json，契约同前），再取 R2 现有 `latest*.json`，用脚本写入 `beta` 后回传。**顶层不改。** R2 上取不到某平台的正式版清单时，该平台不发 beta（Windows 取不到则整体报错）。
- 现行清单用 `wrangler r2 object get` 直接从桶里读，不走 `R2_BASE_URL`：公开域名前的 EdgeOne 会缓存 `latest.json`，拿旧的做「读 → 改 → 写」会回退正式版、让撤回落空。键不存在（该平台首发）当作没有；其他读取错误重试后仍失败则整个 job 失败，不带着残缺的底继续（正式版也一样，用 `r2_only` 补跑）。
- 正式版分支：生成顶层后，取旧清单里的 `beta` 按不变量 2 处理再合并。
- 三种模式 `stable` / `beta` / `withdraw`，由 gate 步骤写入 `RELEASE_MODE`；`sync-to-r2` 用 concurrency 组 `r2-update-manifest`（不取消进行中的）串行化「读 → 改 → 写」。
- R2 清理：保留「当前正式版 + 当前 beta」。新 beta 发布时删上一个 beta 的包；正式版发布时若 beta 被清掉，同时删该 beta 的包。清理仍在 json 回传之后（沿用先传后删，避免窗口）。
- 撤回坏 beta：`workflow_dispatch` 的 `withdraw_beta` 输入（`tag` 填要撤回的 beta tag），不下载不上传，只清 `beta` 并删包。清单里的 `beta` 必须恰为该 tag 才清，对不上的平台不动并告警，全部对不上则报错退出，防止撤回期间新发的 beta 被误撤。撤回不触及 GitHub Release，需人工删除或改回草稿。
- notify-docs：beta 也通知文档仓，但文档仓侧只更新 `latest*.json` 的 `beta`（见 3.3），不动 `releases.json` / `changelog.json`。文档站的 `beta` 必须与 R2 一致，所以 beta / 撤回要等 `sync-to-r2` 成功且确实走了该模式才通知（R2 拒发、失败或配置不全跳过时不通知）；正式版照旧通知。撤回的 payload 为 `{tag, withdraw_beta: true}`，其余只有 `{tag}`；`r2_only` 与 `withdraw_beta` 时不提 winget、不通知 Scoop。
- winget / scoop：不变，继续跳过。

`release.sh` / `release.ps1`：已能发 `x.y.z-beta.N` 与「beta 转正」，本次补一条检查：发 beta 前核对远端最新正式 tag（非预发布最大者），保证 beta 基号严格大于它；正式版与转正不受影响。自测见 `scripts/tests/test_release_prerelease_base.py`（`release.sh` 无 main 守卫，测试按名字抽函数体）。

### 3.3 文档站（WindInputDocs 仓）

- `sync_release_notes.py`：遇预发布不再整个 return，改为只调用「更新 `data/latest*.json` 的 `beta`」，不写 `releases.json`（版本徽章、更新记录、直链不受影响）。正式版分支同 3.2 的不变量 2。输出结构必须与 R2 那份逐字段一致（两处各自实现，靠共享的契约测试夹具对拍）。
- 下载页：正式版区块下新增折叠的「测试版」区。仅当 `latest.json` 有 `beta` 时显示，带「可能不稳定、请先备份」提示，直链 `dl.windinput.com/<beta 包名>`。**只有 Windows**；mac / Linux 用户只能经应用内「接收测试版」获得 beta。
- 撤回：payload 带 `withdraw_beta: true` 时文档仓不读 Release，只清 `beta.tag` 等于该 tag 的 `latest*.json`。同步 PR 的分支 `auto/sync-changelog` 与正式版同步共用，beta 的 PR 未合并时被另一次同步重置会丢改动，需带 beta tag 手动重跑 `sync-changelog`。
- 文档：「检查更新」设置页补「接收测试版」说明；常见问题补「测试版与回退」。

已知取舍：客户端先读 `windinput.com` 这份，它随文档仓 PR 合并 + 部署更新，比 R2 慢分钟到小时级。beta 对 opt-in 用户晚到可以接受，不为此改源顺序。

### 3.4 客户端（wind-setting 仓）

- 「接收测试版」默认 `false`，缺文件、损坏或无该键都是 `false`。**不随设备组同步**：开关存在本机状态文件 `wind_setting_state.toml`（`local_state`），不在会同步的 `wind_setting.toml` 里——每台机器自己决定，且开启要在本机确认过。（`skipped_version` 则是同步的，不能类比。）
- `LatestJson` 增 `beta`，以宽松的 JSON 值接收，用与顶层同一套包字段结构与校验函数解析，避免两份；`beta` 写坏（结构错误、缺包、哈希空等）只让它落选，绝不影响正式版解析。
- `fetch_release_info(channel, include_beta)`：先按现状解析 stable；仅当 `channel == Stable && include_beta` 且 `beta` 通过校验、版本带预发布后缀且严格大于顶层时，返回 beta 的 `ReleaseInfo`。**beta 解析或校验失败一律静默退回 stable，绝不让 beta 字段的问题拖垮正式版检查。**
- `Channel::Dev` 完全忽略 `beta`。
- 判定：`version::verdict` 不改。关开关即不取 beta，本地 beta 不比远端 stable 新就是 `UpToDate`，天然不降级（需加测试钉住）。
- 更新记录：升到 beta 时 `changelog.json` 没有该版本，`compose` 返回 `None`，自然退回单版说明（读 beta 的 `releaseNotesUrl`）。beta 转正时区间 `(本地 beta, 正式版]` 含正式版条目，现有逻辑可用。
- 「跳过此版本」对 beta 版本号同样生效，不改。
- UI：开关「接收测试版」在**检查更新对话框**里（设置工具 → 关于 → 检查更新），由关到开先过确认条；提示测试版可能不稳定、关闭后不会降级。不新增 feature 键。
- 本地版本为 beta 且开关关着时，对话框的「已是最新」旁标注「当前为测试版」，减少「我在 beta 上怎么没更新」的疑问。

### 3.5 其他平台

- macOS / Linux 在线升级与 Windows 共用 `source.rs` 的解析与判定，`beta` 的三平台键名由 3.1 约定，客户端纯函数形态（`parse_latest_json_for_arch` 一类）已把平台作参数，三个平台都能在一台机器上测。
- Android：不在本次范围。

## 4 方案取舍

| 方案 | 结论 |
|---|---|
| A. 并入 `latest*.json` 的 `beta` 子对象（本设计） | 采用。老客户端无感；不增文件；两个源同一份 JSON 的两个出口。代价是发布侧要维护「写 beta / 清 beta」的合并不变量，用带单测的脚本固化。 |
| B. 独立 `latest-beta*.json` | 不采用。3 平台 × 3 文件，R2、文档站、网关各加一套。 |
| C. 新增 `Channel::Beta` | 不采用。Channel 由二进制变体决定，beta 与正式版是同一个产品，不是两个安装。 |

## 5 兼容性与风险

- 老客户端：忽略未知的 `beta` 键，行为不变。已在在野版本的解析上确认无 `deny_unknown_fields`（实施时再用 v0.135.0 的解析代码喂带 `beta` 的样例做回归）。
- beta 写坏的风险只影响 opt-in 用户：解析失败静默退回 stable。
- 数据兼容：beta 可能改配置 / 数据格式，所以不做降级。发版说明（release-notes skill）要求 beta 说明写明「升级前先备份」。
- 清单一致性：R2 与文档站两份的 `beta` 必须同构，靠共享测试夹具与 3.3 的取舍说明兜底。已知的短暂不一致：正式版缺 mac 包时，R2 不改写 `latest-mac.json`（mac 的 beta 留着），文档站按版本号清掉 mac 的 `beta`；方向是少给 beta，安全，下次带 mac 包的发布后两边重新一致。
- 镜像：WindInputSite `mirrors.ts` 的 `latestVersion` 会把已登记的 beta 镜像当成「最新版」（基号更高），且 `beta.10` 与 `beta.2` 按字符串比。不要为 beta 登记镜像；`release-mirror` 本就跳过预发布。
- 网关：`WindInputSite/worker/src/env.ts` 的 `parseArtifact` 对带预发布后缀的文件名是否能解析、`githubUrl` 回落是否正确，**实施第一步先核对并加测试**；不能解析则 beta 包会不计数且无镜像，需补正则。

## 6 实施顺序

每步单独可验证、可提交，按依赖排：

1. **契约与脚本**（WindInput）：`merge_update_manifest.py` 的 beta 动作 + 自测 + 样例夹具。
2. **网关核对**（WindInputSite）：`parseArtifact` / 回落对 beta 文件名的测试。
3. **客户端**（wind-setting）：`LatestJson.beta`、`include_beta`、`fetch_release_info`、设置页 UI、单测（含不降级、beta 非法静默退回、Dev 忽略）。用 `WIND_UPDATE_TEST_URL` 覆盖做本机端到端。
4. **CI**（WindInput）：`release-published.yml` 的 beta 分支、清理规则、撤回入口。先在测试 tag 上走一遍 `r2_only` 补同步。
5. **文档站**（WindInputDocs）：`sync_release_notes.py`、下载页「测试版」区、两份清单对拍测试。
6. **文档与流程**：AGENTS.md「版本 / 发布」一节、`release-from-linux.md` 补 beta 检查点、`release-notes` skill 加 beta 说明模板、用户文档。
7. **联调**：发一个真实 `-beta.1`，验证 Windows / mac / Linux 的 opt-in 升级、转正自动升级、关开关不降级、撤回。

## 7 实施时核对结果

- 网关：`parseArtifact` 与回落对 beta 文件名的解析已核对并补测试（WindInputSite `13e564e`），结论正常，不需补正则。
- Linux 消费端：`wind-setting/src/update/source.rs` 对三平台共用同一套解析（`Artifact::Deb` / `Rpm` 按 `debs` / `rpms` 取包，`beta` 走同一路径，有按架构的单测）。CI 注释里「还没有消费方」已过期，以代码为准。macOS / Linux 的 opt-in 升级真机端到端**待联调（第 6 节第 7 步）**。
- 文档站 `newest` 判定：`sync_release_notes.py` 的 `sync_latest` 只在最新版时写 `latest.json`；beta 分支（`sync_beta`）在它之前就返回，不受影响，正式版为最新时由 `reconcile_beta` 清已转正的 beta。
- 设置页 UI：入口不在设置页，而在检查更新对话框（见 3.4）。
- 待联调：真实 `-beta.1` 的 Windows / mac / Linux opt-in 升级、转正自动升级、关开关不降级、撤回，以及老客户端（v0.135.0）解析带 `beta` 清单的回归。
