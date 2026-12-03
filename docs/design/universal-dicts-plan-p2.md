# 通用词库 P2：拼音注音增强（多音备选读音、人名） Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 纯词表注音时，对没定下来的多音字位补常用次读音（每词 ≤4），人名首字按姓氏读音；两个开关经 `dict.encodeWords` 传入，设置端纯词表导入给出这两个开关。

**Architecture:** `CharPinyinIndex` 额外记每字「常用读音数」（读音已按权重降序，常用者是前缀）；`generate.rs` 新增 `generate_word_readings`，在现有三级注音之上找出「未被整词/子词覆盖」的字位，按选项补备选读音、人名首字查姓氏表；`Engine` trait / `EngineManager` / `wind-webdata` 打通批量多读音；设置端导入对话框加两个勾选框，备选读音行权重减半。

**Tech Stack:** Rust（WindInput `wind-engine`、`wind-webdata`；wind-setting）。

**Spec:** `docs/design/universal-dicts.md` §6。

## Global Constraints

- 工作区、分支、环境变量、提交与格式化规则同 `universal-dicts-plan-p1.md` 的 Global Constraints（WindInput 在 `wt-udict/WindInput`，wind-setting 在 `wt-udict/wind-setting`，分支 `feat/universal-dicts`）。
- 口径（spec §6）：
  - 读音来源优先级：整词查回 > 子词切分 > 逐字代表读音（现有三级不改，主读音必须与现有 `generate_word_pinyin` 逐字一致）。
  - 只对**未定字位**补备选：整词命中 → 无未定位；子词切分 → 单字段的字位；逐字兜底 → 全部字位。
  - 常用次读音：该字读音按权重降序，第 i 个读音权重 ≥ 该字最高读音权重 × `COMMON_READING_RATIO` 才算常用（i=0 恒常用）；`COMMON_READING_RATIO` 初值 `0.1`，由 Task 4 评测定终值。
  - 每词最多 `MAX_WORD_READINGS = 4` 个读音（含主读音），主读音在首位；其余按「偏离主读音的字位数」由少到多、同数按字位从前到后、读音序号从小到大枚举。
  - 人名：`as_name` 时，首个（或首两个，复姓）字若在姓氏表中，且该前缀未被整词/子词覆盖，则主读音该位换成姓氏读音，原读音作为备选；名字部分照常。
  - 选项默认：`alternates = true`、`as_name = false`。
- 不改手工加词（协调器 `handle_addword` 的拼音取码仍只用主读音）。

## Review Focus

1. 主读音回归：开关打开后，每词首个读音必须与改动前 `generate_word_pinyin` 完全相同（导入、加词都依赖它）。
2. 生僻字没有读音（`reading_count == None`）→ 整词返回空，不能 panic、不能产出缺字的读音。
3. 姓氏表里的字作为非首字（「解」在「理解」中）→ 不受人名处理影响。
4. 长词（10 字以上）全是多音字 → 读音数仍 ≤4、耗时不随字数指数增长。
5. 设置端旧 core 不认 `polyphone`/`asName` 参数 → 照常返回 `codes`，导入不出错。

---

### Task 1: `CharPinyinIndex` 记常用读音数

**Files:**
- Modify: `wind_input/crates/wind-engine/src/pinyin/generate.rs`（`ReadingTable` trait :28、`CharEntry` :59、`build_inner` :79）
- Test: `wind_input/crates/wind-engine/src/pinyin/generate_tests.rs`

**Interfaces:**
- Produces:
  - `pub(crate) const COMMON_READING_RATIO: f64 = 0.1;`
  - `ReadingTable::common_count(&self, c: char) -> Option<usize>`（默认实现返回 `self.reading_count(c).map(|_| 1)`，`legacy_equiv` 的实现不用改）；`CharPinyinIndex` 实现为构建时算好的前缀长度（≥1）。
  - `CharEntry` 新增 `common: u8`（读音数 >255 时截到 255）。

- [ ] **Step 1: 写失败测试**

