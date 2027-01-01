//! Annotation processors and the files they write.

use super::{APP_POM, Fixture, tools, write};
use crate::compile::{BuildPlan, BuildSystem};
use ide_core::CancellationToken;
use ide_core::error::ErrorKind;
use std::fs;
use std::path::{Path, PathBuf};

/// Compiles annotation processor `proc.P` from `source` into a directory for `-processorpath`.
fn processor_dir(root: &Path, source: &str) -> PathBuf {
    let home = PathBuf::from(std::env::var_os("JAVA_HOME").unwrap());
    let src = root.join("processor/proc/P.java");
    write(root, "processor/proc/P.java", source);
    let out = root.join("processor-classes");
    let status = std::process::Command::new(home.join("bin/javac")).arg("-d").arg(&out).arg(&src).status().unwrap();
    assert!(status.success());
    out
}

/// `app`'s POM running `proc.P` from `dir` over its sources.
fn app_pom_with_processor(dir: &Path) -> String {
    APP_POM.replace(
        "</build>",
        &format!(
            concat!(
                "<plugins><plugin><artifactId>maven-compiler-plugin</artifactId><configuration><compilerArgs>",
                "<arg>-processorpath</arg><arg>{}</arg><arg>-processor</arg><arg>proc.P</arg>",
                "</compilerArgs></configuration></plugin></plugins></build>",
            ),
            dir.display()
        ),
    )
}

pub(super) const PROCESSOR_IMPORTS: &str = "package proc;\nimport java.io.Writer;\nimport java.util.*;\nimport javax.annotation.processing.*;\nimport javax.lang.model.SourceVersion;\nimport javax.lang.model.element.*;\nimport javax.tools.StandardLocation;\n";

#[test]
fn an_aggregating_processors_resource_keeps_every_source_after_an_incremental_change() {
    let tmp = tempfile::tempdir().unwrap();
    if tools().is_none() {
        return;
    }
    // Like AutoService: one resource listing every annotated class of the compilation.
    let dir = processor_dir(
        tmp.path(),
        &format!(
            "{PROCESSOR_IMPORTS}@SupportedAnnotationTypes(\"p.Svc\")\npublic class P extends AbstractProcessor {{\n  private final Set<String> names = new TreeSet<>();\n  @Override public SourceVersion getSupportedSourceVersion() {{ return SourceVersion.latestSupported(); }}\n  @Override public boolean process(Set<? extends TypeElement> annotations, RoundEnvironment env) {{\n    for (TypeElement a : annotations) for (Element e : env.getElementsAnnotatedWith(a)) names.add(((TypeElement) e).getQualifiedName().toString());\n    if (env.processingOver()) {{\n      try (Writer w = processingEnv.getFiler().createResource(StandardLocation.CLASS_OUTPUT, \"\", \"META-INF/services/p.Api\").openWriter()) {{\n        for (String n : names) w.write(n + \"\\n\");\n      }} catch (Exception ex) {{ throw new RuntimeException(ex); }}\n    }}\n    return false;\n  }}\n}}\n"
        ),
    );
    let pom = app_pom_with_processor(&dir);
    let Some(f) = Fixture::new(&[
        ("app/pom.xml", &pom),
        ("app/src/main/java/p/Svc.java", "package p;\npublic @interface Svc {}\n"),
        ("app/src/main/java/p/A.java", "package p;\n@Svc public class A {}\n"),
        ("app/src/main/java/p/B.java", "package p;\n@Svc public class B {}\n"),
    ]) else {
        return;
    };
    let services = f.out("t.app/classes/META-INF/services/p.Api");
    f.steps_of_launch();
    assert_eq!(fs::read_to_string(&services).unwrap(), "p.A\np.B\n");
    f.write("app/src/main/java/p/A.java", "package p;\n@Svc public class A { int changed; }\n");
    assert_eq!(f.steps_of_launch(), ["javac app (main, 3 files)"]);
    assert_eq!(fs::read_to_string(&services).unwrap(), "p.A\np.B\n");
}

