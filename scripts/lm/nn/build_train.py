#!/usr/bin/env python3
"""多领域训练语料：corpora/raw 各源 → data/mixed/<源>.jsonl（一行一篇：{"src", "lines": [句…]}）。

与评测集隔离：任何一篇只要含评测集（corpora/sents）里的一句，整篇丢掉。各源按 --cap 字数封顶，
免得新闻、维基这种大源淹没小源。清洗与断句同 build_suite.py。只在本地训练用，不随包。
"""
import argparse, glob, html, json, os, random, re, sys
import pyarrow.parquet as pq
import opencc

ap = argparse.ArgumentParser()
ap.add_argument("--raw", default="corpora/raw")
ap.add_argument("--sents", default="corpora/sents")
ap.add_argument("--out", default="data/mixed")
ap.add_argument("--cap", type=float, default=30e6, help="每个源最多多少字")
ap.add_argument("--only")
a = ap.parse_args()
os.makedirs(a.out, exist_ok=True)
t2s = opencc.OpenCC("t2s")

URL = re.compile(r"https?://\S+|www\.\S+")
NOISE = re.compile(r"@\S+?(?=[\s:：，,]|$)|#[^#]{1,30}#|\[[^\[\]]{1,8}\]|<[^>]+>|回复@?\S*?:|//")
SPLIT = re.compile(r"(?<=[。！？!?…])(?![。！？!?…”』」）)])|\n+")


def han_ratio(s):
    return sum("一" <= c <= "鿿" for c in s) / max(len(s), 1)


def clean(s):
    s = html.unescape(str(s or "")).replace("\ufeff", "").replace("\u3000", " ")
    s = re.sub(r"[\u200b-\u200f\u2028\u2029]", "", s)
    s = URL.sub(" ", s)
    s = NOISE.sub(" ", s)
    s = t2s.convert(s)
    s = re.sub(r"(?<=[^\x00-\x7f])\s+|\s+(?=[^\x00-\x7f])", "", s)
    return re.sub(r"\s+", " ", s).strip()


def sents_of(text):
    for p in SPLIT.split(clean(text)):
        p = p.strip(" 　-—~～·•*>|\"'")
        if 4 <= len(p) <= 120 and han_ratio(p) >= 0.5:
            yield p


def parse_list(v):
    if isinstance(v, list):
        return v
    try:
        return json.loads(v)
    except Exception:
        import ast
        return ast.literal_eval(v)


def col(name, c):
    return pq.read_table(os.path.join(a.raw, name), columns=[c]).column(c).to_pylist()


banned = set()
for f in glob.glob(os.path.join(a.sents, "*.txt")):
    banned.update(l.strip() for l in open(f, encoding="utf-8") if l.strip())
for f in glob.glob(os.path.join(a.sents, "*_conv.jsonl")):
    for l in open(f, encoding="utf-8"):
        banned.update(t.strip() for t in json.loads(l))
print(f"评测句 {len(banned)} 条", file=sys.stderr)

# 源 → 一篇一篇的原文（对话类一篇 = 一段对话的各轮）
SOURCES = {
    "news": lambda: col("news.parquet", "text"),
    "wiki": lambda: col("wiki.parquet", "completion"),
    "zhihu": lambda: col("zhihu.parquet", "RESPONSE"),
    "novel": lambda: col("novel.parquet", "text"),
    "douban": lambda: col("douban.parquet", "Comment"),
    "law": lambda: col("law.parquet", "fact"),
    "med": lambda: col("med.parquet", "anchor") + col("med.parquet", "positive"),
    "weibo": lambda: col("weibo.parquet", "review"),
    "shopping": lambda: col("shopping.parquet", "review"),
    "naturalconv": lambda: [parse_list(c) for c in col("naturalconv.parquet", "content")],
}

for name, fetch in SOURCES.items():
    if a.only and name not in a.only.split(","):
        continue
    docs = fetch()
    random.Random(7).shuffle(docs)
    total = kept = dropped = 0
    with open(os.path.join(a.out, f"{name}.jsonl"), "w", encoding="utf-8") as f:
        for d in docs:
            if isinstance(d, list):  # 对话：每轮一句
                lines = [c for c in (clean(t) for t in d) if 2 <= len(c) <= 120 and han_ratio(c) >= 0.5]
            else:
                lines = list(sents_of(d))
            if not lines:
                continue
            if any(s in banned for s in lines):
                dropped += 1
                continue
            f.write(json.dumps({"src": name, "lines": lines}, ensure_ascii=False) + "\n")
            kept += 1
            total += sum(map(len, lines))
            if total >= a.cap:
                break
    print(f"{name}: {kept} 篇 {total / 1e6:.1f}M 字，因含评测句丢 {dropped} 篇", file=sys.stderr)
