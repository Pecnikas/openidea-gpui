#!/usr/bin/env python3
"""Says which tests a change can affect, and why.

    scripts/test-selection/plan.py                       # this checkout against where it left origin/main
    scripts/test-selection/plan.py --base <commit>       # against another commit: its merge base with HEAD
    scripts/test-selection/plan.py --files list.txt      # a list of changed files, one path a line
    scripts/test-selection/plan.py --json                # for a program

A changed file selects the crate it belongs to and every crate that depends on it, a test file selects itself, and
inputs.toml says who reads the files that belong to no crate. Cargo.lock selects the users of the packages that
changed. Whatever is in none of these selects everything.
"""

import argparse
import fnmatch
import functools
import json
import re
import subprocess
import sys
import tomllib
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
ALL = "all"


def git(*args, check=True):
    out = subprocess.run(["git", "-C", str(ROOT), *args], capture_output=True, text=True, encoding="utf-8")
    if check and out.returncode != 0:
        sys.exit(f"git {' '.join(args)}: {out.stderr.strip()}")
    return out.stdout if out.returncode == 0 else None


@functools.cache
def _pattern(glob):
    # `**` crosses folders, `*` does not.
    parts = re.split(r"(\*\*/|\*\*|\*)", glob)
    words = {"**/": "(?:.*/)?", "**": ".*", "*": "[^/]*"}
    return re.compile("".join(words.get(part) or re.escape(part) for part in parts))


def matches(path, globs):
    return any(_pattern(glob).fullmatch(path) for glob in globs)


def load_rules(path=HERE / "inputs.toml"):
    return tomllib.loads(Path(path).read_text("utf-8"))


class Workspace:
    """The crates, their test targets and who depends on whom."""

    def __init__(self, metadata, root=ROOT):
        self.root = Path(root)
        self.folders, self.targets, self.areas = {}, {}, set()
        self.uses, self.test_uses = {}, {}
        packages = metadata["packages"]
        names = {package["name"] for package in packages}
        for package in packages:
            name = package["name"]
            self.folders[name] = self._relative(package["manifest_path"]).rpartition("/")[0]
            targets = self.targets[name] = set()
            for target in package["targets"]:
                kinds = set(target["kind"])
                if kinds & {"lib", "rlib", "dylib", "cdylib", "staticlib", "proc-macro"}:
                    targets |= {"lib"} if "proc-macro" in kinds else {"lib", "doc"}
                elif "bin" in kinds:
                    targets.add(f"bin:{target['name']}")
                elif "test" in kinds:
                    targets.add(target["name"])
                    if target["src_path"].replace("\\", "/").endswith(f"/tests/{target['name']}/main.rs"):
                        self.areas.add((name, target["name"]))
            self.uses[name] = {d["name"] for d in package["dependencies"] if d["kind"] != "dev"} & names
            self.test_uses[name] = {d["name"] for d in package["dependencies"] if d["kind"] == "dev"} & names

    def _relative(self, path):
        return Path(path).relative_to(self.root).as_posix()

    @classmethod
    def read(cls):
        command = ["cargo", "metadata", "--no-deps", "--format-version", "1"]
        return cls(json.loads(subprocess.run(command, cwd=ROOT, stdout=subprocess.PIPE, check=True).stdout))

    def owner(self, path):
        """The crate whose folder `path` is in."""
        return next((name for name, folder in self.folders.items() if path.startswith(folder + "/")), None)

    def dependants(self, crate):
        """The crates whose code `crate` is part of, itself included, and those that only use it in their tests."""
        built, queue = {crate}, [crate]
        while queue:
            last = queue.pop()
            for name, uses in self.uses.items():
                if last in uses and name not in built:
                    built.add(name)
                    queue.append(name)
        return built, {name for name, uses in self.test_uses.items() if uses & built} - built


def _packages(lock):
    return {(p["name"], p["version"]): p for p in tomllib.loads(lock).get("package", [])}


