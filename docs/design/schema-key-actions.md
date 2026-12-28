# 方案级按键功能表（`key_actions`）

> 目标：让「某个键在本方案里干什么」成为方案的属性，且动词表与既有热键系统共用一套。
> 直接诉求是「不同输入方案进不同的快符方案」，但设计要能装下「右 Shift 进英文方案、
> 再按回来」这类非模式类功能。
>
> 这是 [key-pipeline.md](../redesign/key-pipeline.md) 里预留但从未实施的 **S5「按钮自定义」**
> （见该文档 §3 挂载点表与 §4 阶段表），不是新开的机制。

## 1. 现状：三套动词表，值域重叠但互不相识

| 表 | 值域 | 触发形态 | 层级 | 落点 |
|---|---|---|---|---|
| 组合键热键 | `add_word` / `open_add_word_dialog` / `enter_temp_pinyin` / `enter_special:<id>` / `switch_schema:<id>` + `dispatch_hotkey` 的 8 个 | 组合键 | 全局 | `coordinator.rs` ~5390 起 |
| `ZKeyAction` | `none` / `temp_pinyin` / `temp_english` / `mix:<id>` / `special:<id>` | 单键（仅 z） | **方案级** | `handle_lifecycle.rs:269` |
| `trigger_keys` × 5 处 | 隐含「进入本实例」 | 单键 | 全局 | 见下表 |

> ⚠️ 本章记的是**设计当时**（2026-08）的现状，不是现在的代码。第一张表的值域已于
> 2026-09-18 合流为完整 `BoundAction`，动词也不再改写成 `enter_*` 形态，见 §7 六期。

五处 `trigger_keys`：`input.temp_pinyin` / `input.temp_english` / `schema.mix_modes[]` /
`schema.special_modes[]`，加上 `keys.toggle_mode_keys`。前四者的优先级是**代码顺序**
（`try_activate_mode`，`handle_lifecycle.rs`），不是数据；`match_special_trigger` 用
`.find()` 先到先得，两个实例配同一个键时后者**静默失效**。

> ⚠️ 真实顺序是 **临英 > 临拼 > special > mix**（`try_activate_mode` 里四个
> `*_trigger` 的调用次序）。本文档早先写成「临英 > 快捷输入 > 临拼 > 特殊模式」，
> **是错的**。五c 的迁移要复现这个顺序来决定争用归属，照错的写会让「同一个键配给
> mix 和临拼」的用户升级后进错模式——现象是「一直用的键突然变了功能」，极难联想到
> 是迁移干的。**以代码为准**；`handle_lifecycle.rs` 里那句同样错误的注释已一并修正。

**关键事实**：第一张表的值域已经覆盖了本设计需要的绝大部分动词，且 `enter_special:<id>`
与 `switch_schema:<id>` 这类带实例 id 的形态也已存在。本设计不发明动词，只做两件事：
把这套值域**扩展到单键**，并给它**加方案层**。

## 2. 统一动词表：四类，按生命周期分

分类不是为了整齐，而是因为**方案级覆盖对不同类的意义不同、插入点也不同**（见 §4）。

| 类 | 动词 | 生命周期 | 方案级绑定的价值 |
|---|---|---|---|
| **A 状态切换** | `toggle_mode` `toggle_punct` `toggle_full_width` `toggle_s2t` `toggle_t2s` `toggle_toolbar` `open_settings` `take_screenshot` `add_word` `open_add_word_dialog` | 瞬时 | **低——仅作功能补全**（已拍板）。切标点在哪个方案里都一样；真实用途只有「在本方案禁用某键的全局绑定」，而那是 D 类。排在最后一期，见 §7 |
| **B 模式进入** | `temp_pinyin` `temp_english` `mix:<id>` `special:<id>` | overlay，打完退回 | **最高**——快符按方案分流即此类 |
| **C 方案切换** | `toggle_schema:<id>` | 持久，带回程 | 高，但**有锁死风险**，见 §5 |
| **D 禁用** | `none` | — | 屏蔽全局绑定的第三态 |
| **E 命令直通** | `command:<cmdbar 表达式>` | 瞬时 | 同 A 类（后加，见 §7 七期） |
| **F 上屏并切英文** | `commit_and_english` | 瞬时 | 上屏键字符 + 切真正英文模式，供 `/` 等触发 Agent CLI 命令提示（见 §7 八期） |

> `switch_schema:<id>`（单向，无回程）**不进方案级表**，只保留在全局热键（已拍板）。
> 全局层已经提供了单向切换的完整能力，方案级表的定位是「在此基础上提供更多选择」，
> 不必重复提供一个自带锁死风险的同义动词。理由见 §5。

## 3. 配置形态

放在方案文件**顶层**（与 `[engine]` 平级，已拍板），不放 `[engine.codetable]` 下——按键
功能与引擎类型无关，拼音方案同样需要它。

```toml
# data/schemas/wubi86.schema.toml  或  schema_overrides/wubi86.toml
[key_actions]
backslash = "special:fuhao_wubi"     # B：五笔用五笔快符表
z         = "temp_pinyin"            # B：z_key_action 收编
rshift    = "toggle_schema:english"  # C：进英文方案，再按回来
grave     = "none"                   # D：本方案禁用全局的 ` 引导
```

**覆盖语义：逐键合并**（不是整段替换）。方案只声明要改的键，其余回落全局。
与 `CodeTableSpec` 的 tri-state 同源——`Option<BTreeMap<String,String>>`，`None` 与
空表都表示「整段跟随」。

★ **顺序无语义，键唯一**。这是选 Map 而非 `Vec<(key, action)>` 的理由：优先级由 §4.1 的
插入点决定，不由配置顺序决定。此处不能重蹈 `checkbox_group` 那个坑——那类 StrList 的顺序
带语义（优先级列表），而 GUI 恒按声明顺序写回，导致用户手改配置文件排出的顺序会在保存
任何一项时被静默改回去。Map 从类型上就没有这个问题：没有顺序可丢。

查表结果三态：

| 结果 | 含义 | 后续 |
|---|---|---|
| `Some(action)` | 方案显式绑定 | 执行，**跳过全局链** |
| `Some(none)` | 方案显式禁用 | 不执行，**也不落全局链**，键归普通输入 |
| `None`（未声明） | 未表态 | 落全局链（现状行为，逐字节不变） |

★ **`none` 哨兵是必需的，不是设计洁癖**。方案作者内联段与用户 override 的合并发生在
toml 层（`merge_toml`），而它**只能新增/覆盖，无法表达「删除 base 的某个键」**——base 里
有而 override 里没有的键恒保留。所以「本方案禁用某个绑定」只能靠显式值，不能靠"把这行
从 override 里删掉"。已实证，见 §10。

## 4. 与现有按键处理的兼容

### 4.1 插入点必须按类分，不能只有一个

现有顶层链（`coordinator.rs::handle_key_event`，keydown 方向，节选关键位次）：

```
 2  key_up 分支：CapsLock → handle_select_key_up → is_toggle_mode_keycode
 3  组合键热键匹配 → add_word / dispatch_bound_action_hotkey（BoundAction 全值域，见 §7 六期）
 6  密码框抑制 → PassThrough
 8  英文模式 → PassThrough          ← 分水岭
