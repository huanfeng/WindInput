//! **候选的拉取式读取与绝对下标选词**：薄宿主（移动端）的候选接口。
//!
//! # 为什么推送帧不够用
//!
//! 推送的 `UpdateCandidates` 只有当页候选（页内下标），而移动端候选栏是可滚动长列表、
//! 要能点任意一个。分页本身保留（决定空格上屏目标与数字键语义），本模块只把「读多少」
//! 与「选哪个」从视图分页里解放出来。
//!
//! # 窗口而不是全量
//!
//! 全量可达上千条，每键整个跨 JNI 送一遍的序列化、宿主测量与持锁代价都落在主线程。
//! 故接口是 `(offset, limit)` 窗口，核心侧再压 [`MAX_WINDOW`] 硬上限，宿主按需续取。

use wind_host::KeyOutcome;
use wind_ui_types::StyledText;

use crate::coordinator::Coordinator;
use crate::edit_ops;

/// 单次拉取的候选条数硬上限。
///
/// 核心侧护栏，不是建议值。200 条足够连续滚动若干屏，序列化开销仍在一帧预算内。
pub const MAX_WINDOW: usize = 200;

/// 候选全量的一个窗口。
#[derive(Debug, Clone, Default)]
pub struct CandidateWindow {
    /// 窗口内的候选文本
    pub items: Vec<String>,
    /// 窗口起点（原样回送，供宿主校验自己拿到的是哪一段）
    pub offset: usize,
    /// **全量**候选总数（宿主据此判断要不要续取，以及画滚动条）
    pub total: usize,
    /// 当前高亮候选的**绝对**下标（空格上屏的目标）。
    ///
    /// 推送帧里的 `selected` 是页内下标，滚动列表用不了——那是"第几页的第几个"，
    /// 而这里要的是"整条列表里的第几个"。
    pub selected: usize,
    /// 与 [`Self::items`] 一一对应的候选注释（候选右侧灰字：码表的剩余编码、拼音候选的
    /// 反查码…，按横排那一格的注释模板渲染）。只有
    /// [`Coordinator::candidate_window_with_comments`] 填它，[`Coordinator::candidate_window`]
    /// 恒空——注释要逐条求值（反查、注释库），不要的宿主不该为它付钱。
    pub comments: Vec<String>,
    /// 与 [`Self::items`] 一一对应的显示用分段正文；某条为空 = 按 `items` 那条纯文字显示。
    ///
    /// 目前只有正确拼音提示产出它：`items` 是「苹果」（上屏、长按标题照旧读它），这里是
    /// 「苹」「(ping)」「果」三段，`(ping)` 段角色 `pinyin_hint`。标哪几条（`hint.enabled` / 来源 / `hint.scope`）
    /// 与桌面候选窗同一份规则（`Coordinator::pinyin_hint_texts`），宿主照画即可，不要自己判。
    pub text_segments: Vec<Vec<TextSegment>>,
    /// 本次拉取触发了扩容重建（[`Coordinator::candidate_window_growing`]）。
    ///
    /// 重建的池更大，词频重排可能把池外的常用词提到前面——**宿主已取到的前段可能变了**。
    /// 宿主见此须整份重取已显示的范围，不能只把这一段接在旧列表后面，否则按下标选词会选错。
    pub rebuilt: bool,
}

/// 分段正文的一段。`role` 是 `wind_ui_types::TEXT_ROLES` 里的角色名（如 `pinyin_hint`），
/// `None` = 正文。宿主按角色取色，字号与正文相同。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextSegment {
    pub text: String,
    pub role: Option<String>,
}

/// 带样式文字压成首尾相接的段（无样式的空隙补成 `role = None` 的段）；空文字 ⇒ 空。
fn segments_of(t: &StyledText) -> Vec<TextSegment> {
    let s = t.as_str();
    let mut out = Vec::new();
    let mut at = 0;
    let mut push = |text: &str, role: Option<&str>| {
        if !text.is_empty() {
            out.push(TextSegment {
                text: text.to_string(),
                role: role.map(str::to_string),
            });
        }
    };
    for sp in t.spans() {
        let (a, b) = (sp.start as usize, sp.end as usize);
        push(&s[at..a], None);
        push(&s[a..b], sp.role);
        at = b;
    }
    push(&s[at..], None);
    out
}

impl Coordinator {
    /// 读取候选全量的一个窗口。**纯读**，不改任何状态（要「不够就扩容」见
    /// [`Self::candidate_window_growing`]）。
    ///
    /// `limit` 会被压到 [`MAX_WINDOW`]；`offset` 越界时返回空 `items`（但 `total`
    /// 仍然有效，宿主据此知道自己越界了而不是"候选没了"）。
    pub fn candidate_window(&self, offset: usize, limit: usize) -> CandidateWindow {
        self.candidate_window_impl(offset, limit, false, false)
    }

    /// 同 [`Self::candidate_window`]，另带每条候选的注释（[`CandidateWindow::comments`]）。
    ///
    /// 注释与桌面候选窗同一份模板与求值上下文（[`crate::coordinator::TooltipEvalCtx`]，
    /// 横排模板、`comment_max_chars(false)` 截断）：同一个候选，电脑上灰字写什么，手机上就写什么。
    pub fn candidate_window_with_comments(&self, offset: usize, limit: usize) -> CandidateWindow {
        self.candidate_window_impl(offset, limit, true, false)
    }

