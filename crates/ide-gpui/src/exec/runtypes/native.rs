//! C, C++, Kotlin and Rust files that a compile step builds before they run, and the folder of each such run.

use super::*;

/// A file of the run cache named after `file` and its path's hash, so equal names in two folders do not meet; `salt`
/// keeps two outputs of one file apart.
fn compiled(file: &str, salt: &str, ext: &str) -> String {
    use std::hash::{Hash as _, Hasher as _};
    let stem = std::path::Path::new(file).file_stem().map_or("main".into(), |s| s.to_string_lossy());
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    file.hash(&mut hasher);
    if !salt.is_empty() {
        salt.hash(&mut hasher);
    }
    let name = format!("{stem}-{:08x}{ext}", hasher.finish() as u32);
    run_dir().join(name).to_string_lossy().into_owned()
}

/// The folder compiled single files run from: always one of the user's own, as the binaries in it are run.
pub fn run_dir() -> std::path::PathBuf {
    ide_sdk::locate::compile_dir().unwrap_or_else(|_| {
        dirs::cache_dir().or_else(dirs::home_dir).unwrap_or_else(first_run_dir).join("openidea-run")
    })
}

/// [`run_dir`] of the first versions, still named by the steps saved then.
fn first_run_dir() -> std::path::PathBuf {
    std::env::temp_dir().join("openidea-run")
}

fn exe() -> &'static str {
    if cfg!(windows) { ".exe" } else { "" }
}

/// The binary a C/C++ Single File configuration compiles `file` into, in the run cache (web: `compiled`).
pub fn cc_output(file: &str) -> String {
    compiled(file, "", exe())
}

/// The binary a Rust Single File configuration compiles `file` into: the test build and the program differ.
pub fn rustc_output(file: &str, test: bool) -> String {
    compiled(file, if test { "test" } else { "" }, exe())
}

/// The shell line that compiles a C/C++ Single File configuration: its before launch step.
pub fn cc_build_line(q: &Params) -> String {
    cc_line(q, cfg!(windows))
}

/// A word of a compile line: its text, and whether it is quoted strictly (a path, which may hold any character) or
/// as the C/C++ configurations always did (the compiler and the flags, where `~` and `*` are the shell's to expand).
type Word = (String, bool);

/// `sh` runs the line, or `cmd` on Windows, whose `mkdir` has no `-p` and fails on a folder that exists.
pub(super) fn cc_line(q: &Params, windows: bool) -> String {
    compile_line(&cc_words(q), windows, false)
}

pub(super) fn cc_words(q: &Params) -> Vec<Word> {
    let file = p(q, "file").trim();
    let compiler = match p(q, "compiler").trim() {
        "" if file.ends_with(".c") => "cc",
        "" => "c++",
        compiler => compiler,
    };
    let lax = |w: String| (w, false);
    let strict = |w: String| (w, true);
    [
        vec![lax(compiler.to_owned()), lax("-g".to_owned())],
        words(q, "flags").into_iter().map(lax).collect(),
        vec![lax("-o".to_owned()), strict(cc_output(file)), strict(file.to_owned())],
    ]
    .concat()
}

/// `words` as the line that creates the run cache folder and then runs them, for `sh` or for `cmd`. `legacy` quotes
/// every word as the first versions did, to recognise a step saved then.
pub(super) fn compile_line(words: &[Word], windows: bool, legacy: bool) -> String {
    let dir = run_dir().to_string_lossy().into_owned();
    if windows {
        let (compiler, args) = words.split_first().expect("the compiler");
        let words: Vec<String> = std::iter::once(cmd_path(&compiler.0))
            .chain(args.iter().map(|(w, strict)| cmd_word(w, *strict && !legacy)))
            .collect();
        return format!("(if not exist {0} mkdir {0}) && {1}", cmd_path(&dir), words.join(" "));
    }
    let line: Vec<String> = words.iter().map(|(w, strict)| sh_arg(w, *strict && !legacy)).collect();
    format!("mkdir -p {} && {}", sh_arg(&dir, !legacy), line.join(" "))
}

/// A word of an `sh` line: `strict` quotes whatever the shell reads as its own (a leading `~/` stays); else it is
/// quoted only where a blank or a quote needs it.
pub(super) fn sh_arg(word: &str, strict: bool) -> String {
    if !strict {
        return join_args(&[word.to_owned()]);
    }
    let (home, rest) = word.strip_prefix("~/").map_or(("", word), |rest| ("~/", rest));
    let plain = !rest.is_empty() && rest.chars().all(|c| c.is_ascii_alphanumeric() || "_-./:=+,@%".contains(c));
    if plain { word.to_owned() } else { format!("{home}{}", sh_quote(rest)) }
}

