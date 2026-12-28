#!/usr/bin/env python3
"""Medians and spread of matrix results: tables.py OUT [METRIC,...] [--size 1920x1080] [--cores 4] [--markdown]"""
import argparse, json, statistics

p = argparse.ArgumentParser()
p.add_argument("out")
p.add_argument("metrics", nargs="?", default="cpu_ms,cpu_main_ms,cpu_llvmpipe_ms,xvfb_ms,frames,gap_p50_ms,gap_p95_ms")
p.add_argument("--size", default="1920x1080")
p.add_argument("--cores", type=int, default=4)
p.add_argument("--variants")
a = p.parse_args()
rows = [json.loads(l) for l in open(a.out)]
for r in rows:  # by difference from the process clock: the per-thread counters miss threads that ended during the run
    r["cpu_other_ms"] = round(r["cpu_ms"] - r["cpu_main_ms"] - r["cpu_llvmpipe_ms"], 2)
rows = [r for r in rows if r["size"] == a.size and r["cores"] == a.cores]
bad = [r for r in rows if not r["settled"]]
print(f"{a.size}, {a.cores} cores: {len(rows)} results, {len(bad)} not settled before the start")
variants = a.variants.split(",") if a.variants else list(dict.fromkeys(r["variant"] for r in rows))
scenarios = list(dict.fromkeys(r["scenario"] for r in rows))


def get(r, metric):
    for key in metric.split("."):
        r = r.get(key) if isinstance(r, dict) else None
    return r


for metric in a.metrics.split(","):
    print(f"\n**{metric}** median (min-max)\n\n| scenario | " + " | ".join(variants) + " |\n|---|" + "---|" * len(variants))
    for s in scenarios:
        cells = []
        for v in variants:
            values = [x for r in rows if r["variant"] == v and r["scenario"] == s and (x := get(r, metric)) is not None]
            cells.append(f"{statistics.median(values):.6g} ({min(values):.6g}-{max(values):.6g}) n={len(values)}" if values else "-")
        print(f"| {s} | " + " | ".join(cells) + " |")