#[test]
fn a_processor_that_merges_its_previous_metadata_keeps_the_build_incremental() {
    let tmp = tempfile::tempdir().unwrap();
    if tools().is_none() {
        return;
    }
    // Like spring-boot-configuration-processor: one metadata file for every annotated class,
    // merged with the file the previous compilation wrote for the classes not compiled now.
    let dir = processor_dir(
        tmp.path(),
        &format!(
            "{PROCESSOR_IMPORTS}@SupportedAnnotationTypes(\"p.Svc\")\npublic class P extends AbstractProcessor {{\n  private final Set<String> names = new TreeSet<>();\n  private boolean read;\n  @Override public SourceVersion getSupportedSourceVersion() {{ return SourceVersion.latestSupported(); }}\n  @Override public boolean process(Set<? extends TypeElement> annotations, RoundEnvironment env) {{\n    String file = \"META-INF/spring-configuration-metadata.json\";\n    if (!read) {{\n      read = true;\n      try {{ for (String n : processingEnv.getFiler().getResource(StandardLocation.CLASS_OUTPUT, \"\", file).getCharContent(false).toString().split(\"\\n\")) if (!n.isEmpty()) names.add(n); }} catch (Exception ex) {{}}\n    }}\n    for (TypeElement a : annotations) for (Element e : env.getElementsAnnotatedWith(a)) names.add(((TypeElement) e).getQualifiedName().toString());\n    if (env.processingOver()) {{\n      try (Writer w = processingEnv.getFiler().createResource(StandardLocation.CLASS_OUTPUT, \"\", file).openWriter()) {{\n        for (String n : names) w.write(n + \"\\n\");\n      }} catch (Exception ex) {{ throw new RuntimeException(ex); }}\n    }}\n    return false;\n  }}\n}}\n"
        ),
    );
    let pom = app_pom_with_processor(&dir);
    let Some(f) = Fixture::new(&[
        ("app/pom.xml", &pom),
        ("app/src/main/java/p/Svc.java", "package p;\npublic @interface Svc {}\n"),
        ("app/src/main/java/p/A.java", "package p;\n@Svc public class A {}\n"),
        ("app/src/main/java/p/B.java", "package p;\n@Svc public class B {}\n"),
    ]) else {
        return;
    };
    let metadata = f.out("t.app/classes/META-INF/spring-configuration-metadata.json");
    f.steps_of_launch();
    assert_eq!(fs::read_to_string(&metadata).unwrap(), "p.A\np.B\n");
    f.write("app/src/main/java/p/A.java", "package p;\n@Svc public class A { void changed() {} }\n");
    assert_eq!(f.steps_of_launch(), ["javac app (main, 1 of 3 files)"]);
    assert_eq!(fs::read_to_string(&metadata).unwrap(), "p.A\np.B\n");
}

#[test]
fn a_resource_that_an_annotation_processor_writes_too_settles() {
    let tmp = tempfile::tempdir().unwrap();
    if tools().is_none() {
        return;
    }
    let dir = processor_dir(
        tmp.path(),
        &format!(
            "{PROCESSOR_IMPORTS}@SupportedAnnotationTypes(\"p.Svc\")\npublic class P extends AbstractProcessor {{\n  @Override public SourceVersion getSupportedSourceVersion() {{ return SourceVersion.latestSupported(); }}\n  @Override public boolean process(Set<? extends TypeElement> annotations, RoundEnvironment env) {{\n    if (env.processingOver())\n      try (Writer w = processingEnv.getFiler().createResource(StandardLocation.CLASS_OUTPUT, \"\", \"both.txt\").openWriter()) {{ w.write(\"processor\"); }} catch (Exception ex) {{ throw new RuntimeException(ex); }}\n    return false;\n  }}\n}}\n"
        ),
    );
    let Some(f) = Fixture::new(&[
        ("app/pom.xml", &app_pom_with_processor(&dir)),
        ("app/src/main/java/p/Svc.java", "package p;\npublic @interface Svc {}\n"),
        ("app/src/main/java/p/A.java", "package p;\n@Svc public class A {}\n"),
        ("app/src/main/resources/both.txt", "resource"),
        ("app/src/main/resources/other.txt", "1"),
    ]) else {
        return;
    };
    let both = f.out("t.app/classes/both.txt");
    f.steps_of_launch();
    assert_eq!(fs::read_to_string(&both).unwrap(), "processor");
    assert!(f.steps_of_launch().is_empty());

    f.write("app/src/main/resources/other.txt", "22");
    f.steps_of_launch();
    assert_eq!(fs::read_to_string(&both).unwrap(), "processor");
    assert!(f.steps_of_launch().is_empty());
}

