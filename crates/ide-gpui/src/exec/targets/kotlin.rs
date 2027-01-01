//! Kotlin and the JVM's builds: Kotest specs, programs of a file, and the Gradle or Maven task that runs a test.

use super::*;

const KOTEST_STYLES: [&str; 4] = ["FunSpec", "StringSpec", "DescribeSpec", "BehaviorSpec"];

/// The builder calls that name a test or a container in a Kotest spec style.
fn kotest_calls(style: &str) -> &'static [&'static str] {
    match style {
        "FunSpec" => &["test", "context"],
        "DescribeSpec" => &["describe", "context", "it"],
        "BehaviorSpec" => &["Given", "given", "When", "`when`", "Then", "then", "And", "and", "Context", "context"],
        _ => &[],
    }
}

/// The first string literal of `s` when it is plain text (no template); `s` starts at its quote.
fn literal(s: &str) -> Option<(String, &str)> {
    let mut out = String::new();
    let mut chars = s.strip_prefix('"')?.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Some((out, &s[i + 2..])),
            '$' => return None,
            '\\' => out.push(match chars.next()?.1 {
                'n' => '\n',
                't' => '\t',
                c => c,
            }),
            c => out.push(c),
        }
    }
    None
}

/// The test a line of a Kotest spec names: `test("x")`, `describe("x")`, `Given("x")`, a StringSpec `"x" {`.
fn kotest_name(t: &str, style: &str) -> Option<String> {
    if style == "StringSpec" {
        let (name, rest) = literal(t)?;
        let rest = rest.trim_start();
        return (rest.starts_with('{') || rest.starts_with(".config(")).then_some(name);
    }
    let call =
        kotest_calls(style).iter().find(|c| t.strip_prefix(**c).is_some_and(|r| r.trim_start().starts_with('(')))?;
    let (name, _) = literal(t[call.len()..].trim_start()[1..].trim_start())?;
    Some(name)
}

/// The row a line of a `withData(…)` call names: a string, or the key of a `"key" to value` pair.
fn data_row(t: &str) -> Option<String> {
    let (name, rest) = literal(t)?;
    let rest = rest.trim_start();
    (rest.is_empty() || rest.starts_with(',') || rest.starts_with(')') || rest.starts_with("to ")).then_some(name)
}

/// Kotest specs (FunSpec, StringSpec, DescribeSpec, BehaviorSpec): the spec as the suite, then its containers and
/// tests by name, nested ones under their containers (`[spec, outer, …, test]`), and the literal rows of
/// `withData`.
pub(super) fn kotest(text: &str) -> Vec<Target> {
    static SPEC: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"^\s*(?:(?:public|internal|private|open|abstract)\s+)*class\s+(\w+)\s*(?:\([^)]*\))?\s*:\s*(?:io\.kotest\.core\.spec\.style\.)?(\w+)\b",
        )
        .expect("a valid pattern")
    });
    let package =
        text.lines().find_map(|l| l.trim().strip_prefix("package ")).map(|p| p.trim_end_matches(';').trim().to_owned());
    let mut out: Vec<Target> = Vec::new();
    // The spec: its class, style and the depth its body closes at; the open containers: (depth, name, target).
    let mut spec: Option<(String, &str, i32)> = None;
    let mut open: Vec<(i32, String, usize)> = Vec::new();
    let (mut depth, mut rows) = (0i32, None::<i32>);
    for (row, raw) in text.lines().enumerate() {
        let row = row as u32;
        let code = code_only(raw);
        let t = raw.trim();
        let before = depth;
        let parens = code.matches('(').count() as i32 - code.matches(')').count() as i32;
        depth += code.matches('{').count() as i32 - code.matches('}').count() as i32;
        open.retain(|o| o.0 <= before);
        if spec.as_ref().is_some_and(|s| before <= s.2) {
            spec = None;
        }
        if let Some(m) = SPEC.captures(raw).filter(|m| KOTEST_STYLES.contains(&&m[2])) {
            let class = package.as_ref().map_or_else(|| m[1].to_owned(), |p| format!("{p}.{}", &m[1]));
            out.push(Target { row, kind: Kind::Suite, name: m[1].to_owned(), path: vec![class.clone()] });
            let style = KOTEST_STYLES.iter().copied().find(|s| *s == &m[2]).unwrap_or_default();
            spec = Some((class, style, before));
            open.clear();
            continue;
        }
        let Some((class, style, _)) = spec.clone() else { continue };
        if let Some(inside) = rows.as_mut() {
            *inside += parens;
            if *inside <= 0 {
                rows = None;
            }
            if let Some(name) = data_row(t) {
                out.push(target_under(&class, &open, name, row));
            }
            continue;
        }
        if t.starts_with("withData(") && parens > 0 {
            rows = Some(parens);
            continue;
        }
        let Some(name) = kotest_name(t, style) else { continue };
        if let Some(parent) = open.last() {
            out[parent.2].kind = Kind::Suite;
        }
        out.push(target_under(&class, &open, name.clone(), row));
        if depth > before {
            open.push((depth, name, out.len() - 1));
        }
    }
    out
}

