#!/usr/bin/env python3
"""A stand-in for the GitHub CLI: answers the `gh` calls of the GitHub views from a JSON state file.

FAKE_GH_STATE names the file:
  accounts: [{"login", "active"}]           keyring accounts of github.com
  access:   {login: ["owner/name", ...]}    repositories each account can read
  repos:    {login: [rest repo, ...]}       `user/repos` of each account
  orgs:     {login: ["org", ...]}
  root:     folder where created repositories become bare git repositories
  calls:    every call is appended here (argv and the account it ran as)
The account is the one whose token (`tok-<login>`) is in GH_TOKEN, else the active one.
"""
import json
import os
import subprocess
import sys


def load():
    with open(os.environ["FAKE_GH_STATE"]) as f:
        return json.load(f)


def save(state):
    with open(os.environ["FAKE_GH_STATE"], "w") as f:
        json.dump(state, f)


def fail(message, code=1):
    sys.stderr.write(message + "\n")
    sys.exit(code)


def jq(value, expr):
    if expr is None:
        return json.dumps(value)
    if expr == ".[].login":
        return "\n".join(v["login"] for v in value)
    out = value
    for part in expr.strip(".").split("."):
        out = out.get(part) if isinstance(out, dict) else None
    if isinstance(out, bool):
        return "true" if out else "false"
    return "" if out is None else str(out)


def main():
    args = sys.argv[1:]
    state = load()
    token = os.environ.get("GH_TOKEN", "")
    logins = [a["login"] for a in state.get("accounts", [])]
    active = next((a["login"] for a in state.get("accounts", []) if a.get("active")), None)
    me = token[4:] if token.startswith("tok-") else active
    state.setdefault("calls", []).append({"args": args, "as": me})
    save(state)

    if args[:2] == ["auth", "status"]:
        hosts = {"github.com": [{"state": "success", "active": a.get("active", False), "login": a["login"]} for a in state.get("accounts", [])]}
        print(json.dumps({"hosts": hosts}))
        return
    if args[:2] == ["auth", "token"]:
        user = args[args.index("--user") + 1] if "--user" in args else active
        if user not in logins:
            fail(f"no account found for {user}")
        print(f"tok-{user}")
        return
    if args[:2] == ["config", "get"]:
        print(state.get("protocol", "https"))
        return
    if not args or args[0] != "api":
        fail(f"fake gh: unsupported {args}")
    if me is None or me not in logins:
        fail("To get started with GitHub CLI, please run:  gh auth login", 4)

    rest, expr, method, fields = [], None, "GET", {}
    i = 1
    while i < len(args):
        a = args[i]
        if a in ("--hostname", "--jq", "-X", "--method", "--input", "-H"):
            if a == "--input":
                body = sys.stdin.read()
                fields.update(json.loads(body) if body.strip() else {})
            if a == "--jq":
                expr = args[i + 1]
            if a in ("-X", "--method"):
                method = args[i + 1]
            i += 2
        elif a in ("-f", "-F", "--raw-field", "--field"):
            key, _, value = args[i + 1].partition("=")
            fields[key] = {"true": True, "false": False}.get(value, value) if a in ("-F", "--field") else value
            if method == "GET":
                method = "POST"
            i += 2
        elif a in ("--paginate", "--slurp"):
            i += 1
        else:
            rest.append(a)
            i += 1
    endpoint = rest[0] if rest else ""
    slurp = "--slurp" in args

    if endpoint == "user":
        print(jq({"login": me}, expr))
    elif endpoint == "user/orgs":
        print(jq([{"login": o} for o in state.get("orgs", {}).get(me, [])], expr))
    elif endpoint.startswith("user/repos") and method == "GET":
        repos = state.get("repos", {}).get(me, [])
        print(json.dumps([repos] if slurp else repos))
    elif method == "POST" and (endpoint == "user/repos" or (endpoint.startswith("orgs/") and endpoint.endswith("/repos"))):
        owner = me if endpoint == "user/repos" else endpoint.split("/")[1]
        name = fields["name"]
        full = f"{owner}/{name}"
        if full in state.get("access", {}).get(me, []):
            fail("gh: name already exists on this account (HTTP 422)")
        bare = os.path.join(state["root"], owner, name + ".git")
        os.makedirs(os.path.dirname(bare), exist_ok=True)
        subprocess.run(["git", "init", "-q", "--bare", "-b", "main", bare], check=True)
        state = load()
        state.setdefault("access", {}).setdefault(me, []).append(full)
        state.setdefault("created", []).append({"full_name": full, "private": bool(fields.get("private")), "description": fields.get("description", "")})
        save(state)
        print(json.dumps({"full_name": full, "description": fields.get("description"), "private": bool(fields.get("private")),
                          "clone_url": bare, "ssh_url": bare, "html_url": f"https://github.com/{full}"}))
    elif endpoint.startswith("repos/"):
        full = endpoint[len("repos/"):]
        if full not in state.get("access", {}).get(me, []):
            fail("gh: Not Found (HTTP 404)")
        print(jq({"full_name": full, "permissions": {"push": True}}, expr))
    else:
        fail(f"fake gh: unsupported endpoint {endpoint}")


main()