def lock_users(before, after, members, names=None, below=True):
    """The workspace members that use a package which differs between two lock files, each with one such package.
    With `names` instead: those that use one of these packages or, with `below`, anything that one of them uses."""
    graphs = []
    for packages in (_packages(before), _packages(after)):
        versions, uses = {}, {}
        for name, version in packages:
            versions.setdefault(name, []).append(version)
        for key, package in packages.items():
            # "name", or "name version" when the lock file has several versions, or with the source as well.
            parts = [dependency.split(" ") for dependency in package.get("dependencies", [])]
            uses[key] = {(name, wanted) for name, *version in parts for wanted in version[:1] or versions.get(name, [])}
        graphs.append((packages, uses))
    (old, _), (new, _) = graphs
    found = {}
    for packages, uses in graphs:
        if names is None:
            start = {key for key in packages if old.get(key) != new.get(key)}
        else:
            start = _reach({key for key in packages if key[0] in names}, uses if below else {})
        users = {}
        for key, used in uses.items():
            for package in used:
                users.setdefault(package, set()).add(key)
        # A crate of the workspace passes the change on to its dependants by the crate rule.
        outside = {key: users.get(key, set()) for key in packages if key[0] not in members}
        for key in sorted(start):
            for name, _ in _reach({key}, outside):
                if name in members:
                    found.setdefault(name, key[0])
    return found


def _reach(start, edges):
    seen, queue = set(start), list(start)
    while queue:
        for key in edges.get(queue.pop(), ()):
            if key not in seen:
                seen.add(key)
                queue.append(key)
    return seen


class Plan:
    def __init__(self, workspace):
        self.workspace = workspace
        self.everything = None
        # crate -> {target or ALL: why}
        self.selected = {}
        # The crates whose code changes, not only their tests: what the check of the app builds.
        self.built = set()

    def select_everything(self, why):
        self.everything = self.everything or why

    def tests(self, crate, why, target=ALL):
        self.selected.setdefault(crate, {}).setdefault(target, why)

    def crate(self, crate, why):
        built, tested = self.workspace.dependants(crate)
        self.built |= built
        for name in sorted(built | tested):
            self.tests(name, why if name == crate else f"uses {crate}: {why}")

    def targets(self):
        """package -> the selected targets, every one by its name; of a test binary with areas also single modules."""
        known = self.workspace.targets
        if self.everything:
            return {name: sorted(targets) for name, targets in sorted(known.items())}
        return {
            name: sorted(known[name] if ALL in chosen else chosen)
            for name, chosen in sorted(self.selected.items())
        }

    def has(self, package, target=None, test=None):
        """Whether the plan runs `test` of `target` (see `targets`) of `package`."""
        if self.everything:
            return True
        chosen = self.selected.get(package, {})
        if target is None or ALL in chosen or target in chosen:
            return bool(chosen)
        return test is not None and f"{target}:{test.split('::')[0]}" in chosen

    def jobs(self, rules):
        """The jobs of ci.yml that have something to run."""
        needed = set()
        for job, runs in rules["jobs"].items():
            if self.everything:
                needed.add(job)
            elif "builds" in runs:
                needed |= {job} if self.built & set(runs["builds"]) else set()
            elif "list" in runs:
                lines = (ROOT / runs["list"]).read_text("utf-8").splitlines()
                keys = [line.split("#")[0].split() for line in lines]
                needed |= {job} if any(self.has(*k[0].split(":"), k[1]) for k in keys if k) else set()
            else:
                packages = runs.get("packages") or self.workspace.targets.keys() - set(runs["except"])
                ignored = {tuple(name.split(":")) for name in runs.get("ignore", [])}
                found = {(name, target) for name in packages for target in self.selected.get(name, {})}
                needed |= {job} if found - ignored else set()
        return sorted(needed)


