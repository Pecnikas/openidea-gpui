//! What a changed library makes the build compile again.

use super::{Fixture, JAR, build_output_tail, lib_class, main_class, run_app, sources_of, tools, write};
use crate::compile::BuildKind;
use crate::jbuild::incremental::SetState;
use crate::jbuild::model::{CompilerConfig, SourceSet};
use crate::jbuild::options::{explicit_encoding_arg, javac_options};
use crate::jbuild::sources::ant_match;
use crate::jbuild::{Built, IncrementalSet, JavaBuild, JavaBuildService, Target, classfile, incremental, javac, model};
use ide_core::{CancellationToken, Severity};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

const PICK_LONG: &str = "package l;\npublic class X { public static int f(long v) { return 1; } }\n";

/// `app` compiled after `file` changes to `after` runs as if compiled from scratch: 1, then 2.
fn follows_the_change(files: &[(&str, &str)], file: &str, after: &str) {
    let Some(f) = Fixture::new(files) else { return };
    f.steps_of_launch();
    assert_eq!(run_app(&f.launch(false).class_paths), "1");
    f.write(file, after);
    f.steps_of_launch();
    assert_eq!(run_app(&f.launch(false).class_paths), "2");
    assert_eq!(f.steps_of_launch(), Vec::<String>::new());
}

#[test]
fn an_overload_added_to_a_statically_imported_class_reaches_the_importer() {
    // A's class refers to X only: nothing in it says that Y was searched for `f` too.
    let y = |f: &str| format!("package l;\npublic class Y {{ public static int g() {{ return 0; }}{f} }}\n");
    let (unrelated, better) = (y(""), y(" public static int f(int v) { return 2; }"));
    let on_demand = main_class("import static l.X.*;\nimport static l.Y.*;", "f(1)");
    for dir in ["lib", "app"] {
        let (x_file, y_file) = (format!("{dir}/src/main/java/l/X.java"), format!("{dir}/src/main/java/l/Y.java"));
        follows_the_change(
            &[(&x_file, PICK_LONG), (&y_file, &unrelated), ("app/src/main/java/a/A.java", &on_demand)],
            &y_file,
            &better,
        );
    }
    // Named imports, of a member Y inherits.
    follows_the_change(
        &[
            ("lib/src/main/java/l/X.java", PICK_LONG),
            ("lib/src/main/java/l/Base.java", "package l;\npublic class Base {}\n"),
            (
                "lib/src/main/java/l/Y.java",
                "package l;\npublic class Y extends Base { public static int f(String v) { return 0; } }\n",
            ),
            ("app/src/main/java/a/A.java", &main_class("import static l.X.f;\nimport static l.Y.f;", "f(1)")),
        ],
        "lib/src/main/java/l/Base.java",
        "package l;\npublic class Base { public static int f(int v) { return 2; } }\n",
    );
}

#[test]
fn a_new_class_of_another_module_takes_over_a_simple_name() {
    let t = |package: &str, v: u32| {
        format!("package {package};\npublic class T {{ public static int v() {{ return {v}; }} }}\n")
    };
    follows_the_change(
        &[
            ("lib/src/main/java/l/T.java", &t("l", 1)),
            ("app/src/main/java/a/A.java", &main_class("import l.*;", "T.v()")),
        ],
        "lib/src/main/java/a/T.java",
        &t("a", 2),
    );
}

#[test]
fn an_import_can_name_a_nested_class() {
    let refs = |name| incremental::import_refs(name).collect::<Vec<_>>();
    assert_eq!(refs("a.B.C"), ["a/B/C", "a/B$C", "a$B$C"]);
    assert!(refs("java.util.List").is_empty());
}

#[test]
fn splits_the_class_path_off_the_options() {
    let split =
        |options: &[&str]| incremental::split_class_path(&options.iter().map(|o| (*o).to_owned()).collect::<Vec<_>>());
    assert_eq!(
        split(&["-d", "out", "-classpath", "a:b", "-g"]),
        Some((["-d", "out", "-g"].map(String::from).into(), "a:b".into()))
    );
    assert_eq!(split(&["-classpath", "a", "-cp", "b"]), None);
    assert_eq!(split(&["-classpath", "a", "--module-path=b"]), None);
    assert_eq!(split(&["-g"]), None);
}

/// One source set compiled against jars built by the test.
struct LibraryFixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    service: JavaBuildService,
}

impl LibraryFixture {
    fn new() -> Option<Self> {
        let (home, _) = tools()?;
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        Some(Self { _tmp: tmp, root, home, service: JavaBuildService::default() })
    }

    fn run(&self, tool: &str, args: &[&str]) {
        let out = std::process::Command::new(self.home.join("bin").join(tool))
            .args(args)
            .current_dir(&self.root)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// Builds `name` from the sources and other files of `files`.
    fn jar(&self, name: &str, files: &[(&str, &str)]) -> PathBuf {
        let dir = self.root.join("work");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("classes")).unwrap();
        for (rel, text) in files {
            let to = if rel.ends_with(".java") { "work/src" } else { "work/classes" };
            write(&self.root, &format!("{to}/{rel}"), text);
            if rel.ends_with(".java") {
                self.run("javac", &["-proc:none", "-d", "work/classes", "-cp", "work/classes", &format!("{to}/{rel}")]);
            }
        }
        self.run("jar", &["cf", name, "-C", "work/classes", "."]);
        self.root.join(name)
    }

