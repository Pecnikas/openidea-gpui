//! Launches of modules that were never installed.

use super::{
    APP_POM, Fixture, LIB_POM, ROOT_POM, build_output_tail, early_plugin, install_maven_artifact, own_repository,
    uninstalled, write,
};
use crate::compile::BuildKind;
use crate::jbuild::build::{class_paths, state_path_of};
use crate::jbuild::model::{ProjectModel, ResourceRoot, SourceSet};
use crate::jbuild::outputs::{MAVEN_RESOURCES, ResourceOutputs, resource_outputs};
use crate::jbuild::sources::java_sources;
use crate::jbuild::tests::linked::{APP_SRC, generating_processor, launch_output};
use crate::jbuild::{Built, Target, file_stamp, model};
use ide_core::{CancellationToken, Pos, Severity, needs};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

const GENERATE: &str = "<configuration><target><echo file=\"${project.build.directory}/gen/l/G.java\" \
     message=\"package l; public class G { public static String name() { return &quot;generated&quot;; } }\"/>\
     </target></configuration>";

const ADD_GENERATED: &str = "<plugin><groupId>org.codehaus.mojo</groupId><artifactId>build-helper-maven-plugin</artifactId>\
     <version>3.6.0</version><executions><execution><id>add</id><phase>generate-sources</phase><goals><goal>add-source</goal>\
     </goals><configuration><sources><source>${project.build.directory}/gen</source></sources></configuration></execution>\
     </executions></plugin>";

/// #13612: the Apache parent POM makes Maven resolve the dependencies while it processes resources,
/// before anything is compiled.
#[test]
fn a_launch_builds_uninstalled_modules_that_maven_resolves_before_they_compile() {
    let goals = [
        early_plugin(
            // It resolves the dependencies again while it runs, on threads of Maven's own.
            "maven-remote-resources-plugin:1.5:process",
            "generate-resources",
            "<configuration><resourceBundles><resourceBundle>org.apache:apache-jar-resource-bundle:1.4</resourceBundle>\
             </resourceBundles></configuration>",
        ),
        early_plugin(
            "maven-enforcer-plugin:3.5.0:enforce",
            "validate",
            "<configuration><rules><requireMavenVersion><version>3</version></requireMavenVersion></rules></configuration>",
        ),
        early_plugin("maven-dependency-plugin:3.8.1:properties", "initialize", ""),
        early_plugin("jacoco-maven-plugin:0.8.13:prepare-agent", "initialize", ""),
    ];
    let lib = early_plugin("maven-antrun-plugin:3.1.0:run", "generate-sources", GENERATE) + ADD_GENERATED;
    let lib_source = |text: &str| {
        format!("package l;\npublic class L {{ public static String name() {{ return \"{text} \" + G.name(); }} }}\n")
    };
    let app = "package a;\npublic class A { public static void main(String[] args) throws Exception {\n\
        System.out.println(l.L.name() + \" \" + new String(A.class.getResourceAsStream(\"/a.txt\").readAllBytes())); } }\n";
    let Some(f) = uninstalled(
        &lib,
        &goals.concat(),
        &[
            ("lib/src/main/java/l/L.java", &lib_source("first")),
            ("app/src/main/java/a/A.java", app),
            ("app/src/main/resources/a.txt", "${project.version}"),
        ],
    ) else {
        return;
    };
    assert_eq!(launch_output(&f), "first generated 1");
    assert!(f.out("t.uninstalled.app/classes/META-INF/DEPENDENCIES").is_file(), "the resources Maven adds");
    assert_eq!(f.steps_of_launch(), Vec::<String>::new(), "nothing changed");
    f.write("lib/src/main/java/l/L.java", &lib_source("second"));
    assert_eq!(launch_output(&f), "second generated 1");
    assert!(f.steps().iter().all(|s| s.starts_with("javac")), "a source needs no Maven");

    // Another version, as a branch switch brings: nothing of the last one is used.
    for pom in ["pom.xml", "lib/pom.xml", "app/pom.xml"] {
        let text = fs::read_to_string(f.root.join(pom)).unwrap();
        f.write(
            pom,
            &text.replacen("<version>1</version>", "<version>2</version>", if pom == "app/pom.xml" { 2 } else { 1 }),
        );
    }
    assert_eq!(launch_output(&f), "second generated 2");
}

/// The processor is compiled before the module it generates a source for, and again when it changes.
#[test]
fn a_launch_runs_the_annotation_processor_of_an_uninstalled_module() {
    let resolves = early_plugin("maven-dependency-plugin:3.8.1:properties", "initialize", "");
    let Some(f) = uninstalled(
        "",
        &resolves,
        &[
            ("lib/src/main/java/proc/P.java", &generating_processor("\"first\"")),
            ("lib/src/main/resources/META-INF/services/javax.annotation.processing.Processor", "proc.P\n"),
            (
                "app/src/main/java/a/A.java",
                "package a;\npublic class A { public static void main(String[] args) { System.out.println(Gen.TEXT); } }\n",
            ),
        ],
    ) else {
        return;
    };
    let lib = fs::read_to_string(f.root.join("lib/pom.xml")).unwrap();
    let off = "<properties><maven.compiler.proc>none</maven.compiler.proc></properties><build>";
    f.write("lib/pom.xml", &lib.replace("<build>", off));
    assert_eq!(launch_output(&f), "first");
    f.write("lib/src/main/java/proc/P.java", &generating_processor("\"second\""));
    assert_eq!(launch_output(&f), "second");
}