def _dependencies(manifest):
    """Every dependency entry of a Cargo.toml, by where it stands."""
    found = {}
    tables = [("", manifest), *manifest.get("target", {}).items(), ("workspace", manifest.get("workspace", {}))]
    for where, table in tables:
        for kind in ("dependencies", "dev-dependencies", "build-dependencies"):
            for name, entry in table.get(kind, {}).items():
                package = entry.get("package", name) if isinstance(entry, dict) else name
                found[(where, kind, name)] = (package, entry)
    return found


def _without_dependencies(manifest):
    kinds = ("dependencies", "dev-dependencies", "build-dependencies")
    left = {key: value for key, value in manifest.items() if key not in kinds and key != "target"}
    if "workspace" in left:
        left["workspace"] = {k: v for k, v in left["workspace"].items() if k != "dependencies"}
    return left


def changed_dependencies(old, new):
    """The packages whose entry differs between two versions of a Cargo.toml, and whether more than that differs."""
    more = _without_dependencies(old) != _without_dependencies(new)
    old, new = _dependencies(old), _dependencies(new)
    return {(old.get(key) or new[key])[0] for key in old.keys() | new.keys() if old.get(key) != new.get(key)}, more


def make_plan(files, workspace, rules, before=lambda path: None, after=lambda path: None):
    """The plan for the changed `files`. `before` and `after` give the text of a file, or None where it is not there or
    not known."""
    plan = Plan(workspace)
    try:
        _select(plan, sorted(set(files)), rules, before, after)
    except tomllib.TOMLDecodeError as error:
        plan.select_everything(f"a Cargo file that cannot be read: {error}")
    return plan


def _select(plan, files, rules, before, after):
    workspace = plan.workspace
    if not files:
        plan.select_everything("no changed files given")
    members = set(workspace.targets)
    locks = before("Cargo.lock"), after("Cargo.lock")
    for path in files:
        if matches(path, rules["everything"]["paths"]):
            plan.select_everything(path)
            continue
        known = False
        for rule in rules["input"]:
            if matches(path, rule["paths"]):
                known = True
                for crate in rule.get("crates", []):
                    plan.crate(crate, path)
                for name in rule.get("tests", []):
                    crate, _, target = name.partition(":")
                    plan.tests(crate, path, target or ALL)
        owner = workspace.owner(path)
        if path == "Cargo.lock":
            if None in locks:
                plan.select_everything("Cargo.lock, and nothing to compare it with")
            else:
                for member, package in lock_users(*locks, members).items():
                    plan.crate(member, f"Cargo.lock changes {package}")
        elif path == "Cargo.toml" or (owner and path == f"{workspace.folders[owner]}/Cargo.toml"):
            texts = before(path), after(path)
            if None in texts or None in locks:
                plan.select_everything(f"{path}, and nothing to compare it with")
                continue
            manifests = [tomllib.loads(text) for text in texts]
            packages, more = changed_dependencies(*manifests)
            if more and (not owner or manifests[0].get("features") != manifests[1].get("features")):
                plan.select_everything(f"{path}, in more than its dependencies")
                continue
            if owner:
                plan.crate(owner, path)
            # A feature that one crate turns on, of a package or of what the package uses, is on for all crates that are
            # built with it.
            for package in packages & members:
                plan.crate(package, f"{path} changes how it is used")
            for member, package in lock_users(*locks, members, packages - members).items():
                plan.crate(member, f"{path} can change the features of {package}")
        elif owner:
            inside = path.removeprefix(workspace.folders[owner] + "/")
            _crate_file(plan, owner, inside, path)
        elif not known and not matches(path, rules["nothing"]["paths"]):
            plan.select_everything(path)


def outside(path, rules):
    """The single test targets that read a file of the list `nothing`, such as a page of the documentation; none when no
    test does. None for any other file: that a test reads Cargo.toml does not say that it does nothing else."""
    if path.startswith("crates/") or not matches(path, rules["nothing"]["paths"]):
        return None
    found = [rule for rule in [*rules["input"], rules["everything"]] if matches(path, rule["paths"])]
    tests = sorted({name for rule in found for name in rule.get("tests", ["all"])})
    return None if any("crates" in rule for rule in found) or not all(":" in name for name in tests) else tests


