//! Installed JDKs and the jdtls launch configuration that depends on them.

use crate::apply::merge_init_options;
use crate::home_dir;
use ide_language::LanguageServerConfig;
use parking_lot::Mutex;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A JDK home and its feature version (8, 11, 17, 21…).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Jdk {
    pub major: u32,
    pub home: PathBuf,
}

pub(crate) fn server_jdk_incomplete_message(jdk: &Jdk, min_java: u32) -> String {
    format!(
        "The language server JDK ({}) must be a full JDK with jdk.compiler, jdk.jdi and jdk.unsupported for Java language support and debugging. jdtls needs JDK {min_java} or newer. Download JDK {min_java}, choose a full JDK in {SERVER_JDK_SETTING}, or set it to Auto.",
        jdk.home.display()
    )
}

/// `JAVA_VERSION="21.0.3"` (or `"1.8.0_372"`) from a JDK's `release` file.
pub fn parse_release(release: &str) -> Option<u32> {
    let line = release.lines().find_map(|l| l.trim().strip_prefix("JAVA_VERSION="))?;
    parse_version(line)
}

/// The feature version of `21.0.3` or `1.8.0_372` (quotes and spaces allowed).
fn parse_version(version: &str) -> Option<u32> {
    let v = version.trim().trim_matches('"');
    let mut parts = v.split(['.', '_', '-', '+']);
    let first: u32 = parts.next()?.parse().ok()?;
    if first == 1 { parts.next()?.parse().ok() } else { Some(first) }
}

/// The JDK at `home` (or a macOS bundle), if it has a `release` file (JDK 7+) or a
/// version in `rt.jar`'s manifest (JDK 6) and `bin/java`.
pub fn jdk_at(home: &Path) -> Option<Jdk> {
    let bundle_home = home.join("Contents/Home");
    let home = if bundle_home.is_dir() { bundle_home.as_path() } else { home };
    if !home.join("bin").join(crate::exe("java")).is_file() {
        return None;
    }
    let major = std::fs::read_to_string(home.join("release"))
        .ok()
        .and_then(|release| parse_release(&release))
        .or_else(|| rt_jar_version(home))?;
    Some(Jdk { major, home: crate::launch_path(home).unwrap_or_else(|_| home.to_path_buf()) })
}

/// The JDK at `path`, or in its only subfolder: a folder chosen one level above the JDK home
/// (vfox's `v-21.0.2/` holding `java-21.0.2/`, an archive unpacked into a folder of its own).
pub fn jdk_at_or_inside(path: &Path) -> Option<Jdk> {
    jdk_at(path).or_else(|| {
        let mut dirs = std::fs::read_dir(path).ok()?.flatten().filter(|e| e.path().is_dir());
        let only = dirs.next()?;
        if dirs.next().is_some() {
            return None;
        }
        jdk_at(&only.path())
    })
}

/// vfox's Java installs: `<home>/cache/java/v-<version>/<name>-<version>`, with `<home>` from
/// `VFOX_HOME`, else `~/.vfox` (`~/.version-fox` in older releases).
fn vfox_jdk_homes(env: &dyn Fn(&str) -> Option<std::ffi::OsString>, home: Option<&Path>) -> Vec<PathBuf> {
    let vfox_homes: Vec<PathBuf> = match env("VFOX_HOME") {
        Some(dir) => vec![PathBuf::from(dir)],
        None => home.map(|h| vec![h.join(".vfox"), h.join(".version-fox")]).unwrap_or_default(),
    };
    let mut out = Vec::new();
    for versions in vfox_homes.iter().map(|h| h.join("cache/java")) {
        let Ok(entries) = std::fs::read_dir(&versions) else { continue };
        let mut versions: Vec<PathBuf> =
            entries.flatten().filter(|e| e.file_name().to_string_lossy().starts_with("v-")).map(|e| e.path()).collect();
        versions.sort();
        for version in versions {
            let Ok(inner) = std::fs::read_dir(&version) else { continue };
            for dir in inner.flatten().map(|e| e.path()).filter(|p| p.is_dir()) {
                out.extend([dir.join("Contents/Home"), dir]);
            }
        }
    }
    out
}

/// JDK 6 predates the `release` file; `rt.jar`'s manifest has `Specification-Version: 1.6`.
fn rt_jar_version(home: &Path) -> Option<u32> {
    let rt = [home.join("jre/lib/rt.jar"), home.join("lib/rt.jar")].into_iter().find(|p| p.is_file())?;
    let mut zip = zip::ZipArchive::new(std::fs::File::open(rt).ok()?).ok()?;
    let mut manifest = zip.by_name("META-INF/MANIFEST.MF").ok()?;
    let mut text = String::new();
    std::io::Read::read_to_string(&mut manifest, &mut text).ok()?;
    text.lines().find_map(|line| line.trim().strip_prefix("Specification-Version:").and_then(parse_version))
}

struct JavaProbe {
    modified: std::time::SystemTime,
    len: u64,
    permissions: std::fs::Permissions,
    at: Instant,
    runnable: bool,
}

static JAVA_PROBES: Mutex<BTreeMap<PathBuf, JavaProbe>> = Mutex::new(BTreeMap::new());

/// How long `java -version` may take before the JDK counts as unable to run. The first
/// run of a JDK can be slow: Rosetta translates an x86_64 JDK on Apple silicon, and
/// malware scans check a freshly downloaded one. Excluded, a project's JDK 8 leaves its
/// `JavaSE-1.8` to a newer JDK, and APIs JDK 8 has (`jdk.nashorn`) stop resolving.
const JAVA_PROBE_TIMEOUT: Duration = if cfg!(test) { Duration::from_secs(8) } else { Duration::from_secs(30) };

/// Metadata can describe a JDK built for another architecture. Probe the executable
/// before giving it to JDT, with a short cache shared by server and project selection.
pub(crate) fn java_runs(java: &Path) -> bool {
    let Ok(metadata) = java.metadata() else { return false };
    let Ok(modified) = metadata.modified() else { return false };
    {
        let probes = JAVA_PROBES.lock();
        if let Some(probe) = probes.get(java)
            && probe.modified == modified
            && probe.len == metadata.len()
            && probe.permissions == metadata.permissions()
            // An executable that ran keeps running while it is unchanged; probing it again
            // on a busy machine (jdtls indexing, an antivirus scan) can time out and turn
            // a working JDK into "cannot run" until the next probe.
            && (probe.runnable || probe.at.elapsed() < RESCAN_AFTER)
        {
            return probe.runnable;
        }
    }
    let runnable = crate::exec::query(java, &["-version"], JAVA_PROBE_TIMEOUT).is_some();
    JAVA_PROBES.lock().insert(
        java.to_path_buf(),
        JavaProbe { modified, len: metadata.len(), permissions: metadata.permissions(), at: Instant::now(), runnable },
    );
    runnable
}

/// First runnable Java installation in discovery order, including standalone JREs.
pub fn java_runtime(jdks: &[Jdk], min_java: u32) -> Option<&Jdk> {
    jdks.iter().find(|j| j.major >= min_java && java_runs(&java_executable(&j.home)))
}