```rust
#[test]
fn common_count_keeps_readings_above_ratio_of_top() {
    // 行: xing 1000, hang 300（≥10%）, heng 50（<10%）
    let dict = dict_from(&[("xing", "行", 1000), ("hang", "行", 300), ("heng", "行", 50), ("ni", "你", 9)]);
    let idx = CharPinyinIndex::build(&dict);
    assert_eq!(idx.common_count('行'), Some(2));
    assert_eq!(idx.common_count('你'), Some(1));
    assert_eq!(idx.common_count('某'), None);
}

#[test]
fn common_count_zero_top_weight_keeps_only_first() {
    let dict = dict_from(&[("a", "阿", 0), ("e", "阿", 0)]);
    assert_eq!(CharPinyinIndex::build(&dict).common_count('阿'), Some(1));
}
```

- [ ] **Step 2: 确认失败** — `cd /home/dufeng/develop/windinput/wt-udict/WindInput/wind_input && cargo test -p wind-engine --lib common_count`，编译失败。
- [ ] **Step 3: 实现** — `build_inner` 排序后按字分组时，用该组首个（最高）权重算阈值，数前缀里 `w as f64 >= top as f64 * COMMON_READING_RATIO` 的个数；`top <= 0` 时为 1。
- [ ] **Step 4: 确认通过** — `cargo test -p wind-engine --lib generate`，全部 PASS（含 `legacy_equiv` 对拍）。
- [ ] **Step 5: 提交**（`generate.rs`、`generate_tests.rs`，信息：`feat(pinyin): 单字读音表记常用读音数`）

---

### Task 2: `generate_word_readings`（备选读音 + 人名）

**Files:**
- Modify: `wind_input/crates/wind-engine/src/pinyin/generate.rs`
- Create: `wind_input/crates/wind-engine/src/pinyin/surnames.txt`（`字或复姓<TAB>空格分隔的无调拼音`，一行一条，`#` 注释；`include_str!` 内嵌）
- Test: `wind_input/crates/wind-engine/src/pinyin/generate_tests.rs`

**Interfaces:**
- Consumes: Task 1 `common_count`。
- Produces:
  - `#[derive(Clone, Copy, Debug)] pub struct ReadingOptions { pub alternates: bool, pub as_name: bool }`，`impl Default`（`true, false`）。
  - `pub const MAX_WORD_READINGS: usize = 4;`
  - `pub fn generate_word_readings(dict: &CachedDict, index: &(impl ReadingTable + ?Sized), word: &str, opts: ReadingOptions) -> Vec<String>`：带空格音节码；空 = 生成不出；首个 = 主读音（人名替换后的）。
  - `fn surname_reading(word: &str) -> Option<(usize, &'static str)>`：最长前缀匹配，返回（字数，读音）。
- 实现要求：把现有 `generate_word_pinyin` 的三级逻辑改造成返回「各字位读音 + 是否已定」的内部结构（如 `Vec<(&str, bool)>`，`bool` = 已被整词/子词覆盖），`generate_word_pinyin` 改为取它的主读音拼接，保证输出不变。

姓氏表至少收录（无调拼音）：单 shan、区 ou、仇 qiu、解 xie、曾 zeng、朴 piao、缪 miao、褚 chu、盖 ge、查 zha、华 hua、任 ren、乐 yue、秘 bi、种 chong、繁 po、句 gou、那 na、覃 qin、员 yun、能 nai、召 shao、祭 zhai、隗 wei、翟 zhai、宁 ning、冼 xian、莘 shen、薄 bo、柏 bai、黑 he、过 guo、阚 kan、纪 ji、盛 sheng、尉 wei、车 che、曲 qu、折 she、沈 shen、隽 juan、粘 nian、么 yao、厍 she、乜 nie、佴 nai、郇 huan、郗 xi、炅 gui、啜 chuai、长 chang、朝 chao、调 diao、藏 zang、贾 jia、相 xiang、重 chong、石 shi、行 xing、员 yun；复姓：尉迟 yu chi、万俟 mo qi、单于 chan yu、长孙 zhang sun、澹台 tan tai、令狐 ling hu、鲜于 xian yu、宇文 yu wen、欧阳 ou yang、司马 si ma、诸葛 zhu ge、上官 shang guan、皇甫 huang fu、东方 dong fang、公孙 gong sun、慕容 mu rong、夏侯 xia hou、尉迟 yu chi。逐条以 pinyin-data（MIT）核对，表头注释写明来源。

