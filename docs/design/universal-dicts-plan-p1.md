# 通用词库 P1：构词码（stem）Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 码表词库单字行的 `stem` 列生效：一个字带 stem 时，造词、加词、纯词表导入出码都用 stem 构词。

**Architecture:** `wind-dict` 的列解析认出 `stem` 列，新增 `scan_stems` 从词库文本取出「字 → stem」；`wind-engine` 构建单字全码表（`.wscc`）时用 stem 覆盖该字的全码，指纹加 `stem|v1` 让旧缓存失效。所有出码入口（`encode_word` / `encode_word_with_hints` / `encode_words`）都经这张表，自动受益。

**Tech Stack:** Rust（workspace `wind_input/`），crate `wind-dict`、`wind-engine`。

**Spec:** `docs/design/universal-dicts.md` §5（另见 §2「现状」）。

## Global Constraints

- 工作区：`/home/dufeng/develop/windinput/wt-udict/WindInput`，分支 `feat/universal-dicts`。每条 Bash 都要显式 `cd` 过去。
- 环境：`export CARGO_TARGET_DIR=/home/dufeng/.cache/wi-tgt-udict TMPDIR=/home/dufeng/.cache/wi-tmp-udict`（先 `mkdir -p "$TMPDIR"`），cargo 命令在 `wind_input/` 下跑。
- 提交：`git commit -F - --only -- <自己的路径…>`；禁止 `git add -A` / `git add .` / `git commit -a`；新文件先 `git add <file>` 再 `--only`。
- 格式化只对改过的文件跑 `rustfmt --edition 2024 <files>`，不跑 `cargo fmt --all`。
- 注释、提交信息简短：一句结论，不写 GH#、日期、实测过程。
- 测试文件惯例：单元测试放同目录 `<mod>_tests.rs`，由 `#[cfg(test)] #[path = "<mod>_tests.rs"] mod tests;` 引入（`codetable.rs` 已有 `codetable_tests.rs`）。
- 语义口径（spec §5，维护者定）：
  - 单字行带非空 stem 且 code 非空时登记 stem（对齐 librime `entry_collector.cc`：`!row.stem.empty() && !row.code.empty()`）。
  - 一个字原则上只有一条 stem；多条不同 stem 时**取文件中第一条**，其余记为冲突并 `warn!`。
  - 带 stem 的字构词只用 stem，不看它的编码；stem 不受 `max_code_length` 闸限制。
  - 无 stem 的字维持现状：最长码 > 权重 > 字典序，只出一个编码。
  - 不做方案层手工配置，不做自动学习。
- 未声明 `columns:` 时没有 stem 列（librime：stem 返回 -1）。

## Review Focus

1. 多个词库（主库 + 扩展库）都给同一个字写了 stem → 以词库加载顺序（`enabled_dict_specs` 顺序）的第一条为准，后者记冲突，不崩、不随机。
2. stem 列存在但大部分行为空（虎码只有 26 字带 stem）→ 只有带 stem 的字被覆盖，其余字的全码不变。
3. 多字行（词组行）也写了 stem → 忽略，不登记（只收单字）。
4. 已有 `.wscc` 缓存（无 stem 时代生成）→ 升级后必须重建，不能复用旧表。
5. 五笔06（每个字都有 stem 且等于最长码）→ 出码结果与改动前完全一致。

---

### Task 1: 列解析认出 stem，`scan_stems` 取出「字 → stem」

**Files:**
- Modify: `wind_input/crates/wind-dict/src/codetable.rs`（`ColumnSpec` 约 :183；`parse_column_decl` 中 `find(...)` 约 :287；`resolve_columns` :351 里构造 `ColumnSpec` 的各处）
- Test: `wind_input/crates/wind-dict/src/codetable_tests.rs`

**Interfaces:**
- Produces:
  - `ColumnSpec` 新字段 `stem_col: Option<usize>`（`columns:` 声明了 `stem` 才为 `Some`；未声明 `columns:` 恒 `None`）。
  - `pub struct StemScan { pub stems: Vec<(char, String)>, pub conflicts: Vec<(char, String, String)> }`（`conflicts` 元素 = 字、保留的 stem、被丢弃的 stem）。
  - `pub fn scan_stems(content: &str, path: &Path) -> StemScan`：`content` 为整篇 `.dict.yaml` 文本；无 `...` 正文、`columns:` 残缺、或没有 stem 列时返回空 `StemScan`。

