//! 联想小模型：词级小 Transformer 按光标前文给「下一个词」的概率，用来重排已有联想候选。
//!
//! 模型离线训练（多领域语料，见 `docs/design/association.md` §4.4），导成单文件 `assoc_nn.bin`：
//! 权重 + 词表 + 切词词典。本模块只做三件事，全部纯计算、不碰 IO：
//!
//! 1. [`NnModel::tokenize`]：复现训练时的切词（输入法词库 + jieba 无 HMM 的最大概率路径；标点、emoji
//!    各是一个记号，其余非汉字是断点）。切词口径和训练不一致，模型看到的就是没见过的序列。
//! 2. [`NnModel::predict`]：前文 → 下一记号概率最高的若干个。逐词推进带 KV 缓存：前文只是在上次末尾
//!    追加了几个记号（连续打字的常态）就只算新的那几个。
//! 3. [`rerank`]：模型分与原有候选名次先验相加重排，并补几个模型高分、原列表里没有的词。
//!
//! 文件格式（小端）：`b"WNLM"`，u32 版本=2，u32 量化（0=f32，1=int8 按行缩放），u32 d / 层数 / 头数 /
//! 最大长度 / 词表大小 / 分层 softmax 两个切点；随后张量按固定顺序 `[u32 行][u32 列] + 数据`（int8：
//! 先 f32×行 的缩放，再 i8×行×列；一维张量恒为 f32、行=1）；然后词表（u16 长度 + UTF-8，按 id 序）；
//! 最后切词词典（u32 条数；每条 u8 长度 + UTF-8 + u32 词频，按 UTF-8 字节序排好）。

use std::sync::Mutex;

use crate::{AssocHit, AssocSource};

/// 特殊记号：补位 / 段首 / 段尾 / 断点 / 未登录。词表前 5 个固定是它们。
const BOS: u32 = 1;
const BRK: u32 = 3;
const UNK: u32 = 4;
const SPECIAL: u32 = 5;

/// 训练时当记号保留的标点（其余非汉字都是断点）。
const PUNCT: &[char] = &['，', '。', '！', '？', '、', '；', '：', '…', '～'];

/// [`rerank`] 里原有候选名次先验的权重。真实读端 19 领域评测（见设计文档 §4.4）：8 万词表的
/// 模型上 0.1 比 0.25 的 Top3 高约 0.6 点、Top1 持平，0.05 与 0.1 相当；模型越强先验该越轻。
pub const NN_PRIOR_WEIGHT: f32 = 0.1;
/// [`rerank`] 从模型前几名里补进原列表没有的词。
pub const NN_UNION: usize = 6;
/// [`NnModel::predict`] 取前多少个记号算「以候选开头」的概率和。
pub const NN_TOPK: usize = 60;

enum W {
    F32 { c: usize, w: Vec<f32> },
    Q8 { c: usize, s: Vec<f32>, q: Vec<i8> },
}

impl W {
    fn vec(&self) -> &[f32] {
        match self {
            W::F32 { w, .. } => w,
            W::Q8 { .. } => &[],
        }
    }

    fn rows(&self) -> usize {
        match self {
            W::F32 { c, w } => w.len() / c,
            W::Q8 { s, .. } => s.len(),
        }
    }

    fn matvec(&self, x: &[f32], y: &mut [f32]) {
        match self {
            W::F32 { c, w } => {
                for (i, yi) in y.iter_mut().enumerate() {
                    *yi = dot(&w[i * c..(i + 1) * c], x);
                }
            }
            W::Q8 { c, s, q } => {
                for (i, yi) in y.iter_mut().enumerate() {
                    *yi = s[i] * dot_q8(&q[i * c..(i + 1) * c], x);
                }
            }
        }
    }

    fn row(&self, i: usize, out: &mut [f32]) {
        match self {
            W::F32 { c, w } => out.copy_from_slice(&w[i * c..(i + 1) * c]),
            W::Q8 { c, s, q } => {
                for (o, v) in out.iter_mut().zip(&q[i * c..(i + 1) * c]) {
                    *o = f32::from(*v) * s[i];
                }
            }
        }
    }
}

#[inline]
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let (ca, ra) = a.as_chunks::<8>();
    let (cb, rb) = b.as_chunks::<8>();
    let mut acc = [0f32; 8];
    for (x, y) in ca.iter().zip(cb) {
        for k in 0..8 {
            acc[k] += x[k] * y[k];
        }
    }
    acc.iter().sum::<f32>() + ra.iter().zip(rb).map(|(x, y)| x * y).sum::<f32>()
}

