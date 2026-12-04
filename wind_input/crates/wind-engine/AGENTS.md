<!-- Parent: ../../AGENTS.md -->
<!-- Updated: 2026-07-06 -->

# wind-engine

## Purpose
输入引擎层：把用户编码转成候选词。Schema 驱动的引擎工厂——按方案 TOML 的 `engine_type` 构建四类引擎（拼音（含双拼）/ 码表 / 混输 / 英文），由 `EngineManager` 统一懒加载、切换并分发 `convert`。下游消费 wind-config（方案定义）、wind-dict（词库查询）、wind-store（用户/临时词频），上游被 coordinator 调用。
从词库到候选的全链路现状文档见 [docs/architecture/engine-candidate-pipeline.md](../../../docs/architecture/engine-candidate-pipeline.md)。

## Key Files
| File | Description |
|------|-------------|
| `src/lib.rs` | 对外导出：`EngineManager`、`Engine`/`ExtendedEngine`/`ConvertResult`/`EngineType`、四类引擎、`FreqSettings`/`FreqStrategy` |
| `src/engine.rs` | `Engine`/`ExtendedEngine` trait 与 `ConvertResult`（候选 + preedit + 上屏/分段语义字段）；trait 默认方法把顶码、造词出码、扩展词库热插拔做成可选能力 |
| `src/manager.rs` | `EngineManager`：方案注册表 + `build_engine` 工厂。懒加载、`switch_schema`/`cycle_schema`、`reload_from_config`/`invalidate_schema` 热更新、override 层深合并、主码表反查索引、双拼韵母键集、词频设置解析 |
| `src/freq_rerank.rs` | 词频重排（排序独立维度，**绝不改 weight**）：码表/混输 `rerank_codetable_usedfirst`（档位感知永久 used-first）、拼音 `rerank_pinyin_positional`（位置提升模型 `target_pos = base_pos / 2^count` + 层级保护；**整句不再豁免**）。由 coordinator 在引擎排序后调用 |
| `src/pinyin/mod.rs` | `PinyinEngine`：精确 → Viterbi 整句 → DAG 子短语 → 前缀补全 → 简拼/混合简拼 → store 造词层 → 简拼前缀回退，按层级排序（完整 >> 子短语 >> 前缀 >> 模糊）。子模块 `dag`/`viterbi`/`lattice`/`scorer`/`fuzzy`/`syllable`/`shuangpin`/`generate`/`parser`/`mixed_abbrev` |
| `src/codetable/engine.rs` | `CodeTableEngine`：经 `DictManager`(CompositeDict) 精确 + 前缀查询；全码自动上屏、顶码、`clear_on_empty_max` 等上屏策略（`CommitOptions`） |
| `src/mixed/engine.rs` | `MixedEngine`：持码表主 + 拼音次 + 可选英文子引擎，分档加权合并（码表精确 +boost、短语 +1M、英文精确 +500K、前缀 +500K，拼音 ÷100 降档）；**拼音否决统一入口 `pinyin_vetoes_commit`**（否决①粗粒度默认关 / ②词强度默认开，满码/顶码/显示态复评三通路共用）；超码长走 `convert_overflow`（`pinyin_only_overflow` 分流），归属由 `codetable_owns_overflow` 四条判据裁决 |
| `src/english.rs` | `EnglishEngine`：码表引擎薄包装（词库 code 列小写化，大小写不敏感前缀匹配），独立方案或被混输懒加载（`schema.mix.enable_english`）；`convert` 在含分词符时三路合并（合并而非劫持）：原路径 → **词组分段** → **剥离分词符再查**，按 text 跨三路去重。剥离那路只收「text 含分词符或多词」的命中——不设闸的话 `p'o` 剥成 `po` 会把 pocket/pod/poem 一屏普通单词补全灌进来，分段候选挤不进 `max_candidates` |
| `src/english_phrase.rs` | 英文词组分词（t42）：`'` 切段、每段打前缀、允许跳词。**按候选 `text` 的空格切词，不读 `code`**（默认词组两种编码并存，共同前缀式的 code 里没有后段词）。`LazyPhraseIndex` 懒建 + 后台预热 + 可作废（词库热摘不重建引擎）+ **落盘 mmap**（`<cache>/<方案键>/phrase-<指纹>.wphr`，指纹＝各启用层 `DictLayer::entries_digest` + `ENGLISH_PHRASE_INDEX_TAG`，进文件名而非 `.fp`，故热摘后取另一份、启用回来复用；>3 MB mmap、扫描前后指纹不等不落盘；收词/小写化语义一改要把 tag +1）。堆版与 mmap 版是同一份字节镜像、同一套查找代码。排序 `weight → 跨度 → 文本`，主键必须是 weight（协调器会统一重排） |
| `src/english_merge.rs` | 英文候选混入（中文侧有候选时**只收精确命中**，可按长度补前缀；为空时给一页补全）：配置按引擎分——`schema.codetable.english_merge`（`enable`/`min_length`/`block_commit`/`block_commit_on_word`/`complete_min_length`/`exact_position`/`complete_position`/`max_count`，可经方案级 `[engine.codetable.english_merge]` 覆盖）与 `schema.pinyin.english_merge`（无 `block_commit`），由 `manager::english_merge_cfg` 分流折叠成 `Effective`；取哪些走 `select`、否决走两级 `vetoes_commit`（前缀级 `has_any` / 成词级 `has_word`，门槛 `veto_min_length`），**混输也调这两个**（`schema.mix.english_*` 折成同一形态）。合并接在 `manager.rs` 的三条通路，混输的合并仍走自己的 `truncation_tier`（见该模块文档）；两项位次由协调器 `place_english_after_common_exact` 应用 |

