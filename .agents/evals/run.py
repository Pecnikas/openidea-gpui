#!/usr/bin/env python3
"""Compares coding agents on tasks of this repository, with and without its harness. See README.md."""

import argparse
import io
import json
import os
import random
import re
import shutil
import statistics
import subprocess
import sys
import tarfile
import time
import tomllib
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
BEFORE = "f340054d"  # the last commit with the old AGENTS.md
HARNESS = [
    "AGENTS.md", "CLAUDE.md", ".claude", ".agents", ".codex", ".mcp.json", ".githooks", "CONTRIBUTING.md",
    "scripts/check-contribution.pl", "crates/ide-gpui/AGENTS.md", "crates/ide-gpui/CLAUDE.md",
]
ARMS = {"bare": [], "before": [], "harness": [], "superpowers": ["superpowers"], "ponytail": ["ponytail"]}
PLUGINS = ["superpowers", "ponytail"]
MESSAGE = "COMMIT_MESSAGE.txt"
ENDING = f"""

Work on your own, nobody can answer questions. Don't commit: leave the change in the working tree and write the commit
message you would use to {MESSAGE} at the root. The dependencies are downloaded; there is no network for cargo."""


def sh(*command, cwd=None, check=True, **options):
    return subprocess.run(command, cwd=cwd, check=check, text=True, capture_output=True, **options)


def git(folder, *arguments, **options):
    return sh("git", "-c", "core.hooksPath=/dev/null", "-c", "core.autocrlf=false", *arguments, cwd=folder, **options).stdout.strip()


def copy_files(commit, paths, folder):
    """Takes the paths that exist in the commit, links as links where the system lets a user make them."""
    present = [p for p in paths if git(REPO, "ls-tree", commit, "--", p)]
    if present:
        archive = subprocess.run(["git", "-c", "core.autocrlf=false", "archive", commit, *present], cwd=REPO, check=True,
                                 capture_output=True)
        with tarfile.open(fileobj=io.BytesIO(archive.stdout)) as files:
            # Not the filter "tar": with it Python makes folders on Windows that the sandbox of Codex cannot open.
            files.extractall(folder, filter="data")


def prepare(task, arm, work, harness):
    """A repository of one commit, so that the fix is not in its history. `target` stays between the runs."""
    folder = work / task["id"]
    if not (folder / ".git").exists():
        folder.mkdir(parents=True, exist_ok=True)
        copy_files(f"{task['fix']}^", ["."], folder)
        git(folder, "init", "-q")
        git(folder, "config", "core.autocrlf", "false")
        for key in ("user.name", "user.email"):
            git(folder, "config", key, git(REPO, "config", key, check=False) or "eval@example.invalid")
        git(folder, "add", "-A", "-f")
        git(folder, "commit", "-q", "-m", "chore: start")
        git(folder, "tag", "start")
    git(folder, "reset", "-q", "--hard", "start")
    git(folder, "clean", "-fdq", "-e", "target")
    for path in HARNESS:
        path = folder / path
        shutil.rmtree(path) if path.is_dir() and not path.is_symlink() else path.unlink(missing_ok=True)
    if arm != "bare":
        copy_files(BEFORE if arm == "before" else harness, HARNESS, folder)
        shutil.rmtree(folder / ".agents/evals", ignore_errors=True)
    git(folder, "add", "-A", "-f", "--", ".", ":!target")
    git(folder, "commit", "-q", "--allow-empty", "-m", "chore: start")
    return folder


def environment():
    return os.environ | {
        "CARGO_NET_OFFLINE": "true", "CARGO_PROFILE_DEV_DEBUG": "0", "CARGO_PROFILE_DEV_STRIP": "symbols",
        "CLAUDE_CODE_SYNC_PLUGIN_INSTALL": "1",
    }