11  已激活独占模式分派
12  try_activate_mode（引导键 / z_key_action）
15  普通输入
```

位置 8 是分水岭：**在它之后的一切，英文模式下都跑不到**。现有模式引导键在 12，
所以英文模式下按 `\` 正常出反斜杠——这是对的，不能破坏。

于是插入点由**键有没有字符**决定，而不是由动作类别决定：

| 键的形态 | 判据 | 插入点 | 理由 |
|---|---|---|---|
| 有字符（`\` `z` `;`） | `punct_char(vk).is_some()` | **位置 12 内**（`try_activate_mode` 最前） | 英文模式下必须让它出字，否则该字符永远打不出来 |
| 无字符（`rshift` `F8`） | `punct_char(vk).is_none()` | **位置 2 / 3** | 没有字符可出，英文模式下拦截无副作用；C 类还必须在英文态生效才回得来 |

这条判据也解释了既有代码里一个看似不一致的地方：`switch_schema:<id>` 在位置 3
**刻意不判 `chinese_mode`**（`coordinator.rs:5439` 的注释：「切方案在英文态下同样该生效，
否则切到英文方案后这条路径就失效了，用户回不到中文方案」）——同一个道理，同一个坑。

### 4.2 字母键的活码前缀裁决要从 z 泛化到所有字母

z 现在的三重裁决（`handle_lifecycle.rs:207`）里，只有第 ① 条是 z 专有的：

1. `z_key_repeat` 开且有上屏历史 → 让位　　**（z 专有，且只对 `temp_pinyin` 成立，见下）**
2. 该键是**活码前缀**（`has_code_prefix`）→ 让位　　**（所有字母都该有）**
3. 否则执行 action

第 ② 条必须随 `key_actions` 泛化到任何绑了 action 的字母键。否则用户在某方案把 `u`
绑成功能键，`u` 开头的编码就在该方案里彻底打不出来了，且毫无提示。

#### ★★ z 在本项目里恒是活码：系统短语占了 37 个 `zz*` 编码

`data/system.phrases.toml` 默认就带 37 条 `z` 开头的标点/符号短语（`zzbd` `zzsz` `zzzm`
`zzpp` …）。因此 **`has_code_prefix("z")` 在任何方案里都恒为真**，z 的活码让位判据恒成立。
——这一条是事实，至今有效。

> ~~后果：**z 无法作 `special` / `mix` 的引导键**——那两类没有夺取回路，首键让位一次就是
> 永久进不去。z 只对 `temp_pinyin` 有意义。~~
>
> ⚠️ **这个后果推论错了**（2026-08-08 推翻，见 §4.2.1）。「让位」本身没问题，问题是让位
> 那一帧当时**产不出任何候选**，看起来才像「功能没生效」。门槛修好后 z 与 mix / 临英完全
> 可以共存。保留划掉的原文，是因为下面几节的设计都建立在这个错误推论之上。

想让快符类走引导键，用 `\`、`` ` `` 这类在码表里不产出编码的符号键——这条建议仍然有效
（快符是唯一真正不适合走 z 的目标，理由是它没有夺取回路，见下表）。

#### ★★★ 4.2.1 真正的成因：让位那一帧根本没有候选（2026-08-08）

「z 恒是活码所以功能进不去」不是事实，是一个**门槛错位**伪装成的事实：

| | 函数 | 前缀枚举门槛 |
|---|---|---|
| 让位判据 | `has_code_prefix` | `1`（**硬编码**） |
| 实际产出 | `build_candidates` | `input.phrase.min_prefix`（**默认 2**） |

`zz*` 那 37 条码长都 ≥2。判据用 1 命中、说「z 是活码前缀，得让位」；产出用 2 够不着、
一条也枚举不出来。五笔 86 的 z 又是死码、`z_key_repeat` 默认关——**让位换来一个完全空的
帧**：没进模式、没有候选、没有任何提示。用户看到的就是「按 z 什么也没发生」。

★ 让位的理由是「不让位这个字母就打不出编码了」。可那一帧本来就什么都打不出来
——**理由自我否定**。

##### ★★★ 两个「对齐门槛」的方向都错了，因为前提就错

我先后试过把两边对齐，**各被真机推翻一次**：

| 方向 | 做法 | 结果 |
|---|---|---|
| 判据降到产出 | 判据也读 `min_prefix`（2）→ z 不再算活码 | z 首键进模式，`zz*` 在该方案全部消失 ❌ |
| 产出提到判据 | 绑定字母的枚举门槛降到 1 | 按 z 弹出整屏 `$SS` 分组导航，`min_prefix` 形同虚设 ❌ |

（第一次 2026-08-08，用户："`zzbd` 这类符号在五笔输入时还是挺常用的，还是需要尽量支持"；
第二次 2026-08-09，用户："min_prefix=2 好像在这种情况下并没有生效，输入 z 时就直接出了短语"
——真机上 `zz*` 呈现为 `1 标点 2 数字 3 字母 4 偏旁` 的分组条目，提前一级列出来尤其吵。）

★★ **两者回答的根本不是同一个问题**，不该被对齐到任何一边：

| 函数 | 问的是 | 时态 | 门槛 |
|---|---|---|---|
| `has_code_prefix` | 「z 在这方案里是不是活的编码」 | **前瞻**（`zzbd` 存在即算） | `1`，存在性 |
| `build_candidates` | 「刚打了一个 z，现在显示什么」 | **当下**（显示策略） | `input.phrase.min_prefix` |

把它们当成同一个问题，就只能在「砍掉 `zz*`」和「无视用户配置」之间二选一——而正确答案
两个都不是。

##### 采纳方案：让位不变，那一帧的**反馈另找来源**

判据让位是对的。缺的只是**让位那一帧的反馈**，而反馈不必是短语候选：

| 打法 | 归属 | 机制 |
|---|---|---|
| `z` | 让位，候选＝**重复上屏** | 活码前缀判据 + `leading_letter_repeat_text` |
| `zzbd` | 系统标点短语 | 正常码表输入，精确命中 |
| `z1` / `zri` | 目标模式 | `try_z_fallback` 破前缀夺取 |

重复上屏的**资格有两个来源**，合并在 `leading_letter_repeat_text` 里（用户 2026-08-09
拍板「只显示重复上屏；没有重复的则显示快捷模式提示」，并指出这块与快捷输入功能重复、
需定优先）：

- `z_key_repeat`：z 专有的老开关；
- 该字母绑了 `mix:<id>` 且那个 mix 的 members 含 `quick_input.repeat`——**按下去本就是要进
  那个模式，把它空缓冲帧的能力提前一格给出来**。没有这条，走让位路径的引导键永远到不了
  mix 的空缓冲帧（夺取路径的 `mix_buffer` 恒等于残余码，至少一个字符），那个成员对这类
  配置形同虚设，正是用户报的「z 进的快捷输入没有重复输入功能」。

