#!/usr/bin/env python3
"""Tests of plan.py and check.py on a small workspace: python3 scripts/test-selection/test_plan.py"""

import unittest

import check
import plan as planner

RULES = {
    "nothing": {"paths": ["docs/**", "*.md"]},
    "everything": {"paths": ["settings.toml"]},
    "input": [{"paths": ["languages/**"], "crates": ["low"]}, {"paths": ["samples/**"], "tests": ["top:smoke"]}],
    "jobs": {"top": {"packages": ["top"]}, "rest": {"except": ["top"], "ignore": ["low:lists"]}, "app": {"builds": ["top"]}},
}


def workspace():
    def package(name, uses, tests, areas=()):
        folder = f"/w/crates/{name}"
        targets = [{"name": name, "kind": ["lib"], "src_path": f"{folder}/src/lib.rs"}]
        targets += [{"name": t, "kind": ["test"], "src_path": f"{folder}/tests/{t}.rs"} for t in tests]
        targets += [{"name": t, "kind": ["test"], "src_path": f"{folder}/tests/{t}/main.rs"} for t in areas]
        dependencies = [{"name": n, "kind": kind} for n, kind in uses.items()]
        return {"name": name, "manifest_path": f"{folder}/Cargo.toml", "targets": targets, "dependencies": dependencies}

    # top -> middle -> low, tool -(tests)-> middle, user -> tool
    return planner.Workspace({"packages": [
        package("low", {"serde": None}, ["lists", "own"]),
        package("middle", {"low": None}, ["one", "two"]),
        package("top", {"middle": "build"}, ["smoke"], areas=["vcs"]),
        package("tool", {"middle": "dev"}, []),
        package("user", {"tool": None}, []),
    ]}, root="/w")


LOCK = """
[[package]]
name = "low"
version = "1.0.0"
dependencies = ["serde"]
[[package]]
name = "tool"
version = "1.0.0"
dependencies = ["rand 2.0.0", "middle"]
[[package]]
name = "middle"
version = "1.0.0"
dependencies = ["low"]
[[package]]
name = "serde"
version = "1.0.0"
checksum = "aa"
dependencies = ["rand 1.0.0"]
[[package]]
name = "rand"
version = "1.0.0"
checksum = "bb"
[[package]]
name = "rand"
version = "2.0.0"
checksum = "cc"
"""