    /// Compiles `src` against `libraries` and returns how many files it compiled.
    fn compile(&self, libraries: &[&PathBuf], extra: &[&str]) -> usize {
        let output = self.root.join("out");
        let class_path = std::env::join_paths(std::iter::once(&output).chain(libraries.iter().copied())).unwrap();
        let mut options: Vec<String> =
            ["-d", &output.to_string_lossy(), "-classpath", &class_path.to_string_lossy()].map(str::to_owned).into();
        options.extend(["-sourcepath", "", "-g"].map(str::to_owned));
        options.extend(extra.iter().map(|o| (*o).to_owned()));
        let set = IncrementalSet {
            module_name: "m".into(),
            set_name: "main",
            cwd: self.root.clone(),
            sources: sources_of(&self.root.join("src")),
            output,
            maven_build_dir: None,
            only_inside: false,
            resource_classes: BTreeSet::new(),
            options,
            libraries: libraries.iter().map(|l| (*l).clone()).collect(),
            upstream_states: Vec::new(),
            processor_path: Vec::new(),
            processor_states: Vec::new(),
            java_home: self.home.clone(),
            jvm_args: Vec::new(),
            encoding: None,
            state_file: self.root.join("state.json"),
            generated_dir: self.root.join("generated"),
            force: &BTreeSet::new(),
            jar: Path::new(JAR),
            clean: false,
        };
        let mut messages = Vec::new();
        let outcome =
            self.service.compile_incremental(&set, &CancellationToken::new(), &|_| {}, &mut messages).unwrap();
        assert!(!outcome.failed, "{messages:?}");
        outcome.compiled_files
    }

    fn output(&self, libraries: &[&PathBuf]) -> String {
        let mut class_path = vec![self.root.join("out")];
        class_path.extend(libraries.iter().map(|l| (*l).clone()));
        run_app(&class_path)
    }
}

#[test]
fn a_changed_library_recompiles_only_the_sets_that_looked_into_it() {
    let Some(f) = LibraryFixture::new() else { return };
    let x = f.jar("x.jar", &[("l/X.java", PICK_LONG)]);
    let other = f.jar("other-1.jar", &[("o/O.java", &lib_class("o", "O", ""))]);
    write(&f.root, "src/a/A.java", &main_class("import static l.X.*;", "f(1)"));
    write(&f.root, "src/a/B.java", "package a;\nclass B {}\n");
    assert_eq!(f.compile(&[&x, &other], &[]), 2);

    // Another version of a library nothing was looked up in, one more, or the same classes again.
    let newer = f.jar("other-2.jar", &[("o/O.java", &lib_class("o", "O", "public int added;"))]);
    let third = f.jar("third.jar", &[("t/T.java", &lib_class("t", "T", ""))]);
    assert_eq!(f.compile(&[&x, &newer], &[]), 0);
    assert_eq!(f.compile(&[&newer, &third, &x], &[]), 0);
    std::thread::sleep(std::time::Duration::from_millis(1100));
    f.jar("x.jar", &[("l/X.java", PICK_LONG), ("notes.txt", "rebuilt")]);
    assert_eq!(f.compile(&[&x, &newer], &[]), 0);
    // The skipped builds keep what javac depends on: a source change stays incremental.
    write(&f.root, "src/a/B.java", "package a;\nclass B { o.O o; }\n");
    assert_eq!(f.compile(&[&x, &newer], &[]), 1);
    assert_eq!(f.compile(&[&x, &other], &[]), 2, "B now looks into o");

    // A class javac would now find first, in a jar and package it had asked for in vain.
    assert_eq!(f.output(&[&x]), "1");
    let shadow =
        f.jar("shadow.jar", &[("l/X.java", &PICK_LONG.replace("return 1", "return 3").replace("(long v)", "(int v)"))]);
    assert_eq!(f.compile(&[&shadow, &x, &other], &[]), 2);
    assert_eq!(f.output(&[&shadow, &x]), "3");
    // Hidden behind the class javac read, it changes nothing.
    assert_eq!(f.compile(&[&x, &other], &[]), 2);
    assert_eq!(f.compile(&[&x, &shadow, &other], &[]), 0);
    // Other options always compile everything.
    assert_eq!(f.compile(&[&x, &shadow, &other], &["-parameters"]), 2);
}

#[test]
fn a_reextracted_library_with_the_same_bytes_does_not_compile_from_scratch() {
    let Some(f) = LibraryFixture::new() else { return };
    let x = f.jar("x.jar", &[("l/X.java", PICK_LONG)]);
    write(&f.root, "src/a/A.java", &main_class("import static l.X.*;", "f(1)"));
    write(&f.root, "src/a/B.java", "package a;\nclass B {}\n");
    assert_eq!(f.compile(&[&x], &[]), 2);

    // purge-local-repository re-resolves the dependency: the same bytes under a new timestamp
    // must not compile the set from scratch.
    let bytes = fs::read(&x).unwrap();
    fs::write(&x, &bytes).unwrap();
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
    fs::OpenOptions::new().write(true).open(&x).unwrap().set_modified(later).unwrap();
    assert_eq!(f.compile(&[&x], &[]), 0);

    // Different bytes still recompile the sources that looked into the library.
    f.jar("x.jar", &[("l/X.java", &PICK_LONG.replace("(long v)", "(int v)"))]);
    assert_eq!(f.compile(&[&x], &[]), 2);
}

#[test]
fn what_javac_looked_up_in_a_reextracted_library_is_kept() {
    let Some(f) = LibraryFixture::new() else { return };
    let x = f.jar("x.jar", &[("l/X.java", PICK_LONG)]);
    write(&f.root, "src/a/A.java", &main_class("import static l.X.*;", "f(1)"));
    assert_eq!(f.compile(&[&x], &[]), 1);

    // The same bytes under a new timestamp, and a reason to compile.
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
    fs::OpenOptions::new().write(true).open(&x).unwrap().set_modified(later).unwrap();
    assert_eq!(f.compile(&[&x], &["-parameters"]), 1);

    let other = f.jar("other.jar", &[("o/O.java", &lib_class("o", "O", ""))]);
    assert_eq!(f.compile(&[&x, &other], &["-parameters"]), 0, "nothing was looked up in the new library");
}

