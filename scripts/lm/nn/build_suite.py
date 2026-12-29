#!/usr/bin/env python3
"""多领域评测语料：各数据源 → corpora/sents/<领域>.txt（一行一句）+ 对话类 <领域>_conv.jsonl（多轮）。

清洗：繁转简、去网址 / @ / 话题 / [表情] / HTML / 零宽字符；按 。！？… 与换行断句（句末标点留在句里）；
句长 6–60 字、汉字占比 ≥ 0.6；按句去重；每个领域固定种子抽 --n 句。只供本地评测，不随包。
"""
import argparse, glob, html, json, os, random, re, sys
import pyarrow.parquet as pq
import opencc

ap = argparse.ArgumentParser()
ap.add_argument("--raw", default="corpora/raw")
ap.add_argument("--docs", default="../WindInputDocs/content")
ap.add_argument("--out", default="corpora/sents")
ap.add_argument("--n", type=int, default=2500)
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
    s = re.sub(r"(?<=[^\x00-\x7f])\s+|\s+(?=[^\x00-\x7f])", "", s)  # 汉字两侧的空白去掉，拉丁词间留一个
    return re.sub(r"\s+", " ", s).strip()


def sents_of(text):
    for p in SPLIT.split(clean(text)):
        p = p.strip(" 　-—~～·•*>|\"'")
        if 6 <= len(p) <= 60 and han_ratio(p) >= 0.6:
            yield p


def pq_col(name, col, limit=None):
    t = pq.read_table(os.path.join(a.raw, name), columns=[col])
    v = t.column(col).to_pylist()
    return v[:limit] if limit else v


def from_docs():
    out = []
    for f in glob.glob(os.path.join(a.docs, "**/*.md*"), recursive=True):
        s = open(f, encoding="utf-8").read()
        s = re.sub(r"^---.*?---", "", s, flags=re.S)
        s = re.sub(r"```.*?```", "\n", s, flags=re.S)
        s = re.sub(r"`[^`]*`|!\[[^\]]*\]\([^)]*\)|<[^>]+>|^\s*[|#>*-]+|\|", "\n", s, flags=re.M)
        s = re.sub(r"\[([^\]]*)\]\([^)]*\)", r"\1", s)
        s = s.replace("**", "").replace("__", "")
        out.append(s)
    return out


def parse_list(v):
    if isinstance(v, list):
        return v
    try:
        return json.loads(v)
    except Exception:
        import ast
        return ast.literal_eval(v)


# 领域 → (取文本的函数, 是否对话)
SOURCES = {
    "lccc": (lambda: [[clean(x) for x in json.loads(l)] for l in open(os.path.join(a.raw, "lccc.jsonl"), encoding="utf-8")], True),
    "naturalconv": (lambda: [[clean(x) for x in parse_list(c)] for c in pq_col("naturalconv.parquet", "content")], True),
    "weibo": (lambda: pq_col("weibo.parquet", "review"), False),
    "news": (lambda: pq_col("news.parquet", "text", 20000), False),
    "zhihu": (lambda: pq_col("zhihu.parquet", "RESPONSE", 20000), False),
    "wiki": (lambda: pq_col("wiki.parquet", "completion", 20000), False),
    "novel": (lambda: pq_col("novel.parquet", "text"), False),
    "shopping": (lambda: pq_col("shopping.parquet", "review"), False),
    "douban": (lambda: pq_col("douban.parquet", "Comment", 200000), False),
    "med": (lambda: pq_col("med.parquet", "anchor") + pq_col("med.parquet", "positive"), False),
    "law": (lambda: pq_col("law.parquet", "fact"), False),
    "docs": (from_docs, False),
}

for name, (fetch, conv) in SOURCES.items():
    if a.only and name not in a.only.split(","):
        continue
    raw = fetch()
    if conv:
        convs = [[t for t in c if t] for c in raw]
        convs = [c for c in convs if len(c) >= 2]
        texts = [t for c in convs for t in c]
        with open(os.path.join(a.out, f"{name}_conv.jsonl"), "w", encoding="utf-8") as f:
            for c in random.Random(11).sample(convs, min(len(convs), 3000)):
                f.write(json.dumps(c, ensure_ascii=False) + "\n")
    else:
        texts = raw
    seen, pool = set(), []
    for t in texts:
        for s in (sents_of(t) if not conv else ([clean(t)] if 4 <= len(clean(t)) <= 60 and han_ratio(clean(t)) >= 0.6 else [])):
            if s not in seen:
                seen.add(s)
                pool.append(s)
    pick = random.Random(20261224).sample(pool, min(a.n, len(pool)))
    with open(os.path.join(a.out, f"{name}.txt"), "w", encoding="utf-8") as f:
        f.writelines(s + "\n" for s in pick)
    print(f"{name}: 候选 {len(pool)} 句，抽 {len(pick)}", file=sys.stderr)