#[test]
fn a_maven_build_waits_for_the_ides_java_build() {
    let tmp = tempfile::tempdir().unwrap();
    let plan = BuildPlan { system: BuildSystem::Maven, title: String::new(), steps: Vec::new() };
    let ides =
        crate::compile::claim_maven_outputs(tmp.path(), std::iter::empty(), false, &CancellationToken::new(), &|_| {});
    let building = ides.unwrap();
    // Cancelled as it reports that it waits.
    let cancel = CancellationToken::new();
    let waited = crate::compile::run(tmp.path(), &plan, &cancel, &|_| cancel.cancel());
    assert_eq!(waited.unwrap_err().kind, ErrorKind::Cancelled);
    drop(building);
    assert!(crate::compile::run(tmp.path(), &plan, &CancellationToken::new(), &|_| {}).unwrap().success);
}

fn assert_read_only_processor_output_is_not_tracked(resource: &str, contents: Option<&str>) {
    let tmp = tempfile::tempdir().unwrap();
    if tools().is_none() {
        return;
    }
    let must_exist = contents.is_some();
    let dir = processor_dir(
        tmp.path(),
        &format!(
            "{PROCESSOR_IMPORTS}@SupportedAnnotationTypes(\"p.Svc\")\npublic class P extends AbstractProcessor {{\n  @Override public SourceVersion getSupportedSourceVersion() {{ return SourceVersion.latestSupported(); }}\n  @Override public boolean process(Set<? extends TypeElement> annotations, RoundEnvironment env) {{\n    try {{ processingEnv.getFiler().getResource(StandardLocation.CLASS_OUTPUT, \"\", \"{resource}\").getCharContent(false); }} catch (Exception ex) {{ if ({must_exist}) throw new IllegalStateException(ex); }}\n    return false;\n  }}\n}}\n"
        ),
    );
    let pom = app_pom_with_processor(&dir);
    let mut files = vec![
        ("app/pom.xml", pom.as_str()),
        ("app/src/main/java/p/Svc.java", "package p;\npublic @interface Svc {}\n"),
        ("app/src/main/java/p/A.java", "package p;\n@Svc public class A {}\n"),
        ("app/src/main/java/p/B.java", "package p;\n@Svc public class B {}\n"),
    ];
    let resource_source = format!("app/src/main/resources/{resource}");
    if let Some(contents) = contents {
        files.push((&resource_source, contents));
    }
    let Some(f) = Fixture::new(&files) else { return };
    let output = f.out(&format!("t.app/classes/{resource}"));
    f.steps_of_launch();
    assert_eq!(fs::read_to_string(&output).ok().as_deref(), contents);
    f.write("app/src/main/java/p/A.java", "package p;\n@Svc public class A { void changed() {} }\n");
    assert_eq!(f.steps_of_launch(), ["javac app (main, 1 of 3 files)"]);

    if let Some(contents) = contents {
        f.write("app/src/main/java/p/A.java", "package p;\n@Svc public class A { void changed() { missing(); } }\n");
        let output_of_failure = f.launch(false);
        assert!(output_of_failure.failure.is_some(), "{:?}", output_of_failure.messages);
        assert_eq!(fs::read_to_string(&output).unwrap(), contents);
    }
}