## For AI Agents

### Working In This Directory
- **引擎构建唯一入口是 `manager.rs::build_engine`**：读方案 TOML（用户目录 > 安装目录，再深合并 `schema_overrides/{id}.toml`），按 `engine_type` 分派；mixed 递归构建 primary/secondary 子引擎，但**英文子引擎不递归构建**——它经 `EnglishProvider` 回调借 `engines["english"]` 那一个实例（英文引擎带一张随用户词库增长的词组分词索引，靶机 18 万条时每份 12.7 MB，各建一份是纯浪费）。新增方案字段须在此解析，并考虑是否需在 `reload_from_config` 热更新（否则改设置要重启才生效）。
- **码表行为分层（仅码表有 override）**：上屏等行为解析顺序为 方案 `schema_overrides/{id}.toml [codetable]`（带 `enabled` 总开关，逐字段 `Some` 覆盖）> 全局 `schema.codetable` > 内置默认；统一经 `CodetableGlobal::resolved()` / `resolve_codetable()`。拼音、混输**无方案 override**，只读全局 `schema.pinyin` / `schema.mix`。混输的码表类行为继承主码表 `schema.codetable`。调频/造词全局唯一按引擎分（`schema.codetable.frequency` / `schema.pinyin.frequency`）。详见 `docs/redesign/schema-config-layering.md`。
- **词频是与 weight 解耦的独立维度**：引擎 `convert` 只产出基础权重候选；`freq_rerank` 是 coordinator 排序后调用的纯函数，**不得在引擎内改 weight 做词频**。两套语义（码表永久 used-first / 拼音衰减褪色）不可混用。
- **拼音 vs 码表的根本差异**：拼音走连续解码（DAG 分词 + Viterbi 打分 + 层级排序，节点分取自词条自身的词典权重），码表只做 `DictManager` 精确 + 前缀查表无评分。匹配层级的**唯一真相**是 `wind_candidate::cmp_match_layers`（`is_abbrev`/`is_prefix`/`is_partial`），引擎层、协调器 `candidate_display_order`、`freq_rerank` 三处统一调用它，勿再各写一份。
- **「层级」与「来源」必须分开**：层级键是布尔的，等价于「惩罚 = ∞」，只该用于结构性的匹配质量差异。召回**来源**（模糊音 `is_fuzzy`、用户词 `meta.is_user_dict`）一律走 weight 上的惩罚/加成，不得塞进 `cmp_match_layers`。`is_fuzzy` 曾是其首要键，真实词库下把模糊候选整体压到 200 名开外（`si` 下「是」第 231 位，而生产候选上限 50~300），模糊音在拼音/混输/临拼三条路径上全部等价于未实现；现改为 `FUZZY_WEIGHT_SCALE` 折扣。同理 `is_prefix` 被静态短语、`is_fuzzy` 被用户词简拼借作「沉底」标记都已拆出独立字段（`is_promoted_completion` / `is_abbrev`）——**要沉底就加自己的字段，别借现成的布尔**。
- **整句词图的来源有两个，不是一个**（S2，2026-09-23）：系统词库走 `self.dict`（`CachedDict`），
  用户上屏过的词（用户词 + 临时词）走 `store_layers` + `lattice::add_store_nodes`（全拼段）/
  `add_store_abbrev_nodes`（②b 的简拼段，查用户层简拼索引），由 `schema.pinyin.sentence_uses_user_words`
  把关（**默认 true**，2026-09-28 起；此前默认 false）。三条建图通路（②主 / ②b 混合 / ②c 残码）各在
  `build` 之后追加一次，全拼降级支路刻意不接。**收用户词与临时词、不收草稿层**（滑窗草稿会造大量杂词；
  临时词曾被一并挡掉，系统库没有的「拜城县」手打过后 `bcxrmzf` 整句仍不认），
  **`boundary == 0` 不进图**（与 `build` 的降级放行相反：整句节点必须有真值切分），
  **同词同起点取 `log_prob` 较大者**（GH#93 要的是「我调过的权重整句也得认」）。
  曾经默认关的原因：用户词进图会换掉唯一那条整句，默认仍是露 1 算 1（赢者通吃）、且用户词
  weight 标定只做了截断没做分布对齐——这些是已知局限，不再作为默认值的否决理由。只在
  `use_smart_compose`（智能组词）开着时才生效，设置页的 `enabled_when` 因此挂在它上面。
