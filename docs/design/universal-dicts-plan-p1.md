# 通用词库 P1：构词码（stem）与多码构词 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 码表造词按 librime 口径（去掉简码）出码：带 stem 的字用全部 stem，其余字用全部「有效全码」，词组按组合出多个码；自动造词、纯词表导入写全部码。

**Architecture:** `wind-dict` 的单字表从「字 → 一个码」改为「字 → 候选码列表」（`.wscc` 升版），并新增 `scan_stems` 读 stem 列；`wind-engine` 的编码器新增多码组合入口，`EngineManager` 用 stem 覆盖候选码并提供多码 API；协调器自动造词与 `dict.encodeWords` 消费多码；设置端导入优先用 `allCodes`。

**Tech Stack:** Rust。WindInput（`wind_input/` workspace：`wind-dict`、`wind-engine`、`wind-coordinator`、`wind-webdata`）+ wind-setting。

**Spec:** `docs/design/universal-dicts.md` §5。

## Global Constraints

- WindInput 工作区 `/home/dufeng/develop/windinput/wt-udict/WindInput`，wind-setting 工作区 `/home/dufeng/develop/windinput/wt-udict/wind-setting`（Task 6 时建），分支都叫 `feat/universal-dicts`。每条 Bash 显式 `cd`。
- 环境：`export CARGO_TARGET_DIR=/home/dufeng/.cache/wi-tgt-udict TMPDIR=/home/dufeng/.cache/wi-tmp-udict`（先 `mkdir -p "$TMPDIR"`）；设置端用 `CARGO_TARGET_DIR=/home/dufeng/.cache/wi-tgt-udict-setting`。
- 提交：`git commit -F - --only -- <自己的路径…>`；禁止 `git add -A` / `git add .` / `git commit -a`；新文件先 `git add <file>`。
- 格式化只对改过的文件 `rustfmt --edition 2024 <files>`，不跑 `cargo fmt --all`。
- 注释、提交信息简短，一句结论，不写 GH#、日期、实测过程。
- 单元测试放 `<mod>_tests.rs`（`#[cfg(test)] #[path = "<mod>_tests.rs"] mod tests;`）。
- 口径常量（spec §5，原样）：
  - 有效全码：码长 ≤ `max_code_length`（0 = 不设闸）的码里取最长码长那一档；档内 `weight >= total * 0.05` 才保留，`total` = 该字全部（≤闸）编码权重之和；排序：权重降序、码字典序升序。`total <= 0` 时档内全部保留。
  - stem：单字行、code 非空、stem 非空才登记；同字多条 stem 去重按文件序全部保留；跨词库按 `enabled_dict_specs` 顺序拼接去重；带 stem 的字候选码 = 它的 stem 列表（不过码长闸）。
  - 组合上限 `32`；去重保序；主码 = 各字取首个候选的组合。
  - 不实现 `exclude_patterns`。

## Review Focus

1. 已存在的 `.wscc`（v1，一字一码）在升级后必须重建，读 v2 的代码遇到 v1 文件报错即重建，不得误读。
2. 某字全部编码权重为 0（`total == 0`）→ 最长档全部保留，不能被 5% 闸全部滤空导致整词失败。
3. 组合爆炸（如 6 字词每字 3 码 = 729）→ 只出前 32 个，主码一定在第一位。
4. 自动造词遇到多码中部分码已在系统/用户词库 → 只跳过重复的那些码，其余照写；全部重复才算「跳过」。
5. 设置端连到旧版 core（返回里没有 `allCodes`）→ 回退用 `codes`，导入照常。

---

### Task 1: `scan_stems` 读出「字 → stem 列表」

**Files:**
- Modify: `wind_input/crates/wind-dict/src/codetable.rs`（`ColumnSpec` 约 :183；`parse_column_decl` 中 `find(...)` 约 :287 及其上「stem 等未支持的列名」注释；构造 `ColumnSpec` 的各处）
- Test: `wind_input/crates/wind-dict/src/codetable_tests.rs`

**Interfaces:**
- Produces:
  - `ColumnSpec.stem_col: Option<usize>`（声明了 `stem` 列才 `Some`；未声明 `columns:` 恒 `None`）。
  - `pub fn scan_stems(content: &str, path: &Path) -> Vec<(char, Vec<String>)>`：按字首次出现顺序；每字 stem 去重保文件序；无正文、`columns:` 残缺或无 stem 列返回空。

- [ ] **Step 1: 写失败测试**