/// The classes a goal would use don't exist in the prepare run, or are old: the module is left to
/// Maven, which compiles them first.
#[test]
fn leaves_a_launch_to_maven_when_a_goal_uses_the_classes_of_an_uninstalled_module() {
    let resolves = early_plugin("maven-dependency-plugin:3.8.1:properties", "initialize", "");
    let on_lib = "<dependencies><dependency><groupId>t.uninstalled</groupId><artifactId>lib</artifactId>\
        <version>1</version></dependency></dependencies>";
    let cases = [
        (
            "a goal reads the class path",
            String::new(),
            early_plugin(
                "maven-antrun-plugin:3.1.0:run",
                "generate-sources",
                "<configuration><target><echo message=\"run\"/></target></configuration>",
            ),
        ),
        (
            "a goal copies the jars",
            String::new(),
            early_plugin("maven-dependency-plugin:3.8.1:copy-dependencies", "generate-resources", ""),
        ),
        (
            "a goal resolves the module by itself",
            String::new(),
            early_plugin(
                "maven-dependency-plugin:3.8.1:copy",
                "generate-resources",
                "<configuration><artifactItems><artifactItem><groupId>t.uninstalled</groupId><artifactId>lib</artifactId>\
                 <version>1</version></artifactItem></artifactItems></configuration>",
            ),
        ),
        (
            "a goal reads the module's folder",
            early_plugin(
                "maven-remote-resources-plugin:3.1.0:bundle",
                "generate-resources",
                "<configuration><includes><include>**/*.txt</include></includes></configuration>",
            ),
            early_plugin(
                "maven-remote-resources-plugin:3.1.0:process",
                "generate-resources",
                "<configuration><resourceBundles><resourceBundle>t.uninstalled:lib:1</resourceBundle></resourceBundles>\
                 </configuration>",
            ),
        ),
        (
            "a plugin runs with the module on its class path",
            String::new(),
            format!(
                "{resolves}{}",
                early_plugin("maven-resources-plugin:3.4.0:resources", "process-resources", on_lib)
            ),
        ),
        (
            "a rule of a goal reads the jars",
            String::new(),
            early_plugin(
                "maven-enforcer-plugin:3.5.0:enforce",
                "validate",
                "<configuration><rules><banDuplicateClasses/></rules></configuration><dependencies><dependency>\
                 <groupId>org.codehaus.mojo</groupId><artifactId>extra-enforcer-rules</artifactId>\
                 <version>1.12.1</version></dependency></dependencies>",
            ),
        ),
        (
            "a goal forks others",
            String::new(),
            format!("{resolves}{}", early_plugin("maven-source-plugin:3.2.1:jar", "process-resources", "")),
        ),
    ];
    for (case, lib, app) in cases {
        let Some(f) = uninstalled(
            &lib,
            &app,
            &[
                ("lib/src/main/java/l/L.java", "package l;\npublic class L { }\n"),
                ("lib/src/main/resources/r.txt", "r"),
                ("app/src/main/java/a/A.java", "package a;\npublic class A { l.L l; }\n"),
            ],
        ) else {
            return;
        };
        let target = f.root.join("app");
        let launch = || f.try_build(Target::Launch { module: &target, test: false, include_provided: false }, &[]);
        // Nothing compiled, then the classes of an earlier build.
        for round in ["fresh", "stale"] {
            match launch().unwrap() {
                Built::Unsupported(_) => {
                    let output = build_output_tail(&f.events.lock().unwrap());
                    let missing =
                        output.lines().any(|l| l.contains("[ERROR]") && l.contains("t.uninstalled:lib:jar:1"));
                    // Given the folder, `copy` would reject it even when a repository has the jar.
                    assert!(missing && !output.contains("not been packaged yet"), "{case}, {round}: {output}");
                }
                Built::Done(built) => panic!("{case}, {round}: built by the IDE: {:?}", built.messages),
            }
            f.write("lib/target/classes/l/L.class", "old");
        }
    }
}