#[test]
fn a_library_that_takes_over_a_name_or_a_constant_recompiles() {
    let Some(f) = LibraryFixture::new() else { return };
    let c = |v: u32| lib_class("l", "C", &format!("public static final int V = {v};"));
    let one = f.jar("c-1.jar", &[("l/C.java", &c(1))]);
    let two = f.jar("c-2.jar", &[("l/C.java", &c(2))]);
    write(&f.root, "src/a/A.java", &main_class("import l.*;", "C.V"));
    f.compile(&[&one], &[]);
    assert_eq!(f.output(&[]), "1");
    assert_eq!(f.compile(&[&two], &[]), 1);
    assert_eq!(f.output(&[]), "2");
    // A package-mate comes before the on-demand import.
    let mate = f.jar("mate.jar", &[("a/C.java", &c(3).replace("package l", "package a"))]);
    assert_eq!(f.compile(&[&two, &mate], &[]), 1);
    assert_eq!(f.output(&[]), "3");
}

#[test]
fn a_multi_release_library_counts_by_the_classes_of_the_target_release() {
    let Some(f) = LibraryFixture::new() else { return };
    let jar = |versioned: &str, version: &str| {
        let _ = fs::remove_dir_all(f.root.join("work"));
        for (dir, value) in [("base", "1"), ("versioned", versioned)] {
            write(&f.root, &format!("work/{dir}/X.java"), &PICK_LONG.replace("return 1", &format!("return {value}")));
            f.run("javac", &["-d", &format!("work/{dir}"), &format!("work/{dir}/X.java")]);
        }
        write(&f.root, "work/manifest", "Multi-Release: true\n");
        let to = f.root.join(format!("work/base/META-INF/versions/{version}/l"));
        fs::create_dir_all(&to).unwrap();
        fs::rename(f.root.join("work/versioned/l/X.class"), to.join("X.class")).unwrap();
        let name = format!("x-{versioned}-{version}.jar");
        f.run("jar", &["cfm", &name, "work/manifest", "-C", "work/base", "l", "-C", "work/base", "META-INF"]);
        f.root.join(name)
    };
    write(&f.root, "src/a/A.java", &main_class("import static l.X.*;", "f(1)"));
    let release = ["--release", "11"];
    assert_eq!(f.compile(&[&jar("2", "9")], &release), 1);
    assert_eq!(f.compile(&[&jar("3", "9")], &release), 1, "javac read the class for 9");
    assert_eq!(f.compile(&[&jar("1", "17")], &release), 1, "back to the plain class");
    assert_eq!(f.compile(&[&jar("2", "17")], &release), 0, "11 never sees a class for 17");
    let release = ["--release=11"];
    assert_eq!(f.compile(&[&jar("2", "17")], &release), 1, "other options");
    assert_eq!(f.compile(&[&jar("3", "17")], &release), 0, "the same release, written the other way");
}

#[test]
fn an_unknown_processor_on_the_class_path_recompiles_for_any_library() {
    let Some(f) = LibraryFixture::new() else { return };
    let processor = "package p;\npublic class P extends javax.annotation.processing.AbstractProcessor {\n  public boolean process(java.util.Set<? extends javax.lang.model.element.TypeElement> a, javax.annotation.processing.RoundEnvironment r) { return false; }\n}\n";
    let service = "META-INF/services/javax.annotation.processing.Processor";
    let p = f.jar("p.jar", &[("p/P.java", processor), (service, "p.P\n")]);
    let own = f.jar(
        "lombok.jar",
        &[("lombok/P.java", &processor.replace("package p", "package lombok")), (service, "lombok.P\n")],
    );
    let [t1, t2] = ["1", "2"]
        .map(|n| f.jar(&format!("t{n}.jar"), &[(&format!("t/T{n}.java"), &lib_class("t", &format!("T{n}"), ""))]));
    write(&f.root, "src/a/A.java", &main_class("", "1"));
    let full = ["-Xlint:-options"];
    f.compile(&[&p, &t1], &full);
    assert_eq!(f.compile(&[&p, &t2], &full), 1, "p.P may load classes of t2");
    // A self-contained one doesn't, but coming, going or changing itself counts.
    assert_eq!(f.compile(&[&own, &t2], &full), 1);
    assert_eq!(f.compile(&[&own, &t1], &full), 0);
    assert_eq!(f.compile(&[&t1], &full), 1);
    assert_eq!(f.compile(&[&own, &t1], &full), 1);
}

#[test]
fn a_compiler_plugin_on_the_class_path_recompiles_for_any_library() {
    let Some(f) = LibraryFixture::new() else { return };
    // javac 10 and later start such a plugin without an `-Xplugin` option.
    let plugin = "package p;\npublic class P implements com.sun.source.util.Plugin {\n  public String getName() { return \"P\"; }\n  public boolean autoStart() { return true; }\n  public void init(com.sun.source.util.JavacTask task, String... args) {}\n}\n";
    let p = f.jar("p.jar", &[("p/P.java", plugin), ("META-INF/services/com.sun.source.util.Plugin", "p.P\n")]);
    let [t1, t2] = ["1", "2"]
        .map(|n| f.jar(&format!("t{n}.jar"), &[(&format!("t/T{n}.java"), &lib_class("t", &format!("T{n}"), ""))]));
    write(&f.root, "src/a/A.java", &main_class("", "1"));
    f.compile(&[&t1], &[]);
    assert_eq!(f.compile(&[&p, &t1], &[]), 1, "the plugin came");
    assert_eq!(f.compile(&[&p, &t2], &[]), 1, "p.P may load classes of t2");
}