- [ ] **Step 1: 写失败测试**

```rust
fn dict_hang() -> Vec<(&'static str, &'static str, i32)> {
    vec![("xing", "行", 1000), ("hang", "行", 300), ("yin", "银", 500),
         ("yinhang", "银行", 900), ("ren", "人", 800), ("ye", "业", 600),
         ("zeng", "曾", 400), ("ceng", "曾", 900), ("guo", "国", 900), ("fan", "藩", 100)]
}
fn readings(entries: &[(&str, &str, i32)], word: &str, opts: ReadingOptions) -> Vec<String> {
    let dict = dict_from(entries);
    let idx = CharPinyinIndex::build(&dict);
    generate_word_readings(&dict, &idx, word, opts)
}

#[test]
fn whole_word_hit_has_no_alternates() {
    assert_eq!(readings(&dict_hang(), "银行", ReadingOptions::default()), vec!["yin hang"]);
}
#[test]
fn unresolved_polyphone_gets_common_alternate() {
    assert_eq!(readings(&dict_hang(), "行人", ReadingOptions::default()), vec!["xing ren", "hang ren"]);
}
#[test]
fn subword_covered_positions_are_fixed() {
    // 银行 被子词覆盖，只有末字「业」未定且非多音
    assert_eq!(readings(&dict_hang(), "银行业", ReadingOptions::default()), vec!["yin hang ye"]);
}
#[test]
fn alternates_off_returns_primary_only() {
    let o = ReadingOptions { alternates: false, as_name: false };
    assert_eq!(readings(&dict_hang(), "行人", o), vec!["xing ren"]);
}
#[test]
fn primary_matches_generate_word_pinyin() {
    let dict = dict_from(&dict_hang());
    let idx = CharPinyinIndex::build(&dict);
    for w in ["银行", "行人", "银行业", "曾国藩", "人"] {
        assert_eq!(
            generate_word_readings(&dict, &idx, w, ReadingOptions::default()).first().cloned(),
            generate_word_pinyin(&dict, &idx, w),
            "{w}"
        );
    }
}
#[test]
fn name_mode_uses_surname_reading_first() {
    let o = ReadingOptions { alternates: true, as_name: true };
    let r = readings(&dict_hang(), "曾国藩", o);
    assert_eq!(r[0], "zeng guo fan");
    assert!(r.contains(&"ceng guo fan".to_string()));
}
#[test]
fn readings_are_capped() {
    let mut e = vec![];
    for (c, a, b) in [("一", "a", "b"), ("二", "c", "d"), ("三", "e", "f"), ("四", "g", "h")] {
        e.push((a, c, 100)); e.push((b, c, 90));
    }
    let r = readings(&e, "一二三四", ReadingOptions::default());
    assert_eq!(r.len(), MAX_WORD_READINGS);
    assert_eq!(r[0], "a c e g");
}
#[test]
fn unknown_char_yields_nothing() {
    assert!(readings(&dict_hang(), "行某", ReadingOptions::default()).is_empty());
}
```

（夹具音节须在 `STANDARD_SYLLABLES` 里；`readings_are_capped` 若用的 `a/b/c…` 不是合法音节，换成合法音节如 `a/e/o/ai…` 并同步断言。）

- [ ] **Step 2: 确认失败** — `cargo test -p wind-engine --lib generate`，编译失败。
- [ ] **Step 3: 实现**（见 Interfaces 的实现要求；人名替换只在首个前缀未被覆盖时做）。
- [ ] **Step 4: 确认通过** — `cargo test -p wind-engine --lib generate` 全部 PASS（原有用例不变）。
- [ ] **Step 5: 提交**（`generate.rs`、`generate_tests.rs`、`surnames.txt`（先 `git add`），信息：`feat(pinyin): 注音为未定多音字位补常用备选读音，人名首字按姓氏读`）