/// `core` isn't installed. The goal gets it through the installed jar of `lib`, or runs with it on
/// the plugin's own class path: of `app`, or of `lib`, which misses no module as a dependency.
#[test]
fn leaves_a_launch_to_maven_when_a_goal_reaches_an_uninstalled_module_indirectly() {
    let group = |pom: &str| pom.replace("<groupId>t</groupId>", "<groupId>t.uninstalled</groupId>");
    let on = |artifact: &str| {
        format!(
            "<dependencies><dependency><groupId>t.uninstalled</groupId><artifactId>{artifact}</artifactId>\
             <version>1</version></dependency></dependencies>"
        )
    };
    let run = "<configuration><target><echo message=\"run\"/></target></configuration>";
    let antrun = early_plugin("maven-antrun-plugin:3.1.0:run", "generate-sources", run);
    let resolves = early_plugin("maven-dependency-plugin:3.8.1:properties", "initialize", "");
    let resources =
        |artifact: &str| early_plugin("maven-resources-plugin:3.4.0:resources", "process-resources", &on(artifact));
    let root = group(ROOT_POM).replace("<module>lib</module>", "<module>core</module><module>lib</module>");
    let core = group(LIB_POM).replace("<artifactId>lib</artifactId>", "<artifactId>core</artifactId>");
    let lib = group(LIB_POM);
    let lib_on_core = lib.replace("</project>", &format!("{}</project>", on("core")));
    let lib_runs_core =
        lib.replace("</project>", &format!("<build><plugins>{}</plugins></build></project>", resources("core")));
    let tool = lib_on_core.replace("<artifactId>lib</artifactId>", "<artifactId>tool</artifactId>");
    let cases = [
        ("a dependency of an installed module", "core", &lib_on_core, antrun, vec![("lib", &lib_on_core)]),
        ("the plugin of a module that misses none", "core", &lib_runs_core, resolves.clone(), vec![]),
        // Maven stops at the module's own dependency, as nothing is resolved from folders.
        (
            "a dependency of a plugin's dependency",
            "lib",
            &lib,
            format!("{resolves}{}", resources("tool")),
            vec![("tool", &tool)],
        ),
    ];
    for (case, missing, lib, app, installed) in cases {
        let files = [
            ("pom.xml", &*root),
            ("core/pom.xml", &*core),
            ("lib/pom.xml", &**lib),
            ("app/src/main/java/a/A.java", "package a;\npublic class A { }\n"),
        ];
        let Some(mut f) = uninstalled("", &app, &files) else { return };
        let repo = own_repository(&mut f);
        let parent = ["core", "lib", "app"]
            .iter()
            .fold(root.clone(), |pom, module| pom.replace(&format!("<module>{module}</module>"), ""));
        // Installing these resolves `core`, which is taken away again.
        for (name, pom) in [("root", &parent), ("core", &core)].into_iter().chain(installed) {
            let alone =
                pom.replace("<version>1</version>\n  </parent>", "<version>1</version><relativePath/></parent>");
            if !install_maven_artifact(&f, name, &alone, &[]) {
                needs::skipped("maven-central", "mvn install failed (offline?)");
                return;
            }
        }
        fs::remove_dir_all(repo.join("t/uninstalled/core")).unwrap();
        let target = f.root.join("app");
        for round in ["fresh", "stale"] {
            let launch = Target::Launch { module: &target, test: false, include_provided: false };
            let built = f.try_build(launch, &[]).unwrap();
            let output = build_output_tail(&f.events.lock().unwrap());
            // Maven names its path when the repository lists the groups it has.
            let named =
                [format!("t.uninstalled:{missing}:jar:1"), format!("t/uninstalled/{missing}/1/{missing}-1.jar")];
            assert!(
                matches!(built, Built::Unsupported(_)) && named.iter().any(|n| output.contains(n)),
                "{case}, {round}: {output}"
            );
            f.write("core/target/classes/c/C.class", "old");
        }
    }
}

/// The IDE can't build it anyway: the prepare run ends where Maven misses the module, not after
/// all the work. Only what the launch compiles counts, without the goals the user ignores.
#[test]
fn leaves_a_launch_to_maven_early_when_another_plugin_compiles_its_classes() {
    let enhances = early_plugin(
        "maven-antrun-plugin:3.1.0:run",
        "process-classes",
        "<configuration><target><echo message=\"run\"/></target></configuration>",
    );
    let resolves = early_plugin("maven-dependency-plugin:3.8.1:properties", "initialize", "");
    let Some(f) = uninstalled(
        "",
        &(resolves + &enhances),
        &[
            ("lib/src/main/java/l/L.java", "package l;\npublic class L { }\n"),
            ("app/src/main/java/a/A.java", "package a;\npublic class A { l.L l; }\n"),
        ],
    ) else {
        return;
    };
    let (app, lib) = (f.root.join("app"), f.root.join("lib"));
    let launch = |module| Target::Launch { module, test: false, include_provided: false };
    for target in [launch(&app), Target::Module(&app), Target::Project] {
        match f.try_build(target, &[]).unwrap() {
            Built::Unsupported(reason) => assert!(reason.contains("could not prepare the build"), "{reason}"),
            Built::Done(_) => panic!("built"),
        }
    }
    assert!(matches!(f.try_build(launch(&lib), &[]).unwrap(), Built::Done(_)), "it doesn't need `app`");
    fs::remove_dir_all(&f.cache).unwrap();
    let ignored = ["org.apache.maven.plugins:maven-antrun-plugin:run".to_owned()];
    assert!(matches!(f.try_build(launch(&app), &ignored).unwrap(), Built::Done(_)), "the goal is ignored");
}

/// Only its shaded jar has what a classifier names; the classes folder doesn't.
#[test]
fn leaves_a_launch_to_maven_when_it_needs_another_jar_of_an_uninstalled_module() {
    let resolves = early_plugin("maven-dependency-plugin:3.8.1:properties", "initialize", "");
    let shade = early_plugin(
        "maven-shade-plugin:3.6.0:shade",
        "package",
        "<configuration><shadedArtifactAttached>true</shadedArtifactAttached><shadedClassifierName>all</shadedClassifierName>\
         </configuration>",
    );
    let Some(f) = uninstalled(&shade, &resolves, &[("app/src/main/java/a/A.java", "package a;\npublic class A { }\n")])
    else {
        return;
    };
    let app = fs::read_to_string(f.root.join("app/pom.xml")).unwrap();
    f.write(
        "app/pom.xml",
        &app.replacen("<artifactId>lib</artifactId>", "<artifactId>lib</artifactId><classifier>all</classifier>", 1),
    );
    let target = f.root.join("app");
    let built = f.try_build(Target::Launch { module: &target, test: false, include_provided: false }, &[]).unwrap();
    let output = build_output_tail(&f.events.lock().unwrap());
    assert!(matches!(built, Built::Unsupported(_)) && output.contains("t.uninstalled:lib:jar:all:1"), "{output}");
}

