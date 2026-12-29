//! 字母换位纠错（`gogn` → `gong`）：规则表与错误拼写生成。
//!
//! 生成方向**从合法音节出发**：对每个标准音节，把规则的「正确片段」换成「错误片段」，
//! 得到用户可能打出的错误拼写，登记「错误拼写 → 正确音节」。不对用户输入做串替换。
//!
//! 产物沿用模糊错音串的两条约束（见 [`super::fuzzy::fuzzy_spellings`]）：
//! - **只收非法拼写**：产物本身是合法音节的丢弃（`dui`→`diu` 不收）；
//! - **不收元音开头的拼写**：它能接在任何音节后面，会改动合法输入的切分。
//!
//! 接线：[`super::fuzzy::FuzzyConfig::correction`] 持一份；错误拼写并入
//! [`super::fuzzy::fuzzy_spellings`] 进切分层，[`super::fuzzy::FuzzyMatcher::fuzzy_variants_scored`]
//! 对错误拼写追加 `(正确音节, CORRECTION_EDITS)`。双拼不启用（规则是全拼字母层的）。
//!
//! 邻键纠错（`nihso` → `nihao`）是同一张表的另一个来源：[`CorrectionRules::add_proximity`]
//! 按键盘几何的邻键表给每个音节生成「一个字母按到邻键」的错误拼写，其后的召回、罚分、标记
//! 与换位规则完全共用。设计见 `docs/design/key-proximity-correction.md`。

use std::collections::BTreeMap;

use super::fuzzy::VALID_SYLLABLES;
use super::syllable::STANDARD_SYLLABLES;
use crate::proximity::{ConflictFilter, KeyGeometry, NeighborTable, ProximityParams, Strength};

/// 内置规则（一条 = 设置端一个开关，见设计 §5.2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CorrectionRule {
    /// `ng` 打成 `gn`：agn/egn/ign/ogn/iagn/uagn/iogn。
    GnNg,
    /// 漏 `g`：on→ong、ion→iong。
    OnOng,
    /// 韵母字母颠倒。
    VowelSwap,
    /// 旧式拼写 uei/iou/uen → ui/iu/un。
    LegacySpelling,
    /// h 错位：hz/hc/hs、zih/cih/sih。
    HMisplaced,
    /// `ng` 打成 `mg`。
    MgNg,
    /// `ng` 打成 nag/neg/nig/nog。
    NBeforeG,
    /// 简拼冲突类：qai/xai→qia/xia、nu→un、na/ne/ni→an/en/in。
    AiIa,
}

/// 纠错音节计几处改动，与模糊音共用 0.5^处数：5 处 = ×0.031，明显重于模糊音的每处 ×0.5。
///
/// `pinyin_eval` 扫参（默认规则 on_ong + vowel_swap，界面序，G 类按规则各 300 条）：
///
/// | 处数 | A–F 与关纠错 | G 首选 | G 首页 | G 引擎序首选 |
/// |---|---|---|---|---|
/// | 3  | 逐位相同 | 21.75% | 35.50% | 14.83% |
/// | 5  | 逐位相同 | 21.75% | 35.50% | 14.38% |
/// | 7  | 逐位相同 | 21.71% | 35.50% | 14.17% |
/// | 10 | 逐位相同 | 21.71% | 35.50% | 14.04% |
///
/// 界面序几乎不随处数变（纠错候选落在精确层，层级先于权重），取 G 不再变好的拐点 5。
pub const CORRECTION_EDITS: usize = 5;

/// 片段在音节里的匹配方式。
#[derive(Clone, Copy)]
enum Site {
    /// 韵母恰为该片段（声母 = 去掉韵母后的前缀，`y`/`w` 算声母）。
    Final,
    /// 音节以该片段结尾。
    Suffix,
    /// 声母恰为该片段。
    Initial,
    /// 整个音节恰为该片段。
    Whole,
}

/// 一条片段替换：`correct` 片段改成 `wrong`；`initials` 非空时只对这些声母生效。
struct Edit {
    site: Site,
    correct: &'static str,
    wrong: &'static str,
    initials: &'static [&'static str],
}

const fn e(site: Site, correct: &'static str, wrong: &'static str) -> Edit {
    Edit {
        site,
        correct,
        wrong,
        initials: &[],
    }
}

const fn ei(
    site: Site,
    correct: &'static str,
    wrong: &'static str,
    initials: &'static [&'static str],
) -> Edit {
    Edit {
        site,
        correct,
        wrong,
        initials,
    }
}

