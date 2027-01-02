"""Runs inside the container that run.sh starts.

plan    list the mutants of the selection, take the fixed sample, write plan.json
build   build the unchanged tests once, for all workers
copy    take over what build made
work    run one worker's share of plan.json on a copy of the repository
report  join the results of the workers, compare them with the run before, write summary.md
"""

import argparse
import collections
import fnmatch
import hashlib
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import time
import tomllib
from pathlib import Path

HERE = Path(__file__).parent
REPO = Path("/repo")
STATUS = {"CaughtMutant": "caught", "MissedMutant": "missed", "Timeout": "timeout", "Unviable": "unviable"}
# Mutants in one call of cargo-mutants. Each call tests the unchanged crate first, and a worker that is stopped loses
# no finished call.
BATCH = 200


def load(name):
    return tomllib.loads((HERE / name).read_text())


def digest(text):
    return hashlib.sha256(text.encode()).hexdigest()


def add_keys(mutants):
    """A name for each mutant that stays the same when code above it moves: no line numbers, only a counter."""
    seen = collections.Counter()
    for m in mutants:
        function = (m.get("function") or {}).get("function_name", "")
        # The name ends with what is replaced; its start has the line and column.
        what = re.sub(r"^[^ ]+:\d+:\d+: ", "", m["name"])
        base = f"{m['file']} | {function} | {what}"
        seen[base] += 1
        m["key"] = f"{base} #{seen[base]}"


def place(m):
    span = m["span"]
    return (m["file"], span["start"]["line"], span["start"]["column"], span["end"]["line"], span["end"]["column"],
            m["replacement"], m["genre"])


def sample(mutants, limit, seed):
    if limit is None or len(mutants) <= limit:
        return mutants
    kept = set(sorted((m["key"] for m in mutants), key=lambda key: digest(f"{seed} {key}"))[:limit])
    return [m for m in mutants if m["key"] in kept]


def config(plan, crate, only=None, matrix=False, args="args", first=None):
    """The settings of cargo-mutants for a crate, as TOML: JSON strings and lists are TOML too."""
    # The first failure decides, so the tests beside it need not end.
    tests = ["--no-fail-fast"] if matrix else ["--max-fail=1:immediate"]
    # The report reads the tests that passed, which .config/nextest.toml leaves out.
    tests.append("--status-level=pass")
    if args == "args" and (first or "filter" in crate):
        tests += ["-E", first or crate["filter"]]
    settings = {
        "test_tool": "nextest",
        "additional_cargo_args": crate.get(args, plan["args"]),
        "additional_cargo_test_args": tests,
        "exclude_globs": [e["glob"] for e in plan["exclude"] if "glob" in e],
        "exclude_re": [e["re"] for e in plan["exclude"] if "re" in e],
        "timeout_multiplier": plan["timeout_multiplier"],
        "minimum_test_timeout": plan["minimum_test_timeout"],
    }
    if only is not None:
        settings["examine_re"] = ["^" + re.escape(name) + "$" for name in only]
    return "".join(f"{key} = {json.dumps(value)}\n" for key, value in settings.items())


def list_mutants(plan, crate, config_file, *args):
    config_file.write_text(config(plan, plan["crate"][crate]))
    command = ["cargo", "mutants", "--list", "--json", "--package", crate, "--config", str(config_file), *args]
    done = subprocess.run(command, cwd=REPO, text=True, capture_output=True)
    if done.returncode:
        sys.exit(f"{done.stderr}\ncargo mutants --list failed for {crate}")
    return json.loads(done.stdout)


