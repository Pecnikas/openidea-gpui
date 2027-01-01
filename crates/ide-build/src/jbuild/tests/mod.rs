mod libraries;
mod linked;
mod maven_model;
mod maven_output;
mod outputs;
mod processors;
mod reactors;
mod sources;
mod uninstalled;

use super::{Built, JavaBuild, JavaBuildService, LaunchOutputs, Target, model};
use crate::BuildModel;
use crate::compile::{BuildEvent, BuildKind};
use crate::jbuild::model::SourceSet;
use crate::jbuild::sources::{java_sources, subdir};
use ide_core::{CancellationToken, IdeResult, needs};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex as StdMutex;

const JAR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../toolkits/java/java-build/openidea-java-build.jar");

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn build_output_tail(events: &[BuildEvent]) -> String {
    let mut lines: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            BuildEvent::Output { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .flat_map(str::lines)
        .rev()
        .take(150)
        .collect();
    lines.reverse();
    lines.join("\n")
}

/// A JDK (`JAVA_HOME`) and Maven on the search path, else `None` (the test is skipped).
fn tools() -> Option<(PathBuf, PathBuf)> {
    Some((needs::java_home()?, needs::program("mvn")?))
}

const ROOT_POM: &str = include_str!("../../../tests/fixtures/jbuild-maven/pom.xml");

const LIB_POM: &str = include_str!("../../../tests/fixtures/jbuild-maven/lib/pom.xml");

const APP_POM: &str = include_str!("../../../tests/fixtures/jbuild-maven/app/pom.xml");

/// A `lib` ← `app` reactor built by the IDE's Java build with a real Maven and JDK.
struct Fixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    cache: PathBuf,
    model: BuildModel,
    /// Where the build keeps its state under the cache (`Reactor::key`).
    key: &'static str,
    service: JavaBuildService,
    events: StdMutex<Vec<BuildEvent>>,
}

impl Fixture {
    fn new(files: &[(&str, &str)]) -> Option<Self> {
        let (home, mvn) = tools()?;
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        for (rel, text) in
            [("pom.xml", ROOT_POM), ("lib/pom.xml", LIB_POM), ("app/pom.xml", APP_POM)].iter().chain(files)
        {
            write(&root, rel, text);
        }
        let cache = root.join(".cache");
        let mut model = crate::load(&root, &cache, None);
        for p in &mut model.maven.as_mut().unwrap().projects {
            p.command = mvn.to_string_lossy().into_owned();
            p.env.insert("JAVA_HOME".into(), home.to_string_lossy().into_owned());
        }
        Some(Fixture {
            _tmp: tmp,
            root,
            cache,
            model,
            key: "",
            service: JavaBuildService::default(),
            events: StdMutex::default(),
        })
    }

    /// The same `lib` ← `app` build with Gradle (`OPENIDEA_TEST_GRADLE`, else `gradle` on the
    /// search path).
    fn gradle(files: &[(&str, &str)]) -> Option<Self> {
        let home = needs::java_home()?;
        let gradle =
            std::env::var_os("OPENIDEA_TEST_GRADLE").map(PathBuf::from).or_else(|| needs::program("gradle"))?;
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        let build = [
            // A persistent Gradle daemon can keep the fixture's output pipes open on Windows.
            ("gradle.properties", "org.gradle.daemon=false\n"),
            ("settings.gradle", "rootProject.name = 'root'\ninclude 'lib', 'app'\n"),
            (
                "build.gradle",
                "subprojects {\n  apply plugin: 'java'\n  group = 't'\n  tasks.withType(JavaCompile).configureEach { if (options.hasProperty('release')) options.release = 11; options.encoding = 'UTF-8' }\n}\n",
            ),
            ("lib/build.gradle", ""),
            (
                "app/build.gradle",
                "dependencies { implementation project(':lib') }\nprocessResources { filesMatching('*.properties') { expand(version: '1') } }\n",
            ),
        ];
        for (rel, text) in build.iter().chain(files) {
            write(&root, rel, text);
        }
        let cache = root.join(".cache");
        let mut model = crate::load(&root, &cache, None);
        assert_eq!(model.gradle.len(), 1, "{model:?}");
        let g = &mut model.gradle[0];
        g.command = gradle.to_string_lossy().into_owned();
        g.env.insert("JAVA_HOME".into(), home.to_string_lossy().into_owned());
        Some(Fixture {
            _tmp: tmp,
            root,
            cache,
            model,
            key: "_gradle",
            service: JavaBuildService::default(),
            events: StdMutex::default(),
        })
    }