#[test]
fn mapstruct_on_the_class_path_recompiles_only_for_what_it_loads() {
    let Some(f) = LibraryFixture::new() else { return };
    let processor = "package org.mapstruct.ap;\npublic class P extends javax.annotation.processing.AbstractProcessor {\n  public boolean process(java.util.Set<? extends javax.lang.model.element.TypeElement> a, javax.annotation.processing.RoundEnvironment r) { return false; }\n}\n";
    let own = "META-INF/services/org.mapstruct.ap.spi.EnumTransformationStrategy";
    let mapstruct = f.jar(
        "mapstruct.jar",
        &[
            ("org/mapstruct/ap/P.java", processor),
            ("META-INF/services/javax.annotation.processing.Processor", "org.mapstruct.ap.P\n"),
            (own, "org.mapstruct.ap.spi.Prefix\n"),
        ],
    );
    let spi = f.jar("spi.jar", &[("META-INF/services/org.mapstruct.ap.spi.AccessorNamingStrategy", "acme.Naming\n")]);
    let lib = |name: &str, pkg: &str, class: &str| {
        f.jar(name, &[(&format!("{}/{class}.java", pkg.replace('.', "/")), &lib_class(pkg, class, ""))])
    };
    let [t1, t2] = [lib("t1.jar", "t", "T1"), lib("t2.jar", "t", "T2")];
    let joda = lib("joda.jar", "org.joda.time.format", "DateTimeFormat");
    write(&f.root, "src/a/A.java", &main_class("", "1"));
    let full = ["-Xlint:-options"];
    f.compile(&[&mapstruct, &t1], &full);
    assert_eq!(f.compile(&[&mapstruct, &t2], &full), 0);
    assert_eq!(f.compile(&[&mapstruct, &joda], &full), 1, "it checks date formats with Joda-Time");
    assert_eq!(f.compile(&[&mapstruct, &spi, &t1], &full), 1);
    assert_eq!(f.compile(&[&mapstruct, &spi, &t2], &full), 1, "acme.Naming may load classes of t2");
}

/// Modules that each fit the heap, but not together.
#[test]
fn modules_that_exceed_the_heap_together_compile_in_turn() {
    let Some((home, _)) = tools() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let body: String = (0..60)
        .map(|i| format!("  int f{i}(List<Integer> l) {{ return l.stream().map(x -> x + {i}).filter(x -> x > 1).collect(Collectors.toList()).size(); }}\n"))
        .collect();
    let options = |module: &str| -> Vec<String> {
        let output = root.join(module).join("out");
        fs::create_dir_all(&output).unwrap();
        ["-d", &output.to_string_lossy(), "-classpath", &output.to_string_lossy(), "-proc:none"]
            .map(str::to_owned)
            .into()
    };
    let modules = ["m0", "m1", "m2", "m3", "m4", "m5"].map(|module| {
        let sources: Vec<PathBuf> = (0..100)
            .map(|i| {
                let rel = format!("{module}/src/C{i}.java");
                write(
                    &root,
                    &rel,
                    &format!("import java.util.*;\nimport java.util.stream.*;\nclass C{i} {{\n{body}}}\n"),
                );
                root.join(rel)
            })
            .collect();
        (options(module), sources)
    });
    let key = javac::ServerKey { java_home: home, jvm_args: vec!["-Xmx120m".into()] };
    let service = JavaBuildService::default();
    let server = service.servers.server(Path::new(JAR), &key).unwrap();
    std::thread::scope(|scope| {
        for (options, sources) in &modules {
            scope.spawn(|| {
                let mut errors = Vec::new();
                let result = server.compile(options, sources, None, &CancellationToken::new(), |reply| {
                    if let javac::Reply::Diagnostic { message, .. } = reply {
                        errors.push(message.clone());
                    }
                });
                assert!(matches!(result, Ok(true)), "{result:?} {errors:?}");
            });
        }
    });
}

#[test]
fn a_constant_reaches_its_users_through_other_constants() {
    let constant =
        |class: &str, value: &str| format!("package l;\nclass {class} {{ static final int {class}_C = {value}; }}\n");
    let Some(f) = Fixture::new(&[
        ("lib/src/main/java/l/P.java", &constant("P", "1")),
        ("lib/src/main/java/l/J.java", &constant("J", "P.P_C + 1")),
        ("lib/src/main/java/l/K.java", &constant("K", "J.J_C + 1")),
        ("lib/src/main/java/l/V.java", "package l;\nclass V { int v() { return P.P_C + K.K_C; } }\n"),
        ("app/src/main/java/a/A.java", "package a;\nclass A {}\n"),
    ]) else {
        return;
    };
    assert_eq!(f.launch(false).failure, None);
    f.steps();
    // V compiles with J, before K has its new value, and again after it.
    f.write("lib/src/main/java/l/P.java", &constant("P", "2"));
    assert_eq!(
        f.steps_of_launch(),
        [
            "javac lib (main, 1 of 4 files)",
            "javac lib (main, 2 of 4 files)",
            "javac lib (main, 1 of 4 files)",
            "javac lib (main, 1 of 4 files)"
        ]
    );
}

#[test]
fn an_api_change_from_a_failed_build_still_reaches_other_modules() {
    let Some(f) = Fixture::new(&[
        ("lib/src/main/java/l/L.java", "package l;\npublic class L { public static int m() { return 1; } }\n"),
        ("lib/src/main/java/l/U.java", "package l;\nclass U { int u() { return L.m(); } }\n"),
        ("app/src/main/java/a/A.java", "package a;\nclass A { int a() { return l.L.m(); } }\n"),
    ]) else {
        return;
    };
    assert_eq!(f.launch(false).failure, None);

    // L compiles, then U, which still calls the removed method, fails lib before app compiles.
    f.write("lib/src/main/java/l/L.java", "package l;\npublic class L { public static int n() { return 1; } }\n");
    assert!(f.launch(false).failure.expect("lib fails").contains("U.java"));

    // Once lib compiles, app learns that L changed, and A fails too instead of keeping a class
    // that calls a method L no longer has.
    f.write("lib/src/main/java/l/U.java", "package l;\nclass U { int u() { return L.n(); } }\n");
    let failed = f.launch(false);
    assert!(failed.failure.expect("app fails").contains("A.java"), "{:?}", failed.messages);

    // So does a changed constant: C compiles, then U, which fails.
    f.write("app/src/main/java/a/A.java", "package a;\nclass A { int a() { return l.L.n() + l.C.X; } }\n");
    let c = |x: u32, y: &str| format!("package l;\npublic class C {{ public static final int X = {x};{y} }}\n");
    f.write("lib/src/main/java/l/C.java", &c(1, " public static int y() { return 0; }"));
    f.write("lib/src/main/java/l/U.java", "package l;\nclass U { int u() { return L.n() + C.y(); } }\n");
    assert_eq!(f.launch(false).failure, None);
    f.write("lib/src/main/java/l/C.java", &c(2, ""));
    assert!(f.launch(false).failure.expect("lib fails").contains("U.java"));
    f.write("lib/src/main/java/l/U.java", "package l;\nclass U { int u() { return L.n(); } }\n");
    f.steps();
    assert_eq!(f.launch(false).failure, None);
    let steps = f.steps();
    assert!(steps.contains(&"javac app (main, 1 file)".to_owned()), "{steps:?}");
}