fn project_jdk_is_usable(jdk: &Jdk) -> bool {
    jdk.home.join("bin").join(crate::exe("javac")).is_file()
        && (jdk.major < 9 || ide_core::java_runtime::supports_java_bundles(&jdk.home))
        && java_runs(&java_executable(&jdk.home))
}

pub(crate) fn server_jdk_error(jdk: &Jdk, min_java: u32) -> Option<String> {
    server_jdk_metadata_error(jdk, min_java).or_else(|| java_execution_error(&java_executable(&jdk.home)))
}

pub(crate) fn server_jdk_metadata_error(jdk: &Jdk, min_java: u32) -> Option<String> {
    if jdk.major < min_java {
        Some(server_jdk_too_old_message(jdk, min_java))
    } else if !ide_core::java_runtime::supports_java_bundles(&jdk.home) {
        Some(server_jdk_incomplete_message(jdk, min_java))
    } else {
        None
    }
}

pub(crate) fn java_execution_error(java: &Path) -> Option<String> {
    (!java_runs(java)).then(|| {
        format!(
            "The language server Java executable ({}) cannot run on this machine. Choose a working JDK in {SERVER_JDK_SETTING}, or set it to Auto.",
            java.display()
        )
    })
}

fn children(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> =
        std::fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    out.sort();
    out
}

fn jdk_homes(root: &Path) -> impl Iterator<Item = PathBuf> {
    children(root)
        .into_iter()
        .flat_map(|dir| [dir.join("Contents/Home"), dir.join("libexec/openjdk.jdk/Contents/Home"), dir])
}

/// The JDKs in the folder that holds each of `homes`: unpacked side by side
/// (`D:\jdks\jdk-21`, `D:\jdks\jdk8`), only one of them is in `JAVA_HOME` or on `PATH`.
fn jdk_homes_beside(homes: &[PathBuf]) -> Vec<PathBuf> {
    homes
        .iter()
        // `/usr` runs Java too, but holds no JDKs beside it.
        .filter(|home| jdk_at(home).is_some())
        .filter_map(|home| if home.ends_with("Contents/Home") { home.ancestors().nth(3) } else { home.parent() })
        .flat_map(jdk_homes)
        // Other programs in that folder can bring a Java runtime of their own.
        .filter(|home| home.join("bin").join(crate::exe("javac")).is_file())
        .collect()
}

/// Vendor directories JDK installers use on Windows, under `Program Files`
/// and (per-user installs) `%LOCALAPPDATA%\Programs`.
const WINDOWS_VENDORS: &[&str] =
    &["Java", "Eclipse Adoptium", "Microsoft", "Zulu", "Amazon Corretto", "BellSoft", "Semeru", "OpenJDK"];

/// Folders the IDE downloads JDKs into ([`add_jdk_root`]).
static EXTRA_ROOTS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Scans the JDKs in `dir` (one per subfolder) too, e.g. where Download JDK puts them.
pub fn add_jdk_root(dir: &Path) {
    let mut roots = EXTRA_ROOTS.lock();
    if !roots.iter().any(|r| r == dir) {
        roots.push(dir.to_path_buf());
    }
}

/// JDK homes added by hand (Settings › SDKs › Add JDK from Disk…).
static ADDED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Sets the JDK homes added by hand; the next scan lists them (a change drops the cached scan).
pub fn set_added_jdks(homes: impl IntoIterator<Item = PathBuf>) {
    let homes: Vec<PathBuf> = homes.into_iter().filter(|h| !h.as_os_str().is_empty()).collect();
    let mut added = ADDED.lock();
    if *added != homes {
        *added = homes;
        drop(added);
        *JDKS.lock() = None;
    }
}

/// Whether `home` is a JDK added by hand.
pub fn is_added(home: &Path) -> bool {
    let added = ADDED.lock();
    added.iter().any(|h| jdk_at(h).is_some_and(|j| j.home == home))
}

/// Whether `home` lies in a folder registered with [`add_jdk_root`].
pub fn is_downloaded(home: &Path) -> bool {
    let roots = EXTRA_ROOTS.lock();
    roots.iter().any(|r| home.starts_with(r) || dunce::canonicalize(r).is_ok_and(|r| home.starts_with(r)))
}

/// JDK homes in the usual install locations (macOS `JavaVirtualMachines`,
/// `/usr/lib/jvm`, SDKMAN, mise, asdf, vfox, IDEA's `~/.jdks`, Homebrew, Windows vendor
/// directories, the IDE's downloads), `JAVA_HOME` first, then the `java` on `PATH`; last the
/// ones beside those two.
fn scan() -> Vec<Jdk> {
    #[cfg(feature = "testing")]
    if SYSTEM_JDKS_HIDDEN.load(std::sync::atomic::Ordering::Relaxed) {
        let downloaded: Vec<PathBuf> = EXTRA_ROOTS.lock().iter().flat_map(|root| jdk_homes(root)).collect();
        return jdks_at(downloaded.into_iter().chain(ADDED.lock().iter().cloned()));
    }
    let mut homes: Vec<PathBuf> = Vec::new();
    if let Some(h) = std::env::var_os("JAVA_HOME") {
        homes.push(PathBuf::from(h));
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    if let Some(java) = std::env::split_paths(&path).map(|d| d.join(crate::exe("java"))).find(|j| j.is_file()) {
        // Through symlinks (`/usr/bin/java`, Homebrew, SDKMAN `current`) to `<home>/bin/java`.
        if let Some(home) = crate::launch_path(&java).ok().and_then(|j| j.parent()?.parent().map(Path::to_path_buf)) {
            homes.push(home);
        }
    }
    let beside = jdk_homes_beside(&homes);
    let home = home_dir();
    let mut roots: Vec<PathBuf> = vec![
        PathBuf::from("/Library/Java/JavaVirtualMachines"),
        PathBuf::from("/usr/lib/jvm"),
        PathBuf::from("/opt/homebrew/opt"),
        PathBuf::from("/usr/local/opt"),
    ];
    if let Some(h) = &home {
        roots.extend([h.join("Library/Java/JavaVirtualMachines"), h.join(".jdks"), h.join(".sdkman/candidates/java")]);
    }
    roots.extend(EXTRA_ROOTS.lock().iter().cloned());
    if cfg!(windows) {
        let bases = ["ProgramFiles", "ProgramW6432", "LOCALAPPDATA"].into_iter().filter_map(|v| {
            let dir = PathBuf::from(std::env::var_os(v)?);
            Some(if v == "LOCALAPPDATA" { dir.join("Programs") } else { dir })
        });
        for base in bases {
            roots.extend(WINDOWS_VENDORS.iter().map(|v| base.join(v)));
        }
    }
    for (i, root) in roots.iter().enumerate() {
        // `ProgramFiles` and `ProgramW6432` are usually the same directory.
        if roots[..i].contains(root) {
            continue;
        }
        homes.extend(jdk_homes(root));
    }
    // mise keeps a macOS JDK as its bundle (`<version>/Contents/Home`), asdf flattens it.
    for (dir, _) in ide_core::version_managers::installs(ide_core::version_managers::Tool::Java) {
        homes.extend([dir.join("Contents/Home"), dir]);
    }
    homes.extend(vfox_jdk_homes(&|name| std::env::var_os(name), home.as_deref()));
    homes.extend(ADDED.lock().iter().cloned());
    homes.extend(beside);
    jdks_at(homes)
}

#[cfg(feature = "testing")]
static SYSTEM_JDKS_HIDDEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// From now on this process finds only the JDKs that the IDE downloaded or that were added by hand, as on a machine
/// without others. A test cannot move the folders of the system away.
#[cfg(feature = "testing")]
pub fn hide_system_jdks() {
    SYSTEM_JDKS_HIDDEN.store(true, std::sync::atomic::Ordering::Relaxed);
    *JDKS.lock() = None;
}

/// The JDKs among `homes`, each once.
fn jdks_at(homes: impl IntoIterator<Item = PathBuf>) -> Vec<Jdk> {
    let mut out: Vec<Jdk> = Vec::new();
    for h in homes {
        if let Some(jdk) = jdk_at(&h)
            && !out.iter().any(|j| j.home == jdk.home)
        {
            out.push(jdk);
        }
    }
    out
}

/// How long a scan that found no JDK able to run jdtls is reused before
/// [`jdtls_jdks`] scans again.
const RESCAN_AFTER: Duration = Duration::from_secs(10);

struct Scan {
    at: Instant,
    jdks: Arc<[Jdk]>,
}

static JDKS: Mutex<Option<Scan>> = Mutex::new(None);

fn rescan(slot: &mut Option<Scan>) -> Arc<[Jdk]> {
    slot.insert(Scan { at: Instant::now(), jdks: scan().into() }).jdks.clone()
}

/// Scans for installed JDKs again (Settings › Detect again).
pub fn rescan_jdks() -> Arc<[Jdk]> {
    rescan(&mut JDKS.lock())
}

/// Installed JDKs (scanned on first use; [`jdtls_jdks`] may refresh them).
pub fn installed_jdks() -> Arc<[Jdk]> {
    let mut slot = JDKS.lock();
    match &*slot {
        Some(s) => s.jdks.clone(),
        None => rescan(&mut slot),
    }
}

/// Like [`installed_jdks`], but while none can run jdtls (on Java `min_java`)
/// the list is rescanned (at most every [`RESCAN_AFTER`]), so a JDK installed
/// after startup is picked up when the server is restarted.
pub fn jdtls_jdks(min_java: u32, data_dir: &Path) -> Arc<[Jdk]> {
    let (installed, expired) = {
        let mut slot = JDKS.lock();
        match &*slot {
            Some(s) => (s.jdks.clone(), s.at.elapsed() >= RESCAN_AFTER),
            None => (rescan(&mut slot), false),
        }
    };
    let installed = if expired && jdtls_runtime(&installed, min_java).is_none() { rescan_jdks() } else { installed };
    runtime_candidates(&installed, data_dir).into()
}

/// Runtime-only downloads are never registered as project discovery roots.
pub fn language_server_runtimes_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("language-server-runtimes")
}

