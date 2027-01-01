//! Maven, Gradle and sbt builds, and Spring Boot applications.

use super::{
    ConfigExt, Search, applies_application_plugin, collect_texts, config, first_existing, read, relative, wrapper,
};
use crate::RunConfig;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Ids, names and working directory of the configurations of a build nested in
/// `rel` (`None`: the build at the project root).
pub(super) struct Scope(Option<String>);

impl Scope {
    pub(super) fn new(root: &Path, dir: &Path) -> Self {
        Self((dir != root).then(|| relative(root, dir).to_string_lossy().replace('\\', "/")))
    }
    pub(super) fn id(&self, base: &str) -> String {
        match &self.0 {
            Some(l) => format!("{base}:{l}"),
            None => base.to_owned(),
        }
    }
    pub(super) fn name(&self, base: &str) -> String {
        match &self.0 {
            Some(l) => format!("{l}: {base}"),
            None => base.to_owned(),
        }
    }
    fn cwd(&self) -> Option<PathBuf> {
        self.0.as_ref().map(PathBuf::from)
    }
}

const GRADLE_SETTINGS: &[&str] = &["settings.gradle.kts", "settings.gradle"];

const GRADLE_BUILDS: &[&str] = &["build.gradle.kts", "build.gradle"];

pub(super) fn detect_gradle(root: &Path, search: &Search, out: &mut Vec<RunConfig>) {
    let markers: Vec<&str> = GRADLE_SETTINGS.iter().chain(GRADLE_BUILDS).copied().collect();
    for dir in ide_core::project_roots::discover_jvm(root, &markers, search.skip_dir) {
        detect_gradle_build(root, &dir, out);
    }
}

fn detect_gradle_build(root: &Path, dir: &Path, out: &mut Vec<RunConfig>) {
    let has_settings = first_existing(dir, GRADLE_SETTINGS).is_some();
    let text = match collect_texts(dir, GRADLE_BUILDS) {
        Some(t) => t,
        None if has_settings => collect_texts_from_subdirs(dir, GRADLE_BUILDS),
        None => return,
    };
    let scope = Scope::new(root, dir);
    let cmd = wrapper(dir, "gradlew", "gradlew.bat", "gradle");
    let gradle = |id: &str, task: &str| {
        config(scope.id(id), scope.name(&format!("gradle {task}")), "gradle", &cmd, &[task]).in_dir(scope.cwd())
    };
    spring_boot_apps(root, dir, out);
    out.push(gradle("gradle:build", "build"));
    out.push(gradle("gradle:test", "test").test());
    if applies_application_plugin(&text) {
        out.push(gradle("gradle:run", "run"));
    }
    if text.contains("org.springframework.boot") {
        out.push(gradle("gradle:bootRun", "bootRun"));
    }
}

fn collect_texts_from_subdirs(root: &Path, names: &[&str]) -> String {
    let mut text = String::new();
    for dir in ide_core::project_roots::children(root) {
        for name in names {
            if let Some(t) = read(&dir.join(name)) {
                text.push_str(&t);
                text.push('\n');
            }
        }
    }
    text
}

pub(super) fn detect_maven(root: &Path, excluded_poms: &[PathBuf], search: &Search, out: &mut Vec<RunConfig>) {
    for dir in ide_core::project_roots::discover_jvm(root, &["pom.xml"], search.skip_dir) {
        let pom = dir.join("pom.xml");
        let relative = pom.strip_prefix(root).unwrap_or(&pom);
        if !excluded_poms.iter().any(|excluded| excluded == relative) {
            detect_maven_build(root, &dir, out);
        }
    }
}

/// Configurations of the Maven / Gradle builds in `dirs`: the builds a user linked explicitly,
/// however deep below `root` or outside it (ids and working directory then absolute).
pub(crate) fn detect_builds(root: &Path, dirs: &[PathBuf]) -> Vec<RunConfig> {
    let mut out = Vec::new();
    for dir in dirs {
        if dir.join("pom.xml").is_file() {
            detect_maven_build(root, dir, &mut out);
        }
        if GRADLE_SETTINGS.iter().chain(GRADLE_BUILDS).any(|name| dir.join(name).is_file()) {
            detect_gradle_build(root, dir, &mut out);
        }
    }
    let mut seen = HashSet::new();
    out.retain(|c| seen.insert(c.id.clone()));
    out
}