#[inline]
fn dot_q8(a: &[i8], b: &[f32]) -> f32 {
    let (ca, ra) = a.as_chunks::<8>();
    let (cb, rb) = b.as_chunks::<8>();
    let mut acc = [0f32; 8];
    for (x, y) in ca.iter().zip(cb) {
        for k in 0..8 {
            acc[k] += f32::from(x[k]) * y[k];
        }
    }
    acc.iter().sum::<f32>()
        + ra.iter()
            .zip(rb)
            .map(|(x, y)| f32::from(*x) * y)
            .sum::<f32>()
}

struct Layer {
    n1w: W,
    n1b: W,
    inw: W,
    inb: W,
    ow: W,
    ob: W,
    n2w: W,
    n2b: W,
    l1w: W,
    l1b: W,
    l2w: W,
    l2b: W,
}

/// 一段前文的推理状态：每层的 K、V 缓存与末位置的输出。
struct KvState {
    ids: Vec<u32>,
    k: Vec<Vec<f32>>,
    v: Vec<Vec<f32>>,
    h: Vec<f32>,
    /// 倒数第二个位置的输出：边界回退用（见 [`NnModel::next_texts`]）。
    h_prev: Vec<f32>,
}

/// 联想小模型（只读；内部 KV 缓存带锁，可跨线程共享）。
pub struct NnModel {
    d: usize,
    heads: usize,
    max_len: usize,
    c1: usize,
    c2: usize,
    emb: W,
    pos: W,
    layers: Vec<Layer>,
    nw: W,
    nb: W,
    head: W,
    tails: [(W, W); 2],
    vocab: Vec<String>,
    /// 词表反查：按 UTF-8 字节序排好的 (词, id)。
    stoi: Vec<(String, u32)>,
    /// 切词词典：排好序的整块 UTF-8 与各条的 (起点, 长度, 词频)。
    seg_bytes: Vec<u8>,
    seg_idx: Vec<(u32, u8, u32)>,
    seg_max_chars: usize,
    log_total: f64,
    cache: Mutex<Option<KvState>>,
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.at.checked_add(n).filter(|&e| e <= self.b.len());
        let end = end.ok_or_else(|| format!("文件截断（偏移 {}）", self.at))?;
        let b: &'a [u8] = self.b;
        self.at = end;
        Ok(&b[end - n..end])
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }

    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn f32s(&mut self, n: usize) -> Result<Vec<f32>, String> {
        let raw = self.take(n.checked_mul(4).ok_or("张量过大")?)?;
        Ok(raw
            .as_chunks::<4>()
            .0
            .iter()
            .map(|x| f32::from_le_bytes(*x))
            .collect())
    }

    fn tensor(&mut self, q8: bool) -> Result<W, String> {
        let (r, c) = (self.u32()? as usize, self.u32()? as usize);
        if c == 0 {
            return Err("张量列数为 0".into());
        }
        if q8 && r > 1 {
            let s = self.f32s(r)?;
            let q = self
                .take(r.checked_mul(c).ok_or("张量过大")?)?
                .iter()
                .map(|&x| x as i8)
                .collect();
            Ok(W::Q8 { c, s, q })
        } else {
            Ok(W::F32 {
                c,
                w: self.f32s(r.checked_mul(c).ok_or("张量过大")?)?,
            })
        }
    }
}

