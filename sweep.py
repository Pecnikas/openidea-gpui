"""sweep.py <exe> <folder with the samples> <out.json> [project...]: what the app says about every project.
The same script runs on Windows and Linux; compare.py shows where the answers differ."""
import json, os, re, shutil, sys, tempfile, time, traceback
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from ide import Ide, WIN

SKIP = {".git", "node_modules", "target", ".gradle", ".idea", "build", "dist"}


def files_of(root):
    for folder, dirs, names in os.walk(root):
        dirs[:] = sorted(d for d in dirs if d not in SKIP)
        for n in sorted(names):
            p = Path(folder, n)
            if p.stat().st_size < 150_000:
                yield p.relative_to(root).as_posix()


def clean(value, root):
    text = json.dumps(value, ensure_ascii=False, sort_keys=True)
    for r in {str(root), str(root).replace("\\", "/"), json.dumps(str(root))[1:-1]}:
        text = text.replace(r, "<root>")
    return json.loads(text)


def project(exe, source, name):
    home = Path(tempfile.mkdtemp(prefix="ide-"))
    root = home / name
    shutil.copytree(source, root)
    out = {"files": {}}
    begun = time.time()
    ide = None
    try:
        ide = Ide(exe, home, root)
        ide.connect()
        out["open"] = round(time.time() - begun, 2)
        out["runs"] = clean(ide.call("get_run_configurations", limit=100), root)
        for rel in files_of(root):
            entry = {}
            found = ide.call("get_run_configurations", filePath=rel)
            if found and (not isinstance(found, dict) or found.get("total") or "ERROR" in found or found.get("runPoints")):
                entry["runs"] = clean(found, root)
            before = (root / rel).read_bytes()
            if Path(rel).suffix in (".json", ".toml", ".xml", ".sql"):
                entry["reformat"] = clean(ide.call("reformat_file", files=[rel]), root)
                after = (root / rel).read_bytes()
                if b"\r\n" in before and re.search(rb"(?<!\r)\n", after) and not re.search(rb"(?<!\r)\n", before):
                    entry["LINE_ENDS"] = "mixed after reformatting"
                entry["text"] = after.decode("utf-8", "replace").replace("\r\n", "\n")
            if entry:
                out["files"][rel] = entry
        out["alive"] = ide.app.poll() is None
    except Exception:
        out["EXCEPTION"] = traceback.format_exc()[-900:]
    finally:
        if ide:
            try:
                ide.close()
            except Exception as e:
                out["CLOSE"] = repr(e)
            out["exit"] = ide.app.returncode
        log = (home / "app.log")
        if log.exists():
            lines = log.read_text("utf-8", "replace").splitlines()
            out["log"] = sorted({re.sub(r"^\S+Z\s+", "", re.sub(r"\x1b\[[0-9;]*m", "", l))[:260] for l in lines
                                 if re.search(r"panic|ERROR|WARN", l)})[:30]
    shutil.rmtree(home, ignore_errors=True)
    out["left"] = home.exists() and [p.as_posix()[-80:] for p in home.rglob("*")][:5]
    return out


if __name__ == "__main__":
    exe, work, target = sys.argv[1:4]
    names = sys.argv[4:] or sorted(p.name for p in Path(work).iterdir() if p.is_dir())
    result = {}
    with ThreadPoolExecutor(4) as pool:
        for name, out in zip(names, pool.map(lambda n: project(exe, Path(work, n), n), names)):
            result[name] = out
            print(name, "open", out.get("open"), "files", len(out["files"]), "log", len(out.get("log", [])),
                  "EXCEPTION" if "EXCEPTION" in out else "", flush=True)
    Path(target).write_text(json.dumps(result, ensure_ascii=False, indent=1, sort_keys=True), encoding="utf-8")