#[test]
fn a_processors_read_of_an_output_it_never_writes_keeps_the_build_incremental() {
    let resource = "META-INF/services/p.Api";
    assert_read_only_processor_output_is_not_tracked(resource, None);
    assert_read_only_processor_output_is_not_tracked(resource, Some("p.A\n"));
}

#[test]
fn the_additional_spring_configuration_metadata_keeps_the_build_incremental() {
    assert_read_only_processor_output_is_not_tracked(
        "META-INF/additional-spring-configuration-metadata.json",
        Some("{\"properties\": []}\n"),
    );
}

#[test]
fn a_generated_source_follows_the_source_it_was_generated_from() {
    generated_source_follows_its_origin(&[]);
}

/// javac before 18 names no origin for a processor's files; the server's wrapped processors
/// do (#8573). `.mvn/jvm.config` turns them on for the JDK the test runs with.
#[test]
fn a_generated_source_follows_its_origin_through_the_servers_processor_wrapper() {
    generated_source_follows_its_origin(&[(".mvn/jvm.config", "-Dopenidea.javac.recordOrigins=true\n")]);
}

/// Hibernate before 5.4 names no element for `A_`, whose name tells it comes from `A` (#11263).
#[test]
fn hibernates_metamodel_follows_its_entity() {
    let recorded = (".mvn/jvm.config", "-Dopenidea.javac.recordOrigins=true\n");
    follows_its_origin("org.hibernate.jpamodelgen.JPAMetaModelEntityProcessor", "_", "", &[recorded]);
}

/// The server's own listing of the class path (javac 8 on Windows) finds what javac's does, in the
/// same order: folders, archives, and a class that two folders have.
#[test]
fn the_servers_class_path_listing_keeps_the_order_of_the_entries() {
    let Some(f) = Fixture::new(&[
        (".mvn/jvm.config", "-Dopenidea.javac.packageFolders=true\n"),
        (
            "lib/src/main/java/p/Same.java",
            "package p;\npublic class Same { public static int value() { return 1; } }\n",
        ),
        ("lib/src/main/java/p/q/OnlyLib.java", "package p.q;\npublic class OnlyLib {}\n"),
        (
            "app/src/main/java/p/Same.java",
            "package p;\npublic class Same { public static String value() { return \"\"; } }\n",
        ),
        (
            "app/src/test/java/r/UseTest.java",
            "package r;\nimport p.*;\nclass UseTest { String s = Same.value(); p.q.OnlyLib lib; }\n",
        ),
    ]) else {
        return;
    };
    f.launch(true);
    assert!(f.out("t.app/test-classes/r/UseTest.class").is_file(), "{}", f.build_states());

    // A package that a folder gets later is found, too.
    f.write("lib/src/main/java/later/New.java", "package later;\npublic class New {}\n");
    f.write("app/src/test/java/r/LaterTest.java", "package r;\nclass LaterTest { later.New n; }\n");
    f.launch(true);
    assert!(f.out("t.app/test-classes/r/LaterTest.class").is_file(), "{}", f.build_states());
}