def check(plan):
    """Files move. An exclude that matches nothing any more would let dangerous mutants through without a word."""
    sources = [str(p.relative_to(REPO)) for p in (REPO / "crates").glob("*/src/**/*.rs")]
    stale = [f"exclude {e['glob']}" for e in plan["exclude"]
             if "glob" in e and not any(fnmatch.fnmatchcase(path, e["glob"]) for path in sources)]
    for select, crates in plan["files"].items():
        stale += [f"files.{select} {name} {part}" for name, parts in crates.items() for part in parts
                  if not any(path.startswith(f"crates/{name}/{part}") for path in sources)]
    for name, crate in plan["crate"].items():
        for target in [*crate.get("args", []), *crate.get("slow_args", [])]:
            test = target.removeprefix("--test=")
            folder = REPO / "crates" / name / "tests"
            if test != target and not ((folder / f"{test}.rs").is_file() or (folder / test / "main.rs").is_file()):
                stale.append(f"crate.{name} {target}")
    stale += [f"{kind} {name}" for kind in ("crate", "left_out") for name in plan[kind]
              if not (REPO / "crates" / name).is_dir()]
    if stale:
        sys.exit("scripts/mutants/plan.toml names what is not there any more:\n  " + "\n  ".join(stale))
    workspace = {p.name for p in (REPO / "crates").iterdir() if (p / "Cargo.toml").is_file()}
    if forgotten := sorted(workspace - plan["crate"].keys() - plan["left_out"].keys()):
        sys.exit("In no list of scripts/mutants/plan.toml: " + ", ".join(forgotten)
                 + "\nGive each a [crate.…] with a tier, or a line with the reason in [left_out].")


def silent_targets(crate, name):
    """Test targets of the crate that the plan does not name: what only they would catch counts as missed."""
    named = {arg.removeprefix("--test=") for arg in crate.get("args", []) + crate.get("slow_args", [])}
    tests = REPO / "crates" / name / "tests"
    targets = [p.stem for p in tests.glob("*.rs")] + [p.parent.name for p in tests.glob("*/main.rs")]
    return sorted(set(targets) - named)


def command_plan(args):
    plan, out = load("plan.toml"), Path(args.out)
    check(plan)
    crates = plan["crate"]

    diff = out / "changes.diff"
    if args.select == "diff":
        touched = set(re.findall(r"^\+\+\+ b/crates/([^/]+)/", diff.read_text(), re.M))
        names = [name for name in crates if name in touched]
        for name in sorted(touched & plan["left_out"].keys()):
            print(f"{name} is left out: {plan['left_out'][name]}")
    elif args.select in crates:
        names = [args.select]
    elif args.select in plan["left_out"]:
        sys.exit(f"{args.select} is left out: {plan['left_out'][args.select]}")
    elif args.select in plan["files"]:
        names = list(plan["files"][args.select])
    else:
        names = [name for name, crate in crates.items() if crate["tier"] == args.select]
        if not names:
            sys.exit(f"no crate, tier or list of files {args.select} in scripts/mutants/plan.toml")

    chosen, counts = [], {}
    for name in names:
        found = list_mutants(plan, name, out / "mutants.toml")
        add_keys(found)
        whole = len(found)
        files = args.files.split(",") if args.files else plan["files"].get(args.select, {}).get(name)
        if files:
            found = [m for m in found if any(part in m["file"] for part in files)]
        if args.select == "diff":
            in_diff = {place(m) for m in list_mutants(plan, name, out / "mutants.toml", "--in-diff", str(diff))}
            found = [m for m in found if place(m) in in_diff]
        else:
            found = sample(found, args.sample or (None if files else crates[name].get("sample")), plan["seed"])
        counts[name] = {"all": whole, "planned": len(found), "silent": silent_targets(crates[name], name)}
        chosen += [{**m, "crate": name} for m in found]
    if args.select == "diff" and len(chosen) > plan["diff_limit"]:
        print(f"{len(chosen)} mutants in the diff: a fixed sample of {plan['diff_limit']}")
        chosen = sample(chosen, plan["diff_limit"], plan["seed"])
        for name in names:
            counts[name]["planned"] = sum(m["crate"] == name for m in chosen)
    (out / "mutants.toml").unlink(missing_ok=True)

    listing = "".join(m["key"] + "\n" for m in chosen)
    (out / "mutants.txt").write_text(listing)
    (out / "plan.json").write_text(json.dumps({
        "select": args.select, "files": args.files, "matrix": args.matrix, "first": args.first, "seed": plan["seed"], "counts": counts,
        "list": digest(listing)[:16], "mutants": chosen,
    }))
    needs = [crates[name].get("memory_gb", plan["memory_gb"]) for name in names if counts[name]["planned"]]
    (out / "memory").write_text(str(max(needs, default=plan["memory_gb"])))
    print(f"{len(chosen)} mutants in {len([n for n in names if counts[n]['planned']])} crates, list {digest(listing)[:16]}")