- **整句 N-best**（2026-09-23）：`Viterbi::decode_nbest` 在 `dp[i]` 上保留 top-K（带 `prev_idx`），
  **K=1 与原解码逐位相同**；有 grammar（`decode_beam`）时只返回 1 条。`schema.pinyin.sentence_count`
  （露几条）/ `sentence_max_count`（算几条，= 切换键的池子）由 `Config::sentence_counts` 夹到
  `1..=SENTENCE_COUNT_LIMIT(8)` 且池不小于露。只接②主通路，②b / ②c 仍各一条。按文本去重后计名次，
  `Candidate::sentence_rank`（0 = 非 N-best 整句）；池子在 `ConvertResult::sentence_pool`，**只在 K>1
  时非空**——协调器靠「池子 ≥ 2 条」判断切换键该不该吃。部分可达路径 `log_prob = NEG_INFINITY`
  的旧语义必须保留（曾改成 `dp[end]`，部分解就抢了首选）。混输辅助引擎在 manager 里钉成 1/1。
- **评测看界面序，不看引擎序**：`convert` 的顺序不是用户看到的顺序——协调器以
  `wind_candidate::candidate_display_order`（消费长度为首键）整体重排。只吃掉前缀的部分候选在引擎序里
  能压住整串匹配、界面上恰好相反（`baichx` 下「拜城县」引擎序第 72、界面第 1）。`tests/pinyin_eval.rs`
  出两张表：引擎序（历史基线，limit 10）与界面序（limit 300 → 同一比较器 → 同文去重，与协调器实测
  逐条对拍一致）。E 类（短简拼 `zhge`/`zhy`/`baichx`）只有界面序有意义。
