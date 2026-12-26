#!/usr/bin/env bash
# 真实读端（可带小模型）跑多领域联想评测：word / char / cursor 三类事件，分领域并行，最后出分组宏平均。
#
#   scripts/lm/nn/eval_rust.sh 事件目录 输出目录 [assoc_nn.bin]
#
# 事件目录是 make_events.py 的产物（<领域>_word.tsv / _char.tsv / _cursor.tsv / _midword.tsv）。
# 先编好集成测试：cargo test --release -p wind-coordinator --test it --no-run（CARGO_TARGET_DIR 与这里一致）。
# 「无同源」组是训练语料里没有同源数据的领域，是诚实的数字；其余领域训练时见过同源语料，偏乐观。
set -u
EV=$(realpath "$1")
OUT=$(realpath -m "$2"); mkdir -p "$OUT"
NN=${3:+$(realpath "$3")}
ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
TARGET=${CARGO_TARGET_DIR:-$ROOT/wind_input/target}
BIN=$(ls -t "$TARGET"/release/build/wind-coordinator/*/out/it-* 2>/dev/null | grep -v '\.d$' | head -1)
[ -n "$BIN" ] || { echo "找不到 it 测试二进制，先 cargo test --release -p wind-coordinator --test it --no-run" >&2; exit 1; }
cd "$ROOT/wind_input/crates/wind-coordinator"
for d in $(ls "$EV"/*_word.tsv | xargs -n1 basename | sed 's/_word.tsv//'); do
  ( WIND_ASSOC_NN=$NN WIND_ASSOC_NEXT_EVAL=$EV/${d}_word.tsv,$EV/${d}_char.tsv "$BIN" assoc_eval::assoc_next_eval --ignored --nocapture 2>&1 | grep -E '\.tsv	带' > "$OUT/$d.next"
    WIND_ASSOC_NN=$NN WIND_ASSOC_CURSOR_EVAL=$EV/${d}_cursor.tsv,$EV/${d}_midword.tsv "$BIN" assoc_eval::assoc_cursor_eval --ignored --nocapture 2>&1 | grep -E '\.tsv	完整' > "$OUT/$d.cursor" ) &
done
wait
python3 - "$OUT" <<'PY'
import sys, glob
out = sys.argv[1]
unseen = {'afqmc', 'docs', 'hotel', 'lccc', 'sms', 'subs', 'tatoeba', 'waimai', 'xhj'}
rows = {}
for f in glob.glob(out + '/*.next') + glob.glob(out + '/*.cursor'):
    for l in open(f):
        c = l.rstrip('\n').split('\t')
        dom, kind = c[0][:-4].rsplit('_', 1)
        rows[(dom, kind)] = (float(c[3].rstrip('%')), float(c[4].rstrip('%')), c[-1] if kind == 'midword' else '')
for kind in ('word', 'char', 'cursor'):
    for grp, sel in (('无同源', lambda d: d in unseen), ('全部', lambda d: True)):
        v = [x for (d, k), x in rows.items() if k == kind and sel(d)]
        if v:
            print(f'{kind}\t{grp}\tTop1 {sum(x[0] for x in v)/len(v):.1f}%\tTop3 {sum(x[1] for x in v)/len(v):.1f}%\t({len(v)} 领域)')
mw = [float(x[2].rstrip('%')) for (d, k), x in rows.items() if k == 'midword']
if mw:
    print(f'词中拦下\t{sum(mw)/len(mw):.1f}%')
PY