/// The compile steps a configuration of type `id` with `q` had under any earlier quoting or run folder, for either
/// shell.
pub(super) fn step_lines(id: &str, q: &Params) -> Vec<String> {
    let words = match id {
        "cc" => cc_words(q),
        "rustc" => rustc_words(q, None, None),
        "kotlin-file" => kotlin_words(q).unwrap_or_default(),
        _ => return Vec::new(),
    };
    if words.is_empty() {
        return Vec::new();
    }
    [(false, false), (true, false), (false, true), (true, true)]
        .map(|(windows, legacy)| compile_line(&words, windows, legacy))
        .into_iter()
        .flat_map(|line| [line.replace(&*run_dir().to_string_lossy(), &first_run_dir().to_string_lossy()), line])
        .collect()
}

/// The jar a Kotlin File configuration compiles the `.kt` file `file` into, in the run cache.
pub(super) fn kotlin_jar(file: &str) -> String {
    compiled(file, "", ".jar")
}

fn kotlin_compiler(q: &Params) -> &str {
    Some(p(q, "compiler").trim()).filter(|c| !c.is_empty()).unwrap_or("kotlinc")
}

fn kotlin_words(q: &Params) -> Option<Vec<Word>> {
    let file = p(q, "file").trim();
    let words = [kotlin_compiler(q), file, "-include-runtime", "-d", &kotlin_jar(file)];
    (!file.ends_with(".kts")).then(|| words.map(|w| (w.to_owned(), true)).to_vec())
}

/// The compile step of a Kotlin File configuration: none for a `.kts` script, which `kotlinc -script` runs.
pub(super) fn kotlin_line(q: &Params, windows: bool) -> Option<String> {
    kotlin_words(q).map(|words| compile_line(&words, windows, false))
}

/// The before launch step of a configuration of type `id` with `q`, as `windows` runs it.
pub(super) fn build_step(id: &str, q: &Params, windows: bool) -> Option<String> {
    match id {
        "cc" => Some(cc_line(q, windows)),
        "rustc" => Some(compile_line(&rustc_words(q, None, None), windows, false)),
        "kotlin-file" => kotlin_line(q, windows),
        _ => None,
    }
}

/// Why a Kotlin File run of `config` cannot start: a Gradle build script, a `.kt` file on another run target, or a
/// compiler on no path the run searches (a path to it that exists counts). `root` is the project folder.
pub fn kotlin_unavailable(config: &RunConfig, root: &std::path::Path) -> Option<String> {
    if config.kind != "kotlin-file" {
        return None;
    }
    let file = p(&config.extras.params, "file").trim();
    if [file].into_iter().chain(config.args.iter().map(String::as_str)).any(|a| a.ends_with(".gradle.kts")) {
        return Some("A Gradle build script is not run as a Kotlin script: run its tasks with Gradle.".into());
    }
    if config.extras.target.as_deref().is_some_and(|t| !t.is_empty()) {
        let why = "A .kt file is compiled on this machine and cannot run on another run target: choose Local.";
        return file.ends_with(".kt").then(|| why.into());
    }
    let compiler = kotlin_compiler(&config.extras.params);
    let dir = config.cwd.as_deref().map_or_else(|| root.to_path_buf(), |d| root.join(d));
    let found = if compiler.contains(['/', '\\']) {
        dir.join(compiler).is_file()
    } else {
        ide_core::process::find_executable(compiler, &ide_run::wrap::search_path_in(config, &dir)).is_some()
    };
    let install =
        if cfg!(windows) { "`scoop install kotlin`" } else { "`brew install kotlin` or `sdk install kotlin`" };
    (!found).then(|| {
        format!(
            "Kotlin File needs the Kotlin compiler: '{compiler}' was not found. Install it (for example {install}) \
             or set Kotlin compiler in the run configuration."
        )
    })
}

/// The crate name `rustc` is given for `file`: its stem with every character a crate name cannot have replaced.
pub(super) fn crate_name(file: &str) -> String {
    let stem = std::path::Path::new(file).file_stem().map_or("main".into(), |s| s.to_string_lossy());
    let name: String = stem.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) { format!("_{name}") } else { name }
}

