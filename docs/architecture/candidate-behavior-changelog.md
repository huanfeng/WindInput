# 候选行为变更记录

> 用户反馈「某个词以前排第 1、现在排第 2」「以前会自动上屏、现在不会」时，先查这里。
> 每条记录一次**用户能感知到的**候选行为变化：哪些输入受影响、前后对比、由什么条件触发、
> 用哪个配置能回到旧行为、哪个测试钉住了新行为。
>
> **什么时候要写**：改动影响候选的**有无、先后、条数、上屏时机**（自动上屏 / 顶码 / 满码清空），
> 涉及引擎（`wind-engine`）、候选模型（`wind-candidate`）、协调器装配与排序
> （`wind-coordinator/src/handle_candidate.rs` 等）、词频重排、英文 / 短语 / 联想混入。
> 纯重构（输出逐条不变）、仅修崩溃、仅改日志不用写。
>
> **怎么写**：与改动同一分支提交；新条目加在最上面；提交 hash 写合入 main 的合并提交
> （rebase 后会变，合入后再填）。排序口径本身仍以 [candidate-sorting-rules.md](candidate-sorting-rules.md)
> 为准，本文件只记「哪次改了什么」。

条目格式：

```
## 日期 · 标题（版本）
- 合入：<合并提交>；范围：<方案类型 / 模式>
- 变化：<输入> 前：… → 后：…（每类各举一两个真实输入）
- 触发条件：<出厂即生效 / 需开某开关 / 某配置组合>
- 回退旧行为：<配置键 = 值>，没有则写「无（设计变更）」
- 钉住的测试：<测试文件::用例>
- 来源：<论坛 tNNN / GH#NNN / 内部>
```

---

## 2026-12-26 · 移动端展开页：纠错的词可按读法分开看（0.137）

- 变化：候选里有触点纠错（或双拼键对纠错）得来的词时，展开页左栏首条从默认读法换成「全部」，
  其后多出所打的那串（只看没纠错的）与各个纠正后的读法（只看那一种，至多 3 种）。例：`gao` 的 g
  按偏 → 左栏「全部 / gao / hao / …」。不点左栏时候选与之前逐条相同。
- 触发条件：拼音类方案（不含九宫格）、候选里有改写得来的纠错候选。
- 回退配置：无（只多了可选的筛选项）。
- 钉住的测试：`wind-mobile/src/touch_tests.rs::leading_readings_split_typed_and_corrected`。

## 2026-12-25 · 移动端九宫格：按偏的键可纠（需手动开）（0.137）

- 变化：九宫格下宿主报了键几何与落点时，落点偏向邻键的那一键换成邻键的数字再解一遍，结果作为
  纠错候选并入（`94` 的 4 按在靠 5 一侧 → 多出 `95` 的读法）；占首选的门槛同 26 键的触点纠错。
- 触发条件：移动端邻键纠错开着且 `input.correction.proximity.keypad` 开（默认关）；缓冲两键以上、
  全是 `2`–`9`；仅触摸按键。
- 回退配置：`input.correction.proximity.keypad = false`（默认即是）。
- 钉住的测试：`wind-mobile/src/touch_tests.rs`（`keypad_touch_off_center_recalls_neighbor_key_word`、
  `keypad_touch_recall_is_off_by_default`）。

## 2026-12-25 · 移动端：按落点纠正按偏的键，证据足时可占首选（0.137）

- 变化：宿主报了键几何与按键落点时，落点偏向邻键的那一键会按邻键再解一遍，结果作为纠错候选并入
  （权重按偏离程度折算）。打出来的是合法拼写也能纠（`gao` 的 g 按在靠 h 一侧 → 「好」）。折算后仍
  领先原串最高的整串候选 `e^takeover_margin` 倍的，不受「纠错候选不占首选」限制。
- 触发条件：同上一条的开关；仅全拼、缓冲两键以上且全小写；仅触摸按键（宿主调 `press_at`）。
  不报落点的宿主（桌面）行为不变。
- 回退配置：`mobile.correction.proximity = false`。
- 钉住的测试：`wind-engine/src/touch_tests.rs`、`wind-mobile/src/touch_tests.rs`
  （`touch_off_center_recalls_neighbor_word` 等）、`wind-engine/tests/it/proximity_eval.rs` 的触点用例。
- 评测（`touch_eval_report`）：落点标准差 0.2 键宽时目标词首选 83.2%→94.0%、首页 87.0%→99.5%；
  全按对的词首选 95.6%→95.4%。详见 docs/design/key-proximity-correction.md §6.2。

## 2026-12-25 · 码表：空码时按邻键纠错（0.137）

- 变化：码表方案（不含混输）打出的码没有任何候选时，把其中一键换成邻键再查，精确命中的作为纠错
  候选给出（至多 5 条，带纠错标记）。触屏只换落点偏向邻键的那一键；实体键盘每一位都试。有了
  这些候选，「满码空码清空」不再清这一串；它们不参与自动上屏与顶字。
- 触发条件：邻键纠错开着（桌面默认关、移动端默认开）且 `input.correction.proximity.codetable`
  开（默认关，需用户自己打开）；码长 2–8、全小写字母。
- 回退配置：`input.correction.proximity.codetable = false`。
- 钉住的测试：`wind-engine/tests/it/proximity_eval.rs`（`codetable_empty_code_*`）、
  `wind-mobile/src/touch_tests.rs`（`codetable_*`）。

## 2026-12-25 · 移动端：触点纠错按个人的落点习惯修正（0.137）

- 变化：核心给每个键记一个落点均值（只学随上屏离开缓冲的按键），触点纠错判断「按偏没有」时
  按这个均值而不是键的几何中心。习惯性偏着按的用户，纠错候选会更准、更少误出。
- 触发条件：宿主报触点、邻键纠错开着且 `input.correction.proximity.adaptive` 开（默认开）；
  学够几十个样本后才明显起作用。
- 回退配置：`input.correction.proximity.adaptive = false`；已学的模型可在设置里清空
  （Android：纠错与提示 →「清空按键习惯」）。
- 钉住的测试：`wind-engine/src/touch_tests.rs`（`model_*`、`*graduate*`）、
  `wind-engine/tests/it/proximity_eval.rs`（`adaptive_offset_*`）。
- 评测（`touch_bias_eval_report`）：系统偏移 (0.15, 0.10) 键时首选 88.3%→91.8%、首页 93.0%→97.2%；
  无系统偏移时持平。详见设计文档 §6.4。

## 2026-12-25 · 全拼：漏按、多按一个键可纠（0.137）

- 变化：某个音节少了一个字母（`zhogguo`）或多了一个字母（重复按键 `zhongguuo`、蹭到邻键），且
  打出来的不是合法拼写、也不是合法输入打到一半的样子时，按纠正后的出候选；待遇同邻键错拼
  （带纠错标记、不占首选）。
- 触发条件：邻键纠错开着（桌面默认关、移动端默认开）且 `input.correction.proximity.slips` 开
  （默认开）。仅全拼。
- 回退配置：`input.correction.proximity.slips = false`。
- 钉住的测试：`wind-engine/src/pinyin/correction_tests.rs`
  （`slips_accept_only_spellings_no_legal_input_passes_through`）、
  `wind-engine/tests/it/proximity_eval.rs`（`slips_recall_extra_and_missing_key`）。
- 评测（`slip_eval_report`，标准档）：打对的全拼 1000 条、简拼 3000 条首页逐条不变；漏一键首页
  16.9%→20.6%，重复一键 0%→21.8%，蹭到邻键 0%→15.9%。详见设计文档 §6.3。

## 2026-12-25 · 双拼：键对按反了先后可纠（0.137）

- 变化：双拼击键串里恰有一个键对拼不出音节、而这对键对调后拼得出时（小鹤 `owmf` → `womf`
  「我们」），按对调后的再解一遍，结果作为纠错候选并入，排在换邻键纠出来的词前面。
- 触发条件：邻键纠错与 `input.correction.proximity.slips`（默认开）都开；触屏与实体键盘都生效。
  键对都拼得出音节的串不变（含对调后也拼得出的，如 `hc` / `ch`）。
- 回退配置：`input.correction.proximity.slips = false`。
- 钉住的测试：`wind-engine/tests/it/proximity_eval.rs`（`shuangpin_swapped_pair_recalls_word`）。

## 2026-12-25 · 双拼：按偏的键可纠（0.137）

- 变化：双拼方案下，触屏按落点纠正按偏的键（同全拼的触点纠错）；没有触点的键盘上，击键串里
  恰有一个键对拼不出音节时，把这对键里的一键换成邻键再解，结果作为纠错候选并入（不占首选）。
- 触发条件：邻键纠错开着（桌面默认关、移动端默认开）。键对都拼得出音节且没有触点证据时不变。
- 回退配置：关邻键纠错。
- 钉住的测试：`wind-engine/tests/it/proximity_eval.rs`（`shuangpin_*`）、
  `wind-mobile/src/touch_tests.rs`（`shuangpin_touch_off_center_recalls_neighbor_word`）。

## 2026-12-25 · 邻键错拼表跟宿主键盘布局走（0.137）

- 变化：宿主报了键几何后，「按偏到邻键的拼写」按这份布局的邻键关系生成，不再固定用内置 26 键。
  标准 26 键布局下结果不变。
- 触发条件：宿主调过 `set_key_geometry` 且布局的邻键关系与内置的不同。
- 回退配置：无单独开关；关邻键纠错即整体关闭。
- 钉住的测试：`wind-engine/tests/it/proximity_eval.rs`（`host_layout_drives_typo_table`）。

## 2026-12-24 · 拼音纠错：按偏到邻键的拼写可纠（邻键纠错）（0.137）

- 变化：全拼下某个音节有一个字母按到了相邻键、且打出来的不是合法拼写时（`nihso`），按纠正后的拼写
  出候选（「*你好」），待遇同换位纠错：带纠错标记、不占首选、不计自动上屏，编码栏保持原文。
- 触发条件：`input.correction.enabled` 与邻键纠错开关都开；桌面默认关，移动端默认开
  （`[mobile.correction] proximity`）。仅全拼；双拼、九宫格、码表不生效。
- 回退配置：桌面 `input.correction.proximity.enabled = false`，移动端 `mobile.correction.proximity = false`。
- 钉住的测试：`wind-engine/tests/it/proximity_eval.rs`（`mobile_default_recalls_adjacent_key_typo`、
  `desktop_default_is_off`、`clean_input_page_unchanged`）。
- 评测（`proximity_eval_report`，界面序）：默认的标准档下打对的全拼 1000 条、混合简拼 3000 条首页逐条
  不变；按错成非法拼写的 788 条首选 0%→15.6%、首页 0%→18.4%。积极档 50.5% / 62.6%，代价是打对的简拼
  首选有 1.9% 被改。详见 docs/design/key-proximity-correction.md §6.1。

## 2026-12-23 · 辅助码可限定 1 位、引导键筛选可任意位置匹配（0.137）
- 合入：c45fe30f；范围：拼音 / 双拼方案的辅助码
- 变化：`any_position = true` 时，`uima` 按引导键后敲 `k` 前：筛掉「是吗」→ 后：保留「是吗」（吗 = `km`）；
  `direct_max_len = 1` 时，双拼 `xlrn` 前：末两位 `rn` 当辅码 → 后：只按拼音解
- 触发条件：需改配置，出厂行为不变
- 回退旧行为：`[schema.pinyin.aux_code]` 的 `any_position = false`、`direct_max_len = 2`（默认）
- 钉住的测试：`handle_direct_aux_tests.rs::{guide_key_any_position_hits_later_char, direct_max_len_one_only_takes_single_letter}`、
  `wind-aux-code/src/filter_tests.rs::any_position_*`
- 来源：GH#505、GH#507

## 2026-12-23 · 新增「小键盘直入临时英文」（默认关）（0.137）

- 合入：待合并；范围：全方案的中文组词态；开关 `input.numpad_temp_english`（默认 `false`）
- 变化：开着开关时，中文组词中按小键盘数字或 `+ - * / .`，前：按 `input.numpad_behavior` 选词或顶屏出字
  （组词 `ni` 时按小键盘 1：follow_main 选第 1 个候选，direct 顶屏出字）→ 后：不选词也不顶屏，保留当前
  编码进入临时英文缓冲，组合区显示 `ni1`；接着按 `+`、`g`、Shift+G 得 `ni1+gG`。字母（Shift 取大写）、
  数字、标点、小键盘字符逐个追加；空格 / 回车 / Shift 松开把整串（原编码 + 已追加内容）一次上屏并回到
  中文空闲；退格删到最后一个字符，删到空回到原编码组词态（候选恢复；页码与高亮回到首页，同主路任何一次
  重建），按 Esc 清空回中文空闲，原编码不恢复。开关关着时一切照旧。
- 触发条件：需开 `input.numpad_temp_english`，且 NumLock 开、不带修饰键、按的是小键盘数字或 `+ - * / .`、
  正在组词（有编码或已转换前缀）；联想态与其它独占模式内不触发