```rust
fn stem_dict(body: &str) -> String {
    format!("---\nname: t\ncolumns:\n  - text\n  - code\n  - weight\n  - stem\n...\n{body}")
}
fn p() -> &'static Path { Path::new("t.dict.yaml") }

#[test]
fn scan_stems_collects_single_char_rows_with_stem() {
    let s = scan_stems(&stem_dict("班\tpnaa\t100\n班\tnpaa\t50\tnpaa\n级\tjiaa\t100\n"), p());
    assert_eq!(s, vec![('班', vec!["npaa".to_string()])]);
}
#[test]
fn scan_stems_keeps_all_distinct_stems_in_file_order() {
    let s = scan_stems(&stem_dict("的\tu\t9\tun\n的\tuni\t9\tud\n的\tud\t9\tun\n"), p());
    assert_eq!(s, vec![('的', vec!["un".to_string(), "ud".to_string()])]);
}
#[test]
fn scan_stems_ignores_phrase_rows_and_empty_code() {
    assert!(scan_stems(&stem_dict("班级\tnpji\t9\tnpji\n班\t\t9\tnpaa\n"), p()).is_empty());
}
#[test]
fn scan_stems_without_columns_decl_is_empty() {
    assert!(scan_stems("---\nname: t\n...\n班\tnpaa\t1\tnpaa\n", p()).is_empty());
}
```

另补一条列解析用例：`columns: [text, code, weight, stem]` → `stem_col == Some(3)`、`weight_col == Some(2)`（现有直接比较 `ColumnSpec` 字面量的用例补 `stem_col: None`）。

- [ ] **Step 2: 确认失败** — `cd /home/dufeng/develop/windinput/wt-udict/WindInput/wind_input && cargo test -p wind-dict scan_stems`，Expected：编译失败（`scan_stems` 未定义）。
- [ ] **Step 3: 实现** — 复用 `rime_body_offset` / `find_no_comment_directive` / `resolve_columns`；逐行按 `\t` 切列，注释行、空行跳过（同加载器）。
- [ ] **Step 4: 确认通过** — `cargo test -p wind-dict`，全部 PASS。
- [ ] **Step 5: 提交**

```bash
cd /home/dufeng/develop/windinput/wt-udict/WindInput
rustfmt --edition 2024 wind_input/crates/wind-dict/src/codetable.rs wind_input/crates/wind-dict/src/codetable_tests.rs
git commit -F - --only -- wind_input/crates/wind-dict/src/codetable.rs wind_input/crates/wind-dict/src/codetable_tests.rs <<'EOF'
feat(dict): 码表列解析认出 stem，scan_stems 取单字构词码
EOF
```

---

### Task 2: 单字表改为候选码列表，`.wscc` 升版

**Files:**
- Modify: `wind_input/crates/wind-dict/src/cached.rs`（`build_single_char_full_codes` :690、`build_single_char_full_codes_from` :750）
- Modify: `wind_input/crates/wind-dict/src/charcodes.rs`（`serialize` / `parse` / `read`，格式 `VERSION`）
- Modify: `wind_input/crates/wind-dict/src/cache_fp.rs`（`SINGLE_CHAR_CODES_TAG` :652 → `"single-char-codes/v2"`，补版本说明一行）
- Modify: `wind_input/crates/wind-engine/src/manager.rs`（`single_char_codes` 字段、`single_char_full_codes`、`build_single_char_codes_for` 的类型跟改；`encode_word_with_hints` / `encode_words` 暂取 `first()`，行为不变）
- Test: `wind_input/crates/wind-dict/src/cached_tests.rs`（或现有测这两函数的文件）、`wind_input/crates/wind-dict/src/charcodes_tests.rs`（无则在 `charcodes.rs` 的 tests 模块）

**Interfaces:**
- Produces:
  - `pub fn build_single_char_full_codes_from(dicts: &[CachedDict], max_code_length: usize) -> HashMap<char, Vec<String>>`（单库版同改），口径见 Global Constraints「有效全码」。
  - `charcodes::serialize(&HashMap<char, Vec<String>>) -> Vec<u8>`、`parse/read -> anyhow::Result<HashMap<char, Vec<String>>>`：布局不变，同字多条目按列表顺序相邻写入；`VERSION` +1，读到旧版本返回 `Err`（调用方已有「读不出就重建」分支）。

- [ ] **Step 1: 写失败测试**