def _crate_file(plan, crate, inside, path):
    workspace = plan.workspace
    folders = inside.split("/")
    if folders[0] in ("benches", "examples"):
        return plan.tests(crate, path)
    if folders[0] != "tests" or not inside.endswith(".rs") or "fixtures" in folders:
        # Data of the tests as well: tests and test helpers of other crates read it.
        return plan.crate(crate, path)
    name = folders[-1].removesuffix(".rs")
    if len(folders) == 2:
        # Deleted: nothing to run.
        return plan.tests(crate, path, name) if name in workspace.targets[crate] else None
    if len(folders) == 3 and (crate, folders[1]) in workspace.areas:
        return plan.tests(crate, path, folders[1] if name == "main" else f"{folders[1]}:{name}")
    return plan.tests(crate, path)


def changed_files(base):
    """The files that differ between `base` and this checkout, new and not committed ones included."""
    names = git("diff", "--name-only", "--no-renames", "-z", base).split("\0")
    return [name for name in names + git("ls-files", "-o", "--exclude-standard", "-z").split("\0") if name]


def read_after(path):
    file = ROOT / path
    return file.read_text("utf-8") if file.is_file() else None


def plan_against(base, rules, workspace=None):
    """The plan for what differs between the commit `base` and this checkout."""
    return make_plan(
        changed_files(base), workspace or Workspace.read(), rules,
        before=functools.cache(lambda path: git("show", f"{base}:{path}", check=False)), after=read_after,
    )


def as_json(plan, rules):
    targets = plan.targets()
    return {
        "everything": plan.everything,
        "jobs": plan.jobs(rules),
        "targets": targets,
        "reasons": {} if plan.everything else plan.selected,
    }


def as_markdown(plan, rules):
    targets, known = plan.targets(), plan.workspace.targets
    total = sum(map(len, known.values()))
    count = sum(len({t if t.startswith("bin:") else t.split(":")[0] for t in chosen}) for chosen in targets.values())
    lines = [f"{count} of {total} test targets in {len(targets)} of {len(known)} crates."]
    skipped = sorted(rules["jobs"].keys() - set(plan.jobs(rules)))
    if plan.everything:
        return "\n".join([*lines, "", f"Everything, because of `{plan.everything}`."])
    if skipped:
        lines += ["", f"Jobs with nothing to run: {', '.join(skipped)}."]
    lines += ["", "| Crate | Targets | Why |", "| --- | --- | --- |"]
    for name, chosen in sorted(plan.selected.items()):
        if ALL in chosen:
            lines.append(f"| {name} | all {len(known[name])} | {chosen[ALL]} |")
        else:
            lines += [f"| {name} | {target} | {why} |" for target, why in sorted(chosen.items())]
    return "\n".join(lines)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--base", default="origin/main", help="commit to compare with (origin/main)")
    parser.add_argument("--files", type=argparse.FileType(encoding="utf-8"), help="changed files, one a line; - reads them from stdin")
    parser.add_argument("--json", action="store_true", help="print the plan as JSON")
    parser.add_argument(
        "--outside", action="store_true",
        help="for what-to-test.sh: reads `<status> TAB <path>` lines and adds a column: the single tests that read a file of"
        " the list `nothing`, - for none, ? for any other file",
    )
    args = parser.parse_args()
    rules = load_rules()
    if args.outside:
        for line in sys.stdin.read().split("\n"):
            if path := line.partition("\t")[2]:
                tests = outside(path, rules)
                print(line, "?" if tests is None else " ".join(tests) or "-", sep="\t")
        return
    if args.files:
        plan = make_plan([line.rstrip("\n") for line in args.files if line.strip()], Workspace.read(), rules)
    else:
        plan = plan_against(git("merge-base", args.base, "HEAD").strip(), rules)
    print(json.dumps(as_json(plan, rules), indent=1, sort_keys=True) if args.json else as_markdown(plan, rules))


if __name__ == "__main__":
    main()
