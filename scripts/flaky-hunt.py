#!/usr/bin/env python3
"""Runs tests again and again, alone, beside busy processes and on one CPU, and says how often each failed.

    scripts/flaky-hunt.py ide-gpui:debugger a_marked_jvm_object     # 10 runs alone, 10 under load
    scripts/flaky-hunt.py --runs 100 --only load ide-build:lib compile::
    scripts/flaky-hunt.py --only pinned ide-gpui:editing lens::     # 10 runs on one CPU (Linux)
    scripts/flaky-hunt.py --whole ide-gpui:editing lens::           # the tests of one file in one process, side by side

A target is <package>:<test binary>, or <package>:lib. Each filter selects the tests that contain it; each test is a
process of its own, one after the other. Under load, --load busy processes run for every CPU. Pinned, a test and its
threads share one CPU: a test that does not wait for a thread then often fails in every run. SEED, which orders the
tasks of GPUI's test scheduler, is another number in every run. Exits with 1 when a run failed.

N passes in a row rule out a failure rate above about 3/N: ten say nothing about a test that fails once in twenty.
Show that the test failed in the same setting before the fix. The tests get the environment of this script, without
the folders `cargo test` adds to PATH and without its CARGO_* variables.
"""

import argparse
import contextlib
import json
import multiprocessing
import os
import re
import signal
import subprocess
import sys
import time
from pathlib import Path


PANIC = re.compile(r"thread '([^']*)'[^\n]* panicked at ([^\n]*)\n([^\n]*)")


def busy():
    while True:
        pass


def build(package, target, cargo_args):
    """The test binary of `target` and the folder its tests run in."""
    which = ["--lib"] if target == "lib" else ["--test", target]
    command = ["cargo", "test", "-p", package, *which, *cargo_args, "--no-run", "--message-format=json-render-diagnostics"]
    out = subprocess.run(command, stdout=subprocess.PIPE, text=True, encoding="utf-8")
    if out.returncode != 0:
        sys.exit(out.returncode)
    for line in out.stdout.splitlines():
        artifact = json.loads(line) if line.startswith("{") else {}
        if artifact.get("executable") and artifact.get("profile", {}).get("test"):
            return artifact["executable"], str(Path(artifact["manifest_path"]).parent)
    sys.exit(f"cargo built no test binary for {package}:{target}")