/// The words of the compile step of a Rust Single File configuration, into `out` (the launch's own folder; the preview
/// path of [`rustc_output`] when none). `compiler` stands for the form's empty compiler (the project's `rustc`).
pub(super) fn rustc_words(q: &Params, compiler: Option<&str>, out: Option<&str>) -> Vec<Word> {
    let (file, test) = (p(q, "file").trim(), p(q, "test") == "true");
    let compiler = match p(q, "compiler").trim() {
        "" => compiler.unwrap_or("rustc"),
        compiler => compiler,
    };
    let flags = words(q, "flags");
    let named = flags.iter().any(|f| f == "--crate-name" || f.starts_with("--crate-name="));
    let lax = |w: String| (w, false);
    let strict = |w: String| (w, true);
    [
        vec![lax(compiler.to_owned()), lax("-g".to_owned())],
        if test { vec![lax("--test".to_owned())] } else { Vec::new() },
        if named { Vec::new() } else { vec![lax("--crate-name".to_owned()), strict(crate_name(file))] },
        flags.into_iter().map(lax).collect(),
        vec![
            lax("-o".to_owned()),
            strict(out.map_or_else(|| rustc_output(file, test), str::to_owned)),
            strict(file.to_owned()),
        ],
    ]
    .concat()
}

pub fn rustc_build_line(q: &Params) -> String {
    compile_line(&rustc_words(q, None, None), cfg!(windows), false)
}

/// The compile step a Rust Single File configuration runs for its saved `target`: the saved line, with `compiler`
/// (the project's `rustc`) where the form names none and `out` as the output. On Windows a step saved as the `sh`
/// line is the cmd one.
pub fn rustc_step(q: &Params, target: &str, compiler: Option<&str>, out: &str) -> String {
    rustc_step_for(q, target, compiler, out, cfg!(windows))
}

/// Whether `target` is the compile step this configuration saves, the only one whose output goes to the launch's folder.
pub fn rustc_compiles(q: &Params, target: &str) -> bool {
    rustc_compiles_for(q, target)
}

pub(super) fn rustc_compiles_for(q: &Params, target: &str) -> bool {
    step_lines("rustc", q).iter().any(|l| l == target)
}

pub(super) fn rustc_step_for(q: &Params, target: &str, compiler: Option<&str>, out: &str, windows: bool) -> String {
    if rustc_compiles_for(q, target) {
        compile_line(&rustc_words(q, compiler, Some(out)), windows, false)
    } else {
        target.to_owned()
    }
}

/// The folder one launch of a Rust Single File configuration compiles into, in the run cache. It is removed when
/// dropped: after the run or debug session ended, or when the launch was refused, failed or cancelled.
pub struct RunDir(std::path::PathBuf);

pub(super) const RUN_DIR: &str = "rustc-run-";