- [ ] **Step 1: 写失败测试**（`codetable_tests.rs`）

```rust
fn stem_dict(body: &str) -> String {
    format!("---\nname: t\ncolumns:\n  - text\n  - code\n  - weight\n  - stem\n...\n{body}")
}

#[test]
fn scan_stems_collects_single_char_rows_with_stem() {
    let s = scan_stems(&stem_dict("班\tpnaa\t100\n班\tnpaa\t50\tnpaa\n级\tjiaa\t100\n"), Path::new("t.dict.yaml"));
    assert_eq!(s.stems, vec![('班', "npaa".to_string())]);
    assert!(s.conflicts.is_empty());
}

#[test]
fn scan_stems_first_wins_and_reports_conflict() {
    let s = scan_stems(&stem_dict("的\tu\t9\tun\n的\tuni\t9\tud\n"), Path::new("t.dict.yaml"));
    assert_eq!(s.stems, vec![('的', "un".to_string())]);
    assert_eq!(s.conflicts, vec![('的', "un".to_string(), "ud".to_string())]);
}

#[test]
fn scan_stems_ignores_phrase_rows_and_empty_code() {
    let s = scan_stems(&stem_dict("班级\tnpji\t9\tnpji\n班\t\t9\tnpaa\n"), Path::new("t.dict.yaml"));
    assert!(s.stems.is_empty());
}

#[test]
fn scan_stems_same_stem_twice_is_not_conflict() {
    let s = scan_stems(&stem_dict("工\ta\t9\taaaa\n工\taaaa\t9\taaaa\n"), Path::new("t.dict.yaml"));
    assert_eq!(s.stems, vec![('工', "aaaa".to_string())]);
    assert!(s.conflicts.is_empty());
}

#[test]
fn scan_stems_without_columns_decl_is_empty() {
    let s = scan_stems("---\nname: t\n...\n班\tnpaa\t1\tnpaa\n", Path::new("t.dict.yaml"));
    assert!(s.stems.is_empty());
}
```

另在现有列解析用例旁加一条：`columns: [text, code, weight, stem]` 解析后 `stem_col == Some(3)`，权重列不受影响（若现有用例直接比较 `ColumnSpec` 字面量，补上 `stem_col: None`）。

- [ ] **Step 2: 跑测试确认失败**

Run: `cd /home/dufeng/develop/windinput/wt-udict/WindInput/wind_input && cargo test -p wind-dict scan_stems`
Expected: 编译失败（`scan_stems` / `StemScan` 未定义）。

- [ ] **Step 3: 实现**

`ColumnSpec` 加 `stem_col`，`parse_column_decl` 用 `find("stem")` 填入，删掉「stem 等未支持的列名占位但不取用」那句注释里关于 stem 的说法。`scan_stems` 复用 `rime_body_offset` / `find_no_comment_directive` / `resolve_columns` 得到列规格，逐行按 `\t` 切列（注释行、空行跳过，同加载器），`text` 恰为一个字符、`code` 列非空、`stem` 列非空才登记；用 `HashMap<char, usize>` 记已登记下标以判断重复。行内 `$CC(` 一类列序纠正与 stem 无关，不处理。

- [ ] **Step 4: 跑测试确认通过**

Run: `cd /home/dufeng/develop/windinput/wt-udict/WindInput/wind_input && cargo test -p wind-dict`
Expected: 全部 PASS。

- [ ] **Step 5: 提交**

```bash
cd /home/dufeng/develop/windinput/wt-udict/WindInput
rustfmt --edition 2024 wind_input/crates/wind-dict/src/codetable.rs wind_input/crates/wind-dict/src/codetable_tests.rs
git commit -F - --only -- wind_input/crates/wind-dict/src/codetable.rs wind_input/crates/wind-dict/src/codetable_tests.rs <<'EOF'
feat(dict): 码表列解析认出 stem，scan_stems 取单字构词码
EOF
```

