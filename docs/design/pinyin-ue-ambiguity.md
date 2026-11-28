# 全拼 n/l 后 `ue` 的两种读法（üe 与 `u|e`）

n/l 后的 `ue` 既可能是 üe（`lue` = 略、`nue` = 虐，词库键 `lve`/`nve`），也可能是 `lu|e`、`nu|er`
（路额、鲁尔、努尔哈赤）。v→u（jqxy 后）无损，`ue`→`ve` 有损。规则实现见 `pinyin/spelling.rs`。

## 现行做法：补跑 + 整句联合比分

引擎里音节就是 `input[p..q]`，词典点查、step 1～6.5、词图、造词码都把击键切片直接当词库键，
所以没做「别名音节」，而是：

1. 主路径照旧把 `ue` 改写成 `ve`（üe 读法，编码栏仍是 `lve`）。
2. 输入含 n/l 后的 `ue` 时，对「保留这几处 `ue`」的击键串再转换一遍（`ConvertOptions::keep_ue`，
   `PinyinEngine::convert_with_ue_alias`）。至多 3 处逐一组合（≤ 7 遍），更多处只跑全保留与各保留一处。
3. 各遍之间比 step 2 首位整句的路径总对数分（`ConvertResult::sentence_log_prob`，覆盖更长者优先，平手归
   üe），分高者作底稿，编码栏跟底稿。weight 是几何平均，词数不同的路径不可比，不能拿来比。
4. 其余遍的候选按 `merge_alt_reading` 并入：词典词按权重插进同消费长度一组，引擎合成的整句压到组尾。
5. 手打 `v` 或 `'`（`lver`、`lu'e`）是明确读法，不补跑。双拼不受影响。
6. 加词 / 导入 / 删除规则不改写 `ue`：按词的读音挑形态（`Engine::resolve_code_form`：读音表认可的优先，
   üe 先试），码里自带空格的看 `u`、`e` 间有无边界，都读不出就保持用户写法。

## 已知局限

- `lue` 的 `lu|e` 备选靠词权重竞争，排得靠后（路额约第 5）。
- 只有 step 2 首位整句参与联合比分；2b/2c（残码整句）与 N-best 后位整句不参与。
- 含 `ue` 的输入多跑 1～7 遍转换。
- 补跑那遍的候选码是保留 `ue` 的字面形态，`normalized_typed` 会把它改成 `lve`，hint 对不上读音，不给提示。

## 后续更合理的方案：图级别名

在切分图里给 `lue`/`nue` 加一条别名边（击键 `lue` ↔ 词库键 `lve`），由词图打分器一并选，省掉补跑与底稿比分。
要穿过的查词路径（每处都得把「击键切片」与「词库键」分开）：

- `SyllableTrie::match_at` / `Dag` / `SegGraph`：别名边不进主切分 `maximum_match`（同纠错边）；
- `LatticeBuilder::build` / `fuzzy_spans`（已有 `canon` 机制可复用：节点的词库码 ≠ 所打码）、`add_store_nodes`；
- step 1 精确查词与前缀补全、`lookup_with_fuzzy_in` / `fuzzy_codes`；
- 简拼与混合简拼（`add_abbrev_nodes`）、2c 残码整句；
- `recall_full_pinyin`、纠错召回、`hint_align`；
- `compute_composition` / `build_raw_preedit`（编码栏显示 `lue` 还是 `lve`）与造词码 `learn_code`。

难点是 `fuzzy_config.any_enabled()` 一类早退门、以及按击键判是 `u` 还是 `v` 的信息要一路带到词图。