use Site::{Final, Initial, Suffix, Whole};

// 各规则的片段集合，按设计 §5.2「覆盖」列。
const GN_NG: &[Edit] = &[e(Suffix, "ng", "gn")];
const ON_ONG: &[Edit] = &[e(Suffix, "ong", "on")];
const VOWEL_SWAP: &[Edit] = &[
    ei(Final, "ai", "ia", &["w", "g", "h", "k"]),
    ei(Final, "ei", "ie", &["w", "f", "g", "h", "k", "z"]),
    ei(Final, "ie", "ei", &["j", "q", "x"]),
    e(Final, "ao", "oa"),
    ei(Final, "ou", "uo", &["y", "p", "f", "m"]),
    e(Final, "ui", "iu"),
    e(Final, "iu", "ui"),
    e(Final, "iao", "ioa"),
    e(Final, "iao", "oia"),
    e(Final, "ua", "au"),
    e(Final, "uai", "aui"),
    e(Final, "uang", "aung"),
    e(Final, "iang", "aing"),
    e(Final, "ue", "eu"),
];
const LEGACY_SPELLING: &[Edit] = &[
    e(Final, "ui", "uei"),
    e(Final, "iu", "iou"),
    e(Final, "un", "uen"),
];
const H_MISPLACED: &[Edit] = &[
    e(Initial, "zh", "hz"),
    e(Initial, "ch", "hc"),
    e(Initial, "sh", "hs"),
    e(Whole, "zhi", "zih"),
    e(Whole, "chi", "cih"),
    e(Whole, "shi", "sih"),
];
const MG_NG: &[Edit] = &[e(Suffix, "ng", "mg")];
const N_BEFORE_G: &[Edit] = &[
    e(Suffix, "ang", "nag"),
    e(Suffix, "eng", "neg"),
    e(Suffix, "ing", "nig"),
    e(Suffix, "ong", "nog"),
];
const AI_IA: &[Edit] = &[
    e(Whole, "qia", "qai"),
    e(Whole, "xia", "xai"),
    e(Final, "un", "nu"),
    e(Final, "an", "na"),
    e(Final, "en", "ne"),
    e(Final, "in", "ni"),
];

fn edits_of(rule: CorrectionRule) -> &'static [Edit] {
    match rule {
        CorrectionRule::GnNg => GN_NG,
        CorrectionRule::OnOng => ON_ONG,
        CorrectionRule::VowelSwap => VOWEL_SWAP,
        CorrectionRule::LegacySpelling => LEGACY_SPELLING,
        CorrectionRule::HMisplaced => H_MISPLACED,
        CorrectionRule::MgNg => MG_NG,
        CorrectionRule::NBeforeG => N_BEFORE_G,
        CorrectionRule::AiIa => AI_IA,
    }
}

/// 声母表（与 `fuzzy.rs` 同口径：按长度降序、`y`/`w` 算声母）。
const INITIALS: &[&str] = &[
    "zh", "ch", "sh", "b", "p", "m", "f", "d", "t", "n", "l", "g", "k", "h", "j", "q", "x", "r",
    "z", "c", "s", "y", "w",
];

fn split_initial(syl: &str) -> (&str, &str) {
    INITIALS
        .iter()
        .find_map(|i| syl.strip_prefix(i).map(|rest| (&syl[..i.len()], rest)))
        .unwrap_or(("", syl))
}

impl Edit {
    /// 对音节 `syl` 施加本条替换，不适用时 `None`。
    fn apply(&self, syl: &str) -> Option<String> {
        let (initial, final_) = split_initial(syl);
        if !self.initials.is_empty() && !self.initials.contains(&initial) {
            return None;
        }
        match self.site {
            Final => (final_ == self.correct).then(|| format!("{initial}{}", self.wrong)),
            Suffix => syl
                .strip_suffix(self.correct)
                .map(|head| format!("{head}{}", self.wrong)),
            Initial => (initial == self.correct).then(|| format!("{}{final_}", self.wrong)),
            Whole => (syl == self.correct).then(|| self.wrong.to_string()),
        }
    }
}

/// 错误拼写可收否：非合法音节、非元音开头、非空。
fn acceptable(wrong: &str) -> bool {
    !wrong.is_empty()
        && !wrong.starts_with(['a', 'e', 'i', 'o', 'u', 'v'])
        && !VALID_SYLLABLES.contains(wrong)
}