---

### Task 3: 打通到 `dict.encodeWords`

**Files:**
- Modify: `wind_input/crates/wind-engine/src/engine.rs`（`Engine` trait，`generate_word_pinyin` 旁 :325）
- Modify: `wind_input/crates/wind-engine/src/pinyin/mod.rs`（:5145 的实现旁）
- Modify: `wind_input/crates/wind-engine/src/manager.rs`（`generate_words_pinyin` 旁 :6769）
- Modify: `wind_input/crates/wind-webdata/src/lib.rs`（`web_dict_encode_words`、`encode_texts_all`）
- Test: `wind_input/crates/wind-engine/tests/engine_manager.rs`（`generate_words_pinyin_matches_one_by_one` 旁）

**Interfaces:**
- Consumes: Task 2 `generate_word_readings`、`ReadingOptions`。
- Produces:
  - `Engine::generate_word_readings(&self, word: &str, opts: ReadingOptions) -> Vec<String>`，默认实现 `self.generate_word_pinyin(word).into_iter().collect()`；拼音引擎调 `generate::generate_word_readings`。
  - `EngineManager::generate_words_readings(&self, schema_id: &str, texts: &[&str], opts: ReadingOptions) -> Vec<Vec<String>>`（同序等长）。
  - `dict.encodeWords` 新增可选参数 `polyphone: bool`（默认 true）、`asName: bool`（默认 false）；拼音方案的 `allCodes[i]` = `generate_words_readings` 结果，空时回退反查表 `gen_pinyin` 的单读音；`codes[i]` = `allCodes[i][0]`。`encode_texts`（`dict.encode` 用）仍只要主读音，传 `alternates: false`。

- [ ] **Step 1: 写失败测试**（真实词库，缺词库时跳过，同文件既有写法）：`generate_words_readings("pinyin", ["银行", "行人"], default)` → `["银行"]` 的结果只有一个读音且等于 `generate_words_pinyin` 的结果；`"行人"` 首个读音等于 `generate_words_pinyin` 的结果。
- [ ] **Step 2: 确认失败** — `cargo test -p wind-engine --test engine_manager generate_words_readings`。
- [ ] **Step 3: 实现**。
- [ ] **Step 4: 确认通过** — `cargo test -p wind-engine -p wind-webdata`，PASS。
- [ ] **Step 5: 提交**（信息：`feat(webdata): dict.encodeWords 拼音支持多读音与人名选项`）

---

### Task 4: 评测固化与阈值定值

**Files:**
- Create: `wind_input/crates/wind-engine/tests/pinyin_regen_eval.rs`（`#[ignore]`）
- Modify: `wind_input/crates/wind-engine/src/pinyin/generate.rs`（`COMMON_READING_RATIO` 终值）
- Modify: `docs/design/universal-dicts.md` §6.5（记录终值与结果）

**Interfaces:**
- Consumes: Task 3 `generate_words_readings`。

- [ ] **Step 1: 写评测** — 读 `build_dev/data/schemas/pinyin/ext/*.dict.yaml`（缺目录时打印跳过），按词（≥2 字）汇总原拼音集合（`lue`↔`lve`、`nue`↔`nve` 归一），去拼音后 `generate_words_readings("pinyin", …)`，分别在 `alternates=false/true` 下打印：每库与总计的「主读音命中率」「任一读音命中率」「平均读音数」。环境变量 `PINYIN_EVAL_RATIO` 存在时覆盖阈值（为此 `COMMON_READING_RATIO` 的读取经一个 `fn common_reading_ratio() -> f64`，测试构建下读环境变量，生产恒用常量；或改为构建索引时传参——二选一，选改动小的）。
- [ ] **Step 2: 跑基线** — `cargo test --release -p wind-engine --test pinyin_regen_eval -- --ignored --nocapture`；`alternates=false` 的主读音命中率必须 ≈96.7%（spec §6.5 基线，允许 ±0.1）。
- [ ] **Step 3: 扫阈值** — `PINYIN_EVAL_RATIO` 取 0.02 / 0.05 / 0.1 / 0.2 / 0.3，记录任一读音命中率与平均读音数；选「平均读音数 ≤1.5 前提下命中率最高」的值写入常量。
- [ ] **Step 4: 写结果** — spec §6.5 补一张表（阈值 × 命中率 × 读音数）与选定值。
- [ ] **Step 5: 提交**（信息：`test(pinyin): 细胞词库重注音评测，定常用读音阈值`）