```rust
#[test]
fn full_codes_keep_all_significant_codes_of_longest_length() {
    // 班: pnaa(100) npaa(50) 都 ≥5%；简码 pn 不参与
    let d = mem_dict(&[("pn", "班", 500), ("pnaa", "班", 100), ("npaa", "班", 50)]);
    assert_eq!(build_single_char_full_codes_from(&[d], 4)[&'班'], vec!["pnaa", "npaa"]);
}
#[test]
fn full_codes_drop_insignificant_weight() {
    // total = 1000+10 → 10 < 50.5，丢
    let d = mem_dict(&[("aaaa", "工", 1000), ("aaab", "工", 10)]);
    assert_eq!(build_single_char_full_codes_from(&[d], 4)[&'工'], vec!["aaaa"]);
}
#[test]
fn full_codes_zero_total_keeps_all_longest() {
    let d = mem_dict(&[("bbbb", "乙", 0), ("aaaa", "乙", 0)]);
    assert_eq!(build_single_char_full_codes_from(&[d], 4)[&'乙'], vec!["aaaa", "bbbb"]);
}
#[test]
fn full_codes_respect_cap() {
    let d = mem_dict(&[("abcde", "甲", 9), ("abcd", "甲", 1)]);
    assert_eq!(build_single_char_full_codes_from(&[d], 4)[&'甲'], vec!["abcd"]);
}
#[test]
fn wscc_roundtrips_multi_codes_and_rejects_v1() {
    let mut m = HashMap::new();
    m.insert('班', vec!["pnaa".to_string(), "npaa".to_string()]);
    assert_eq!(parse(&serialize(&m)).unwrap(), m);
    // 手工拼一个 VERSION=1 的头 → Err
}
```

`mem_dict` 用 `cached_tests.rs` 里已有的内存词库构造法（找现有测 `build_single_char_full_codes` 的用例照抄其构造）。

- [ ] **Step 2: 确认失败** — `cargo test -p wind-dict full_codes wscc_roundtrips`，Expected：类型不匹配编译失败。
- [ ] **Step 3: 实现** — 先按字收集 `(code, weight)`（过闸），再按口径筛选排序。`wind-engine` 跟改类型，`encode_text` 的 `code_of` 闭包取 `.first().cloned()`，`pick_hinted_code` 的 `full` 传首个。
- [ ] **Step 4: 确认通过** — `cargo test -p wind-dict && cargo test -p wind-engine --lib --test single_char_codes_cache`，全部 PASS（单码方案出码与改动前一致）。
- [ ] **Step 5: 提交**

```bash
cd /home/dufeng/develop/windinput/wt-udict/WindInput
rustfmt --edition 2024 <本任务改动的 .rs 文件>
git commit -F - --only -- <本任务改动的文件> <<'EOF'
feat(dict): 单字表保留同长有效全码列表，.wscc 升 v2
EOF
```

---

### Task 3: 编码器多码组合入口

**Files:**
- Modify: `wind_input/crates/wind-engine/src/encoder.rs`
- Test: `wind_input/crates/wind-engine/src/encoder_tests.rs`

**Interfaces:**
- Produces:
  - `pub const ENCODE_COMBO_LIMIT: usize = 32;`
  - `pub fn encode_text_all<F>(word: &str, spec: &EncoderSpec, codes_of: F) -> Result<Vec<String>, EncodeError> where F: Fn(char, usize) -> Vec<String>`：取字口径同 `encode_text`（单字、跳非汉字、无码汉字整词失败）；词中**不同的字**各取候选列表做笛卡尔积（首字变化最慢），每个组合按公式出码，去重保序，最多 `ENCODE_COMBO_LIMIT` 个组合；某组合因码不够长失败则跳过该组合，全部失败才返回首个组合的错误。
  - `encode_text` 改为调 `encode_text_all` 取首个（签名不变）。

- [ ] **Step 1: 写失败测试**