/// 纠错规则表：错误拼写 → 正确音节（及反向索引）。
#[derive(Debug, Clone, Default)]
pub struct CorrectionRules {
    /// 错误拼写 → 正确音节（升序去重）。
    by_wrong: BTreeMap<String, Vec<String>>,
    /// 正确音节 → 错误拼写（升序去重）。
    by_correct: BTreeMap<String, Vec<String>>,
}

impl CorrectionRules {
    /// 按配置生成；`enabled = false` ⇒ 空。自定义规则语法错或一条可用错误拼写都生成不出来
    /// 时 `warn` 一次并跳过该条。
    pub fn from_config(c: &wind_config::CorrectionConfig) -> Self {
        let mut out = Self::default();
        if !c.enabled {
            return out;
        }
        let t = &c.rules;
        let toggles = [
            (CorrectionRule::GnNg, t.gn_ng),
            (CorrectionRule::OnOng, t.on_ong),
            (CorrectionRule::VowelSwap, t.vowel_swap),
            (CorrectionRule::LegacySpelling, t.legacy_spelling),
            (CorrectionRule::HMisplaced, t.h_misplaced),
            (CorrectionRule::MgNg, t.mg_ng),
            (CorrectionRule::NBeforeG, t.n_before_g),
            (CorrectionRule::AiIa, t.ai_ia),
        ];
        for (rule, on) in toggles {
            if !on {
                continue;
            }
            for edit in edits_of(rule) {
                for syl in STANDARD_SYLLABLES {
                    if let Some(wrong) = edit.apply(syl) {
                        out.insert(wrong, syl);
                    }
                }
            }
        }
        for raw in &c.custom {
            let (wrong, correct) = match parse_custom(raw) {
                Ok(p) => p,
                Err(why) => {
                    tracing::warn!("拼写纠错自定义规则无效，已跳过: {raw:?}（{why}）");
                    continue;
                }
            };
            let mut produced = false;
            for (spelling, syl) in custom_spellings(&wrong, &correct) {
                produced |= out.insert(spelling, syl);
            }
            if !produced {
                tracing::warn!("拼写纠错自定义规则生成不出可用的错误拼写，已跳过: {raw:?}");
            }
        }
        out
    }

    /// [`Self::from_config`] 再按 `[input.correction.proximity]` 并入 `geometry` 上的邻键错拼。
    pub fn from_config_on(c: &wind_config::CorrectionConfig, geometry: &KeyGeometry) -> Self {
        let mut out = Self::from_config(c);
        if c.enabled && c.proximity.enabled {
            let params = ProximityParams::preset(match c.proximity.strength {
                wind_config::ProximityStrength::Conservative => Strength::Conservative,
                wind_config::ProximityStrength::Standard => Strength::Standard,
                wind_config::ProximityStrength::Aggressive => Strength::Aggressive,
            });
            let neighbors = geometry.neighbors(&params);
            out.add_proximity(&neighbors, &params);
            if c.proximity.slips {
                out.add_slips(&neighbors, &params);
            }
        }
        out
    }

    /// 登记一条（不可收的拼写丢弃），返回是否收下。
    fn insert(&mut self, wrong: String, correct: &str) -> bool {
        if !acceptable(&wrong) {
            return false;
        }
        let cs = self.by_wrong.entry(wrong.clone()).or_default();
        if let Err(i) = cs.binary_search_by(|x| x.as_str().cmp(correct)) {
            cs.insert(i, correct.to_string());
        }
        let ws = self.by_correct.entry(correct.to_string()).or_default();
        if let Err(i) = ws.binary_search(&wrong) {
            ws.insert(i, wrong);
        }
        true
    }

    /// 并入邻键错拼：每个不短于 `params.min_syllable_len` 的标准音节，逐位把一个字母换成它的
    /// 邻键字母（每音节只错一处）。返回新收下的错误拼写数。
    ///
    /// 在换位规则的两条约束（非法、非元音开头）之上再加两条，邻键错拼数量大、不加就会改动
    /// 打对的输入：
    /// - 不收合法音节的开头（`qio` 是 `qiong` 打到一半）；
    /// - 不收与合法输入冲突的（[`ConflictFilter`]：`hso` = h + so、`nj` = 简拼）。
    pub fn add_proximity(&mut self, neighbors: &NeighborTable, params: &ProximityParams) -> usize {
        let mut added = 0;
        for syl in STANDARD_SYLLABLES {
            if syl.len() < params.min_syllable_len {
                continue;
            }
            for (at, c) in syl.char_indices() {
                for n in neighbors.of(c).filter(char::is_ascii_lowercase) {
                    let wrong = format!("{}{n}{}", &syl[..at], &syl[at + 1..]);
                    if self.by_wrong.contains_key(&wrong) {
                        // 已登记的拼写（换位规则，或另一个音节的邻键错拼）只追加正确音节。
                        self.insert(wrong, syl);
                        continue;
                    }
                    if is_syllable_prefix(&wrong) || conflicts(&wrong, params.conflict) {
                        continue;
                    }
                    added += usize::from(self.insert(wrong, syl));
                }
            }
        }
        added
    }