- **整句候选与词库同量纲**：拼音侧 `SENTENCE_WEIGHT_BASE`(3e7) **已退役**（`docs/design/sentence-weight-same-axis.md`，四步全部实施），现为 `sentence_weight()` = `exp(log_prob/n + ln DICT_TOTAL)`，即各词频次的几何平均。整句要降位走 `is_sentence_demoted`（step 6.5「整句让位于精确整词」，把整句压到 `用户词weight - 1`——这是「用户把词加进词库、配再高权重也换不回首选」的修复点）。3e7 只在**码表侧**还活着，且那边的值是 1e6（`codetable/sentence.rs`）。
- **懒加载 + single-flight 构建锁**：`ensure_loaded` 抢方案专属 build_lock 后复查，避免后台预热与首次切换重复熔大词库；不同方案可并行构建。引擎缓存在 `invalidate_schema`/`reload_from_config` 清除；方案常驻策略关着时（`schema.keep_all_loaded = false`，默认）另由协调器的清扫拍子调 `evict_idle` 摘掉闲置 30 分钟的引擎——「最后使用」只在 `ensure_loaded` 快路径打（一次原子读写），保护名单见 `residency_protected`；摘除只清**只属于该方案**的反查索引 / 单字全码表 / 按词查编码用户层槽，不走 `invalidate_schema` 的全清。懒建缓存（单字全码表、按词查编码用户层）另由同一拍子调 `evict_idle_caches` 做 30 分钟闲置释放，**不看**常驻开关；「最后使用」同样记淘汰时钟读数（取表处一次原子写 / 已持锁时顺手写）。
- **`convert` 永不 panic**：引擎错误降级为 `ConvertResult::default()`（空候选），勿在热路径用会 panic 的 `unwrap`。锁中毒统一 `unwrap_or_else(|e| e.into_inner())`。
- **扩展词库热插拔**：`set_dict_enabled` 直接翻 `codetable-extra-<id>` 系统层的 enabled 标志，无需重建引擎；启用集变化会失效反查索引（编码提示依赖启用词库合并）。
- **混输拼音否决默认值三处同源**：`auto_commit_block_on_pinyin` / `block_commit_on_pinyin_word` / `pinyin_only_overflow` **均默认开**——`MixConfig::default()`（mixed/engine.rs）、`MixGlobal::default()` + serde default（wind-config/config.rs）、`data/config.toml [schema.mix]` 三处必须一致，改默认须同步全部三处。**默认以 L1⊕L2 为准**（L2 覆盖 L1，即 data/config.toml 的值）。前两者曾漂移过（`MixConfig` false vs 另两处 true / `pinyin_only_overflow` L1 false vs L2 true），后果分两层：引擎单测跑在现实中不存在的配置下；且 `Config::preset_for_pruning` 拿 L1⊕L2 判「用户值是否等于默认」，L1/L2 不一致时该判据会开始吃用户配置。
- **★ 混输上屏有三条通路，任何否决开关必须三处都接**：① `convert` 的满码上屏（`should_commit`）、② `recheck_auto_commit` 的显示态复评、③ `handle_top_code` 的顶码。**协调器让顶码先于候选刷新执行**（`coordinator.rs` 字母键臂），所以第三条漏读一个开关，该开关对超码长输入就等于完全失效——而它在满码路径上工作正常，日志与设置页均无痕迹。已因此栽过两次：`pinyin_only_overflow` 只被 `convert` 读（youyoud→顶出「变凉」，补否决⓪）、`auto_commit_block_on_english` 只有前两个使用点（github 打到第 5 键顶出「不算」，补否决③）。`coordinator.rs` 那道「显示首选是拼音/英文就放弃顶码」的保护指望不上：码表精确 +1e7 vs 英文精确 +500K，非码表候选永远排不到第一。
- **★ 超码长归属 `codetable_owns_overflow` 有四条判据，前三条问「谁解释得了整串」（前 N 码是精确全码 / 拼音主张不了 / 英文无精确整串词条），第四条问「这串还算不算中文」（拼音至少交得出候选）**。第 2 与第 4 条方向相反，两头夹出「还在中文语境里、但拼音接管不了整串」的窄带（`yijga` 出得来「以」却只解释 2/5，落在带内；`github` 什么都出不来，落在带外 ⇒ 候选留空让用户上屏原码）。判据 3、4 是 `github` 回归的修复：前者管开着英文词库的场景（码表精确 +1e7 压掉英文 +500K），后者管关着的场景。**该函数被顶码 ⓪ 与候选装配共用，加判据时两边都要重估**：判据 4 对顶码无影响（⓪ 需 `has_pinyin`，为 false 时整条不成立），判据 3 与顶码侧的 ③ 是不同维度（③ 是上屏否决开关、默认 false；判据 3 管候选归属、不读任何开关）。
- **★ 回捞的前缀候选是「码表候选带 `consumed_length` 的唯一出口」**：它只解释得了前 N 码，不标的话协调器 `commit_selected` 的 `partial = consumed > 0 && consumed < total` 恒为 false ⇒ 按「消费整串」上屏，选中即把尾码吃掉（`yijga` 选「就是」→ `a` 消失）。协调器侧两处原本依赖「码表恒 0 ⇒ 永不部分匹配」的判据已随之对齐：`build_candidates` 的分段续转改看**最后一段来源**、`learn_phrase_on_commit` 对全段码表显式跳过。改这条务必回头核那两处。
- **★ 上屏三通路的「英文守护」在 `EngineManager` 上有第二份实现，改一处要想到另一处**：英文混入（`schema.codetable.english_merge` / `schema.pinyin.english_merge`）把同一套否决接在 `manager.rs` 的 `convert` / `recheck_auto_commit` / `handle_top_code` 三个方法上——那里是三条通路的**共同收口点**。⚠️ 否决只对码表侧有意义（拼音无满码上屏/顶码），故 `Effective::block_commit` 在拼音侧恒 `false`。混输的那份（`schema.mix.*`，接在 `MixedEngine` 内部）与它**互不接管**、按引擎类型分流（`english_merge_ctx` 显式排除 Mixed/English），故两份不会叠加生效。判据同源要求不变：三处都必须叠「英文确有候选」。
- **顶码否决必须叠「对方确有候选」**：⓪ 叠 `has_pinyin`、③ 叠 `english_blocks_commit`（`english_merge::vetoes_commit`，查英文词库）。只看开关就禁顶码会把「顶码抢了别人的活」修成「谁的活都没人干」——纯五笔溢出串（`aaaab`）在 `pinyin_only_overflow=true` 下 overflow 侧只查拼音、同样交不出候选，用户卡在既不上屏又无候选的长串上。③ 天然满足（英文按前缀确有词条：中文侧为空时 overflow 的前缀补全交得出候选）。③ 还须放在 `if let Some(sec)` 块**外**：英文守护与拼音子引擎无关，纯码表+英文混输也要生效。