/// An installed module resolves to its jar as before: a goal may need the archive.
#[test]
fn a_prepare_run_keeps_the_installed_jar_of_a_reactor_module() {
    let names = early_plugin(
        "maven-dependency-plugin:3.8.1:build-classpath",
        "initialize",
        "<configuration><outputFile>${project.build.directory}/cp.txt</outputFile></configuration>",
    );
    let files =
        [("lib/src/main/java/l/L.java", "package l;\npublic class L { }\n"), ("app/src/main/java/a/A.java", APP_SRC)];
    let Some(mut f) = uninstalled("", &names, &files) else { return };
    let lib = fs::read_to_string(f.root.join("lib/pom.xml")).unwrap();
    let parent = fs::read_to_string(f.root.join("pom.xml")).unwrap();
    let repo = own_repository(&mut f);
    let user_repo = dirs::home_dir().unwrap().join(".m2/repository");
    f.write("app/src/main/java/a/A.java", "package a;\npublic class A { l.L l; }\n");
    let resolved = |f: &Fixture| {
        assert_eq!(f.launch(false).failure, None);
        fs::read_to_string(f.root.join("app/target/cp.txt")).unwrap()
    };
    assert!(resolved(&f).trim().ends_with("classes"), "not installed");
    let parent = parent.replace("<module>lib</module>", "").replace("<module>app</module>", "");
    if !install_maven_artifact(&f, "root", &parent, &[])
        || !install_maven_artifact(
            &f,
            "lib",
            &lib.replace("<version>1</version>", "<version>1</version><relativePath/>"),
            &[],
        )
    {
        needs::skipped("maven-central", "mvn install failed (offline?)");
        return;
    }
    let pom = fs::read_to_string(f.root.join("pom.xml")).unwrap();
    f.write("pom.xml", &format!("{pom}<!-- prepared again -->\n"));
    assert!(resolved(&f).trim().ends_with("lib-1.jar"), "installed");
    for p in &mut f.model.maven.as_mut().unwrap().projects {
        p.options.push(format!("-Dmaven.repo.local={}", f.root.join(".repo2").display()));
        p.options.push(format!("-Dmaven.repo.local.tail={},{}", repo.display(), user_repo.display()));
    }
    assert!(resolved(&f).trim().ends_with("lib-1.jar"), "installed in a second repository");
}

#[test]
fn maven_application_launch_compiles_only_the_reactor_test_jar_producer() {
    let parent = ROOT_POM.replace("</modules>", "<module>fixtures</module></modules>");
    let fixtures = APP_POM
        .replace("<artifactId>app</artifactId>", "<artifactId>fixtures</artifactId><version>3.1.0-local</version>")
        .replace(
            "</build>",
            "<plugins><plugin><artifactId>maven-jar-plugin</artifactId><version>3.4.2</version>
             <executions><execution><phase>package</phase><goals><goal>test-jar</goal></goals></execution></executions>
             </plugin></plugins></build>",
        );
    let app = APP_POM.replace(
        "</dependencies>",
        "<dependency><groupId>t</groupId><artifactId>fixtures</artifactId><version>3.1.0-local</version>
         <type>test-jar</type><scope>test</scope></dependency></dependencies>",
    );
    let Some(f) = Fixture::new(&[
        ("pom.xml", &parent),
        ("fixtures/pom.xml", &fixtures),
        ("fixtures/src/test/java/Helper.java", "public class Helper { Lib lib; }"),
        ("lib/src/main/java/Lib.java", "public class Lib {}"),
        ("lib/src/test/java/Bad.java", "class Bad { Missing error; }"),
        ("app/pom.xml", &app),
        ("app/src/main/java/App.java", "class App { Lib lib; }"),
        ("app/src/test/java/Bad.java", "class Bad { Missing error; }"),
    ]) else {
        return;
    };
    let module = f.root.join("app");
    let cancel = CancellationToken::new();
    let built = crate::compile::build_for_launch(&f.root, &f.model, &module, false, BuildKind::Build, &cancel, &|_| {})
        .unwrap();
    assert_eq!(built.failure, None);
    assert!(module.join("target/classes/App.class").is_file());
    assert!(f.root.join("fixtures/target/test-classes/Helper.class").is_file());
    assert!(!f.root.join("fixtures/target/fixtures-3.1.0-local-tests.jar").exists());
    let cp =
        crate::compile::module_classpath(&f.root, &f.model, &module, false, false, None, &f.cache, &cancel).unwrap();
    assert!(!cp.contains("test-classes"), "{cp}");
}

#[test]
fn a_module_that_only_shades_its_dependencies_is_packaged_for_the_others() {
    let parent = ROOT_POM.replace("</modules>", "<module>shaded</module></modules>");
    let shaded = LIB_POM.replace("<artifactId>lib</artifactId>", "<artifactId>shaded</artifactId>").replace(
        "</project>",
        "<dependencies><dependency><groupId>org.slf4j</groupId><artifactId>slf4j-api</artifactId>
         <version>1.7.36</version></dependency></dependencies>
         <build><plugins><plugin><groupId>org.apache.maven.plugins</groupId>
         <artifactId>maven-shade-plugin</artifactId><version>3.6.0</version><executions><execution>
         <phase>package</phase><goals><goal>shade</goal></goals></execution></executions><configuration>
         <createDependencyReducedPom>false</createDependencyReducedPom><relocations><relocation>
         <pattern>org.slf4j</pattern><shadedPattern>t.slf4j</shadedPattern></relocation></relocations>
         </configuration></plugin></plugins></build></project>",
    );
    let app = APP_POM.replace(
        "</dependencies>",
        "<dependency><groupId>t</groupId><artifactId>shaded</artifactId><version>1</version></dependency></dependencies>",
    );
    let Some(f) = Fixture::new(&[
        ("pom.xml", &parent),
        ("shaded/pom.xml", &shaded),
        ("lib/src/main/java/Lib.java", "public class Lib {}"),
        ("app/pom.xml", &app),
        ("app/src/main/java/App.java", "class App { Lib lib; t.slf4j.Logger log; }"),
        ("app/src/test/java/AppTest.java", "class AppTest { App app; }"),
    ]) else {
        return;
    };
    let module = f.root.join("app");
    let Ok(Built::Unsupported(reason)) = f.try_build(Target::Module(&module), &[]) else { panic!() };
    assert!(reason.contains("maven-shade-plugin"), "{reason}");
    let cancel = CancellationToken::new();
    for test in [false, true] {
        let built =
            crate::compile::build_for_launch(&f.root, &f.model, &module, test, BuildKind::Rebuild, &cancel, &|_| {})
                .unwrap();
        assert_eq!(built.failure, None);
    }
    assert!(module.join("target/classes/App.class").is_file());
    // The other modules stop at their classes.
    assert!(!module.join("target/app-1.jar").exists());
    assert!(!f.root.join("lib/target/lib-1.jar").exists());
    let cp =
        crate::compile::module_classpath(&f.root, &f.model, &module, false, false, None, &f.cache, &cancel).unwrap();
    assert!(std::env::split_paths(&cp).any(|p| p.ends_with("shaded/target/shaded-1.jar")), "{cp}");
}

