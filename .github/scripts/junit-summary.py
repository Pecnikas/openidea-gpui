#!/usr/bin/env python3
"""Usage: junit-summary.py <title> <folder with JUnit files>

Writes the counts, the failed tests and the slowest ones as Markdown. Fails when no test ran.
"""
import pathlib
import sys
import xml.etree.ElementTree as ElementTree

title, folder = sys.argv[1], pathlib.Path(sys.argv[2])
tests = []
for file in sorted(folder.glob("*.xml")):
    for suite in ElementTree.parse(file).getroot().iter("testsuite"):
        for case in suite.iter("testcase"):
            failed = case.find("failure") is not None or case.find("error") is not None
            tests.append((f"{suite.get('name')} {case.get('name')}", float(case.get("time", 0)), failed))
failures = [test for test in tests if test[2]]
print(f"### {title}: {len(tests) - len(failures)} of {len(tests)} tests passed\n")
if failures:
    print("| Failed | Seconds |\n| --- | ---: |")
    for name, seconds, _ in failures:
        print(f"| `{name}` | {seconds:.1f} |")
    print()
if tests:
    print("<details><summary>The slowest tests</summary>\n\n| Test | Seconds |\n| --- | ---: |")
    for name, seconds, _ in sorted(tests, key=lambda test: -test[1])[:10]:
        print(f"| `{name}` | {seconds:.1f} |")
    print("\n</details>\n")
sys.exit(0 if tests else "no test ran")