---

### Task 5: 设置端开关与备选读音权重（wind-setting）

**Files:**
- Modify: `/home/dufeng/develop/windinput/wt-udict/wind-setting/src/pages/dict/state.rs`（`io_weight` 附近新增两个信号；`encode_word_batches` 传参；`zip_codes` 返回主码标记；`import_word_list` 的 TSV 权重）
- Modify: `/home/dufeng/develop/windinput/wt-udict/wind-setting/src/pages/dict/user_libs.rs`（分库导入同样传参，复用同一组信号或其镜像）
- Modify: `/home/dufeng/develop/windinput/wt-udict/wind-setting/src/pages/dict/dialogs.rs`（权重行 `io_weight_row` 旁加两个勾选框，只在纯词列表时可见）
- Modify: `/home/dufeng/develop/windinput/wt-udict/wind-setting/src/pages/dict/wordlist.rs`（`to_tsv` / `import_batches` 支持逐行权重）
- Test: 上述文件既有测试模块

**Interfaces:**
- Consumes: Task 3 `dict.encodeWords` 参数 `polyphone`、`asName`。
- Produces:
  - 信号 `io_polyphone: Signal<bool>`（默认 true）、`io_as_name: Signal<bool>`（默认 false）。
  - `zip_codes(words, v) -> Result<(Vec<(String, String, bool)>, usize), String>`：第三项 = 是否该词的首个码。
  - TSV：首码行用用户填的权重，其余行用 `max(1, 权重 / 2)`。
- 文案：「多音字生成备选读音」（tooltip：拼音方案有效；没法从词典确定读音的多音字，额外生成常用读音，权重减半）、「按人名处理」（tooltip：拼音方案有效；首字按姓氏读音，如 曾→zeng、单→shan）。新 label 若触发设置项拼音检索表用例变红，按该用例提示重算（见仓内既有说明）。

- [ ] **Step 1: 写失败测试** — `zip_codes` 标记首码；`to_tsv` 首码行 1200、备选行 600；导入时 `dict.encodeWords` 调用参数带 `polyphone: true, asName: false`，勾选「按人名处理」后为 `asName: true`。
- [ ] **Step 2: 确认失败**。
- [ ] **Step 3: 实现**。
- [ ] **Step 4: 确认通过** — `CARGO_TARGET_DIR=/home/dufeng/.cache/wi-tgt-udict-setting cargo test`，与基线对比无新增红。
- [ ] **Step 5: 提交**（信息：`feat(dict): 纯词表导入可选多音备选读音与人名处理，备选读音权重减半`）

---

## 收尾

- [ ] WindInput：`cargo clippy -p wind-engine -p wind-webdata --all-targets -- -D warnings`；`cargo test -p wind-engine -p wind-webdata -p wind-coordinator --no-fail-fast` 全绿。
- [ ] wind-setting：`cargo clippy --all-targets` 无新增告警；`cargo test` 无新增红。
- [ ] `docs/architecture/candidate-behavior-changelog.md` 顶部加条目（拼音纯词表导入的读音数变化，回退：导入时关闭「多音字生成备选读音」）。
- [ ] 与 spec 的差异：§6.2「备选读音降一档」在 P3 权重档位落地前，导入路径先按「权重减半」实现；§6.3 的 `category: name` 词库头随 P4 通用词库格式实现。