真机上那个「空帧」是**两个来源同时缺席**：`zz*` 被 `min_prefix` 挡住、`z_key_repeat` 默认关，
而 mix 的 repeat 成员结构上不可达。

> 待做：没有上屏历史时（刚启动的第一次输入）那一帧仍是空的，用户要的是此时显示「快捷模式」
> 提示。需要新的候选类型 + 状态位，消费点参照 `mix_repeat`（选词记录 / 造词 / 标点顶屏
> 三条都要绕开）——单独一步做，不与本次改动混在一起。

> ⚠️ **这就是为什么这个 bug 能活这么久**：headless 测试的 `store` 是 `None` → 短语层恒空
> → `has_code_prefix` 里短语那两条判据**根本不执行**。测试演示的一直是「z 是死码、首键
> 直接进模式」，真机跑的是「z 有 37 条 `zz*` 前缀」那条——两边结构性分叉，测试再绿也盖
> 不住。现已补 `Coordinator::debug_install_phrases` 直接装载短语层，`z_three_paths_coexist`
> 等用例才第一次与真机同构。

#### 解法：夺取回路推广到临英与 mix（2026-08-06 实施）

用户诉求是「z 也能进快捷输入 / 临时英文」。既然首键恒被让位，唯一通路就是**延迟一键的
夺取**——这正是 `try_z_fallback` 为临拼做的事，把它推广即可（该前提至今成立；2026-08-08
修的是让位那一帧的**内容**，不是让位本身，见 §4.2.1）：

| 目标 | 支持夺取 | 残余码语义 |
|---|---|---|
| `temp_pinyin` | ✅ 原有 | 拼音（`znihao` → `nihao`） |
| `temp_english` | ✅ 新增 | 英文原文（`zabc` → `abc`） |
| `mix:<id>` | ✅ 新增 | 自由输入（日期/计算/拼音/英文各自试） |
| `special:<id>` | ✅ 2026-11-29 补上（原「刻意排除」作废） | 仅字母；原先的顾虑（残余码在符号表里多半查不到、`show_all_on_enter` 的「进入即浏览」夺取路径给不了）见下文补记：开了该选项的特殊方案改走首键直接进模式 |

配套改的两处（**必须与夺取目标一一对应**）：`active_hijack_buffer` 与 `rewind_hijack` 的
模式枚举。那边认得、这边漏了，回退会走 `reset_exclusive_modes` 兜底——状态清得掉，但
各模式自己的收尾（`committed_segs`、cursor、mix 的透镜态）不跑，留下半清理的残局。

`zz*` 短语因此完好：打第二个 z 时 `has_code_prefix("zz")` 仍为真，不夺取。

> ⚠️ 测试环境与真机在这里**不同构**：真机靠 `system.phrases.toml` 的 37 条短语让 z 成
> 活码，而短语层要经 redb 建立，集成测试 `store` 为 None → 短语层为空 → z 成死码 →
> 首键直接进模式，**根本走不到夺取路径**。`tests/schema_key_actions.rs` 为此自建带
> `zz*` 编码的临时方案（`make_data_dir_with_z_code`）来复现同一形态。头一版测试没意识到
> 这点，断言「首键应让位」直接红了——那次红是有价值的，它暴露的正是环境差异本身。
>
> ★ 那个绕法只复现了**码表侧**的活码，短语侧判据仍然从不执行——§4.2.1 那个 bug 正是
> 从这个缺口漏过去的。现已补 `Coordinator::debug_install_phrases` 直接装载短语层，
> 新用例（`z_three_paths_coexist` 等）走的是真正的短语路径。

> 2026-08-06 曾拟改成「方案表显式绑定不查活码」以放行 z，被用户否决——代价是那 37 条
> 默认短语在配了 z 绑定的方案里全部失效，而它们是所有用户都有的功能。
>
> ★ 2026-11-29 **部分推翻**：对**没有夺取回路**的目标，让位一次就再也进不去，绑定形同虚设
> （AtomGit #10：五笔里 `z = "special:ls"` 无效）。用户写下这一行就是声明这个字母归功能，
> 其下的 `zz*` 由他自己腾挪，我们无从检测。故方案 `[key_actions]` 里**显式写的**、且目标没有
> 夺取回路的绑定不再按活码前缀让位（`bound_key_decision_layered` 的 `explicit`）。有夺取回路的
> 目标、`z_key_action` 兜底、全局层绑定仍按上文仲裁，`zz*` 照常共存。
>
> 同日 **special 补上夺取回路**（用户拍板「和临时拼音一样，不影响原生 z 的其它功能」）：首键 z 让位，
> 继续打字母才以残余码进入该特殊方案，退格退回边界还原；上表「special ❌ 刻意排除」作废。代价是
> `show_all_on_enter`（进入即浏览整表）夺取路径给不了那一下——所以开了它（且没开 `z_key_repeat`）的
> 特殊方案改走**首键直接进模式**：z 不让位（`bound_key_decision_layered` 的 `z_browse`），整表、版式、
> 每页数、命令标记都随特殊方案；`State::special_z_lead` 记下这次进入，模式里空缓冲时第二个字母若让
> `z…` 成为活码前缀（`zz*`），`special_back_to_normal` 退回正常码表输入，`zzbd` 照常命中。
> （曾试过把整表注入让位帧：它是主路径的一帧，版式 / 每页数 / 命令标记都不随特殊方案，已弃。）
> 没开 `show_all_on_enter` 的仍走「首键让位 + 夺取」。z 自己是一简码 / 精确码短语（郑码、二笔）、或活跃方案
> 不是码表（拼音 / 混输）时，首键直接进模式不适用（`has_exact_code("z")` 与 `special_z_lead` 的引擎门禁）。开了 `z_key_repeat` 且有上屏历史时，重复上屏
> 排整表第 1 位（`update_special_candidates` 空缓冲帧，形态同重复上屏项：纯文本上屏、不记词频、
> 不给调位）；不想被它占位就关 `z_key_repeat`，整表原样，快符的位置语义不受影响。
> 仅接受字母（数字仍是选词键）。`active_hijack_buffer` / `rewind_hijack` 已同步补上 `Special`。
> 生僻字、反查本来就有夺取回路，一并归入「有回路」一侧。
>
> ⚠️ 排查这条时我先用 `code = "z` 搜 `system.phrases.toml` 得到 0 条，据此判断「z 没被
> 系统数据占用」——实际文件里用的是单引号 `code = 'z'`。**用错误的检索方式得到空结果，
> 然后把它当成"不存在"的证据**，与 `project_input_diagnostics_hud` 记的「"没数据"≠"数据
> 是 0"」同形。搜不到时先验证检索式本身能不能搜到已知存在的东西。

#### ★ 第 ① 条按「目标有没有夺取回路」收窄（用户拍板，2026-08-06 真机后）

`z_key_repeat` 与模式功能本可共存——它只在**首键**生效。但共存的前提是目标模式有补救通路：