- 限制：不接管的键（方向键等）在模式内无动作，模式与已追加内容保留；Ctrl/Alt 组合会结束本次输入并把按键
  交还应用，已追加内容不保留；模式中途切换中英会丢弃整串（Windows 上按 CapsLock、或把它设成中英切换键
  后短按，同样丢弃）。Shift 松开上屏依赖宿主把它当单击转发：按住期间按过别的键、按住过久或有鼠标点击的
  那次松开不提交；把中英切换键改绑掉之后没有这个出口。这种上屏不进输入统计与上屏历史（重复上屏、加词
  推荐取不到这一笔）。macOS 宿主不上报 NumLock 状态，本功能在 macOS 上不触发（旧版 TSF DLL 同理）
- 回退旧行为：`input.numpad_temp_english = false`（默认）
- 钉住的测试：`wind-coordinator` 的 `numpad_temp_english::{b_enter_keeps_code_and_clears_candidates,
  c_appends_chars_with_caret_at_end, d_backspace_to_empty_restores_composition,
  d2_backspace_twice_restores_step_by_step, d3_after_restore_main_digit_selects_normally,
  e_esc_clears_and_returns_to_idle, j_lshift_keyup_commits_and_stays_chinese,
  j_rshift_keyup_commits_and_stays_chinese, k_numpad_decimal_appends_halfwidth_dot,
  k2_numpad_decimal_triggers_entry, k3_numpad_decimal_numlock_off_does_not_trigger,
  m_space_commits_whole_string, n_enter_commits_whole_string, o_unhandled_key_keeps_mode,
  p_ctrl_combo_ends_composition_and_returns_key, q_assoc_state_does_not_trigger}`、
  `numpad_temp_english_pinyin::{commit_converts_committed_prefix_to_traditional,
  three_segments_commit_with_committed_prefix}` 与
  `numpad_temp_english_unreachable::switch_off_never_enters`
- 来源：内部

## 2026-12-17 · 手动分隔符下拼写纠错照常生效（0.137）

- 合入：待合并；范围：全拼带手动分隔符 `'` 的输入（含混输的拼音侧），双拼不涉及
- 变化：纠错召回原先整步跳过带 `'` 的输入，手动分隔就没有任何纠错候选。`bu'chogn'tu` /
  `bu'chogntu` / `buchogn'tu` 前：「补充」「不出」…，没有「不冲突」 → 后：首选「\*不冲突」；
  `gogn'ping` 前：「干呕」「管够」… → 后：首选「\*公平」，选「\*公」后留 `ping` 续打。
  分隔符是纠错的硬边界：纠错只在 `'` 划定的段内认，`go'gnping`、`x'ai` 不纠；带分隔符、
  打对了的输入首选不变（评测 A–F 类逐条位次不变）。
- 触发条件：开着拼写纠错且命中的规则开着（`gn_ng` 默认关）；分隔符用哪个键按
  `schema.pinyin.separator`（默认 `auto`：`'` 被选词键占着时用反引号），进编码都是 `'`
- 回退旧行为：`input.correction.enabled = false`（或关掉对应规则），无单独开关
- 钉住的测试：`pinyin::tests::{separator_input_keeps_correction, separator_bounds_correction}`、
  `pinyin_correction_sentence::{separator_correction_tops, separator_typed_input_top_unchanged}`、
  `wind-coordinator` 的 `pinyin_correction::separator_correction_tops_with_typed_preedit`
- 来源：GH#444

## 2026-12-16 · 句中纠错音节参与整句（0.137）

- 合入：待合并；范围：全拼（含混输的拼音侧），双拼与手动分隔符不涉及
- 变化：纠错音节前后都有完整音节、整串又不是词条时，多出一条纠错整句。`buchogntu`
  前：「补充」「不」等，没有「不冲突」 → 后：首选「\*不冲突」（编码栏仍为 `bu'chogn'tu`）；
  `womenbuyognqu` 前：首选「我们不哟功能去」 → 后：首选「\*我们不用去」。
  打对的输入不变：纠错整句让位于吃满整串的非纠错词条（`nagni` 仍是「拿给你」），D6 照常。
- 触发条件：开着拼写纠错且命中的规则开着（`gn_ng` 默认关）
- 回退旧行为：`input.correction.enabled = false`（或关掉对应规则），无单独开关
- 钉住的测试：`pinyin::tests::correction_syllable_joins_sentence`、
  `pinyin_correction_sentence::{mid_sentence_correction_tops, typed_input_top_unchanged}`、
  `wind-coordinator` 的 `pinyin_correction::mid_sentence_correction_tops_with_typed_preedit`
- 来源：GH#444

## 2026-12-10 · 特殊方案可展开；展开相关键可被方案覆盖（0.137）

- 合入：待合并；范围：`special:<id>` / z 键引导的特殊模式；展开态 `grid_*` 配置
- 变化：特殊模式下翻页键与主路径一样先展开（需开着 `grid_expand`）。例：五笔 `z` 引导特殊方案，
  原先翻页一次一行，现在展开整屏。辅助码、网址、邮箱、Unicode、生僻字、反查仍不展开。
  另外 `grid_expand` 等 7 个键可在方案 `[candidate]` 里覆盖，如某方案写 `grid_expand = false` 即对它关闭。
- 触发条件：全局 `ui.candidate.grid_expand` 开着；方案覆盖显式声明才生效
- 回退旧行为：无单独开关（覆盖归属活跃方案，写 `grid_expand = false` 会连该方案主路径一起关）；按模式覆盖见设计文档 §10.1「尚未做」
- 钉住的测试：`candidate_grid_tests::special_mode_expands_but_aux_code_does_not`；`schema_ui_fold::grid_expand_*`
- 来源：AtomGit #16

## 2026-12-05 · 「发送到」定向发送不再产生 `cojt` 候选（0.137）
- 范围：桌面与移动端核心的 `cojt`；只影响别的设备用「发送到」定向发来的内容。
- 变化：别的设备用「发送到」发来文字或图片。前：进 `cojt`（图片还要选中后取原图写剪贴板）→ 后：`cojt` 里没有它；
  ≤ 16 KiB 的文字直接写剪贴板并提示，其余（图片、更长的文字）原格式存到接收目录并提示。普通的「同步剪贴板」广播内容仍进 `cojt`。
- 触发条件：需开「同步剪贴板」；不再受接收方「同步图片」开关限制。
- 回退旧行为：无（设计变更）。
- 钉住的测试：`wind_input/apps/sync/src/clip/engine_transfer_tests.rs::{jpeg_lands_as_file_with_same_bytes, text_of_16k_goes_to_clipboard_not_disk}`
- 来源：内部（docs/design/sync-transfer.md §9）

## 2026-12-05 · 码表新增「空码顶功」，顶码顶出高亮项（0.137）
- 合入：9648a0dcb；范围：码表方案（含混输里的码表侧）
- 变化：①`blh` 再打 `a`（`blha` 无候选、`blh` 有「阵」）。前：停在空码 → 后（开 `top_on_empty`）：「阵」上屏，`a` 留下续打；`aa` 这类还能续打成更长码的串不顶。②顶码（满码 +1）顶出的不再固定是第一项：前：方向键停在第二项再续打，仍顶出第一项 → 后：顶出高亮项（没动过高亮时不变）。③顶码/顶功上屏后留下续打的码，候选窗按上屏后的插入点重新定位（前：沿用旧位置，光标移动不足 88px 被容差吞掉）
- 触发条件：①需开 `schema.codetable.top_on_empty`（默认关，可按方案覆盖）；②默认即生效，仅影响动过高亮的情形；③顶码后默认生效
- 回退旧行为：①`top_on_empty = false`；②③无（设计变更）
- 钉住的测试：`top_on_empty::{pushes_first_candidate_and_keeps_last_code,pushes_highlighted_candidate_not_first,does_not_push_when_longer_code_exists,overflow_top_code_also_marks_first_show_after_commit}`
- 来源：GH#289

## 2026-12-04 · 系统短语分组：整组开关、按方案关闭（0.137）
- 合入：待填；范围：全部方案
- 变化：系统短语拆成 `data/phrases/` 下的多个组（日期时间、日期时间 zz、特殊符号、命令、手机常用），条目不变，默认全部启用、不按方案关闭，候选与之前一致。组关闭或当前方案在组的 `off_schemas` 里时，该组短语不出候选、也不再占码位（不否决顶码 / 自动上屏）。市场安装的短语组（原短语集）条目分类不再默认取组名
- 触发条件：设置里关组或勾掉方案（`data/phrases/index.toml`），或组文件头写 `enabled = false` / `off_schemas`
- 回退旧行为：打开该组、清空其不生效方案（恢复默认）
- 钉住的测试：`wind-coordinator/tests/phrase_groups_hooks.rs`、`wind-coordinator/tests/it/phrase_scope.rs::group_off_for_active_schema_hides_and_releases_code`、`::group_off_uses_mixed_schema_own_id`
- 来源：内部（`docs/design/phrase-groups.md`）

## 2026-12-04 · 通用词库：启用后按方案派生编码并挂载（0.137）
- 合入：待填；范围：码表（有造词规则）与拼音族方案
- 变化：`data/universal/` 下启用的通用词库为每个生效方案派生编码，作为扩展库 `universal:<id>` 挂载（码表 `base_order = 5`，排在主库与随包扩展库之后）。未启用时零影响；派生在后台完成后才出现候选
- 触发条件：词库窗或协议导入通用词库并启用，且方案不在其关闭列表
- 回退旧行为：停用或删除该通用词库
- 钉住的测试：`wind-engine/tests/it/universal.rs::enabled_universal_derives_then_mounts`、`::off_schemas_excludes_only_listed_schema`
- 来源：GH#362

## 2026-12-04 · 拼音用户分库无权重的词不再近乎禁用（0.137）
- 合入：待填；范围：拼音族方案挂的用户分库（`data/pinyin/dicts/*.dict.yaml`）
- 变化：权重列为空或 0 的行按主库多字词分布的缺省档（2000 档，随包拼音约为 4）补权重。前：这些词按 0 计、几乎排不到前面（评测中新词首选 0%）；后：首选 76.7%，主库高频双字词首选不受影响
- 触发条件：拼音用户分库存在无权重行
- 回退旧行为：给该行写负权重（沉底）
- 钉住的测试：`wind-engine/tests/it/user_dict_libs.rs::pinyin_lib_rows_without_weight_get_default_tier`
- 来源：内部（通用词库设计 §7）

## 2026-12-03 · 拼音纯词表导入补多音备选读音、可按人名注音（0.137）
- 合入：3c2aa030b；范围：拼音方案的纯词表导入（`dict.encodeWords`）
- 变化：没被整词 / 子词定下读音的多音字，额外写入常用次读音（每词 ≤4，备选行权重减半），如词库里没有的「乐行善」前：只有 le xing shan → 后：le xing shan + yue xing shan（词库已有的整词不补）；勾「按人名处理」时姓氏按姓氏读音，如「曾国藩」zeng guo fan 在首位。手工加词仍只用主读音
- 触发条件：导入纯词表时「多音字生成备选读音」默认开；「按人名处理」默认关
- 回退旧行为：导入时取消勾选「多音字生成备选读音」
- 钉住的测试：`wind-engine/src/pinyin/generate_tests.rs::unresolved_polyphone_gets_common_alternate`、`::name_mode_uses_surname_reading_first`
- 来源：内部（通用词库设计 §6）

## 2026-12-03 · 码表造词按 stem 与多全码出码（0.137）
- 合入：429aef0ae；范围：码表方案的自动造词（草稿层）、纯词表导入、`dict.encodeWords`
- 变化：字有多个同长全码时，词的编码由一个变为多个（jjm「班级」类词）；词库给字写了 stem 列时按 stem 构词（虎码「的」code `u` stem `un`：「的人」由 `uire` 变 `unre`）。手工加词对话框仍只给主码
- 触发条件：出厂即生效；单码方案（五笔86/98/06）结果不变
- 回退旧行为：无（设计变更）
- 钉住的测试：`wind-engine/tests/stem_encoding.rs::without_stem_all_significant_full_codes_participate`、`::stem_overrides_codes_when_forming_words`
- 来源：内部（通用词库设计 §5）

## 2026-12-03 · 空码空格可选「原码上屏并补空格」（0.136）
- 合入：0acd484ce；范围：主输入路 / 临时拼音 / 快捷输入，与方案无关
- 变化：打了码但无候选时按空格。前（`commit`）：上屏原码，空格被吞，`hello world` 的空格丢失 → 后（`commit_space`）：上屏原码并补一个空格
- 触发条件：需把 `input.space_on_empty_behavior` 设为 `commit_space`；出厂仍是 `commit`，默认行为不变
- 回退旧行为：`input.space_on_empty_behavior = "commit"`
- 钉住的测试：`raw_commit_history::main_space_commit_space_appends_space`、`overlay_space_no_candidate::{temp_pinyin,quick_input}_space_commit_space_appends_space`
- 来源：GH#391