def sync(files):
    """Makes /work/src equal to the repository. Files that are equal keep their time, so that cargo stays warm."""
    src = Path("/work/src")
    wanted = set(files)
    if src.exists():
        for folder, _, names in os.walk(src, topdown=False):
            for name in names:
                path = Path(folder, name)
                if str(path.relative_to(src)) not in wanted:
                    path.unlink()
            if folder != str(src) and not os.listdir(folder):
                os.rmdir(folder)
    for name in files:
        source, copy = REPO / name, src / name
        if source.is_symlink():
            if copy.is_symlink() and os.readlink(copy) == os.readlink(source):
                continue
            copy.parent.mkdir(parents=True, exist_ok=True)
            copy.unlink(missing_ok=True)
            copy.symlink_to(os.readlink(source))
        elif source.is_file():
            content = source.read_bytes()
            if copy.is_symlink() or (copy.exists() and (copy.stat().st_size != len(content) or copy.read_bytes() != content)):
                copy.unlink()
            if not copy.exists():
                copy.parent.mkdir(parents=True, exist_ok=True)
                copy.write_bytes(content)
                shutil.copymode(source, copy)


def clean_temp():
    for path in Path("/tmp").iterdir():
        if path.is_dir() and not path.is_symlink():
            subprocess.run(["chmod", "-R", "u+rwX", path], stderr=subprocess.DEVNULL)
            shutil.rmtree(path, ignore_errors=True)
        else:
            try:
                path.unlink(missing_ok=True)
            except PermissionError:
                pass


def run(command, env):
    """Runs a command as process 1 of the container. A mutant that signals "every process" ends the command but not
    process 1, which also has to collect the processes that lost their parent."""
    child = subprocess.Popen(command, cwd="/work/src", env=env)

    def stop(*_):
        child.terminate()
        raise KeyboardInterrupt

    signal.signal(signal.SIGTERM, stop)
    signal.signal(signal.SIGINT, stop)
    while True:
        pid, status = os.wait()
        if pid == child.pid:
            child.returncode = os.waitstatus_to_exitcode(status)
            return child.returncode


def failed_tests(log):
    """The tests in the log of a mutant that failed or were stopped, in the words of nextest."""
    names = []
    for line in log.splitlines():
        match = re.match(r"\s*(?:FAIL|TIMEOUT|SIG(?!TERM)\w+|ABORT|LEAK-FAIL)\s+\[[^\]]*\]\s+(?:\([^)]*\)\s+)?(\S+) (\S+)", line)
        if match and " ".join(match.groups()) not in names:
            names.append(" ".join(match.groups()))
    return names


def read_outcomes(folder, by_place):
    """What cargo-mutants wrote so far: results by mutant, and the test and build seconds of the unchanged crate."""
    results, baseline = [], None
    try:
        outcomes = json.loads((folder / "outcomes.json").read_text())["outcomes"]
    except (OSError, ValueError):
        return [], None
    for outcome in outcomes:
        seconds = {phase["phase"]: round(phase["duration"], 2) for phase in outcome["phase_results"]}
        log = folder / outcome["log_path"]
        text = log.read_text(errors="replace") if log.exists() else ""
        if outcome["scenario"] == "Baseline":
            baseline = {"ok": outcome["summary"] == "Success", "seconds": seconds}
            if not baseline["ok"]:
                baseline["log"] = text[-6000:]
            baseline["tests"] = {f"{m[2]} {m[3]}": float(m[1]) for m in re.finditer(
                r"^\s*PASS\s+\[\s*([\d.]+)s\]\s+(?:\([^)]*\)\s+)?(\S+) (\S+)", text, re.M)}
            skipped = re.search(r"(\d+) skipped", text)
            baseline["ignored"] = int(skipped[1]) if skipped else 0
            continue
        mutant = by_place[place(outcome["scenario"]["Mutant"])]
        status = STATUS.get(outcome["summary"], "aborted")
        # The system ends rustc when memory runs out: that says nothing about the mutant.
        if status == "unviable" and "signal: 9" in text:
            status = "aborted"
        results.append({"key": mutant["key"], "status": status, "seconds": seconds,
                        "killed_by": failed_tests(text) if status in ("caught", "timeout") else []})
    return results, baseline


def environment(plan, threads):
    return {**os.environ, **plan["env"], "CARGO_TARGET_DIR": "/work/target", "CARGO_NET_OFFLINE": "true",
            "CARGO_BUILD_JOBS": str(threads), "NEXTEST_TEST_THREADS": str(threads)}


