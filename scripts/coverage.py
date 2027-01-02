#!/usr/bin/env python3
"""Coverage of a crate by its own tests: `mise run coverage [crate...]`, see docs/en/contribute/testing/coverage.mdx.

Builds the tests of each crate one target at a time with cargo-llvm-cov's instrumentation, runs them, and keeps of each
only the lines it ran, because the instrumented binaries of a large crate do not fit on a disk together.
"""

import argparse
import glob
import json
import os
import re
import shutil
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
# Memory for each parallel rustc, in GB. cargo starts ide-gpui while rustc still works on ide-host, and each takes
# up to 8.
RUSTC_GB = {"ide-gpui": 8, "ide-host": 4}
DEFAULT_RUSTC_GB = 2.5
# Seconds after which a test is given up, as in .config/nextest.toml.
TEST_TIMEOUT = 600


def fail(message):
    sys.exit(f"coverage: {message}")


def output(*command, **options):
    return subprocess.run(command, cwd=ROOT, check=True, stdout=subprocess.PIPE, text=True, **options).stdout


def memory_gb():
    try:
        return os.sysconf("SC_PAGE_SIZE") * os.sysconf("SC_PHYS_PAGES") / 2**30
    except (ValueError, OSError):
        return 16


def jobs(crate):
    return max(1, min(os.cpu_count() or 1, int(memory_gb() / RUSTC_GB.get(crate, DEFAULT_RUSTC_GB))))


def llvm_tools():
    """The folder of llvm-cov and llvm-profdata that belong to the toolchain."""

    def find():
        return glob.glob(os.path.join(sysroot, "lib/rustlib/*/bin/llvm-cov*"))

    sysroot = output("rustc", "--print", "sysroot").strip()
    if not find():
        subprocess.run(["rustup", "component", "add", "llvm-tools"], cwd=ROOT, check=True)
    found = find()
    if not found:
        fail("the toolchain has no llvm-cov: rustup component add llvm-tools")
    return os.path.dirname(found[0])


def tool(tools, name):
    return shutil.which(name, path=tools) or fail(f"no {name} in {tools}")


# --- What is test code ------------------------------------------------------------------------------------------------

# `#[cfg(test)]`, `#[cfg(all(test, unix))]` and the helpers for other crates, `#[cfg(feature = "testing")]`.
CFG_TEST = re.compile(r'^(\s*)#\[cfg\((?:(?:all|any)\()?(?:test\b|feature = "test)')
MODULE_FILE = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+);")
PATH_ATTRIBUTE = re.compile(r'^\s*#\[path = "([^"]+)"\]')
FUNCTION = re.compile(r'(?:pub(?:\([^)]*\))? |default |const |async |unsafe |extern "[^"]*" )*fn (\w+)')


def test_lines(path, lines):
    """The lines of `path` under `#[cfg(test)]`, and the module files it declares there."""
    skipped, files = set(), []
    index = 0
    while index < len(lines):
        found = CFG_TEST.match(lines[index])
        if not found:
            index += 1
            continue
        start, indent, named = index, found[1], None
        index += 1
        while index < len(lines) and lines[index].lstrip().startswith("#["):
            attribute = PATH_ATTRIBUTE.match(lines[index])
            named = attribute[1] if attribute else named
            index += 1
        if index == len(lines):
            break
        module = MODULE_FILE.match(lines[index])
        if module:
            folder, base = os.path.split(path)
            stem = base[: -len(".rs")]
            inside = folder if stem in ("lib", "main", "mod") else os.path.join(folder, stem)
            if named:
                files.append(os.path.normpath(os.path.join(folder, named)))
            else:
                files += [os.path.join(inside, module[1] + ".rs"), os.path.join(inside, module[1]) + os.sep]
        # rustfmt ends an item with a brace or a semicolon at the indentation it started with.
        while index < len(lines) and not (
            lines[index].startswith((indent + "}", indent + ")")) or lines[index].rstrip().endswith(";")
            and len(lines[index]) - len(lines[index].lstrip()) == len(indent)
            or lines[index].startswith(indent) and lines[index].rstrip().endswith("{}")
        ):
            index += 1
        skipped.update(range(start + 1, index + 2))
        index += 1
    return skipped, files