---

### Task 2: 单字全码表用 stem 覆盖，旧缓存失效

**Files:**
- Modify: `wind_input/crates/wind-engine/src/manager.rs`（`build_single_char_codes_for` 约 :2198；`single_char_codes_source_digests` 约 :2279）
- Create: `wind_input/crates/wind-engine/tests/stem_encoding.rs`
- Modify: `docs/architecture/rime-dict-loading.md`（§1.1 表后与 §「本项目对照」里 `stem` 一行，约 :73）
- Modify: `docs/architecture/candidate-behavior-changelog.md`（最上面加一条）

**Interfaces:**
- Consumes: Task 1 的 `wind_dict::codetable::{scan_stems, StemScan}`。
- Produces:
  - `fn collect_stems(schema: &Schema, schemas_dir: &Path) -> Vec<(char, String)>`（`EngineManager` 关联函数）：按 `enabled_dict_specs(schema)` 顺序读每个 `rime_codetable` 词库源文件（`resolve_dict_file`；`rime_pinyin` / `english` 跳过），合并各库 `scan_stems` 结果，跨库同字以先出现者为准；所有冲突（库内 + 跨库）汇总一条 `warn!`（条数 + 前 5 个字）。
  - `fn apply_stems(codes: &mut HashMap<char, String>, stems: &[(char, String)])`：逐条覆盖（字原本不在表里也插入）。

- [ ] **Step 1: 写失败测试**（`tests/stem_encoding.rs`）

用 `std::env::temp_dir()` 下带进程号的唯一目录建最小数据目录：

```
<tmp>/schemas/stemt.schema.toml
<tmp>/schemas/stemt/stemt.dict.yaml
```

方案文件（`[schema] id = "stemt"`、`[engine] type = "codetable"`、`[engine.codetable] max_code_length = 4`、一条 `[[dictionaries]]` `path = "stemt/stemt.dict.yaml"`、`type = "rime_codetable"`、`default = true`，`[encoder]` 规则 `length_equal = 2` → `AaAbBaBb`，`length_equal = 3` → `AaBaCaCb`）。

```rust
#[test]
fn stem_overrides_longest_code_when_forming_words() {
    // 班: pnaa(100, 无 stem) 与 npaa(50, stem=npaa)；无 stem 时按权重挑 pnaa
    let m = mgr_with_dict("班\tpnaa\t100\n班\tnpaa\t50\tnpaa\n级\tjiaa\t100\n长\tcqaa\t100\n");
    assert_eq!(m.encode_word("stemt", "班级").unwrap(), "npji");
    assert_eq!(m.encode_words("stemt", &["班级", "班长"]), vec!["npji".to_string(), "npcq".to_string()]);
}

#[test]
fn stem_shorter_than_full_code_still_used() {
    // 虎码式：的 code=u stem=un
    let m = mgr_with_dict("的\tu\t9\tun\n的\tuni\t9\n人\tren\t9\n");
    assert_eq!(m.encode_word("stemt", "的人").unwrap(), "unre");
}

#[test]
fn dict_without_stem_column_unchanged() {
    // 无 columns 声明：班 取最长同长里权重高的 pnaa
    let m = mgr_with_plain_dict("班\tpnaa\t100\n班\tnpaa\t50\n级\tjiaa\t100\n");
    assert_eq!(m.encode_word("stemt", "班级").unwrap(), "pnji");
}
```

`mgr_with_dict` 写带 `columns: [text, code, weight, stem]` 头的词库；`mgr_with_plain_dict` 写不带 `columns:` 的头；两者都返回 `EngineManager::new(&cfg, Some(&tmp))`（`cfg.schema.available = ["stemt"]`、`active = "stemt"`）。每个用例用独立目录，结束时删除。

`apply_stems` 与 `collect_stems` 的跨库先到先得，在 `manager_tests.rs` 里加一条纯函数单测（两个词库给同字不同 stem → 取第一个库的）。

- [ ] **Step 2: 跑测试确认失败**