fn detect_maven_build(root: &Path, dir: &Path, out: &mut Vec<RunConfig>) {
    let Some(text) = collect_texts(dir, &["pom.xml"]) else { return };
    let scope = Scope::new(root, dir);
    let cmd = wrapper(dir, "mvnw", "mvnw.cmd", "mvn");
    let maven = |id: &str, goal: &str| {
        config(scope.id(id), scope.name(&format!("mvn {goal}")), "maven", &cmd, &[goal]).in_dir(scope.cwd())
    };
    spring_boot_apps(root, dir, out);
    out.push(maven("maven:package", "package"));
    out.push(maven("maven:test", "test").test());
    if text.contains("spring-boot-maven-plugin") {
        out.push(maven("maven:spring-boot:run", "spring-boot:run"));
    }
}

// ---------------------------------------------------------------- spring boot

/// Source files read per build when looking for `@SpringBootApplication` classes.
const SPRING_SCAN_FILES: usize = 400;

/// "Spring Boot" configurations for the `@SpringBootApplication` main classes of the
/// modules of the build in `build` that apply the Spring Boot plugin:
/// `java -cp ${classpath} <class>` in the module, the classpath resolved at launch.
fn spring_boot_apps(root: &Path, build: &Path, out: &mut Vec<RunConfig>) {
    let mut modules = vec![build.to_path_buf()];
    let mut level = vec![build.to_path_buf()];
    for _ in 0..ide_core::project_roots::SEARCH_DEPTH {
        level =
            level.iter().flat_map(|d| ide_core::project_roots::children(d)).filter(|d| !d.ends_with("src")).collect();
        modules.extend(level.iter().cloned());
    }
    let mut annotations = BootAnnotations::new(&modules);
    for module in &modules {
        if !applies_spring_boot(build, module) {
            continue;
        }
        // A budget per module: a large common library must not starve later app modules.
        let mut budget = SPRING_SCAN_FILES;
        let module_rel = (module != root).then(|| relative(root, module).to_string_lossy().replace('\\', "/"));
        for class in spring_boot_classes(module, &mut budget, &mut annotations) {
            let simple = class.rsplit(['.', '$']).next().unwrap_or(&class).to_owned();
            let id = match &module_rel {
                Some(m) => format!("application:{m}:{class}"),
                None => format!("application:{class}"),
            };
            let mut app =
                config(id, simple, "spring-boot", "java", &["-cp", "${classpath}", &class]).debug("java-debug");
            app.extras.module = Some(module_rel.clone().unwrap_or_default());
            out.push(app);
        }
    }
}

/// The module has main sources and Spring Boot on its classpath, as far as its build files
/// tell: its own build, or a build above it in `build` that hands Spring Boot to its modules,
/// references it (a dependency, the starter parent, the BOM or the plugin). A Maven module that
/// depends on Spring Boot through a parent or another module is a Spring Boot application even
/// without the packaging plugin; only `<pluginManagement>` alone doesn't count.
fn applies_spring_boot(build: &Path, module: &Path) -> bool {
    if !["java", "kotlin"].iter().any(|l| module.join("src/main").join(l).is_dir()) {
        return false;
    }
    if let Some(pom) = read(&module.join("pom.xml")) {
        if pom.contains("<packaging>pom</packaging>") {
            return false;
        }
        if references_spring_boot(&without_plugin_management(&pom)) {
            return true;
        }
    } else if GRADLE_BUILDS
        .iter()
        .filter_map(|n| read(&module.join(n)))
        .any(|text| applies_boot_gradle_plugin(&text) || text.contains("org.springframework.boot:"))
    {
        return true;
    }
    module.ancestors().skip(1).take_while(|dir| dir.starts_with(build)).any(|dir| {
        if let Some(pom) = read(&dir.join("pom.xml")) {
            return references_spring_boot(&without_plugin_management(&pom));
        }
        GRADLE_BUILDS.iter().filter_map(|n| read(&dir.join(n))).any(|text| {
            (text.contains("subprojects") || text.contains("allprojects")) && applies_boot_gradle_plugin(&text)
        })
    })
}

/// A POM (without its `<pluginManagement>`) referencing Spring Boot: a dependency or the parent
/// (`org.springframework.boot`), a starter, the BOM import or the plugin.
fn references_spring_boot(pom: &str) -> bool {
    ["org.springframework.boot", "spring-boot-starter", "spring-boot-dependencies", "spring-boot-maven-plugin"]
        .iter()
        .any(|m| pom.contains(m))
}

