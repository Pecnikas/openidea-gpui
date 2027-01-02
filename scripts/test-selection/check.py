#!/usr/bin/env python3
"""Fails when a crate reads a file outside its folder that plan.py does not know or would not select it for.

Finds the paths that stand in the code: in include_str!, include_bytes!, #[path] and bindgen!, and those that start at
CARGO_MANIFEST_DIR or climb with `../`. A path the code computes cannot be read from it: what starts at the root of the
repository or at crates/ has to be listed under [[computed]] in inputs.toml.
"""

import functools
import posixpath
import re
import sys

import plan as planner

STRING = r'"((?:[^"\\]|\\.)*)"'
INCLUDE = re.compile(r"include(?:_str|_bytes)?!\s*\(\s*(?:concat!\s*\(\s*)?" + STRING)
MODULE = re.compile(r"#\[path\s*=\s*" + STRING)
BINDGEN = re.compile(r"\bbindgen!\s*\(\s*\{(.*?)\}\s*\)", re.S)
BINDGEN_PATH = re.compile(r"\bpath\s*:\s*(?:\[\s*)?" + STRING)
MANIFEST = re.compile(r'"CARGO_MANIFEST_DIR"\s*\)+')
JOIN = re.compile(r"\s*(?:\.join\s*\(\s*&?(?:format!\s*\(\s*)?|,\s*)" + STRING + r"\s*\)*")
CLIMB = re.compile(r'\.join\s*\(\s*(?:format!\s*\(\s*)?"(\.\./[^"]*)"\s*\)+((?:\s*\.join\s*\(\s*"[^"]*"\s*\))*)')
COMMENT = re.compile(r"^\s*//.*$", re.M)


def literal(path):
    """The part of a path before the first thing that is only known when it runs, and whether there is such a thing."""
    fixed, brace, _ = path.partition("{")
    return (fixed.rpartition("/")[0] if brace else fixed), bool(brace)


def reads(file, text, crate_folder):
    """The paths a source file names, from the root of the repository."""
    text = COMMENT.sub("", text)
    here = posixpath.dirname(file)
    found = [posixpath.join(here, path) for pattern in (INCLUDE, MODULE) for path in pattern.findall(text)]
    for block in BINDGEN.findall(text):
        found += [posixpath.join(crate_folder, path) for path in BINDGEN_PATH.findall(block)]
    for start in MANIFEST.finditer(text):
        path, at = crate_folder, start.end()
        while part := JOIN.match(text, at):
            fixed, computed = literal(part[1])
            path, at = posixpath.join(path, fixed.lstrip("/")), part.end()
            if computed:
                break
        found.append(path)
    for first, rest in CLIMB.findall(text):
        fixed, _ = literal(first)
        found.append(posixpath.join(crate_folder, fixed, *re.findall(STRING, rest)))
    return {posixpath.normpath(path) for path in found}