impl NnModel {
    /// 解析 `assoc_nn.bin`。
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let mut r = Reader { b: bytes, at: 0 };
        if r.take(4)? != b"WNLM" {
            return Err("不是联想模型文件".into());
        }
        let ver = r.u32()?;
        if ver != 2 {
            return Err(format!("模型文件版本 {ver} 不认识"));
        }
        let q8 = r.u32()? == 1;
        let mut h = [0usize; 7];
        for v in &mut h {
            *v = r.u32()? as usize;
        }
        let [d, nl, heads, max_len, vocab_n, c1, c2] = h;
        if d == 0 || heads == 0 || d % heads != 0 || !(SPECIAL as usize..=c2).contains(&c1) {
            return Err("模型结构参数不合法".into());
        }
        let emb = r.tensor(q8)?;
        let pos = r.tensor(q8)?;
        let mut layers = Vec::with_capacity(nl);
        for _ in 0..nl {
            let mut t = || r.tensor(q8);
            layers.push(Layer {
                n1w: t()?,
                n1b: t()?,
                inw: t()?,
                inb: t()?,
                ow: t()?,
                ob: t()?,
                n2w: t()?,
                n2b: t()?,
                l1w: t()?,
                l1b: t()?,
                l2w: t()?,
                l2b: t()?,
            });
        }
        let nw = r.tensor(q8)?;
        let nb = r.tensor(q8)?;
        let head = r.tensor(q8)?;
        let tails = [
            (r.tensor(q8)?, r.tensor(q8)?),
            (r.tensor(q8)?, r.tensor(q8)?),
        ];
        if emb.rows() != vocab_n || pos.rows() != max_len || head.rows() != c1 + 2 {
            return Err("张量形状与结构参数不符".into());
        }
        let mut vocab = Vec::with_capacity(vocab_n);
        for _ in 0..vocab_n {
            let n = r.u16()? as usize;
            let s = std::str::from_utf8(r.take(n)?).map_err(|_| "词表不是 UTF-8")?;
            vocab.push(s.to_string());
        }
        let mut stoi: Vec<(String, u32)> = vocab
            .iter()
            .enumerate()
            .skip(SPECIAL as usize)
            .map(|(i, w)| (w.clone(), i as u32))
            .collect();
        stoi.sort();
        let n = r.u32()? as usize;
        let mut seg_bytes = Vec::new();
        let mut seg_idx = Vec::with_capacity(n);
        let (mut total, mut max_chars) = (0f64, 1usize);
        for _ in 0..n {
            let len = r.u8()?;
            let w = r.take(len as usize)?;
            let s = std::str::from_utf8(w).map_err(|_| "切词词典不是 UTF-8")?;
            max_chars = max_chars.max(s.chars().count());
            let f = r.u32()?;
            seg_idx.push((seg_bytes.len() as u32, len, f));
            seg_bytes.extend_from_slice(w);
            total += f64::from(f);
        }
        if seg_idx.windows(2).any(|p| {
            let a = &seg_bytes[p[0].0 as usize..][..p[0].1 as usize];
            let b = &seg_bytes[p[1].0 as usize..][..p[1].1 as usize];
            a >= b
        }) {
            return Err("切词词典没有排序".into());
        }
        Ok(Self {
            d,
            heads,
            max_len,
            c1,
            c2,
            emb,
            pos,
            layers,
            nw,
            nb,
            head,
            tails,
            vocab,
            stoi,
            seg_bytes,
            seg_idx,
            seg_max_chars: max_chars,
            log_total: total.max(1.0).ln(),
            cache: Mutex::new(None),
        })
    }

    /// 记号 id → 文本。
    pub fn token(&self, id: u32) -> &str {
        self.vocab.get(id as usize).map_or("", String::as_str)
    }

    fn id_of(&self, w: &str) -> u32 {
        self.stoi
            .binary_search_by(|(s, _)| s.as_str().cmp(w))
            .map_or(UNK, |i| self.stoi[i].1)
    }

    fn seg_freq(&self, w: &str) -> Option<u32> {
        let wb = w.as_bytes();
        self.seg_idx
            .binary_search_by(|&(o, l, _)| self.seg_bytes[o as usize..][..l as usize].cmp(wb))
            .ok()
            .map(|i| self.seg_idx[i].2)
    }

    /// 切词词典里 `r` 自己的词频，以及 `r` 与所有以它开头的词的词频之和。
    fn seg_prefix_freq(&self, r: &str) -> (u64, u64) {
        let rb = r.as_bytes();
        let word = |&(o, l, _): &(u32, u8, u32)| &self.seg_bytes[o as usize..][..l as usize];
        let lo = self.seg_idx.partition_point(|e| word(e) < rb);
        let mut own = 0;
        let mut all = 0;
        for e in self.seg_idx[lo..]
            .iter()
            .take_while(|e| word(e).starts_with(rb))
        {
            all += u64::from(e.2);
            if word(e) == rb {
                own = u64::from(e.2);
            }
        }
        (own, all)
    }

    /// 一段连续汉字按词典切成词：jieba 无 HMM 的最大概率路径（同分取更长的词）。
    fn cut_han(&self, run: &[char], out: &mut Vec<String>) {
        let n = run.len();
        let mut route = vec![(0f64, 0usize); n + 1];
        let mut frag = String::new();
        for i in (0..n).rev() {
            let mut best: Option<(f64, usize)> = None;
            frag.clear();
            for (j, &c) in run.iter().enumerate().skip(i).take(self.seg_max_chars) {
                frag.push(c);
                if let Some(f) = self.seg_freq(&frag) {
                    let s = f64::from(f).ln() - self.log_total + route[j + 1].0;
                    if best.is_none_or(|(bs, bj)| (s, j) > (bs, bj)) {
                        best = Some((s, j));
                    }
                }
            }
            // 这里没有任何词：单字成词，词频按 1
            route[i] = best.unwrap_or((-self.log_total + route[i + 1].0, i));
        }
        let mut i = 0;
        while i < n {
            let j = route[i].1;
            out.push(run[i..=j].iter().collect());
            i = j + 1;
        }
    }

    /// 训练口径的切词：汉字串按词典切词；训练时保留的标点、emoji 各是一个记号；其余字符是断点
    /// （连着的只记一个）。返回记号 id，不含段首。
    pub fn tokenize(&self, text: &str) -> Vec<u32> {
        self.tokenize_tail(text).0
    }

    /// 同 [`tokenize`](Self::tokenize)，另外：末记号是词表外的汉字词（UNK）时，带回它的原文。
    fn tokenize_tail(&self, text: &str) -> (Vec<u32>, Option<String>) {
        let text = normalize(text);
        let chars: Vec<char> = text.chars().collect();
        let mut toks: Vec<String> = Vec::new();
        let mut ids = Vec::new();
        let mut i = 0;
        let mut tail = None;
        let mut flush = |toks: &mut Vec<String>, ids: &mut Vec<u32>| {
            ids.extend(toks.iter().map(|t| self.id_of(t)));
            tail = toks
                .pop()
                .filter(|_| ids.last() == Some(&UNK))
                .map(|t| (t, ids.len()));
            toks.clear();
        };
        while i < chars.len() {
            let c = chars[i];
            if is_han(c) {
                let st = i;
                while i < chars.len() && is_han(chars[i]) {
                    i += 1;
                }
                self.cut_han(&chars[st..i], &mut toks);
                flush(&mut toks, &mut ids);
            } else if let Some(n) = emoji_len(&chars[i..]) {
                let e: String = chars[i..i + n].iter().collect();
                ids.push(self.id_of(&e));
                i += n;
            } else {
                if PUNCT.contains(&c) {
                    ids.push(self.id_of(&c.to_string()));
                } else if ids.last() != Some(&BRK) {
                    ids.push(BRK);
                }
                i += 1;
            }
        }
        // 汉字串之后又来了别的记号：末记号不是那个词了
        let tail = tail.filter(|&(_, n)| n == ids.len()).map(|(t, _)| t);
        (ids, tail)
    }

    /// 前文 → 下一个记号概率最高的 `k` 个（不含特殊记号），概率降序。
    pub fn predict(&self, text: &str, k: usize) -> Vec<(u32, f32)> {
        self.run(text, k).0
    }

    /// 前文 → 「接下来的文本」的分布（概率最高的 `k` 段，降序），带**边界回退**。
    ///
    /// 词库里有不少整句短语（「你还好吗」「你吃饭了吗」），训练时切成一个记号；用户上屏到「你还好」
    /// 时前文的末记号是「你还好」，模型从没见过它后面接「吗」——「吗」藏在更长的记号里。回退：
    /// 把末记号 r 退回去，在前一个位置问「以 r 开头的记号」，各自去掉 r 后的余下部分就是接下来的
    /// 文本；r 本身就此结束的概率再乘上原分布。即对末记号的切分边界求和：
    /// P(接 c) = Σ_{t 以 r+c 开头} P(t | 前) / Z + P(r | 前) / Z × P(c | 全)，Z = Σ_{t 以 r 开头} P(t | 前)。
    pub fn next_texts(&self, text: &str, k: usize) -> Vec<(String, f32)> {
        let (top, heal) = self.run(text, k);
        let mut out: Vec<(String, f32)> = Vec::with_capacity(top.len() + 16);
        let stay = heal.as_ref().map_or(1.0, |h| h.0);
        for (i, p) in top {
            out.push((self.token(i).to_string(), p * stay));
        }
        if let Some((_, longer)) = heal {
            for (suffix, p) in longer {
                match out.iter_mut().find(|(t, _)| *t == suffix) {
                    Some(e) => e.1 += p,
                    None => out.push((suffix, p)),
                }
            }
        }
        out.sort_by(|a, b| b.1.total_cmp(&a.1));
        out.truncate(k);
        out
    }

    /// 推进前文、取前 k；末记号是汉字词且前面还有位置时，顺带算边界回退
    /// （r 就此结束的概率，以及各更长记号去掉 r 后的余下部分与概率，均已按 Z 归一）。
    #[allow(clippy::type_complexity)]
    fn run(&self, text: &str, k: usize) -> (Vec<(u32, f32)>, Option<(f32, Vec<(String, f32)>)>) {
        let mut seq = vec![BOS];
        let (ids, unk_tail) = self.tokenize_tail(text);
        seq.extend(ids);
        let keep = self.max_len.saturating_sub(1).max(1);
        if seq.len() > keep {
            seq.drain(..seq.len() - keep);
        }
        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let reuse = guard
            .as_ref()
            .is_some_and(|st| seq.len() >= st.ids.len() && seq.starts_with(&st.ids));
        if !reuse {
            *guard = Some(KvState {
                ids: Vec::new(),
                k: vec![Vec::new(); self.layers.len()],
                v: vec![Vec::new(); self.layers.len()],
                h: vec![0.0; self.d],
                h_prev: vec![0.0; self.d],
            });
        }
        let st = guard.as_mut().expect("刚放进去");
        let start = st.ids.len();
        for &t in &seq[start..] {
            self.push(st, t);
        }
        if st.ids.is_empty() {
            return (Vec::new(), None);
        }
        let top: Vec<(u32, f32)> = self
            .topk(&st.h, k)
            .into_iter()
            .map(|(i, lp)| (i as u32, lp.exp()))
            .collect();
        let last = *st.ids.last().expect("非空");
        if st.ids.len() < 2 {
            return (top, None);
        }
        // 词表外的词（训练时记作 UNK，例：「青霉」）：UNK 后面的分布几乎没信息，UNK 自身的概率又是
        // 所有词表外词共用的，都不能直接拿来用。改为：「就此结束」的概率按切词词典估——它自己的词频
        // 占「它 + 以它开头的词」词频之和的比例（青霉 11、青霉素 444 → 约 2%）；余下的分给词表里以它
        // 开头的记号，份额按模型在前一个位置给的概率（「青霉素」→ 接「素」）
        if let Some(r) = unk_tail.as_deref().filter(|_| last == UNK) {
            let ids = self.ids_with_prefix(r);
            if ids.is_empty() {
                return (top, None);
            }
            let probs = self.probs_of(&st.h_prev, &ids);
            let z: f32 = probs.iter().sum();
            if z <= 0.0 {
                return (top, None);
            }
            // 词典里没有它（没词可切的单字）：同切词，词频按 1
            let (own, all) = self.seg_prefix_freq(r);
            let stay = own.max(1) as f32 / (all + u64::from(own == 0)) as f32;
            let mut longer: Vec<(String, f32)> = ids
                .iter()
                .zip(&probs)
                .map(|(&id, p)| (self.token(id)[r.len()..].to_string(), (1.0 - stay) * p / z))
                .collect();
            longer.sort_by(|a, b| b.1.total_cmp(&a.1));
            longer.truncate(k);
            return (top, Some((stay, longer)));
        }
        let r = self.token(last);
        if last < SPECIAL || !r.chars().all(is_han) {
            return (top, None);
        }
        let ids = self.ids_with_prefix(r);
        let probs = self.probs_of(&st.h_prev, &ids);
        let z: f32 = probs.iter().sum();
        if z <= 0.0 {
            return (top, None);
        }
        let mut stay = 0.0;
        let mut longer = Vec::new();
        for (&id, p) in ids.iter().zip(&probs) {
            let w = self.token(id);
            if w == r {
                stay += p / z;
            } else {
                longer.push((w[r.len()..].to_string(), p / z));
            }
        }
        longer.sort_by(|a, b| b.1.total_cmp(&a.1));
        longer.truncate(k);
        (top, Some((stay, longer)))
    }

    /// 词表里以 `r` 开头的记号（含 r 本身）。
    fn ids_with_prefix(&self, r: &str) -> Vec<u32> {
        let lo = self.stoi.partition_point(|(w, _)| w.as_str() < r);
        self.stoi[lo..]
            .iter()
            .take_while(|(w, _)| w.starts_with(r))
            .map(|&(_, i)| i)
            .collect()
    }

    /// 在输出 `h` 处，给定若干记号各自的概率（完整的分层 softmax，只算用得到的尾簇）。
    fn probs_of(&self, h: &[f32], ids: &[u32]) -> Vec<f32> {
        let mut head = vec![0f32; self.c1 + 2];
        self.head.matvec(h, &mut head);
        log_softmax(&mut head);
        let ranges = [(self.c1, self.c2), (self.c2, self.vocab.len())];
        let mut tails: [Option<Vec<f32>>; 2] = [None, None];
        ids.iter()
            .map(|&id| {
                let id = id as usize;
                if id < self.c1 {
                    return head[id].exp();
                }
                let ci = usize::from(id >= self.c2);
                let (lo, hi) = ranges[ci];
                let lg = tails[ci].get_or_insert_with(|| {
                    let (a, b) = &self.tails[ci];
                    let mut z = vec![0f32; a.rows()];
                    a.matvec(h, &mut z);
                    let mut lg = vec![0f32; hi - lo];
                    b.matvec(&z, &mut lg);
                    log_softmax(&mut lg);
                    lg
                });
                (lg[id - lo] + head[self.c1 + ci]).exp()
            })
            .collect()
    }

    fn push(&self, st: &mut KvState, tok: u32) {
        let d = self.d;
        let dh = d / self.heads;
        let t_len = st.ids.len() + 1;
        let mut x = vec![0f32; d];
        self.emb.row(tok as usize, &mut x);
        let mut p = vec![0f32; d];
        self.pos.row(st.ids.len(), &mut p);
        let sc = (d as f32).sqrt();
        for (a, b) in x.iter_mut().zip(&p) {
            *a = *a * sc + b;
        }
        let mut xn = vec![0f32; d];
        let mut qkv = vec![0f32; 3 * d];
        let mut o = vec![0f32; d];
        let mut t = vec![0f32; d];
        let ff = self.layers.first().map_or(0, |l| l.l1w.rows());
        let mut f = vec![0f32; ff];
        let mut att = vec![0f32; t_len];
        let scale = 1.0 / (dh as f32).sqrt();
        for (li, l) in self.layers.iter().enumerate() {
            layer_norm(&x, l.n1w.vec(), l.n1b.vec(), &mut xn);
            l.inw.matvec(&xn, &mut qkv);
            for (a, b) in qkv.iter_mut().zip(l.inb.vec()) {
                *a += b;
            }
            st.k[li].extend_from_slice(&qkv[d..2 * d]);
            st.v[li].extend_from_slice(&qkv[2 * d..]);
            let (kc, vc) = (&st.k[li], &st.v[li]);
            for h in 0..self.heads {
                let q = &qkv[h * dh..(h + 1) * dh];
                for (j, a) in att.iter_mut().enumerate() {
                    *a = dot(q, &kc[j * d + h * dh..j * d + (h + 1) * dh]) * scale;
                }
                let m = att.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                let mut s = 0.0;
                for a in att.iter_mut() {
                    *a = (*a - m).exp();
                    s += *a;
                }
                let oh = &mut o[h * dh..(h + 1) * dh];
                oh.fill(0.0);
                for (j, a) in att.iter().enumerate() {
                    let w = a / s;
                    for (x, y) in oh.iter_mut().zip(&vc[j * d + h * dh..j * d + (h + 1) * dh]) {
                        *x += w * y;
                    }
                }
            }
            l.ow.matvec(&o, &mut t);
            for ((a, b), c) in x.iter_mut().zip(&t).zip(l.ob.vec()) {
                *a += b + c;
            }
            layer_norm(&x, l.n2w.vec(), l.n2b.vec(), &mut xn);
            l.l1w.matvec(&xn, &mut f);
            for (a, b) in f.iter_mut().zip(l.l1b.vec()) {
                *a = (*a + b).max(0.0);
            }
            l.l2w.matvec(&f, &mut t);
            for ((a, b), c) in x.iter_mut().zip(&t).zip(l.l2b.vec()) {
                *a += b + c;
            }
        }
        std::mem::swap(&mut st.h, &mut st.h_prev);
        layer_norm(&x, self.nw.vec(), self.nb.vec(), &mut st.h);
        st.ids.push(tok);
    }

    /// 分层 softmax 取前 k：某簇的簇概率已低于当前第 k 名，簇内任何词都进不了前 k，整簇不算。
    fn topk(&self, h: &[f32], k: usize) -> Vec<(usize, f32)> {
        let mut head = vec![0f32; self.c1 + 2];
        self.head.matvec(h, &mut head);
        log_softmax(&mut head);
        // 只排前 k：先部分选择（O(n)）再排这 k 个，不对几万个尾簇词整体排序
        let keep = |best: &mut Vec<(usize, f32)>| {
            if best.len() > k && k > 0 {
                best.select_nth_unstable_by(k - 1, |a, b| b.1.total_cmp(&a.1));
                best.truncate(k);
            }
            best.sort_unstable_by(|a, b| b.1.total_cmp(&a.1));
        };
        let mut best: Vec<(usize, f32)> =
            (SPECIAL as usize..self.c1).map(|i| (i, head[i])).collect();
        keep(&mut best);
        let ranges = [(self.c1, self.c2), (self.c2, self.vocab.len())];
        for (ci, ((a, b), (lo, hi))) in self.tails.iter().zip(ranges).enumerate() {
            let cl = head[self.c1 + ci];
            let floor = if best.len() == k {
                best[k - 1].1
            } else {
                f32::NEG_INFINITY
            };
            if hi <= lo || cl < floor {
                continue;
            }
            let mut z = vec![0f32; a.rows()];
            a.matvec(h, &mut z);
            let mut lg = vec![0f32; hi - lo];
            b.matvec(&z, &mut lg);
            log_softmax(&mut lg);
            best.extend(
                lg.iter()
                    .enumerate()
                    .map(|(i, v)| (lo + i, v + cl))
                    .filter(|&(_, v)| v >= floor),
            );
            keep(&mut best);
        }
        best
    }
}

