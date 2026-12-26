#!/usr/bin/env python3
"""一行一句 → 三类联想评测事件（每领域每类最多 --max 条，固定种子抽样）。

- word：`前文\t上屏\t后文`，jieba（自带词典，不用输入法词库，免得切词口径偏向我们的表）切词，一次上屏一个词；
- char：同上，一次上屏一个字（逐字打的形码用户）；
- midword：光标落在一个多字词中间（`前\t后\t-`），量「词中不出」拦得住多少；
- cursor：光标编辑——句子 = A + X + B，用户打成了 A + B，把光标挪回缺口处想补 X：
  `A\tB\tX`。X 取句中一个词（汉字词或句读标点），A 至少 2 字、B 至少 1 字。
  命中判据（评测端）：候选是 X+B 的开头且不是 B 的开头（给出光标后已有的东西不算）。
后文只取 8 字（与 assoc_eval_prep.py 一致）。
"""
import argparse, glob, os, random, re
import jieba

HAN = re.compile(r"^[一-鿿]+$")
PUNCT = set("，。！？、；：…")
ap = argparse.ArgumentParser()
ap.add_argument("--sents", default="corpora/sents")
ap.add_argument("--out", default="corpora/events")
ap.add_argument("--max", type=int, default=8000)
a = ap.parse_args()
os.makedirs(a.out, exist_ok=True)
jieba.setLogLevel(60)

for path in sorted(glob.glob(os.path.join(a.sents, "*.txt"))):
    name = os.path.basename(path)[:-4]
    rng = random.Random(20261224)
    word, char, cursor, midword = [], [], [], []
    lines = open(path, encoding="utf-8").read().split("\n")
    per = min(3, max(1, -(-2400 // max(len(lines), 1))))  # 句子少的领域每句多挖几个缺口，凑够样本
    for s in lines:
        s = re.sub(r"\s+", "", s)
        if not s:
            continue
        toks = jieba.lcut(s)
        pos = 0
        for t in toks:
            st, pos = pos, pos + len(t)
            rest = s[pos : pos + 8]
            if HAN.match(t) and rest:
                word.append((s[:st], t, rest))
        for i, c in enumerate(s):
            if "一" <= c <= "鿿" and i + 1 < len(s):
                char.append((s[:i], c, s[i + 1 : i + 9]))
        pos, slots = 0, []
        for t in toks:
            st, pos = pos, pos + len(t)
            if (HAN.match(t) or t in PUNCT) and st >= 2 and pos < len(s):
                slots.append((st, pos))
        for st, en in rng.sample(slots, min(per, len(slots))):
            cursor.append((s[:st], s[en : en + 8], s[st:en]))
        pos, inner = 0, []
        for t in toks:
            st, pos = pos, pos + len(t)
            if HAN.match(t) and len(t) >= 2:
                inner += [st + k for k in range(1, len(t))]
        for k in rng.sample(inner, min(per, len(inner))):
            midword.append((s[:k], s[k : k + 8], "-"))
    for kind, rows in (("word", word), ("char", char), ("cursor", cursor), ("midword", midword)):
        if len(rows) > a.max:
            rows = rng.sample(rows, a.max)
        with open(os.path.join(a.out, f"{name}_{kind}.tsv"), "w", encoding="utf-8") as f:
            f.writelines("\t".join(r) + "\n" for r in rows)
    print(name, len(word), len(char), len(cursor))