## 2026-12-02 · 权重 0 的词条不再抢整句首位（0.136）
- 合入：24ca0da51；范围：拼音方案（全拼 / 双拼 / 九宫格），含混输里的拼音侧。
- 变化：`sangedian` 前：首位「三个丶」（雾凇叠字词，w=0）→ 后：首位「三个点」，「三个丶」排第 2。
  同类：叠字段 `三个X` / `两个X`、`base` / `ext` 里权重 0 的半截词（如 `beifangdi`「北方地」）。
  评测里 A/C 类共 8 条样本期望词本身 w=0，首选改为更常用的拆分：`zhonghuaren` 前「种花人」→ 后「中华人」，
  `lvxingguanli` 「履行管理」→「旅行管理」，`naxiezhong`「哪些种」→「那些中」。w≥1 的词条一律不变。
  另：corrections 的错音条目（`yingai`→「应该」w=0）不再因 w=0 而居首，仍在候选里（第 2 位），
  纠错提示由误读表承担。
- 触发条件：出厂即生效。整串只有该词条一个整词、无可拆分时仍居首（`sangedian` 只剩「三个丶」时不变）。
- 回退旧行为：无（设计变更：对齐 librime 的 w=0 =「近乎禁用」）。
- 钉住的测试：`wind-engine/src/pinyin/mod_tests.rs`（`zero_weight_exact_word_does_not_beat_real_split`、
  `zero_weight_exact_word_leads_without_any_split`、`positive_weight_exact_word_still_demotes_sentence`、
  `score_node_zero_weight_is_far_below_weight_one`）
- 来源：内部（输入 `sangedian` 出现「三个丶」）

## 2026-11-30 · `cojt` 列出同步来的图片，选中写剪贴板、不上屏（0.137）
- 范围：桌面与移动端核心的 `cojt`（仅开了「同步剪贴板」与「同步图片」时）。
- 变化：别的设备复制了图片。前：`cojt` 里没有它 → 后：与文字按到达顺序混排，显示
  「[图片] 来自 设备（大小）」；选中**不上屏任何文字**，由同步进程经局域网向来源设备取原图写进系统剪贴板，
  完成后提示「图片已放入剪贴板，可按 Ctrl+V 粘贴」（失败提示原因）。显示候选从不取图；同一次选中只取一次。
  已知局限：码表顶码（满码后再按键把首选顶上屏）若首选恰是图片条目，走的是只求文本的路径，
  上屏空文本、不取图；要取图须用选择键选中。
- 触发条件：需开「同步剪贴板」与「同步图片」，且收到过图片预告。
- 回退旧行为：关闭「同步图片」。
- 钉住的测试：`wind-coordinator/tests/sync_clip_candidates.rs::{received_image_is_listed_and_picking_it_fetches_without_text, image_arriving_while_shown_does_not_shift_the_fetch}`、
  `wind-cmdbar/src/funcs/value_tests.rs::{sync_clip_label_marks_images_with_device_and_size, sync_clip_on_image_inserts_nothing_and_requests_fetch}`
- 来源：内部（剪贴板同步，docs/design/sync-clipboard.md §7）

## 2026-11-30 · 新增 `cojt` 同步来的剪贴板；display 为空的 `$CC` 命令不再出空白候选（0.137）
- 范围：桌面所有方案的短语（含前缀列举与词库值里的 `$CC`）。
- 变化：
  - 打 `cojt`。前：无此短语 → 后：列出别的设备经「同步剪贴板」发来的内容，新的在前，
    显示「来自 设备：预览」，选中上屏全文；一条都没收到时只出一条提示，选中不上屏：开关开着为
    「同步来的剪贴板（暂无同步内容）」，关着为「同步来的剪贴板（暂无，需开启「同步剪贴板」）」。`cojt` 不进前缀列举（打 `co`、`coj` 时不列）。
  - 显示部分求值为空的 `$CC` 命令（如上屏历史为空时的 `coll`）。前：出一条空白候选 / 空白前缀导航 →
    后：整条不出，与无动作短语的空展开同处置。用户自写的短语若拿 `sel()` / `app()` / `title()` 等在短语上下文
    恒为空的取值当 display，以前出一条空白但选中仍会执行的候选，现在整条不出——给 display 换成固定文字或包一层
    `default(..., "说明")` 即可恢复。
- 触发条件：`cojt` 需开「同步剪贴板」并收到过内容；空白 `$CC` 那条出厂即生效。
- 回退旧行为：无（设计变更）；不想要 `cojt` 可在短语管理里停用。
- 钉住的测试：`wind-coordinator/tests/sync_clip_candidates.rs`、
  `wind-phrase/src/lib_tests.rs::{sync_clip_commands_list_newest_first_and_drop_absent, empty_command_display_is_not_listed_in_prefix_nav, dict_value_empty_command_display_drops}`
- 来源：内部（剪贴板同步，docs/design/sync-clipboard.md §6）

## 2026-11-28 · 空码时入缓冲符号（出厂 `-`）也进编码栏（0.134）
- 范围：所有方案；以五笔等码表方案最明显。
- 变化：五笔打 `qqqx`（4 码无候选）再按 `-`。前：`-` 不进编码栏，被「空码时标点键功能」
  （`punct_on_empty_behavior`，如「清空编码」）当废码处理 → 后：编码栏变成 `qqqx-`，不再被清空；
  `input.buffer_symbol_chars` 里配的其它符号（如 `,` `.`）同理。有候选、未翻页时本就进缓冲，不变。
- 触发条件：出厂即生效（出厂 `buffer_symbol_chars` 为 `-`）。翻过页之后 `-` 仍是翻页键，不受影响；
  与翻页键 / 选词键等另有身份的键仍按原规则让位。
- 回退旧行为：`input.buffer_symbol_chars` 设为空。
- 钉住的测试：`wind-coordinator/tests/buffer_symbol_chars.rs`（`wubi_empty_code_*`、
  `takes_over_when_there_are_no_candidates`、`paged_then_retyped_into_empty_code_minus_enters_buffer`）
- 来源：GH#390

## 2026-11-28 · 拼音分步选字后 Esc 取消，不再保留这几个字的词频（0.134）
- 范围：拼音（含双拼）主输入路径；临拼 / 快捷输入 / 混输各自的分步选字不在此列。
- 变化：输入 `nihao` 先选「你」（留在组合区）再 Esc 取消。前：「你」的词频已 +1，单打 `ni` 时「你」被顶前，
  重复上屏的历史里也有它 → 后：词频回到选字前的值、上屏历史回到会话开始时。分步选完整串上屏照常学习；
  输入统计与撤销无关，仍按选字当下记一次。
- 触发条件：出厂即生效（需开着拼音自动调频才有词频可撤）。
- 回退旧行为：无（设计变更）。
- 钉住的测试：`wind-coordinator/src/handle_candidate_esc_undo_tests.rs`
- 来源：GH#377

## 2026-11-28 · 空码时数字键按「候选无效按键 → 数字键无效时」处理；Shift+数字可入编码缓冲（0.134）
- 范围：所有方案的主输入路径（拼音 / 码表 / 英文 / 混输）。
- 变化：
  - 空码（编码缓冲非空、一个候选都没有，如拼音 `v`）按数字键：前：不论配置一律吞键 → 后：
    `commit` 上屏原码（`v`，口径同回车）、`commit_and_input` 上屏原码并追加数字（`v5`）、
    `clear_and_input` 清空编码只出数字（`5`）、`ignore` 仍吞键。有候选时的溢出行为不变；
    缓冲为空、联想态仍吞键 / 走联想口径不变。
  - `input.buffer_symbol_chars` 含 `#` `!` `@` 等 Shift+数字符号时：前：`c` + Shift+3 被当数字选词键让位，
    上屏首选 +`#` → 后：`#` 进缓冲，组合区为 `c#`。无 Shift 的数字键仍选词。
- 触发条件：第一条需 `keys.overflow.number_key` 非 ignore（出厂 ignore，出厂用户无感）；
  第二条需把对应符号配进 `input.buffer_symbol_chars`（出厂仅 `-`）。
- 回退旧行为：第一条 `keys.overflow.number_key = ignore`；第二条从 `buffer_symbol_chars` 去掉该符号。
- 钉住的测试：`wind-coordinator/tests/overflow_number_empty_code.rs`；
  `wind-coordinator/tests/buffer_symbol_chars.rs::shift_digit_enters_buffer_when_configured` 等。
- 来源：GH#402。

## 2026-11-28 · 两字母简拼召回不再只取前 64 个码（0.134）
- 变化：全拼下只打两个声母（`zd`）：前：键下只取权重最高的 64 个码，低频词（「震荡」，权重排第 69）
  召回就丢了，翻页也找不到 → 后：键下码全部召回（上限 512），「震荡」排在高频词之后可翻到。
  三字母及以上的简拼键、前缀回退的取码上限不变。
- 触发条件：出厂即生效（`schema.pinyin.abbrev` 开着，出厂开）。
- 回退旧行为：无（设计变更）。
- 钉住的测试：`wind-engine/tests/pinyin_abbrev_two_letter_window.rs::low_frequency_word_under_two_letter_abbrev_is_recalled`。
- 来源：GH#401。

## 2026-11-28 · 全拼 n/l 后的 `ue` 同时按 üe 与 `u|e` 两种读法出候选（0.134）
- 范围：全拼（含混输里的拼音段）；双拼不受影响（`v` 是布局键）。
- 变化：前：`lue`/`nue` 一律改写成 `lve`/`nve`，只有 üe 一条路——`lue` 无「路额」、`puluezi` 无 lu'e 读法的整句、
  `luer` 首选「驴儿」（读成 `lv'er`，「鲁尔」出不来）、`nuerhachi` 出「女儿哈吃」、`ailuen` 出「爱侣嗯」。
  后：改写保留，另对保留 `ue` 的击键串补跑一遍并入候选，两种读法按 step 2 首位整句的路径总分比先后：
  `lue` 首选仍「略」、`nue` 仍「虐」，「路额」「怒额」作备选；`luer` →「鲁尔」居首（编码栏 `lu'er`）、
  「驴儿」仍在；`nuer` 首选仍「女儿」，「努尔」可选；`nuerhachi` →「努尔哈赤」；`ailuen` →「艾露恩」。
  战略任务 / 虐女 等 üe 的词不变。手打 `v`（`lver`、`nver`）或 `'`（`lu'e`）是明确读法，不补跑。
- 触发条件：出厂即生效；输入里有 n/l 后接 `ue` 才多跑一遍（至多 3 处逐一组合，更多处只跑全保留与各保留一处）。
- 回退旧行为：无（设计变更）。
- 加词：码 `lue` 按词的读音落库——「卤鹅」落 `lue`（`lu|e`）、「略」落 `lve`；此前一律落 `lve`。设计与局限见 `docs/design/pinyin-ue-ambiguity.md`。
- 钉住的测试：`wind-coordinator/tests/user_words_api.rs::add_ue_code_picks_reading_by_word`、`wind-engine/tests/pinyin_ue_alias.rs`（真实词库）、`pinyin/mod_tests.rs::umlaut_ue_ambiguity_recalls_both_readings`、
  `pinyin/spelling_tests.rs::keeping_selects_ue_occurrences_by_order`。
- 来源：GH#406。

## 2026-12-01 · 绑定的取消键 / 清码键在展开态直接放弃输入（0.135）
- 变化：候选展开后，用户绑到 `cancel` / `clear` 的键（如 Tab 清码）：前：先收起展开、再按一次才清码，与 Esc 一样两段 → 后：一键直接放弃输入。Esc 仍是两段式（先收起、再取消）。
- 触发条件：`ui.candidate.grid_expand` 开启且已展开；键绑在会话动作 `cancel` / `clear` 上。
- 回退旧行为：无。想要两段式用 Esc。
- 钉住的测试：`wind-coordinator/src/candidate_grid_tests.rs::bound_cancel_key_clears_directly_in_grid`。
- 来源：AtomGit#5。

## 2026-11-26 · 翻页键首次展开时高亮下移一行（0.134）
- 变化：开着「翻页时展开候选」，候选多于一页时按翻页键（或点翻页箭头）：前：只展开、高亮停在第一行，
  数字键选的是第一行 → 后：展开的同时高亮落到第二行，数字键从第二行起选。想翻页说明第一行没有要的字，
  省掉几乎必按的一次 ↓。只作用于用户翻页，输入中途的自动再展开不下移。
- 触发条件：出厂即生效（前提是 `ui.candidate.grid_expand` 已开，它出厂关）。
- 回退旧行为：`ui.candidate.grid_expand_advance = false`（0.135 起设置页「候选排版 → 展开候选」里有开关「翻页键展开时高亮下移一行」）。
- 钉住的测试：`wind-coordinator/src/candidate_grid_tests.rs::first_page_key_expands_and_advances_a_row`。
- 来源：GH#393。

