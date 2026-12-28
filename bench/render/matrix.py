#!/usr/bin/env python3
"""Runs the timing matrix in interleaved order and appends to OUT. Runs already in OUT are skipped, so it can be
stopped and started again. matrix.py OUT [REPS] [SIZE/CORES,...]"""
import json, pathlib, subprocess, sys, time

out, reps = pathlib.Path(sys.argv[1]), int(sys.argv[2]) if len(sys.argv) > 2 else 5
HERE = pathlib.Path(__file__).resolve().parent
GROUPS = ["idle,scroll,scrollbar,resize,typing", "scroll-hints,completion"]
VARIANTS = ["main", "main+rows", "fork-full-norows", "fork-full-layout", "fork-full", "fork-clip", "fork-clip-scroll",
            "fork-clip-scroll-x11"]
CONFIGS = [("1920x1080", 4), ("1280x800", 4), ("1920x1080", 2), ("1280x800", 2)]
if len(sys.argv) > 3:
    CONFIGS = [c for c in CONFIGS if f"{c[0]}/{c[1]}" in sys.argv[3].split(",")]


def building():
    return subprocess.run(["pgrep", "-x", "rustc|cargo|clippy-driver"], capture_output=True).returncode == 0


def done():
    rows = [json.loads(l) for l in out.read_text().splitlines()] if out.exists() else []
    return {(r["variant"], r["size"], r["cores"], r["rep"], r["scenario"]) for r in rows}


jobs = []
for size, cores in CONFIGS:
    for rep in range(reps):
        turn = rep * 3 % len(VARIANTS)  # another variant goes first in each round
        jobs += [(v, size, cores, rep, group) for v in VARIANTS[turn:] + VARIANTS[:turn] for group in GROUPS]
have = done()
todo = [(*j[:4], s) for j in jobs if (s := ",".join(x for x in j[4].split(",") if (*j[:4], x) not in have))]
print(f"{len(todo)} of {len(jobs)} processes to run", flush=True)
start = time.monotonic()
for i, (variant, size, cores, rep, names) in enumerate(todo):
    if building():
        raise SystemExit("a build is running: no timing")
    r = subprocess.run([sys.executable, str(HERE / "run.py"), variant, names, "--size", size, "--cores", str(cores),
                        "--rep", str(rep), "--out", str(out)], capture_output=True, text=True)
    if r.returncode:
        print("FAILED", variant, size, cores, rep, names, r.stderr[-500:], flush=True)
    if i % 20 == 0:
        print(f"{i}/{len(todo)} {time.monotonic() - start:.0f} s", flush=True)