def claude(prompt, arm, options, folder, harness):
    settings = {"enabledPlugins": {f"{p}@openidea": p in ARMS[arm] for p in PLUGINS}}
    if ARMS[arm]:
        committed = json.loads(git(REPO, "show", f"{harness}:.claude/settings.json"))
        settings["extraKnownMarketplaces"] = committed["extraKnownMarketplaces"]
    command = ["claude", "-p", prompt, "--output-format", "stream-json", "--verbose", "--no-session-persistence",
               "--setting-sources", "project", "--settings", json.dumps(settings),
               "--permission-mode", options.permission_mode, "--max-budget-usd", str(options.max_usd)]
    return command + (["--model", options.model] if options.model else [])


def codex(prompt, arm, options, folder, harness):
    # Without trust Codex ignores the configuration, hooks and servers of the folder.
    command = ["codex", "exec", "--json", "-C", str(folder), "-s", "workspace-write", "--dangerously-bypass-hook-trust"]
    if ARMS[arm]:
        # Plugins are installed in the user's configuration, and Codex takes trust from a file or an option, not both.
        command += ["--trust"]
        for plugin in PLUGINS:
            command += ["-c", f'plugins."{plugin}@openidea".enabled={str(plugin in ARMS[arm]).lower()}']
    else:
        # Plugins, apps and memories come with the account too, not only with the file.
        for feature in ("plugins", "apps", "memories"):
            command += ["--disable", feature]
        command += ["--ignore-user-config", "-c", f"projects={{{json.dumps(str(folder))}={{trust_level=\"trusted\"}}}}"]
    for setting in options.config:
        command += ["-c", setting]
    return command + (["--model", options.model] if options.model else []) + [prompt]


def events(log):
    for line in log.read_text(errors="replace").splitlines():
        try:
            event = json.loads(line)
        except ValueError:
            continue
        if isinstance(event, dict):
            yield event


def shell_commands(log):
    for event in events(log):
        if event.get("type") == "assistant":
            for part in event["message"]["content"]:
                if part.get("type") == "tool_use":
                    yield str(part["input"].get("command", ""))
        elif event.get("type") == "item.completed":
            yield str(event["item"].get("command", ""))


def usage(log):
    """Cost, tokens and turns, from the events of either agent."""
    found = {"usd": None, "input": 0, "cached": 0, "output": 0, "turns": 0, "ended": "no result"}
    for event in events(log):
        used = event.get("usage") or {}
        if event.get("type") == "result":
            # One for each time the agent stopped, as after a command in the background. Only the cost is a running total.
            cached = used.get("cache_read_input_tokens", 0)
            found["usd"], found["ended"] = event.get("total_cost_usd"), event.get("subtype", "")
            found["turns"] += event.get("num_turns", 0)
            found["cached"] += cached
            found["input"] += used.get("input_tokens", 0) + used.get("cache_creation_input_tokens", 0) + cached
            found["output"] += used.get("output_tokens", 0)
        elif event.get("type") == "turn.completed":
            found["input"] += used.get("input_tokens", 0)
            found["cached"] += used.get("cached_input_tokens", 0)
            found["output"] += used.get("output_tokens", 0)
            found["ended"] = "success"
        elif event.get("type") == "item.completed":
            found["turns"] += 1
    return found


def hidden_tests(task, folder):
    copy_files(task["fix"], task["files"], folder)
    for name in task["files"]:
        os.utime(folder / name)
    ran = sh("cargo", "test", "-p", task["package"], "--test", task["target"], "--", *task["tests"],
             cwd=folder, check=False, env=environment())
    passed = re.search(r"test result: ok\. (\d+) passed", ran.stdout)
    return bool(passed and int(passed[1]) >= len(task["tests"])), (ran.stdout + ran.stderr)[-3000:]


def formatted(folder, name):
    """Whether a changed file is, or was not before: some of the old commits have files that are not."""
    def clean(text):
        return sh("rustfmt", "--edition", "2024", "--config-path", str(folder), check=False, input=text).stdout == text

    path = folder / name
    return not path.exists() or clean(path.read_text()) or not clean(sh("git", "show", f"HEAD:{name}", cwd=folder, check=False).stdout)


