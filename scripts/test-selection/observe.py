#!/usr/bin/env python3
"""Compares the plan of plan.py with the tests that failed in a full run of CI, and sums up what it found.

    observe.py record --run <id> --base <commit> --out record.json   # the last job of ci.yml, for its own run
    observe.py report [--runs 100]                                   # the records of the last runs, by `gh api`

A failed test that the plan does not have is a miss, unless the same test passed for the same files: then it is flaky.
"""

import argparse
import collections
import io
import json
import os
import re
import subprocess
import sys
import zipfile

import plan as planner

# One artifact for each attempt of a run, `test-selection-1` and so on; ci.yml uploads it under this name.
ARTIFACT = "test-selection-{}"
REPOSITORY = f"repos/{os.environ.get('GITHUB_REPOSITORY') or '{owner}/{repo}'}"

ESCAPES = "--allow-escape-sequences"

COLOUR = re.compile(r"\x1b\[[0-9;]*m")
TIME = re.compile(r"^\ufeff?\d{4}-\d\d-\d\dT[\d:.]+Z ")
# Cargo: `Running unittests src/lib.rs (target/debug/build/ide-ai/<hash>/out/ide_ai-<hash>)`.
RUNNING = re.compile(r"^\s*Running (unittests )?(\S+) \(.*?[/\\]build[/\\]([^/\\]+)[/\\].*[/\\](\w[\w-]*)-[0-9a-f]+(?:\.exe)?\)")
DOCTESTS = re.compile(r"^\s*Doc-tests (\S+)")
FAILED = re.compile(r"^test (.+?)(?: - should panic)? \.\.\. FAILED")
# What failed-tests.sh makes of the lines of nextest: `TRY 2 FAIL ide-host::vcs svn::commits`, FLKY-FL for a flaky test.
NEXTEST = re.compile(r"^(.*) ([\w-]+)(?:::(\S+))? +(\S+)$")
NEXTEST_LINES = planner.ROOT / ".github/scripts/failed-tests.sh"
RERUN = re.compile(r"to rerun pass `-p (\S+) (?:--(test|bin) (\S+)|--(lib|doc))`")
COMPILE = re.compile(r"error: could not compile `([^`]+)` \(([^)]*)\)")


def nextest_failures(lines):
    """The lines that failed-tests.sh, which other workflows use as well, prints for a log."""
    command = [str(NEXTEST_LINES), "/dev/stdin"]
    out = subprocess.run(command, input="\n".join(lines), stdout=subprocess.PIPE, text=True, encoding="utf-8", check=True)
    return out.stdout.splitlines()


def failures(log):
    """The failed tests in the log of a job, as (package, target, test); test is None for a target that did not
    compile or ended without naming one. And the tests that failed and then passed."""
    failed, flaky, ended = set(), set(), set()
    package = target = None
    lines = [TIME.sub("", COLOUR.sub("", line)) for line in log.splitlines()]
    for line in nextest_failures(lines):
        how, name, binary, test = NEXTEST.match(line).groups()
        (flaky if how.startswith("FLKY-") else failed).add((name, (binary or "lib").replace("bin/", "bin:"), test))
    for line in lines:
        if found := RUNNING.match(line):
            unit, source, package, name = found.groups()
            target = name if not unit else "lib" if source.endswith("lib.rs") else f"bin:{name}"
        elif found := DOCTESTS.match(line):
            package, target = found[1].replace("_", "-"), "doc"
        elif found := FAILED.match(line):
            failed.add((package, target, found[1]))
        elif found := RERUN.search(line):
            name, kind, which, other = found.groups()
            ended.add((name, f"bin:{which}" if kind == "bin" else which or other))
        elif found := COMPILE.search(line):
            kind, _, name = found[2].partition(" ")
            ended.add((found[1], name.strip('"') if kind == "test" and name else f"bin:{name.split()[0].strip(chr(34))}" if kind == "bin" else "lib"))
    failed -= flaky
    named = {(name, which) for name, which, _ in failed}
    return failed | {(*key, None) for key in ended - named}, flaky


def misses(plan, failed):
    return {
        (package, target, test) for package, target, test in failed
        if package in plan.workspace.targets and not plan.has(package, target, test)
    }


def api(path, binary=False):
    command = ["gh", "api", path]
    out = subprocess.run(command, capture_output=True)
    # A newer gh refuses a log with colours unless this option is there, which an older one does not know.
    if out.returncode != 0 and ESCAPES.encode() in out.stderr:
        out = subprocess.run([*command, ESCAPES], capture_output=True)
    if out.returncode != 0:
        raise OSError(f"gh api {path}: {out.stderr.decode('utf-8', 'replace').strip()}")
    return out.stdout if binary else json.loads(out.stdout)


def spell(package, target, test):
    return f"{package}:{target} {test or '(did not compile or ended early)'}"