fn target_under(class: &str, open: &[(i32, String, usize)], name: String, row: u32) -> Target {
    let simple = class.rsplit('.').next().unwrap_or(class);
    let names: Vec<String> = open.iter().map(|o| o.1.clone()).chain([name]).collect();
    Target {
        row,
        kind: Kind::Test,
        name: format!("{simple} > {}", names.join(" > ")),
        path: std::iter::once(class.to_owned()).chain(names).collect(),
    }
}

/// The `kotest_filter_tests` pattern that runs the test at `names` (outer containers first) and everything in it.
/// Kotest matches the whole test path (`outer -- inner`) and every container on the way, and reads `*` as any text
/// and `,` as a separator.
pub fn kotest_filter(names: &[String]) -> String {
    let escape = |n: &str| {
        n.chars()
            .map(|c| match c {
                '*' | ',' => ".".to_owned(),
                c if "\\.+?^$(){}[]|".contains(c) => format!("\\{c}"),
                c => c.to_string(),
            })
            .collect::<String>()
    };
    let mut names = names.iter().rev();
    let Some(last) = names.next() else { return String::new() };
    names.fold(format!("{}( -- *)?", escape(last)), |inner, n| format!("{}( -- {inner})?", escape(n)))
}

/// The command line that starts the nearest wrapper script (`gradlew`, `mvnw`) at or above `file` inside
/// `project`, from the run directory `cwd`: a POSIX relative path, so a run on another system and a saved
/// `run.toml` stay portable (`ide-run` maps it to `gradlew.bat` on Windows).
pub(crate) fn nearest_wrapper(file: &Path, project: &Path, cwd: &Path, name: &'static str) -> Option<String> {
    let script = ide_core::process::wrapper_file(name, cfg!(windows));
    let dir = file.ancestors().take_while(|d| d.starts_with(project)).find(|d| d.join(script).is_file())?;
    Some(match cwd.strip_prefix(dir) {
        Ok(up) if up.as_os_str().is_empty() => format!("./{name}"),
        Ok(up) => format!("{}{name}", "../".repeat(up.components().count())),
        Err(_) => format!("{}/{name}", dir.strip_prefix(cwd).ok()?.to_string_lossy().replace('\\', "/")),
    })
}

/// The class that holds the top-level functions of a Kotlin file: `<File>Kt`, the file name made a Java identifier with
/// its first letter in capitals, or the name of `@file:JvmName` when `text` has one.
pub(crate) fn file_class(package: &str, file: &Path, text: Option<&str>) -> Option<String> {
    let stem = file.file_stem()?.to_string_lossy();
    let mut chars = stem.chars().map(|c| if c.is_alphanumeric() || c == '_' { c } else { '_' });
    let first = chars.next()?;
    let mut name: String = if first.is_ascii_digit() { format!("_{first}") } else { first.to_uppercase().collect() };
    name.extend(chars);
    let jvm_name = text.and_then(|t| {
        let rest = &t[t.find("@file:JvmName(\"")? + "@file:JvmName(\"".len()..];
        Some(rest[..rest.find('"')?].to_owned()).filter(|n| !n.is_empty())
    });
    let name = jvm_name.unwrap_or_else(|| format!("{name}Kt"));
    Some(if package.is_empty() { name } else { format!("{package}.{name}") })
}