    /// 同上，但要的范围超出已加载的候选、且引擎还有更多（`has_more`）时，先扩容重建
    /// （[`Coordinator::expand_candidates`]，与桌面翻页到末页附近同一条路：上限翻倍、
    /// 保持高亮）——移动端候选栏「滑到尾部再取」靠它。触发了重建则 [`CandidateWindow::rebuilt`]。
    ///
    /// 这是本模块唯一会改状态的读口：首批只取够首屏（拼音单字母移动端 60 条，见
    /// `main_path_candidate_limit`），后面的要在用户真往后滑时才付钱。
    pub fn candidate_window_growing(
        &self,
        offset: usize,
        limit: usize,
        with_comments: bool,
    ) -> CandidateWindow {
        self.candidate_window_impl(offset, limit, with_comments, true)
    }

    /// 当前视图页的候选（可带注释）：页的范围与推送帧（`emit_view`）同源——网格展开时
    /// `grid_visible_range`，否则 `page_range`。按页画的宿主（电脑形态候选窗）用它，不必自己推页长：
    /// 页长随临时拼音（`per_page_extended`）、命令组（`group_per_page`）变化。只读，不扩容。
    pub fn page_candidates(&self, with_comments: bool) -> CandidateWindow {
        let (start, end) = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            self.grid_visible_range(&state)
                .unwrap_or_else(|| self.page_range(&state))
        };
        self.candidate_window_impl(start, end.saturating_sub(start), with_comments, false)
    }

    fn candidate_window_impl(
        &self,
        offset: usize,
        limit: usize,
        with_comments: bool,
        grow: bool,
    ) -> CandidateWindow {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut rebuilt = false;
        // 只在「紧接着已加载的部分往后续取」时扩容：起点越过已加载末尾的请求是越界查询
        // （宿主据此判断自己越界），不能被悄悄扩容成有内容——宿主从来是连续往后取的
        if grow && offset <= state.candidates.len() {
            let want_end = offset.saturating_add(limit.min(MAX_WINDOW));
            // 每轮上限翻倍；expand 在引擎没给出新东西时会清 has_more，循环必然结束
            while state.has_more && state.candidates.len() < want_end {
                let before = (state.candidate_limit, state.candidates.len());
                self.expand_candidates(&mut state);
                if (state.candidate_limit, state.candidates.len()) == before {
                    break;
                }
                rebuilt = true;
            }
        }
        let total = state.candidates.len();
        let selected = self.highlighted_global_index(&state);
        let end = offset.saturating_add(limit.min(MAX_WINDOW)).min(total);
        let items = if offset >= total {
            Vec::new()
        } else {
            state.candidates[offset..end]
                .iter()
                .map(|c| self.cand_display_text(&state, c))
                .collect()
        };
        // 拉取窗口的显示形态是 `cand_display_text` 原样（不截断、无前缀标注），提示照此换算
        let text_segments = if offset >= total {
            Vec::new()
        } else {
            let rt = self.rt();
            let reverse = self.reverse.read().unwrap_or_else(|e| e.into_inner());
            let hint = &rt.config.input.correction.hint;
            let tone = hint.tone.then_some(&*reverse);
            self.pinyin_hint_texts(&state, hint, offset, end, |c| {
                let full = self.cand_display_text(&state, c);
                self.cand_display_hints(&state, c, &full, hint, tone)
                    .map(|h| crate::hint_text::hint_styled_text(&full, &h))
                    .unwrap_or_default()
            })
            .iter()
            .map(segments_of)
            .collect()
        };
        let comments = if with_comments && offset < total {
            self.comments_for(&state, offset, end)
        } else {
            Vec::new()
        };
        CandidateWindow {
            items,
            offset,
            total,
            selected,
            comments,
            text_segments,
            rebuilt,
        }
    }

    /// `state.candidates[start..end]` 的注释（纯文本）。上下文与桌面候选页组装同源。
    pub(crate) fn comments_for(
        &self,
        state: &crate::coordinator::State,
        start: usize,
        end: usize,
    ) -> Vec<String> {
        let rt = self.rt();
        let tpl =
            crate::comment::Template::parse(&self.comment_template_for(&rt.config, state, false));
        let max = rt.config.ui.candidate.comment_max_chars(false);
        let ctx = self.tooltip_eval_ctx(state, &rt.tooltip);
        let reverse = self.reverse.read().unwrap_or_else(|e| e.into_inner());
        state.candidates[start..end]
            .iter()
            .map(|c| {
                let dict_schema = self.comment_dict_scope(
                    state,
                    c,
                    ctx.mix_comment_scope,
                    &ctx.comment_dict_schema,
                );
                self.comment_for(c, &tpl, max, &reverse, &dict_schema)
                    .as_str()
                    .to_string()
            })
            .collect()
    }

    /// **按绝对下标选词**，返回编辑指令流。
    ///
    /// 与 [`Coordinator::should_handle_key`] + `edit_ops::to_outcome` 同形：宿主拿到 ops 就执行，
    /// 不需要 push 通道（headless 那头没有 push 消费端）。
    ///
    /// 主输入路与**所有 overlay 模式**（临英 / 临拼 / 快捷输入 / 快符 / 生僻字走各自的键盘
    /// 选词出口；网址 / 邮箱 / Unicode 整串上屏）都返回编辑指令，宿主**须**按指令执行
    /// （分步时是改组合区，整串时是上屏）；内部那次 push 在 headless 下没有消费端，不会重复。
    ///
    /// 只有越界、`$CC` 命令候选（已异步执行）、组折叠候选（已就地展开）返回 `passthrough`
    /// （`consumed=false`、无 ops）。
    pub fn select_candidate(&self, index: usize) -> KeyOutcome {
        match self.select_candidate_from(index, crate::session_exit::ActionOrigin::MobilePick) {
            Some(action) => edit_ops::to_outcome(action),
            None => KeyOutcome::passthrough(),
        }
    }
}