#[test]
fn reads_the_compile_time_constants_of_a_class_file() {
    let Some((home, _)) = tools() else { return };
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        "p/Api.java",
        "package p;\npublic interface Api {\n  String BASE = \"/manage/api\";\n  String V1 = BASE + \"/1\";\n  String TEXT = \"\\0\\uD83D\\uDE00\";\n  int PORT = 8080; long BIG = 1L << 40; boolean ON = true; char SEP = '/'; double RATIO = 0.5;\n  java.util.List<String> NOT_CONSTANT = java.util.List.of();\n}\n",
    );
    let status = std::process::Command::new(home.join("bin/javac"))
        .args(["-d", "out", "p/Api.java"])
        .current_dir(tmp.path())
        .status()
        .unwrap();
    assert!(status.success());
    let constants = classfile::constant_fields(&fs::read(tmp.path().join("out/p/Api.class")).unwrap()).unwrap();
    use classfile::ConstantValue as V;
    assert_eq!(
        constants,
        [
            ("BASE".to_owned(), V::String("/manage/api".into())),
            ("V1".to_owned(), V::String("/manage/api/1".into())),
            ("TEXT".to_owned(), V::String("\0\u{1f600}".into())),
            ("PORT".to_owned(), V::Integer(8080)),
            ("BIG".to_owned(), V::Integer(1 << 40)),
            ("ON".to_owned(), V::Boolean(true)),
            ("SEP".to_owned(), V::Char('/')),
            ("RATIO".to_owned(), V::Float(0.5)),
        ]
    );
    assert_eq!(classfile::constant_fields(b"not a class"), None);
}