def kill(process):
    if os.name == "nt":
        subprocess.run(["taskkill", "/F", "/T", "/PID", str(process.pid)], capture_output=True)
    else:
        try:
            os.killpg(process.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass


def once(command, folder, seed, log, timeout):
    """Runs the tests once; what failed in the words for the summary, nothing when all passed."""
    env = {**os.environ, "SEED": str(seed), "RUST_BACKTRACE": os.environ.get("RUST_BACKTRACE", "1")}
    # A file and not a pipe: a process the test leaves behind would hold the pipe open.
    with open(log, "wb") as out:
        process = subprocess.Popen(
            command, cwd=folder, env=env, stdin=subprocess.DEVNULL, stdout=out, stderr=out, start_new_session=os.name != "nt"
        )
        try:
            status = process.wait(timeout)
        except subprocess.TimeoutExpired:
            kill(process)
            process.wait()
            return [f"no end after {timeout} s"]
        except KeyboardInterrupt:
            kill(process)
            raise
    text = Path(log).read_text("utf-8", "replace")
    if status == 0:
        if "running 0 tests" in text:
            sys.exit(f"no test ran: {' '.join(command)}")
        return []
    panics = {name: f"{at} {words}"[:400] for name, at, words in PANIC.findall(text)}
    failed = re.search(r"\nfailures:\n((?:    \S+\n)+)\ntest result", text)
    names = failed[1].split() if failed else []
    if command[-2:] == ["--exact", *names]:
        return [panics.get(names[0]) or next(iter(panics.values()), f"exit status {status}")]
    return [f"{name}: {panics.get(name, 'see the log')}" for name in names] or [f"exit status {status}"]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("target", help="<package>:<test binary> or <package>:lib")
    parser.add_argument("filter", nargs="*", help="parts of test names; none: every test of the target")
    parser.add_argument("--runs", type=int, default=10, help="runs of each test in each setting (10)")
    parser.add_argument("--only", choices=["alone", "load", "pinned"], help="only this setting; pinned runs only if named")
    parser.add_argument("--load", type=int, default=1, help="busy processes for every CPU under load (1)")
    parser.add_argument("--seed", type=int, default=0, help="SEED of the first run (0)")
    parser.add_argument("--timeout", type=int, default=600, help="seconds after which a run is ended (600)")
    parser.add_argument("--exact", action="store_true", help="the filters are whole test names")
    parser.add_argument("--ignored", action="store_true", help="the tests marked #[ignore] too")
    parser.add_argument("--whole", action="store_true", help="all tests, or those the filters select, in one process, side by side")
    parser.add_argument("--fail-fast", action="store_true", help="stop at the first failure")
    parser.add_argument("--logs", default="target/flaky-hunt", help="folder for the output of failed runs")
    parser.add_argument("--cargo", action="append", default=[], metavar="ARG", help="an argument for cargo test")
    args = parser.parse_args()
    package, _, target = args.target.partition(":")
    if not target:
        parser.error("the target is <package>:<test binary> or <package>:lib")

    if args.only == "pinned" and not hasattr(os, "sched_setaffinity"):
        parser.error("only Linux can keep a test on one CPU")

    exe, folder = build(package, target, args.cargo)
    ignored = ["--include-ignored"] if args.ignored else []
    listed = subprocess.run(
        [exe, "--list", "--format", "terse", *(["--exact"] if args.exact else []), *args.filter],
        cwd=folder, stdout=subprocess.PIPE, text=True, encoding="utf-8", check=True,
    ).stdout
    tests = re.findall(r"^(.*): test$", listed, re.M)
    if not args.ignored:
        skipped = subprocess.run(
            [exe, "--list", "--format", "terse", "--ignored"],
            cwd=folder, stdout=subprocess.PIPE, text=True, encoding="utf-8", check=True,
        ).stdout
        left = set(re.findall(r"^(.*): test$", skipped, re.M))
        tests = [test for test in tests if test not in left]
    if not tests:
        sys.exit("no such test")
    if args.whole:
        jobs = {args.target: [exe, *ignored, *args.filter, *(["--exact"] if args.exact else [])]}
    else:
        jobs = {test: [exe, *ignored, "--exact", test] for test in tests}

    logs = Path(args.logs)
    logs.mkdir(parents=True, exist_ok=True)
    cpus = os.cpu_count() or 1
    table, failures = [], 0
    for setting in [args.only] if args.only else ["alone", "load"]:
        others = [multiprocessing.Process(target=busy, daemon=True) for _ in range(cpus * args.load if setting == "load" else 0)]
        for other in others:
            other.start()
        try:
            if setting == "pinned":
                # The tests inherit it.
                os.sched_setaffinity(0, {min(os.sched_getaffinity(0))})
            for name, command in jobs.items():
                failed, slowest, said = 0, 0.0, {}
                for run in range(args.runs):
                    seed = args.seed + run
                    log = logs / (re.sub(r"\W+", "_", f"{args.target} {name}")[-150:] + f"-{setting}-{seed}.log")
                    start = time.monotonic()
                    wrong = once(command, folder, seed, log, args.timeout)
                    slowest = max(slowest, time.monotonic() - start)
                    if not wrong:
                        # Windows keeps a file that a process the test left behind still has open.
                        with contextlib.suppress(PermissionError):
                            log.unlink()
                        continue
                    failed += 1
                    for words in wrong:
                        if words not in said:
                            print(f"FAILED {name}, {setting}, seed {seed}: {words}\n    {log}", flush=True)
                        said.setdefault(words, []).append(seed)
                    if args.fail_fast:
                        sys.exit(1)
                failures += failed
                table.append((f"{args.runs - failed}/{args.runs}", setting, slowest, name, said))
        finally:
            for other in others:
                other.terminate()

    print(f"\n{args.target} on {cpus} CPUs, load {args.load} for each\n\n passed  setting  slowest  test")
    for passed, setting, slowest, name, said in table:
        print(f"{passed:>7}  {setting:<7} {slowest:6.1f}s  {name}")
        for words, seeds in said.items():
            print(f"{'':27}{len(seeds)} x {words} (seeds {', '.join(map(str, seeds[:10]))})")
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
