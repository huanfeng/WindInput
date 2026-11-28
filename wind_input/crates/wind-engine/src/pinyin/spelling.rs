//! 全拼击键的 ü 拼写归一化（`xv` → `xu`、`nue` → `nve`）。
//!
//! 拼音正字法里 j/q/x/y 后的 ü 写作 `u`，n/l 后保留两点（键盘用 `v`），所以
//! [`syllable::STANDARD_SYLLABLES`](super::syllable::STANDARD_SYLLABLES) 只收 `lv`/`nve` 一类。
//! 用户按习惯打 `xv` 或 `nue`/`lue` 会空码；本模块是双拼侧
//! [`shuangpin::normalize_pinyin`](super::shuangpin) 在全拼域的对应物。
//!
//! ## 两条规则的安全性不对称
//!
//! - `v` → `u`（前一字符 ∈ jqxy）：无损。`v` 在音节表里只跟在 l/n 后，且不能起音节，
//!   jqxy 后的 `v` 怎么切都是死路。
//! - `ue` → `ve`（前一字符 ∈ nl）：**有损**，同一串击键另有 `nu|e`、`lu|er` 的读法
//!   （路额、鲁尔、卢恩）。主路径取 üe（nüe/lüe 是常用字），另一种读法由引擎再以
//!   「保留该处 `ue`」的击键串转换一遍补进候选（见 [`ue_alias_count`] 与 `PinyinEngine::convert_with_opts`）。
//!   逃生口仍是手动分隔符 `nu'e`。
//!
//! ## 不变量：等长 1:1 替换
//!
//! 两条规则都只换单个字节、不增删，raw/flat 两域的位置映射（`interp::SylSpan`、
//! `build_raw_preedit`、`consumed_length`）因此不用改。要加增删长度的规则（如 `ng` → `en`）
//! 须先处理这条不变量，不能顺手塞进本函数。

use std::borrow::Cow;

/// 判断字节是否为 j/q/x/y——这四个声母后的 ü 按正字法写作 `u`。
#[inline]
fn is_jqxy(b: u8) -> bool {
    matches!(b, b'j' | b'q' | b'x' | b'y')
}

/// 判断字节是否为 n/l——这两个声母后的 ü 必须保留两点，键盘上写作 `v`。
#[inline]
fn is_nl(b: u8) -> bool {
    matches!(b, b'n' | b'l')
}

/// n/l 后的 `ue` 出现处数：每一处都可读作 üe（`nve`）或 `nu|e`，是引擎补跑另一种读法的依据。
/// 零分配；`ue` 后接什么都算（`luer`、`luen` 同样歧义）。
pub fn ue_alias_count(input: &str) -> usize {
    let bytes = input.as_bytes();
    (1..bytes.len().saturating_sub(1))
        .filter(|&i| is_nl(bytes[i - 1]) && bytes[i] == b'u' && bytes[i + 1] == b'e')
        .count()
}

/// 把全拼击键串里的 ü 变体拼写归一到音节表使用的正字法形态。
///
/// - `xv` → `xu`、`jvn` → `jun`、`qve` → `que`（jqxy 后的 `v` 即 `u`）
/// - `nue` → `nve`、`lue` → `lve`（n/l 后的 `ue` 即 `üe`）
/// - `nv`/`lv`/`lve` 原样保留（它们已经是音节表的形态）
///
/// 无需替换时返回 [`Cow::Borrowed`]，不分配——本函数在按键热路径上。
///
/// 只接受全拼域的串。双拼击键里 `v` 是布局键（小鹤 `v` = zh 声母），
/// 拿到这里会被替换成 `u`、毁掉整个双拼输入。调用方必须自行确认域。
pub fn normalize_u_umlaut(input: &str) -> Cow<'_, str> {
    normalize_u_umlaut_keeping(input, 0)
}

/// [`normalize_u_umlaut`]，但 n/l 后的 `ue` 里 `keep` 位为 1 的几处不改写（按出现顺序编号，
/// 第 0 处是 bit 0），让那处读作 `nu|e`。`keep == 0` 即 [`normalize_u_umlaut`]；jqxy 的 `v` → `u` 不受影响。
pub fn normalize_u_umlaut_keeping(input: &str, keep: u32) -> Cow<'_, str> {
    normalize_with(input, |_, idx| idx < 32 && keep & (1 << idx) != 0)
}

/// [`normalize_u_umlaut`]，但按已知音节边界（`boundary` 的位 i = 字节 i 起一个音节）判：`u` 与 `e`
/// 之间有边界（`lu|e`）的不改写。加词时码里自带切分用它。
pub fn normalize_u_umlaut_bounded(input: &str, boundary: u64) -> Cow<'_, str> {
    normalize_with(input, |pos, _| {
        pos + 1 < 64 && boundary & (1 << (pos + 1)) != 0
    })
}

/// 一串击键 / 编码的全部 ü 读法：每处 n/l 后 `ue` 取 `ve` 或保留 `ue` 的组合，jqxy 的 `v` 恒归一。
/// 第 0 个是全部改写（üe 读法），第 1 个是全部保留；超过 3 处歧义时只给这两个。
/// 供加词按词的读音挑编码形态、删除规则按各种形态比对，不在按键热路径上。
pub fn ue_forms(input: &str) -> Vec<String> {
    let n = ue_alias_count(input);
    let masks: Vec<u32> = if n == 0 {
        vec![0]
    } else if n <= 3 {
        let all = (1u32 << n) - 1;
        std::iter::once(0)
            .chain(std::iter::once(all))
            .chain(1..all)
            .collect()
    } else {
        vec![0, u32::MAX]
    };
    masks
        .into_iter()
        .map(|m| normalize_u_umlaut_keeping(input, m).into_owned())
        .collect()
}

/// `keep(u 的字节位置, 该处在 n/l 后 ue 里的序号)` 为真的不改写。
fn normalize_with(input: &str, keep: impl Fn(usize, u32) -> bool) -> Cow<'_, str> {
    let bytes = input.as_bytes();
    // 快速否定：两条规则分别以 `v`、`u` 为目标，一个都没有就直接借用。
    if !bytes.iter().any(|&b| b == b'v' || b == b'u') {
        return Cow::Borrowed(input);
    }
    // 两条规则的触发条件互斥（前驱集合 jqxy 与 nl 不相交），故可以逐字节独立判断，
    // 且判据取**原串**前驱与后继——替换产物不会连锁触发另一条规则。
    let mut out: Option<Vec<u8>> = None;
    let mut ue_index = 0u32;
    for i in 0..bytes.len() {
        let replacement = match bytes[i] {
            b'v' if i > 0 && is_jqxy(bytes[i - 1]) => b'u',
            b'u' if i > 0 && is_nl(bytes[i - 1]) && bytes.get(i + 1) == Some(&b'e') => {
                let kept = keep(i, ue_index);
                ue_index += 1;
                if kept {
                    continue;
                }
                b'v'
            }
            _ => continue,
        };
        out.get_or_insert_with(|| bytes.to_vec())[i] = replacement;
    }
    match out {
        // 安全性：只把 ASCII 字节换成 ASCII 字节，UTF-8 边界不受影响。
        Some(v) => Cow::Owned(String::from_utf8(v).expect("ASCII 替换不破坏 UTF-8")),
        None => Cow::Borrowed(input),
    }
}

#[cfg(test)]
#[path = "spelling_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "spelling_exhaustiveness_tests.rs"]
mod exhaustiveness;