Run: `cd /home/dufeng/develop/windinput/wt-udict/WindInput/wind_input && cargo test -p wind-engine --test stem_encoding`
Expected: `stem_overrides_longest_code_when_forming_words` 与 `stem_shorter_than_full_code_still_used` FAIL（得到 `pnji` / `uire`），`dict_without_stem_column_unchanged` PASS。

- [ ] **Step 3: 实现**

`build_single_char_codes_for` 在「② 重建」`build_single_char_full_codes_from` 之后调 `apply_stems(&mut idx, &Self::collect_stems(&schema, &data_dir.join("schemas")))`；只在重建分支读源文件，复用分支不读。`single_char_codes_source_digests` 末尾追加 `"stem|v1"`，使旧 `.wscc` 失效（源词库内容已在摘要里，stem 改动会自然触发重建）。`encode_word_with_hints` 的提示分支不改（用户实际打的码优先，见 spec 外的既有约定）。

- [ ] **Step 4: 跑测试确认通过**

Run: `cd /home/dufeng/develop/windinput/wt-udict/WindInput/wind_input && cargo test -p wind-engine --test stem_encoding --test single_char_codes_cache && cargo test -p wind-engine --lib`
Expected: 全部 PASS（`single_char_codes_cache` 需要 `build_dev/data`，worktree 已整份拷入）。

- [ ] **Step 5: 回归：五笔06 出码不变**

把 `/home/dufeng/develop/windinput/WindInputCodeTable/schemas/wubi06/` 下的方案与词库临时放进一个临时数据目录，跑一个 `#[ignore]` 探针：对词库里全部多字词 `encode_words`，与词库自带编码比对，复现率必须仍为 100%（基线见 spec §5）。探针不提交，跑完删除。

- [ ] **Step 6: 文档**

- `rime-dict-loading.md`：「本项目对照」表中 `stem` 一行改为「单字行登记构词码；构建单字全码表时覆盖该字全码；一字多条取第一条并告警」。§1.1 引文那句「本项目未实现该特性，见 §6 R1」不改（那是无 code 列词库的自动编码，属 P4）。
- `candidate-behavior-changelog.md` 顶部加条目：`## 2026-12-03 · 码表造词按 stem 构词（0.136）`，变化举例「虎码类词库给『班』补 stem 后，加词『班级』的编码由 pnji 变 npji」，触发条件「词库带 stem 列」，回退「无（设计变更）」，钉住的测试 `wind-engine/tests/stem_encoding.rs::stem_overrides_longest_code_when_forming_words`，来源「内部（通用词库设计 §5）」，合入填「待合入」。

- [ ] **Step 7: 提交**

```bash
cd /home/dufeng/develop/windinput/wt-udict/WindInput
git add wind_input/crates/wind-engine/tests/stem_encoding.rs
rustfmt --edition 2024 wind_input/crates/wind-engine/src/manager.rs wind_input/crates/wind-engine/src/manager_tests.rs wind_input/crates/wind-engine/tests/stem_encoding.rs
git commit -F - --only -- wind_input/crates/wind-engine/src/manager.rs wind_input/crates/wind-engine/src/manager_tests.rs wind_input/crates/wind-engine/tests/stem_encoding.rs docs/architecture/rime-dict-loading.md docs/architecture/candidate-behavior-changelog.md <<'EOF'
feat(engine): 单字全码表按 stem 覆盖，造词加词统一用构词码
EOF
```

---

## 收尾

- [ ] `cd /home/dufeng/develop/windinput/wt-udict/WindInput/wind_input && cargo clippy -p wind-dict -p wind-engine --all-targets -- -D warnings` 无告警。
- [ ] `cargo test -p wind-dict -p wind-engine --no-fail-fast` 全绿（有基线红时对照主仓同命令区分）。
- [ ] 偏离 spec 的说明：spec §5 写「需提升 `PARSE_SEMANTICS_VERSION`」，实际不需要——stem 不进 `.wdat`，只影响 `.wscc`，由 `stem|v1` 摘要项让它失效；spec §5「词库诊断（`dict_stats`）告警」本阶段只做 `warn!` 日志，界面呈现随 P5 词库窗做。WindInputCodeTable 的检查脚本（spec §5 末句）不在本计划，另起。
