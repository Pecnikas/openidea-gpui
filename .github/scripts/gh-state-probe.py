"""Temporary (not for main): run the tests' fake gh several times side by side, as the GitHub Accounts page
does (two calls per account, accounts in parallel), and count the calls that fail. `old` is main's fake_gh.py."""
import json
import os
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor


def run(script, rounds=40, width=6):
    folder = tempfile.mkdtemp()
    state = os.path.join(folder, "gh-state.json")
    with open(state, "w") as f:
        json.dump({"accounts": [{"login": "alice", "active": True}, {"login": "bob"}, {"login": "carol"}]}, f)
    env = dict(os.environ, FAKE_GH_STATE=state)
    failures = {}

    def call(i):
        user = ["alice", "bob", "carol"][i % 3]
        done = subprocess.run([sys.executable, script, "auth", "token", "--user", user], env=env,
                              capture_output=True, text=True)
        return done.returncode, done.stderr.strip().splitlines()[-1:] if done.returncode else []

    with ThreadPoolExecutor(width) as pool:
        for _ in range(rounds):
            for code, last in pool.map(call, range(width)):
                if code:
                    key = last[0][:160] if last else f"exit {code}"
                    failures[key] = failures.get(key, 0) + 1
    return rounds * width, failures


for name, script in (("old", sys.argv[1]), ("new", sys.argv[2])):
    total, failures = run(script)
    print(f"{name}: {sum(failures.values())} of {total} calls failed")
    for message, n in sorted(failures.items(), key=lambda kv: -kv[1]):
        print(f"  {n}x {message}")