class Sources:
    """The product files of a crate with the lines that are not test code."""

    def __init__(self, folder):
        self.lines, self.skipped = {}, {}
        declared = []
        for path in glob.glob(os.path.join(folder, "src/**/*.rs"), recursive=True):
            with open(path, encoding="utf-8") as file:
                self.lines[path] = file.read().split("\n")
            self.skipped[path], files = test_lines(path, self.lines[path])
            if any(line.startswith("#![cfg(test)]") for line in self.lines[path][:30]):
                files.append(path)
            declared += files
        for path in list(self.lines):
            stem = path[: -len(".rs")] + os.sep
            if any(path == d or d.endswith(os.sep) and path.startswith(d) or d == path[:-3] for d in declared) or any(
                stem.startswith(d[: -len(".rs")] + os.sep) for d in declared if d.endswith(".rs")
            ):
                del self.lines[path]

    def product(self, path, line):
        return path in self.lines and line not in self.skipped[path]

    def text(self, path, line, column):
        return self.lines[path][line - 1][column - 1 :]

    def name(self, path, line, column=None):
        """The name of the function that starts there, or None for a closure."""
        text = self.lines[path][line - 1]
        found = FUNCTION.match(text.lstrip() if column is None else text[column - 1 :])
        return found and found[1]


# --- What ran ---------------------------------------------------------------------------------------------------------


def line_counts(segments):
    """Executions by line, as llvm-cov's own line table counts them, from the segments of a file."""
    counts = {}
    by_line = {}
    for segment in segments:
        by_line.setdefault(segment[0], []).append(segment)
    wrapped = None
    if not segments:
        return counts
    for line in range(segments[0][0], segments[-1][0] + 1):
        here = by_line.get(line, [])
        # line, column, count, has count, is region entry, is gap
        entries = [s for s in here if s[3] and s[4] and not s[5]]
        skipped = here and not here[0][3] and here[0][4]
        if not skipped and (entries or wrapped and wrapped[3]):
            counts[line] = max([s[2] for s in entries] + ([wrapped[2]] if wrapped and wrapped[3] else []))
        if here:
            wrapped = here[-1]
    return counts


def measured(export, sources):
    """`{file: {line: executions}}` and `{(file, line): (executions, last line)}` of the product code in `export`."""
    data = export["data"][0]
    lines, functions = {}, {}
    for file in data["files"]:
        path = file["filename"]
        if path in sources.lines:
            counts = {n: c for n, c in line_counts(file["segments"]).items() if sources.product(path, n)}
            if counts:
                lines[path] = counts
    records = {}
    for function in data["functions"]:
        path, first = function["filenames"][0], function["regions"][0]
        if sources.product(path, first[0]):
            # One function has a record for each set of its type parameters.
            key = path, first[0], first[1]
            count = max(function["count"], records.get(key, (0,))[0])
            end = max(region[2] for region in function["regions"] if region[5] == 0)
            records[key] = count, end, (path, first[2], first[3] + 1)
    for (path, line, column), (count, end, body) in records.items():
        if sources.name(path, line, column):
            # The body of an `async fn` has a record of its own, which starts after the signature.
            if sources.text(path, *body[1:]).startswith("{") and body in records:
                count, end, _ = records[body]
            functions[path, line] = count, end
    return lines, functions


def percent(covered, total):
    return f"{100 * covered / total:5.1f} %" if total else "      –"


def report(crate, sources, lines, functions, limit):
    def row(name, lines_here, functions_here):
        ran = sum(1 for count in lines_here if count)
        called = sum(1 for count in functions_here if count)
        print(
            f"{percent(ran, len(lines_here))} {len(lines_here) - ran:7} {percent(called, len(functions_here))}"
            f" {len(functions_here) - called:7}  {name}"
        )

    print(f"\n{crate}: coverage by its own tests\n\n  lines  missed functions  missed  file")
    by_missed = sorted(lines, key=lambda path: -sum(1 for count in lines[path].values() if not count))
    shown = [path for path in by_missed if not all(lines[path].values())]
    for path in shown:
        here = [value[0] for key, value in functions.items() if key[0] == path]
        row(os.path.relpath(path, ROOT), list(lines[path].values()), here)
    if len(shown) < len(lines):
        print(f"    and {len(lines) - len(shown)} files without a missed line")
    row("total", [c for counts in lines.values() for c in counts.values()], [value[0] for value in functions.values()])

    missed = [(last - line + 1, path, line) for (path, line), (count, last) in functions.items() if not count]
    missed.sort(key=lambda entry: (-entry[0], entry[1:]))
    print(f"\n{len(missed)} functions never ran" + (f", the {limit} longest:" if len(missed) > limit else ":"))
    for length, path, line in missed[:limit]:
        print(f"  {length:4} lines  {os.path.relpath(path, ROOT)}:{line}  {sources.name(path, line)}")


# --- Build and run ----------------------------------------------------------------------------------------------------