/// The server's own listing with what goes beyond plain classes: sources a processor generates into
/// a package it also reads, a class that is gone, and an incremental build that has the module's own
/// classes on the class path while it writes them.
#[test]
fn the_servers_class_path_listing_sees_what_the_compilation_writes() {
    generated_source_follows_its_origin(&[(".mvn/jvm.config", "-Dopenidea.javac.packageFolders=true\n")]);

    let Some(f) = Fixture::new(&[
        (".mvn/jvm.config", "-Dopenidea.javac.packageFolders=true\n"),
        ("lib/src/main/java/p/Used.java", "package p;\npublic class Used { public static int v() { return 1; } }\n"),
        ("app/src/main/java/r/One.java", "package r;\npublic class One { int v = p.Used.v(); Two two; }\n"),
        ("app/src/main/java/r/Two.java", "package r;\npublic class Two {}\n"),
    ]) else {
        return;
    };
    f.launch(true);
    f.write(
        "app/src/main/java/r/One.java",
        "package r;\npublic class One { int v = p.Used.v(); Two two; Three three; }\n",
    );
    f.write("app/src/main/java/r/Three.java", "package r;\npublic class Three { Two two; }\n");
    f.launch(true);
    assert!(f.out("t.app/classes/r/Three.class").is_file(), "{}", f.build_states());

    fs::remove_file(f.root.join("lib/src/main/java/p/Used.java")).unwrap();
    let failed = f.launch(false);
    assert!(failed.failure.is_some(), "a removed class is not found any more: {:?}", failed.messages);
}

/// Lombok before 1.18.2 casts its environment to javac's own and otherwise generates nothing,
/// so the server's wrapper must leave it alone (#3971).
#[test]
fn the_servers_processor_wrapper_leaves_lombok_unwrapped() {
    let tmp = tempfile::tempdir().unwrap();
    if tools().is_none() {
        return;
    }
    let home = PathBuf::from(std::env::var_os("JAVA_HOME").unwrap());
    write(
        tmp.path(),
        "processor/lombok/P.java",
        &format!(
            "{}@SupportedAnnotationTypes(\"*\")\npublic class P extends AbstractProcessor {{\n  @Override public SourceVersion getSupportedSourceVersion() {{ return SourceVersion.latestSupported(); }}\n  @Override public boolean process(Set<? extends TypeElement> annotations, RoundEnvironment env) {{\n    if (!processingEnv.getClass().getName().endsWith(\".JavacProcessingEnvironment\")) processingEnv.getMessager().printMessage(javax.tools.Diagnostic.Kind.ERROR, \"wrapped: \" + processingEnv.getClass().getName());\n    return false;\n  }}\n}}\n",
            PROCESSOR_IMPORTS.replace("package proc;", "package lombok;")
        ),
    );
    let dir = tmp.path().join("processor-classes");
    let status = std::process::Command::new(home.join("bin/javac"))
        .arg("-d")
        .arg(&dir)
        .arg(tmp.path().join("processor/lombok/P.java"))
        .status()
        .unwrap();
    assert!(status.success());
    let pom = app_pom_with_processor(&dir).replace("proc.P", "lombok.P");
    let Some(f) = Fixture::new(&[
        ("app/pom.xml", &pom),
        ("app/src/main/java/p/A.java", "package p;\npublic class A {}\n"),
        (".mvn/jvm.config", "-Dopenidea.javac.recordOrigins=true\n"),
    ]) else {
        return;
    };
    f.steps_of_launch();
    assert!(f.out("t.app/classes/p/A.class").is_file(), "{}", f.build_states());
}

fn generated_source_follows_its_origin(extra: &[(&str, &str)]) {
    // Like MapStruct: one generated source per annotated class, naming it as the originating element.
    follows_its_origin("proc.P", "Impl", ", e", extra);
}