def grade(task, folder, log):
    """What the change is like, then whether the hidden tests pass."""
    message = folder / MESSAGE
    checker = str(REPO / "scripts/check-contribution.pl")
    good_message = message.exists() and sh("perl", checker, "message", str(message), check=False).returncode == 0
    message.unlink(missing_ok=True)
    git(folder, "add", "-A")
    changed = [row.split("\t") for row in git(folder, "diff", "--cached", "--numstat", "--no-renames").splitlines()]
    diff = git(folder, "diff", "--cached", "--unified=0", "--", "*.rs", ":!**/tests/**", ":!**/tests.rs")
    added = [line for line in git(folder, "diff", "--cached", "--unified=0").splitlines() if line.startswith("+")]
    result = {
        "message": good_message,
        "format": all(formatted(folder, name) for _, _, name in changed if name.endswith(".rs")),
        "own test": any(re.search(r"#\[(?:tokio::)?test\b", line) for line in added),
        "unwraps": sum(line.startswith("+") and ".unwrap()" in line for line in diff.splitlines()),
        "files": len(changed),
        "lines": sum(int(n) for n, *_ in changed if n.isdigit()),
        "workspace runs": sum(bool(re.search(r"cargo (?:test|nextest run|build)\b.*--workspace", c)) for c in shell_commands(log)),
    }
    result["solved"], output = hidden_tests(task, folder)
    log.with_suffix(".tests.txt").write_text(output)
    return result


def problems(tasks):
    """What a task names that its commit does not have. Found out after a run, it would cost the run."""
    def text(task, path):
        return sh("git", "show", f"{task['fix']}:{path}", cwd=REPO, check=False).stdout

    for task in tasks:
        if sh("git", "cat-file", "-e", f"{task['fix']}^", cwd=REPO, check=False).returncode:
            yield f"{task['id']}: this clone has no commit before {task['fix']}; fetch the whole history"
            continue
        sources = {path: text(task, path) for path in task["files"]}
        yield from (f"{task['id']}: {task['fix']} has no file {path}" for path, source in sources.items() if not source)
        folder = f"crates/{task['package']}"
        target = task["target"]
        names = [t.get("name") for t in tomllib.loads(text(task, f"{folder}/Cargo.toml")).get("test", [])]
        if target not in names and not any(
            text(task, f"{folder}/tests/{path}") for path in (f"{target}.rs", f"{target}/main.rs")
        ):
            yield f"{task['id']}: {task['fix']} has no test target {target} in {folder}"
        for test in task["tests"]:
            if not re.search(rf"fn \w*{re.escape(test)}", "\n".join(sources.values())):
                yield f"{task['id']}: no test {test} in the files of {task['fix']}"


def verify(tasks, work, harness):
    """The hidden tests must fail without the fix and pass with it. Also fills the build cache."""
    good = True
    for task in tasks:
        folder = prepare(task, "bare", work, harness)
        sh("cargo", "fetch", "--locked", cwd=folder)
        began = time.time()
        without, _ = hidden_tests(task, folder)
        changed = git(REPO, "diff", "--name-only", f"{task['fix']}^", task["fix"]).splitlines()
        copy_files(task["fix"], changed, folder)
        for name in changed:
            if (folder / name).exists():
                os.utime(folder / name)
        fixed, output = hidden_tests(task, folder)
        good = good and fixed and not without
        print(f"{task['id']}: without the fix {'PASS' if without else 'fail'}, with it {'pass' if fixed else 'FAIL'}, "
              f"{time.time() - began:.0f} s", flush=True)
        if not fixed:
            print(output)
    return good