#[test]
fn a_real_maven_compile_goal_can_be_skipped_with_a_cached_reactor() {
    let pom = APP_POM.replace(
        "</build>",
        concat!(
            "<plugins><plugin><groupId>org.apache.maven.plugins</groupId>",
            "<artifactId>maven-jar-plugin</artifactId><version>3.4.1</version>",
            "<executions><execution><id>early-jar</id><phase>compile</phase>",
            "<goals><goal>jar</goal></goals></execution></executions></plugin></plugins></build>",
        ),
    );
    let Some(f) = Fixture::new(&[
        ("app/pom.xml", &pom),
        ("lib/src/main/java/l/L.java", "package l; public class L {}"),
        ("app/src/main/java/a/A.java", "package a; public class A { l.L dependency; }"),
    ]) else {
        return;
    };
    let module = f.root.join("app");
    let go = |ignored: &[String]| {
        f.try_build(Target::Launch { module: &module, test: false, include_provided: false }, ignored).unwrap()
    };
    let goal = "org.apache.maven.plugins:maven-jar-plugin:jar";
    assert!(matches!(go(&[]), Built::Unsupported(reason) if reason.contains(goal)));
    f.steps();
    let Built::Done(output) = go(&[goal.into()]) else { panic!("expected the configured build to use javac") };
    assert!(output.failure.is_none(), "{:?}", output.messages);
    assert!(f.out("t.app/classes/a/A.class").is_file());
    assert!(!f.root.join("app/target/app-1.jar").exists());
    assert!(f.steps().iter().all(|step| step.starts_with("javac")), "the prepared model was reused");
    assert!(matches!(go(&[]), Built::Unsupported(reason) if reason.contains(goal)));
}

#[test]
fn builds_a_maven_reactor_with_inherited_javac_launcher_options() {
    let pom = ROOT_POM.replace(
        "<parameters>true</parameters>",
        "<compilerArgs><arg>-Xlint:unchecked</arg><arg>-Xlint:deprecation</arg>\
         <arg>-J-Duser.language=en_us</arg><arg>-parameters</arg></compilerArgs>",
    );
    let Some(f) = Fixture::new(&[
        ("pom.xml", &pom),
        ("lib/src/main/java/l/L.java", "package l; public class L {}"),
        ("app/src/main/java/a/A.java", "package a; public class A { public void compile(l.L dependency) {} }"),
    ]) else {
        return;
    };

    let build = f.build(Target::Project);
    assert_eq!(build.failure, None, "{:?}", build.messages);
    assert!(f.out("t.lib/classes/l/L.class").is_file());
    let class = fs::read(f.out("t.app/classes/a/A.class")).unwrap();
    let attribute = b"MethodParameters";
    assert!(class.windows(attribute.len()).any(|bytes| bytes == attribute), "javac should keep -parameters");
}

#[test]
fn maven_resource_goals_work_without_plugin_metadata_at_the_reactor_root() {
    // #10825: only the child binds the resources plugin. A mirror can have all the
    // artifacts and still lack both prefix and version metadata for the aggregator.
    let root = r#"<project><modelVersion>4.0.0</modelVersion>
        <groupId>t</groupId><artifactId>root</artifactId><version>1</version><packaging>pom</packaging>
        <modules><module>app</module></modules></project>"#;
    let app = r#"<project><modelVersion>4.0.0</modelVersion>
        <parent><groupId>t</groupId><artifactId>root</artifactId><version>1</version></parent>
        <artifactId>app</artifactId>
        <properties><maven.compiler.release>11</maven.compiler.release></properties>
        <build><plugins>
          <plugin><artifactId>maven-resources-plugin</artifactId><version>3.4.0</version></plugin>
          <plugin><artifactId>maven-compiler-plugin</artifactId><version>3.13.0</version></plugin>
        </plugins></build></project>"#;
    let Some(f) = Fixture::new(&[
        ("pom.xml", root),
        ("app/pom.xml", app),
        ("app/src/main/java/a/A.java", "package a; public class A {}"),
        ("app/src/main/resources/main.txt", "one"),
        ("app/src/test/resources/test.txt", "one"),
    ]) else {
        return;
    };
    let build = f.launch(true);
    assert_eq!(build.failure, None, "{:?}", build.messages);
    let steps = f.steps();
    assert!(steps[0].contains("org.apache.maven.plugins:maven-resources-plugin:testResources"), "{steps:?}");
    assert!(f.out("t.app/classes/a/A.class").is_file());
    assert_eq!(fs::read_to_string(f.out("t.app/classes/main.txt")).unwrap(), "one");
    assert_eq!(fs::read_to_string(f.out("t.app/test-classes/test.txt")).unwrap(), "one");

    f.write("app/src/main/resources/main.txt", "two");
    f.write("app/src/test/resources/test.txt", "two");
    assert_eq!(f.launch(true).failure, None);
    let steps = f.steps();
    assert_eq!(steps.len(), 1, "{steps:?}");
    assert!(steps[0].contains("org.apache.maven.plugins:maven-resources-plugin:resources"), "{steps:?}");
    assert!(steps[0].contains("org.apache.maven.plugins:maven-resources-plugin:testResources"), "{steps:?}");
    assert_eq!(fs::read_to_string(f.out("t.app/classes/main.txt")).unwrap(), "two");
    assert_eq!(fs::read_to_string(f.out("t.app/test-classes/test.txt")).unwrap(), "two");
    assert_eq!(f.launch(true).failure, None);
    assert!(f.steps().is_empty());
}