def read_input():
    files = Path("/input/files").read_bytes().decode().split("\0")
    return load("plan.toml"), json.loads(Path("/input/plan.json").read_text()), [f for f in files if f]


def command_build(args):
    """Two workers that compile the same dependencies side by side take twice as long as one that has all CPUs."""
    plan, todo, files = read_input()
    sync(files)
    same = [os.environ["RUST_VERSION"], digest((REPO / "Cargo.lock").read_text()), json.dumps(plan["env"])]
    ready = Path("/work/ready")
    known = ready.read_text().splitlines() if ready.exists() else []
    if known[:3] != same:
        shutil.rmtree("/work/target", ignore_errors=True)
        known = same
    for name in dict.fromkeys(m["crate"] for m in todo["mutants"]):
        crate = plan["crate"][name]
        for tests in [crate.get("args", plan["args"])] + ([crate["slow_args"]] if "slow_args" in crate else []):
            chosen = ["--package", name, *tests]
            if " ".join(chosen) in known:
                continue
            print(f"building the tests of {name}")
            command = ["cargo", "nextest", "run", "--no-run", "--cargo-quiet", *chosen]
            # A crate that does not build is reported by the worker, with its log.
            if run(command, environment(plan, args.threads)) == 0:
                known.append(" ".join(chosen))
    ready.write_text("\n".join(known) + "\n")


def command_copy(args):
    ready = Path("/from/ready")
    if Path("/work/ready").exists() and Path("/work/ready").read_bytes() == ready.read_bytes():
        return
    for name in ("src", "target"):
        shutil.rmtree(Path("/work", name), ignore_errors=True)
        subprocess.run(["cp", "-a", "--reflink=auto", f"/from/{name}", "/work/"], check=True)
    shutil.copy(ready, "/work/ready")


def command_work(args):
    plan, todo, files = read_input()
    share = todo["mutants"][args.worker::args.workers]
    env = environment(plan, args.threads)
    results = open("/results/results.jsonl", "a")

    def write(record):
        results.write(json.dumps(record) + "\n")
        results.flush()

    for name in dict.fromkeys(m["crate"] for m in share):
        waiting = [m for m in share if m["crate"] == name]
        missed = waiting
        if todo.get("first"):
            missed = judge(plan, todo, files, name, missed, "args", env, write, todo["first"])
            print(f"{name}: {len(missed)} survivors go to all its tests")
        missed = judge(plan, todo, files, name, missed, "args", env, write)
        # What the quick tests miss, the slow ones judge again. Their record comes later and counts.
        if missed and "slow_args" in plan["crate"][name]:
            print(f"{name}: {len(missed)} survivors go to the slow tests")
            judge(plan, todo, files, name, missed, "slow_args", env, write)


def judge(plan, todo, files, name, waiting, tests, env, write, first=None):
    missed = set()
    everything = waiting
    while waiting:
        batch = waiting[:BATCH]
        sync(files)
        clean_temp()
        out = Path("/results/current")
        shutil.rmtree(out, ignore_errors=True)
        out.mkdir()
        Path("/results/mutants.toml").write_text(
            config(plan, plan["crate"][name], [m["name"] for m in batch], todo["matrix"], tests, first))
        command = ["cargo", "mutants", "--in-place", "--package", name, "--config", "/results/mutants.toml",
                   "--output", str(out), "--colors", "never", "--no-times"]
        began, stopped, code = time.time(), False, None
        try:
            code = run(command, env)
        except KeyboardInterrupt:
            stopped = True
        done, baseline = read_outcomes(out / "mutants.out", {place(m): m for m in batch})
        write({"crate": name, "tests": tests, "baseline": baseline, "wall": round(time.time() - began, 1), "done": len(done)})
        for record in done:
            write({"crate": name, **record})
            if record["status"] == "missed":
                missed.add(record["key"])
        if stopped:
            sys.exit()
        if baseline is None or not baseline["ok"]:
            print(f"{name}: the unchanged crate does not build or pass its tests here")
            break
        finished = {record["key"] for record in done}
        left = [m for m in batch if m["key"] not in finished]
        if left:
            # cargo-mutants itself ended: the mutant it was at is the reason.
            print(f"{left[0]['name']}: ended the run (exit {code})")
            write({"crate": name, "key": left[0]["key"], "status": "aborted", "seconds": {}, "killed_by": []})
            left = left[1:]
        waiting = left + waiting[BATCH:]
    return [m for m in everything if m["key"] in missed]