fn runtime_candidates(installed: &[Jdk], data_dir: &Path) -> Vec<Jdk> {
    let mut jdks = installed.to_vec();
    jdks.extend(jdk_homes(&language_server_runtimes_dir(data_dir)).filter_map(|home| jdk_at(&home)));
    jdks
}

/// For a server with `max-java`: when the `JAVA_HOME` it would get (its env,
/// else the IDE's) is a newer JDK, points it at the newest of `jdks` that fits.
pub fn cap_java_home(cfg: &mut LanguageServerConfig, jdks: &[Jdk]) {
    let Some(max) = cfg.max_java else { return };
    let current = cfg.env.get("JAVA_HOME").cloned().or_else(|| std::env::var("JAVA_HOME").ok());
    if current.as_deref().and_then(|h| jdk_at(Path::new(h))).is_some_and(|j| j.major <= max) {
        return;
    }
    if let Some(jdk) = jdks.iter().filter(|j| j.major <= max).max_by_key(|j| j.major) {
        cfg.env.insert("JAVA_HOME".into(), jdk.home.to_string_lossy().into_owned());
    }
}

/// Oldest Java version jdtls runs on when its install can't tell (its launcher's check).
pub const JDTLS_MIN_JAVA: u32 = 21;

/// The JDK to run jdtls with: the first found that is new enough (`JAVA_HOME` wins).
pub fn jdtls_runtime(jdks: &[Jdk], min_java: u32) -> Option<&Jdk> {
    jdks.iter().find(|j| server_jdk_error(j, min_java).is_none())
}

/// The Java version the jdtls that `cfg` launches needs: the highest any of its
/// bundles requires, never below [`JDTLS_MIN_JAVA`]. Its launcher only checks
/// for 21, but the Eclipse platform it ships moves on (1.63 needs 25), and on
/// an older JDK the server dies resolving its bundles.
pub fn jdtls_min_java(cfg: &LanguageServerConfig) -> u32 {
    jdtls_required_java(cfg).unwrap_or(JDTLS_MIN_JAVA)
}

/// [`jdtls_min_java`] when the installed jdtls tells; `None` when none is
/// installed or its bundles can't be read.
pub fn jdtls_required_java(cfg: &LanguageServerConfig) -> Option<u32> {
    crate::jdtls::script_for(cfg)
        .and_then(|script| Some(script.parent()?.parent()?.to_path_buf()))
        .and_then(|home| bundles_min_java(&home))
        .map(|v| v.max(JDTLS_MIN_JAVA))
}

/// Per install: (plugins directory mtime, its requirement).
static BUNDLE_JAVA: Mutex<BTreeMap<PathBuf, (std::time::SystemTime, Option<u32>)>> = Mutex::new(BTreeMap::new());

/// Highest Java version required by the bundles in `home`'s `plugins` (or Homebrew's
/// `libexec/plugins`); `None` when there are none to read.
fn bundles_min_java(home: &Path) -> Option<u32> {
    let plugins = [home.join("plugins"), home.join("libexec").join("plugins")].into_iter().find(|p| p.is_dir())?;
    let modified = std::fs::metadata(&plugins).and_then(|m| m.modified()).ok()?;
    let mut cache = BUNDLE_JAVA.lock();
    if let Some((at, v)) = cache.get(&plugins)
        && *at == modified
    {
        return *v;
    }
    let required = std::fs::read_dir(&plugins)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "jar"))
        .filter_map(|jar| jar_manifest(&jar))
        .filter_map(|manifest| manifest_min_java(&manifest))
        .max();
    cache.insert(plugins, (modified, required));
    required
}

fn jar_manifest(jar: &Path) -> Option<String> {
    use std::io::Read;
    let mut zip = zip::ZipArchive::new(std::fs::File::open(jar).ok()?).ok()?;
    let mut entry = zip.by_name("META-INF/MANIFEST.MF").ok()?;
    let mut text = String::new();
    entry.read_to_string(&mut text).ok()?;
    Some(text)
}