| 目标 | 夺取回路 | repeat 抢走首键的后果 |
|---|---|---|
| `temp_pinyin` | 有（`try_z_fallback`） | 无碍：继续打字母时 `z…` 破活码前缀，仍被夺取进临拼 |
| `special` / `mix` / 临英 | **无**（只支持首键进入） | **这个方案里永久进不去** |

快符最吃亏：它开 `show_all_on_enter`，全部价值就在首键那一下「进入即列出符号表」，被
repeat 抢掉等于该功能不存在。

故第 ① 条只在 `action == TempPinyin` 时成立。★ **判据落在「目标有没有补救通路」，不是
「谁更重要」**——前者可验证，后者会随人而变。

### 4.3 与 `leading_chars` 的冲突：方案级绑定优先

`code_char_takes_lead`（`handle_lifecycle.rs:78`）现在的规则是「符号已被方案声明为首码
⇒ 引导键让位给码表」。方案级 `key_actions` 绑了同一个符号时，**绑定优先**。

理由：该函数存在的目的是**跨层仲裁**——全局配的引导键不该抢方案自己的码元。而
`key_actions` 与 `leading_chars` 是同一层（都在方案里）的两条声明，显式绑定优先于
从字符集隐式推导。同层冲突不适用跨层规则。

设置页应对这种同层冲突给 `Coexist` 级提示（该分级机制见 `key_conflict.rs`），不是
`Blocking`——内核有确定裁决，两条配置都不算坏。

### 4.4 修饰键只能走 keyup 轻敲，且会再次触碰 `is_toggle_mode_keycode`

`rshift` 这类纯修饰键绑任何 action，通路只能是 **keyup 轻敲**，三条理由各自独立成立：
keydown 不能吃（吃掉会让 AutoCAD 看不到修饰键）、keydown 上判定会让 `Ctrl+A` 的第一下
Ctrl 误触发、宿主对按住的键重复发 keydown（实测 28 秒 145 次）会连续触发。

做法复用既有机制、C++ 零改动：注册进 `CompiledHotkeys.key_up`，由 `IsKeyUpHotkey` 接管。

C++ 零改动已查证（`KeyEventSink.cpp`）：`IsKeyUpHotkey` 命中只是把该键标记成
`isToggleModeKey`（历史命名，实为「这个键的 keyup 要送服务端」），而 keydown 侧
`*pfEaten = !_IsPureModifierKey(wParam)` —— **纯修饰键一律放行不吃**，AutoCAD 那个坑
早已修过。C++ 不关心服务端拿这个 keyup 干什么。

#### ★ 缺口：方案级表的键怎么进转发集（2026-08-07 补，原设计漏了这一环）

上面那句「注册进 `CompiledHotkeys.key_up`」隐含了一个当时没验证的前提。实际情况是：
**`CompiledHotkeys` 由 `ConfigBundle::build` 从全局 `Config` 编译，方案文件根本不在其中**。
而 `key_up_tsf_hashes()` 是推给 C++ 的白名单——不在里面，TSF 就不发这个 keyup，
绑定在配置里躺着但永远不触发。这是 keyup 类绑定**唯一**的可达性来源。

修法：转发集取**所有方案的并集**（`EngineManager::all_key_action_keys`，启动时算一次），
动作按**活跃方案**裁决。

| 方案 | 取舍 |
|---|---|
| 并集（选用） | 静态，无时序风险。代价：方案 A 绑的 `rshift` 在方案 B 里也被转发但不动作——keydown 不吃、服务端查表落空即 return，宿主无感 |
| 按活跃方案裁剪 | 每次切方案都要重编译 + 重推白名单。漏一次的表现是「刚切完方案这个键不灵，点下别的窗口又灵了」——低频、难复现 |

`all_key_action_keys` 走的是**静态** `read_schema(id, data_dir, override_dir)`，不需要方案
被加载，故在 `Coordinator::build` 里 `EngineManager` 刚建好就能算。

> ⚠️ **必须重查 `is_toggle_mode_keycode` 的判定**。该函数原本按「key_up 表里有没有这个
> key_code」判定，`select_key_groups` 进表时已经踩过一次（只配了选词用的 Ctrl 会被当成
> 切换键，空闲敲 Ctrl 莫名切中英文），修法是**按 `action` 过滤**而非按键码。`key_actions`
> 的修饰键条目进表是第二次触碰这条，同样要按 action 过滤。
>
> 实施时用了独立 action 名 `schema_bound`（不复用 `toggle_mode`），故该函数无需改动——
> 但这正是因为它当初已经改成按 action 过滤了。

keyup 分支内的优先级，沿用既有裁决「有候选选词、无候选切换」：

```
handle_select_key_up（二三候选键，有候选时赢）
  → key_actions 查表（handle_bound_modifier_key_up）
  → is_toggle_mode_keycode
```

#### ★★ C 类只能绑修饰键：两条独立理由指向同一结论

`toggle_schema` **不在有字符的键上生效**（core 侧忽略并 `warn`，设置页给行内提示）：

1. **英文模式分水岭**（§4.1）：有字符的键走 keydown 位置 12，英文模式下根本到不了。
   切到英文方案后按不动 = 回不来，而回程正是这个动词存在的理由。
2. **锁约束**（实施时发现）：`enter_bound_action` 的契约是「调用方持 `State` 锁」，而
   `toggle_schema_by_id` → `finish_user_schema_switch` 自己 `state.lock()` —— 在那里调
   就是死锁。故 C 类由 `run_toggle_schema_action` 在**锁外**执行。

两条各自独立成立，都指向「C 类 ⇒ 无字符键 ⇒ keyup 通路」。判据仍是**键的形态**，
不是动词类别——这与 §4.1 的表格是同一条规则的两次应用。

### 4.5 与全局 `trigger_keys` 的关系（一期不动全局）

一期只加方案层，五处 `trigger_keys` 原样保留。查表未命中即落原有链，**未配置
`key_actions` 的用户行为逐字节不变**——这是一期可以低风险交付的前提。

全局层的收编（把五处折算进 `keys.key_actions`、删掉硬编码优先级链、冲突检测上线）
留到三期，届时才动既有行为，需单独排期与真机验证。

## 5. `toggle_schema` 的回程语义与防锁死

### 为什么方案级不允许 `switch_schema`

方案级绑定 + 单向方案切换 = 可锁死用户：

> 五笔方案里 `rshift` → 切到英文方案 → **英文方案的 `key_actions` 里没有 `rshift`**
> → 回不来，只能去点工具栏。

两条配置各自都对，组合起来功能归零——与 `enter_behavior` 那次「`clear` 与
`space_as_input` 各自正确、叠加后临英一个上屏通路都不剩」同形。

`toggle_schema` 从结构上免疫：回程由**运行时来源**决定，不依赖目标方案的配置。

### 回程规则（已拍板：回到来源）

来源记在运行时状态，**不落配置**：

```
五笔 --按--> 英文 --按--> 五笔
拼音 --按--> 英文 --按--> 拼音
```

边界行为：