/// The configuration that runs a Kotlin file no build owns, with `kotlinc`: a `.kts` script as it is, a `.kt` file
/// compiled into the run cache by a before launch step and started on the class of its `main`.
pub(super) fn kotlin_file_config(target: &Target, file: &Path, rel: &str, text: Option<&str>) -> Option<RunConfig> {
    let script = rel.ends_with(".kts");
    let mut params = vec![("file", file.to_string_lossy().into_owned())];
    let id = if script {
        format!("context:file:{rel}")
    } else {
        let saved = text.is_none().then(|| std::fs::read_to_string(file).ok()).flatten();
        let class = match target.path.as_slice() {
            [package, top] if top == "top-level" => file_class(package, file, text.or(saved.as_deref()))?,
            [class] if !class.is_empty() => class.clone(),
            _ => return None,
        };
        params.push(("mainClass", class.clone()));
        format!("context:file:{rel}:{class}")
    };
    let config = RunConfig {
        id,
        name: file.file_name()?.to_string_lossy().into_owned(),
        kind: "kotlin-file".into(),
        command: String::new(),
        args: Vec::new(),
        cwd: Some(file.parent()?.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    let ty = crate::exec::runtypes::type_for("kotlin-file")?;
    Some(ty.apply(config, params.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()))
}

/// Whether a build descriptor sits in a folder of `file` or above it.
pub(super) fn has_build(file: &Path) -> bool {
    const BUILDS: [&str; 5] = ["pom.xml", "build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts"];
    file.ancestors().skip(1).any(|d| BUILDS.iter().any(|b| d.join(b).exists()))
}

/// The nearest folder at or above `file` with a Maven or Gradle build file.
pub(super) fn build_root(file: &Path) -> Option<&Path> {
    file.ancestors()
        .find(|d| d.join("pom.xml").exists() || d.join("build.gradle").exists() || d.join("build.gradle.kts").exists())
}

/// Whether `target`, a `main` of the Kotlin file `file`, has nothing to run: a script inside a build, or a `main`
/// that only a settings file owns. The play icon, the tree menu and Run Context leave it out.
pub fn kotlin_main_runs_nothing(target: &Target, file: &Path) -> bool {
    let ext = file.extension().and_then(|e| e.to_str());
    target.kind == Kind::Main
        && matches!(ext, Some("kt" | "kts"))
        && has_build(file)
        && (ext == Some("kts") || build_root(file).is_none())
}

/// A Kotlin File `config` as a local start gets it from Settings: its run target, `JAVA_HOME` (kotlinc needs it)
/// and `java`. Only for checks and the compile step: the configuration itself stays as it was, so a Rerun after a JDK
/// change uses the new one.
pub fn with_project_jdk(config: RunConfig, host: &ide_host::Host, window: &str) -> RunConfig {
    if config.kind != "kotlin-file" {
        return config;
    }
    ide_host::ops::run::with_project_settings(host, window, config.clone()).unwrap_or(config)
}

/// The `Test` task of the source set holding `file`, when it is another one than `test`: a JVM test suite or a
/// source set the build script of `module` declares (`src/integrationTest/java`), whose task has its name.
pub(super) fn gradle_test_task(module: &Path, file: &Path) -> Option<String> {
    let mut parts = file.strip_prefix(module).ok()?.iter().map(|p| p.to_string_lossy());
    let (src, set, language) = (parts.next()?, parts.next()?, parts.next()?);
    if src != "src" || matches!(&*set, "main" | "test") || !matches!(&*language, "java" | "kotlin" | "groovy" | "scala")
    {
        return None;
    }
    let script =
        ["build.gradle.kts", "build.gradle"].iter().find_map(|f| std::fs::read_to_string(module.join(f)).ok())?;
    // Multiplatform and Android builds name their test tasks after the target and the variant.
    if script.contains("multiplatform") || script.contains("com.android") {
        return None;
    }
    let word = |c: char| c.is_alphanumeric() || c == '_';
    script.split(|c| !word(c)).any(|w| w == set).then(|| set.into_owned())
}