    fn write(&self, rel: &str, text: &str) {
        write(&self.root, rel, text);
    }

    /// The incremental state files under the cache, for an assertion's message.
    fn build_states(&self) -> String {
        fn walk(dir: &Path, out: &mut String) {
            for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, out);
                } else if let Ok(text) = fs::read_to_string(&path)
                    && text.contains("generated")
                {
                    let text: String = text.chars().take(8000).collect();
                    out.push_str(&format!("{}: {text}\n", path.display()));
                }
            }
        }
        let mut out = String::new();
        walk(&self.cache, &mut out);
        out
    }

    /// `<groupId>.<artifactId>/classes/…` in the project's output folder.
    fn out(&self, rel: &str) -> PathBuf {
        let Some(maven) = &self.model.maven else { return model::output_root(&self.cache, self.key).join(rel) };
        let (project, rel) = rel.split_once('/').unwrap();
        let project = maven.projects.iter().find(|p| format!("{}.{}", p.group_id, p.artifact_id) == project).unwrap();
        subdir(&self.root, &project.dir).join("target").join(rel)
    }

    /// Builds the launch of `app` (its tests when `test`).
    fn launch(&self, test: bool) -> LaunchOutputs {
        self.build(Target::Launch { module: &self.root.join("app"), test, include_provided: false })
    }

    fn build(&self, target: Target) -> LaunchOutputs {
        match self.try_build(target, &[]) {
            Ok(Built::Done(outputs)) => outputs,
            Ok(Built::Unsupported(reason)) => {
                let output = build_output_tail(&self.events.lock().unwrap());
                panic!("unsupported: {reason}\n{output}");
            }
            Err(e) => panic!("{e:?}"),
        }
    }

    fn try_build(&self, target: Target, ignored_maven_compile_goals: &[String]) -> IdeResult<Built> {
        let on_event = |e: BuildEvent| self.events.lock().unwrap().push(e);
        self.java_build(ignored_maven_compile_goals).build(
            target,
            BuildKind::Build,
            &CancellationToken::new(),
            &on_event,
        )
    }

    fn java_build<'a>(&'a self, ignored_maven_compile_goals: &'a [String]) -> JavaBuild<'a> {
        JavaBuild {
            root: &self.root,
            model: &self.model,
            cache: &self.cache,
            jar: Path::new(JAR),
            jar_version: "test",
            local_repo: None,
            ignored_maven_compile_goals,
            javac_heap_mb: None,
            javac_vm_options: &[],
            service: &self.service,
            jdk: &|_| None,
            fallback_encoding: None,
        }
    }

    /// The steps of the launch builds since the last call.
    fn steps(&self) -> Vec<String> {
        self.events
            .lock()
            .unwrap()
            .drain(..)
            .filter_map(|e| match e {
                BuildEvent::Step { command, .. } => Some(command),
                _ => None,
            })
            .collect()
    }

    /// Builds and returns the steps it took, which must succeed.
    fn steps_of_launch(&self) -> Vec<String> {
        self.steps();
        let built = self.launch(false);
        assert_eq!(built.failure, None, "{:?}", built.messages);
        self.steps()
    }
}

/// An execution of `plugin` (`artifact:version:goal`) in `phase`, `body` being its configuration
/// and the plugin's own dependencies.
fn early_plugin(plugin: &str, phase: &str, body: &str) -> String {
    let [artifact, version, goal] = plugin.split(':').collect::<Vec<_>>()[..] else { panic!("{plugin}") };
    let group = if artifact.starts_with("jacoco") { "org.jacoco" } else { "org.apache.maven.plugins" };
    format!(
        "<plugin><groupId>{group}</groupId><artifactId>{artifact}</artifactId><version>{version}</version>\
         <executions><execution><id>early</id><phase>{phase}</phase><goals><goal>{goal}</goal></goals></execution>\
         </executions>{body}</plugin>"
    )
}