class PlanTest(unittest.TestCase):
    def plan(self, *files, before=None, after=None):
        before, after = before or {}, after or {}
        return planner.make_plan(list(files), workspace(), RULES, before.get, after.get)

    def selected(self, *files, **texts):
        plan = self.plan(*files, **texts)
        return planner.ALL if plan.everything else {name: sorted(targets) for name, targets in plan.selected.items()}

    def test_a_crate_selects_what_it_is_built_into_and_what_tests_with_it(self):
        everywhere = [planner.ALL]
        self.assertEqual(self.selected("crates/middle/src/lib.rs"), dict.fromkeys(["middle", "top", "tool"], everywhere))
        self.assertEqual(self.selected("crates/tool/src/a/b.rs"), dict.fromkeys(["tool", "user"], everywhere))
        self.assertEqual(self.selected("crates/middle/data/x.json").keys(), {"middle", "top", "tool"})

    def test_a_test_file_selects_itself(self):
        self.assertEqual(self.selected("crates/middle/tests/two.rs"), {"middle": ["two"]})
        self.assertEqual(self.selected("crates/top/tests/vcs/svn.rs"), {"top": ["vcs:svn"]})
        self.assertEqual(self.selected("crates/top/tests/vcs/main.rs"), {"top": ["vcs"]})
        self.assertEqual(self.selected("crates/middle/tests/deleted.rs"), {})

    def test_shared_test_code_selects_the_tests_of_its_crate(self):
        for path in ("crates/low/tests/common/mod.rs", "crates/low/tests/own/part.rs", "crates/low/benches/b.rs"):
            self.assertEqual(self.selected(path), {"low": [planner.ALL]}, path)

    def test_data_of_tests_selects_the_dependants_as_well(self):
        for path in ("crates/low/tests/fixtures/a.json", "crates/low/tests/fixtures/plugin/src/lib.rs"):
            self.assertEqual(self.selected(path).keys(), {"low", "middle", "top", "tool"}, path)

    def test_files_outside_the_crates_follow_the_rules(self):
        self.assertEqual(self.selected("languages/go.toml").keys(), {"low", "middle", "top", "tool"})
        self.assertEqual(self.selected("samples/a/b.txt"), {"top": ["smoke"]})
        self.assertEqual(self.selected("docs/a/b.md", "README.md"), {})

    def test_what_nobody_knows_selects_everything(self):
        for path in ("new.txt", "crates/gone/src/lib.rs", "scripts/a.md", "Cargo.lock", "Cargo.toml", "crates/low/Cargo.toml"):
            self.assertEqual(self.selected("docs/a.md", path), planner.ALL, path)
        self.assertEqual(self.selected(), planner.ALL)

    def test_a_file_may_be_known_to_reach_everything(self):
        self.assertEqual(self.selected("docs/a.md", "settings.toml"), planner.ALL)

    def test_the_lock_file_selects_the_users_of_what_changed(self):
        def locked(before, after):
            files = {"before": {"Cargo.lock": LOCK}, "after": {"Cargo.lock": LOCK.replace(before, after)}}
            return self.selected("Cargo.lock", **files).keys()

        self.assertEqual(locked("bb", "dd"), {"low", "middle", "top", "tool"})
        self.assertEqual(locked("cc", "dd"), {"tool", "user"})

    def manifest(self, path, before, after):
        return self.selected(
            path, before={path: before, "Cargo.lock": LOCK}, after={path: after, "Cargo.lock": LOCK}
        )

    def test_a_manifest_selects_its_crate_and_who_shares_the_features(self):
        tool = "crates/tool/Cargo.toml"
        got = self.manifest(tool, "[dependencies]", '[dependencies.rand]\nversion = "2"\nfeatures = ["std"]')
        # `rand` stands for both versions.
        self.assertEqual(got.keys(), {"low", "middle", "top", "tool", "user"})
        got = self.manifest(tool, "[dependencies]", "[dependencies.middle]\npath = '../middle'\nfeatures = ['x']")
        self.assertEqual(got.keys(), {"middle", "top", "tool", "user"})
        self.assertEqual(self.manifest(tool, "", "[lints]\nworkspace = true").keys(), {"tool", "user"})
        self.assertEqual(self.manifest(tool, "", "[features]\nx = []"), planner.ALL)
        self.assertEqual(self.manifest(tool, "", "[broken"), planner.ALL)

    def test_the_root_manifest_selects_the_users_of_a_dependency_or_everything(self):
        old, new = ('[workspace.dependencies]\nserde = "1"\n', '[workspace.dependencies]\nserde = "2"\n')
        self.assertEqual(self.manifest("Cargo.toml", old, new).keys(), {"low", "middle", "top", "tool"})
        self.assertEqual(self.manifest("Cargo.toml", old, old + "[profile.dev]\ndebug = 0"), planner.ALL)

    def test_has_knows_targets_and_modules(self):
        plan = self.plan("crates/top/tests/vcs/svn.rs", "crates/middle/tests/two.rs")
        self.assertTrue(plan.has("top", "vcs", "svn::commits"))
        self.assertFalse(plan.has("top", "vcs", "git::commits"))
        self.assertFalse(plan.has("top", "smoke", "svn::commits"))
        self.assertTrue(plan.has("middle", "two", "a_test"))
        self.assertFalse(plan.has("middle", "lib", "a_test"))
        self.assertTrue(self.plan("unknown").has("low", "lib", "a_test"))

    def test_outside_names_only_single_targets(self):
        rules = {**RULES, "input": [*RULES["input"], {"paths": ["docs/page.md"], "tests": ["low:lists"]}, {"paths": ["docs/all.md"], "tests": ["low"]}, {"paths": ["Cargo.toml"], "tests": ["low:lists"]}]}
        for path, tests in (
            ("docs/page.md", ["low:lists"]), ("docs/other.md", []), ("README.md", []),
            ("docs/all.md", None), ("samples/a", None), ("Cargo.toml", None), ("Cargo.lock", None), ("languages/go.toml", None), ("settings.toml", None), ("new.txt", None), ("crates/low/a.md", None),
        ):
            self.assertEqual(planner.outside(path, rules), tests, path)

    def test_jobs(self):
        self.assertEqual(self.plan("crates/tool/src/lib.rs").jobs(RULES), ["rest"])
        self.assertEqual(self.plan("crates/low/src/lib.rs").jobs(RULES), ["app", "rest", "top"])
        self.assertEqual(self.plan("crates/top/tests/smoke.rs").jobs(RULES), ["top"])
        self.assertEqual(self.plan("crates/low/tests/lists.rs").jobs(RULES), [])
        self.assertEqual(self.plan("unknown").jobs(RULES), ["app", "rest", "top"])