impl RunDir {
    /// A new folder; the folders of this kind a crash or a quit left over a day ago are removed first.
    pub fn create() -> std::io::Result<RunDir> {
        static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let base = ide_sdk::locate::compile_dir()?;
        let day = std::time::Duration::from_secs(24 * 60 * 60);
        for entry in std::fs::read_dir(&base)?.flatten() {
            let old = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
            let name = entry.file_name().to_string_lossy().into_owned();
            let owner = name.strip_prefix(RUN_DIR).and_then(|r| r.split('-').next()?.parse::<u32>().ok());
            if owner.is_some_and(|pid| !ide_core::process::process_alive(pid)) && old.is_some_and(|age| age > day) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
        let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = base.join(format!("{RUN_DIR}{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir(&path)?;
        Ok(RunDir(path))
    }

    pub fn path(&self) -> &std::path::Path {
        &self.0
    }

    /// The binary `file` compiles into here.
    pub fn binary(&self, file: &str) -> String {
        let ext = if cfg!(windows) { ".exe" } else { "" };
        self.0.join(format!("{}{ext}", crate_name(file))).to_string_lossy().into_owned()
    }
}

impl Drop for RunDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The compile step a C/C++ Single File configuration runs for its saved `target`. On Windows a step saved before
/// the step was a cmd line is the `sh` one, whose `mkdir -p` cmd cannot run: the current line runs in its place.
pub fn cc_step(q: &Params, target: &str) -> String {
    cc_step_for(q, target, cfg!(windows))
}

pub(super) fn cc_step_for(q: &Params, target: &str, windows: bool) -> String {
    let saved_for_sh = |legacy| compile_line(&cc_words(q), false, legacy);
    if windows && (target == saved_for_sh(false) || target == saved_for_sh(true)) {
        cc_line(q, true)
    } else {
        target.to_owned()
    }
}

/// A path as cmd reads a command name or a builtin's argument: quoted when it has a blank or a character of cmd's own.
/// A Windows path has no quote in it.
fn cmd_path(w: &str) -> String {
    let plain = !w.is_empty() && !w.contains(|c: char| c.is_whitespace() || "\"&|<>^()%!,;=".contains(c));
    if plain { w.to_owned() } else { format!("\"{w}\"") }
}

/// An argument of a program cmd starts: quoted as the program's C runtime reads it back (the backslashes before a
/// quote and at the end of the word doubled), then with cmd's own characters escaped, so that cmd hands it on as it
/// is and no `&`, `|` or `>` in it starts another command. `strict` also quotes a word with a character of cmd's own
/// and no blank: a batch file (`kotlinc.bat`) reads its arguments again.
pub(super) fn cmd_word(w: &str, strict: bool) -> String {
    let special = |c: char| c.is_whitespace() || (if strict { "\"&|<>^()%!,;" } else { "\"" }).contains(c);
    let quoted = if !w.is_empty() && !w.contains(special) {
        w.to_owned()
    } else {
        let mut out = String::from('"');
        let mut slashes = 0;
        for c in w.chars() {
            if c == '\\' {
                slashes += 1;
                continue;
            }
            out.extend(std::iter::repeat_n('\\', if c == '"' { 2 * slashes + 1 } else { slashes }));
            out.push(c);
            slashes = 0;
        }
        out.extend(std::iter::repeat_n('\\', 2 * slashes));
        out.push('"');
        out
    };
    let mut out = String::with_capacity(quoted.len());
    for c in quoted.chars() {
        if "()%!^\"<>&|".contains(c) {
            out.push('^');
        }
        out.push(c);
    }
    out
}

pub(super) static CC: Type = Type {
    id: "cc",
    label: "C/C++ Single File",
    owns_cwd: false,
    defaults: &[],
    fields: &[
        req("file", "Source file"),
        f("compiler", "Compiler"),
        f("flags", "Compiler flags"),
        f("programArgs", "Program arguments"),
    ],
    line: |q| line(cc_output(p(q, "file").trim()), words(q, "programArgs")),
    // Only the IDE makes these, always with their params.
    from: |_| None,
};

pub(super) static KOTLIN_FILE: Type = Type {
    id: "kotlin-file",
    label: "Kotlin File",
    owns_cwd: false,
    defaults: &[],
    fields: &[
        req("file", "Source file"),
        Field { visible: |q| p(q, "file").trim().ends_with(".kt"), ..req("mainClass", "Main class") },
        f("compiler", "Kotlin compiler"),
        f("programArgs", "Program arguments"),
    ],
    line: |q| {
        let file = p(q, "file").trim();
        let args = words(q, "programArgs");
        if file.ends_with(".kts") {
            let separator = if args.is_empty() { vec![] } else { vec!["--".to_owned()] };
            let head = vec!["-script".to_owned(), file.to_owned()];
            return line(kotlin_compiler(q), [head, separator, args].concat());
        }
        let head = vec!["-cp".to_owned(), kotlin_jar(file), p(q, "mainClass").trim().to_owned()];
        line("java", [head, args].concat())
    },
    // Only the IDE makes these, always with their params.
    from: |_| None,
};

pub(super) static RUSTC: Type = Type {
    id: "rustc",
    label: "Rust Single File",
    owns_cwd: false,
    defaults: &[("flags", "--edition 2024")],
    fields: &[
        req("file", "Source file"),
        f("compiler", "Compiler"),
        f("flags", "Compiler flags"),
        f("programArgs", "Program arguments"),
        check("test", "Build the tests (--test)"),
    ],
    line: |q| line(rustc_output(p(q, "file").trim(), p(q, "test") == "true"), words(q, "programArgs")),
    // Only the IDE makes these, always with their params.
    from: |_| None,
};

/// CLion's CMake Application: the target's binary, built by the before launch step the detection added.
pub(super) static CMAKE_APPLICATION: Type = Type {
    id: "cmake-application",
    label: "CMake Application",
    owns_cwd: false,
    defaults: &[],
    fields: &[req("executable", "Executable"), f("programArgs", "Program arguments")],
    line: |q| line(p(q, "executable").trim(), words(q, "programArgs")),
    from: |c| Some(params(&[("executable", c.command.clone()), ("programArgs", join_args(&c.args))])),
};
