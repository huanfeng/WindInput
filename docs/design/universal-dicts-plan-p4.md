# 通用词库 P4：本体（存储、派生、挂载、后台构建）实施计划

**目标**：`data/universal/` 下的通用词库能被导入、登记、开关；为每个能出码的生效方案派生编码词库并挂进方案；
源或派生输入变化时后台重建、热重载；设置端经 RPC 管理。词库窗界面是 P5。

**规格**：`docs/design/universal-dicts.md` §3、§4、§7、§11。P1 构词码、P2 注音、P3 权重档位已完成。

## 架构

- **存储**（wind-store `universal.rs`）：源文件 `data/universal/<id>.dict.yaml`，登记 `data/universal/index.toml`。
  只管文件，不认识方案。
- **派生产物 = 普通 rime 词库文件**：`<cache>/universal/<数据方案>/<id>.dict.yaml`（`Config::cache_dir()`，不进同步），
  列 `[text, code, weight]`，头部注释记派生键 `# derive-key: <键>`。挂载时作为一张扩展库
  `universal:<id>` 注入 `[[dictionaries]]`，此后分层、wdat 缓存、开关、统计、反查全部沿用现有机制。
- **挂载**（`read_schema_in`，在用户分库之后）：方案是码表（有 `[encoder]` 规则）或拼音；登记 `enabled`；
  方案 id 不在 `off_schemas`；派生文件**存在**就挂（可能是旧的——先用着，后台复核）。码表 `base_order = 5`
  （排在主库与随包扩展库 1–3 之后：自然序方案里不抢同码首选）。
- **派生键**：`DERIVE_VERSION` + 源文件内容指纹 + 派生输入：
  - 码表：参与单字码表的各库内容摘要（排除 `user:`、`universal:` 层）、`[encoder]` 规则、`max_code_length`、权重锚点摘要。
  - 拼音：注音所用各库摘要（同上排除）、权重锚点摘要、通用词库 `category`。
- **派生不读自己**：码表单字码表、拼音注音表都只用排除 `user:`、`universal:` 层后的库，避免派生结果反过来影响派生输入。
- **后台构建**：`EngineManager::refresh_universal(&self) -> Vec<String>`（同步、阻塞，返回失效的方案 id）。
  遍历已加载的码表、拼音方案 × 适用的通用词库，按数据方案去重；派生键与文件头不同或文件缺失时重建、原子写入，
  然后失效受影响方案（热重载会挂上新文件）。协调器起一个常驻线程 `universal-derive`，等 `EngineManager`
  的通知（条件变量）再跑：方案加载完成且有登记的通用词库时、通用词库变动时通知。测试直接调 `refresh_universal`。
- **状态**：`universal_status(id) -> Vec<DeriveStatus{data_schema, state, entries, failed}>`，
  state = ready / building / failed(原因) / unsupported。
- **外部改动**：`universal::fingerprint(text_dir)`（目录内源文件 + index.toml）；`dict.reload` 全量扫描时比对，
  变了 → `universal_changed` 项 → 失效全部码表、拼音方案并通知派生线程。`classify_text_path` 补 `universal/…`。

## 格式（规格 §3.1，实现时定的细节）

- 头部 YAML 到 `...`：`name`（显示名）、`version`、`kind: universal`（导入时用来识别；放进目录的文件不强制）、
  `category: general|name`、`columns`（可省）。
- 行：`text[\tpinyin][\tweight]`。省略 `columns` 时按列内容判：能解析为整数的是权重，其余非空列是拼音。
  拼音只接受小写字母、`ü`/`v` 与空格，合法后归一成单空格分隔。不合法的拼音按坏行计。
- 同一文字可多行（显式多读音）。码表派生对同一文字只出码一次。
- **写出**（导入、编辑）恒为三列 `text\tpinyin\tweight` 且带 `columns: [text, pinyin, weight]`。同步合并的
  行键是前两列，三列形态下即「文字 + 拼音」（§11）。

## 派生规则

- **码表**：去重后的文字批量 `encode_words_all`，每个码一行，权重 = 档位换算（`WeightTier::to_scheme`，
  没写权重时为 `TIER_DEFAULT`）。出不了码的计入 `failed`。没有锚点时档位按原值截到 0–10000。
- **拼音**：带拼音的行直接用，不注音。没带拼音的行走 `generate_word_readings`（`alternates: true`，
  `as_name: category == name`）。主读音权重 = 档位换算，备选读音减半（≥1，主读音为 0 时也为 0）。
  注音失败的计入 `failed`。
- 单字行也参与（码表单字出全码，拼音单字取各读音）。

## 任务

### T1 存储模块（wind-store）——交 sonnet 子 agent

文件：`wind_input/crates/wind-store/src/universal.rs`（+ `universal_tests.rs`），在 `lib.rs` 注册 `pub mod universal`。