/// The Java version an OSGi bundle manifest requires: its `osgi.ee` capability
/// (`version=25`), else the oldest of its `Bundle-RequiredExecutionEnvironment`s.
fn manifest_min_java(manifest: &str) -> Option<u32> {
    // Long headers continue on lines starting with a space.
    let mut headers: Vec<String> = Vec::new();
    for line in manifest.lines() {
        match (line.strip_prefix(' '), headers.last_mut()) {
            (Some(rest), Some(last)) => last.push_str(rest),
            _ => headers.push(line.to_owned()),
        }
    }
    let header = |name: &str| headers.iter().find_map(|h| h.strip_prefix(name)?.strip_prefix(':')).map(str::trim);
    if let Some(caps) = header("Require-Capability") {
        let ee = caps.split(',').filter(|c| c.trim_start().starts_with("osgi.ee")).find_map(|c| {
            let v = c.split("version=").nth(1)?;
            let digits: String = v.chars().take_while(char::is_ascii_digit).collect();
            digits.parse::<u32>().ok()
        });
        if ee.is_some() {
            return ee;
        }
    }
    header("Bundle-RequiredExecutionEnvironment")?
        .split(',')
        .filter_map(|ee| ee.trim().strip_prefix("JavaSE-"))
        .filter_map(|v| if v == "1.8" { Some(8) } else { v.parse().ok() })
        .min()
}

/// jdtls `java.configuration.runtimes`: one JDK per Java version (the first
/// found, i.e. `JAVA_HOME` wins), named after its execution environment, so a
/// project targeting Java 21 compiles against a JDK 21 rather than the JDK
/// jdtls itself runs on.
pub fn runtimes(jdks: &[Jdk]) -> Vec<serde_json::Value> {
    let mut by_major: BTreeMap<u32, &Jdk> = BTreeMap::new();
    for j in jdks.iter().filter(|jdk| project_jdk_is_usable(jdk)) {
        by_major.entry(j.major).or_insert(j);
    }
    by_major
        .into_iter()
        .filter(|(major, _)| *major >= 8)
        .map(|(major, j)| {
            let name = if major == 8 { "JavaSE-1.8".to_owned() } else { format!("JavaSE-{major}") };
            json!({ "name": name, "path": j.home.to_string_lossy() })
        })
        .collect()
}

/// Stable FNV-1a hash of a path, for per-workspace directories.
fn path_key(p: &Path) -> String {
    text_key(&p.to_string_lossy())
}

