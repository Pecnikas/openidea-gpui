"""compare.py <linux.json> <windows.json>: where the app answers otherwise on Windows."""
import json, sys
a, b = (json.load(open(p, encoding="utf-8")) for p in sys.argv[1:3])


def flat(v, path=""):
    if isinstance(v, dict):
        for k in v:
            yield from flat(v[k], f"{path}/{k}")
    elif isinstance(v, list):
        yield path, json.dumps(sorted(json.dumps(x, ensure_ascii=False, sort_keys=True) for x in v), ensure_ascii=False).replace("\\\\\\\\", "/").replace("\\\\", "/")
    else:
        yield path, str(v).replace("\\", "/")


n = 0
for name in sorted(set(a) | set(b)):
    x, y = a.get(name, {}), b.get(name, {})
    if y.get("EXCEPTION") or y.get("CLOSE") or y.get("left") or not y.get("alive", True) or y.get("exit") not in (0, 1, None):
        print("!!", name, {k: y.get(k) for k in ("EXCEPTION", "CLOSE", "left", "alive", "exit")})
    for l in y.get("log", []):
        if l not in x.get("log", []):
            print("LOG", name, l[:230])
    fx, fy = dict(flat({"runs": x.get("runs"), "files": x.get("files")})), dict(flat({"runs": y.get("runs"), "files": y.get("files")}))
    for k in sorted(set(fx) | set(fy)):
        if fx.get(k) != fy.get(k):
            n += 1
            print("DIFF", name, k, "\n   L", str(fx.get(k))[:420], "\n   W", str(fy.get(k))[:420])
print("differences", n)