### Testing Requirements
- 纯逻辑，host 可跑：`cargo test -p wind-engine`（单元测试 + `tests/engine_manager.rs` 集成测试；部分用例读 `data/schemas/` 真实数据文件）。
- 传递依赖的 wind-dict 仅在 `cfg(windows)` 下引入 `windows` crate；本仓开发机即 Windows，host 直接构建/测试即可，无需交叉编译或上设备。

## Dependencies

### Internal
- `wind-candidate` — `Candidate`/`CandidateSource`/`better` 排序
- `wind-dict` — `CachedDict`、`DictManager`/CompositeDict、`SystemDictLayer`/`StoreUserLayer`/`StoreTempLayer`、wdat/wcmt mmap
- `wind-store` — redb 用户/临时词库与词频记录（`FreqRecord`/`FreqProfile`）
- `wind-config` — `Config`、`schema::Schema`/`DictSpec`、`CodeCommitConfig`、`PinyinGlobalConfig`

### External
- `tracing`（日志）、`anyhow`/`thiserror`（错误）、`serde`/`serde_yaml`/`toml`（方案与 override 解析）

## 全局约束
- 引用根 `AGENTS.md`：INFO 级日志只记方案 id / 条目数 / key 数，**不得含候选文本、用户输入或词库内容**；改完跑 `cargo fmt`。

<!-- MANUAL: 此行以下为人工补充区，重新生成时保留 -->
