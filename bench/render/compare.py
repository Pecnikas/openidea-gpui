#!/usr/bin/env python3
"""Change of a metric between two variants, paired by round: compare.py OUT BASE:VARIANT,... [METRIC] [--size] [--cores]
Prints the median of the per-round changes, their range and in how many rounds the variant was lower."""
import argparse, json, statistics

p = argparse.ArgumentParser()
p.add_argument("out")
p.add_argument("pairs")
p.add_argument("metric", nargs="?", default="cpu_ms", help="names joined with + are added; NAME/frames divides")
p.add_argument("--size", default="1920x1080")
p.add_argument("--cores", type=int, default=4)
a = p.parse_args()
rows = [r for r in map(json.loads, open(a.out)) if r["size"] == a.size and r["cores"] == a.cores]
for r in rows:
    r["cpu_other_ms"] = r["cpu_ms"] - r["cpu_main_ms"] - r["cpu_llvmpipe_ms"]  # see tables.py
top, _, bottom = a.metric.partition("/")
value = {(r["variant"], r["scenario"], r["rep"]): sum(r[k] for k in top.split("+")) / (r[bottom] if bottom else 1) for r in rows}
scenarios = list(dict.fromkeys(r["scenario"] for r in rows))
pairs = [x.split(":") for x in a.pairs.split(",")]
print(f"{a.metric}, {a.size}, {a.cores} cores: change per round, median (min to max), rounds lower\n")
print("| scenario | " + " | ".join(f"{v} vs {b}" for b, v in pairs) + " |\n|---|" + "---|" * len(pairs))
for s in scenarios:
    cells = []
    for b, v in pairs:
        d = [(value[v, s, r] / value[b, s, r] - 1) * 100 for r in range(99) if (v, s, r) in value and (b, s, r) in value]
        cells.append(f"{statistics.median(d):+.1f}% ({min(d):+.1f} to {max(d):+.1f}) {sum(x < 0 for x in d)}/{len(d)}" if d else "-")
    print(f"| {s} | " + " | ".join(cells) + " |")