```rust
fn spec2() -> EncoderSpec { /* length_equal 2 → AaAbBaBb；3 → AaBaCaCb */ }

#[test]
fn encode_all_combines_candidates_primary_first() {
    let codes = |c: char, _| match c {
        '班' => vec!["npaa".into(), "pnaa".into()],
        '级' => vec!["jiaa".into()],
        _ => vec![],
    };
    assert_eq!(encode_text_all("班级", &spec2(), codes).unwrap(), vec!["npji", "pnji"]);
}
#[test]
fn encode_all_dedups_identical_results() {
    // 两个码前两位相同 → 组合结果相同，只留一个
    let codes = |c: char, _| match c {
        '班' => vec!["npaa".into(), "npbb".into()],
        '级' => vec!["jiaa".into()],
        _ => vec![],
    };
    assert_eq!(encode_text_all("班级", &spec2(), codes).unwrap(), vec!["npji"]);
}
#[test]
fn encode_all_caps_combinations() {
    let codes = |_c: char, _| vec!["aaaa".into(), "bbbb".into(), "cccc".into()];
    let r = encode_text_all("一二三四五六", &spec_ranged(), codes).unwrap();
    assert!(r.len() <= ENCODE_COMBO_LIMIT);
    assert_eq!(r[0], "aaaa");
}
#[test]
fn encode_all_single_char_returns_its_candidates() {
    let codes = |_c: char, _| vec!["npaa".into(), "pnaa".into()];
    assert_eq!(encode_text_all("班", &spec2(), codes).unwrap(), vec!["npaa", "pnaa"]);
}
```

（`spec_ranged` = `length_in_range [4,10]` → `AaBaCaZa`。现有 `encode_text` 用例必须原样通过。）

- [ ] **Step 2: 确认失败** — `cargo test -p wind-engine --lib encode_all`，编译失败。
- [ ] **Step 3: 实现** — 组合在 `calc_word_code_by` 之上做：对每个组合构造 `|c, need| Some(chosen[c].clone())` 调一次。
- [ ] **Step 4: 确认通过** — `cargo test -p wind-engine --lib encoder`，PASS。
- [ ] **Step 5: 提交**（`encoder.rs`、`encoder_tests.rs`，信息：`feat(engine): 编码器支持多候选码组合出码`）

---

### Task 4: `EngineManager` 叠 stem、多码 API

**Files:**
- Modify: `wind_input/crates/wind-engine/src/manager.rs`（`build_single_char_codes_for` 约 :2198；`single_char_codes_source_digests` 约 :2279；`encode_word_with_hints` 约 :2303；`encode_words` 约 :2348）
- Modify: `wind_input/crates/wind-engine/src/manager_tests.rs`
- Create: `wind_input/crates/wind-engine/tests/stem_encoding.rs`

**Interfaces:**
- Consumes: Task 1 `scan_stems`，Task 2 候选码表，Task 3 `encode_text_all`。
- Produces:
  - `fn collect_stems(schema: &Schema, schemas_dir: &Path) -> HashMap<char, Vec<String>>`：按 `enabled_dict_specs` 顺序读 `rime_codetable` 库源文件（`resolve_dict_file`；`rime_pinyin`/`english` 跳过），合并去重保序。只在重建 `.wscc` 时调用。
  - `fn apply_stems(codes: &mut HashMap<char, Vec<String>>, stems: HashMap<char, Vec<String>>)`：带 stem 的字整体替换（不在表里也插入）。
  - `pub fn encode_word_codes(&self, schema_id: &str, word: &str, hints: &[(char, String)]) -> Result<Vec<String>, EncodeError>`：提示命中的字候选收窄为 `pick_hinted_code` 选出的那一个（用户实际打的码优先），其余字用候选表。
  - `pub fn encode_words_all(&self, schema_id: &str, words: &[&str]) -> Vec<Vec<String>>`：同序等长，失败为空 `Vec`。
  - 现有 `encode_word` / `encode_word_with_hints` / `encode_words` 保留，返回对应多码结果的首个（手工加词仍单码）。

- [ ] **Step 1: 写失败测试**（`tests/stem_encoding.rs`）

在 `std::env::temp_dir()` 下用「进程号 + 用例名」建独立数据目录：`schemas/stemt.schema.toml`（`[schema] id="stemt"`，`[engine] type="codetable"`，`[engine.codetable] max_code_length=4`，一条 `[[dictionaries]]` `path="stemt/stemt.dict.yaml"`、`type="rime_codetable"`、`default=true`，`[encoder]` 规则 `length_equal=2 → AaAbBaBb`、`length_equal=3 → AaBaCaCb`）与 `schemas/stemt/stemt.dict.yaml`。`cfg.schema.available=["stemt"]`、`active="stemt"`，用例末尾删目录。