fn text_key(text: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in text.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

/// Adds `arg` as its own `--jvm-arg`, unless the user already set the property it
/// carries: a value of theirs wins, and a second call adds nothing.
fn set_jvm_property(args: &mut Vec<String>, arg: &str) {
    let key = arg.split('=').next().unwrap_or(arg);
    let taken = args.iter().enumerate().any(|(i, a)| {
        let value =
            a.strip_prefix("--jvm-arg=").or_else(|| (i > 0 && args[i - 1] == "--jvm-arg").then_some(a.as_str()));
        value.is_some_and(|a| a.split('=').next() == Some(key))
    });
    if !taken {
        args.push(format!("--jvm-arg={arg}"));
    }
}

fn add_jdtls_proxy_args(args: &mut Vec<String>, proxy: &ide_core::proxy_settings::ProxySettings) {
    for arg in proxy.jvm_args() {
        set_jvm_property(args, &arg);
    }
}

const METADATA_PROPERTY: &str = "java.import.generatesMetadataFilesAtProjectRoot";

/// JDK 25's `ZipFile` validates the ZIP64 extra field, and jars written by older tools
/// carry a size that check rejects: ECJ reports the dependency as "cannot be read or is
/// not a valid ZIP file", the project using it gets a build path error, and every project
/// depending on that one stops compiling — aspectjweaver 1.8.10 stalls a whole Maven
/// build that way, while the same jar loads fine on IDEA's JBR 21. This is how 25 is told
/// to behave the same.
const ZIP64_LENIENCY: &str = "-Djdk.util.zip.disableZip64ExtraFieldValidation=true";

/// jdtls: its Eclipse workspace (`-data`) lives under the IDE's data
/// directory, one per server root, and no Eclipse metadata is written into
/// the project; it runs on a JDK `min_java`+ (via `JAVA_HOME`, which its
/// launcher reads), installed JDKs are registered as runtimes and `bundles`
/// (e.g. the java-debug plugin jar) are loaded into the server. The project
/// JDK, when set, is the default runtime and preferred for running the server;
/// `server_jdk` (the user's choice for the server alone) overrides that.
#[allow(clippy::too_many_arguments)]
pub fn configure_jdtls(
    cfg: &mut LanguageServerConfig,
    server_root: &Path,
    data_dir: &Path,
    jdks: &[Jdk],
    project_jdk: Option<&Jdk>,
    server_jdk: Option<&Jdk>,
    min_java: u32,
    bundles: &[PathBuf],
    lombok: Option<&Path>,
) {
    if cfg.name != "jdtls" {
        return;
    }
    // A Lombok agent from the user's JVM arguments wins.
    let own_agent = crate::lombok::agent_in_args(cfg.args.iter().map(String::as_str));
    let agent = own_agent.as_deref().or(lombok);
    let generated_workspace = !cfg.args.iter().any(|a| a == "-data");
    if generated_workspace {
        // ECJ builds incrementally: classes compiled without (or with another) Lombok
        // agent would be kept, so each agent gets its own workspace and a full build.
        let mut key = match agent {
            Some(jar) => format!("{}-{}", path_key(server_root), path_key(jar)),
            None => path_key(server_root),
        };
        if let Some(paths) = cfg.settings.as_ref().and_then(|s| s.pointer("/java/project/sourcePaths")) {
            // Invisible projects retain a cached resource tree across restarts.
            // A different source model needs a clean import, including new folders.
            key.push_str(&format!("-sources-{}", text_key(&paths.to_string())));
        }
        if let Some(output) = cfg.settings.as_ref().and_then(|s| s.pointer("/java/project/outputPath")) {
            key.push_str(&format!("-out-{}", text_key(&output.to_string())));
        }
        if let Some(libs) = cfg.settings.as_ref().and_then(|s| s.pointer("/java/project/referencedLibraries")) {
            key.push_str(&format!("-libs-{}", text_key(&libs.to_string())));
        }
        // Buildship can read the persisted Java home before applying new Gradle preferences.
        if let Some(home) = cfg
            .settings
            .as_ref()
            .and_then(|s| s.pointer("/java/import/gradle/java/home"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            key.push_str(&format!("-gradle-jvm-{}", text_key(home)));
        }
        let dir = data_dir.join("lsp").join("jdtls").join(key);
        cfg.args.extend(["-data".to_owned(), dir.to_string_lossy().into_owned()]);
    }
    // jdtls reads this one as a system property (its file-system bundle
    // relocates .project / .classpath / .settings into the workspace).
    if !cfg.args.iter().any(|a| a.contains(METADATA_PROPERTY)) {
        cfg.args.push(format!("--jvm-arg=-D{METADATA_PROPERTY}=false"));
    }
    if own_agent.is_none()
        && let Some(jar) = lombok
    {
        cfg.args.push(format!("--jvm-arg=-javaagent:{}", jar.to_string_lossy()));
    }
    crate::jdtls::add_default_vm_args(&mut cfg.args);
    // jdtls resolves Maven dependencies through its own HTTP client, and a JVM reads none
    // of the `HTTP_PROXY` / `HTTPS_PROXY` it inherits: pass the same proxy as system
    // properties. One the user set in their own JVM arguments wins.
    add_jdtls_proxy_args(&mut cfg.args, &ide_core::proxy_settings::proxy());
    // ECJ reads the project's jars with the server JVM's own zip reader, so a jar JDK 25
    // refuses to open takes the whole Maven build with it. IDEA never notices: its JBR 21
    // accepts the same file.
    set_jvm_property(&mut cfg.args, ZIP64_LENIENCY);
    let managed = language_server_runtimes_dir(data_dir);
    let managed = dunce::canonicalize(&managed).unwrap_or(managed);
    let mut excluded_jdks = Vec::new();
    let project_jdks: Vec<_> = project_jdk
        .into_iter()
        .chain(jdks)
        .filter(|jdk| !jdk.home.starts_with(&managed) || project_jdk == Some(*jdk))
        .filter(|jdk| {
            if project_jdk_is_usable(jdk) {
                true
            } else {
                excluded_jdks.push(jdk.home.clone());
                false
            }
        })
        .cloned()
        .collect();
    let project_jdk = project_jdk.filter(|jdk| project_jdks.contains(jdk));
    let mut all: Vec<Jdk> = Vec::new();
    for j in project_jdk.into_iter().chain(jdks).chain(server_jdk) {
        if !all.contains(j) {
            all.push(j.clone());
        }
    }
    let jdks = all.as_slice();
    if cfg.launch_error.is_none() {
        // A `JAVA_HOME` the config inherits (e.g. the project's JDK 8 for
        // compilation) must not run jdtls: a chosen `server_jdk`, else any
        // usable JDK, replaces it when it probes as too old or incomplete for
        // the server (issue #2227). A `JAVA_HOME` that cannot be probed is the
        // user's call and is left untouched.
        let env_jdk = cfg.env.get("JAVA_HOME").and_then(|home| jdk_at(Path::new(home)));
        if cfg.env.contains_key("JAVA_HOME") && env_jdk.is_none() {
            // Unresolvable explicit value: keep it, jdtls reports what it finds.
        } else {
            let existing = env_jdk.filter(|jdk| server_jdk_error(jdk, min_java).is_none());
            let runtime = if let Some(jdk) = server_jdk {
                server_jdk_error(jdk, min_java).map_or(Ok(jdk), Err)
            } else if let Some(jdk) = existing.as_ref() {
                Ok(jdk)
            } else {
                jdtls_runtime(jdks, min_java).ok_or_else(|| missing_runtime_message(jdks, min_java))
            };
            match runtime {
                Ok(jdk) => {
                    cfg.env.insert("JAVA_HOME".to_owned(), jdk.home.to_string_lossy().into_owned());
                }
                Err(e) => cfg.launch_error = Some(e),
            }
        }
    }
    let mut runtimes = runtimes(&project_jdks);
    if let Some(project) = project_jdk.or_else(|| pick_jdk(&project_jdks, project_java_version(server_root))) {
        let name = if project.major == 8 { "JavaSE-1.8".to_owned() } else { format!("JavaSE-{}", project.major) };
        for r in &mut runtimes {
            if r["name"] == name {
                r["path"] = json!(project.home.to_string_lossy());
                r["default"] = json!(true);
            }
        }
    }
    if generated_workspace && !excluded_jdks.is_empty() {
        // JDT retains VM installs in its workspace even after they leave the runtime list.
        excluded_jdks.sort();
        excluded_jdks.dedup();
        let key = text_key(&json!(excluded_jdks).to_string());
        if let Some(at) = cfg.args.iter().position(|a| a == "-data")
            && let Some(data) = cfg.args.get_mut(at + 1)
        {
            data.push_str(&format!("-runtimes-{key}"));
        }
    }
    if !runtimes.is_empty() {
        merge_init_options(cfg, json!({ "settings": { "java": { "configuration": { "runtimes": runtimes } } } }));
    }
    if !bundles.is_empty() {
        let bundles: Vec<String> = bundles.iter().map(|b| b.to_string_lossy().into_owned()).collect();
        merge_init_options(cfg, json!({ "bundles": bundles }));
    }
}

/// Where the JDK that runs jdtls is chosen, named as the settings dialog shows it.
const SERVER_JDK_SETTING: &str = "Settings › Languages & Frameworks › Java › Language Server › JDK";

/// `found JDK 8, 17` / `no JDK was found`.
fn found_jdks(jdks: &[Jdk]) -> String {
    let mut found: Vec<u32> = jdks.iter().map(|j| j.major).collect();
    found.sort_unstable();
    found.dedup();
    if found.is_empty() {
        "no JDK was found".to_owned()
    } else {
        let list: Vec<String> = found.iter().map(u32::to_string).collect();
        format!("found JDK {}", list.join(", "))
    }
}

// The UI offers "Download JDK N" for messages saying "needs JDK N or newer".
fn missing_runtime_message(jdks: &[Jdk], min_java: u32) -> String {
    format!(
        "jdtls needs JDK {min_java} or newer to run ({}). Download JDK {min_java}, or pick an installed one in \
         {SERVER_JDK_SETTING} (it restarts automatically); the project can still target an older Java version.",
        found_jdks(jdks)
    )
}

fn server_jdk_too_old_message(jdk: &Jdk, min_java: u32) -> String {
    format!(
        "The language server JDK ({}, JDK {}) is too old: jdtls needs JDK {min_java} or newer. Download JDK \
         {min_java}, choose another one in {SERVER_JDK_SETTING}, or set it to Auto.",
        jdk.home.display(),
        jdk.major
    )
}

/// Why a module targeting Java `release` can't be built or run with the installed
/// JDKs (none is that new), or `None` when one is (or the release is unknown).
pub fn missing_jdk_message(jdks: &[Jdk], release: Option<u32>) -> Option<String> {
    let release = release?;
    if jdks.iter().any(|j| j.major >= release) {
        return None;
    }
    Some(format!(
        "This project targets Java {release}: it needs JDK {release} or newer ({}). Download JDK {release}, or \
         choose a Project JDK in Settings › Languages & Frameworks › Java.",
        found_jdks(jdks)
    ))
}

/// The `java` launcher of a JDK home.
pub fn java_executable(home: &Path) -> PathBuf {
    home.join("bin").join(crate::exe("java"))
}

/// The JDK to run a project targeting Java `release` with: that exact version,
/// else the oldest newer one, else the newest installed (`None`: any, newest).
pub fn pick_jdk(jdks: &[Jdk], release: Option<u32>) -> Option<&Jdk> {
    let newest = jdks.iter().max_by_key(|j| j.major);
    let Some(release) = release else { return newest };
    jdks.iter()
        .find(|j| j.major == release)
        .or_else(|| jdks.iter().filter(|j| j.major > release).min_by_key(|j| j.major))
        .or(newest)
}

/// Java version a Maven / Gradle module targets: the compiler plugin's `<release>`,
/// `<maven.compiler.release|source|target>`, else `<java.version>` (which reaches the compiler
/// through a parent such as spring-boot-starter-parent), Gradle toolchains
/// (`JavaLanguageVersion.of(21)`) or `sourceCompatibility`. A module that sets none inherits
/// it: from the local Maven parent it names, or from the Gradle build one folder up.
pub fn project_java_version(module_dir: &Path) -> Option<u32> {
    let mut dir = module_dir.to_path_buf();
    let mut pom = read_pom(&dir.join("pom.xml"));
    // Bounded: a broken pair of poms can name each other as parents.
    for _ in 0..16 {
        if let Some(version) = own_java_version(&dir, pom.as_deref()) {
            return Some(version);
        }
        (dir, pom) = parent_build(&dir, pom.as_deref())?;
    }
    None
}

fn read_pom(file: &Path) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    Some(if text.contains("<!--") { crate::lombok::strip_xml_comments(&text) } else { text })
}

/// Keep the actual parent POM: `relativePath` can name a file other than `pom.xml`.
fn parent_build(module: &Path, pom: Option<&str>) -> Option<(PathBuf, Option<String>)> {
    if let Some(pom) = pom {
        let block = |text: &str| Some(text.split_once("<parent>")?.1.split_once("</parent>")?.0.to_owned());
        let declared = block(pom)?;
        let mut file = match xml_value(&declared, "relativePath") {
            // Empty: Maven takes the parent from the repository only.
            Some(path) if path.is_empty() => return None,
            Some(path) => module.join(path),
            None if declared.contains("<relativePath") => return None,
            None => module.join("../pom.xml"),
        };
        if file.is_dir() {
            file.push("pom.xml");
        }
        let file = dunce::canonicalize(&file).ok()?;
        // `spring-boot-starter-parent` from the repository isn't the pom that happens to be there.
        let found = read_pom(&file)?;
        let own = found.replacen(&block(&found).unwrap_or_default(), "", 1);
        let dir = file.parent()?;
        return (xml_value(&own, "artifactId") == xml_value(&declared, "artifactId"))
            .then(|| (dir.to_path_buf(), Some(found)));
    }
    let parent = module.parent()?;
    let gradle = |dir: &Path, names: &[&str]| names.iter().any(|n| dir.join(n).is_file());
    (gradle(module, &["build.gradle.kts", "build.gradle"])
        && gradle(parent, &["settings.gradle.kts", "settings.gradle", "build.gradle.kts", "build.gradle"]))
    .then(|| (parent.to_path_buf(), read_pom(&parent.join("pom.xml"))))
}

fn own_java_version(module_dir: &Path, pom: Option<&str>) -> Option<u32> {
    if let Some(pom) = pom {
        for tag in
            ["release", "maven.compiler.release", "maven.compiler.source", "maven.compiler.target", "java.version"]
        {
            if let Some(v) = xml_value(pom, tag).and_then(|v| parse_java_version(&v)) {
                return Some(v);
            }
        }
    }
    for name in ["build.gradle.kts", "build.gradle"] {
        let Ok(text) = std::fs::read_to_string(module_dir.join(name)) else { continue };
        let text = ide_core::gradle::strip_comments(&text);
        for key in ["JavaLanguageVersion.of(", "jvmToolchain("] {
            if let Some(i) = text.find(key) {
                let rest = &text[i + key.len()..];
                if let Some(v) = parse_java_version(rest.split(')').next().unwrap_or_default()) {
                    return Some(v);
                }
            }
        }
        for key in ["sourceCompatibility", "targetCompatibility"] {
            for (i, _) in text.match_indices(key) {
                let rest = text[i + key.len()..].trim_start_matches([' ', '\t']);
                let rest = rest.strip_prefix('=').map_or(rest, str::trim_start);
                let token: String = rest
                    .chars()
                    .take_while(|&c| !c.is_whitespace() && !matches!(c, ';' | '}'))
                    .collect::<String>()
                    .trim_matches(['\'', '"'])
                    .replace("JavaVersion.VERSION_", "");
                if let Some(v) = parse_java_version(&token.replace('_', ".")) {
                    return Some(v);
                }
            }
        }
    }
    None
}

/// Java versions the Gradle build in `dir` asks a toolchain for (`jvmToolchain(17)`,
/// `JavaLanguageVersion.of(17)`), also in convention plugins of `build-logic` / `buildSrc`.
pub fn gradle_toolchain_versions(dir: &Path) -> Vec<u32> {
    let (mut found, mut pending) = (Vec::new(), vec![(dir.to_path_buf(), 0)]);
    while let Some((dir, depth)) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let (path, name) = (entry.path(), entry.file_name().to_string_lossy().into_owned());
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                let skip =
                    name.starts_with('.') || matches!(name.as_str(), "build" | "bin" | "node_modules" | "target");
                if !skip && depth < 6 {
                    pending.push((path, depth + 1));
                }
            } else if name.ends_with(".gradle") || name.ends_with(".gradle.kts") || name.ends_with(".kt") {
                let Ok(text) = std::fs::read_to_string(&path) else { continue };
                for key in ["JavaLanguageVersion.of(", "jvmToolchain("] {
                    for (i, _) in text.match_indices(key) {
                        let rest = &text[i + key.len()..];
                        found.extend(parse_java_version(rest.split(')').next().unwrap_or_default()));
                    }
                }
            }
        }
    }
    found.sort_unstable();
    found.dedup();
    found
}