fn is_han(c: char) -> bool {
    ('\u{4e00}'..='\u{9fff}').contains(&c)
}

fn is_emoji_base(c: char) -> bool {
    matches!(c,
        '\u{1F000}'..='\u{1FAFF}' | '\u{2600}'..='\u{27BF}' | '\u{2B00}'..='\u{2BFF}'
        | '\u{2190}'..='\u{21FF}' | '\u{3030}' | '\u{303D}' | '\u{3297}' | '\u{3299}')
}

/// 从开头起一个 emoji（含修饰符、零宽连接的组合）占几个字符；不是 emoji 返回 None。
fn emoji_len(s: &[char]) -> Option<usize> {
    if !s.first().copied().is_some_and(is_emoji_base) {
        return None;
    }
    let modifier = |c: char| c == '\u{FE0F}' || ('\u{1F3FB}'..='\u{1F3FF}').contains(&c);
    let mut n = 1;
    if s.get(n).copied().is_some_and(modifier) {
        n += 1;
    }
    while s.get(n) == Some(&'\u{200D}')
        && s.get(n + 1).copied().is_some_and(|c| {
            ('\u{1F000}'..='\u{1FAFF}').contains(&c) || ('\u{2600}'..='\u{27BF}').contains(&c)
        })
    {
        n += 2;
        if s.get(n) == Some(&'\u{FE0F}') {
            n += 1;
        }
    }
    Some(n)
}