/// With `processor` generating a source named with `suffix` for each annotated class; `element` is the
/// originating element it passes.
fn follows_its_origin(processor: &str, suffix: &str, element: &str, extra: &[(&str, &str)]) {
    let tmp = tempfile::tempdir().unwrap();
    if tools().is_none() {
        return;
    }
    let dir = processor_dir(
        tmp.path(),
        &format!(
            "{PROCESSOR_IMPORTS}@SupportedAnnotationTypes(\"p.Svc\")\npublic class P extends AbstractProcessor {{\n  @Override public SourceVersion getSupportedSourceVersion() {{ return SourceVersion.latestSupported(); }}\n  @Override public boolean process(Set<? extends TypeElement> annotations, RoundEnvironment env) {{\n    for (TypeElement a : annotations) for (Element e : env.getElementsAnnotatedWith(a)) {{\n      String name = e.getSimpleName() + \"{suffix}\";\n      try (Writer w = processingEnv.getFiler().createSourceFile(\"p.\" + name{element}).openWriter()) {{\n        w.write(\"package p;\\npublic class \" + name + \" {{ \" + e.getSimpleName() + \" of; }}\\n\");\n      }} catch (Exception ex) {{ throw new RuntimeException(ex); }}\n    }}\n    return false;\n  }}\n}}\n"
        ),
    );
    if let Some((package, class)) = processor.rsplit_once('.').filter(|_| processor != "proc.P") {
        let source = format!(
            "package {package};\n@javax.annotation.processing.SupportedAnnotationTypes(\"p.Svc\")\npublic class {class} extends proc.P {{}}\n"
        );
        write(tmp.path(), &format!("{class}.java"), &source);
        let javac = PathBuf::from(std::env::var_os("JAVA_HOME").unwrap()).join("bin/javac");
        let mut compile = std::process::Command::new(javac);
        compile.arg("-proc:none").arg("-cp").arg(&dir).arg("-d").arg(&dir);
        assert!(compile.arg(tmp.path().join(format!("{class}.java"))).status().unwrap().success());
    }
    let pom = app_pom_with_processor(&dir).replace("<arg>proc.P</arg>", &format!("<arg>{processor}</arg>"));
    let files: Vec<(&str, &str)> = [
        ("app/pom.xml", pom.as_str()),
        ("app/src/main/java/p/Svc.java", "package p;\npublic @interface Svc {}\n"),
        ("app/src/main/java/p/A.java", "package p;\n@Svc public class A {}\n"),
        ("app/src/main/java/p/B.java", "package p;\n@Svc public class B {}\n"),
    ]
    .into_iter()
    .chain(extra.iter().copied())
    .collect();
    let Some(f) = Fixture::new(&files) else {
        return;
    };
    f.steps_of_launch();
    let [a_impl, b_impl] = ["A", "B"].map(|name| f.out(&format!("t.app/classes/p/{name}{suffix}.class")));
    assert!(a_impl.is_file() && b_impl.is_file());

    // A change to A compiles A alone, and regenerates AImpl with it.
    f.write("app/src/main/java/p/A.java", "package p;\n@Svc public class A { void changed() {} }\n");
    let steps = f.steps_of_launch();
    assert_eq!(steps, ["javac app (main, 1 of 3 files)"], "{}", f.build_states());
    assert!(a_impl.is_file());

    // Deleting A takes AImpl's source and class with it.
    fs::remove_file(f.root.join("app/src/main/java/p/A.java")).unwrap();
    f.steps_of_launch();
    assert!(!a_impl.exists());
    assert!(!f.out("t.app/classes/p/A.class").exists());
    assert!(b_impl.is_file());
}

#[test]
fn a_single_origin_output_follows_its_source() {
    single_origin_output_follows_its_source(&[]);
}

#[test]
fn a_single_origin_output_follows_its_source_through_the_servers_processor_wrapper() {
    single_origin_output_follows_its_source(&[(".mvn/jvm.config", "-Dopenidea.javac.recordOrigins=true\n")]);
}

