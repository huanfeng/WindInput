# 嵌入高亮候选在光标处

> 配置：`[ui.candidate.inline_highlight]`（总开关默认关）。
> 代码：`wind-coordinator/src/inline_preview.rs`（判定、出口加工与记账）；`wind-bridge/src/handler.rs`
> 的 `KeyAction::with_inline_preview` / `composition_code`（纯改写）。
> 落点：P6 出口的显示层加工（见 [feature-placement-guide](../architecture/feature-placement-guide.md)），
> 与占位符、音节分隔符替换同一站。

## 1. 行为

总开关打开、且「显示时机」满足时，按键出口把**当前高亮候选**放进发给宿主的组合串（光标处带下划线的那段）：

| 显示内容 `content` | 光标处 | 例（打 `wo`，高亮「我」） |
|---|---|---|
| `candidate`（默认）「高亮候选」 | 只放高亮候选 | `我` |
| `code_candidate`「编码 + 高亮候选」 | 编码后接高亮候选 | `wo我` |

- **与编码显示方式（`preedit_display`）互不干涉**：本功能只决定光标处放什么，不挪编码。候选窗里显不显示编码
  仍照 `preedit_display`。所以 `candidate` + `app_inline` 时编码在哪都看不到，这是用户的选择；想保证
  看得到编码，用时机 `code_in_window`，或选 `code_candidate`。`code_candidate` 在编码归候选窗的模式下同样
  把编码放进光标处（原本那里是占位符）。
- 只是预览：状态与上屏语义不变。空格上屏高亮项（与预览同一个下标、同一个显示文本函数 `cand_display_text`，
  含简繁转换），回车照旧上屏原码，Esc、退格、数字键照旧。
- 取高亮项而不是第 0 条：翻页、↑↓ 移高亮之后，空格上屏的是高亮项。
- 没有候选（空码）时照旧显示编码。拼音分步选词时，`candidate` 显示「已转换前缀 + 候选」，因为空格上屏的
  就是这两段。
- 光标：`candidate` 恒在预览之后；`code_candidate` 时，光标原在编码末尾就挪到预览之后，在编码中间
  （用 ←→ 编辑过）则留在原处。

### 1.1 显示时机 `timing`

| 值 | 界面文字 | 生效条件 |
|---|---|---|
| `always`（默认） | 总是 | 有输入会话就生效 |
| `hidden` | 仅候选窗口隐藏时 | 候选窗被用户隐藏（`hide_window` 或 `ime.toggle("candwin")`） |
| `code_in_window` | 非嵌入编码模式 | 编码显示在候选窗里，且候选窗看得见 |

`code_in_window` 的判据是「用户此刻看得到编码」。展开来是三条：

- 编码的有效归属不在应用里（`preedit_in_app_effective()` 为假，即 `candidate_top` / `candidate_inline`）。
  宿主压制候选窗（UI-less、独占全屏）时编码被收回光标处，不算。
- 候选窗没被用户隐藏。
- 以后再加别的「编码看得见」的场合，就扩展这个枚举。`InlineHighlightTiming` 按枚举建模，未知值落默认。

### 1.2 联想

联想态同样嵌入高亮的联想候选（联想词的显示文本，含「只显示续写部分」的形态），把占位符换掉。联想态的组合串
是占位符、没有编码，所以 `code_candidate` 在联想态也只放候选。预留开关 `association`（默认开）可以关掉
联想态的嵌入，暂不进设置页。`assoc_placeholder = "none"` 的应用在联想态没有组合，也就无处可嵌。

### 1.3 不嵌入的场合

右键菜单打开、快捷加词窗口打开。除这两处之外，本功能不对宿主做特判（按维护者的决定，宿主压制候选窗、
按应用覆盖都放到以后再看）。

## 2. 只改候选不改编码的键

翻页、移高亮、单字开关等键在按键逻辑里回 `Consumed`，宿主组合串不会刷新，预览会停在旧值。出口因此记下
最近一次发给宿主的组合串（`Coordinator::inline_preview`，显示层加工之前的形态，可能是编码，也可能是联想
占位符），遇到 `Consumed` 且预览变了，就改发 `UpdateComposition(组合串 + 新预览)`。约束：

- 只在 keydown 上改判：keyup 应答在各平台都不碰组合区。
- 改判前确认还有输入会话：会话可能已在按键路径之外结束（失焦、命令、联想计时收起），记下的组合串那时作废。
- 任何不带组合串、又不是 `Consumed` / `NotHandled` 的应答（上屏、清组合……）都清掉记账。
- 推送通路（`push_no_key_ctx_action`，鼠标点选分步上屏等）改写了组合串却不经出口，进门即清记账。
- 重发的若是占位符，光标放回 0（占位符的光标约定）。
- 开关关着时不记账，出口行为与没有本功能时逐字相同。

已知限制：命令（含 `ime.toggle("candwin")` 热键）在独立线程执行，切换那一键的应答早于切换本身，
`hidden` / `code_in_window` 时机下预览的出现 / 消失要等下一键。

## 3. 配置

```toml
[ui.candidate.inline_highlight]
enabled = false            # 总开关「嵌入高亮候选在光标处」
content = "candidate"      # candidate | code_candidate
timing = "always"          # always | hidden | code_in_window
association = true         # 联想态也嵌入（预留，不进设置页）
```

四个键都注册在 `config_schema.rs` 里。运行时取 `self.rt()` 快照，零读盘。不做方案级覆盖、命令栏切换、
按应用覆盖（维护者定为以后的扩展）。开发期用过的单一开关键没有发布过，已直接删除。

## 4. 设置界面

外观 →「候选排版」卡，紧跟「编码显示方式」：开关「嵌入高亮候选在光标处」带 [设置]，对话框里两项：
「显示内容」（高亮候选 / 编码 + 高亮候选）和「显示时机」（总是 / 仅候选窗口隐藏时 / 非嵌入编码模式），
都随总开关置灰。写法同「候选项提示」那组（宿主 `opens_dialog`，成员 `dialog_group`）。

## 5. 平台与样式

- Windows TSF、macOS IMKit、Linux Fcitx5 都按「文本 + UTF-16 光标」原样渲染组合更新，三端代码不用改。
- 宿主异常终止组合时预览不会漏进正文：TSF 清组合文字（受控输入框的恢复路径把整段残留连同预览一起删掉
  再重开）；Fcitx5 的预编辑带 `DontCommit`；macOS 失焦时清 marked text。
- 预览与编码共用同一种组合样式（TSF 虚线下划线、IMKit marked text、Fcitx5 下划线）。分段样式要改
  `CMD_UPDATE_COMPOSITION` 的载荷，升级后仍驻留旧 DLL 的宿主会解析出错。维护者已定不做。
- Android 走中立会话通道、不经按键出口，未接。

## 6. 测试

- `wind-bridge/src/handler_inline_preview_tests.rs`：改写形态、光标、UTF-16、改写范围。
- `wind-coordinator/src/inline_preview_tests.rs`：显示内容 × 显示时机 × 编码显示方式 × 候选窗显隐的全
  矩阵；总开关；高亮项与光标；空码；分步前缀；联想（替换占位、预留开关、翻高亮刷新、占位重发光标）；
  翻页刷新（走真实按键出口）；`Consumed` 不滥改；会话结束、上屏、推送通路之后不重放；keyup 不改判。