class Measurement:
    def __init__(self, crate, folder, work, tools, arguments):
        self.crate, self.folder, self.work, self.tools = crate, folder, work, tools
        self.arguments = arguments
        self.sources = Sources(folder)
        self.lines, self.functions = {}, {}
        self.failed = []
        # The wrapper instruments the crates of the workspace and leaves the dependencies and vendor/ alone.
        self.build_environment = dict(os.environ)
        for line in output("cargo", "llvm-cov", "show-env", "--sh", stderr=subprocess.DEVNULL).splitlines():
            found = re.match(r"export (\w+)=(.*)$", line)
            if found:
                self.build_environment[found[1]] = found[2].strip("'")
        self.build_environment.update(
            CARGO_TARGET_DIR=os.path.join(ROOT, "target", "coverage"),
            CARGO_INCREMENTAL="0",
            CARGO_PROFILE_DEV_DEBUG="0",
            CARGO_PROFILE_DEV_STRIP="debuginfo",
            # Build scripts and procedural macros are instrumented too; their counters are of no use.
            LLVM_PROFILE_FILE=os.devnull,
        )

    def measure(self, name, target):
        """Builds the test target that cargo's flags `target` name, runs it and deletes it."""
        build = ["cargo", "test", "--locked", "-p", self.crate, *target, "--no-run", f"-j{jobs(self.crate)}"]
        built = subprocess.run(
            [*build, "--message-format=json-render-diagnostics"],
            cwd=ROOT,
            env=self.build_environment,
            stdout=subprocess.PIPE,
            text=True,
        )
        if built.returncode:
            self.failed.append(f"{name} (build)")
            return
        artifacts = [json.loads(line) for line in built.stdout.splitlines()]
        made = [a for a in artifacts if a["reason"] == "compiler-artifact" and a["executable"]]
        # Tests may start the programs of the crate, which count as well.
        programs = [a["executable"] for a in made if not a["profile"]["test"]]
        for executable in [a["executable"] for a in made if a["profile"]["test"]]:
            self.run(name, executable, programs)
            if not self.arguments.keep:
                os.remove(executable)

    def run(self, name, executable, programs):
        raw = os.path.join(self.work, "raw")
        shutil.rmtree(raw, ignore_errors=True)
        os.makedirs(raw)
        # The tests start cargo and programs of their own: they get the counters' file and not the build's settings.
        environment = dict(os.environ, CARGO_MANIFEST_DIR=self.folder)
        environment["LLVM_PROFILE_FILE"] = os.path.join(raw, "%8m.profraw")

        def start(*arguments):
            return subprocess.run(
                [executable, *arguments],
                cwd=self.folder,
                env=environment,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
                errors="replace",
                timeout=TEST_TIMEOUT,
            )

        def listed(*arguments):
            lines = start("--list", "--format=terse", *arguments, *self.arguments.filter).stdout.splitlines()
            return {line[: -len(": test")] for line in lines if line.endswith(": test")}

        def one(test):
            try:
                result = start("--exact", test, "--nocapture")
            except subprocess.TimeoutExpired:
                return test, f"no end after {TEST_TIMEOUT} s"
            return test, result.stdout if result.returncode else None

        started = time.time()
        tests = sorted(listed() - listed("--ignored"))
        # Each test is a process, as in nextest: some set what a process has only one of.
        with ThreadPoolExecutor(os.cpu_count()) as pool:
            broken = [(test, text) for test, text in pool.map(one, tests) if text is not None]
        print(f"{self.crate} {name}: {len(tests) - len(broken)} of {len(tests)} passed ({time.time() - started:.0f} s)")
        if broken:
            self.failed += [f"{name} {test}" for test, _ in broken]
            with open(os.path.join(self.work, f"{name}.log"), "w", encoding="utf-8") as log:
                log.writelines(f"=== {test}\n{text}\n" for test, text in broken)
        written = glob.glob(os.path.join(raw, "*.profraw"))
        if written:
            self.add(written, [executable, *programs])
        shutil.rmtree(raw, ignore_errors=True)

    def add(self, written, executables):
        profile = os.path.join(self.work, "profile.profdata")
        # A program killed while it wrote leaves a damaged file, which must not cost the others.
        merge = [tool(self.tools, "llvm-profdata"), "merge", "--failure-mode=all", "-sparse", "-o", profile, *written]
        if subprocess.run(merge).returncode:
            return
        first, *rest = executables
        command = [tool(self.tools, "llvm-cov"), "export", "--format=text", f"--instr-profile={profile}", first]
        command += [argument for name in rest for argument in ("--object", name)]
        # Without this, every file of the standard library and the dependencies is in the answer.
        command += ["--sources", os.path.join(self.folder, "src")]
        exported = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        if exported.returncode:
            # A test file that uses nothing of a library has no map.
            if b"no coverage data found" not in exported.stderr:
                sys.stderr.write(exported.stderr.decode(errors="replace"))
            return
        lines, functions = measured(json.loads(exported.stdout), self.sources)
        for path, counts in lines.items():
            known = self.lines.setdefault(path, {})
            for line, count in counts.items():
                known[line] = max(count, known.get(line, 0))
        for key, (count, end) in functions.items():
            self.functions[key] = max(count, self.functions.get(key, (0,))[0]), end