| 情形 | 行为 |
|---|---|
| 已在目标方案、无来源记录（如刚重启） | **无操作**（不切走），避免把用户送到没待过的方案 |
| 在目标方案期间用别的方式切了方案 | 来源失效，**无操作**——见下方「怎么失效」 |
| 在目标方案期间中英态/大写被别的方式改了 | 落点被扰动 ⇒ **重新落地**（来源保留）——见下方「落点」 |
| `toggle_schema:<自己>` | 无操作 |
| 目标方案不存在 / 加载失败 | 安全失败，不记来源（否则下次按会把用户送去一个他从未离开过的地方） |

### 落点：回程的前提是「还完好停在上次送达的地方」

★ 更准确的表述不是「往返键」，而是：

> `toggle_schema` 的本义是**去目标**；「回来源」只是一个附加优待，仅当此刻仍**完好停在
> 上次这把键送达的落点上**时才兑现。落点被扰动 ⇒ 退回本义，重新落地一次。

原实现的回程判据只有方案代际，而切中英文、开大写都**不动代际** ⇒ 记录照旧"有效" ⇒
真机报障：「从五笔一键切到英文方案，又用别的方式切了英文状态，再按却切回了五笔」。

判据从哪来不靠枚举，而是**去程自己断言了什么**：`finish_user_schema_switch` 断言的正是
「活跃方案 = 目标、中文态、CapsLock 关」（后两者的理由写在那个函数里——它们开着时按键
根本不进引擎）。回程是去程的撤销，**去程断言过的东西不再成立时，就没有可撤销的东西了**。
落点快照 `ToggleLanding` 因此恰好是这三项，一一对应。

⚠️ 将来给 `finish_user_schema_switch` 加新断言时，`ToggleLanding` 必须同步加一项——漏项
没有任何编译期或测试期信号，表现是那一维被扰动后回程静默失准。

两个实现要点：

- 写入侧与比对侧**共用** `Coordinator::toggle_landing()` 一个取值函数。落点的定义只有一
  处，两侧不可能取到不一致的值（同类漂移在候选去重的分组键上翻过一次）。
- 落点记的是**送达时的实际状态**，不是理想状态。所以 CapsLock 注入失败时快照里就是
  `caps_lock: true`，下次比对照样相等——这条路径天然容错，不会卡在「永远回不去」。

### 来源怎么失效：代际校验，不是散点清空

★ 实施时发现的坑：切 active 方案在协调器侧有**五条路径**——循环键、直达热键、命令栏
`switch_schema`、菜单 `select_schema`、设置页 `schema.setActive` RPC，而
`finish_user_schema_switch` 这个名为「统一收尾」的函数**只覆盖前两条**（它的文档注释
本身就承认「三个入口行为各自漂移过」，它收敛的是其中两个）。

把「清来源」挂在那里只能清一半，剩下三条的漏接表现是「往返键把用户送回几步之前的
方案」——低频、难复现、且看起来像随机跳转。

改为**代际校验**：`EngineManager` 持一个 `schema_generation` 计数，来源记录连同写入时的
代际一起存，读取时比对是否仍相等。期间任何路径切过方案，代际就对不上，来源自动失效。
零散点接线。

两个实现细节：

- 代际递增与 `active_hook::notify_active_changed` **绑死在 `on_active_changed` 里**，不是
  各赋值点自己加。漏掉通知会让设置界面的方案显示不刷新（看得见、会被报），漏掉计数只在
  往返键这个低频路径上出错（看不见）——**把易漏的接线搭在不易漏的接线上**。
- 只比对方案 id 不够：「切走又切回来」与「从未变过」在 id 上完全同形，非有代际不可。

★ **代际与落点回答的是两个不同问题，不可合并**：代际决定「来源还算不算数」（去过别的
方案 ⇒ 五笔已不是上一站，作废），完整落点决定「这一按是回程还是重新落地」。原实现只有
一个判据，被迫用它同时回答两个问题，必错一个。

同样地，「方案级绑定 + 目标方案没配同键」的临时授权（`schema_toggle_key_authorized`）
**只看代际、不看落点**：它回答的是「这把键归不归我管」。两者合成一个判据的话，中英态一
被扰动这把键就漏回全局链、多半撞上 `toggle_mode` 去切中英文——用户配的是「切方案」却
切了中英文，比送错方案更难排查。授权成立后一律转交 `toggle_schema_by_id`，与全局
`keys.key_actions` 配置走**同一条路**；曾经这里有一份只看代际的独立回程实现，判据一分叉，
同一个 bug 就只在其中一种配法下复现。

## 6. 存量迁移

| 旧 | 新 | 时机 |
|---|---|---|
| `schema.codetable.z_key_action` | **不迁移，改为回落**（见下） | 二期 |
| 五处 `trigger_keys` | `keys.key_actions` | 五期 |

### `z_key_action` 为什么不迁移而是回落

原计划把它 `migrate_*` 成 `key_actions["z"]`，实施时发现**迁不过去**：`z_key_action` 是
**全局配置**（`config.toml` 的 `schema.codetable`，方案经 `CodeTableSpec` 覆盖），而
`[key_actions]` 在**方案文件**里。全局值不知道该写给哪个方案——用户装了五个码表方案，
迁移代码没有依据挑其中一个。

改为查表时**两个来源、方案表优先**（`Coordinator::bound_action_for`）：

1. 方案的 `[key_actions]` 里显式写了 `z` → 以它为准（含显式 `"none"` 禁用）
2. 没写 → 回落 `schema.codetable.z_key_action`（其自身已含全局→方案的折叠）

存量配置因此零改动继续生效，而新写法可以逐方案覆盖它。代价是 z 在两处可配，靠文档与
设置页说明消化——比起为迁移瞎猜一个目标方案，这个代价更小。

`ZKeyAction` 类型改名 `KeyAction`（值域扩充，解析逻辑不变）。注意与 `wind-coordinator`
既有的 `KeyAction`（按键返回值）**重名**——建议叫 `KeyBinding` 或 `BoundAction`，命名在
实施时定。

## 7. 分期

| 期 | 内容 | 风险 |
|---|---|---|
| ~~一~~ ✅ | `toggle_schema:<id>` 动词 + `keys.key_actions` 全局表 | 已完成 |
| ~~二~~ ✅ | 方案级 `[key_actions]` 表（B/D 类 + 有字符键）+ 字母裁决泛化 | 已完成 |
| ~~三~~ ✅ | 设置页动态列表编辑器（见 §9.3） | 已完成 |
| ~~四~~ ✅ | 无字符键（修饰键 keyup 通路）+ C 类进方案级表 | 已完成 |
| 五a | ~~A 类补全~~ ✅ | 已完成 |
| ~~五b~~ ✅ | 冲突检测（方案级 × `leading_chars`） | 已完成 |
| ~~五c~~ ✅ | 全局层收编（四处 `trigger_keys` → `keys.key_actions`） | 已完成 |

设置页排在三期而非最后：二期交付后能力只能靠手改方案文件使用，中间隔太久等于没交付。
A 类反过来排到最后——它是功能完整性，不是任何人的诉求。

### ✅ 真机验证状态（2026-08-06，Dev 变体 / wubi86 + wubi86_pinyin）