#[test]
fn refreshes_maven_resources_without_a_newer_timestamp() {
    // #7340: before 3.4.0 the plugin compares timestamps. Maven uses the plugin's
    // configuration in lib and the default-cli execution's configuration in app.
    let root = ROOT_POM.replace("3.4.0", "3.3.1");
    let app = APP_POM.replace(
        "</build>",
        "<plugins><plugin><artifactId>maven-resources-plugin</artifactId><executions>\
         <execution><id>default-cli</id><configuration><encoding>UTF-8</encoding></configuration></execution>\
         </executions></plugin></plugins></build>",
    );
    let main = "lib/src/main/resources/mapper.xml";
    let test = "app/src/test/resources/test.txt";
    let Some(f) = Fixture::new(&[("pom.xml", &root), ("app/pom.xml", &app), (main, "old"), (test, "old")]) else {
        return;
    };
    assert_eq!(f.launch(true).failure, None);
    let copies = [f.out("t.lib/classes/mapper.xml"), f.out("t.app/test-classes/test.txt")];
    for (source, copy) in [main, test].into_iter().zip(&copies) {
        assert_eq!(fs::read_to_string(copy).unwrap(), "old");
        let path = f.root.join(source);
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        f.write(source, "updated");
        fs::File::options().write(true).open(path).unwrap().set_modified(modified).unwrap();
    }
    assert_eq!(f.launch(true).failure, None);
    for copy in copies {
        assert_eq!(fs::read_to_string(copy).unwrap(), "updated");
    }
}

#[test]
fn builds_maven_modules_with_javac_and_only_what_changed() {
    let Some(f) = Fixture::new(&[
        (
            "lib/src/main/java/l/L.java",
            "package l;\npublic class L { public static String name() { return \"lib\"; } }\n",
        ),
        (
            "app/src/main/java/a/A.java",
            "package a;\npublic class A { public static void main(String[] args) { System.out.println(l.L.name()); } }\n",
        ),
        ("app/src/main/resources/app.properties", "version=${project.version}\n"),
        ("app/src/test/java/a/ATest.java", "package a;\npublic class ATest { String s = l.L.name(); }\n"),
    ]) else {
        return;
    };

    // First build: Maven prepares the model, javac compiles lib then app into their outputs.
    let first = f.launch(false);
    assert_eq!(first.failure, None, "{:?}", first.messages);
    assert_eq!(first.class_paths[0], f.out("t.app/classes"));
    assert!(first.class_paths.contains(&f.out("t.lib/classes")), "{:?}", first.class_paths);
    assert!(f.out("t.app/classes/a/A.class").is_file());
    assert!(f.out("t.lib/classes/l/L.class").is_file());
    assert!(!model::output_root(&f.cache, f.key).exists());
    assert_eq!(fs::read_to_string(f.out("t.app/classes/app.properties")).unwrap(), "version=1\n");
    let steps = f.steps();
    assert!(steps[0].contains("process-resources"), "{steps:?}");
    assert_eq!(steps[1..], ["javac lib (main, 1 file)", "javac app (main, 1 file)"]);

    // Nothing changed: no Maven, no javac.
    assert_eq!(f.steps_of_launch(), Vec::<String>::new());

    // A change inside a method compiles that class only, without Maven.
    f.write(
        "lib/src/main/java/l/L.java",
        "package l;\npublic class L { public static String name() { return \"lib 2\"; } }\n",
    );
    assert_eq!(f.steps_of_launch(), ["javac lib (main, 1 file)"]);

    // A resource change is processed by Maven (it filters), and compiles nothing.
    f.write("app/src/main/resources/app.properties", "version=${project.version}\nmore=1\n");
    let steps = f.steps_of_launch();
    assert_eq!(steps.len(), 1, "{steps:?}");
    assert!(steps[0].contains(MAVEN_RESOURCES) && steps[0].contains("-pl t:app"), "{steps:?}");
    // #7340: content replaced without a newer mtime is copied too.
    assert!(steps[0].contains("-Dmaven.resources.overwrite=true"), "{steps:?}");
    assert_eq!(fs::read_to_string(f.out("t.app/classes/app.properties")).unwrap(), "version=1\nmore=1\n");

    // A deleted source leaves no class behind.
    f.write("app/src/main/java/a/Gone.java", "package a;\nclass Gone {}\n");
    assert_eq!(f.steps_of_launch(), ["javac app (main, 1 of 2 files)"]);
    assert!(f.out("t.app/classes/a/Gone.class").is_file());
    fs::remove_file(f.root.join("app/src/main/java/a/Gone.java")).unwrap();
    assert_eq!(f.steps_of_launch(), Vec::<String>::new());
    assert!(!f.out("t.app/classes/a/Gone.class").exists());

    // Compile errors fail the build with positioned messages.
    f.write("app/src/main/java/a/A.java", "package a;\npublic class A { int x = \"s\"; }\n");
    let failed = f.launch(false);
    let failure = failed.failure.expect("fails");
    assert!(failure.contains("incompatible types"), "{failure}");
    let error = failed.messages.iter().find(|m| m.severity == Severity::Error).unwrap();
    assert_eq!(error.path.as_deref(), Some(f.root.join("app/src/main/java/a/A.java").as_path()));
    assert_eq!(error.range.unwrap().start, Pos::new(1, 25));
    // It compiles again next time, even unchanged.
    f.steps();
    assert!(f.launch(false).failure.is_some());
    assert_eq!(f.steps(), ["javac app (main, 1 file)"]);

    // A test launch compiles the module's tests after its main classes.
    f.write(
        "app/src/main/java/a/A.java",
        "package a;\npublic class A { public static void main(String[] args) { System.out.println(l.L.name()); } }\n",
    );
    let tests = f.launch(true);
    assert_eq!(tests.failure, None, "{:?}", tests.messages);
    assert_eq!(tests.class_paths[..2], [f.out("t.app/test-classes"), f.out("t.app/classes")]);
    assert!(f.out("t.app/test-classes/a/ATest.class").is_file());

    // Recompile compiles the file even unchanged.
    f.steps();
    let file = f.root.join("app/src/main/java/a/A.java");
    assert_eq!(f.build(Target::File(&file)).failure, None);
    assert_eq!(f.steps(), ["javac app (main, 1 file)"]);
    // Build Project builds every module's main and test classes.
    f.write("lib/src/test/java/l/LTest.java", "package l;\nclass LTest { String s = L.name(); }\n");
    assert_eq!(f.build(Target::Project).failure, None);
    assert_eq!(f.steps(), ["javac lib (tests, 1 file)"]);
    assert!(f.out("t.lib/test-classes/l/LTest.class").is_file());

    // Build Module on the root aggregator compiles every submodule under it.
    f.write("app/src/test/java/a/AggTest.java", "package a;\nclass AggTest { String s = l.L.name(); }\n");
    assert_eq!(f.build(Target::Module(&f.root)).failure, None);
    assert_eq!(f.steps(), ["javac app (tests, 1 of 2 files)"]);
    assert!(f.out("t.app/test-classes/a/AggTest.class").is_file());
}