def changed_crates(base):
    """The crates this branch and the working tree change, against the closest of `main` and the release branches."""
    if not base:
        names = output("git", "for-each-ref", "--format=%(refname:short)", "refs/remotes/origin/main",
                       "refs/remotes/origin/release").split()
        if not names:
            fail("name a crate: there is no origin/main to compare with")
        base = min(names, key=lambda name: int(output("git", "rev-list", "--count", f"{name}..HEAD")))
    start = output("git", "merge-base", base, "HEAD").strip()
    files = output("git", "diff", "--name-only", start).splitlines()
    return sorted({file.split("/")[1] for file in files if file.startswith("crates/") and file.endswith(".rs")})


def main():
    parser = argparse.ArgumentParser(prog="mise run coverage", description=__doc__.splitlines()[0])
    parser.add_argument("crates", nargs="*", help="default: the crates your branch changes")
    parser.add_argument("--base", help="the branch to compare with, for the default of the crates")
    parser.add_argument("--lib", action="store_true", help="only the unit tests")
    parser.add_argument("--test", action="append", default=[], metavar="NAME", help="only this integration test")
    parser.add_argument("--filter", action="append", default=[], help="only the tests whose name contains this")
    parser.add_argument("--limit", type=int, default=40, help="how many uncovered functions to list (default: 40)")
    parser.add_argument("--keep", action="store_true", help="keep the test binaries: faster again, needs the disk")
    arguments = parser.parse_args()

    if not shutil.which("cargo-llvm-cov"):
        fail("cargo-llvm-cov is missing: run this through `mise run coverage`, which installs it")
    tools = llvm_tools()
    metadata = json.loads(output("cargo", "metadata", "--format-version=1", "--no-deps"))
    packages = {package["name"]: package for package in metadata["packages"]}
    crates = arguments.crates or changed_crates(arguments.base)
    if not crates:
        fail("your branch changes no crate: name one")
    for crate in crates:
        if crate not in packages:
            fail(f"no crate {crate}")
    known = {target["name"] for crate in crates for target in packages[crate]["targets"] if "test" in target["kind"]}
    for name in arguments.test:
        if name not in known:
            fail(f"no integration test {name} in {', '.join(crates)}")
    if "ide-gpui" in crates and sys.platform == "linux" and not os.environ.get("DISPLAY"):
        # One X server for the whole run: one for each test would cost seconds, and two could pick the same number.
        if not shutil.which("xvfb-run"):
            fail("the tests of ide-gpui need a display or xvfb-run")
        again = [sys.executable, os.path.abspath(__file__), *sys.argv[1:]]
        os.execvp("xvfb-run", ["xvfb-run", "--auto-servernum", *again])
    failed = []
    for crate in crates:
        folder = os.path.dirname(packages[crate]["manifest_path"])
        work = os.path.join(ROOT, "target", "coverage", "report", crate)
        shutil.rmtree(work, ignore_errors=True)
        os.makedirs(work)
        measurement = Measurement(crate, folder, work, tools, arguments)
        targets = packages[crate]["targets"]
        everything = not (arguments.lib or arguments.test)
        if (arguments.lib or everything) and any("lib" in target["kind"] for target in targets):
            measurement.measure("lib", ["--lib"])
        for target in targets:
            kind, name = target["kind"][0], target["name"]
            if kind == "bin" and everything:
                measurement.measure(f"bin {name}", ["--bin", name])
            if kind == "test" and (everything or name in arguments.test):
                measurement.measure(name, ["--test", name])
        if not measurement.lines:
            fail(f"no test of {crate} ran")
        report(crate, measurement.sources, measurement.lines, measurement.functions, arguments.limit)
        failed += [f"{crate} {name}" for name in measurement.failed]
    if failed:
        print("\nfailed, so what they cover may be missing above: " + ", ".join(failed))
        print("output: target/coverage/report/<crate>/<target>.log")
        sys.exit(1)


if __name__ == "__main__":
    main()
