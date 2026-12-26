#!/usr/bin/env python3
"""检查点 → 核心读的单文件 `assoc_nn.bin`（v2），可顺带出 PyTorch 参考答案供核心核对。

    export_nn.py --ckpt runs/m.pt --vocab work/mx/vocab.json --out assoc_nn.bin --int8 \
        --dict base.dict.yaml --dict 8105.dict.yaml [--ref ref.json --ref-from corpora/events]

格式（小端）：b"WNLM" u32 版本=2、u32 量化（0=f32，1=int8 按行）、u32 d / layers / heads / max_len /
vocab / c1 / c2；然后按固定顺序逐个张量 `[u32 行][u32 列]` + 数据（int8 时先 f32 行缩放 × 行，再
i8 × 行 × 列；LayerNorm、偏置等一维张量恒为 f32，行 = 1）；再是词表（u16 长度 + UTF-8，按 id 顺序）；
最后是切词词典（u32 条数，每条 u8 长度 + UTF-8 + u32 词频，按字节序），与训练时喂给 jieba 的完全
一致。读端见 `wind-assoc/src/nn.rs`。

`--dict` 必须与 prep_mixed.py 用的同一份；参考答案（前文的切词结果 + 前 10 个记号）给
`WIND_ASSOC_NN_REF=assoc_nn.bin,ref.json cargo test -p wind-assoc nn::tests::matches_pytorch -- --ignored`。
"""
import argparse, glob, json, os, random, struct, sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import torch  # noqa: E402
import common as P  # noqa: E402

ap = argparse.ArgumentParser()
ap.add_argument("--ckpt", required=True)
ap.add_argument("--vocab", required=True)
ap.add_argument("--out", required=True)
ap.add_argument("--int8", action="store_true")
ap.add_argument("--dict", action="append", required=True)
ap.add_argument("--ref")
ap.add_argument("--ref-from", help="评测事件目录（*_word.tsv / *_cursor.tsv），从中抽参考前文")
a = ap.parse_args()

st = torch.load(a.ckpt, map_location="cpu")
d, L, H, max_len = st["cfg"][:4]
itos = json.load(open(a.vocab, encoding="utf-8"))
m = P.build(len(itos), d, L, H, max_len)
m.load_state_dict(st["model"])
m.eval()
sd = m.state_dict()
names = ["emb.weight", "pos.weight"]
for i in range(L):
    p = f"enc.layers.{i}."
    names += [p + n for n in ["norm1.weight", "norm1.bias", "self_attn.in_proj_weight", "self_attn.in_proj_bias",
                              "self_attn.out_proj.weight", "self_attn.out_proj.bias", "norm2.weight", "norm2.bias",
                              "linear1.weight", "linear1.bias", "linear2.weight", "linear2.bias"]]
names += ["norm.weight", "norm.bias", "out.head.weight", "out.tail.0.0.weight", "out.tail.0.1.weight",
          "out.tail.1.0.weight", "out.tail.1.1.weight"]
assert set(names) == set(sd), set(sd) ^ set(names)
cut = m.out.cutoffs
with open(a.out, "wb") as f:
    f.write(b"WNLM" + struct.pack("<9I", 2, int(a.int8), d, L, H, max_len, len(itos), cut[0], cut[1]))
    for n in names:
        t = sd[n].float()
        if t.dim() == 1:
            t = t[None]
        r, c = t.shape
        f.write(struct.pack("<II", r, c))
        if a.int8 and t.shape[0] > 1:
            sc = t.abs().amax(1).clamp(min=1e-8) / 127
            q = (t / sc[:, None]).round().clamp(-127, 127).to(torch.int8)
            f.write(sc.numpy().astype("<f4").tobytes())
            f.write(q.numpy().tobytes())
        else:
            f.write(t.numpy().astype("<f4").tobytes())
    for w in itos:
        b = w.encode("utf-8")
        f.write(struct.pack("<H", len(b)) + b)
    seg = P.load_dicts(a.dict)
    f.write(struct.pack("<I", len(seg)))
    for w, wt in sorted(seg.items()):
        b = w.encode("utf-8")
        f.write(struct.pack("<B", len(b)) + b + struct.pack("<I", max(int(wt), 1)))
print(a.out, f"{os.path.getsize(a.out) / 1e6:.1f} MB")

if a.ref:
    cutf, _ = P.load_cut(a.dict)
    stoi = {w: i for i, w in enumerate(itos)}
    rng = random.Random(9)
    texts = []
    for fp in sorted(glob.glob(a.ref_from + "/*_word.tsv")) + sorted(glob.glob(a.ref_from + "/*_cursor.tsv")):
        rows = [l.rstrip("\n").split("\t") for l in open(fp, encoding="utf-8")]
        for r in rng.sample(rows, 20):
            texts.append(r[0] + r[1] if fp.endswith("_word.tsv") else r[0])
    texts += ["我们今天", "你好，", "OK我知道了", "嗯嗯😂", "2024年3月", "……然后呢"]
    out = []
    for t in texts:
        toks = [P.BRK if x == P.BREAK else stoi.get(x, P.UNK) for x in P.tokens(t, cutf)]
        seq = ([P.BOS] + toks)[-(max_len - 1):]
        with torch.no_grad():
            h = m(torch.tensor([seq]))[0, -1]
            lp = m.out.log_prob(h[None])[0]
        lp[: len(P.SPECIAL)] = float("-inf")
        v, k = lp.topk(10)
        out.append({"text": t, "seq": seq, "top": k.tolist(), "lp": v.tolist()})
    json.dump(out, open(a.ref, "w"), ensure_ascii=False)