| 项 | 结果 |
|---|---|
| 方案级 `backslash` 改向另一个快符表 | ✅ 按候选内容确认，不是靠"有没有候选窗" |
| `none` 禁用全局引导键（`;` 直接出分号） | ✅ 修掉「两条通路只接一条」后通过 |
| `toggle_schema` 往返 + 来源失效 | ✅ 含「用别的方式切走后不再弹回」 |
| z 夺取进快捷输入（`zri`） | ✅ 日志确认走 `z-fallback: hijacked to mix` |
| `zz*` 系统短语不受影响（`zzbd`） | ✅ |
| 夺取后退格还原 | ✅ 两处模式枚举确实一一对应 |
| 夺取后回车放弃整段，首 z 归还 | ✅ 上屏 `zri` 而非 `ri` |

⚠️ 未在真机验证：z 夺取进**临时英文**（实现与 mix 同一条 match 臂，单测覆盖）。

### ✅ 真机验证状态（2026-08-08 ~ 08-09，同上环境）

四期（修饰键 keyup 通路 + C 类）、五a（A 类）、五b、五c 全部真机通过。z 键那一轮的补测：

| 项 | 结果 |
|---|---|
| A/C 类动词在方案级表里（`rshift` 往返、`grave`） | ✅ 用户确认 |
| z 夺取接数字与符号（`z1`、`z1+2` 算式） | ✅ 修掉「夺取只挂字母臂」后通过 |
| 按 z 那一帧不列 `zz*` 分组（尊重 `min_prefix`） | ✅ 两次修反方向后定案 |
| 按 z 那一帧显示「重复上屏」 | ✅ 不需另开 `z_key_repeat` |
| `zzbd` 系统标点短语 | ✅ |
| 回车上屏含引导字母 `z` | ✅ 走 `guide_to_return` 单点 |

> 已知且用户接受：**无上屏历史时那一帧仍为空**（刚启动的第一次输入）。z 绑其它模式
> 同理。做成提示条需要新候选类型 + 状态位（消费点参照 `mix_repeat` 的三处），
> 收益不抵风险，暂不做。

★ 测试步骤本身要能证伪：`backslash` 那项第一次报"正常"，日志却显示走的是旧路径——
当时给的判据是「进 quick_symbols」，而它和 `kf` 的候选窗外观一致，**判据无法区分两种
结局，产出的"通过"就不含信息量**。改成「看第一屏是哪个表的符号」才测得出。

一期落地情况（`keys.key_actions` 全局表 + `toggle_schema:<id>`）：

- 一期就建 `keys.key_actions` 而不是加一张 `schema_toggle_hotkeys` 平行表，是为了让四期
  「全局层收编」直接扩充动词即可，不必先拆掉一个临时机制。键名走 `parse_hotkey`，
  组合键与单键同一形态，与二期方案级表的键形态天然统一。
- 动词走**白名单**（`is_supported_key_action`）。写错的动词若静默进热键表，按下时分发端
  匹配不上、什么都不发生，与「热键没注册上」完全同形，用户无从分辨是自己拼错了还是
  功能坏了。
- 无字符键（`rshift` 那类）仍不可用——它要走 keyup 轻敲通路，是四期的事。一期能配的是
  组合键，如 `"ctrl+shift+n" = "toggle_schema:english"`。

二期落地情况（方案级 `[key_actions]`）：

- 字母的「活码前缀」裁决按计划从 z 泛化到**任意绑了动作的字母键**
  （`bound_action_key_yields`）。没有这条，用户在某方案把 `u` 绑成功能键后，`u` 开头的编码
  在该方案里就彻底打不出来且毫无提示。`z_key_repeat` 那条**仍是 z 专有**——repeat 功能
  本身绑死在 z 上，不是通用概念。