    /// 并入漏键与多键的错拼：每个不短于 `params.min_syllable_len` 的标准音节，
    /// - 漏键：去掉一个字母（`zhong` → `zhog`）；
    /// - 多键：在某处多出一个字母，限于重复相邻的字母（`guuo`）或相邻字母的邻键
    ///   （`guio`：按 u 时蹭到了 i）。
    ///
    /// 筛选同 [`Self::add_proximity`]（非法、非元音开头、不是合法音节的开头、不与合法输入
    /// 冲突）。漏掉末尾字母的拼写是音节的开头，被这组筛选自然挡掉。返回新收下的错误拼写数。
    pub fn add_slips(&mut self, neighbors: &NeighborTable, params: &ProximityParams) -> usize {
        let mut added = 0;
        let mut offer = |rules: &mut Self, wrong: String, syl: &str| {
            if rules.by_wrong.contains_key(&wrong) {
                rules.insert(wrong, syl);
            } else if !is_syllable_prefix(&wrong) && !conflicts_mid_typing(&wrong, params.conflict)
            {
                added += usize::from(rules.insert(wrong, syl));
            }
        };
        for syl in STANDARD_SYLLABLES {
            if syl.len() < params.min_syllable_len.max(3) {
                continue;
            }
            for at in 0..syl.len() {
                offer(self, format!("{}{}", &syl[..at], &syl[at + 1..]), syl);
            }
            let b = syl.as_bytes();
            for at in 0..=syl.len() {
                // 插在 at 处的字母只可能来自它左右两个本该按的键：重复按了，或蹭到了邻键。
                let mut extra: Vec<char> = Vec::new();
                for &adj in at.checked_sub(1).map(|i| b[i]).iter().chain(b.get(at)) {
                    let adj = adj as char;
                    extra.push(adj);
                    extra.extend(neighbors.of(adj).filter(char::is_ascii_lowercase));
                }
                extra.sort_unstable();
                extra.dedup();
                for x in extra {
                    offer(self, format!("{}{x}{}", &syl[..at], &syl[at..]), syl);
                }
            }
        }
        added
    }

    pub fn is_empty(&self) -> bool {
        self.by_wrong.is_empty()
    }

    /// 用户打的拼写 `typed` 可纠成哪些合法音节。
    pub fn corrections_of(&self, typed: &str) -> &[String] {
        self.by_wrong.get(typed).map_or(&[], Vec::as_slice)
    }

    /// 全部错误拼写（只含非法、非零声母），供第二棵 trie。
    pub fn spellings(&self) -> impl Iterator<Item = &str> {
        self.by_wrong.keys().map(String::as_str)
    }

    /// 正确音节 `syl` 的全部错误拼写（`align` 判类用）。
    pub fn wrong_spellings_of(&self, syl: &str) -> &[String] {
        self.by_correct.get(syl).map_or(&[], Vec::as_slice)
    }
}

/// `s` 是不是某个合法音节的开头（含音节自身）。
fn is_syllable_prefix(s: &str) -> bool {
    STANDARD_SYLLABLES.iter().any(|syl| syl.starts_with(s))
}

/// 邻键错拼是否与合法输入冲突。`AnySplit`：能整串切成「两个字母以上的合法音节 / 声母」序列
/// （单个元音不成段，同 [`conflict_example`]）；`PureInitials`：整串都是声母。
fn conflicts(wrong: &str, filter: ConflictFilter) -> bool {
    split_reach(wrong, filter)[wrong.len()]
}

/// 比 [`conflicts`] 多挡一种：前面切得开、剩下的尾巴是某个合法音节的开头（`zhbe` = zh + ben
/// 打到一半，`je` = j + e）。漏键 / 多键的错拼比邻键错拼更容易撞上「合法输入打到一半」，
/// 不挡的话每打一个键候选都会闪一下。
fn conflicts_mid_typing(wrong: &str, filter: ConflictFilter) -> bool {
    let reach = split_reach(wrong, filter);
    reach[wrong.len()]
        || (1..wrong.len()).any(|i| reach[i] && wrong.get(i..).is_some_and(is_syllable_prefix))
}