fn single_origin_output_follows_its_source(extra: &[(&str, &str)]) {
    let tmp = tempfile::tempdir().unwrap();
    if tools().is_none() {
        return;
    }
    // One resource per annotated class, naming that class as the originating element.
    let dir = processor_dir(
        tmp.path(),
        &format!(
            "{PROCESSOR_IMPORTS}@SupportedAnnotationTypes(\"p.Svc\")\npublic class P extends AbstractProcessor {{\n  @Override public SourceVersion getSupportedSourceVersion() {{ return SourceVersion.latestSupported(); }}\n  @Override public boolean process(Set<? extends TypeElement> annotations, RoundEnvironment env) {{\n    for (TypeElement a : annotations) for (Element e : env.getElementsAnnotatedWith(a)) {{\n      String simple = e.getSimpleName().toString();\n      try (Writer w = processingEnv.getFiler().createResource(StandardLocation.CLASS_OUTPUT, \"\", \"META-INF/\" + simple + \".txt\", e).openWriter()) {{\n        w.write(\"from \" + simple);\n      }} catch (Exception ex) {{ throw new RuntimeException(ex); }}\n    }}\n    return false;\n  }}\n}}\n"
        ),
    );
    let pom = app_pom_with_processor(&dir);
    let files: Vec<(&str, &str)> = [
        ("app/pom.xml", pom.as_str()),
        ("app/src/main/java/p/Svc.java", "package p;\npublic @interface Svc {}\n"),
        ("app/src/main/java/p/A.java", "package p;\n@Svc public class A {}\n"),
        ("app/src/main/java/p/B.java", "package p;\n@Svc public class B {}\n"),
    ]
    .into_iter()
    .chain(extra.iter().copied())
    .collect();
    let Some(f) = Fixture::new(&files) else {
        return;
    };
    let a = f.out("t.app/classes/META-INF/A.txt");
    let b = f.out("t.app/classes/META-INF/B.txt");
    f.steps_of_launch();
    assert_eq!(fs::read_to_string(&a).unwrap(), "from A");
    assert_eq!(fs::read_to_string(&b).unwrap(), "from B");

    // A change compiles A alone and regenerates A's output.
    f.write("app/src/main/java/p/A.java", "package p;\n@Svc public class A { void changed() {} }\n");
    assert_eq!(f.steps_of_launch(), ["javac app (main, 1 of 3 files)"], "{}", f.build_states());
    assert_eq!(fs::read_to_string(&a).unwrap(), "from A");

    // A changed output is written again with its source.
    fs::write(&a, "changed outside").unwrap();
    assert_eq!(f.steps_of_launch(), ["javac app (main, 1 of 3 files)"], "{}", f.build_states());
    assert_eq!(fs::read_to_string(&a).unwrap(), "from A");

    // Deleting A removes its output; B's stays.
    fs::remove_file(f.root.join("app/src/main/java/p/A.java")).unwrap();
    f.steps_of_launch();
    assert!(!a.exists());
    assert_eq!(fs::read_to_string(&b).unwrap(), "from B");
}

#[test]
fn a_multi_origin_output_compiles_the_set_from_scratch() {
    let tmp = tempfile::tempdir().unwrap();
    if tools().is_none() {
        return;
    }
    // One resource for all annotated classes, naming all of them as originating elements.
    let dir = processor_dir(
        tmp.path(),
        &format!(
            "{PROCESSOR_IMPORTS}@SupportedAnnotationTypes(\"p.Svc\")\npublic class P extends AbstractProcessor {{\n  @Override public SourceVersion getSupportedSourceVersion() {{ return SourceVersion.latestSupported(); }}\n  @Override public boolean process(Set<? extends TypeElement> annotations, RoundEnvironment env) {{\n    for (TypeElement a : annotations) {{\n      Element[] elements = env.getElementsAnnotatedWith(a).toArray(new Element[0]);\n      if (elements.length == 0) continue;\n      try (Writer w = processingEnv.getFiler().createResource(StandardLocation.CLASS_OUTPUT, \"\", \"META-INF/multi.txt\", elements).openWriter()) {{\n        for (Element e : elements) w.write(e.getSimpleName() + \"\\n\");\n      }} catch (Exception ex) {{ throw new RuntimeException(ex); }}\n    }}\n    return false;\n  }}\n}}\n"
        ),
    );
    let Some(f) = Fixture::new(&[
        ("app/pom.xml", &app_pom_with_processor(&dir)),
        ("app/src/main/java/p/Svc.java", "package p;\npublic @interface Svc {}\n"),
        ("app/src/main/java/p/A.java", "package p;\n@Svc public class A {}\n"),
        ("app/src/main/java/p/B.java", "package p;\n@Svc public class B {}\n"),
    ]) else {
        return;
    };
    let multi = f.out("t.app/classes/META-INF/multi.txt");
    f.steps_of_launch();
    let before = fs::read_to_string(&multi).unwrap();
    assert!(before.contains("A") && before.contains("B"), "{before}");

    f.write("app/src/main/java/p/A.java", "package p;\n@Svc public class A { void changed() {} }\n");
    assert_eq!(f.steps_of_launch(), ["javac app (main, 3 files)"], "{}", f.build_states());
    let after = fs::read_to_string(&multi).unwrap();
    assert!(after.contains("A") && after.contains("B"), "{after}");
}

