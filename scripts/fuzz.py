#!/usr/bin/env python3
"""Runs the fuzz targets of fuzz/: a fixed number of inputs from a fixed seed, so that two runs do the same.

    mise run fuzz                       every target
    mise run fuzz jfr notebook          these targets
    mise run fuzz --runs 5000000 jfr    more inputs
    mise run fuzz --repro <file> jfr    one saved input

docs/en/contribute/testing/fuzzing.mdx explains the rest. Standard library only.
"""

import argparse
import concurrent.futures
import json
import os
import pathlib
import re
import resource
import shutil
import subprocess
import sys
import time
import tomllib

ROOT = pathlib.Path(__file__).resolve().parent.parent
FUZZ = ROOT / "fuzz"
WORK = FUZZ / "target" / "results"
LAST = WORK / "last.json"
VERSION = "0.13.2"
# The app's worker threads have 2 MB of stack; the main thread, where a target runs, would have 8.
STACK = 2 * 1024 * 1024


def tool(args):
    return subprocess.run(args, cwd=ROOT, capture_output=True, text=True)


def build(names):
    """Builds the targets and returns the folder of the binaries."""
    found = tool(["cargo", "fuzz", "--version"])
    if VERSION not in found.stdout:
        sys.exit(f"cargo-fuzz {VERSION} is needed: cargo install cargo-fuzz --version {VERSION} --locked")
    host = re.search(r"host: (\S+)", tool(["rustc", "-vV"]).stdout).group(1)
    # Without a sanitizer stable Rust will do; the readers are safe Rust, which a sanitizer adds little to.
    command = ["cargo", "fuzz", "build", "--release", "--debug-assertions", "--sanitizer", "none"]
    command += names if len(names) == 1 else []
    if subprocess.run(command, cwd=ROOT).returncode:
        sys.exit("the targets do not build")
    return FUZZ / "target" / host / "release"


def libfuzzer(binary, log, *args):
    """Runs the target; what it prints goes to the file `log`, where a run can be followed."""

    def small_stack():
        resource.setrlimit(resource.RLIMIT_STACK, (STACK, STACK))

    with open(log, "wb") as out:
        run = subprocess.run([binary, *map(str, args)], cwd=WORK, preexec_fn=small_stack, stdout=out, stderr=out)
    return run.returncode, log.read_text(errors="replace")


def fuzz(binaries, name, runs, seed, options):
    """One target: from its saved inputs alone, in a corpus of its own that starts empty."""
    corpus, crashes = WORK / "corpus" / name, WORK / "crashes" / name
    for folder in (corpus, crashes):
        shutil.rmtree(folder, ignore_errors=True)
        folder.mkdir(parents=True)
    saved = [folder for folder in (FUZZ / "seeds" / name, FUZZ / "regressions" / name) if folder.is_dir()]
    started = time.monotonic()
    code, log = libfuzzer(
        binaries / name,
        WORK / f"{name}.log",
        corpus,
        *saved,
        f"-runs={runs}",
        f"-seed={seed}",
        f"-max_len={options['max_len']}",
        f"-timeout={options['timeout']}",
        f"-rss_limit_mb={options['memory_mb']}",
        f"-artifact_prefix={crashes}/",
        "-print_final_stats=1",
    )
    seconds = time.monotonic() - started
    done = re.search(r"stat::number_of_executed_units: (\d+)", log) or re.findall(r"^#(\d+)", log, re.M)[-1:]
    done = int(done.group(1) if isinstance(done, re.Match) else (done or [0])[0])
    covered = re.findall(r"\bcov: (\d+)", log)
    return {
        "target": name,
        "runs": done,
        "seconds": round(seconds, 1),
        "coverage": int(covered[-1]) if covered else 0,
        "crash": [str(path.relative_to(ROOT)) for path in sorted(crashes.iterdir())],
        "failed": code != 0,
    }


def summary(results, before):
    print(f"\n{'target':16}{'runs':>12}{'runs/s':>9}{'coverage':>10}{'before':>8}  result")
    for one in results:
        old = before.get(one["target"], {}).get("coverage", "-")
        speed = int(one["runs"] / max(one["seconds"], 0.1))
        result = ", ".join(one["crash"]) or (f"failed, see {one['target']}.log" if one["failed"] else "ok")
        print(f"{one['target']:16}{one['runs']:>12}{speed:>9}{one['coverage']:>10}{old:>8}  {result}")
    print(f"\nLogs and what was found: {WORK.relative_to(ROOT)}")


def main():
    plan = tomllib.loads((FUZZ / "plan.toml").read_text())
    every = sorted(path.stem for path in (FUZZ / "fuzz_targets").glob("*.rs"))
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("targets", nargs="*", help="all when left out")
    parser.add_argument("--runs", type=int, help="inputs for each target")
    parser.add_argument("--seed", type=int, default=plan["seed"])
    parser.add_argument("--jobs", type=int, default=os.cpu_count() or 1, help="targets at a time")
    parser.add_argument("--repro", type=pathlib.Path, help="run the target on this file only")
    parser.add_argument("--list", action="store_true", help="name the targets")
    options = parser.parse_args()
    if options.list:
        return print("\n".join(every))
    names = options.targets or every
    if unknown := [name for name in names if name not in every]:
        sys.exit(f"no target {', '.join(unknown)}; there are {', '.join(every)}")

    def of(name):
        return {**plan["default"], **plan.get("target", {}).get(name, {})}

    WORK.mkdir(parents=True, exist_ok=True)
    binaries = build(names)
    if options.repro:
        if len(names) != 1:
            sys.exit("name the one target that reads the file")
        code, log = libfuzzer(binaries / names[0], WORK / "repro.log", options.repro.resolve(), f"-timeout={of(names[0])['timeout']}")
        print(log)
        sys.exit(code)
    results = []
    with concurrent.futures.ThreadPoolExecutor(max(options.jobs, 1)) as pool:
        running = [
            pool.submit(fuzz, binaries, name, options.runs or of(name)["runs"], options.seed, of(name)) for name in names
        ]
        for one in concurrent.futures.as_completed(running):
            results.append(one.result())
            print(f"{one.result()['target']}: {'FAILED' if one.result()['failed'] else 'ok'}", flush=True)
    results.sort(key=lambda one: one["target"])
    before = json.loads(LAST.read_text()) if LAST.is_file() else {}
    summary(results, before)
    LAST.write_text(json.dumps({**before, **{one["target"]: one for one in results}}, indent=1) + "\n")
    sys.exit(any(one["failed"] for one in results))


if __name__ == "__main__":
    main()
