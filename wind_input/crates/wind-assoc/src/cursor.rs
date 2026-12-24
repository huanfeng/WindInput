//! 光标联想：用户把光标挪到正文中间时，按光标前后的正文给联想。
//!
//! 与上屏后的联想共用同一套源与配额（[`crate::associate`]），这里只回答三件光标场景
//! 独有的事：光标前「刚上屏的那个词」是哪一截（[`split_cursor_word`]）、光标是不是落在
//! 一个词中间（[`cursor_mid_word`]）、哪些候选与光标后已有的内容冲突（[`retain_for_after`]）。
//! 见 `docs/design/association.md` §3.5。

use crate::AssocHit;
use crate::punct::{is_han, is_punct_char};

/// 光标前最多回看几个字找词。词库里能当联想上文的词绝大多数不超过 4 字。
pub const CURSOR_WORD_MAX: usize = 4;

/// 光标前最后一个词的切分结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorWord {
    /// 词在光标前文里的起点（字节下标）：`before[at..]` 是词，`before[..at]` 是更前的正文。
    pub at: usize,
    /// 没切出多字词、只能拿最后一个字当上文时，是不是因为词库还没就绪而**不知道**。
    /// 不知道就按逐字上屏处理（与形码用户单字上屏同一口径，下一词源会向前文借字凑词）。
    pub unsure: bool,
}

/// 光标前最后一个词：从光标往前，在末尾的汉字串里找最长的已知词（2..=[`CURSOR_WORD_MAX`] 字），
/// 找不到就是最后一个字。光标前不是汉字（空、空白、标点、拉丁）→ `None`，不出联想。
///
/// `known(词)`：`Some(true)` = 词库里有；`Some(false)` = 没有；`None` = 词库没就绪、判断不了。
/// 直接拿最后一个字当上文是错的：「今天|」会被当成「天」，出「天气」的「气」。
pub fn split_cursor_word(before: &str, known: impl Fn(&str) -> Option<bool>) -> Option<CursorWord> {
    let tail: Vec<(usize, char)> = before
        .char_indices()
        .rev()
        .take_while(|&(_, c)| is_han(c))
        .take(CURSOR_WORD_MAX)
        .collect();
    let &(last_at, _) = tail.first()?;
    let mut unsure = false;
    for n in (2..=tail.len()).rev() {
        let at = tail[n - 1].0;
        match known(&before[at..]) {
            Some(true) => return Some(CursorWord { at, unsure: false }),
            Some(false) => {}
            None => unsure = true,
        }
    }
    Some(CursorWord {
        at: last_at,
        unsure,
    })
}

/// 光标是不是落在一个词中间（「中|国」「我|们」）：此时补什么都是把词拆开，不出联想。
///
/// 只在光标前切出来的是**单字**时才判——前面已是完整的多字词（「今天|下午」）说明光标在
/// 词边界上，跨边界拼出来的「天下」只是巧合。
///
/// `ranked`：这个字的逐字接续表的前几名（[`crate::bigram::AssocBigram::char_wise_row`]）。
/// 有它就按它判：后文以其中某个接续开头、且拼起来是词，才算词中——词库里满是「我看」「你也」
/// 这类组合词条，单凭「拼起来是词」会把「我|看」也当成词中。没有这张表（生僻字）才退回
/// 「光标前的字与后文 1–2 个字拼成已知词」。词库没就绪（`None`）一律按「不是词中」放行。
pub fn cursor_mid_word(
    word: &str,
    after: &str,
    known: impl Fn(&str) -> Option<bool>,
    ranked: Option<&[&str]>,
) -> bool {
    if word.chars().count() != 1 {
        return false;
    }
    let ahead: Vec<char> = after.chars().take(2).take_while(|&c| is_han(c)).collect();
    if ahead.is_empty() {
        return false;
    }
    if let Some(ranked) = ranked {
        return ranked.iter().any(|c| {
            !c.is_empty()
                && c.chars().all(is_han)
                && after.starts_with(c)
                && known(&format!("{word}{c}")) == Some(true)
        });
    }
    let w: Vec<char> = word.chars().collect();
    (1..=ahead.len()).any(|k| {
        let s: String = w.iter().chain(&ahead[..k]).collect();
        known(&s) == Some(true)
    })
}

/// 句末标点：光标后还有正文时补它会把一句话截成两句，几乎不是用户要的。
fn is_sentence_end(s: &str) -> bool {
    matches!(s, "。" | "！" | "？" | "…" | "." | "!" | "?")
}

/// 按光标后的正文去掉不该给的候选：
/// - 与光标后已有内容重复的（后文是「们一起」时不给「们」，补上就成了「们们」）；
/// - 后文开头已是标点时的标点候选（不会连着补两个标点）；
/// - 后文还有正文时的句末标点。
///
/// `after` 为空（光标在段尾）时原样返回，与上屏后的联想一致。
pub fn retain_for_after(hits: &mut Vec<AssocHit>, after: &str) {
    let Some(first) = after.chars().next() else {
        return;
    };
    let after_punct = is_punct_char(first);
    hits.retain(|h| {
        let c = h.commit_text();
        let punct = c.chars().all(is_punct_char);
        !(after.starts_with(c) || (punct && after_punct) || (punct && is_sentence_end(c)))
    });
}

#[cfg(test)]
#[path = "cursor_tests.rs"]
mod tests;