pub(crate) fn xml_value(text: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let start = text.find(&open)? + open.len();
    let end = text[start..].find('<')?;
    Some(text[start..start + end].trim().to_owned())
}

/// `21`, `"17"`, `1.8`, `'11'` → feature version.
fn parse_java_version(v: &str) -> Option<u32> {
    let v = v.trim().trim_matches(['"', '\'']);
    let mut parts = v.split('.');
    let first: u32 = parts.next()?.trim().parse().ok()?;
    if first == 1 { parts.next()?.trim().parse().ok() } else { Some(first) }
}

#[cfg(test)]
pub(crate) fn write_test_java(home: &Path) {
    let java = java_executable(home);
    #[cfg(unix)]
    {
        std::fs::write(&java, "#!/bin/sh\necho 'openjdk version 25'\n").unwrap();
        ide_core::script::make_executable(&java);
    }
    #[cfg(windows)]
    {
        static BINARY: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
        let dir = BINARY.get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let source = dir.path().join("java.rs");
            std::fs::write(&source, "fn main() {}\n").unwrap();
            assert!(
                std::process::Command::new("rustc")
                    .arg(source)
                    .arg("-o")
                    .arg(dir.path().join("java.exe"))
                    .status()
                    .unwrap()
                    .success()
            );
            dir
        });
        std::fs::copy(dir.path().join("java.exe"), java).unwrap();
    }
}

#[cfg(test)]
mod tests;

/// The same jar supplies the JDT command and the private Maven output redirector.
pub fn kotlin_bridge_bundle(data_dir: &Path) -> Option<PathBuf> {
    let extension = data_dir.join("kotlin-bridge-1.0.0.jar");
    let bytes = include_bytes!("../../../../../toolkits/kotlin/kotlin-bridge/openidea-kotlin-bridge.jar");
    if std::fs::read(&extension).is_ok_and(|old| old == bytes) {
        return Some(extension);
    }
    let temporary = data_dir.join(format!(
        "kotlin-bridge-{}-{}.tmp",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos()
    ));
    let result = std::fs::create_dir_all(data_dir)
        .and_then(|_| std::fs::write(&temporary, bytes))
        .and_then(|_| std::fs::rename(&temporary, &extension));
    if let Err(error) = result {
        let _ = std::fs::remove_file(temporary);
        tracing::warn!("Kotlin bridge extension unavailable: {error}");
        return std::fs::read(&extension).is_ok_and(|old| old == bytes).then_some(extension);
    }
    Some(extension)
}