def score(counter):
    judged = counter["caught"] + counter["timeout"] + counter["missed"]
    return f"{100 * (counter['caught'] + counter['timeout']) / judged:.1f} %" if judged else "-"


def duration(seconds):
    return f"{seconds / 3600:.1f} h" if seconds >= 5400 else f"{seconds / 60:.0f} min"


def command_report(args):
    out = Path(args.out)
    todo = json.loads((out / "plan.json").read_text())
    header = json.loads((out / "header.json").read_text())
    accepted = {e["key"]: e["reason"] for e in load("equivalent.toml").get("mutant", [])}
    mutants = {m["key"]: m for m in todo["mutants"]}
    results, baselines = {}, collections.defaultdict(list)
    for path in sorted(out.glob("worker-*.jsonl")):
        for line in path.read_text().splitlines():
            record = json.loads(line)
            if "key" in record:
                results[record["key"]] = record
            else:
                baselines[record["crate"]].append(record)

    history_file = out.parent / "last.json"
    history = json.loads(history_file.read_text()) if history_file.exists() else {}
    lines = [f"# Mutants: {todo['select']}" + (f" ({todo['files']})" if todo["files"] else ""), ""]
    lines += [f"- {key}: {value}" for key, value in header.items()]
    lines.append(f"- list of mutants: {todo['list']}, seed {todo['seed']}")
    done, planned = len(results), len(mutants)
    if done < planned:
        lines.append(f"- **stopped after {done} of {planned} mutants**")
    lines += ["", "| crate | mutants | run | caught | timeout | missed | equivalent | unviable | aborted | score | s per mutant |",
              "| --- | --: | --: | --: | --: | --: | --: | --: | --: | --: | --: |"]
    total = collections.Counter()
    for name, counts in todo["counts"].items():
        mine = [results[m["key"]] for m in todo["mutants"] if m["crate"] == name and m["key"] in results]
        c = collections.Counter("equivalent" if r["status"] == "missed" and r["key"] in accepted else r["status"] for r in mine)
        spent = [sum(r["seconds"].values()) for r in mine if r["seconds"]]
        total += c
        lines.append(f"| {name} | {counts['all']} | {len(mine)} | {c['caught']} | {c['timeout']} | {c['missed']} | "
                     f"{c['equivalent']} | {c['unviable']} | {c['aborted']} | {score(c)} | "
                     f"{sum(spent) / len(spent) if spent else 0:.1f} |")
    lines.append(f"| all | {sum(c['all'] for c in todo['counts'].values())} | {done} | {total['caught']} | {total['timeout']} | "
                 f"{total['missed']} | {total['equivalent']} | {total['unviable']} | {total['aborted']} | {score(total)} | |")
    for name, counts in todo["counts"].items():
        if counts["planned"] and counts.get("silent"):
            lines += ["", f"{name} was not judged by its tests in {', '.join(counts['silent'])}."]
    for name, runs in baselines.items():
        for broken in [r["baseline"] for r in runs if not r["baseline"] or not r["baseline"]["ok"]][:1]:
            lines += ["", f"**{name}: the unchanged crate does not build or pass its tests here, so its mutants did not run.**"]
            lines += ["", "```", *(broken or {}).get("log", "no log").splitlines()[-30:], "```"]

    def section(title, keys, note=lambda key: ""):
        if keys:
            lines.extend(["", f"## {title} ({len(keys)})", ""])
            lines.extend(f"- `{mutants[key]['name']}`{note(key)}" for key in keys)

    alive = [key for key, r in results.items() if r["status"] == "missed" and key not in accepted]
    alive.sort(key=list(mutants).index)
    compared = [key for key in results if key in history]
    lines += ["", f"Compared with the results before: {len(compared)} of {done} mutants ran before."]
    section("New survivors: caught before, missed by every test now", [k for k in alive if history.get(k) in ("caught", "timeout")])
    section("Caught now, missed before",
            [k for k, r in results.items() if r["status"] in ("caught", "timeout") and history.get(k) == "missed"])
    section("Survivors", alive)
    section("Aborted: no result", [k for k, r in results.items() if r["status"] == "aborted"])
    section("Accepted as equivalent", [k for k, r in results.items() if r["status"] == "missed" and k in accepted],
            lambda key: f": {accepted[key]}")
    (out / "summary.md").write_text("\n".join(lines) + "\n")
    (out / "results.json").write_text(json.dumps({
        "header": header, "list": todo["list"], "baselines": baselines,
        "mutants": [{**mutants[k], **results[k]} for k in mutants if k in results]}, indent=1))
    history |= {key: r["status"] for key, r in results.items() if r["status"] != "aborted"}
    history_file.write_text(json.dumps(history, indent=0, sort_keys=True))
    print("\n".join(lines[:lines.index("")] + lines[1:]).split("\n## Survivors")[0])
    if todo["matrix"]:
        matrix(out, todo, results, baselines)