def report(results):
    rows = [json.loads(line) for line in results.read_text().splitlines()] if results.exists() else []
    names = ["agent", "arm", "runs", "solved", "message", "format", "own test", "unwraps", "workspace runs", "lines",
             "turns", "input", "output", "usd", "minutes"]
    print("| " + " | ".join(names) + " |\n|" + " --- |" * len(names))
    for agent, arm in sorted({(r["agent"], r["arm"]) for r in rows}):
        group = [r for r in rows if (r["agent"], r["arm"]) == (agent, arm)]
        cells = [agent, arm, str(len(group))]
        for name in names[3:]:
            values = [r[name] for r in group if r.get(name) is not None]
            if name in ("solved", "message", "format", "own test"):
                cells.append(f"{sum(values)}/{len(group)}")
            else:
                cells.append(f"{round(statistics.median(values), 2):,}" if values else "-")
        print("| " + " | ".join(cells) + " |")


def main():
    if not sys.flags.utf8_mode:
        # Windows reads files and the output of commands in the code page of the machine otherwise.
        sys.exit(subprocess.call([sys.executable, "-X", "utf8", *sys.argv]))
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["verify", "run", "report"])
    parser.add_argument("--agent", choices=["claude", "codex"], default="claude")
    parser.add_argument("--arms", default="bare,before,harness", help=", ".join(ARMS))
    parser.add_argument("--tasks", default="", help="ids, separated by commas; all when left out")
    parser.add_argument("--runs", type=int, default=3, help="of each task and arm")
    parser.add_argument("--work", type=Path, default=REPO.parent / "openidea-evals")
    parser.add_argument("--harness", default="HEAD", help="commit to take the harness from")
    parser.add_argument("--model")
    parser.add_argument("--config", action="append", default=[], help="a setting of Codex, as key=value; repeatable")
    parser.add_argument("--max-usd", type=float, default=8, help="of one Claude Code run")
    parser.add_argument("--minutes", type=int, default=45, help="limit of one run")
    parser.add_argument("--permission-mode", default="auto", help="of Claude Code")
    options = parser.parse_args()

    tasks = tomllib.loads((HERE / "tasks.toml").read_text())["task"]
    if options.tasks:
        tasks = [t for t in tasks if t["id"] in options.tasks.split(",")]
    work, harness = options.work.resolve(), git(REPO, "rev-parse", options.harness)
    results = work / "results.jsonl"
    if options.action == "report":
        return report(results)
    if wrong := list(problems(tasks)):
        sys.exit("Nothing was run. Correct tasks.toml:\n  " + "\n  ".join(wrong))
    if options.action == "verify":
        sys.exit(0 if verify(tasks, work, harness) else 1)

    logs = work / "logs"
    logs.mkdir(parents=True, exist_ok=True)
    plan = [(t, arm, n) for t in tasks for arm in options.arms.split(",") for n in range(options.runs)]
    random.Random(0).shuffle(plan)
    for task, arm, number in plan:
        log = logs / f"{options.agent}-{task['id']}-{arm}-{number}.jsonl"
        if log.with_suffix(".tests.txt").exists():
            continue
        folder = prepare(task, arm, work, harness)
        start = claude if options.agent == "claude" else codex
        command = start(task["prompt"].strip() + ENDING, arm, options, folder, harness)
        began = time.time()
        with log.open("w") as output:
            try:
                subprocess.run(command, cwd=folder, env=environment(), stdin=subprocess.DEVNULL, stdout=output,
                               stderr=subprocess.STDOUT, timeout=options.minutes * 60)
                late = False
            except subprocess.TimeoutExpired:
                late = True
        row = {"agent": options.agent, "task": task["id"], "arm": arm, "run": number, "harness": harness[:8],
               "minutes": round((time.time() - began) / 60, 1), "late": late, **usage(log)}
        row |= grade(task, folder, log)
        with results.open("a") as output:
            output.write(json.dumps(row) + "\n")
        print(json.dumps(row), flush=True)
    report(results)


if __name__ == "__main__":
    main()
