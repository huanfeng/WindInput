#!/usr/bin/env python3
"""在 prep_mixed.py 的片段上训词级小 Transformer（结构见 common.build；检查点里 cfg = [d, layers, heads, max_len]）。

    train_mixed.py --work work/mx --model runs/m.pt --dim 256 --layers 6 --heads 4 --epochs 3 --device cuda

可重入：检查点在就接着训。每 --save 步存一次并在验证集上算困惑度。
"""
import argparse, json, math, os, sys, time

import numpy as np

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
PAD = 0


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--work", required=True)
    ap.add_argument("--model", required=True)
    ap.add_argument("--dim", type=int, default=192)
    ap.add_argument("--layers", type=int, default=3)
    ap.add_argument("--heads", type=int, default=4)
    ap.add_argument("--max-len", type=int, default=64)
    ap.add_argument("--batch-tokens", type=int, default=8192)
    ap.add_argument("--epochs", type=float, default=1.0)
    ap.add_argument("--lr", type=float, default=1e-3)
    ap.add_argument("--threads", type=int, default=24)
    ap.add_argument("--log", type=int, default=100)
    ap.add_argument("--save", type=int, default=1000)
    ap.add_argument("--device", default="cpu", help="cuda：GPU 训练（bf16 自动混合精度）")
    a = ap.parse_args()

    import torch
    import common as P

    torch.manual_seed(1)
    torch.set_num_threads(a.threads)
    itos = json.load(open(os.path.join(a.work, "vocab.json"), encoding="utf-8"))
    arr = np.load(os.path.join(a.work, "train.npy"))
    off = np.load(os.path.join(a.work, "train_off.npy"))
    varr = np.load(os.path.join(a.work, "val.npy"))
    voff = np.load(os.path.join(a.work, "val_off.npy"))
    nseg = len(off) - 1
    lens = off[1:] - off[:-1]
    avg = float(lens.mean())
    batch = max(16, int(a.batch_tokens / avg))
    per_epoch = math.ceil(nseg / batch)
    total = int(per_epoch * a.epochs)
    dev = torch.device(a.device)
    model = P.build(len(itos), a.dim, a.layers, a.heads, a.max_len).to(dev)
    amp = torch.autocast("cuda", dtype=torch.bfloat16, enabled=dev.type == "cuda")
    opt = torch.optim.AdamW(model.parameters(), lr=a.lr, weight_decay=0.01)
    step = 0
    if os.path.exists(a.model):
        st = torch.load(a.model, map_location=dev)
        model.load_state_dict(st["model"])
        opt.load_state_dict(st["opt"])
        step = st["step"]
    print(f"{nseg} 段 {len(arr)} 记号（均长 {avg:.1f}），批 {batch} 段，每轮 {per_epoch} 步，共 {total}，"
          f"参数 {sum(p.numel() for p in model.parameters()) / 1e6:.1f}M，从 {step} 接着", flush=True)

    def seg(a_, o_, i):
        return a_[o_[i] : o_[i + 1]].tolist()

    def bat(idx, a_=arr, o_=off):
        s = [seg(a_, o_, i) for i in idx]
        n = max(map(len, s))
        return torch.tensor([x + [PAD] * (n - len(x)) for x in s]).to(dev, non_blocking=True)

    def loss_of(x):
        with amp:
            h, y = model(x[:, :-1]), x[:, 1:]
            keep = y != PAD
            return model.out(h[keep].float(), y[keep]).loss

    vidx = list(range(min(4000, len(voff) - 1)))

    def validate():
        model.eval()
        tot = n = 0.0
        with torch.no_grad():
            for i in range(0, len(vidx), 500):
                x = bat(vidx[i : i + 500], varr, voff)
                k = int((x[:, 1:] != PAD).sum())
                tot += loss_of(x).item() * k
                n += k
        model.train()
        return tot / n

    def save():
        torch.save({"model": {k: v.cpu() for k, v in model.state_dict().items()}, "opt": opt.state_dict(), "step": step,
                    "cfg": [a.dim, a.layers, a.heads, a.max_len], "mode": "mixed"}, a.model + ".tmp")
        os.replace(a.model + ".tmp", a.model)

    t0 = time.time()
    s0 = step
    model.train()
    while step < total:
        ep = step // per_epoch
        rng = np.random.default_rng(100 + ep)
        order = rng.permutation(nseg)
        # 长度相近的放一批，少算补位
        pools = [order[i : i + batch * 50] for i in range(0, nseg, batch * 50)]
        bs = []
        for p in pools:
            p = p[np.argsort(lens[p], kind="stable")]
            bs += [p[i : i + batch] for i in range(0, len(p), batch)]
        bo = np.random.default_rng(200 + ep).permutation(len(bs))
        bs = [bs[i] for i in bo]
        for b in bs[step - ep * per_epoch :]:
            if step >= total:
                break
            for g in opt.param_groups:
                g["lr"] = a.lr * min(1.0, (step + 1) / 1000) * 0.5 * (1 + math.cos(math.pi * step / total))
            loss = loss_of(bat(b))
            opt.zero_grad()
            loss.backward()
            torch.nn.utils.clip_grad_norm_(model.parameters(), 1.0)
            opt.step()
            step += 1
            if step % a.log == 0:
                el = time.time() - t0
                eta = el / (step - s0) * (total - step) / 3600
                print(f"步 {step}/{total} 损失 {loss.item():.3f} {el / 60:.1f} 分，剩约 {eta:.1f} 时", flush=True)
            if step % a.save == 0:
                save()
                v = validate()
                print(f"[存] 步 {step} 验证困惑度 {math.exp(v):.1f}", flush=True)
    save()
    v = validate()
    print(f"训完，验证困惑度 {math.exp(v):.1f}", flush=True)


if __name__ == "__main__":
    main()