```rust
#[test]
fn stem_overrides_codes_when_forming_words() {
    let m = mgr_with_dict(STEM_COLS, "班\tpnaa\t100\n班\tnpaa\t50\tnpaa\n级\tjiaa\t100\n");
    assert_eq!(m.encode_word_codes("stemt", "班级", &[]).unwrap(), vec!["npji"]);
}
#[test]
fn all_stems_participate() {
    let m = mgr_with_dict(STEM_COLS, "的\tu\t9\tun\n的\tuni\t9\tud\n人\tren\t9\n");
    assert_eq!(m.encode_word_codes("stemt", "的人", &[]).unwrap(), vec!["unre", "udre"]);
}
#[test]
fn without_stem_all_significant_full_codes_participate() {
    let m = mgr_with_dict(PLAIN, "班\tpnaa\t100\n班\tnpaa\t50\n级\tjiaa\t100\n");
    assert_eq!(m.encode_word_codes("stemt", "班级", &[]).unwrap(), vec!["pnji", "npji"]);
    assert_eq!(m.encode_word("stemt", "班级").unwrap(), "pnji");
    assert_eq!(m.encode_words_all("stemt", &["班级", "某"]), vec![vec!["pnji".to_string(), "npji".to_string()], vec![]]);
}
```

`manager_tests.rs` 加：`apply_stems` 替换与插入；两个库给同字不同 stem → `collect_stems` 结果为两库 stem 按库序拼接。

- [ ] **Step 2: 确认失败** — `cargo test -p wind-engine --test stem_encoding`，编译失败（API 未定义）。
- [ ] **Step 3: 实现** — 重建分支里 `apply_stems(&mut idx, Self::collect_stems(&schema, &data_dir.join("schemas")))`；复用分支不读源文件。stem 内容已随词库摘要进指纹，`SINGLE_CHAR_CODES_TAG` v2 已让旧表失效，不另加摘要项。
- [ ] **Step 4: 确认通过** — `cargo test -p wind-engine --test stem_encoding --test single_char_codes_cache --test engine_manager && cargo test -p wind-engine --lib`，PASS。
- [ ] **Step 5: 回归探针（不提交）** — 把 `/home/dufeng/develop/windinput/WindInputCodeTable/schemas/{wubi98,jjm}` 的方案与词库放进临时数据目录，`#[ignore]` 探针对全部多字词跑 `encode_words_all`，统计「词库编码 ∈ 结果」比例与每词平均码数：五笔98 必须 100% / 1.00，jjm 应约 92.1% / 1.09（spec §5 表）。偏差超过 0.5 个百分点要查清原因再继续。跑完删除探针文件。
- [ ] **Step 6: 提交**（`manager.rs`、`manager_tests.rs`、`tests/stem_encoding.rs`（先 `git add`），信息：`feat(engine): 单字表叠加 stem，提供多码出码接口`）

---

### Task 5: 消费方——自动造词写全部码、`dict.encodeWords` 带 `allCodes`

**Files:**
- Modify: `wind_input/crates/wind-coordinator/src/handle_addword.rs`（`encode_and_dedup` :290）
- Modify: `wind_input/crates/wind-coordinator/src/handle_draft.rs`（:259 调用处）
- Modify: `wind_input/crates/wind-webdata/src/lib.rs`（`dict.encodeWords` 返回处约 :2345、`encode_texts`）
- Modify: `docs/architecture/rime-dict-loading.md`（「本项目对照」表 `stem` 行约 :73）
- Modify: `docs/architecture/candidate-behavior-changelog.md`（顶部加条目）
- Test: `handle_addword` / `handle_draft` 的既有 `_tests.rs`；`wind-webdata` 的既有 `dict.encodeWords` 用例所在测试文件

**Interfaces:**
- Consumes: Task 4 `encode_word_codes`、`encode_words_all`。
- Produces:
  - `encode_and_dedup(...) -> Result<Vec<String>, EncodeError>`：返回需要写入的码（逐码做系统词库 / 用户词库 / 临时词库查重，剔除已存在的）；空 `Vec` = 全部重复，跳过。
  - `dict.encodeWords` 返回 `{ "codes": [主码…], "allCodes": [[码…]…] }`：码表方案 `allCodes[i]` = `encode_words_all` 结果；拼音方案 `allCodes[i]` = `[codes[i]]`（为空则 `[]`）。

- [ ] **Step 1: 写失败测试**
  - 草稿层：一个词有两个码、其中一个已在用户词库 → `add_drafts` 收到的只有另一个码。
  - `dict.encodeWords`：码表方案返回同时含 `codes` 与 `allCodes`，长度与入参一致，`allCodes[i][0] == codes[i]`。