/// The `lib` ← `app` reactor with `plugins` in each POM. Its group is its own, so that no `lib` a
/// test or a person installed is found.
fn uninstalled(lib_plugins: &str, app_plugins: &str, files: &[(&str, &str)]) -> Option<Fixture> {
    let group = |pom: &str| pom.replace("<groupId>t</groupId>", "<groupId>t.uninstalled</groupId>");
    let lib =
        group(LIB_POM).replace("</project>", &format!("<build><plugins>{lib_plugins}</plugins></build></project>"));
    let app = group(APP_POM).replace("</build>", &format!("<plugins>{app_plugins}</plugins></build>"));
    let poms = [("pom.xml", &*group(ROOT_POM)), ("lib/pom.xml", &*lib), ("app/pom.xml", &*app)];
    Fixture::new(&[&poms, files].concat())
}

/// Builds with a local repository of the fixture's own, filled by `install_maven_artifact`.
fn own_repository(f: &mut Fixture) -> PathBuf {
    let repo = f.root.join(".repo");
    let user_repo = dirs::home_dir().unwrap().join(".m2/repository");
    for p in &mut f.model.maven.as_mut().unwrap().projects {
        p.options.push(format!("-Dmaven.repo.local={}", repo.display()));
        p.options.push(format!("-Dmaven.repo.local.tail={}", user_repo.display()));
    }
    repo
}

fn main_class(imports: &str, call: &str) -> String {
    format!(
        "package a;\n{imports}\nclass A {{ public static void main(String[] s) {{ System.out.println({call}); }} }}\n"
    )
}

fn lib_class(package: &str, class: &str, body: &str) -> String {
    format!("package {package};\npublic class {class} {{ {body} }}\n")
}

/// The `.java` files `java_sources` lists for one source root.
fn sources_of(root: &Path) -> Vec<PathBuf> {
    let set = SourceSet { source_roots: vec![root.to_path_buf()], ..Default::default() };
    java_sources(&set, &CancellationToken::new()).unwrap()
}

/// A POM of `t:<artifact>:<version>` with `deps` (`artifact:version`) of group `t`.
fn standalone_pom(artifact: &str, version: &str, deps: &[&str]) -> String {
    let deps: String = deps
        .iter()
        .map(|d| {
            let (a, v) = d.split_once(':').unwrap();
            format!("<dependency><groupId>t</groupId><artifactId>{a}</artifactId><version>{v}</version></dependency>")
        })
        .collect();
    format!(
        "<project><modelVersion>4.0.0</modelVersion><groupId>t</groupId><artifactId>{artifact}</artifactId>\
         <version>{version}</version><properties><maven.compiler.release>11</maven.compiler.release>\
         <project.build.sourceEncoding>UTF-8</project.build.sourceEncoding></properties>\
         <dependencies>{deps}</dependencies></project>"
    )
}

/// Runs `a.A` on `classpath` with the JDK the fixture's Maven runs on, and returns what it printed.
fn run_app(classpath: &[PathBuf]) -> String {
    let (home, _) = tools().expect("the fixture needs JAVA_HOME and mvn");
    let java = home.join("bin/java");
    let out = std::process::Command::new(java)
        .arg("-cp")
        .arg(std::env::join_paths(classpath).unwrap())
        .arg("a.A")
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// Installs an external Maven artifact into `f`'s private `.repo` with its own sources (unlike
/// `workspace()`'s `installed` slice, which compiles `CORE_JAR` into every jar). `false` is a
/// skipped test, and says so.
fn install_maven_artifact(f: &Fixture, dir_name: &str, pom: &str, files: &[(&str, &str)]) -> bool {
    let Some((home, mvn)) = tools() else { return false };
    let Some(user_repo) = dirs::home_dir().map(|h| h.join(".m2/repository")) else {
        needs::skipped("home", "no home folder with a Maven repository");
        return false;
    };
    let staging = f.root.join(".staging").join(dir_name);
    write(&staging, "pom.xml", pom);
    for (rel, text) in files {
        write(&staging, rel, text);
    }
    let repo = f.root.join(".repo");
    let status = std::process::Command::new(&mvn)
        .args(["-q", "-B", "install", "-DskipTests"])
        .arg(format!("-Dmaven.repo.local={}", repo.display()))
        .arg(format!("-Dmaven.repo.local.tail={}", user_repo.display()))
        .current_dir(&staging)
        .env("JAVA_HOME", &home)
        .status()
        .unwrap();
    if !status.success() {
        needs::skipped("maven-central", "mvn install failed (offline?)");
    }
    status.success()
}
