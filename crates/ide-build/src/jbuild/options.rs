//! The options javac runs with.

use super::{FileStamp, Reactor, incremental};
use crate::compile::BuildMessage;
use crate::jbuild::javac::Reply;
use crate::jbuild::model::SourceSet;
use ide_core::{Pos, Range, Severity};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// A javac debug-info option (`-g`, `-g:none`, `-g:lines,vars`). The IDE's build always
/// compiles with `-g`: breakpoints need line numbers and local variables, whatever
/// maven-compiler-plugin's `<debug>` / `<debuglevel>` ask of Maven's own build (#7786).
fn is_debug_option(arg: &str) -> bool {
    arg == "-g" || arg.starts_with("-g:")
}

/// A javac launcher option (`-J-Xmx2g`, `-J-Duser.language=en_us`): the `javac` executable
/// consumes it before the compiler sees the option, and the in-process compiler rejects it as
/// an invalid flag. Maven drops it when it doesn't fork, so a POM with one still builds (#9560).
fn is_launcher_option(arg: &str) -> bool {
    arg.starts_with("-J")
}

/// The JDK feature version of `release` / `source` (`1.8` → 8).
pub(super) fn feature(version: &str) -> Option<u32> {
    let v = version.trim();
    v.strip_prefix("1.").unwrap_or(v).split('.').next()?.parse().ok()
}

/// javac options for a source set, as maven-compiler-plugin builds them, except for the
/// annotation processors' output, which goes to `generated` in the IDE's outputs.
pub(super) fn javac_options(
    set: &SourceSet,
    classpath: &[PathBuf],
    generated: &Path,
    jdk_major: Option<u32>,
    fallback_encoding: Option<&str>,
) -> Vec<String> {
    let c = set.compiler.clone().unwrap_or_default();
    let mut args: Vec<String> = vec!["-d".into(), set.output.to_string_lossy().into_owned()];
    let separator = if cfg!(windows) { ";" } else { ":" };
    args.push("-classpath".into());
    args.push(
        std::iter::once(set.output.to_string_lossy().into_owned())
            .chain(classpath.iter().filter(|p| **p != set.output).map(|p| p.to_string_lossy().into_owned()))
            .collect::<Vec<_>>()
            .join(separator),
    );
    // Sources outside the compiled set (another root's classes) are found as classes only.
    args.extend(["-sourcepath".into(), String::new()]);
    args.extend(["-s".into(), generated.to_string_lossy().into_owned()]);
    if let Some(path) = c.processor_path.as_ref().filter(|p| !p.is_empty()) {
        args.push("-processorpath".into());
        args.push(path.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join(separator));
    }
    if let Some(processors) = c.annotation_processors.as_ref().filter(|p| !p.is_empty()) {
        args.push("-processor".into());
        args.push(processors.join(","));
    }
    if let Some(proc) = c.proc.as_deref().filter(|p| !p.is_empty()) {
        args.push(format!("-proc:{proc}"));
    } else if jdk_major.is_some_and(|m| m >= 23) && c.processor_path.as_ref().is_none_or(|path| !path.is_empty()) {
        args.push("-proc:full".into());
    }
    args.push("-g".into());
    if c.parameters == Some(true) {
        args.push("-parameters".into());
    }
    if c.enable_preview == Some(true) {
        args.push("--enable-preview".into());
    }
    if c.show_warnings == Some(false) {
        args.push("-nowarn".into());
    }
    if c.show_deprecation == Some(true) {
        args.push("-deprecation".into());
    }
    if let Some(encoding) = c.encoding.as_deref().map(str::trim).filter(|e| !e.is_empty()) {
        args.extend(["-encoding".into(), encoding.to_owned()]);
    }
    let modern = jdk_major.is_none_or(|m| m >= 9);
    match c.release.as_deref().filter(|r| !r.trim().is_empty()) {
        Some(release) if modern => args.extend(["--release".into(), release.trim().to_owned()]),
        _ => {
            if let Some(source) = c.source.as_deref().filter(|s| !s.is_empty()) {
                args.extend(["-source".into(), source.to_owned()]);
            }
            if let Some(target) = c.target.as_deref().filter(|s| !s.is_empty()) {
                args.extend(["-target".into(), target.to_owned()]);
            }
        }
    }
    for (key, value) in &c.compiler_arguments {
        let key = if key.starts_with('-') { key.clone() } else { format!("-{key}") };
        if is_debug_option(&key) || is_launcher_option(&key) {
            continue;
        }
        match value.as_ref().filter(|v| !v.is_empty()) {
            // javac's -A option is adjacent: `-Akey=value` has to be one argument (#10063).
            Some(value) if key.starts_with("-A") => args.push(format!("{key}={value}")),
            Some(value) => {
                args.push(key);
                args.push(value.clone());
            }
            None => args.push(key),
        }
    }
    if let Some(argument) = &c.compiler_argument {
        args.extend(
            argument.split_whitespace().filter(|a| !is_debug_option(a) && !is_launcher_option(a)).map(str::to_owned),
        );
    }
    args.extend(
        c.compiler_args.iter().filter(|a| !a.is_empty() && !is_debug_option(a) && !is_launcher_option(a)).cloned(),
    );
    if explicit_encoding_arg(&args).is_none()
        && let Some(encoding) = fallback_encoding.map(str::trim).filter(|e| !e.is_empty())
    {
        args.extend(["-encoding".into(), encoding.to_owned()]);
    }
    args
}