/// 训练前的统一：半角句读转全角，连串省略号并成一个「…」。
fn normalize(s: &str) -> String {
    let s: String = s
        .chars()
        .map(|c| match c {
            '?' => '？',
            '!' => '！',
            ',' => '，',
            ';' => '；',
            ':' => '：',
            '~' => '～',
            c => c,
        })
        .collect();
    s.replace("……", "…").replace("。。。", "…")
}

fn layer_norm(x: &[f32], w: &[f32], b: &[f32], out: &mut [f32]) {
    let n = x.len() as f32;
    let m = x.iter().sum::<f32>() / n;
    let v = x.iter().map(|a| (a - m) * (a - m)).sum::<f32>() / n;
    let r = 1.0 / (v + 1e-5).sqrt();
    for i in 0..x.len() {
        out[i] = (x[i] - m) * r * w[i] + b[i];
    }
}

fn log_softmax(x: &mut [f32]) {
    let m = x.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let s = x.iter().map(|a| (a - m).exp()).sum::<f32>().ln() + m;
    x.iter_mut().for_each(|a| *a -= s);
}

/// [`rerank`] 里个人学习数据（[`AssocSource::History`]）的加分：与模型分（概率和）同一量纲。
/// 模型很有把握的下一词（「你还好」→「吗」常在 0.3 以上）仍排在前面，拿不准时用户自己的搭配靠前。
/// 不再把历史钉在最前：自动学到的下一词跨场景出现，钉住就是「到哪都是自己以前打过的」。
pub const NN_HISTORY_BONUS: f32 = 0.15;