def matrix(out, todo, results, baselines):
    """Which tests kill which mutants. A test outside the cover is a candidate for a look, not for deletion."""
    lines = ["# Kill matrix", ""]
    for name in todo["counts"]:
        seconds = {}
        for record in baselines[name]:
            for test, spent in ((record["baseline"] or {}).get("tests") or {}).items():
                seconds[test] = min(spent, seconds.get(test, spent))
        kills = {test: set() for test in seconds}
        for key, record in results.items():
            if record["crate"] == name and record["status"] == "caught":
                for test in record["killed_by"]:
                    kills.setdefault(test, set()).add(key)
        killers = collections.Counter(key for keys in kills.values() for key in keys)
        left, cover = set(killers), []
        while left:
            # Most mutants first; between equals the name decides, so that the answer is the same each time.
            best = min(kills, key=lambda test: (-len(kills[test] & left), test))
            cover.append(best)
            left -= kills[best]
        groups = collections.defaultdict(list)
        for test, keys in kills.items():
            if keys:
                groups[frozenset(keys)].append(test)
        nothing = sorted(test for test, keys in kills.items() if not keys)
        unique = {test for test, keys in kills.items() if any(killers[key] == 1 for key in keys)}
        shared = sorted(test for test, keys in kills.items() if keys and test not in unique)
        spare = sorted(set(kills) - set(cover))
        spent = lambda tests: sum(seconds.get(test, 0) for test in tests)
        lines += [f"## {name}", "",
                  f"- {len(kills)} tests, {spent(kills):.1f} s; {len(killers)} mutants caught",
                  f"- {len(unique)} tests are the only one to catch some mutant",
                  f"- {len(shared)} tests catch only what others catch too, {spent(shared):.1f} s",
                  f"- {len(nothing)} tests catch nothing, {spent(nothing):.1f} s",
                  f"- {len(cover)} tests are enough to catch everything; the other {len(spare)} take {spent(spare):.1f} s", ""]
        same = [sorted(tests) for tests in groups.values() if len(tests) > 1]
        for title, tests in (("Catch nothing", nothing), ("Catch only what others catch", shared)):
            lines += [f"### {title}", "", *(f"- {test} ({seconds.get(test, 0):.2f} s, {len(kills[test])})" for test in tests), ""]
        lines += ["### Same kills", "", *(f"- {', '.join(tests)}" for tests in sorted(same)), ""]
        (out / f"matrix-{name}.json").write_text(json.dumps(
            {test: {"seconds": seconds.get(test), "kills": sorted(keys)} for test, keys in sorted(kills.items())}, indent=1))
    (out / "matrix.md").write_text("\n".join(lines))


parser = argparse.ArgumentParser()
commands = parser.add_subparsers(dest="command", required=True)
p = commands.add_parser("plan")
p.add_argument("--out", required=True)
p.add_argument("--select", required=True)
p.add_argument("--files", default="")
p.add_argument("--sample", type=int)
p.add_argument("--matrix", action="store_true")
p.add_argument("--first")
p = commands.add_parser("build")
p.add_argument("--threads", type=int, required=True)
commands.add_parser("copy")
p = commands.add_parser("work")
p.add_argument("--worker", type=int, required=True)
p.add_argument("--workers", type=int, required=True)
p.add_argument("--threads", type=int, required=True)
p = commands.add_parser("report")
p.add_argument("--out", required=True)
arguments = parser.parse_args()
globals()[f"command_{arguments.command}"](arguments)