/// `reach[i]` = `wrong` 的前 i 个字节可按 `filter` 的口径切开。
fn split_reach(wrong: &str, filter: ConflictFilter) -> Vec<bool> {
    let mut reach = vec![false; wrong.len() + 1];
    reach[0] = true;
    for i in 0..wrong.len() {
        if !reach[i] {
            continue;
        }
        for len in 1..=(wrong.len() - i).min(6) {
            let Some(seg) = wrong.get(i..i + len) else {
                continue;
            };
            let full =
                filter == ConflictFilter::AnySplit && len >= 2 && VALID_SYLLABLES.contains(seg);
            if full || INITIALS.contains(&seg) {
                reach[i + len] = true;
            }
        }
    }
    reach
}

/// 自定义规则在各标准音节上的替换结果 `(错误拼写, 正确音节)`，未过「可收」筛。
fn custom_spellings<'a>(
    wrong: &'a str,
    correct: &'a str,
) -> impl Iterator<Item = (String, &'static str)> + 'a {
    STANDARD_SYLLABLES.iter().flat_map(move |syl| {
        syl.match_indices(correct).map(move |(at, _)| {
            (
                format!("{}{wrong}{}", &syl[..at], &syl[at + correct.len()..]),
                *syl,
            )
        })
    })
}

/// 解析自定义规则 `错误写法=正确写法`，返回 `(错误写法, 正确写法)`；无效条目返回 Err(原因)，
/// 调用方 warn 后跳过。两侧须为非空小写字母串且不相同。
pub fn parse_custom(rule: &str) -> Result<(String, String), String> {
    let (wrong, correct) = rule.split_once('=').ok_or_else(|| "缺少 `=`".to_string())?;
    let (wrong, correct) = (wrong.trim(), correct.trim());
    let letters = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase());
    if !letters(wrong) || !letters(correct) {
        return Err("两侧须为非空小写字母".to_string());
    }
    if wrong == correct {
        return Err("两侧相同".to_string());
    }
    Ok((wrong.to_string(), correct.to_string()))
}

/// 错误写法的冲突示例：它能切成合法音节或简拼时返回如 `"tuen = tu+en"`，否则 `None`。
///
/// 段 = 两个字母以上的合法音节，或声母（简拼）；单个元音音节（a/o/e）不算一段，否则几乎
/// 任何串都切得开。至少两段、至少一段是完整音节；取段数最少的切法，同段数时前段尽量长。
pub fn conflict_example(wrong: &str) -> Option<String> {
    let max = wrong.len();
    (2..=max).find_map(|n| {
        let mut segs = Vec::with_capacity(n);
        split_into(wrong, n, &mut segs).then(|| format!("{wrong} = {}", segs.join("+")))
    })
}

/// 把 `rest` 恰好切成 `n` 段（前段优先取长），且整体至少含一个完整音节。
fn split_into<'a>(rest: &'a str, n: usize, segs: &mut Vec<&'a str>) -> bool {
    if n == 0 {
        return rest.is_empty() && segs.iter().any(|s| VALID_SYLLABLES.contains(s));
    }
    for len in (1..=rest.len().min(6)).rev() {
        let Some(seg) = rest.get(..len) else {
            continue;
        };
        let full = len >= 2 && VALID_SYLLABLES.contains(seg);
        if !full && !INITIALS.contains(&seg) {
            continue;
        }
        segs.push(seg);
        if split_into(&rest[len..], n - 1, segs) {
            return true;
        }
        segs.pop();
    }
    false
}

/// 自定义规则 `错误=正确` 的冲突示例：取它生成的错误拼写里第一个有冲突的（`Ok(None)` = 无冲突）。
/// 规则无效（语法错、一个可用的错误拼写都生成不出来）时返回 Err(原因)。
pub fn custom_rule_conflict(rule: &str) -> Result<Option<String>, String> {
    let (wrong, correct) = parse_custom(rule)?;
    let mut produced = false;
    for (spelling, _) in custom_spellings(&wrong, &correct) {
        if !acceptable(&spelling) {
            continue;
        }
        produced = true;
        if let Some(ex) = conflict_example(&spelling) {
            return Ok(Some(ex));
        }
    }
    if produced {
        Ok(None)
    } else {
        Err("生成不出可用的错误拼写".to_string())
    }
}

#[cfg(test)]
#[path = "correction_tests.rs"]
mod tests;
