"""联想小模型离线工具的公共部分：切词（与核心 `wind-assoc/src/nn.rs` 的 `NnModel::tokenize` 同口径）
与模型结构（与 `NnModel` 的推理同构）。只在离线训练 / 导出里用，不随包。

记号：输入法词库切出的汉字词、句读（，。！？、；：…～）、emoji 各是一个记号；其余字符是断点 BREAK
（连着的只记一个）。半角句读先转全角，「……」「。。。」并成「…」。
"""
import math, os, random, re, sys, tempfile

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from corpus_segment import _read_dict  # noqa: E402,F401

PAD, BOS, EOS, BRK, UNK = range(5)
SPECIAL = ["<pad>", "<bos>", "<eos>", "<brk>", "<unk>"]
MAX_LEN = 64
# 分层 softmax 的簇界：核心 v2 格式只认两段尾簇
CUTOFFS = [4000, 12000]

PUNCT = set("，。！？、；：…～")
NORM = str.maketrans({"?": "？", "!": "！", ",": "，", ";": "；", ":": "：", "~": "～"})
EMOJI = re.compile(
    "(?:[\U0001F000-\U0001FAFF☀-➿⬀-⯿←-⇿〰〽㊗㊙]"
    "[️\U0001F3FB-\U0001F3FF]?(?:‍[\U0001F000-\U0001FAFF☀-➿][️]?)*)"
)
BREAK = "|"


def _han(s):
    return bool(s) and all("一" <= c <= "鿿" for c in s)


def load_dicts(dicts):
    """rime 词库 → {纯汉字词: 最大词频}。"""
    vocab = {}
    for d in dicts:
        for w, wt in _read_dict(d).items():
            if _han(w) and vocab.get(w, -1) < wt:
                vocab[w] = wt
    return vocab


def load_cut(dicts):
    """jieba 无 HMM 切词，词典换成输入法词库。返回 (cut, {词: 词频})。"""
    import jieba

    vocab = load_dicts(dicts)
    with tempfile.NamedTemporaryFile("w", suffix=".txt", delete=False, encoding="utf-8") as f:
        for w, wt in vocab.items():
            f.write(f"{w} {max(wt, 1)}\n")
    jieba.setLogLevel(60)
    tk = jieba.Tokenizer(dictionary=f.name)
    tk.initialize()
    os.unlink(f.name)
    return (lambda s: tk.cut(s, HMM=False)), vocab


def tokens(line, cut):
    """一句 → 记号序列；断点是 BREAK。"""
    out = []
    line = line.translate(NORM).replace("……", "…").replace("。。。", "…")
    pos = 0
    for m in EMOJI.finditer(line):
        out += _plain(line[pos : m.start()], cut) + [m.group()]
        pos = m.end()
    out += _plain(line[pos:], cut)
    return out


def _plain(s, cut):
    out = []
    for t in cut(s):
        if _han(t) or t in PUNCT:
            out.append(t)
        elif not out or out[-1] != BREAK:
            out.append(BREAK)
    return out


def split_compound(toks, words, rng):
    """组合词条 50% 随机拆成「前缀词 + 余下」（两半都在词典里），否则模型学不到「我们 → 都」。"""
    out = []
    for t in toks:
        if _han(t) and len(t) >= 2 and rng.random() < 0.5:
            cuts = [j for j in range(1, len(t)) if t[:j] in words and t[j:] in words]
            if cuts:
                j = rng.choice(cuts)
                out += [t[:j], t[j:]]
                continue
        out.append(t)
    return out


def build(vocab, d, layers, heads, max_len=MAX_LEN):
    """词级 Transformer（pre-norm、因果），输出层是分层 softmax。"""
    import torch
    from torch import nn

    class LM(nn.Module):
        def __init__(self):
            super().__init__()
            self.emb = nn.Embedding(vocab, d, padding_idx=PAD)
            self.pos = nn.Embedding(max_len, d)
            layer = nn.TransformerEncoderLayer(d, heads, d * 4, 0.1, batch_first=True, norm_first=True)
            self.enc = nn.TransformerEncoder(layer, layers, enable_nested_tensor=False)
            self.norm = nn.LayerNorm(d)
            nn.init.normal_(self.emb.weight, std=d**-0.5)
            self.out = nn.AdaptiveLogSoftmaxWithLoss(d, vocab, CUTOFFS, div_value=2.0)

        def forward(self, x):
            n = x.shape[1]
            h = self.emb(x) * math.sqrt(d) + self.pos(torch.arange(n, device=x.device))
            mask = torch.triu(torch.full((n, n), float("-inf"), device=x.device), 1)
            pad = torch.zeros(x.shape, dtype=torch.float, device=x.device).masked_fill(x == PAD, float("-inf"))
            return self.norm(self.enc(h, mask=mask, src_key_padding_mask=pad))

    return LM()