## 2026-11-26 · 模糊音可选与精确拼音统一词频排序（0.134）
- 合入：5b9f3e60；范围：全拼、双拼、混输里的拼音（模糊音开着时）
- 变化：`jinxin`（in↔ing 开）前：金星、精心、尽心、进行… → 后：进行、金星、精心、惊醒、警醒、静心、尽兴、尽心…。
  此前模糊命中的整句被降到最强精确整词 −1，高频的「进行」被压到权重 293，而同文的普通词典词只受 ×0.5；
  现在模糊命中不计惩罚，精确与模糊的词按原词频竞争。`sijian` 同理，「时间」升到首位。
  混输（五笔拼音）里同样生效：模糊命中不再被挡在「拼音精确档」之外（`jinxin` 前：尽心、尽信、进行… → 后：进行、金星…）。
- 触发条件：需开 `input.fuzzy.equal_rank` 且模糊音总开关开着；纠错（错拼）的罚分不受影响。
- 回退旧行为：`input.fuzzy.equal_rank = false`（出厂值）。
- 钉住的测试：`wind-coordinator/tests/pinyin_fuzzy_equal_rank.rs`、`wind-engine` `fuzzy_tests.rs::penalty_edits_*`。
- 来源：GH#371。

## 2026-11-25 · 双拼落单的 z/c/s 不再带出 zh/ch/sh 字（0.134）
- 合入：待填；范围：拼音（仅双拼方案）
- 变化：双拼输入 `z` 前：候选混有「中 这 只 找」→ 后：只出 z 声母字（在 做 再 最）；`c`、`s` 同理。`v`/`i`/`u` 键（zh/ch/sh）不受影响
- 触发条件：出厂即生效；仅输入末尾落单的 z/c/s；全拼不变
- 回退旧行为：开对应模糊音（`input.fuzzy` 的 zh_z / ch_c / sh_s）即保留 zh/ch/sh 字
- 钉住的测试：wind-engine/tests/shuangpin_lone_initial_no_digraph.rs
- 来源：GH#338

## 2026-11-25 · 拼音英文单词位次不再按全拼 / 双拼自动推断（0.134）

- 合入：待填（push 前回填）；范围：拼音方案，英文候选开
- 变化：出厂全拼、双拼不变（全拼 `hello` 第 1、双拼 `the` 第 2）。没写 `exact_position` 的
  第三方双拼方案前：`the` 排第 2 → 后：排第 1（取类型默认 1）
- 触发条件：第三方双拼方案、英文候选开
- 回退旧行为：该方案的方案设置里把「英文单词最前位置」设为 2（`[engine.pinyin.english_merge] exact_position = 2`）
- 钉住的测试：`wind-engine/tests/english_merge_pinyin_complete.rs::exact_position_comes_from_scheme`、
  `wind-coordinator/tests/pinyin_english_policy.rs::shuangpin_english_not_first_by_default`
- 来源：内部（方案设置扁平化，`docs/design/scheme-settings-flatten.md` §3.2）

## 2026-12-01 · 按光标位置出候选：扩到临时拼音与混输方案（0.134）

- 范围：临时拼音（码表主方案下的反引号拼音）、混输方案（五笔拼音）的主输入路；快捷输入、反查等其余 overlay 不变。
- 变化：开关打开后，临拼 `fang|xiang` 前：移光标不重算 → 后：候选只查 `fang`，选中后 `xiang` 留在临拼里续打，
  编码栏仍显示整串切分；混输 `wqvb|fang` 按五笔码 `wqvb` 查，选完 `fang` 留着继续打。Home/End 恢复整串。
- 触发条件：`input.caret_scoped_candidates = true`（出厂 false），光标严格在编码中间。
- 回退旧行为：`input.caret_scoped_candidates = false`。
- 钉住的测试：`wind-coordinator/tests/it/caret_scoped_candidates.rs::temp_pinyin_*`、`mixed_schema_*`。
- 来源：内部。

## 2026-11-24 · 可选按编码光标前缀检索候选（0.134）

- 合入：待填；范围：普通拼音（含双拼）；12-01 起另含临时拼音与混输方案（见下一条），不含其余 overlay 与纯码表。
- 变化：默认不变。开启后，`fang|xiang` 前：移动只刷新 caret，候选仍查 `fangxiang`；后：
  候选按 `fang` 查询，选中前缀后汉字暂留组合区，`xiang` 保留续转；Home/End 到两端恢复整串查询。
  Ctrl、会话动作与裸方向键移动同样刷新；前缀 N-best 切换后仍保留尾码和完整编码显示。
- 触发条件：`input.caret_scoped_candidates = true`（出厂 false），光标严格在编码中间字符边界。
  双拼允许停在键对中间：`vsg|o` 按 `vsg` 查，选中消费前三键的候选后保留 `o`。
- 回退旧行为：`input.caret_scoped_candidates = false`。
- 钉住的测试：`wind-coordinator/tests/it/caret_scoped_candidates.rs`（默认与实例隔离、前缀选词、
  各移动入口、Home/End、双拼键对中间、整句切换、候选扩容）；原 `caret_syllable_jump` 保持默认行为。
- 来源：内部（光标限定候选配置接入）。

## 2026-11-20 · 直接辅助码：退格重打不再冒出连打时没有的生僻字（0.133）

- 合入：待填（push 前回填）；范围：双拼方案，`direct` 开（连续模式与逃生口下的串尾直接辅助都受影响），
  检索范围为智能档（出厂）
- 变化：`ugho` 退格到 `ugh` 前：首选「焺」（h 是它的辅码，生僻）→ 后：与连打 `ugh` 相同，首选「生活」。
  前缀快照缺失时的兜底解码只准入辅码命中项，同码位的常用字不在池里，生僻命中被检索范围当孤儿码位放行
- 触发条件：前缀快照不可用（退格、光标中间编辑、前缀那一键被截断过）且同码位有常用字时
- 回退旧行为：无（缺陷修复）
- 钉住的测试：`wind-coordinator/src/handle_direct_aux.rs::real_data_tests::retyped_hits_respect_scope_filter`、
  `wind-coordinator/tests/aux_continuous_e2e.rs::backspace_matches_typing`
- 来源：内部（连续辅助码 P3 端到端）

## 2026-11-20 · 双拼直接辅助码改为连续辅助码：辅码可打在任一音节后（0.133）

- 合入：待填（push 前回填）；范围：双拼方案，且辅助码 `enabled` 与直接辅助码 `direct` 都开着、有辅码来源
  （出厂两者都关，不开的用户无变化）
- 变化：
  - 辅码可打在长句**任一音节**之后，由引擎整句解码 前：只认串尾 → 后：`gokqk`（国 = ky）→ 国情、
    `nirxhc`（你 = rx）→ 你好，上屏连辅码一起吃掉，词频与造词记在去辅码的拼音下（如 `nihao`）。
    不打辅码的输入也走同一条解码，逐键首选与旧路径基本一致，偶有差异（附录「P3 界面序」：k=0 前缀上
    每格 0～10 条，余下的「新更差」只有「我拍了 → 我了」一族）
  - 串尾的「任一字」规则改为只认**末字** 前：`uidup` → 释读（释 = pl，首字）、`goqkk` → 国庆 国情（国 = ky）、
    `uidupl` → 释读（2 位跨字）都提前 → 后：三者都不再提前；想定首字就把辅码打在它后面（`gokqk`）
  - 单字 / 末字 **2 位**不再由串尾一步提前 前：`xlrn` → 像（像 = rn）、`jxlm` → 架 提前 → 后：不提前，按引擎自然序
    （与万象 Pro 一致：它要补 `/` 才定位）；词组末字 2 位由引擎辅码整句给出（`goqkgd` → 国庆 首位，只出一次）
  - 串尾末字 1 位保留：`uiduy` → 试读 释读、`goqkg` → 国庆、`goqkx` → 国情、单字 `xlr` → 像，照旧提前
  - 编码栏出现辅码段：音节之间 `'`、辅码前一个空格，词中 `ni hn'hc`、串尾 `ni'hc hn`（与已发布的 `ui'du p`
    同一形态）；分隔符是方案内部项 `[engine.aux_code] preedit_separator`（默认空格）
  - 奇数键闪动：长句打到奇数键时，那一键可能被临时读成辅码（`qiddn` → 漆雕），再打一键恢复（`qiddnb` → 期待您）；
    想强制按音节切分可手打 `'`
  - 分段上屏：选中不带辅码的前缀候选（`nirxhc` 选单字「你」）后，其后的辅码字母**不吞掉**，剩余 `rxhc`
    按普通输入重解
  - 耗时：相对「旧路径 + 串尾直接辅助」整体每键均值 模型关 +14～+16%、模型开 +12～+14%，偶数长均值 +301～+367 µs、P95 +0.8～+1.0 ms
    （附录「P3 端到端」，安静机器口径）；增量建图另立项
- 已知限制：1 位辅码定点修复 72～76%（常见音节可选字多）；高频词的辅码读法闪动挡不住；多字残码补全不展开
  模糊音、不接用户词；对偶声母本义读音提示（`hint_literal`）对辅码候选可能少一条
- 触发条件：双拼 + `schema.pinyin.aux_code.enabled = true` + `direct = true`（全局或方案 `[engine.aux_code]`）+
  有辅码来源；方案来源的反查索引未就绪时本键整条走旧路径、派后台构建
- 回退旧行为：设置页关「连续辅助码」，或方案 `[engine.aux_code] continuous = false`（回到 0.124 起的串尾直接辅助，
  除「退格重打时生僻命中被当孤儿码位放行」那条缺陷修复外逐字节不变）；或 `direct = false` 关掉直接辅助
- 钉住的测试：`wind-coordinator/src/handle_direct_aux.rs::tests`（`continuous_off_is_byte_identical`、
  `continuous_escape_hatch_restores_tail`、`continuous_mid_sentence_aux`、`tail_rules_in_continuous_are_last_char`、
  `tail_dedup_with_engine_sentence`、`continuous_aux_preedit_shape`、`continuous_preedit_separator_setting`、
  `partial_commit_leaves_aux_letters`、`learn_code_has_no_aux_letters`、`continuous_sn_in_sentence_pool`、
  `real_data_tests::xiaohe_examples_continuous`）；`wind-engine` 的 `aux_preedit_mid_and_tail`、
  `aux_candidate_consistent_*`、`ui_gate_blocks_failed_sn`、`aux_gate_dangling_*`、`gate_margin_guard`；
  `wind-engine/tests/aux_code_sources.rs::continuous_and_preedit_separator_resolve`；
  `wind-coordinator/tests/input_flow_no_disk_reads.rs::shuangpin_direct_aux_typing_reads_no_schema_files`
- 来源：内部（连续辅助码 P3，设计 [`aux-code-continuous.md`](../design/aux-code-continuous.md) §5.4 盘点表）

## 2026-11-19 · 配对插入可改走 Unicode 按键注入（未发版）

- 合入：待填（push 前回填）；范围：全部方案的配对插入（中文标点 / 英文配对四条路径共用）
- 变化：AutoCAD 表格在位编辑器里打半角配对符号 前：TSF 直写宿主 text store，宿主丢弃 ASCII
  却谎报成功——半角 `()` `[]` 及被吃下的右符号静默丢失（全角「（）」恰好被接受）；后：开关
  开启后配对文本与空闲态被吃下的 ASCII 标点改以 `VK_PACKET` 按键注入上屏，光标回移仍走
  `VK_LEFT`（修饰键按住时延后到松开，避免 Shift+Left 选中右符号）。靶机实测 TSF 的各种写法
  （直写、开组合 SetText、逐字符会话）宿主读回都含字符但屏幕全无，只有真实字符消息有效。
- 触发条件：需开 `input.auto_pair.commit_via_composition = true`（出厂关 = 直写现状，键名沿用），
  compat 层 `pair_via_comp` 可按应用覆盖；目前只有 AutoCAD（`acad.exe`）需要。
- 回退旧行为：`input.auto_pair.commit_via_composition = false`（即出厂默认）。
- 钉住的测试：`pair_commit_policy_test.cpp`（解码与默认值）、
  `pair_via_composition.rs`（默认值与 compat 三态）、
  `app_compat.rs::pair_via_comp_three_states`。
- 来源：内部（2026-11-18 靶机日志定位，`wind_tsf.acad.8056.log`）
- 分析与试过的写法：[`pair-commit-host-compat-notes.md`](pair-commit-host-compat-notes.md)

## 2026-11-20 · 五笔白霜高频补充词库（0.133）

- 合入：待填（push 前回填）；范围：五笔方案。
- 变化：启用补充词库后，原词库缺失的白霜高频词可按五笔词组编码召回，例如 `rvtf` 的「招行」。
  实测（Frost 基础词库，频次 ≥ 1000）生成 9,885 词、约 0.18 MB（yaml）；权重 30～56，低于主库最低权重 120，
  同码时排在主库词之后。其中约一半与主库已有词**同码**（重码），也含少量短语片段（如「也可以用」「三年后」），
  这是出厂关闭的原因。
- 触发条件：在方案扩展词库中启用「白霜高频补充」；出厂关闭。
- 回退旧行为：关闭该扩展词库。
- 钉住的测试：`wind-tools` 的 `gen_dict::frost::tests::generates_only_missing_high_frequency_words_with_full_codes`；
  `wind-engine/tests/engine_manager.rs::wubi_frost_supplement_is_opt_in`。