/// The last `-encoding <charset>` option in `args`, if any.
pub(super) fn explicit_encoding_arg(args: &[String]) -> Option<&str> {
    args.windows(2)
        .rev()
        .find_map(|pair| (pair[0] == "-encoding").then(|| pair[1].trim()).filter(|enc| !enc.is_empty()))
}

/// The source javac must compile for `source`: itself when it is a source of the set, or the
/// Outputs whose processor reads its previous version back and keeps the entries of sources the
/// compilation doesn't include, so an incremental compilation updates them correctly. Spring
/// Boot's configuration processor does this for its metadata (`MetadataStore` reads the file from
/// the class output; `MetadataCollector` keeps the items of types that weren't recompiled).
pub(super) fn merges_previous_output(path: &Path) -> bool {
    path.ends_with("META-INF/spring-configuration-metadata.json")
}

/// The sources of a set that may use one of `names` (constants, classes), themselves or in a source
/// generated from them. One that can't be read counts.
pub(super) fn name_users(
    names: &BTreeSet<String>,
    origins: &BTreeMap<PathBuf, PathBuf>,
    sources: &BTreeMap<PathBuf, FileStamp>,
) -> BTreeSet<PathBuf> {
    use rayon::prelude::*;
    if names.is_empty() {
        return BTreeSet::new();
    }
    let files: Vec<&PathBuf> = sources.keys().chain(origins.keys()).collect();
    files
        .into_par_iter()
        .filter(|file| std::fs::read(file).map_or(true, |text| incremental::mentions(&text, names)))
        .filter_map(|file| compile_source(file.clone(), origins, sources))
        .collect()
}

/// source javac named as the origin of a generated source, following chained processors.
pub(super) fn compile_source(
    source: PathBuf,
    origins: &BTreeMap<PathBuf, PathBuf>,
    sources: &BTreeMap<PathBuf, FileStamp>,
) -> Option<PathBuf> {
    let mut source = source;
    for _ in 0..8 {
        if sources.contains_key(&source) {
            return Some(source);
        }
        source = origins.get(&source)?.clone();
    }
    None
}

/// The real source `generated` traces back to through `origins`; `None` when javac named no
/// origin for it (a processor that aggregates, or a JDK that reports no originating file).
pub(super) fn resolve_generated(
    generated: &Path,
    origins: &BTreeMap<PathBuf, PathBuf>,
    own_real: &dyn Fn(&Path) -> Option<PathBuf>,
) -> Option<PathBuf> {
    let mut at = generated.to_path_buf();
    for _ in 0..8 {
        if let Some(real) = own_real(&at) {
            return Some(real);
        }
        at = origins.get(&at)?.clone();
    }
    None
}

/// `.mvn/jvm.config` of the reactor: the options Maven's JVM (and so its in-process javac) runs with.
pub(super) fn jvm_config(top: Reactor, top_dir: &Path) -> Vec<String> {
    if matches!(top, Reactor::Gradle(_)) {
        return Vec::new();
    }
    let Ok(text) = std::fs::read_to_string(top_dir.join(".mvn/jvm.config")) else { return Vec::new() };
    text.lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .flat_map(str::split_whitespace)
        .map(|a| a.replace("${MAVEN_PROJECTBASEDIR}", &top_dir.to_string_lossy()))
        .collect()
}

pub(super) fn jdk_major(home: &Path) -> Option<u32> {
    let release = std::fs::read_to_string(home.join("release")).ok()?;
    let value = release.lines().find_map(|l| l.trim().strip_prefix("JAVA_VERSION="))?;
    feature(value.trim().trim_matches(['"', '\'']))
}

pub(super) fn message_text(m: &BuildMessage) -> String {
    let severity = match m.severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        _ => "note",
    };
    match (&m.path, m.range) {
        (Some(p), Some(r)) => {
            format!("{}:{}:{}: {severity}: {}\n", p.display(), r.start.line + 1, r.start.col + 1, m.text)
        }
        (Some(p), None) => format!("{}: {severity}: {}\n", p.display(), m.text),
        _ => format!("{severity}: {}\n", m.text),
    }
}

pub(super) fn diagnostic(reply: &Reply) -> Option<BuildMessage> {
    let Reply::Diagnostic { severity, path, line, column, end_line, end_column, code, message } = reply else {
        return None;
    };
    let severity = match severity.as_str() {
        "error" => Severity::Error,
        "warning" => Severity::Warning,
        _ => Severity::Info,
    };
    let range = line.map(|line| {
        let start = Pos::new(line.saturating_sub(1), column.unwrap_or(0));
        let end = match (end_line, end_column) {
            (Some(l), Some(c)) if *l >= line => Pos::new(l - 1, *c),
            _ => start,
        };
        Range::new(start, end)
    });
    Some(BuildMessage {
        severity,
        text: message.clone(),
        path: path.clone().map(Into::into),
        range,
        code: code.clone(),
    })
}