def record(run, attempt, base):
    """What the plan says about the change since `base`, and what failed in the jobs of `run` that are through."""
    rules = planner.load_rules()
    plan = planner.plan_against(base, rules)
    jobs, failed, flaky, unread = {}, {}, set(), []
    for job in api(f"{REPOSITORY}/actions/runs/{run}/attempts/{attempt}/jobs?per_page=100")["jobs"]:
        if job["conclusion"] in (None, "skipped"):
            continue
        jobs[job["name"]] = job["conclusion"]
        # A cancelled job says nothing about its tests.
        if job["conclusion"] not in ("failure", "timed_out"):
            continue
        try:
            found, passed_later = failures(api(f"{REPOSITORY}/actions/jobs/{job['id']}/logs", binary=True).decode("utf-8", "replace"))
        except OSError as error:
            print(f"::warning::{error}")
            unread.append(job["name"])
            continue
        flaky |= passed_later
        for key in found:
            failed[key] = job["name"]
    missed = misses(plan, failed)
    return plan, rules, {
        "run": int(run),
        "attempt": int(attempt),
        "event": os.environ.get("GITHUB_EVENT_NAME", ""),
        "branch": os.environ.get("GITHUB_HEAD_REF") or os.environ.get("GITHUB_REF_NAME", ""),
        # The same files give the same tree, whatever the commit.
        "tree": planner.git("rev-parse", "HEAD^{tree}").strip(),
        "jobs": jobs,
        "unread": unread,
        "plan": planner.as_json(plan, rules),
        "failed": [
            {"test": spell(*key), "job": job, "planned": key not in missed}
            for key, job in sorted(failed.items(), key=lambda item: spell(*item[0]))
        ],
        "flaky": sorted(spell(*key) for key in flaky),
    }


def records(runs):
    """The newest records, at most `runs` of them."""
    found = []
    attempt = 1
    while True:
        page, listed = 1, []
        while len(listed) < runs:
            got = api(f"{REPOSITORY}/actions/artifacts?name={ARTIFACT.format(attempt)}&per_page=100&page={page}")["artifacts"]
            listed += [artifact for artifact in got if not artifact["expired"]]
            page += 1
            if len(got) < 100:
                break
        if not listed:
            break
        found += listed
        attempt += 1
    found.sort(key=lambda artifact: artifact["created_at"], reverse=True)
    for artifact in found[:runs]:
        with zipfile.ZipFile(io.BytesIO(api(f"{REPOSITORY}/actions/artifacts/{artifact['id']}/zip", binary=True))) as files:
            yield json.loads(files.read("record.json"))


def judge(found):
    """(record, failure, verdict) for every failure outside its plan."""
    judged = []
    for one in found:
        for failure in one["failed"]:
            # A run by hand has no change to plan for. It only shows which tests pass.
            if failure["planned"] or one["event"] == "workflow_dispatch":
                continue
            test, job = failure["test"], failure["job"]
            failing = [other for other in found if test in {f["test"] for f in other["failed"]}]
            passed = any(
                other["tree"] == one["tree"] and other not in failing and other["jobs"].get(job) in ("success", "failure")
                and job not in other["unread"] for other in found
            )
            elsewhere = sorted({other["branch"] for other in failing} - {one["branch"]})
            if passed or any(test in other["flaky"] for other in found):
                verdict = "flaky: passed for the same files"
            elif elsewhere:
                verdict = f"not this change alone: failed on {', '.join(elsewhere)} as well"
            else:
                verdict = "MISS"
            judged.append((one, failure, verdict))
    return judged


def report(found):
    planned = [one for one in found if one["event"] != "workflow_dispatch"]
    everything = sum(one["plan"]["everything"] is not None for one in planned)
    failed = sum(len(one["failed"]) for one in planned)
    judged = judge(found)
    missed = [entry for entry in judged if entry[2] == "MISS"]
    lines = [
        f"{len(planned)} runs, in {everything} of them the plan was everything",
        f"{failed} failed tests, {len(judged)} outside the plan, {len(missed)} of them misses",
    ]
    unread = sum(bool(one["unread"]) for one in found)
    if unread:
        lines.append(f"{unread} runs with a failed job whose log could not be read")
    left_out = collections.Counter(job for one in planned for job in planner.load_rules()["jobs"] if job not in one["plan"]["jobs"])
    lines += [f"{job}: nothing to run in {count} of {len(planned)} runs" for job, count in sorted(left_out.items())]
    for one, failure, verdict in judged:
        lines.append(f"{verdict}\n    {failure['test']}\n    run {one['run']}, attempt {one['attempt']}, {one['branch']}")
    if missed:
        lines.append("Run the failed jobs of a miss again: a test that passes then is flaky.")
    return "\n".join(lines), missed


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    recording = commands.add_parser("record")
    recording.add_argument("--run", required=True)
    recording.add_argument("--attempt", default="1")
    recording.add_argument("--base", required=True, help="the commit the change is made on")
    recording.add_argument("--out", required=True)
    reporting = commands.add_parser("report")
    reporting.add_argument("--runs", type=int, default=100)
    args = parser.parse_args()
    if args.command == "report":
        text, missed = report(list(records(args.runs)))
        print(text)
        sys.exit(bool(missed))
    plan, rules, found = record(args.run, args.attempt, args.base)
    with open(args.out, "w", encoding="utf-8") as out:
        json.dump(found, out, indent=1)
    outside = [failure["test"] for _, failure, _ in judge([found])]
    for test in outside:
        print(f"::warning title=Outside the test selection::{test} failed, and the plan would not have run it")
    with open(os.environ.get("GITHUB_STEP_SUMMARY", os.devnull), "a", encoding="utf-8") as summary:
        summary.write("## Test selection (observed, everything ran)\n\n")
        summary.write(f"{len(found['failed'])} tests failed, {len(outside)} of them outside the plan.\n\n")
        summary.writelines(f"- outside: `{test}`\n" for test in outside)
        summary.write("\n" + planner.as_markdown(plan, rules) + "\n")


if __name__ == "__main__":
    main()