/// 用模型重排联想候选（只重排智能联想；调用方保证）。
///
/// - 分数 = 模型给「接下来的文本以这条候选（显示文本）开头」的概率和 + [`NN_PRIOR_WEIGHT`] × 原名次
///   先验（0.25·0.75^名次）+ 个人历史加分 [`NN_HISTORY_BONUS`]；同分保持原顺序。
/// - `next` 是 [`NnModel::next_texts`] 的结果：从前 [`NN_UNION`] 名里补进原列表没有的词（`allow`
///   判过才补：标点关了不补标点、屏蔽词不补）。
/// - `punct_may_lead = false`（空格选首个联想时）：头名留给词，标点最早排第二，免得空格打出逗号。
/// - 原列表为空（上文不该出联想，如光标在词中间）就保持空。
pub fn rerank(
    hits: Vec<AssocHit>,
    next: &[(&str, f32)],
    max: usize,
    punct_may_lead: bool,
    allow: impl Fn(&str) -> bool,
) -> Vec<AssocHit> {
    if hits.is_empty() || next.is_empty() {
        return hits;
    }
    let mut mass: std::collections::HashMap<&str, f32> = std::collections::HashMap::new();
    for &(t, p) in next {
        for (i, _) in t.char_indices().skip(1) {
            *mass.entry(&t[..i]).or_default() += p;
        }
        *mass.entry(t).or_default() += p;
    }
    let mut scored: Vec<(f32, AssocHit)> = hits
        .into_iter()
        .enumerate()
        .map(|(r, h)| {
            let prior = 0.25 * 0.75f32.powi(r as i32);
            let m = mass.get(h.commit_text()).copied().unwrap_or(0.0);
            let bonus = if h.source == AssocSource::History {
                NN_HISTORY_BONUS
            } else {
                0.0
            };
            (m + NN_PRIOR_WEIGHT * prior + bonus, h)
        })
        .collect();
    for &(t, _) in next.iter().take(NN_UNION) {
        let ok = t.chars().all(is_han) || (t.chars().count() == 1 && PUNCT_UNION.contains(t));
        if t.is_empty() || !ok || scored.iter().any(|(_, h)| h.commit_text() == t) || !allow(t) {
            continue;
        }
        let m = mass.get(t).copied().unwrap_or(0.0);
        scored.push((
            m,
            AssocHit {
                text: t.to_string(),
                commit: None,
                source: AssocSource::Bigram,
                score: 0,
            },
        ));
    }
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    let is_punct = |h: &AssocHit| {
        PUNCT_UNION.contains(h.commit_text()) && h.commit_text().chars().count() == 1
    };
    if !punct_may_lead
        && scored.first().is_some_and(|(_, h)| is_punct(h))
        && let Some(w) = scored.iter().position(|(_, h)| !is_punct(h))
    {
        let word = scored.remove(w);
        scored.insert(0, word);
    }
    scored.into_iter().take(max).map(|(_, h)| h).collect()
}