#[test]
fn reads_what_a_class_file_declares() {
    let Some((home, _)) = tools() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let compile = |text: &str| {
        write(tmp.path(), "p/C.java", text);
        let status = std::process::Command::new(home.join("bin/javac"))
            .args(["-d", "out", "p/C.java"])
            .current_dir(tmp.path())
            .status()
            .unwrap();
        assert!(status.success());
        classfile::parse(&fs::read(tmp.path().join("out/p/C.class")).unwrap()).unwrap()
    };
    let a = compile(
        "package p;\nimport java.util.List;\npublic class C extends Thread implements Runnable {\n  public static final String K = \"k\";\n  @Deprecated public List<javax.swing.JButton> f;\n  public x.Y g() { return null; }\n  private int hidden() { return 1; }\n}\nclass Z {}\n"
            .replace("x.Y", "Object")
            .as_str(),
    );
    assert_eq!(a.name, "p/C");
    assert_eq!(a.super_name.as_deref(), Some("java/lang/Thread"));
    assert_eq!(a.interfaces, ["java/lang/Runnable"]);
    assert!(a.refs.contains("javax/swing/JButton"), "{:?}", a.refs);
    assert!(!a.refs.iter().any(|r| r.starts_with("java/")), "{:?}", a.refs);
    // Private members and method bodies aren't API; constants have their own fingerprint.
    let b = compile(
        "package p;\nimport java.util.List;\npublic class C extends Thread implements Runnable {\n  public static final String K = \"k\";\n  @Deprecated public List<javax.swing.JButton> f;\n  public Object g() { return \"x\"; }\n  private long hidden2() { return 1; }\n}\nclass Z {}\n",
    );
    assert_eq!((a.api, &a.constants), (b.api, &b.constants));
    let c = compile(
        "package p;\nimport java.util.List;\npublic class C extends Thread implements Runnable {\n  public static final String K = \"changed\";\n  @Deprecated public List<javax.swing.JButton> f;\n  public Object g() { return \"x\"; }\n}\nclass Z {}\n",
    );
    assert_eq!(a.api, c.api);
    assert_ne!(a.constants, c.constants);
    let d = compile(
        "package p;\nimport java.util.List;\npublic class C extends Thread implements Runnable {\n  public static final String K = \"k\";\n  @Deprecated public List<javax.swing.JLabel> f;\n  public Object g() { return \"x\"; }\n}\nclass Z {}\n",
    );
    assert_ne!(a.api, d.api);

    // A change between supplementary characters must invalidate callers that inlined K.
    let first = compile(r#"package p; public class C { public static final String K = "\uD83D\uDE00"; }"#);
    let second = compile(r#"package p; public class C { public static final String K = "\uD83D\uDE01"; }"#);
    assert_ne!(first.constants, second.constants);
}

#[test]
fn follows_api_changes_through_the_log() {
    let mut state = SetState { generation: 1, ..Default::default() };
    let changes = |classes: &[&str], names: &[&str]| {
        let set = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect();
        incremental::Changes { classes: set(classes), names: set(names) }
    };
    // As the sets compiled against it read the recorded state.
    let since = |state: &SetState, generation| {
        // Not a `NamedTempFile`: Windows can refuse to replace a file that is open.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        model::write_json(&path, state).unwrap();
        incremental::ApiLog::load(&path).unwrap().changes_since(generation)
    };
    state.log(2, changes(&["a/A"], &["X"]), false);
    state.log(3, changes(&["a/B"], &[]), false);
    assert_eq!(since(&state, 3), Some(changes(&[], &[])));
    assert_eq!(since(&state, 2), Some(changes(&["a/B"], &[])));
    assert_eq!(since(&state, 1), Some(changes(&["a/A", "a/B"], &["X"])));
    // Unknown generations, and a log entry where everything changed, mean everything.
    assert_eq!(since(&state, 0), None);
    state.log(4, changes(&[], &[]), true);
    assert_eq!(since(&state, 3), None);
}

#[test]
fn finds_the_sources_that_name_a_constant() {
    let names: BTreeSet<String> = ["MAX".to_owned()].into();
    let mentions = |text: &[u8]| incremental::mentions(text, &names);
    assert!(mentions(b"int a = Limits.MAX;"));
    assert!(mentions(b"int a = \\u004dA\\uu0058+1;"));
    assert!(!mentions(b"int a = MAX_SIZE + Limits.CMAX; // \\u4e2d \\"));
    // GBK text next to it, and UTF-16.
    assert!(mentions(b"/* \xd6\xd0 */MAX"));
    assert!(mentions(b"M\0A\0X\0"));
    assert!(incremental::mentions(b"int a;", &["\u{4e2d}".to_owned()].into()));
}

#[test]
fn ant_patterns_match_like_maven() {
    assert!(ant_match("**/*.java", "a/b/C.java"));
    assert!(ant_match("**/*.java", "C.java"));
    assert!(ant_match("com/acme/**", "com/acme/x/Y.java"));
    assert!(!ant_match("com/acme/**", "com/other/Y.java"));
    assert!(ant_match("**/generated/", "x/generated/Y.java"));
    assert!(ant_match("**/*Test?.java", "a/FooTest1.java"));
    assert!(!ant_match("*.java", "a/B.java"));
}

#[test]
fn javac_options_follow_the_compiler_configuration() {
    let set = SourceSet {
        output: PathBuf::from("/o"),
        compiler: Some(CompilerConfig {
            release: Some("17".into()),
            source: Some("1.8".into()),
            encoding: Some("UTF-8".into()),
            parameters: Some(true),
            debuglevel: Some("lines,vars".into()),
            proc: Some("none".into()),
            processor_path: Some(vec![PathBuf::from("/p.jar")]),
            annotation_processors: Some(vec!["a.P".into()]),
            compiler_args: vec!["-Xlint:unchecked".into()],
            compiler_arguments: [("Akey=v".to_owned(), None)].into(),
            show_warnings: Some(false),
            ..Default::default()
        }),
        ..Default::default()
    };
    let args = javac_options(&set, &[PathBuf::from("/lib.jar")], Path::new("/gen"), Some(21), None);
    let joined = args.join(" ");
    let separator = if cfg!(windows) { ";" } else { ":" };
    assert!(joined.starts_with(&format!("-d /o -classpath /o{separator}/lib.jar -sourcepath  -s /gen")), "{joined}");
    for expected in [
        "-processorpath /p.jar",
        "-processor a.P",
        "-proc:none",
        "-g",
        "-parameters",
        "-nowarn",
        "-encoding UTF-8",
        "--release 17",
        "-Akey=v",
    ] {
        assert!(joined.contains(expected), "{expected} in {joined}");
    }
    assert!(joined.ends_with("-Xlint:unchecked"), "{joined}");
    // JDK 8 has no --release: source and target instead.
    let old = javac_options(&set, &[], Path::new("/gen"), Some(8), None).join(" ");
    assert!(old.contains("-source 1.8") && !old.contains("--release"), "{old}");
}

#[test]
fn javac_options_uses_fallback_encoding_only_when_build_declares_none() {
    let options = |compiler: CompilerConfig, fallback: Option<&str>| {
        let set = SourceSet { output: PathBuf::from("/o"), compiler: Some(compiler), ..Default::default() };
        javac_options(&set, &[], Path::new("/gen"), Some(21), fallback)
    };
    fn encodings(args: &[String]) -> Vec<&str> {
        args.windows(2).filter(|w| w[0] == "-encoding").map(|w| w[1].as_str()).collect()
    }

    // No build encoding -> fallback applies.
    let with_fallback = options(CompilerConfig::default(), Some("GBK"));
    assert_eq!(encodings(&with_fallback), ["GBK"]);
    assert_eq!(explicit_encoding_arg(&with_fallback), Some("GBK"));

    // No build encoding and no fallback -> no `-encoding` flag added.
    let without_fallback = options(CompilerConfig::default(), None);
    assert!(encodings(&without_fallback).is_empty());
    assert_eq!(explicit_encoding_arg(&without_fallback), None);

    // Explicit `<encoding>` / `options.encoding` in build file wins over fallback.
    let from_build = options(CompilerConfig { encoding: Some("UTF-8".into()), ..Default::default() }, Some("GBK"));
    assert_eq!(encodings(&from_build), ["UTF-8"]);
    assert_eq!(explicit_encoding_arg(&from_build), Some("UTF-8"));

    // Explicit `-encoding` in `compilerArgs` also wins over fallback.
    let from_args = options(
        CompilerConfig { compiler_args: vec!["-encoding".into(), "ISO-8859-1".into()], ..Default::default() },
        Some("GBK"),
    );
    assert_eq!(encodings(&from_args), ["ISO-8859-1"]);
    assert_eq!(explicit_encoding_arg(&from_args), Some("ISO-8859-1"));
}

#[test]
fn javac_options_join_annotation_processor_arguments() {
    // javac's -A option is adjacent (`-Akey=value`): a value in a separate argument is read
    // as a source file name and fails the build. maven-compiler-plugin joins the map form
    // like this, so a POM that compiles with `mvn compile` must compile here too (#10063).
    let set = SourceSet {
        output: PathBuf::from("/o"),
        compiler: Some(CompilerConfig {
            compiler_arguments: [
                ("AmoduleName".to_owned(), Some("testcenter-framework".to_owned())),
                ("Xlint:all".to_owned(), Some("v".to_owned())),
            ]
            .into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let args = javac_options(&set, &[], Path::new("/gen"), Some(21), None);
    assert!(args.iter().any(|a| a == "-AmoduleName=testcenter-framework"), "{args:?}");
    assert!(!args.iter().any(|a| a == "-AmoduleName" || a == "testcenter-framework"), "{args:?}");
    // Other map-form arguments stay two arguments, as maven-compiler-plugin passes them.
    let key = args.iter().position(|a| a == "-Xlint:all").expect("-Xlint:all");
    assert_eq!(args.get(key + 1).map(String::as_str), Some("v"), "{args:?}");
}

#[test]
fn javac_options_keep_class_path_processors_running_on_jdk_23() {
    let set = |release: Option<&str>, proc: Option<&str>, processor_path: Option<Vec<PathBuf>>| SourceSet {
        output: PathBuf::from("/o"),
        compiler: Some(CompilerConfig {
            release: release.map(str::to_owned),
            proc: proc.map(str::to_owned),
            processor_path,
            ..Default::default()
        }),
        ..Default::default()
    };
    let proc = |set: &SourceSet, jdk: Option<u32>| {
        javac_options(set, &[], Path::new("/gen"), jdk, None)
            .into_iter()
            .filter(|a| a.starts_with("-proc:"))
            .collect::<Vec<_>>()
    };
    assert_eq!(proc(&set(Some("8"), None, None), Some(25)), ["-proc:full"]);
    assert_eq!(proc(&set(Some("17"), None, None), Some(23)), ["-proc:full"]);
    assert_eq!(proc(&set(Some("23"), None, None), Some(23)), ["-proc:full"]);
    assert_eq!(proc(&set(Some("23"), None, None), Some(25)), ["-proc:full"]);
    // The usual Java 8 POM sets only `maven.compiler.source` / `target`.
    let source_only = SourceSet {
        output: PathBuf::from("/o"),
        compiler: Some(CompilerConfig { source: Some("1.8".into()), target: Some("1.8".into()), ..Default::default() }),
        ..Default::default()
    };
    assert_eq!(proc(&source_only, Some(25)), ["-proc:full"]);
    assert!(proc(&set(Some("8"), None, None), Some(21)).is_empty());
    assert!(proc(&set(Some("8"), None, None), None).is_empty());
    assert_eq!(proc(&set(None, None, None), Some(25)), ["-proc:full"]);
    // The project's choice, and Gradle's processor path (empty: Gradle runs no processors).
    assert_eq!(proc(&set(Some("8"), Some("none"), None), Some(25)), ["-proc:none"]);
    assert_eq!(proc(&set(Some("23"), Some("only"), None), Some(25)), ["-proc:only"]);
    assert!(proc(&set(Some("8"), None, Some(Vec::new())), Some(25)).is_empty());
    assert_eq!(proc(&set(Some("23"), None, Some(vec![PathBuf::from("/p.jar")])), Some(25)), ["-proc:full"]);
}

#[test]
fn javac_options_always_keep_debug_info() {
    // `<debug>false</debug>` makes Maven pass `-g:none`; the IDE's build still emits the line
    // numbers and variables the debugger needs (#7786).
    let set = SourceSet {
        output: PathBuf::from("/o"),
        compiler: Some(CompilerConfig {
            debug: Some(false),
            debuglevel: Some("source".into()),
            compiler_args: vec!["-g:none".into(), "-Xlint:all".into()],
            compiler_argument: Some("-g:source -Xlint:none".into()),
            compiler_arguments: [("g:none".to_owned(), None)].into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let args = javac_options(&set, &[], Path::new("/gen"), Some(21), None);
    let debug: Vec<_> = args.iter().filter(|a| a.starts_with("-g")).collect();
    assert_eq!(debug, ["-g"], "{args:?}");
    assert!(args.iter().any(|a| a == "-Xlint:all") && args.iter().any(|a| a == "-Xlint:none"), "{args:?}");
}

#[test]
fn javac_options_drop_launcher_only_options() {
    // `-J...` is a launcher option: `javac`'s executable consumes it before the compiler sees
    // the option, and in process it is an invalid flag that fails the build (#9560). Maven
    // drops it too when it doesn't fork, which is why `mvn compile` accepts such a POM.
    let set = |compiler: CompilerConfig| SourceSet {
        output: PathBuf::from("/o"),
        compiler: Some(compiler),
        ..Default::default()
    };
    let plain = CompilerConfig {
        release: Some("17".into()),
        parameters: Some(true),
        compiler_args: vec!["-Xlint:unchecked".into(), "-Xlint:processing".into(), "-parameters".into()],
        compiler_argument: Some("-Xlint:none -Xlint:deprecation".into()),
        compiler_arguments: [("Xlint:all".to_owned(), Some("v".to_owned()))].into(),
        ..Default::default()
    };
    let mut launcher = plain.clone();
    launcher.compiler_args.insert(2, "-J-Duser.language=en_us".into());
    launcher.compiler_args.push("-J-Xmx2g".into());
    launcher.compiler_argument = Some("-J-Duser.language=en_us -Xlint:none -J-Xmx2g -Xlint:deprecation".into());
    launcher.compiler_arguments.insert("J-Duser.language=en_us".to_owned(), None);

    let options = javac_options(&set(launcher), &[], Path::new("/gen"), Some(21), None);
    let plain_options = javac_options(&set(plain), &[], Path::new("/gen"), Some(21), None);
    assert!(!options.iter().any(|a| a.starts_with("-J")), "{options:?}");
    // Only the launcher options go: the other arguments, and their order, stay as Maven passes them.
    for kept in ["-Xlint:unchecked", "-Xlint:processing", "-parameters", "-Xlint:all", "v", "-Xlint:none"] {
        assert!(plain_options.iter().any(|a| a == kept), "{kept} in {plain_options:?}");
    }
    assert_eq!(options, plain_options);
}

#[test]
fn builds_gradle_projects_with_javac_and_only_what_changed() {
    let Some(f) = Fixture::gradle(&[
        (
            "lib/src/main/java/l/L.java",
            "package l;\npublic class L { public static String name() { return \"lib\"; } }\n",
        ),
        (
            "app/src/main/java/a/A.java",
            "package a;\npublic class A { public static void main(String[] args) { System.out.println(l.L.name()); } }\n",
        ),
        ("app/src/main/resources/app.properties", "version=${version}\n"),
        ("app/src/test/java/a/ATest.java", "package a;\npublic class ATest { String s = l.L.name(); }\n"),
    ]) else {
        return;
    };
    let steps = f.steps_of_launch();
    assert_eq!(steps.len(), 3, "{steps:?}");
    assert!(steps[0].contains("openideaBuildModel"), "{steps:?}");
    assert!(steps[1].starts_with("javac lib (main"), "{steps:?}");
    assert!(steps[2].starts_with("javac app (main"), "{steps:?}");
    assert!(f.out("t.lib/classes/l/L.class").is_file());
    assert!(f.out("t.app/classes/a/A.class").is_file());
    assert_eq!(fs::read_to_string(f.out("t.app/classes/app.properties")).unwrap(), "version=1\n");
    // Gradle's own outputs stay untouched.
    assert!(!f.root.join("app/build/classes").exists());

    let built = f.launch(false);
    assert!(built.class_paths.iter().any(|p| p.ends_with("t.lib/classes")), "{:?}", built.class_paths);
    assert!(!built.class_paths.iter().any(|p| p.extension().is_some_and(|e| e == "jar")), "{:?}", built.class_paths);
    assert_eq!(f.steps(), Vec::<String>::new(), "nothing changed");

    f.write(
        "app/src/main/java/a/A.java",
        "package a;\npublic class A { public static void main(String[] args) { System.out.println(l.L.name() + 1); } }\n",
    );
    let steps = f.steps_of_launch();
    assert_eq!(steps.len(), 1, "{steps:?}");
    assert!(steps[0].starts_with("javac app (main"), "{steps:?}");

    f.write("app/src/main/resources/app.properties", "version=${version}\nname=app\n");
    let steps = f.steps_of_launch();
    assert_eq!(steps.len(), 1, "{steps:?}");
    assert!(steps[0].contains(":app:processResources"), "{steps:?}");
    assert_eq!(fs::read_to_string(f.out("t.app/classes/app.properties")).unwrap(), "version=1\nname=app\n");

    // Tests compile against the main classes.
    f.steps();
    let built = f.launch(true);
    assert_eq!(built.failure, None, "{:?}", built.messages);
    assert!(f.out("t.app/test-classes/a/ATest.class").is_file());

    // A changed build script prepares again.
    f.write("lib/build.gradle", "// changed\n");
    let steps = f.steps_of_launch();
    assert!(steps[0].contains("openideaBuildModel"), "{steps:?}");

    // An error is a javac diagnostic on the source.
    f.write("lib/src/main/java/l/L.java", "package l;\npublic class L { public static String name() { return 1; } }\n");
    let built = f.launch(false);
    assert!(built.failure.is_some());
    let error = built.messages.iter().find(|m| m.severity == Severity::Error).expect("an error");
    assert_eq!(error.path.as_deref(), Some(f.root.join("lib/src/main/java/l/L.java").as_path()));
}

#[test]
fn builds_gradle_projects_that_enable_isolated_projects() {
    let Some(f) = Fixture::gradle(&[
        (
            "gradle.properties",
            "org.gradle.daemon=false\norg.gradle.configuration-cache=true\norg.gradle.isolated-projects=true\norg.gradle.unsafe.isolated-projects=true\n",
        ),
        ("app/src/main/java/a/A.java", "package a;\npublic class A {}\n"),
    ]) else {
        return;
    };
    let built = f.launch(false);
    assert_eq!(built.failure, None, "{:?}\n{}", built.messages, build_output_tail(&f.events.lock().unwrap()));
    assert!(f.out("t.app/classes/a/A.class").is_file());
}

/// The prepare script uses nothing deprecated: Gradle would fail these builds for it.
#[test]
fn builds_gradle_projects_that_fail_on_deprecated_features() {
    let Some(f) = Fixture::gradle(&[
        ("gradle.properties", "org.gradle.daemon=false\norg.gradle.warning.mode=fail\n"),
        ("app/src/main/java/a/A.java", "package a;\npublic class A {}\n"),
    ]) else {
        return;
    };
    let built = f.launch(false);
    assert_eq!(built.failure, None, "{:?}\n{}", built.messages, build_output_tail(&f.events.lock().unwrap()));
    assert!(f.out("t.app/classes/a/A.class").is_file());
}

#[test]
fn leaves_gradle_projects_with_other_compilers_to_gradle() {
    let Some(f) = Fixture::gradle(&[
        ("app/build.gradle", "apply plugin: 'groovy'\ndependencies { implementation project(':lib') }\n"),
        ("app/src/main/java/a/A.java", "package a;\npublic class A {}\n"),
    ]) else {
        return;
    };
    let jdk = |_: Option<u32>| None;
    let build = JavaBuild {
        root: &f.root,
        model: &f.model,
        cache: &f.cache,
        jar: Path::new(JAR),
        jar_version: "test",
        local_repo: None,
        ignored_maven_compile_goals: &[],
        javac_heap_mb: None,
        javac_vm_options: &[],
        service: &f.service,
        jdk: &jdk,
        fallback_encoding: None,
    };
    let target = Target::Launch { module: &f.root.join("app"), test: false, include_provided: false };
    match build.build(target, BuildKind::Build, &CancellationToken::new(), &|_| {}) {
        Ok(Built::Unsupported(reason)) => assert!(reason.contains("GroovyCompile"), "{reason}"),
        Ok(Built::Done(outputs)) => panic!("built: {outputs:?}"),
        Err(e) => panic!("{e:?}"),
    }
}
