# 通用词库 P7：短语集实施计划

> 已由 `phrase-groups.md` 取代（`phrase_sets`、`phraseSets.*` 已改为短语组），本文保留作历史。

**目标**：可分享、可开关的短语集合，与方案无关，全局生效；安装时提示其中的运行指令。

**规格**：`docs/design/universal-dicts.md` §9。维护者定：不做特殊限制，只在安装确认里提示含运行指令的条目。

## 格式与存储

- 文件 `data/phrase_sets/<id>.phrases.toml`，格式同 `system.phrases.toml` 的 `[[phrases]]`（code、text、weight、
  position、category、enabled、platform），可带顶层 `name = "显示名"`、`version = "…"`。
  目录名用 `phrase_sets`（实现时定：`data/phrases.dict.yaml` 已占用 `phrases` 前缀，换个名字避免看错）。
- 登记 `data/phrase_sets/index.toml`：`[[set]] id, enabled, [set.origin] kind, market_id, version, sha256, url`，
  语义同通用词库（未登记的文件按未启用、sha256 由写入方按落盘内容算、`modified` 判定）。
- 进同步：在 `data/` 下，默认归 Data 类（同 `data/universal/`）。

## 生效

- 协调器 `rebuild_phrases`：在 store 的短语之后追加各启用短语集的条目（`wind_phrase::PhraseLayer::
  parse_system_entries` 解析，带平台过滤；条目 `enabled = false` 的跳过）。`is_system = true`（不进用户短语
  编辑），`category` 为条目自带分类，没有则用短语集显示名。
- 外部改动：`classify_text_path` 把 `phrase_sets/…` 归为 `TextPath::PhraseSets`，变更项 `"phrase_sets"` →
  `rebuild_phrases`。`dict.reload` 全量扫描比对目录指纹。

## 运行指令识别

- `wind-cmdbar` 新增 `pub fn effect_functions_in(text: &str) -> Vec<String>`：扫出 `名字(` 形式的调用，
  在 `default_registry()` 里查到且非纯（`pure == false`）的函数名，去重保序。用于提示，宁多勿漏。

## RPC（webdata `phrase_sets.rs`）

- `phraseSets.list {}` → `[{id, label, enabled, entries, effects, file, origin?, modified}]`，
  `effects` = 含运行指令的条目数。
- `phraseSets.preview {content}` → `{label, entries, effects, examples: [{code, text, functions}]}`（examples 最多 5 条），
  解析失败报错。安装确认对话框用。
- `phraseSets.import {id?, name, content, origin?, enable?}` → `{id, entries}`；`phraseSets.update {id, content, origin}`；
  `phraseSets.setEnabled {id, enabled}`；`phraseSets.delete {id}`。写操作只读模式拒绝，成功后 `"phrase_sets"` 变更项。

## 设置端（P5/P6 完成后）

- 协议 `windinput://import/phrases`：官方域下载 → `phraseSets.preview` → 确认对话框（来源、条数、
  **含运行指令 N 条 + 示例**）→ `phraseSets.import`。
- 词库窗「命令短语」域中栏增加「短语集」节点列表：开关、来源、删除、检查更新（同通用词库）。

## 测试

- cmdbar：`open(…)`、`proc.run(…)` 识别为运行指令；`$Y年` 之类变量、纯函数不算；嵌套调用。
- store：登记、导入、更新、删除、modified、未登记按未启用。
- 协调器：启用的短语集条目进短语层、关闭后消失、平台过滤生效。
- webdata：各方法正常路径、preview 统计运行指令、只读拒写。