def problems(workspace, rules, tracked, read):
    """A line for every read that no rule covers. `tracked` is every file of the repository, `read` gives its text."""
    tracked = sorted(tracked)
    known = set(tracked)
    folders = {posixpath.dirname(path) for path in tracked}
    folders |= {"/".join(f.split("/")[:n]) for f in folders for n in range(1, f.count("/") + 1)} | {"."}

    @functools.cache
    def plan_for(path):
        return planner.make_plan([path], workspace, rules, read, read)

    def missing(crate, files, target=None):
        for file in files:
            if planner.matches(file, rules["everything"]["paths"]):
                continue
            if plan_for(file).everything:
                return f"and inputs.toml does not know {file}"
            if not plan_for(file).has(crate, target):
                return f"but a change of {file} does not select {crate}"
        return None

    wrong, used = [], set()
    for file in tracked:
        crate = workspace.owner(file)
        if not crate or not file.endswith(".rs"):
            continue
        folder = workspace.folders[crate]
        computed = [i for i, rule in enumerate(rules.get("computed", [])) if planner.matches(file, [rule["file"]])]
        named = reads(file, read(file), folder)
        # A module that stands outside the crates is part of each crate that names it.
        for path in [p for p in named if p.endswith(".rs") and p in known and not workspace.owner(p)]:
            named |= reads(path, read(path), folder)
        for path in sorted(named):
            if path == folder or path.startswith(folder + "/"):
                continue
            if path in (".", "crates"):
                used |= set(computed)
                if not computed:
                    wrong.append(f"{file} computes a path from {path}: add it to [[computed]] in inputs.toml")
                continue
            # A place that is not in the repository: target/, node_modules, a path in a text that is only data.
            below = [f for f in tracked if f.startswith(path + "/")] if path in folders else [path] * (path in known)
            if why := missing(crate, below):
                wrong.append(f"{file} reads {path}, {why}")
    for i, rule in enumerate(rules.get("computed", [])):
        if i not in used:
            wrong.append(f"[[computed]] names {rule['file']}, which computes no path from the root")
            continue
        crate = workspace.owner(next(f for f in tracked if planner.matches(f, [rule["file"]])))
        for glob in rule["reads"]:
            files = [f for f in tracked if planner.matches(f, [glob])]
            if not files:
                wrong.append(f"[[computed]] {rule['file']}: nothing matches {glob}")
            elif why := missing(crate, files, rule.get("target")):
                wrong.append(f"{rule['file']} reads {glob}, {why}")
    for rule in [*rules["input"], rules["nothing"], rules["everything"]]:
        for glob in rule["paths"]:
            if not any(planner.matches(f, [glob]) for f in tracked):
                wrong.append(f"inputs.toml: nothing matches {glob}")
        for name in [*rule.get("crates", []), *rule.get("tests", [])]:
            crate, _, target = name.partition(":")
            if crate not in workspace.targets or target and target not in workspace.targets[crate]:
                wrong.append(f"inputs.toml: no crate or test target {name}")
    return wrong


def vendored(workspace, tracked, read):
    """vendor/<folder> -> the crates that use the package in it, by Cargo.lock."""
    lock, found = read("Cargo.lock"), {}
    for path in tracked:
        folder = re.fullmatch(r"(vendor/[^/]+)/Cargo\.toml", path)
        if folder:
            name = planner.tomllib.loads(read(path))["package"]["name"]
            found[folder[1]] = set(planner.lock_users(lock, lock, set(workspace.targets), {name}, below=False))
    return found


def unlisted(rules, workflow):
    """The targets that the plan ignores for a job and that the job `lists` of ci.yml does not run in its place."""
    job = re.search(r"^  lists:\n(.*?)(?=^  [\w-]+:\n|\Z)", workflow, re.M | re.S)
    run = set()
    for package, targets in re.findall(r"\bcargo test\b.*? -p (\S+)((?: --test \S+)+)", job[1] if job else ""):
        run |= {f"{package}:{target}" for target in re.findall(r"--test (\S+)", targets)}
    return sorted({name for job in rules["jobs"].values() for name in job.get("ignore", [])} - run)


def main():
    workspace, rules = planner.Workspace.read(), planner.load_rules()
    tracked = [f for f in planner.git("ls-files", "-z").split("\0") if (planner.ROOT / f).is_file()]
    read = functools.cache(lambda path: (planner.ROOT / path).read_text("utf-8", "replace"))
    wrong = problems(workspace, rules, tracked, read)
    wrong += [
        f"inputs.toml ignores {name}, and the job `lists` of ci.yml does not run it"
        for name in unlisted(rules, read(".github/workflows/ci.yml"))
    ]
    for folder, users in vendored(workspace, tracked, read).items():
        plan = planner.make_plan([f"{folder}/src/lib.rs"], workspace, rules)
        wrong += [f"{folder} is part of {user}, which its change does not select" for user in users if not plan.has(user)]
    for line in wrong:
        print(f"::error::{line}")
    if not wrong:
        print("inputs.toml knows every path the code names")
    sys.exit(bool(wrong))


if __name__ == "__main__":
    main()