#[test]
fn a_new_annotated_class_that_takes_over_a_tracked_output_compiles_from_scratch() {
    output_origin_change_compiles_from_scratch(false);
}

#[test]
fn annotating_an_existing_class_that_takes_over_a_tracked_output_compiles_from_scratch() {
    output_origin_change_compiles_from_scratch(true);
}

fn output_origin_change_compiles_from_scratch(existing_b: bool) {
    let tmp = tempfile::tempdir().unwrap();
    if tools().is_none() {
        return;
    }
    // One resource for every annotated class of the compilation, naming all of them.
    let dir = processor_dir(
        tmp.path(),
        &format!(
            "{PROCESSOR_IMPORTS}@SupportedAnnotationTypes(\"p.Svc\")\npublic class P extends AbstractProcessor {{\n  @Override public SourceVersion getSupportedSourceVersion() {{ return SourceVersion.latestSupported(); }}\n  @Override public boolean process(Set<? extends TypeElement> annotations, RoundEnvironment env) {{\n    List<Element> found = new ArrayList<>();\n    for (TypeElement a : annotations) found.addAll(env.getElementsAnnotatedWith(a));\n    if (found.isEmpty()) return false;\n    try (Writer w = processingEnv.getFiler().createResource(StandardLocation.CLASS_OUTPUT, \"\", \"META-INF/multi.txt\", found.toArray(new Element[0])).openWriter()) {{\n      for (Element e : found) w.write(e.getSimpleName() + \"\\n\");\n    }} catch (Exception ex) {{ throw new RuntimeException(ex); }}\n    return false;\n  }}\n}}\n"
        ),
    );
    let pom = app_pom_with_processor(&dir);
    let mut files: Vec<(&str, &str)> = vec![
        ("app/pom.xml", pom.as_str()),
        ("app/src/main/java/p/Svc.java", "package p;\npublic @interface Svc {}\n"),
        ("app/src/main/java/p/A.java", "package p;\n@Svc public class A {}\n"),
    ];
    if existing_b {
        files.push(("app/src/main/java/p/B.java", "package p;\npublic class B {}\n"));
    }
    let Some(f) = Fixture::new(&files) else {
        return;
    };
    let multi = f.out("t.app/classes/META-INF/multi.txt");
    f.steps_of_launch();
    assert_eq!(fs::read_to_string(&multi).unwrap().trim(), "A");

    // Only B compiles incrementally, and the processor writes the same path from B alone: the
    // build must compile every source from scratch in this build, finding A and B.
    f.write("app/src/main/java/p/B.java", "package p;\n@Svc public class B {}\n");
    let steps = f.steps_of_launch();
    assert_eq!(steps.last().map(String::as_str), Some("javac app (main, 3 files)"), "{steps:?}\n{}", f.build_states());
    let text = fs::read_to_string(&multi).unwrap();
    assert!(text.contains('A') && text.contains('B'), "{text}");
}
