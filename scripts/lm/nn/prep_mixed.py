#!/usr/bin/env python3
"""多领域训练语料 → 记号片段（numpy 扁平存储），供 train_mixed.py 训练。

    prep_mixed.py --src data/mixed/*.jsonl --out work/mx --vocab 80000 --dict base.dict.yaml --dict 8105.dict.yaml

切词见 common.py（输入法词库 + jieba 无 HMM；组合词 50% 随机拆成「前缀词 + 余下」）。同一个文件给两次
等于把这个源加倍（口语小源用得上：书面大源多了会把它们淹没）。
一篇文档（或一段聊天）的句子首尾相接，按句子边界打包成不超过 --max-len 的片段，每段以 BOS 开头：
模型既见过句首短前文，也见过跨句的长前文（输入法拿得到光标前几十个字）。留 --heldout 比例的文档做验证。
输出：vocab.json、train.npy / train_off.npy、val.npy / val_off.npy（片段 i = arr[off[i]:off[i+1]]）。
"""
import argparse, json, os, random, sys
from collections import Counter
from multiprocessing import Pool

import numpy as np

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import BOS, BRK, BREAK, CUTOFFS, SPECIAL, UNK  # noqa: E402

_cut = _words = None


def _init(dicts):
    global _cut, _words
    import common as P

    _cut, _words = P.load_cut(dicts)


def _tok_docs(args):
    """一批文档 → [(源, [[记号…] 每句])]"""
    import common as P

    docs, seed = args
    rng = random.Random(seed)
    out = []
    for src, lines in docs:
        sents = []
        for line in lines:
            t = P.split_compound(P.tokens(line, _cut), _words, rng)
            while t and t[0] == BREAK:
                t = t[1:]
            if t:
                sents.append(t)
        if sents:
            out.append((src, sents))
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--src", nargs="+", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--vocab", type=int, default=80000)
    ap.add_argument("--max-len", type=int, default=64)
    ap.add_argument("--heldout", type=float, default=0.005)
    ap.add_argument("--procs", type=int, default=48)
    ap.add_argument("--dict", action="append", required=True, help="切词词库（rime dict.yaml，可多次）")
    a = ap.parse_args()
    if a.vocab <= CUTOFFS[-1]:
        ap.error(f"--vocab 须大于分层 softmax 的末个簇界 {CUTOFFS[-1]}")
    dicts = a.dict
    os.makedirs(a.out, exist_ok=True)

    docs = []
    for f in a.src:
        src = os.path.basename(f).split(".")[0]
        for l in open(f, encoding="utf-8"):
            d = json.loads(l)
            docs.append((d.get("src", src), d["lines"]))
    print(f"{len(docs)} 篇", flush=True)
    batches = [(docs[i : i + 500], i) for i in range(0, len(docs), 500)]
    with Pool(a.procs, initializer=_init, initargs=(dicts,)) as pool:
        tok = [d for part in pool.imap(_tok_docs, batches, chunksize=4) for d in part]
    del docs
    count = Counter()
    per_src = Counter()
    for src, sents in tok:
        for s in sents:
            count.update(s)
            per_src[src] += len(s)
    count.pop(BREAK, None)
    total = sum(count.values())
    # 不同词表大小的未登录率，挑词表用
    ranked = [n for _, n in count.most_common()]
    for v in (40000, 60000, 80000, 100000, 120000):
        print(f"  词表 {v // 1000}k：未登录 {1 - sum(ranked[: v - len(SPECIAL)]) / total:.2%}", flush=True)
    itos = SPECIAL + [w for w, _ in count.most_common(a.vocab - len(SPECIAL))]
    stoi = {w: i for i, w in enumerate(itos)}
    stoi[BREAK] = BRK
    json.dump(itos, open(os.path.join(a.out, "vocab.json"), "w", encoding="utf-8"), ensure_ascii=False)
    covered = sum(count[w] for w in itos[len(SPECIAL):])
    print(f"记号 {total}，词表 {len(itos)}，未登录 {1 - covered / total:.2%}", flush=True)
    for s, n in per_src.most_common():
        print(f"  {s:<12}{n / 1e6:.1f}M 记号", flush=True)

    rng = random.Random(3)
    out = {"train": ([], [0]), "val": ([], [0])}
    for src, sents in tok:
        split = "val" if rng.random() < a.heldout else "train"
        arr, off = out[split]
        seg = [BOS]
        for s in sents:
            ids = [stoi.get(t, UNK) for t in s][: a.max_len - 1]
            if len(seg) + len(ids) > a.max_len and len(seg) > 1:
                arr.extend(seg)
                off.append(len(arr))
                seg = [BOS]
            seg += ids
        if len(seg) > 1:
            arr.extend(seg)
            off.append(len(arr))
    for split, (arr, off) in out.items():
        np.save(os.path.join(a.out, f"{split}.npy"), np.asarray(arr, dtype=np.int32))
        np.save(os.path.join(a.out, f"{split}_off.npy"), np.asarray(off, dtype=np.int64))
        print(f"{split}: {len(off) - 1} 段 {len(arr)} 记号", flush=True)


if __name__ == "__main__":
    main()