/// A Gradle build applying the plugin (`id("org.springframework.boot")`, `apply plugin: '…'`),
/// not only depending on Spring Boot (`org.springframework.boot:…`).
fn applies_boot_gradle_plugin(text: &str) -> bool {
    text.lines().any(|l| {
        let l = l.split("//").next().unwrap_or_default();
        ["org.springframework.boot\"", "org.springframework.boot'"].iter().any(|p| l.contains(p))
            && !l.contains("apply false")
    })
}

/// A POM without its `<pluginManagement>` sections, which configure plugins without applying them.
fn without_plugin_management(pom: &str) -> String {
    let mut out = String::with_capacity(pom.len());
    let mut rest = pom;
    while let Some(at) = rest.find("<pluginManagement>") {
        out.push_str(&rest[..at]);
        let Some(end) = rest[at..].find("</pluginManagement>") else { return out };
        rest = &rest[at + end + "</pluginManagement>".len()..];
    }
    out.push_str(rest);
    out
}

/// Annotations that mark a Spring Boot application class: `@SpringBootApplication`,
/// `@SpringCloudApplication`, and the project's own annotations meta-annotated with either.
struct BootAnnotations {
    /// `src/main/{java,kotlin}` of every module, where a project annotation is looked up.
    roots: Vec<PathBuf>,
    known: HashMap<String, bool>,
}

const BOOT_ANNOTATIONS: [&str; 2] = ["SpringBootApplication", "SpringCloudApplication"];

impl BootAnnotations {
    fn new(modules: &[PathBuf]) -> Self {
        let roots = modules
            .iter()
            .flat_map(|m| ["java", "kotlin"].map(|l| m.join("src/main").join(l)))
            .filter(|d| d.is_dir())
            .collect();
        Self { roots, known: HashMap::new() }
    }

    /// Whether `@name`, as written in a file of `package` with `imports`, marks an application.
    fn marks_application(&mut self, name: &str, package: Option<&str>, imports: &[&str]) -> bool {
        let simple = name.rsplit('.').next().unwrap_or(name);
        if BOOT_ANNOTATIONS.contains(&simple) {
            return true;
        }
        let qualified = if name.contains('.') {
            name.to_owned()
        } else if let Some(import) = imports.iter().find(|i| i.rsplit('.').next() == Some(name)) {
            (*import).to_owned()
        } else {
            match package {
                Some(p) => format!("{p}.{name}"),
                None => name.to_owned(),
            }
        };
        if qualified.starts_with("org.springframework.") {
            return false;
        }
        if let Some(&known) = self.known.get(&qualified) {
            return known;
        }
        // Not yet known: no cycle through an annotation that names itself.
        self.known.insert(qualified.clone(), false);
        let found = self.declares_boot_annotation(&qualified);
        self.known.insert(qualified, found);
        found
    }

    /// The project declares annotation `qualified` and annotates it as an application.
    fn declares_boot_annotation(&mut self, qualified: &str) -> bool {
        let path = qualified.replace('.', "/");
        let simple = qualified.rsplit('.').next().unwrap_or(qualified);
        let source = self
            .roots
            .iter()
            .flat_map(|r| ["java", "kt"].map(|x| r.join(format!("{path}.{x}"))))
            .find_map(|f| read(&f));
        let Some(src) = source else { return false };
        let code = strip_line_comments(&src);
        let Some(decl) = [format!("@interface {simple}"), format!("annotation class {simple}")]
            .iter()
            .find_map(|d| code.find(d.as_str()))
        else {
            return false;
        };
        let (package, imports) = package_and_imports(&code);
        annotations_in(&code[..decl]).iter().any(|a| self.marks_application(a, package.as_deref(), &imports))
    }
}

fn strip_line_comments(src: &str) -> String {
    src.lines().map(|l| l.split("//").next().unwrap_or_default()).collect::<Vec<_>>().join("\n")
}

fn package_and_imports(code: &str) -> (Option<String>, Vec<&str>) {
    let package = code
        .lines()
        .map(str::trim)
        .find_map(|l| l.strip_prefix("package "))
        .map(|p| p.trim_end_matches(';').trim().to_owned())
        .filter(|p| !p.is_empty());
    let imports = code
        .lines()
        .filter_map(|l| l.trim().strip_prefix("import "))
        .map(|i| i.trim_end_matches(';').trim())
        .filter(|i| !i.starts_with("static ") && !i.ends_with('*'))
        .collect();
    (package, imports)
}