#[cfg(test)]
mod kotlin_bridge_bundle_tests {
    #[test]
    fn embeds_both_runtime_targets_and_repairs_a_damaged_installation() {
        let directory = tempfile::tempdir().unwrap();
        let path = super::kotlin_bridge_bundle(directory.path()).unwrap();
        let expected = std::fs::read(&path).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(&expected)).unwrap();
        for (class, major) in [("KotlinLibraries", 65), ("IsolatedOutput", 52)] {
            use std::io::Read;
            let mut bytes = Vec::new();
            archive.by_name(&format!("ai/openidea/kotlin/{class}.class")).unwrap().read_to_end(&mut bytes).unwrap();
            assert_eq!(u16::from_be_bytes([bytes[6], bytes[7]]), major);
        }
        std::fs::write(&path, "incomplete").unwrap();
        assert_eq!(super::kotlin_bridge_bundle(directory.path()), Some(path.clone()));
        assert_eq!(std::fs::read(path).unwrap(), expected);
    }
}

/// Installs the app-owned JDT LS command bundle, falling back to ordinary LSP on IO failure.
pub fn usages_bundle(data_dir: &Path) -> Option<PathBuf> {
    install_bundle(
        data_dir,
        "java-usages",
        "1.23.2",
        include_bytes!("../../../../../toolkits/java/java-usages/openidea-java-usages.jar"),
    )
}

/// Extracts the JDBC bridge into the application's data directory.
pub fn jdbc_bridge_jar(data_dir: &Path) -> Option<PathBuf> {
    install_bundle(
        data_dir,
        "jdbc-bridge",
        "2.0.0",
        include_bytes!("../../../../../toolkits/java/jdbc-bridge/openidea-jdbc-bridge.jar"),
    )
}

/// Extracts the JUnit test runner (`toolkits/java/junit-runner`; JUnit Platform and JUnit 4) into the application's data directory.
pub fn junit_runner_jar(data_dir: &Path) -> Option<PathBuf> {
    install_bundle(
        data_dir,
        "junit-runner",
        "1.0.0",
        include_bytes!("../../../../../toolkits/java/junit-runner/openidea-junit-runner.jar"),
    )
}

/// Extracts the Android preview host helper (`toolkits/java/android-preview`) into the application's data directory.
pub fn android_preview_jar(data_dir: &Path) -> Option<PathBuf> {
    install_bundle(
        data_dir,
        "android-preview",
        "1.0.0",
        include_bytes!("../../../../../toolkits/java/android-preview/openidea-android-preview.jar"),
    )
}

/// The IDE's Java build (`toolkits/java/java-build`): the resident javac server and the Maven
/// extension that records the build model.
const JAVA_BUILD: &[u8] = include_bytes!("../../../../../toolkits/java/java-build/openidea-java-build.jar");

/// Extracts the Java build jar into the application's data directory.
pub fn java_build_jar(data_dir: &Path) -> Option<PathBuf> {
    install_bundle(data_dir, "java-build", "1.0.0", JAVA_BUILD)
}

/// Changes whenever the embedded Java build jar does (FNV-1a of its bytes), so build models
/// recorded by an older extension are prepared again.
pub fn java_build_version() -> String {
    let hash =
        JAVA_BUILD.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3));
    format!("{hash:016x}")
}

/// The JUnit Platform launcher a test classpath needs to start the runner.
#[derive(Debug, PartialEq)]
pub enum JunitLauncher {
    /// The classpath has `junit-platform-launcher` already.
    OnClasspath,
    /// `junit-platform-launcher` of the engine's version, next to the engine jar in its repository.
    Found(PathBuf),
    /// Not found locally: the engine's version, to download.
    Missing(String),
    /// No `junit-platform-engine`, but JUnit 4: the runner uses JUnit 4's own `JUnitCore`.
    Junit4,
    /// Neither the JUnit Platform nor JUnit 4 on the classpath (TestNG alone).
    NoPlatform,
}

/// Like IDEA, the launcher must match the engine's version: a project usually depends on
/// `junit-jupiter` only, which brings the engine but no launcher. The Maven local repository
/// (`…/junit-platform-engine/<v>/…jar`) and the Gradle cache (`…/junit-platform-engine/<v>/<sha1>/…jar`)
/// keep the launcher in a sibling folder.
pub fn junit_launcher(class_paths: &[String]) -> JunitLauncher {
    let name = |p: &str| Path::new(p).file_name().and_then(|n| n.to_str()).unwrap_or_default().to_owned();
    if class_paths.iter().any(|p| name(p).starts_with("junit-platform-launcher-")) {
        return JunitLauncher::OnClasspath;
    }
    let Some((engine, version)) = class_paths.iter().find_map(|p| {
        let version = name(p).strip_prefix("junit-platform-engine-")?.strip_suffix(".jar")?.to_owned();
        Some((PathBuf::from(p), version))
    }) else {
        let junit4 = class_paths.iter().any(|p| {
            let name = name(p);
            (name.starts_with("junit-4.") || name.starts_with("junit-dep-4.")) && name.ends_with(".jar")
        });
        return if junit4 { JunitLauncher::Junit4 } else { JunitLauncher::NoPlatform };
    };
    let jar = format!("junit-platform-launcher-{version}.jar");
    let artifact = engine.ancestors().find(|a| a.file_name().is_some_and(|n| n == "junit-platform-engine"));
    let launcher_dir = artifact.and_then(Path::parent).map(|d| d.join("junit-platform-launcher").join(&version));
    let found = launcher_dir.and_then(|dir| {
        let direct = dir.join(&jar);
        if direct.is_file() {
            return Some(direct);
        }
        std::fs::read_dir(&dir).ok()?.flatten().map(|e| e.path().join(&jar)).find(|p| p.is_file())
    });
    match found {
        Some(path) => JunitLauncher::Found(path),
        None => JunitLauncher::Missing(version),
    }
}

#[cfg(test)]
mod junit_launcher_tests {
    use super::{JunitLauncher, junit_launcher};

    #[test]
    fn finds_the_launcher_of_the_engine_version_in_maven_and_gradle_repositories() {
        let dir = tempfile::tempdir().unwrap();
        let s = |p: &std::path::Path| p.to_string_lossy().into_owned();
        let maven = dir.path().join("m2/org/junit/platform");
        let maven_engine = maven.join("junit-platform-engine/1.11.3/junit-platform-engine-1.11.3.jar");
        let maven_launcher = maven.join("junit-platform-launcher/1.11.3/junit-platform-launcher-1.11.3.jar");
        let gradle = dir.path().join("gradle/files-2.1/org.junit.platform");
        let gradle_engine = gradle.join("junit-platform-engine/1.10.2/aaa/junit-platform-engine-1.10.2.jar");
        let gradle_launcher = gradle.join("junit-platform-launcher/1.10.2/bbb/junit-platform-launcher-1.10.2.jar");
        for jar in [&maven_engine, &maven_launcher, &gradle_engine, &gradle_launcher] {
            std::fs::create_dir_all(jar.parent().unwrap()).unwrap();
            std::fs::write(jar, "").unwrap();
        }
        assert_eq!(junit_launcher(&["classes".into(), s(&maven_engine)]), JunitLauncher::Found(maven_launcher));
        assert_eq!(junit_launcher(&[s(&gradle_engine)]), JunitLauncher::Found(gradle_launcher));
        let other = dir.path().join("lib/junit-platform-engine-1.9.0.jar");
        assert_eq!(junit_launcher(&[s(&other)]), JunitLauncher::Missing("1.9.0".into()));
        assert_eq!(
            junit_launcher(&[s(&other), "/x/junit-platform-launcher-1.9.0.jar".into()]),
            JunitLauncher::OnClasspath
        );
        assert_eq!(junit_launcher(&["/x/junit-4.13.2.jar".into()]), JunitLauncher::Junit4);
        assert_eq!(junit_launcher(&["/x/testng-7.10.2.jar".into()]), JunitLauncher::NoPlatform);
    }
}