## 2026-11-15 · 码表整句不再混入直通命令/模板源码；纯文本直通除外（0.132）

- 合入：待填（push 前回填）；范围：码表整句模式
- 变化：句中切分出特殊语法词条的编码段（直通词条 `$CC("[查]：{last(1)}", open(...))` 编码
  `oix`，句中打 `niys'oix`）前：该词条以**源码原文**拼进整句候选，出「你用$CC(\"[查]：…」；
  后：`$CC`/`$SS`/`{..}` 词条不进整句词图，含该段的整句解不存在（该段视同无码），单独打
  `oix` 仍正常出直通候选并执行动作。**例外**：纯文本直通 `$CC("横_一", type("一"))`
  （恰一个 `type` 动作、实参为无插值字面量、无 modifiers）按普通词条进整句与逆切分，
  段文本取上屏文本「一」而非标签；整句里只显示上屏文本，不显示标签。
- 触发条件：出厂即生效（凡码表收了特殊语法词条且整句开着；与逆切分对特殊语法的既有剔除
  同判据）。
- 回退旧行为：无（设计变更）。
- 钉住的测试：`codetable::sentence::tests::direct_command_entry_never_enters_sentence_lattice`、
  `plain_type_entry_joins_sentence_with_typed_text`、`wind_cmdbar::phrase::tests::plain_type_text_only_for_literal_type`
- 来源：AtomGit#1「整句模式中出现直通内容」

## 2026-11-13 · 拼音可固定到第 N 位；多条固定位置互不挤位（0.132）

- 合入：`b947264c..2eb0d989`；范围：全部方案的候选右键菜单与移动端长按菜单；shadow 读端（码表、拼音、混输、特殊模式、临拼、临英）
- 变化：
  - 拼音（全拼、双拼、混输拼音段）前：只能置顶，前移 / 后移灰 → 后：「置顶」之后多一项「固定到第 N 位 ▸ 第 1 位…第 K 位」（K = 每页条数，上限 20，不超过候选条数），前移 / 后移仍灰；码表同样有这一项。N 是**界面名次**：开简入繁出时变体占的格子也算，紧跟原字的变体格（被钉的词插不进去）与当前所在那格灰。移动端摊平成「固定到第 1 位」…「固定到第 9 位」，动作名 `pin_at_N`
  - 英文方案与临时英文**不给**「固定到第 N 位」（头部原文 / 大小写变形条在调位之后才插入，名次会偏），置顶照旧
  - 开了 emoji 扩展、候选里有 emoji 时「固定到第 N 位」整组灰（emoji 的挂靠随词移动，名次没法稳定折算），置顶 / 前移 / 后移不受影响
  - 同一编码钉了多条位置、且后钉的词原本排在先钉的词之前 前：先钉的被往前挤一格（`[x,B,y,A,z,w,v]` 钉 A→第 4 位、B→第 6 位，A 实落第 3 位）→ 后：每条都落在自己的位置上；只钉第 1 位时不受影响
  - 码表前移 / 后移到**自己也有固定规则**的邻居上 前：`[a,b,c,d]` 后移 a 得 `[b,a,c,d]`，再后移 b 碰巧换回（逐条插入的副作用；改两阶段后会变成 `[c,b,a,d]`）→ 后：显式与邻居交换，邻居的规则改写到本条原位，换回 `[a,b,c,d]`；前移对称
  - 开简入繁出时对单字之后的候选前移 / 后移 前：规则位置按含简繁变体（「出」后的「齣」）的列表写，读端不含变体，落点偏后 → 后：按读端列表写，落点正确；emoji 扩展候选同样不计位；单字母引导的重复上屏项不再给调位（置顶 / 前移 / 后移 / 固定到第 N 位都灰）
- 触发条件：出厂即生效
- 回退旧行为：无（设计变更 / 缺陷修复）
- 钉住的测试：`wind-coordinator/tests/candidate_pin_at.rs`；`wind-candidate/src/shadow.rs::tests::multiple_pins_do_not_shift_each_other` 等；`candidate_grid.rs::tests::reorder_positions_skip_items_inserted_after_shadow`、`reorder_and_pin_slots_under_filter_with_variants`、`pin_slots_skip_leading_repeat`；`wind-mobile` 的 `pin_at_capped_to_nine_on_mobile`；`tests/candidate_pin_at_emoji.rs`；`wind-store` 的 `move_shadow_swapping_matches_like_reader`
- 来源：GH#236 与跟帖（维护者定稿，设计稿 §5）

## 2026-11-13 · 右键删除类菜单改名，拼音 / 英文多字词加「在此编码下隐藏」（0.132）

- 合入：`d9957707..4940ff4f`；范围：全部方案的候选右键菜单与移动端长按菜单
- 变化：
  - 拼音 / 英文数据方案下 ≥2 字的词（系统词、用户词、临时词、整句、合成候选）前：「隐藏候选」/「删除用户词」/「删除临时词」→ 后：「屏蔽该词」，动作不变（按文字屏蔽）；其下新增「在此编码下隐藏」，只在当前输入码下隐藏，不删用户词、不按文字屏蔽（如 `nihao` 下隐藏「你好」，`nh` 下照出）
  - 拼音 / 英文单字、码表系统词、混输码表段、码表合成候选 前：「隐藏候选」→ 后：「在此编码下隐藏」，动作不变；emoji 扩展候选那项同样改名、仍灰
  - 短语、码表 / 混输用户词与临时词、group 成员、快捷输入历史与格式候选的文案不变；英文头部原文条不可删时两项都灰
- 触发条件：出厂即生效；删除热键仍触发「屏蔽该词」，「在此编码下隐藏」不绑热键
- 回退旧行为：无（设计变更）
- 钉住的测试：`wind-coordinator/tests/candidate_delete_menu.rs`；`handle_menu.rs::tests::candidate_delete_menu_labels`
- 来源：内部（维护者定稿，设计稿 §9）

## 2026-11-13 · 快捷输入历史记录纯小写原文（0.132）

- 合入：见提交 `fix(quick): 快捷输入历史记录纯小写原文`；范围：启用历史成员的快捷输入
- 变化：文本透镜下回车 / 选原文上屏的纯小写串（`kubectl`）此前不进历史，现在进，与带大写、带符号的一致；
  词库词仍不记。出厂位置（历史在英文之后）下并进英文段，不改拼音及其前成员的顺序；历史排到拼音之前时
  按成员顺序排前。
- 触发条件：成员含 `quick_input.history`。
- 回退旧行为：无（设计变更）；已记入的条目可在候选右键删除。
- 钉住的测试：`wind-coordinator/tests/quick_input_history.rs::text_lens_raw_commit_is_remembered_without_moving_pinyin`
- 来源：用户反馈

## 2026-11-13 · 命令输出、软键盘点击、配对插入的上屏收尾（0.132）

- 合入：1affbdce；范围：全部方案；命令栏 `type()` / 工具栏按钮 / `command:` 绑定 / mac·Linux 粘贴短语 / `ime.pair`、软键盘鼠标点击、自动配对
- 变化：
  - 自动配对「你（|）」后撤销上屏 前：计数按整段 2，靠延迟左移的透传位或迟到的光标回声碰巧刷成 1，时序没碰上就删掉「你（」→ 后：恒删光标前的「（」
  - 自定义成多字符左段的自动配对 前：光标按左段长度回退、落错位置 → 后：恒回退右符号 1 格
  - 命令输出 / 粘贴短语上屏后撤销 前：mac / Linux 按上一笔的长度删，Windows 删 1 个 → 后：删这次输出的整段（连续多段 `type()` 合为一笔；中间有 `key.tap` 等副作用时只删 1 个）
  - 码表自动造词 前：mac / Linux 上命令文本前后两字可能连成假词 → 后：命令输出打断滑窗
  - 软键盘鼠标点击 前：不补中英空格、不记统计、Windows 上断滑窗 → 后：补空格、记统计、喂滑窗，与物理键敲软键盘一致
  - 无占位联想（Excel / WPS 表格）中命令输出 / 软键盘点击 / 悬停提示上屏 前：Windows 靠光标回声收掉联想 → 后：出口显式收，不再依赖回声
  - 托盘 / 热键 / 按应用切方案时有未上屏编码 前：检索范围临时放宽带进新方案的下一次组码 → 后：随切换复原
- 触发条件：出厂即生效；滑窗相关需开码表自动造词（出厂关）；撤销需绑 `ime.undo_commit`（出厂未绑）
- 回退旧行为：无（设计变更）
- 钉住的测试：`wind-coordinator/src/session_exit.rs::tests::cursor_insert_counts_only_text_before_the_cursor`、`command_output_breaks_the_draft_while_softkeyboard_click_feeds_it`、`command_multi_segment_output_counts_as_one_undo`、`mode_switch_take_restores_relaxed_scope`；`handle_assoc.rs::tests::non_input_commits_exit_bare_assoc`
- 来源：内部（落点指引 §4.3；配对撤销由维护者真机复测发现时序依赖）

## 2026-11-13 · 鼠标点选 / CapsLock / 悬停提示上屏补齐收尾（0.132）

- 合入：12fd121d；范围：全部方案，非按键上屏来源（鼠标点选候选、CapsLock 钩子选词、悬停提示菜单上屏、移动端候选栏选词）
- 变化：
  - 检索范围临时放宽后用鼠标选字上屏 前：放宽带进下一次组合 → 后：随本次组合结束复原，与键盘选字一致
  - 鼠标选「你好」上屏后撤销上屏 前：只删 1 个字（光标回声把计数刷成 1）→ 后：删整词「你好」
  - 码表方案连续用鼠标选单字 前：不进自动造词滑窗 → 后：与键盘选字一样进滑窗；悬停提示上屏的文本不进滑窗、并打断滑窗
  - 配对符号栈的超时在这几种上屏时也刷新
  - 无占位联想（出厂开在 Excel / WPS 表格）下鼠标选词上屏 前：光标回声被当成用户挪光标，联想窗随即收起 → 后：联想窗留着，与键盘选词一致
  - 下一词学习 前：鼠标选的词与下一次上屏之间被光标回声断开 → 后：能连上，影响之后的联想排序
  - 以上都依赖光标回声在自提交宽限期（200ms）内到达；推送通路比按键多一程，真机上待核实
- 触发条件：打点 / 复原 / 保活出厂即生效；滑窗那一条需开码表自动造词（`schema.codetable.auto_phrase.enabled`，出厂关）；移动端选词不进滑窗
- 回退旧行为：无（设计变更）
- 钉住的测试：`wind-coordinator/src/session_exit.rs::tests::non_key_origins_mark_self_commit_and_restore_scope`、`draft_window_per_origin`；回声不退联想见 `handle_assoc.rs::bare_assoc_exits_when_user_moves_the_caret`
- 来源：内部（落点指引 §4.3 待定项定案）

## 2026-11-13 · 智能联想的下一词表改为后台加载（0.132）

- 合入：`eaddd84d`；范围：智能联想档（`input.association.kind = "smart"`）
- 变化：前：第一次出联想时在按键线程上同步读入下一词表，那一次上屏会顿一下 → 后：启动、配置生效时
  后台加载；表还没装好的那一两次联想不出「下一词」来源的候选，其余来源照出
- 触发条件：出厂即生效（桌面出厂不是智能档，不受影响）
- 回退旧行为：无（设计变更）
- 钉住的测试：`wind-coordinator` `handle_assoc::tests::bigram_table_loads_off_key_thread`、
  `data_needs::tests::smart_association_needs_bigram`
- 来源：内部（输入流程零读盘，feature-placement-guide.md §6）

## 2026-11-12 · 英文右键删词改为按文字屏蔽，混输拼音段与拼音方案共用屏蔽（0.132）

- 合入：`f88efe2e..7204dfa0`；范围：英文方案、临时英文（含快捷输入的英文成员，读同一份屏蔽）；混输（五笔拼音）的拼音段；
  拼音 / 码表 / 混输里混入的英文
- 变化：
  - 英文删 ≥2 字母的词：前：只在当前输入串下隐藏（`hel` 删 `help`，`he`、`help` 照出）→ 后：按词库原文屏蔽
    （`english` 桶 `code = *`），所有前缀、补全都不再出这个词库词。大小写不归一：删 `OK` 不连带 `ok`。
    输入原文那一条不受屏蔽：`raw_candidate = always` 照常钉首位；`in_dict` 档下被屏蔽的词仍算「词库里的词」，
    打全它（大小写跟随下打 `Help` 亦然）原文条照出，空格 / 回车上屏原文。单字母仍只按编码隐藏。
  - 英文用户词 / 临时词：删掉这段文字在所有编码下的条目、词频与联想，并屏蔽；自动造词不再把它学回来。
  - 头部原文候选（所打原文 / 大小写变形，无码）：前：删除写一条读端永远命中不了的规则 → 后：只有字面就是所打原文、
    且词库有字面相同的词时按那个词删；单独出现的原文条（`wxyzqk`；`usa`，词库只有 `USA`；屏蔽 `ok` 后的原文条 `ok`）
    与大小写变形条（`Us` 下的 `us` / `US`）删除灰掉、热键不执行，不再连带屏蔽同码的别的写法。
  - 临英里置顶 / 删除后候选窗当场按临英重建：前：按主输入路重建、读空缓冲，候选窗被清空 → 后：原文条与其余候选留着。
  - 码表 / 拼音系统词库里的模板词条（`$Y年$M月$D日`）删除：规则记模板源文本，读端认展开后的候选，删了当场不出、跨日有效。
  - 大小写跟随 / CapsLock 档下的置顶、删除、恢复默认：前：规则按显示形态（`Held`、`HELP`）落键、读端比词库原文，
    点了不生效、「恢复默认」恒灰 → 后：按词库原文落键，当场生效。
  - 拼音、码表、混输里混入的英文用户词 / 临时词：前：删除找错桶，一条都删不到 → 后：去 `english` 桶按编码真删。
    混入的英文系统词仍按宿主方案、宿主编码隐藏，不读英文的屏蔽集。
  - 混输里删拼音来源的多字词：前：写在混输自己的桶、只按当前编码隐藏 → 后：同拼音方案按文字屏蔽（写 `pinyin` 桶，
    用户词 / 临时词按拼音桶真删再屏蔽），混输与全拼 / 双拼都不再出；码表段出的同文词照出（`nihao` 删「你好」后
    `wqvb` 仍有「你好」）。拼音方案里屏蔽的词，混输拼音段同样不出，整句恰为它时换下一条覆盖整串的整句；
    混输拼音段分段上屏拼出被屏蔽的词不再学进拼音桶。码表段的删除仍按编码。
- 触发条件：出厂即生效
- 回退旧行为：无（设计变更 / 缺陷修复）
- 钉住的测试：`wind-coordinator` `tests/english_block_word.rs`、`tests/mixed_pinyin_block_word.rs`、
  `tests/template_system_word_delete.rs`；`wind-candidate` `shadow::tests::deletes_by_template_source`；
  `wind-store` `shadow::tests::english_block_rows_are_case_sensitive`；
  `wind-coordinator` `english_candidates::tests::in_dict_counts_blocked_word`
- 来源：内部（§8 第 11、12 条）

## 2026-11-12 · 拼音右键删多字词改为按文字屏蔽（0.132）

- 合入：`15f5955c..542a2923`；范围：全拼 / 双拼方案（拼音数据方案），含临时拼音、快捷输入的拼音段；码表不变；混输见上条
- 变化：
  - 删多字的系统词或整句：前：只在当前输入串下隐藏（`nihao` 删「你好」，`nh`、`ni'hao`、模糊音 `lihao` 照出）→
    后：屏蔽这个词，规则记为 `code = *`，所有输入串、所有来源（系统 / 用户 / 临时 / 整句 / 模糊音 / 简拼 / 联想）都不再出现。
  - 整句：被屏蔽的词不进整句图；整句恰好拼成被屏蔽的词时（`nihao` 由「你」「好」拼出「你好」）换下一条整句，
    首选仍覆盖整串、空格不只上半截。作为更长整句的一段不拦（`nihaoshijie` 仍出「你好世界」）。
  - 分段上屏拼出被屏蔽的词：上屏照常，不再自动学进临时词库。
  - 删多字的用户词 / 临时词（含与系统词同文的合并候选）：前：只删当前编码那条 → 后：删掉这段文字在所有编码下的用户词与
    临时词，连同词频与联想记录，并同样屏蔽这个词——选过的整句学进临时词库后删掉（如 `tazaijialikanshu` 的「他在家里看书」），
    不再出现，分段上屏拼出来也不再学回；同文的系统词也一并不出。
  - 单字、短语的删除不变（单字仍只在当前编码下隐藏）。
  - 单条显式加词（加词对话框 / 快捷加词 / 命令栏 `dict.add` / 设置页加词改词 / 单条转正）撤销同文字的屏蔽；
    导入词库、全部转正不撤，`hiddenByShadow` 计入被屏蔽的词。屏蔽行在设置页候选调整列表里以编码 `*` 列出，可删除恢复。
  - 拼音的用户分库编进系统词典，候选上分不出来源，删除时按系统词处理（只屏蔽，不改分库文件）。
  - 联想里被屏蔽的整词不出，在各联想源内先滤再截取，条数不变。
  - 单字的判定按可见字：带变体选择符、肤色、零宽连接的单个 emoji 与国旗算一个字，不按文字屏蔽。
- 触发条件：出厂即生效
- 回退旧行为：无（设计变更）
- 钉住的测试：`wind-coordinator` `tests/pinyin_block_word.rs`；`wind-engine` `pinyin::tests::blocked_word_*` /
  `sentence_equal_to_blocked_word_takes_next_best` / `blocked_sentence_with_grammar_still_has_replacement`；
  `wind-store` `shadow::tests::blockable_word_counts_visible_chars` / `star_is_plain_code_outside_pinyin`
- 来源：GH#269

## 2026-11-12 · 双拼、临时英文下右键删除系统词生效（0.132）

- 合入：5cf62ed8；范围：双拼方案主输入路；临时英文
- 变化：删除系统词的规则改写在读端同款的归一码上，此前写在击键码上、删了照样出现。
  - 双拼完整转换时：前：写在 `nihc` 上、读端取 `nihao` → 后：写在 `nihao` 上，当场隐藏，与全拼方案共享
    （全拼打 `nihao` 也隐藏，同置顶的既有口径）。
  - 临时英文缓冲带大写（Shift+H 进入）时：前：写在 `Hels` 上、读端取小写 `hels` → 后：写在 `hels` 上，
    删「Helsinki」这类词库里本身大写的词当场隐藏。词库小写、靠大小写跟随显示成大写的词（`Help`）删了仍出现，未改。
  - 短语、用户词、临时词的删除不变（仍按击键码）。
  - 旧版写在击键码上的规则从未生效，设置页规则列表里可能残留这类无效条目，可手动恢复。
- 触发条件：出厂即生效
- 回退旧行为：无（缺陷修复）
- 钉住的测试：`wind-coordinator` `tests/shadow_delete_readd.rs::shuangpin_delete_writes_normalized_code` /
  `shuangpin_readd_via_settings_shows_again` / `temp_english_delete_with_uppercase_buffer_takes_effect`
- 来源：GH#269

## 2026-11-12 · 删过的系统词再手动加回，候选重新出现（0.132）

- 合入：507ef005、317fce3a、380b8968；范围：全部方案类型（码表 / 全拼 / 双拼 / 混输）
- 变化：
  - 右键删掉一个系统词后，再手动加同码同文的词（加词对话框 / 快捷加词 / 命令栏 `dict.add`、设置页加词或改词、
    设置页单条转正），该码下这条候选重新出现，并撤掉那条删除规则。前：删除规则按文本过滤、不看来源，
    加回的用户词一并被滤掉，永远打不出。例：五笔 `aa` 删「戒」再加「戒 aa」；全拼 `nihao`（含 `ni'hao`）删「拟好」再加；
    全拼 `xv` 删「需」再加（词条码归一成 `xu`，也认）。
  - 只撤**同编码**上的删除：在简拼 `nh` 上删的词，加 `nihao` 后 `nh` 下仍隐藏。置顶规则不动。
  - 自动学词、临时词达阈值自动晋升**不撤**：删过的词不会因为又分步打出一次而复活。
  - 批量操作（导入词库、设置页「全部转正」）**不撤**：一批词里混着删过的，不悄悄复活。结果里多报一个数——
    导入的 `userWords` 段带 `hiddenByShadow`（入了库但被隐藏的条数），`temp.promoteAll` 的返回由纯数字改为
    `{ promoted, hiddenByShadow }`（设置端当前不读这个返回值）。设置端显示待接。
  - 混输方案的规则单独记账：已启用的混输方案里以该码表 / 拼音为成员的，规则一起撤（混输下删、切到纯码表再加也算）。
  - 双拼未完整转换时规则记在原始击键上（如 `jvq`），不按 ü 归一后的形态去撤。
- 触发条件：出厂即生效
- 回退旧行为：无（缺陷修复）
- 钉住的测试：`wind-coordinator` `tests/shadow_delete_readd.rs`（码表 / 全拼 / 分隔符 / ü 拼写 / 双拼 / 双拼未完整转换不撤 /
  混输 / 混输切码表加回 / 快捷加词 / 两种导入不撤且报数 / 自动学词不复活）；`wind-store`
  `shadow::tests::clear_deleted_for_words_only_touches_matching_deletes` / `clear_deleted_for_words_sees_hand_edited_file`；
  `wind-webdata` `tests::single_update_and_promote_clear_but_promote_all_only_counts`
- 来源：GH#308

## 2026-11-08 · Linux 皮肤穿透装饰改为整层合成，与 block 装饰交叉叠放时绘制顺序变化（0.132）

- 合入：9a0904c9（Linux 穿透装饰拆层）；范围：Linux（X11 / Wayland）候选窗，仅启用了带 `hit = "pass"` 装饰的皮肤主题
- 变化：
  - 穿透装饰先从主层拆出来算输入区，再整层合回：所有穿透装饰都在窗体下（z < 0）时垫在主层最下面，否则盖在
    主层最上面（连同候选文字与 z ≥ 100 的装饰）。前：所有装饰按 z 交错画进同一张位图。
  - 只有穿透装饰与 block / drag 装饰交叉叠放时看得出来：例如 block 装饰 z = 120、穿透装饰 z = 10 且两者重叠，
    前：block 在上 → 后：穿透装饰在上；两块都在窗体下、block 的 z 更大时同理反过来。
  - 与 Windows 本地窗口路径（穿透装饰在独立窗口里）的叠放规则一致；macOS 拆到子 panel，同一规则。
- 触发条件：出厂即生效（主题里有穿透装饰且与其它装饰重叠）
- 回退旧行为：无（设计变更：穿透装饰须单独成层，输入区才能不含它）；主题作者可调 z，让两类装饰不交叉
- 钉住的测试：`wind-ui` `manager_macos::tests::linux_skin_input_region_leaves_out_pass_decor`；
  `wind-scene` `candidate::host_regions::tests::premultiplied_over_and_under`
- 来源：内部（设计 theme-skin-animation.md §17.2）

## 2026-11-07 · 联想态可不挂占位组合（0.131）

- 合入：2aeb737c..f96bc274（快进合入 main，无合并提交）；范围：Windows TSF，仅 compat 规则配了 `assoc_placeholder = "none"` 的应用（出厂：Excel、WPS 表格）
- 变化：
  - 联想窗出现时，宿主里不再有占位空格 / 零宽空格，表格自己的单元格提示不被干扰。
  - 联想窗位置钉在联想出现处，不随宿主上报的远处光标飘走。
  - 点别的单元格（鼠标）或挪光标，联想窗立即消失；前：要等自动隐藏计时到期。
- 触发条件：该应用的 compat 规则 `assoc_placeholder = "none"`；其它应用不受影响（不写则跟随 `composition_placeholder`）
- 回退旧行为：把该应用的 `assoc_placeholder` 改回 `space` / `zwsp` / `blank`，或删掉这一行
- 钉住的测试：`wind-coordinator` `handle_assoc::tests::assoc_none_mounts_no_placeholder_but_keeps_the_session_flag` /
  `bare_assoc_ignores_far_caret_reports_for_anchoring` / `bare_assoc_exits_when_user_moves_the_caret` /
  `bare_assoc_released_by_passthrough_realigns_the_session_cache`；`wind-bridge` `server::tests::assoc_session_flag_only_on_plain_commit`
- 来源：内部（WPS 表格 / Excel 靶机实测）

## 2026-11-06 · 码表整句：语法模型、词典组词、N-best（0.131）

- 合入：14a4e9b0；范围：码表方案，仅方案开了 `[engine.codetable] sentence_input = true`
- 变化：
  - 整句首选更准：挂上语法模型并能把码表没收的词逐字组出来。`qjkhlgw` 前：旬中国人 → 后：我是中国人。
    3000 句评测首选：词组最短码打法 56.8% → 90.0%，逐字最短码打法 7.7% → 89.4%。
  - 用户自造词（拼音库里没有的）在整句里不再总被拆成单字。
  - 可露多条整句：`sentence_count = 2` 时 `qjkhlgw` 出「我是中国人 / 旬中国人」两条；配了 `sentence_cycle_key` 可轮换。
    组合区切法跟着高亮的整句走（`q'j'khlg'w` ↔ `qj'khlg'w`）。出厂 1/1 下组合区行为不变。
  - 码表方案下展开态 Tab 切分类不再被 `schema.pinyin.sentence_cycle_key = "tab"` 挡住（码表看自己那把键）。
- 触发条件：语法模型与组词在开了整句的方案上出厂即生效；多条整句需调 `schema.codetable.sentence_count`
- 回退旧行为：`schema.codetable.sentence_grammar_weight = 0` 关语法模型；组词无开关（设计变更）
- 钉住的测试：`wind-engine` `codetable::sentence::tests::composes_lexicon_word_across_char_units` /
  `user_word_missing_from_lexicon_gets_floor_frequency` / `grammar_picks_rank_one_and_plain_nbest_fills_the_rest`，
  `codetable::engine::tests::sentence_nbest_shows_count_and_fills_pool`；
  `wind-coordinator` `tests/codetable_sentence_nbest.rs`
- 来源：内部

## 2026-11-06 · 整句备选不再被第 1 名的同文切分挤掉（0.131）

- 合入：bdf132b8；范围：全拼 / 双拼主路径，仅 `sentence_count > 1`
- 变化：N-best 原取「前 k 条路径」再按文本去重，同一句的不同切分会占掉名额，备选就露不出来。现改为解码时按已拼文本去重，前 k 条即 k 条不同的句子。
  例：`xianchuanwazi`、露 2 条，选过一次「西安穿袜子」（学成整串临时词）后再输 → 前：西安穿袜子 / 先传 …（先穿袜子消失）；后：西安穿袜子 / 先穿袜子。
  `woshizhongguoren`、露 2 条 → 前：没有备选；后：我是中国人 / 卧室中国人。
- 触发条件：需把智能组词显示条数调到 ≥ 2；出厂 (1, 1) 不变
- 回退旧行为：无（修复）
- 钉住的测试：`wind-engine` `pinyin::tests::nbest_alternate_survives_after_top_sentence_is_learned`（旧逻辑下红）
- 来源：内部

## 2026-11-06 · 新增中英 / 中数切换处空格与英文后智能标点（0.131）

- 合入：6f8150db、57a94412；范围：中文主路径与各 overlay 的上屏前缀；中文模式空缓冲下汉字后的数字键；中文标点状态下的标点转换
- 变化：
  - 新开关 `input.spacing.cjk_latin` / `cjk_digit`（默认都关）：汉字与英文、汉字与数字**切换处**补空格，补在切换后那一笔前面。
    例：五笔「工」后临英 `Python` → ` Python`，再打「工」→ ` 工`；汉字后打 `3` → ` 3`（主键盘、小键盘都算）。
    标点永不前补；连续的英文之间不管；用户自己按过空格、鼠标点过别处、或输入法不知道光标前是什么时不补。
  - `commit_space`（英文方案 / 临英两份）仍是上屏后立即补尾随空格，之后接中文看到的是空格，不再重复补。
    临英那份新增覆盖中文方案主路径里的英文词库候选（码表 / 拼音的英文混入）：例：五笔 `git`（空格）→ 前：`git` → 后：`git `（开着时）。
  - 新开关 `input.punct.smart_after_latin`（默认关）+ `latin_smart_list`（出厂 `./_:@`）：英文词后的这些标点直出半角。
    例：临英 `Node` + `.` → 前：`Node。` → 后：`Node.`；`,` 不在出厂列表，仍出 `，`。
- 触发条件：均需手动开启（英文候选那条需已开临英的 `commit_space`）
- 回退旧行为：关掉对应开关；中英空格可按应用关闭（compat `auto_spacing = false`）
- 钉住的测试：`wind-coordinator/tests/auto_spacing.rs`、`latin_smart_punct.rs`；判据单测 `wind-punct` `spacing::tests`
- 来源：内部（设计见 `docs/design/auto-spacing-and-latin-smart-punct.md`）

## 2026-11-06 · 开整句 N-best 时第 1 名合成整句不再掉到第 2 名之后（0.131）

- 合入：d203d1e6；范围：全拼 / 双拼主路径，仅 `sentence_count > 1`
- 变化：第 1 名是多词拼出的整句时，第 2 名整句曾被当作「精确整词」，第 1 名因此降到它之下，块外排序后名次倒挂。
  例：`xianchuanwazi`、露 2 条 → 前：先穿袜子 / 西安穿袜子；后：西安穿袜子 / 先穿袜子。露 3 条 → 前：先穿袜子 / 西安川娃子 / 西安穿袜子；后：西安穿袜子 / 先穿袜子 / 西安川娃子。
  第 2 名与用户 / 临时词同文时它算词条，第 1 名照旧让位；第 1 名本身是词典词时（如 `nihao`→你好）不受影响。
- 触发条件：需把智能组词显示条数调到 ≥ 2；出厂 (1, 1) 不变
- 回退旧行为：无（修复）
- 钉住的测试：`wind-engine` `pinyin::tests::nbest_alternate_sentence_does_not_demote_top_sentence`（旧判据下红）、`nbest_alternate_merged_with_user_word_still_demotes_top_sentence`
- 来源：内部

## 2026-11-04 · `$SS`/`$AA` 重码折叠只认同码精确候选，拼音域普通候选恒让位（0.131）

- 合入：92fa87c2；范围：全拼 / 双拼 / 混输主路径（码表方案不变）
- 变化：组全码命中时，普通拼音候选（整句、简拼词、简拼回退补条）不再算重码。
  例：`js` 既是 `$SS` 组又有简拼词「技术」→ 前：折成组名，选了才进组；后：直接展开成员，同码简拼词仍在列表。
  码表域行为不变：同码码表精确词（混输下同码码表词）、精确码短语、同码精确命令、多数组同码，仍折叠为组名候选。
- 动机：拼音型方案下组码天然是简拼形态（声母缩写 / 双拼序列），0.129 之后任意声母组合都稳定产出同码候选，旧判据「非前缀补全 + 消费整串」让折叠成常态，短语全码自动展开失效。组码是精心设计的缩写，命令短语优先于泛化拼音预测。
- 触发条件：出厂即生效
- 回退旧行为：无（设计变更）
- 钉住的测试：`wind-coordinator/tests/group_expansion_rule.rs::pinyin_abbrev_words_do_not_fold_group`（旧判据下该用例红）；码表域用例未动，全照旧
- 来源：内部

## 2026-11-02 · 方案级每页候选数 `[candidate] per_page`（0.130）

- 合入：869e0c0d；范围：所有方案的主输入路径分页（翻页、数字键选词、展开网格行宽）
- 变化：方案文件或 `schema_overrides/{id}.toml` 的 `[candidate]` 写 `per_page = N` 后，该方案作为活跃方案时每页 N 条，
  切走即回到全局 `ui.candidate.per_page`。例：全局 7，五笔声明 `per_page = 5` → 五笔每页 5 条、拼音仍 7 条。
  临拼 / 快捷等 overlay 模式：`per_page_extended > 0` 不受影响；`= 0` 时跟随五笔生效的 5。
  值须为不小于 1 的整数，写错（0 / 负数 / 非整数）整条忽略并出现在方案降级提示里，不会变成 7。
- 触发条件：方案显式声明才生效；出厂方案均不声明，默认行为不变
- 回退旧行为：删除方案里的 `per_page` 行
- 钉住的测试：`wind-coordinator/tests/schema_ui_fold.rs`；`wind-config` 的 `candidate_generic_*`、`scheme_fold_read_gates`
- 来源：内部（通用折叠机制的首个使用者，见 `docs/design/schema-scoped-behavior.md` §3.4）

## 2026-11-01 · `$SS`/`$AA` 全码有重码时不自动展开；`$SS` 支持内嵌 `$CC` 成员（0.130）

- 合入：待合并；范围：码表 / 拼音 / 混输主输入路径（临拼、临英、特殊模式等 overlay 暂不变）
- 变化：
  - 全码匹配且同码**还有别的候选**（码表词、别的短语、另一个组）：前 → 组成员全部炸开，
    挤满候选页；后 → 折成一条组名候选（`is_group`），选中后才展开，且只列该组成员。
    例：`uu` 既是 `$SS("括号", …)` 又有码表词「乙」，现在候选是「乙 / 括号」。
  - 全码匹配且**无重码**：仍自动展开（不变）；前缀匹配：仍折成组名（不变）。
  - `$SS("组", "文本", $CC("显示名", 动作...))`：嵌入的 `$CC` 成员此前在候选里被静默丢弃，
    现在出为独立命令候选，选中只执行该成员的动作链。词库文件与短语库两条通路都生效。
  - 命令候选按「显示名 + 动作」去重，不再被同名普通候选吞掉。
  - 重码折叠下选中组进入展开态后，Backspace 先退回折叠视图（输入码不变），再按才删码；
    无重码、重查仍自动展开时不吞键，照常删码。Esc 不变（取消整个输入）。仅主路径。
    开关 `input.cmdbar.backspace_collapse_group`（默认 true，false = Backspace 直接删码）。
- 触发条件：出厂即生效
- 回退旧行为：无（设计变更）
- 钉住的测试：`wind-coordinator/tests/group_expansion_rule.rs`；
  `wind-phrase` 的 `test_cmdbar_array_embedded_command_members`、`dict_value_group_carries_command_members`
- 来源：内部

## 2026-10-31 · 简拼整长匹配之后逐级补短前缀词组与首声母单字（0.129）
- 合入：待合入；范围：拼音方案、纯简拼 / 混合简拼
- 变化：`tymh` 前：只有「头也没回」1 条 → 后：「头也没回」之后依次是 `tym`/`ty` 词组（他也没、同样、体验…），最后是首声母单字（他、它、她…）。`bxzd` 前：只有 4 字词 → 后：4 字词之后补「不想知」「必须」等前缀词组，再补「被、吧、把…」。整长匹配仍在最前，首选不变。
- 条数：三字及以上切点每层最多 50 条、两字切点 20 条（内部配置 `AbbrevFallbackConfig`，参考微软拼音不限、豆包 3 字不限 / 2 字 8 条）；首声母单字不设小限额，同直接打首字母；两个字母的简拼（`zd`）也补首声母单字。
- 触发条件：出厂即生效；输入须有「成不了音节的字母」（纯全拼不受影响）。首声母单字只在整串是纯简拼形态时补（`buxzd` 首音节已打全，不补 `b` 的单字）。
- 混输：表现不变。简拼出厂关（`schema.mix.enable_pinyin_abbrev`）；开启后码长内的部分候选仍被 `pinyin_partial_candidates` 过滤，回退只在超码长时可见。
- 实现注记：回退补的首声母单字不吃裸声母单字提权、权重置 0，否则候选上限收紧（约 290）时词组会先被截掉。
- 回退旧行为：`[schema.pinyin.abbrev] enabled = false` 关简拼；仅回退本条无配置，属设计变更
- 钉住的测试：`wind-engine/tests/pinyin_abbrev_short_fallback.rs`
- 来源：论坛 t371（A2-100）；对照微软拼音「整长匹配 → 词组 → 单字」

## 2026-10-24 · 拼音误读表：召回读错的词并提示正确拼音（0.128）

- 合入：feat/pinyin-correction、feat/misread-table-only；范围：全拼、双拼、混输的拼音侧、临时拼音
- 变化：
  - 整串打成表里的错误读音时，词库读不出的词也进候选：`tiaoyan` 前：无「调研」→ 后：「调研」排在
    完整候选末尾；`zhire` → 炽热、`bangbu` → 蚌埠。开「显示正确拼音」时内嵌
    `调(diao)研`，只标读错的字。
  - 召回候选权重取同页最低再低一档，存在完整的普通候选时不占首选，不计满码 / 短语自动上屏、
    不否决混输上屏；截断时与纠错候选共用保底名额。
  - 词库已收了错误读音的词不另召回，那一条按表标提示；简拼 / 前缀补全带出的同一个词不标
    （`yishn` 的「一刹那」不算打了 `yishana`）。
  - 选中召回候选后按**正确读音**学习（「调研」记在 `diao yan` 下，`learn_code` = 正确读音），
    不按用户打的 `tiaoyan` 造词，故它不会因为选过就变成 `tiaoyan` 下的普通候选。
  - 只认表，不做自动推断；错误拼写本身是高频词拼写的不收（`xinxin` = 信心，故不收「莘莘 xin xin」），
    打常用词时首页不混进召回项。评测集 A–F 类开 / 关误读逐位一致，打对的输入首页误读提示 0 条。
  - `[input.correction]` 任一项与两份误读表改动后，配置热重载即生效，不必重启。
- 触发条件：出厂即生效（`input.correction.hint.misread = true`）；内置表 `schemas/pinyin_misread.yaml`
  611 词（619 个错误读音），用户可在用户数据目录 `data/pinyin_misread.yaml` 追加或覆盖。
- 回退旧行为：`input.correction.hint.misread = false`。
- 钉住的测试：`wind-coordinator/tests/pinyin_misread.rs`、`wind-coordinator/tests/pinyin_correction.rs::builtin_misread_table_recalls_tiaoyan`、
  `wind-engine/src/pinyin/misread.rs`、
  `wind-candidate/src/candidate.rs::corrected_tests::misread_recall_does_not_take_top`
- 来源：内部（设计 `docs/design/pinyin-correction-and-hints.md` §6）

## 2026-10-23 · 拼音字母换位纠错：新增纠错候选、带标记、不占首选（0.128）

- 合入：feat/pinyin-correction；范围：全拼方案、混输的拼音侧、临时拼音；双拼不启用
- 变化：
  - 打错字母顺序或漏打 `g` 的输入出候选：`kiashi` → *开始、`yuoshi` → *优势、*有时…；
    `zhonguo` → *中国、`gonping` → *公平。前缀 `*` 是纠错标记，上屏文字不带。
  - 开 `gn_ng` 后另有：`gogn` 前：干呕功能、干呕… → 后：*共、*供…*工；`gognping` → *公平、
    `dagnshi` → *当时、`xign` → *型（「习惯」仍在）。
  - 纠错不删候选、不改其余候选的相对次序（切分、整句、简拼不走纠错边）：纠错候选按罚过的
    权重（与模糊同量纲）穿插其间，窗口内保底至多 4 条（取数上限的 1/10，不足 10 条的窗口不留）；原有候选可能因此被挤到窗口尾部之后
    （`yuo` 下「与」等 `yu` 子短语排到数百个 *有、*又… 之后）。
  - 打对的输入不变（`gongping`、`zhongguo`）；打字途中的半截（`zhon`）不带标记。
  - 存在完整的非纠错候选（主输入、临拼、快捷输入与特殊模式同一判据）（精确或模糊命中、吃满整串，简拼 / 前缀补全不算）时，纠错候选
    不占首选：把第一条这样的候选提到首位，其余次序不变。同一文字经纠错与非纠错都能得到时
    只留非纠错那条。
  - 混输满码自动上屏不把纠错候选计入「有拼音候选」：五笔 `hagn`（甗）照旧满码上屏。
- 触发条件：出厂即生效（`input.correction.enabled = true`，出厂开 `on_ong` / `vowel_swap`；
  `gn_ng` 出厂关——开它时 `xign` 这类简拼的首页会被 *型、*性… 占满）。
- 回退旧行为：`input.correction.enabled = false`；只去标记设 `input.correction.marker = ""`。
- 钉住的测试：`wind-coordinator/tests/pinyin_correction.rs`、`wind-engine/tests/pinyin_correction_floor.rs`、`wind-coordinator/tests/pinyin_correction_visibility.rs`、
  `wind-candidate/src/candidate.rs::corrected_tests`、`wind-engine/src/pinyin/hint_align.rs`
- 来源：内部（设计 `docs/design/pinyin-correction-and-hints.md`）

## 2026-10-23 · 拼音英文候选：位次、条数、首选让位、双拼默认位次（0.128）

- 合入：WindInput `676b4b70`；范围：拼音方案（全拼、双拼），空码补全页另含码表 / 混输
- 变化：
  - 全拼 `bus` 前：bus、不是 → 后：不是、bus；`rug` → 如果、rug；`but` → 不同、but。
    `test` / `app` / `old` / `web` / `hello` / `world` 英文仍第 1。
  - 小鹤双拼 `the` / `good` / `this` 前：英文第 1 → 后：中文第 1、英文第 2。
  - 开补全时 `world` 前：world、worldwide、worlds 占前 3 → 后：英文合计至多 2 条。
  - 空码补全页 `hi` 前：his、high、him、history、hi → 后：hi 第 1（码表 / 混输同样）。
- 触发条件：需开 `schema.pinyin.english_merge.enable`（出厂关）。首选让位只在首选是吃满整串、
  全为常用字、非拼凑句的拼音词，且（合并后 weight ≥ 3000 或为用户词）时发生；该英文完整单词
  在拼音或英文词频里选过（count > 0）即不再让。
- 回退旧行为：`exact_position = 1`（双拼回到英文可居首；首选让位无开关，选一次英文即免）；
  `max_count` 调大放宽条数。`prefix_complete` 已改名 `complete_min_length`（未发布过，无兼容）。
- 已知取舍：导入的大词库属用户词，不受 3000 门槛约束，其冷僻词同样会让英文排第 2。
- 钉住的测试：`wind-coordinator/tests/pinyin_english_policy.rs`、
  `wind-engine/tests/english_merge_pinyin_complete.rs`
- 来源：内部（续码表线）；参照 GH#229

## 2026-10-22 · 码表 / 混输英文候选：补全码长、位次、条数、两级否决上屏（0.128）

- 合入：WindInput `d67c5441`；范围：码表方案、混输方案
- 变化：
  - 码表新增 `complete_min_length`：设 4 时五笔 `gith`（中文有候选）也出 github；出厂 0 = 现状。
  - 码表开满码上屏时，英文词开头的 4 码（`abse` 荫棚 / absent）前：自动上屏 → 后：不上屏，
    等第 5 码出补全（修复：否决原先只看显示出来的完整单词）。
  - 混输开英文后：整串恰为英文单词（`good`）前：满码上屏 / 顶码 → 后：不上屏；
    码表与拼音都无候选时前：只出完整单词 → 后：至多 5 条前缀补全；截断时英文有保底席位。
- 触发条件：码表需开 `schema.codetable.english_merge.enable`；混输需开 `schema.mix.enable_english`（均出厂关）。
- 回退旧行为：码表 `block_commit = false` 且 `block_commit_on_word = false`；
  混输 `block_commit_on_english_word = false`；位次 `exact_position` / `complete_position`，条数 `max_count`。
- 钉住的测试：`wind-engine/tests/english_merge_policy.rs`、
  `wind-coordinator/tests/codetable_english_position.rs`、`wind-engine/tests/engine_manager.rs`（否决）
- 来源：维护者实测（短码不出英文）、论坛 t355

## 2026-10-30 · 码表行内通配：并查未启用扩展词库并标 `*`（0.129）

- 合入：WindInput（本提交）；范围：开启通配的码表方案、混输主码表
- 变化：行内通配（如 `uui?`）此前不看未启用的扩展词库，现在与反查模式一致（命令栏剪贴板反查 `dict.rev` 同样补查，码前带 `*`）：前追加这些命中
  （排在已启用之后，如「门头沟区」）。反查与行内通配里，未启用库命中的注释前加 `*`。
- 触发条件：需开 `input.reverse.lookup_disabled_dicts`（出厂关）；普通打字候选不受影响。
- 回退旧行为：关掉该开关。
- 钉住的测试：`wind-engine/tests/lookup_disabled_dicts.rs`、`wind-coordinator/tests/codetable_wildcard.rs`、
  `codetable_reverse.rs`
- 来源：维护者定（论坛 t348 / t361）

## 2026-10-30 · 混输下符号通配键首位作通配（0.129）

- 合入：WindInput `0c3caf8e`；范围：开启通配的五笔拼音混输方案
- 变化：通配键是符号（如 `?`、`/`、反引号）时，首位按它不再直接上屏标点，而是进缓冲作通配；
  字母通配键（`z`）首位仍按拼音。
- 触发条件：`schema.codetable.wildcard` 开且通配键为符号（出厂通配关、键为 `z`）。
- 回退旧行为：把通配键换回字母，或关闭通配。
- 钉住的测试：`wind-coordinator/tests/wildcard_symbol_lead.rs`
- 来源：维护者实测

## 2026-11-03 · 快捷输入历史并进英文段按热度重排（0.130）

- 合入：见提交 `feat(quick): 快捷输入历史并进英文段`；范围：快捷输入里同时启用英文与历史成员的实例
- 变化：文本透镜下，命中的历史（如 `font-size`）作为附加候选并入英文段，从第 9 位起算，与英文词
  同一道词频重排比热度（次数、最近一次），用得多的前移——历史用 3～4 次即可上到英文段首位，
  而用得更多的英文词（如 `font`）仍在其前。此前历史只落在英文段之后。
- 触发条件：成员含 `english` 与 `quick_input.history`、缓冲为纯小写前缀、词频开启；与词库同名的历史不并入。
- 回退旧行为：把历史成员排到英文之前（成员顺序优先），或关闭英文词频。
- 钉住的测试：`wind-coordinator/tests/quick_input_history.rs`（`hot_history_joins_english_segment_and_reaches_top`、`hotter_english_word_stays_above_history`）
- 来源：GH#253（维护者定方案 B）

## 2026-11-05 · 快捷输入历史在 Free / 大写英文透镜按英文调频排（0.130）

- 合入：见提交 `fix(quick): Free/大写英文透镜的历史按英文调频排`；范围：启用历史成员的快捷输入
- 变化：缓冲带符号或大写（`${R`、`Res`）时，历史候选此前只按累计次数排，不看英文调频策略；
  现在与文本透镜同一道英文词频重排（「一次到顶」下最近用过的居首）。与缓冲逐字相同的历史仍恒首位。
- 触发条件：`schema.english.frequency` 开启；策略为 `top` 时差异最明显。数字 / 词组透镜下的历史成员仍按次数降序，不过调频。
- 回退旧行为：关闭英文词频（回到次数降序、最近次之）。
- 钉住的测试：`wind-coordinator/tests/quick_input_history.rs`（`free_lens_history_follows_english_top_strategy`）
- 来源：用户反馈

## 2026-11-05 · 标点顶屏自动配对按右符号宽度回退光标

- 变化：候选随左符号顶屏时，此前按「候选前缀 + 左符号」长度回退，`你【】` 停在 `你|【】`；
  现在仅回退右符号宽度，停在 `你【|】`。TSF 将完整格数一次传入，避免 Shift 按住时多次调用覆盖。
- 触发条件：启用中文自动配对，并由标点顶出候选。
- 回退配置：无保留错误定位的开关；关闭 `input.auto_pair.chinese` 可停用中文自动配对。
- 钉住的测试：`handle_punct::pair_commit_tests::punct_top_commit_pair_cursor_ignores_candidate_prefix`
  （空前缀、单字、词组、扩展汉字，覆盖方括号与 Shift 圆括号）。
- 来源：Windows 记事本实测及 TSF 日志。

## 2026-11-05 · 加词编辑快捷键不再透传给宿主

- 变化：快捷加词面板内 Ctrl+Enter 打开编辑窗口后，此前 TSF 将回车再次交给宿主，可能导致聊天误发送；
  现在保留服务端的消费决定。面板内只返回 Consumed 的 Ctrl 组合也保持消费。
- 触发条件：Ctrl+= 进入快捷加词面板，再按 Ctrl+Enter；普通组码及临时模式的宿主快捷键仍清组合后透传。
- 回退配置：无保留穿透行为的开关；可用独立加词窗口快捷键 Ctrl+Shift+= 绕过面板。
- 钉住的测试：`shortcut_ownership_tests`、`wind_tsf/tests/ctrl_alt_cleanup_policy_test.cpp`，
  以及 `input_flow` 的 Ctrl 组合守卫、`quick_input_select_key` 的候选快捷键回归。
- 来源：论坛 t398、Windows 记事本 TSF 日志。

## 2026-11-22 · 拼音纠错：纠错读法吃满整串时不再被同文简拼读法挡掉

- 变化：简拼开着时，`buyogn`（不用）、`konglon`（恐龙）这类「非首字写错」的输入，此前同文的简拼读法
  （`bu`+`y`，只吃前几个键）先占位，纠错读法被去重挡掉，想打的词沉在简拼层第 3 位；
  现在纠错读法吃满整串时换掉同文的简拼读法，排到首位。
- 触发条件：开启拼音纠错，且输入含纠错规则命中的音节、同文词同时有简拼读法。同文的精确读法仍优先。
- 回退配置：无单独开关；关闭 `input.correction.enabled` 可停用纠错。
- 钉住的测试：`wind-coordinator/tests/pinyin_correction_visibility.rs`
  （`corrected_full_reading_beats_same_text_abbrev_reading`）。
- 评测（`pinyin_eval`，界面序）：出厂规则下 A–F 逐位不变，G 类首选 21.4%→22.6%；八条规则全开时
  G 类首选 71.6%→82.7%、首页 98.2%→99.2%，F 类（合法简拼与纠错冲突）首选 67.0%→66.7%（−6/2079）。
- 来源：GH#375。

## 2026-11-22 · 拼音纠错：纠错音节后可接简拼尾

- 变化：此前纠错只认完整音节，`yogny`（yogn 纠成 yong，再接声母 y）这类「错拼音节 + 简拼尾」没有词组候选，
  只剩单字；现在把纠错拼写换成正确音节后再转换一次，吃满整串的候选（混合简拼、前缀补全）按纠错计罚并入，
  `yogny` 出「拥有」、编码栏显示 `yogn'y`。错拼音节在任意位置都可以（`buyognx`）。
- 排序：并入简拼层，与合法的简拼候选按（罚过的）权重竞争；纠错不越过合法的整句读法。
- 触发条件：开启拼音纠错，输入含纠错规则命中的音节、其后还有无法成音节的尾巴；仅全拼、无手动分隔符。
- 回退配置：无单独开关；关闭 `input.correction.enabled` 可停用纠错。
- 钉住的测试：`wind-coordinator/tests/pinyin_correction_visibility.rs`
  （`corrected_syllable_followed_by_abbrev_tail`）。
- 评测（`pinyin_eval`，新增 H 类「错拼音节 + 简拼尾」，界面序）：出厂规则下 H 首选 0.1%→11.8%、首页 0.4%→24.0%
  （样本含出厂关闭的规则，可达上限约 25%），A–G 逐位不变；八条规则全开时 H 首选 0.1%→34.6%、首页 0.3%→97.5%，
  F 类首选 66.7%→65.9%（−17/2079）、首页不变。
- 来源：GH#375。