- 字母键沿用「仅码表引擎」的限制（拼音/混输里字母全是有效输入，借作功能键会丢首字母）；
  **符号键不限引擎**——拼音方案里用 `\` 进快符同样合理，这是二期新增的能力。

四期落地情况（修饰键 keyup 通路 + C 类）：

- 修饰键的键名解析**单开一张表**（`keymap::modifier_name_to_vk`），不并进 `KEY_TABLE`。
  后者是**引导键**的配置解析入口，而引导键走 keydown、修饰键在那条路上根本不工作——
  并进去就等于让引导键设置项接受一个「配得上、永远不触发」的值，与已修掉的「临拼触发键里
  那个失效的 z 选项」同型。另一半理由是 `KeyDef.prefix`：修饰键没有字符，填什么都是假的。
- 转发集的可达性缺口见 §4.4 的补充段——那是原设计漏掉的一环，也是四期真正的工作量所在。
- C 类只能绑修饰键，两条独立理由见 §4.4 末段。
- 仍未做：**A 类**（`toggle_punct` / `take_screenshot` 那类）进方案级表，属五期。

### ✅ 四期 + 五a 真机验证（2026-08-07，Dev 变体 / wubi86_pinyin）

| 项 | 结果 |
|---|---|
| `rshift = "toggle_schema:wubi86"` 去程 | ✅ TSF 确实按新白名单转发了修饰键 keyup |
| 回程（**目标方案 wubi86 自己没配任何 `key_actions`**） | ✅ 回程授权机制成立 |
| `grave = "toggle_punct"`（A 类绑有字符键） | ✅ |
| 缓冲非空时按 `` ` `` 不切标点，走正常输入 | ✅ |
| 二期的 `\` 进快符、`;` 出分号未被本轮碰坏 | ✅ |

★ 转发集那条是本期唯一的跨进程环节，也是设计文档原本漏掉的一环（见 §4.4 补充段）——
单测只能证明「hash 进了集合」，「TSF 拿到集合后真的转发」必须真机。

五a 落地情况（A 类补全）：

- 8 个动词（`BoundAction::DISPATCH_ACTIONS`）转交 `dispatch_hotkey` 执行，不复制实现。
  `add_word` / `open_add_word_dialog` **刻意不收**：它们要返回占位 composition 激活
  C++ 转发全部按键，不符 `dispatch_hotkey` 的 `bool` 契约，在按键路径上是单独特判的。
  收进来就是个「按了没反应」的选项。

#### ★★ A 类不是铁板一块：再分一次的判据

§2 把 A 类整体标为「瞬时状态切换」，实施时发现它内部还得再切一刀，判据是
**「这个动作是不是『从英文态出来』的手段」**：

| 动作 | 限修饰键 | why |
|---|---|---|
| `toggle_mode` / `switch_engine` | **是** | 正是用来离开/返回英文态的。绑有字符键 ⇒ 单程票（keydown 链在分水岭之后），与 `toggle_schema` 完全同型 |
| `toggle_punct` / `toggle_s2t` / `toggle_t2s` / `toggle_toolbar` / `take_screenshot` … | 否 | 本就只在中文态有意义——全局那份也带 `CHINESE_ONLY` |

★ 这与 §4.1 的「键有没有字符」是**正交的两问**，合起来才定得了插入点。只看 §4.1
会把 `toggle_mode` 放到 keydown 路径上，配完能用、切到英文就废。

实现上 A/C 两类合并成一个分流口 `run_lock_free_bound_action`——它们的共同点不是
语义而是**调用约束**：目标函数（`dispatch_hotkey` / `toggle_schema_by_id`）都自己加
`State` 锁，一律锁外执行；B 类相反，它建 overlay、需要 `&mut State`。keydown 路径因此
是「判定在锁内、执行前 `drop` guard」。

### ✅ 五b / 五c 落地记录

五b 落地情况（冲突检测）：

- `getConfig` 新增只读旁路字段 `leadingCodeKeys`（键名数组），设置页据此在行内提示
  「本方案码元」。用**中性措辞而非标红**：同层冲突两条配置都不算坏，内核有确定裁决
  （绑定优先），常驻警告会把可用的设计误报成待修问题（§4.3 已拍板 `Coexist` 级）。
- ★ 边界上传**语义结果**（键名），不传待解析的原料（`input_chars` 原文）。后者有区间
  语法 `a-x/`，设置页再写一份解析器就是两处慢慢漂移——跨仓契约无编译期约束，本仓
  已在 `schema.rs` × 工具站那条上栽过。
- 字符集构造走 `CodeCharSet::new`，与引擎构建同一个构造器；组装符号键名放**协调器**，
  引擎层不依赖 `wind-keys`（层次倒置）。
- `symbol_keys()` 的键名加了快照测试：改 `KEY_TABLE` 某行的**首个**别名不会破坏本仓
  任何功能（其余别名仍能解析），却会静默切断设置页的匹配。
- `READONLY_SIDECAR_FIELDS` 的测试改为**逐个覆盖**——新增旁路字段却忘登记正是那个坑
  的复发形态，只测 `effectiveCodetable` 的话照样全绿。

> 方案级 × 全局 `trigger_keys` 的争用**刻意不报**：内核裁决明确（方案表优先跳过全局链），
> 且那正是这个功能的设计意图，报出来是噪音。

五c 落地情况（全局层收编）：

分四步走，每步可编译可测、可单独回退：

1. **通路分流**：`keys.key_actions` 按**键的形态**分三条路——组合键→key_down 热键、
   修饰键→keyup 轻敲、单符号键→keydown 引导键链。⚠️ 单键**绝不能**进 key_down 热键表：
   `parse_hotkey("backtick")` 返回无修饰位的裸 VK，进表后 TSF 会当热键吞掉，该符号就
   再也打不出来。
2. **折算**：四处 `trigger_keys` 在 `normalize()` 里折算进新表并清空原字段。在内存里做，
   不写盘——用户的 config.toml 保持原样、回退一版就能工作。
3. **删链**：`try_activate_mode` 里那四段固定顺序删除。四个 `*_trigger` 函数**不删**而是
   改数据源（它们被「模式内二次按同键退出」等五处复用）。
4. **设置页**：四个 UI 入口改读写新表，形态不变。

#### ★ `toggle_mode_keys` 不在收编范围

它的合法值含 `capslock`，而 `parse_key_name` 不认——迁移进去会让配了 CapsLock 切中英文
的用户直接失效；且 C++ 侧对 CapsLock 有依赖 key_up 白名单的独立处理链。它是 keyup 语义，
与那四个 keydown 引导键不同类。

#### ★★ 默认值必须留在「被折算的那一侧」

曾试图把默认引导键直接写进 `data/config.toml` 的 `keys.key_actions`（让「恢复默认」拿得到
正确值），**被自己推翻**：合并后 `trigger_keys = []` 与「从没配过」同形，折算跳过、默认
绑定仍在 ⇒ **用户清空触发键的意图丢失**。

保持默认值在 `trigger_keys` 一侧则三种情况全对：没配过→折算出默认、改成别的键→折算出
新值、清空→折算出空。代价只是「恢复默认」后要重启才恢复，比语义错误轻得多。

#### 实施中暴露的两处既有缺陷

- `normalize()` 原先只在 `Config::load()` 里跑，而 `refresh_config_in_memory`（设置页保存
  后的生产路径）绕过它。消费点改成只读新表后，表现是「在设置页保存一次，引导键全失效」。
  改由 `ConfigBundle::build` 调用——那是所有配置生效的必经之路。
- `collect_leaf_keys` 对 Map 型配置键继续下钻，把 `keys.key_actions.backtick` 这种**数据**
  当成注册表键。此前没暴露只因默认配置里所有 Map 都是空表。

#### 顺带修好的一处旧缺陷

四个 `*_trigger` 函数改读 `bound_action_for` 后，「模式内二次按同键退出」「智能符号
press2 门控」「设置页冲突检测」这三个场景第一次看得见**方案级** `[key_actions]` 的绑定
——它们原先只读全局 `trigger_keys`。


### ✅ 六期：组合键值域合流到 `BoundAction`（2026-09-18）

五c 的「通路分流」把 `keys.key_actions` 按键形态分成三条路，但**三条路的值域没有对齐**：
组合键那条受 `hotkey_action_entry` 里一份逐条追加的白名单限制，只认
`toggle_schema:` / `switch_schema:` / `special:` / `rare_char` / `softkeyboard` 五族，
而单键、修饰键两条走的是完整 `BoundAction`（约 20 个动词）。

用户的观察（2026-09-18）：「单个按键中可以配置很多功能，包括中英文切换之类的，但是，
组合键能配置的功能会少很多，我认为这是不太合理的」。

**成因是演进残留，不是设计结论。** 那份白名单每接一个新功能加一行（`git log -S` 可见
special → switch_schema → toggle_schema → softkeyboard 的追加顺序），从没做过一次统一；
而按 §4.1 的插入点表，组合键这条通路位次**最早**（位置 3，英文模式分水岭之前）、不与
输入争键、可全局拦截，本该是限制**最少**的一条。倒挂到了「`` ` `` 能绑 16 个功能，
`Ctrl+` `` ` `` 只能绑 6 个」的地步。

**分派端其实早就接得住**：`message_handler` 那条手写特判链末尾一直有
`dispatch_hotkey_keyed(&action)` 兜底，A 类 9 个动词零改动即可通。真正缺的只是编译期放行。

合流后：

| | 合流前 | 合流后 |
|---|---|---|
| 编译期 | `hotkey_action_entry` 六项白名单 + 动词改写成 `enter_special:` 等分发端专用形态 | `BoundAction::parse` 认得就收，动词**原样**进表；`hotkey_policy_for` 只管策略位 |
| 分派端 | 手写 `else if` 链逐动词特判 | `dispatch_bound_action_hotkey`：B 类交 `commit_and_enter_bound_action`，A/C 类交 `run_lock_free_bound_action` |
| 值域 | 组合键 6 / 单键 16 / 修饰键 20 | 三条路同一张表，组合键只差加词那两个 |

**最实际的收获是中英文切换**：`toggle_mode` 此前只能绑 `keys.toggle_mode_keys` 的五个
修饰键（`lshift`/`rshift`/`lctrl`/`rctrl`/`capslock`），想配成 `Ctrl+Space` 这种组合键，
全系统没有任何一条路。

#### 合流时必须保住的四条

1. **策略位按动词分**，分组与固定字段那几段逐条一致。`CHINESE_ONLY` 的判据抽成
   `BoundAction::only_in_chinese_mode()`，**编译期给位与分派端守卫读同一个方法**——
   两处分叉的后果不对称：策略位说「英文态别转发」而分派端不判，别的路径转发进来的
   同一个键就会在英文态凭空建组合区。
2. **`toggle_mode` 不得带 `CHINESE_ONLY`**。带上就是单程票：切到英文态后 TSF 不再转发
   这个键，再也切不回中文。这与 `toggle_schema` 踩过的是同一个坑。
3. **`GLOBAL` 位有容量上限 16**（`TextService.cpp` 的 `kHotkeyIdAddWordBase + 16`，
   `RegisterHotKey` 超出后静默 break）。只给进 overlay 的一族与软键盘，别整张表挂上。
4. **`SoftKeyboard` 与 A/C 类一样走锁外**：`softkeyboard_hotkey` 自己取 `State` 锁
   （要按 `commit_on_switch` 处置正在打的编码），而 B 类那条要持锁。

#### 写测试时撞到的坑：默认固定字段会遮蔽同键的 `key_actions`

`match_key_down` 是 `.find()` 先注册者赢，而固定字段那几段编译在 `key_actions` **之前**。
用 `ctrl+shift+j` 写用例时全部红在「功能没生效」上——默认 `keys.toggle_s2t` 正是这个键。
**选键前先查一遍默认占用**；设置页的只读组会把这种同键重复标橙，但测试里没人提醒。

#### 仍然配不了组合键的：`add_word` / `open_add_word_dialog`

它们要返回占位 composition 激活 C++ 转发全部按键，不符 `dispatch_hotkey` 的 `bool` 契约，
本就不在 `BoundAction` 值域内。这两个在「按键 → 功能快捷键」页配。

### ✅ 七期：命令直通 `command:<表达式>`（2026-09-27）

`command:proc.run("charmap.exe")` / `command:open("https://…")` / `command:key.tap("Ctrl+Shift+P")`
——把工具栏自定义按钮那套 cmdbar 表达式挂到键上。两张表都收（本表与会话态
`keys.session_actions`，后者见 session-key-actions.md）。

- **执行通路与工具栏按钮同一个**（`Coordinator::spawn_user_command` → `wrap_command_source`
  + `spawn_command`）：裸表达式与已写成 `$CC(...)` 的都收，求值失败弹 toast。两处对写法的
  容忍度因此永远一致——工具栏那边栽过「缺 `$CC` 标记一个动作都不跑且不报错」。
- **表达式原样保留大小写与内部空白**（只 trim 首尾）：`SessionAction::parse` 一上来就整串
  小写化，command 必须在那之前剥出来（两张表共用 `parse_command_verb`）。空表达式落 `None`。
- **策略位全无**：`only_in_chinese_mode = false`（英文态下也该按得动）、`requires_modifier_key
  = false`、不给 `GLOBAL`（槽位只有 16 个，命令被宿主加速键抢走时换个组合键即可）。
- **归「锁外」一类**（`is_lock_free_bound`）：不建 overlay、不要 `&mut State`，三条通路
  （组合键 / 修饰键轻敲 / 单个有字符的键）都经 `run_lock_free_bound_action` 执行并吞键。
  有字符的键与 A 类同约束：只在空缓冲时触发，英文态下那个字符照常出（分水岭之后）。
- **日志**：info 只记「执行了按键绑定的命令」，表达式原文只进 debug——它是用户写的内容，
  可能含本机路径。
- **方案级 `[key_actions]` 的组合键不生效**（所有动词都如此，既有缺口）：组合键只由
  `Compiler::compile` 从全局表编进热键表，方案层只按单键 VK 查。补通路要让方案级组合键进
  C++ 转发集（取并集）并按活跃方案分派，没绑的方案里 C++ 吃了键 Rust 却不出字，破「吃键集
  ⊆ 出字集」，故不补。按键总览（`keysOverview`）给这类条目标 `ineffective: true` 照常列出，
  且不遮盖同名全局条目；设置端据此显示「不生效」。
- **C++ 侧零改动**：三条通路的登记（key_down 策略位 / key_up `schema_bound` / 引导键不登记）
  都是按键的形态决定的，与动词无关；Rust 侧三条路命中即恒吞键，「C++ 吃键集 ⊆ Rust 出字集」
  不受影响。

### ✅ 八期：上屏字符并直切英文 `commit_and_english`（2026-12-28）

面向 Agent CLI（Claude Code / Codex 等）里的 `/help`、`/clear` 等斜杠命令：`temp_english`
进的是输入法内的临时英文 overlay，字母先攒在组合区里，CLI 自己的 slash 命令提示/自动补全
拿不到逐键输入；`toggle_mode` 又不能绑在有字符的键上（限修饰键，`requires_modifier_key`）。

- **语义**：中文态空缓冲、无修饰键按下绑定的字符键时，调 `handle_switch_mode_cased(Some(false), false)`
  切到真正的英文模式（`chinese_mode = false`），并返回
  `InsertText { text: "<原字符>", new_composition: None, mode_changed: true, chinese_mode: false }`。
  C++ `CommitText` 在原子提交文本后按 `mode_changed` 调 `SetInputMode(false)` 同步 compartment 与
  语言栏图标。后续字母走 K13 英文分水岭 `PassThrough` 直达宿主；默认按空格/回车切回中文（键本身经
  `ClearCompositionThenPassThrough` + TSF `_ReplayKeyToHost` 透传给宿主执行，回程键集合由
  `keys.commit_and_english_return_keys` 配置，`[]` 关闭），也可按原有切换键（如 Shift）。
- **与 `toggle_mode` 的区别**：`CommitAndEnglish` 是**定向置英文**（不是翻转），且只出一次绑定键字符，
  不做临时英文缓冲；`only_in_chinese_mode() = true`、`requires_modifier_key() = false`、不抢 `GLOBAL`
  槽位。字符经 `key_convert::punct_char(vk, false)` 取半角原字符（不走中文标点转换，`/` 不会变 `、`），
  不受全角开关影响。绑定键已自动经 `not_occupied` 从 DLL 标点透传集排除，确保 `/` 一定送到服务端。
- **分派与锁**：归锁外执行（`is_lock_free_bound = true`），keydown 经 K17 `bound_lock_free_action_for_keydown`
  在判定后 drop `State` 锁再调 `run_commit_and_english_action`。只支持有字符键（纯修饰键轻敲走 keyup 通路，
  不触发本动作；无修饰键时 Shift+字符也会因 `MOD_SHIFT` 门卫让位给正常标点逻辑）。


## 8. 相关文档

- [session-key-actions.md](session-key-actions.md) —— 第二张表（有会话态），状态归属判据
- [key-resolver-unification.md](key-resolver-unification.md) —— 两张表之上的解析层统一（`KeyResolver`），含 hotkeys 架构全景