/// 可从模型补进候选的标点（与离线评测一致）。
const PUNCT_UNION: &str = "，。？！、…：；";

/// 测试辅助（本 crate 与协调器的测试共用）：拼一个能解析、能推理的极小模型文件。
#[doc(hidden)]
pub mod testing {
    /// 拼一个极小的模型文件：d=4、2 头、1 层、最大长度 8；权重用确定的伪随机数。
    pub fn tiny_model(vocab: &[&str], seg: &[(&str, u32)], q8: bool) -> Vec<u8> {
        let (d, heads, max_len) = (4usize, 2usize, 8usize);
        let n = vocab.len();
        let (c1, c2) = (n - 2, n - 1);
        let mut b = b"WNLM".to_vec();
        for v in [
            2,
            u32::from(q8),
            d as u32,
            1,
            heads as u32,
            max_len as u32,
            n as u32,
            c1 as u32,
            c2 as u32,
        ] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        let mut seed = 7u32;
        let mut rnd = move || {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            ((seed >> 16) % 2000) as f32 / 1000.0 - 1.0
        };
        let mut tensor = |b: &mut Vec<u8>, r: usize, c: usize, ones: bool| {
            b.extend_from_slice(&(r as u32).to_le_bytes());
            b.extend_from_slice(&(c as u32).to_le_bytes());
            let vals: Vec<f32> = (0..r * c).map(|_| if ones { 1.0 } else { rnd() }).collect();
            if q8 && r > 1 {
                for row in vals.chunks(c) {
                    let m = row.iter().fold(1e-8f32, |a, v| a.max(v.abs())) / 127.0;
                    b.extend_from_slice(&m.to_le_bytes());
                }
                for row in vals.chunks(c) {
                    let m = row.iter().fold(1e-8f32, |a, v| a.max(v.abs())) / 127.0;
                    b.extend(row.iter().map(|v| (v / m).round() as i8 as u8));
                }
            } else {
                for v in vals {
                    b.extend_from_slice(&v.to_le_bytes());
                }
            }
        };
        tensor(&mut b, n, d, false); // emb
        tensor(&mut b, max_len, d, false); // pos
        for (r, c, ones) in [
            (1, d, true),
            (1, d, false),
            (3 * d, d, false),
            (1, 3 * d, false),
            (d, d, false),
            (1, d, false),
            (1, d, true),
            (1, d, false),
            (4 * d, d, false),
            (1, 4 * d, false),
            (d, 4 * d, false),
            (1, d, false),
        ] {
            tensor(&mut b, r, c, ones);
        }
        tensor(&mut b, 1, d, true); // norm
        tensor(&mut b, 1, d, false);
        tensor(&mut b, c1 + 2, d, false); // head
        tensor(&mut b, 2, d, false); // tail0
        tensor(&mut b, c2 - c1, 2, false);
        tensor(&mut b, 1, d, false); // tail1
        tensor(&mut b, n - c2, 1, false);
        for w in vocab {
            b.extend_from_slice(&(w.len() as u16).to_le_bytes());
            b.extend_from_slice(w.as_bytes());
        }
        let mut seg: Vec<(&str, u32)> = seg.to_vec();
        seg.sort();
        b.extend_from_slice(&(seg.len() as u32).to_le_bytes());
        for (w, f) in seg {
            b.push(w.len() as u8);
            b.extend_from_slice(w.as_bytes());
            b.extend_from_slice(&f.to_le_bytes());
        }
        b
    }
}

#[cfg(test)]
#[path = "nn_tests.rs"]
mod tests;