/// Names of the annotations in `code` (`@Foo`, `@a.b.Foo(…)`), in order; `@interface` excluded.
fn annotations_in(code: &str) -> Vec<&str> {
    code.match_indices('@')
        .filter_map(|(at, _)| {
            let rest = &code[at + 1..];
            let len = rest.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.')).unwrap_or(rest.len());
            let name = rest[..len].trim_end_matches('.');
            (!name.is_empty() && name != "interface" && !name.starts_with("file:")).then_some(name)
        })
        .collect()
}

/// Binary names of the Spring Boot application classes with a `main` under
/// `src/main/{java,kotlin}`, from the shallowest packages that declare one (the
/// application class sits in the root package of the code it scans).
fn spring_boot_classes(module: &Path, budget: &mut usize, annotations: &mut BootAnnotations) -> Vec<String> {
    let mut found = Vec::new();
    let mut level: Vec<PathBuf> =
        ["java", "kotlin"].iter().map(|l| module.join("src/main").join(l)).filter(|d| d.is_dir()).collect();
    while !level.is_empty() && found.is_empty() && *budget > 0 {
        let mut next = Vec::new();
        for dir in &level {
            let Ok(entries) = fs::read_dir(dir) else { continue };
            let mut files = Vec::new();
            for e in entries.filter_map(Result::ok) {
                let path = e.path();
                match e.file_type() {
                    Ok(t) if t.is_dir() => next.push(path),
                    Ok(t) if t.is_file() && path.extension().is_some_and(|x| x == "java" || x == "kt") => {
                        files.push(path)
                    }
                    _ => {}
                }
            }
            files.sort();
            for file in files {
                if *budget == 0 {
                    break;
                }
                *budget -= 1;
                if fs::metadata(&file).is_ok_and(|m| m.len() > 256 * 1024) {
                    continue;
                }
                if let Some(class) = read(&file).and_then(|src| spring_boot_class(&src, &file, annotations)) {
                    found.push(class);
                }
            }
        }
        next.sort();
        level = next;
    }
    found
}

/// The class to launch for a source file declaring a Spring Boot application class with a `main`.
fn spring_boot_class(src: &str, file: &Path, annotations: &mut BootAnnotations) -> Option<String> {
    let code = strip_line_comments(src);
    let (package, imports) = package_and_imports(&code);
    let qualify = |name: &str| match &package {
        Some(p) => format!("{p}.{name}"),
        None => name.to_owned(),
    };
    let kotlin = file.extension().is_some_and(|x| x == "kt");
    if !(if kotlin { code.contains("fun main(") } else { code.contains("void main(") }) {
        return None;
    }
    // The annotation right before a class declaration: `@SpringBootApplication` or one carrying it.
    let at = annotations_in(&code)
        .into_iter()
        .find(|a| !a.starts_with("file:") && annotations.marks_application(a, package.as_deref(), &imports))?;
    let at = code.find(&format!("@{at}"))?;
    if kotlin && code.lines().any(|l| l.starts_with("fun main(")) {
        // A top-level `fun main` compiles into the file facade (`AppKt`, or `@file:JvmName`).
        let jvm_name =
            code.lines().find_map(|l| l.trim().strip_prefix("@file:JvmName(")?.split('"').nth(1).map(str::to_owned));
        let facade = jvm_name.unwrap_or_else(|| {
            // Kotlin's package part name replaces non-letters/non-digits and prefixes a leading digit.
            static INVALID: std::sync::LazyLock<regex::Regex> =
                std::sync::LazyLock::new(|| regex::Regex::new(r"[^\p{L}0-9]").unwrap());
            let stem = file.file_stem().unwrap_or_default().to_string_lossy();
            let stem = INVALID.replace_all(&stem, "_");
            let mut chars = stem.chars();
            match chars.next() {
                Some(c) if c.is_ascii_digit() => format!("_{stem}Kt"),
                Some(c) => format!("{}{}Kt", c.to_uppercase(), chars.as_str()),
                None => "Kt".into(),
            }
        });
        return Some(qualify(&facade));
    }
    let name: String = code[at..]
        .split_whitespace()
        .skip_while(|t| *t != "class")
        .nth(1)?
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
        .collect();
    (!name.is_empty()).then(|| qualify(&name))
}

/// sbt (Scala): `sbt run` and `sbt test` on the build's root project, with the build's
/// own launcher script when it has one. Other tasks run from the sbt tool window.
pub(super) fn detect_sbt(root: &Path, out: &mut Vec<RunConfig>) {
    let sbt = wrapper(root, "sbt", "sbt.bat", "sbt");
    out.push(config("sbt:run", "sbt run", "sbt", &sbt, &["run"]));
    out.push(config("sbt:test", "sbt test", "sbt", &sbt, &["test"]).test());
}