- 常量 `DIR = "universal"`、`INDEX = "index.toml"`、`ID_PREFIX = "universal:"`。
- `pub struct UEntry { text: String, pinyin: Option<String>, weight: Option<i32> }`。
- `pub struct UDict { name: String, version: String, category: Category, entries: Vec<UEntry>, bad_lines: usize }`，
  `pub enum Category { General, Name }`。
- `pub fn parse(content: &str) -> UDict`（规则见上「格式」）；`pub fn render(d: &UDict) -> String`（三列形态）。
- `pub fn parse_wordlist(content: &str, name: &str) -> UDict`：纯词表（无 YAML 头），每行同正文规则。
- `pub struct Origin { kind: String, market_id: String, version: String, sha256: String }`（全可缺省）。
- `pub struct Registration { id, enabled: bool, off_schemas: Vec<String>, origin: Option<Origin> }`。
- `pub fn dir(text_dir) -> PathBuf`、`pub fn source_path(text_dir, id)`。
- `pub fn registrations(text_dir: &Path) -> Vec<Registration>`：目录里每个 `*.dict.yaml` 一项（id 合法性同
  `user_dicts::validate_name`）。index 里没登记的按 `enabled = false`；登记了但文件不在的忽略。index 坏 → 全按未启用，
  登记 `issues`（同 `user_dicts::off_names` 的处置）。按 id 排序。
- `pub fn fingerprint(text_dir) -> String`（index + 各源文件内容指纹）。
- `Store` 方法（写操作先 `ensure_writable`，文件用 `fold::commit_text`，index 改写保留未知键）：
  - `list_universal() -> Vec<UniversalInfo{ id, label, enabled, off_schemas, entries, bad_lines, file, origin, modified }>`，
    `modified` = 有 `origin.sha256` 且与当前文件 sha256 不同。
  - `import_universal(id, dict: &UDict, origin: Option<Origin>, enable: bool) -> usize`：id 已存在报错。
  - `replace_universal(id, dict: &UDict, origin: Option<Origin>)`：覆盖（更新用），保留 enabled / off_schemas。
  - `set_universal_enabled(id, bool)`、`set_universal_scope(id, off_schemas: Vec<String>)`、`delete_universal(id)`
    （删文件和登记）、`universal_entries(id) -> UDict`、`write_universal_entries(id, entries: Vec<UEntry>)`（改正文，保留头部）。
- 测试：解析三种列形态与省略 `columns` 的推断、坏拼音计坏行、render→parse 往返、未登记文件按未启用、
  index 坏按全未启用、modified 判定、import 重复 id 报错、delete 清登记。
- `wind-store/src/user_words.rs::classify_text_path`：`universal/<file>` 与 `universal/index.toml` 归为新变体
  `TextPath::Universal`，`reload_user_text_paths` 对它返回 `"universal"` 项（照 `USER_DICTS_CHANGED` 的做法）。

### T2 派生（wind-engine `universal/`）——自己做

- `universal/derive.rs`：纯函数 `derive_codetable(entries, encode_all, tier) -> Derived`、
  `derive_pinyin(entries, category, readings, tier) -> Derived`；`Derived { rows: Vec<(String, String, i32)>, failed: usize }`；
  `render_derived(label, key, rows) -> String`；`read_derived_key(path) -> Option<String>`（只读头部）。
- `manager/universal.rs`：`derive_key(schema, …)`、`derived_path(ds, id)`、`refresh_universal()`、`universal_status()`、
  `universal_changed()`、`invalidate_universal()`、通知用条件变量；`read_schema_in` 注入 `inject_universal_dicts`。
- 单字码表与拼音注音表排除 `user:`、`universal:` 层（码表：`build_single_char_codes_for` 的库集合；
  拼音：另建只含非派生层的 `CharPinyinIndex`，按数据方案进程内缓存，键 = 各库摘要）。
- 测试：码表 / 拼音派生纯函数；集成（`tests/it/universal.rs`，自造夹具）：未启用不挂、启用后 refresh 挂上并能打出、
  `off_schemas` 只关指定方案、源改动后 refresh 重建、派生键不变时 refresh 不重写、码表出不了码计数、拼音带拼音行不注音。

### T3 协调器与 RPC——交 sonnet 子 agent（T1、T2 完成后）

- 协调器：起 `universal-derive` 线程（桌面构造器，同 idle sweeper 的 `self_weak` 写法）；`apply_user_text_changes` 认
  `"universal"` 项 → `invalidate_universal()` + 通知；`dict.reload` 全量扫描时带上 `universal_changed()`。
- webdata `universal.rs`：`universal.list`、`universal.import {id?, name, content, format: "auto"|"universal"|"wordlist", enable}`、
  `universal.setEnabled {id, enabled}`、`universal.setScope {id, offSchemas}`、`universal.delete {id}`、
  `universal.entries {id, offset, limit, query?}`、`universal.status {id}`、`universal.saveEntries {id, entries}`；
  写操作后走 `apply_user_text_changes(["universal"])`。只读模式拒绝写。

### T4 收尾

文档（设计 §2 现状更新为已实现、§13 定下的值）、候选行为变更登记、clippy、全量测试、独立审查。