/// #7743: a dependency's own dependencies come before its next sibling on the classpath, as in
/// `mvn compile`, so of two artifacts with the same classes (`dom4j:dom4j` 1.x and
/// `org.dom4j:dom4j` 2.x) javac sees the one Maven does.
#[test]
fn maven_classpath_lists_dependencies_in_maven_order() {
    let module = |name: &str, deps: &[&str]| {
        let deps: String = deps
            .iter()
            .map(|d| {
                format!("<dependency><groupId>t</groupId><artifactId>{d}</artifactId><version>1</version></dependency>")
            })
            .collect();
        format!(
            "<project><modelVersion>4.0.0</modelVersion><parent><groupId>t</groupId><artifactId>root</artifactId>\
             <version>1</version></parent><artifactId>{name}</artifactId><dependencies>{deps}</dependencies></project>"
        )
    };
    let root = ROOT_POM.replace(
        "<module>lib</module>",
        "<module>newdom</module><module>olddom</module><module>x</module><module>lib</module>",
    );
    let (newdom, olddom, x, lib) =
        (module("newdom", &[]), module("olddom", &[]), module("x", &["newdom"]), module("lib", &["x", "olddom"]));
    let Some(f) = Fixture::new(&[
        ("pom.xml", &root),
        ("newdom/pom.xml", &newdom),
        ("olddom/pom.xml", &olddom),
        ("x/pom.xml", &x),
        ("lib/pom.xml", &lib),
        ("newdom/src/main/java/d/Element.java", "package d;\npublic class Element { public void fresh() {} }\n"),
        ("olddom/src/main/java/d/Element.java", "package d;\npublic class Element {}\n"),
        ("app/src/main/java/a/A.java", "package a;\nclass A { void f() { new d.Element().fresh(); } }\n"),
    ]) else {
        return;
    };
    let built = f.launch(false);
    assert_eq!(built.failure, None, "{:?}", built.messages);
    let position = |name: &str| built.class_paths.iter().position(|p| *p == f.out(&format!("t.{name}/classes")));
    assert!(position("newdom") < position("olddom"), "{:?}", built.class_paths);
}

#[test]
fn spring_boot_includes_provided_dependencies_in_maven_order() {
    let paths = |names: &[&str]| names.iter().map(PathBuf::from).collect::<Vec<_>>();
    let mut project = ProjectModel {
        main: SourceSet {
            output: "classes".into(),
            classpath: paths(&["compile", "provided", "system"]),
            runtime_classpath: paths(&["compile", "runtime", "system"]),
            ..Default::default()
        },
        test: SourceSet {
            output: "test-classes".into(),
            runtime_classpath: paths(&["classes", "compile", "provided", "test", "runtime", "system"]),
            ..Default::default()
        },
        ..Default::default()
    };
    let runtime = paths(&["classes", "compile", "runtime", "system"]);
    assert_eq!(class_paths(&project, false, false), runtime);
    assert_eq!(class_paths(&project, false, true), paths(&["classes", "compile", "provided", "runtime", "system"]));
    assert_eq!(
        class_paths(&project, true, true),
        paths(&["test-classes", "classes", "compile", "provided", "test", "runtime", "system"])
    );
    project.gradle_path = Some(":app".into());
    assert_eq!(class_paths(&project, false, true), runtime);
}