class CheckTest(unittest.TestCase):
    FILES = {
        "crates/low/src/lib.rs": 'include_str!("../../../languages/go.toml"); include_str!("../data/own.txt")',
        "crates/top/tests/smoke.rs": "",
        "settings.toml": "", "languages/go.toml": "", "samples/a/b.txt": "", "docs/a.md": "", "README.md": "", "other/a.txt": "",
    }

    def problems(self, file="crates/top/src/lib.rs", text="", rules=RULES):
        files = {**self.FILES, file: text}
        return check.problems(workspace(), rules, files, files.get)

    def test_known_reads_pass(self):
        self.assertEqual(self.problems(), [])
        self.assertEqual(self.problems(text='Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples")'), [])
        self.assertEqual(self.problems(text='join("../outside.txt");\n // include_str!("../../../other/a.txt")'), [])

    def test_a_read_of_what_reaches_everything_passes(self):
        self.assertEqual(self.problems(text='include_str!("../../../settings.toml")'), [])

    def test_unknown_reads_fail(self):
        for text in (
            'include_bytes!("../../../other/a.txt")',
            'concat!(env!("CARGO_MANIFEST_DIR"), "/../../other/a.txt")',
            'Path::new(env!("CARGO_MANIFEST_DIR"))\n    .join("../../other")\n    .join(name)',
            'Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../other/{name}/x"))',
            'Path::new(&var("CARGO_MANIFEST_DIR")).join("../..").join("other")',
            'manifest_dir.join("../../other")',
            '#[path = "../../../other/a.txt"] mod a;',
            'bindgen!({ world: "w", path: "../../other" });',
        ):
            self.assertEqual(len(self.problems("crates/low/src/new.rs", text)), 1, text)

    def test_a_module_outside_the_crates_is_followed(self):
        files = {**self.FILES, "crates/top/src/lib.rs": '#[path = "../../../samples/a/replay.rs"] mod replay;',
                 "samples/a/replay.rs": 'Path::new(env!("CARGO_MANIFEST_DIR")).join("../../other")'}
        wrong = check.problems(workspace(), RULES, files, files.get)
        self.assertEqual(len(wrong), 1, wrong)
        self.assertIn("other", wrong[0])

    def test_a_read_against_the_dependencies_fails(self):
        wrong = self.problems("crates/low/src/new.rs", 'include_str!("../../top/tests/smoke.rs")')
        self.assertEqual(len(wrong), 1, wrong)

    def test_a_computed_path_has_to_be_listed_and_its_files_covered(self):
        text = 'let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");'
        self.assertEqual(len(self.problems(text=text)), 1)
        for glob, count in (("samples/**", 0), ("other/**", 1), ("gone/**", 1)):
            rules = {**RULES, "computed": [{"file": "crates/top/src/lib.rs", "reads": [glob]}]}
            self.assertEqual(len(self.problems(text=text, rules=rules)), count, glob)
        rules = {**RULES, "computed": [{"file": "crates/top/src/lib.rs", "reads": ["samples/**"]}]}
        self.assertEqual(len(self.problems(rules=rules)), 1, "an entry nobody needs")

    def test_what_the_plan_ignores_is_run_by_the_job_lists(self):
        workflow = """jobs:
  lists:
    steps:
      - run: cargo test --locked -p low --test lists --test more
  other:
    steps:
      - run: cargo test -p low --test own
"""
        for names, missing in ((["low:lists", "low:more"], []), (["low:lists", "low:own"], ["low:own"]), (["top:lists"], ["top:lists"])):
            self.assertEqual(check.unlisted({"jobs": {"rest": {"ignore": names}}}, workflow), missing)
        self.assertEqual(check.unlisted(RULES, "jobs:\n"), ["low:lists"])


if __name__ == "__main__":
    unittest.main()
