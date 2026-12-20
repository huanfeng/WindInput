# 系统短语分组（多文件 + 组级开关 + 按方案生效）

**目标**：系统短语按用途拆成多个文件；每个文件是一个「短语组」，可整组开关、按方案关闭；单条调整
（改权重、关闭）沿用现有机制不变。市场分享的短语也以短语组的形式安装。

**不变的部分**：短语仍然**不分方案存储**、系统短语仍只在内存、store 只记用户行与「对系统条目的修改」
行（`wind-store/src/phrases.rs` 模块注释的叠加模型）；方案级 `[phrases] enabled / categories /
exclude_categories`（`schema-scoped-behavior.md` §6）照旧。

## 1. 文件

- 位置：数据根 `phrases/<id>.phrases.toml`，按资源层枚举（`Config::list_data_dir`，user > custom > data，
  同名文件靠前的层整体遮蔽）。`id` = 文件主名。
- 格式：与原 `system.phrases.toml` 相同的 `[[phrases]]`（code、text、weight、position、category、enabled、
  platform），可选顶层键：

  ```toml
  name = "日期时间"          # 显示名，缺省用 id
  version = "1.0"           # 市场包用
  off_schemas = ["wubi86"]  # 默认关闭的方案（方案 id；混输方案就是混输自己的 id，不看成员）
  enabled = true            # 默认是否启用（组级）；用户层文件缺登记时见 §2
  ```

- 随包拆分（安装目录 `data/phrases/`）：

  | id | 显示名 | 内容 |
  |---|---|---|
  | `datetime` | 日期时间 | date、time、datm、week、uuid、tmts |
  | `datetime-zz` | 日期时间（zz） | zzrq、zznl、zzsj、zzxq |
  | `symbols` | 特殊符号 | zz 开头的符号表 |
  | `commands` | 命令 | co 开头（打开、切换、剪贴板、按键） |
  | `mobile` | 手机常用 | zzhf、zzbq（`platform = "android"`） |

- **旧单文件兼容**：任一资源层还能解析到 `system.phrases.toml`（定制版、用户覆盖）时，它作为组
  `system`（显示名「系统短语」）参与，且**安装层与定制层的 `phrases/` 组不再枚举**——与旧版「这个文件整体
  替代系统短语」的语义一致。用户层 `phrases/` 里的组照常参与。随包不再带 `system.phrases.toml`。

## 2. 登记（组级开关与范围）

用户目录 `data/phrases/index.toml`，按组记与默认不同的项：

```toml
[[group]]
id = "datetime"
enabled = false            # 缺省 = 用文件头的默认
off_schemas = ["wubi98"]   # 缺省 = 用文件头的默认；写了就整体替代
[group.origin]             # 市场安装的组才有：kind、market_id、version、sha256、url（同通用词库）
```

- 生效值：登记有这一项用登记的，否则用文件头的；文件头也没有则 `enabled = true`、`off_schemas = []`。
- **用户层的组文件缺登记 ⇒ 未启用**（手工放进来或同步来的文件先不生效，与原短语集一致）。
- 「恢复默认」：删掉这个组的 `enabled` / `off_schemas` 两项（`origin` 保留）。
- 登记进同步（Data 类，同 `data/universal/`）。

## 3. 生效

**加载**（启动、组文件或登记变化、恢复默认）：枚举全部组（含未启用的）→ 逐文件解析（平台过滤）→ 每条带
组 id → 并集交给 store（`set_system_phrases`；内容哈希变了才 `sync_system_phrases`）→ 重建短语层。
不启用的组也交给 store：关掉再打开，单条调整还在。同 `(code, text)` 出现在多个组：按枚举序先到先得
（随包组按 id 排在前，用户层组在后）。

**查询**（按键路径，零读盘）：短语层持有组规则表（`enabled`、`off_schemas`），条目带组下标。
`PhraseScope` 增加当前方案 id；`admits` 在原有分类过滤之外再判「所在组启用且当前方案不在
`off_schemas`」。用户短语不属于任何组，不受组规则影响。六个查询点已经强制带 scope，不会漏接。

**单条调整**：不变。store 的修改行按 `(code, text)` 叠加在所属组的条目上；组关掉时这些条目不出现，
修改行保留。

## 4. 市场短语（取代原 P7 短语集）

- 市场包 `kind = phrases`，安装 = 写用户层 `data/phrases/<id>.phrases.toml` + 登记（`origin`、启用）。
- 同 id 时用户层文件遮蔽随包组（同其它资源）；界面标「已替代随包版本」，删除即恢复随包。
- 在线更新只覆盖 `origin` 为同一市场条目的组。
- 安装确认里列出「含运行指令」的条目（`wind_cmdbar::effect_functions_in`）。
- 安装来的组同样支持单条调整（它们走同一条叠加链路）。
- 原 `data/phrase_sets/`、`phraseSets.*` 未发布，直接改为本设计，不做兼容。

## 5. RPC

- `phraseGroups.list {}` → `[{id, label, layer: "builtin"|"user", enabled, offSchemas, defaultEnabled,
  defaultOffSchemas, entries, effects, file, origin?, modified, shadowsBuiltin}]`
  （`entries` / `effects` 按本平台过滤后计）。
- `phraseGroups.setEnabled {id, enabled}`、`phraseGroups.setScope {id, offSchemas}`、`phraseGroups.reset {id}`。
- `phraseGroups.preview {content}`、`phraseGroups.import {id?, name, content, origin?, enable?}`、
  `phraseGroups.update {id, content, origin}`、`phraseGroups.delete {id}`（仅用户层）。
- 现有短语列表 RPC 的系统条目增加 `group` 字段，供界面按组筛选。

## 6. 设置端

- 词库窗中栏改为**可折叠的两级结构**（分组标题可展开 / 收起，子项缩进）。命令短语域：
  - 用户短语
  - 系统短语（可折叠）→ 各短语组（开关、显示名、条数；市场组带来源与「有更新」）
- 选中某个短语组：右栏上方信息卡（来源、启用、生效方案勾选、恢复默认、检查更新），下方是该组条目表，
  单条操作同现在的系统短语表。
- 通用词库域随后用同一套两级结构（按来源 / 文件头 `group:` 分组），另行实施。

## 7. 实施顺序

1. core：组枚举与登记、条目带组、`PhraseScope` 加方案维度、加载入口统一、旧单文件兼容、随包文件拆分
   （含 `build_dev/data`、Linux e2e 脚本、Android 资源目录）。原 `phrase_sets` 改造并入。
2. webdata：`phraseGroups.*`，短语列表带 `group`。
3. 设置端：中栏两级折叠、短语组信息卡、市场协议 `phrases` 改接 `phraseGroups.*`。
4. 通用词库中栏分组（另行）。
