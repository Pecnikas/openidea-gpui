//! Questions asked of an interpreter: unsatisfied requirements, the metadata of imports.

use super::*;

/// Run by the interpreter itself, so markers and PEP 440 specifiers are judged as pip would:
/// prints, per requirement of `argv[1]` (a JSON list), `null` when satisfied or not applicable
/// there, else `{"installed": <version or null>}`.
const CHECK_REQUIREMENTS: &str = r#"
import json, re, sys
try:
    from packaging.requirements import Requirement
except Exception:
    try:
        from pip._vendor.packaging.requirements import Requirement
    except Exception:
        Requirement = None
from importlib import metadata
norm = lambda n: re.sub(r"[-_.]+", "-", n).lower()
installed = {}
for d in metadata.distributions():
    name = d.metadata["Name"]
    if name:
        installed.setdefault(norm(name), d.version)
out = []
for line in json.loads(sys.argv[1]):
    try:
        if Requirement:
            r = Requirement(line)
            name, spec, applies = r.name, r.specifier, r.marker is None or r.marker.evaluate({"extra": ""})
        else:
            # Without packaging only names are compared; a marker can't be judged.
            name, spec, applies = re.match(r"[A-Za-z0-9._-]+", line).group(0), None, ";" not in line
        version = installed.get(norm(name))
        if not applies or (version is not None and (spec is None or spec.contains(version, prereleases=True))):
            out.append(None)
        else:
            out.append({"installed": version})
    except Exception:
        out.append(None)
print(json.dumps(out))
"#;

#[derive(Debug, Deserialize, PartialEq)]
pub struct Unsatisfied {
    /// The version installed that misses the specifier; `None` when not installed.
    pub installed: Option<String>,
}

/// Which of `requirements` (PEP 508 strings) `python` doesn't satisfy, in order;
/// `None` for satisfied ones, for ones whose marker excludes this interpreter, and
/// for ones it can't parse.
pub fn unsatisfied_requirements(
    python: &Path,
    requirements: &[&str],
    cancel: &CancellationToken,
) -> IdeResult<Vec<Option<Unsatisfied>>> {
    let list = serde_json::to_string(requirements).map_err(|e| IdeError::internal(e.to_string()))?;
    let dir = neutral_dir().ok_or_else(|| IdeError::internal("no temporary directory"))?;
    let out = query_in_cancellable(
        python,
        &["-c", CHECK_REQUIREMENTS, &list],
        dir.path(),
        &[],
        Duration::from_secs(20),
        cancel,
    );
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    let out =
        out.ok_or_else(|| IdeError::unavailable(format!("cannot check requirements with {}", python.display())))?;
    let json = out.lines().rev().find(|l| l.starts_with('[')).unwrap_or("");
    let result: Vec<Option<Unsatisfied>> =
        serde_json::from_str(json).map_err(|e| IdeError::internal(format!("unexpected output: {e}")))?;
    if result.len() != requirements.len() {
        return Err(IdeError::internal("unexpected output: wrong number of results"));
    }
    Ok(result)
}

/// Run by the interpreter with `-I`: of the dotted import names read as JSON from stdin it prints which are
/// standard library, the module each of the others belongs to (`cv2.imread` is in `cv2`), the installed
/// distributions that ship that module, and the URL of those installed from a path or URL. A top package that no
/// distribution ships as a module is a namespace (`google`): it is narrowed by the files of each distribution, and
/// a name no distribution has a module for is not resolved.
const IMPORT_METADATA: &str = r#"
import json, os, re, sys
names = json.loads(sys.stdin.buffer.read().decode("utf-8"))
norm = lambda n: re.sub(r"[-_.]+", "-", n).lower()
stdlib = set(getattr(sys, "stdlib_module_names", ()))
if not stdlib:
    import sysconfig
    stdlib.update(sys.builtin_module_names)
    lib = sysconfig.get_paths()["stdlib"]
    stdlib.update(("winreg", "msvcrt", "winsound", "_winapi", "fcntl", "termios", "pwd", "grp", "resource", "readline", "curses"))
    for base in (lib, os.path.join(lib, "lib-dynload"), os.path.join(sys.base_prefix, "DLLs")):
        try:
            entries = os.listdir(base)
        except OSError:
            continue
        for entry in entries:
            if entry not in ("site-packages", "dist-packages") and not entry.startswith("."):
                stdlib.add(entry.split(".")[0])
from importlib import metadata
found = {}
objects = {}
mods = {}
bare = {}
def add(top, dist):
    if top and dist:
        found.setdefault(top, {}).setdefault(norm(dist), dist)