/// Installs the app-owned JDT LS bundle that inspects java-debug's JVMs.
pub fn jvm_inspect_bundle(data_dir: &Path) -> Option<PathBuf> {
    install_bundle(
        data_dir,
        "jvm-inspect",
        "1.4.0",
        include_bytes!("../../../../../toolkits/java/jvm-inspect/openidea-jvm-inspect.jar"),
    )
}

/// `version` must match the jar's `Bundle-Version`: jdtls (OSGi) caches bundles by it.
fn install_bundle(data_dir: &Path, stem: &str, version: &str, bytes: &'static [u8]) -> Option<PathBuf> {
    let extension = data_dir.join(format!("{stem}-{version}.jar"));
    if std::fs::read(&extension).is_ok_and(|old| old == bytes) {
        clean_bundles(data_dir, stem, &extension);
        return Some(extension);
    }
    // Write then rename: another window must never read a partially written jar.
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
    let temporary = data_dir.join(format!("{stem}-{}-{nonce}.tmp", std::process::id()));
    let result = std::fs::create_dir_all(data_dir)
        .and_then(|_| std::fs::write(&temporary, bytes))
        .and_then(|_| std::fs::rename(&temporary, &extension));
    match result {
        Ok(()) => {
            clean_bundles(data_dir, stem, &extension);
            Some(extension)
        }
        Err(e) => {
            let _ = std::fs::remove_file(&temporary);
            if std::fs::read(&extension).is_ok_and(|old| old == bytes) {
                clean_bundles(data_dir, stem, &extension);
                return Some(extension);
            }
            tracing::warn!("JDT LS extension {stem} unavailable: {e}");
            None
        }
    }
}

fn clean_bundles(data_dir: &Path, stem: &str, current: &Path) {
    let Ok(entries) = std::fs::read_dir(data_dir) else { return };
    let prefix = format!("{stem}-");
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
        let Some(suffix) = name.strip_prefix(prefix.as_str()) else { continue };
        let numeric = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
        let old_jar = suffix.strip_suffix(".jar").is_some_and(|v| {
            let parts: Vec<_> = v.split('.').collect();
            parts.len() == 3 && parts.into_iter().all(numeric)
        }) && path != current;
        // Preserve recent temporary files: another window may still be installing.
        let stale_temp = suffix
            .strip_suffix(".tmp")
            .and_then(|v| v.split_once('-'))
            .is_some_and(|(pid, nonce)| numeric(pid) && numeric(nonce))
            && entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age.as_secs() > 24 * 60 * 60);
        if old_jar || stale_temp {
            // A running server can hold an old bundle open on Windows.
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod usages_bundle_tests {
    #[test]
    fn cleans_old_bundles_and_abandoned_temporary_files_on_install_and_reuse() {
        let dir = tempfile::tempdir().unwrap();
        for reuse in [false, true] {
            let old = dir.path().join("java-usages-1.0.0.jar");
            let stale = dir.path().join("java-usages-123-456.tmp");
            std::fs::write(&old, b"old").unwrap();
            std::fs::write(&stale, b"partial").unwrap();
            let times = std::fs::FileTimes::new()
                .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(48 * 60 * 60));
            std::fs::File::options().write(true).open(&stale).unwrap().set_times(times).unwrap();
            for name in ["java-usages-123-789.tmp", "java-usages-custom.jar", "other.jar", "java-usages-not-ours.tmp"] {
                std::fs::write(dir.path().join(name), b"keep").unwrap();
            }
            let jar = super::usages_bundle(dir.path()).unwrap();
            assert!(jar.exists());
            assert!(!old.exists(), "reuse={reuse}");
            assert!(!stale.exists(), "reuse={reuse}");
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 5);
        }
    }

    #[test]
    fn jvm_inspect_bundle_installs_and_cleans_old_versions() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["jvm-inspect-0.9.0.jar", "java-usages-1.7.0.jar"] {
            std::fs::write(dir.path().join(name), b"old").unwrap();
        }
        let jar = super::jvm_inspect_bundle(dir.path()).unwrap();
        assert_eq!(jar, dir.path().join("jvm-inspect-1.4.0.jar"));
        assert_eq!(
            std::fs::read(&jar).unwrap(),
            include_bytes!("../../../../../toolkits/java/jvm-inspect/openidea-jvm-inspect.jar")
        );
        assert!(!dir.path().join("jvm-inspect-0.9.0.jar").exists());
        assert_eq!(std::fs::read(dir.path().join("java-usages-1.7.0.jar")).unwrap(), b"old");
    }

    #[test]
    fn installs_the_exact_bundle_and_reuses_it() {
        let dir = tempfile::tempdir().unwrap();
        let jar = super::usages_bundle(dir.path()).unwrap();
        assert_eq!(
            std::fs::read(&jar).unwrap(),
            include_bytes!("../../../../../toolkits/java/java-usages/openidea-java-usages.jar")
        );
        assert_eq!(super::usages_bundle(dir.path()), Some(jar));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn gradle_toolchains_are_read_from_the_whole_build() {
        let tmp = tempfile::tempdir().unwrap();
        let plugins = tmp.path().join("build-logic/src/main/kotlin");
        std::fs::create_dir_all(&plugins).unwrap();
        std::fs::create_dir_all(tmp.path().join("app/build")).unwrap();
        std::fs::write(plugins.join("kotlin-conventions.gradle.kts"), "kotlin { jvmToolchain(17) }").unwrap();
        std::fs::write(
            plugins.join("java-conventions.gradle.kts"),
            "toolchain { languageVersion.set(JavaLanguageVersion.of(11)) }",
        )
        .unwrap();
        std::fs::write(tmp.path().join("app/build/x.gradle.kts"), "jvmToolchain(8)").unwrap();
        assert_eq!(crate::java::gradle_toolchain_versions(tmp.path()), [11, 17]);
    }

    #[test]
    fn android_preview_jar_installs_and_matches_embedded_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let jar = super::android_preview_jar(dir.path()).unwrap();
        assert_eq!(jar, dir.path().join("android-preview-1.0.0.jar"));
        assert_eq!(
            std::fs::read(&jar).unwrap(),
            include_bytes!("../../../../../toolkits/java/android-preview/openidea-android-preview.jar")
        );
    }
}