- [ ] **Step 2: 确认失败** — `cargo test -p wind-coordinator draft && cargo test -p wind-webdata encode_words`。
- [ ] **Step 3: 实现** — `handle_draft.rs` 对每个返回码 `items.push((code, text))`。
- [ ] **Step 4: 确认通过** — `cargo test -p wind-coordinator -p wind-webdata`，PASS。
- [ ] **Step 5: 文档**
  - `rime-dict-loading.md` 的 `stem` 行改为：「单字行登记构词码；带 stem 的字构词只用其全部 stem；无 stem 的字用同长有效全码（≥5%），词组按组合出多码（≤32）」。
  - `candidate-behavior-changelog.md` 顶部：`## 2026-12-03 · 码表造词按 stem 与多全码出码（0.136）`；范围「码表方案的自动造词、纯词表导入」；变化「jjm 类多全码字的词，自动造词/导入由一个码变为多个码，如『班级』pnji → pnji + npji；词库给字补 stem 后按 stem 出码」；触发「出厂即生效」；回退「无（设计变更）」；测试 `wind-engine/tests/stem_encoding.rs::without_stem_all_significant_full_codes_participate`；来源「内部（通用词库设计 §5）」；合入「待合入」。
- [ ] **Step 6: 提交**（上述文件，信息：`feat(coordinator): 自动造词与批量出码写全部构词码`）

---

### Task 6: 设置端导入优先用 `allCodes`（wind-setting）

**Files:**
- Modify: `/home/dufeng/develop/windinput/wt-udict/wind-setting/src/pages/dict/state.rs`（`zip_codes` 约 :4270）
- Test: 同文件既有 `zip_codes` 测试所在模块（找 `zip_codes` 的用例）

**Interfaces:**
- Consumes: Task 5 `dict.encodeWords` 的 `allCodes`。
- Produces: `zip_codes(words, v)` 返回的行：有 `allCodes` 时每个非空码一行 `(code, word)`，某词 `allCodes[i]` 为空计入出不了码数；没有 `allCodes` 时按原 `codes` 逻辑。长度不符同样整体报错。

- [ ] **Step 1: 建工作区** — `cd /home/dufeng/develop/windinput/wind-setting && git worktree add /home/dufeng/develop/windinput/wt-udict/wind-setting -b feat/universal-dicts HEAD && ln -s /home/dufeng/develop/windinput/wind-ui-rust /home/dufeng/develop/windinput/wt-udict/wind-ui-rust`（收尾删软链：`rm /home/dufeng/develop/windinput/wt-udict/wind-ui-rust`，不带尾斜杠）。
- [ ] **Step 2: 写失败测试**

```rust
#[test]
fn zip_codes_expands_all_codes() {
    let words = vec!["班级".to_string(), "某".to_string()];
    let v = json!({"codes": ["pnji", ""], "allCodes": [["pnji", "npji"], []]});
    let (rows, bad) = DictState::zip_codes(&words, &v).unwrap();
    assert_eq!(rows, vec![("pnji".into(), "班级".into()), ("npji".into(), "班级".into())]);
    assert_eq!(bad, 1);
}
#[test]
fn zip_codes_falls_back_without_all_codes() {
    let words = vec!["班级".to_string()];
    let v = json!({"codes": ["pnji"]});
    assert_eq!(DictState::zip_codes(&words, &v).unwrap().0, vec![("pnji".into(), "班级".into())]);
}
```

（类型名按 `zip_codes` 实际所属 impl 填。）

- [ ] **Step 3: 确认失败** — `cd /home/dufeng/develop/windinput/wt-udict/wind-setting && CARGO_TARGET_DIR=/home/dufeng/.cache/wi-tgt-udict-setting cargo test zip_codes`。
- [ ] **Step 4: 实现并确认通过**（同命令 PASS；mock 路由里 `dict.encodeWords` 的返回若需要，补 `allCodes`）。
- [ ] **Step 5: 提交**（`src/pages/dict/state.rs`，信息：`feat(dict): 纯词表导入按 allCodes 写入全部构词码`）

---

## 收尾

- [ ] WindInput：`cd /home/dufeng/develop/windinput/wt-udict/WindInput/wind_input && cargo clippy -p wind-dict -p wind-engine -p wind-coordinator -p wind-webdata --all-targets -- -D warnings` 无告警；`cargo test -p wind-dict -p wind-engine -p wind-coordinator -p wind-webdata --no-fail-fast` 全绿（有红先在主仓同命令对照是否基线）。
- [ ] wind-setting：`cargo clippy --all-targets` 无新增告警，`cargo test` 与主仓基线对比无新增红。
- [ ] 与 spec 的差异：无。WindInputCodeTable 的 stem 检查脚本不在本计划。