def modules(files):
    out = set()
    for f in files:
        p = f.as_posix()
        d, _, base = p.rpartition("/")
        dotted = d.replace("/", ".")
        if base == "__init__.py" or base.startswith("__init__.") and p.endswith((".so", ".pyd")):
            out.add(dotted)
        elif p.endswith(".py"):
            out.add((dotted + "." if d else "") + base[:-3])
        elif p.endswith((".so", ".pyd")):
            out.add((dotted + "." if d else "") + base.split(".")[0])
    return out
try:
    for top, dists in metadata.packages_distributions().items():
        for dist in dists:
            add(top, dist)
except Exception:
    pass
found_dists = list(metadata.distributions())
if sys.prefix == getattr(sys, "base_prefix", sys.prefix):
    try:
        import site
        found_dists += list(metadata.distributions(path=[site.getusersitepackages()]))
    except Exception:
        pass
for d in found_dists:
    try:
        name = d.metadata["Name"]
        files = list(d.files or ())
        objects.setdefault(norm(name), d)
        mods.setdefault(norm(name), modules(files) if files else None)
        tops = [t.split("/")[0] for t in (d.read_text("top_level.txt") or "").split()]
        firsts = set(f.parts[0].split(".")[0] for f in files if f.parts)
        bare.setdefault(norm(name), set(t for t in tops if t not in firsts))
        if not tops:
            for f in files:
                parts = f.parts
                if not parts or parts[0] in ("..", "__pycache__") or parts[0].endswith((".dist-info", ".egg-info", ".data")):
                    continue
                tops.append(parts[0].split(".")[0] if len(parts) == 1 else parts[0])
        for top in tops:
            add(top, name)
    except Exception:
        continue
def ships(dist, module):
    known = mods.get(norm(dist))
    return known is None or module in known or module in bare.get(norm(dist), ())
def resolve(name):
    parts = name.split(".")
    cands = found.get(parts[0], {})
    shipped = lambda n: sorted(v for v in cands.values() if ships(v, ".".join(parts[:n])))
    for n in range(len(parts), 0, -1):
        hit = shipped(n)
        if hit:
            return ".".join(parts[:min(m for m in range(1, n + 1) if shipped(m) == hit)]), hit
    return ".".join(parts[:3 if cands else 1]), []
out = {"stdlib": [], "modules": {}, "dists": {}, "direct": {}}
for n in names:
    if n.split(".")[0] in stdlib:
        out["stdlib"].append(n)
        continue
    module, hit = resolve(n)
    out["modules"][n] = module
    if hit:
        out["dists"][module] = hit
for dists in out["dists"].values():
    for dist in dists:
        try:
            raw = objects[norm(dist)].read_text("direct_url.json")
            if raw and (objects[norm(dist)].read_text("INSTALLER") or "").strip() != "conda":
                out["direct"][dist] = json.loads(raw).get("url", "")
        except Exception:
            pass
print(json.dumps(out))
"#;

#[derive(Debug, Default, Deserialize, PartialEq)]
pub struct ImportMetadata {
    /// The asked names that belong to the standard library.
    pub stdlib: Vec<String>,
    /// For each of the others, the module it is in: `cv2` for `cv2.imread`, the namespace module that no
    /// distribution has when it is not installed.
    pub modules: std::collections::BTreeMap<String, String>,
    /// For the modules that installed distributions ship, the distributions.
    #[serde(rename = "dists")]
    pub distributions: std::collections::BTreeMap<String, Vec<String>>,
    /// The distributions among those installed from a local path or a URL (`direct_url.json`), with that URL.
    #[serde(default)]
    pub direct: std::collections::BTreeMap<String, String>,
}

impl ImportMetadata {
    /// The module the import `name` is in.
    pub fn module<'a>(&'a self, name: &'a str) -> &'a str {
        self.modules.get(name).map_or(name, String::as_str)
    }
}

/// Which of the dotted import names `python` has in its standard library, and which installed distributions
/// provide the others. Runs the interpreter (isolated mode), so only for a trusted project.
pub fn import_metadata(python: &Path, names: &[String], cancel: &CancellationToken) -> IdeResult<ImportMetadata> {
    let list = serde_json::to_vec(names).map_err(|e| IdeError::internal(e.to_string()))?;
    let dir = neutral_dir().ok_or_else(|| IdeError::internal("no temporary directory"))?;
    let out = query_in_cancellable_input(
        python,
        &["-I", "-c", IMPORT_METADATA],
        dir.path(),
        list,
        Duration::from_secs(30),
        cancel,
    );
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    let out = out.ok_or_else(|| IdeError::unavailable(format!("cannot inspect {}", python.display())))?;
    let json = out.lines().rev().find(|l| l.starts_with('{')).unwrap_or("");
    serde_json::from_str(json).map_err(|e| IdeError::internal(format!("unexpected output: {e}")))
}