#[test]
fn spring_boot_can_run_with_a_provided_reactor_module() {
    let pom = APP_POM.replace("</dependency>", "<scope>provided</scope></dependency>");
    let Some(f) = Fixture::new(&[
        ("app/pom.xml", &pom),
        ("lib/src/main/java/l/L.java", "package l; public class L {}"),
        ("app/src/main/java/a/A.java", "package a; public class A { l.L provided; }"),
    ]) else {
        return;
    };
    let module = f.root.join("app");
    let lib = f.out("t.lib/classes");
    let boot = f.build(Target::Launch { module: &module, test: false, include_provided: true });
    assert_eq!(boot.failure, None, "{:?}", boot.messages);
    assert!(boot.class_paths.contains(&lib));
    assert_eq!(f.java_build(&[]).recorded_launch(&module, false, true), Some(boot.class_paths));
    assert!(!f.launch(false).class_paths.contains(&lib));
    let sets = f.java_build(&[]).recorded_source_sets(&module, true).unwrap();
    assert_eq!(sets.len(), 2);
    assert!(sets[0].classpath.contains(&lib));
    assert_eq!(java_sources(&sets[0], &CancellationToken::new()).unwrap(), [module.join("src/main/java/a/A.java")]);
    assert!(f.launch(true).class_paths.contains(&lib));
}

#[test]
fn maps_resources_to_the_output_paths_the_build_tool_writes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    write(&root, "src/main/resources/app.properties", "a=1");
    write(&root, "src/main/resources/notes.txt", "n");
    write(&root, "src/main/resources/deep/app.properties", "b=2");
    let resources = root.join("src/main/resources");
    let output = root.join("out/classes");
    let set = SourceSet {
        output: output.clone(),
        resources: vec![
            ResourceRoot { directory: resources.clone(), ..Default::default() },
            ResourceRoot {
                directory: resources.clone(),
                target_path: Some(root.join("target/classes").to_string_lossy().into_owned()),
                ..Default::default()
            },
            ResourceRoot {
                directory: resources.clone(),
                target_path: Some("../external".into()),
                ..Default::default()
            },
            // A `<targetPath>` and an `<includes>` pattern, as a POM can configure them.
            ResourceRoot {
                directory: resources,
                target_path: Some("META-INF".into()),
                includes: vec!["*.properties".into()],
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    assert_eq!(
        resource_outputs(&set, &CancellationToken::new()).unwrap(),
        BTreeSet::from([
            output.join("app.properties"),
            output.join("notes.txt"),
            output.join("deep/app.properties"),
            output.join("META-INF/app.properties"),
        ])
    );
}

#[test]
fn follows_interpolated_resource_targets_in_a_resource_only_maven_module() {
    let lib = LIB_POM.replace(
        "</project>",
        r#"<build>
          <resources>
            <resource>
              <directory>src/main/resources</directory>
              <targetPath>${project.build.outputDirectory}</targetPath>
            </resource>
            <resource>
              <directory>src/export</directory>
              <targetPath>${project.build.directory}/export</targetPath>
            </resource>
          </resources>
          <testResources><testResource>
            <directory>src/test/resources</directory>
            <targetPath>${project.build.testOutputDirectory}/config</targetPath>
          </testResource></testResources>
        </build></project>"#,
    );
    let Some(f) = Fixture::new(&[
        ("lib/pom.xml", &lib),
        ("lib/src/main/resources/jdbc.properties", "port=1"),
        ("lib/src/test/resources/test.properties", "test=true"),
        ("lib/src/export/data.txt", "external"),
        ("app/src/main/java/a/A.java", "package a; public class A {}"),
    ]) else {
        return;
    };
    let first = f.launch(false);
    assert_eq!(first.failure, None, "{:?}", first.messages);
    assert!(first.class_paths.contains(&f.out("t.lib/classes")));
    let jdbc = f.out("t.lib/classes/jdbc.properties");
    assert_eq!(fs::read_to_string(&jdbc).unwrap(), "port=1");
    assert!(f.out("t.lib/test-classes/config/test.properties").is_file());
    assert!(f.root.join("lib/target/export/data.txt").is_file());

    f.write("lib/src/main/resources/jdbc.properties", "port=22");
    let steps = f.steps_of_launch();
    assert!(steps.iter().any(|s| s.contains("-pl t:lib") && s.contains(MAVEN_RESOURCES)), "{steps:?}");
    assert_eq!(fs::read_to_string(&jdbc).unwrap(), "port=22");
    let state = state_path_of(&model::reactor_dir(&f.cache, f.key), "t:lib", false, "resource-outputs");
    let recorded: ResourceOutputs = serde_json::from_slice(&fs::read(state).unwrap()).unwrap();
    assert_eq!(recorded, BTreeMap::from([(jdbc.clone(), file_stamp(&jdbc))]));
    assert!(f.steps_of_launch().is_empty());
}

#[test]
fn repairs_resource_records_outside_the_output_without_deleting_the_files() {
    let Some(f) = Fixture::new(&[
        ("lib/src/main/resources/jdbc.properties", "port=1"),
        ("app/src/main/java/a/A.java", "package a; public class A {}"),
    ]) else {
        return;
    };
    assert_eq!(f.launch(false).failure, None);
    let jdbc = f.out("t.lib/classes/jdbc.properties");
    fs::remove_file(&jdbc).unwrap();
    f.write("elsewhere/jdbc.properties", "another build");
    let external = f.root.join("elsewhere/jdbc.properties");
    let state = state_path_of(&model::reactor_dir(&f.cache, f.key), "t:lib", false, "resource-outputs");
    model::write_json(&state, &[&external]).unwrap();

    assert!(f.steps_of_launch().iter().any(|s| s.contains(MAVEN_RESOURCES)));
    assert_eq!(fs::read_to_string(external).unwrap(), "another build");
    assert_eq!(fs::read_to_string(jdbc).unwrap(), "port=1");
    assert!(f.steps_of_launch().is_empty());
}
