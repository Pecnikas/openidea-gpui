//! A POM as written, before inheritance and interpolation.

use crate::maven::model::activation::Activation;
use crate::xml;
use crate::xml::Element;
use ide_core::maven_config::interpolate;
use std::collections::HashMap;

// ---------------------------------------------------------------- raw POM

#[derive(Clone, Debug, Default)]
pub(in crate::maven) struct ParentRef {
    pub(in crate::maven) group_id: String,
    pub(in crate::maven) artifact_id: String,
    pub(super) version: String,
    pub(super) relative_path: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub(in crate::maven) struct RawDep {
    pub(in crate::maven) group_id: String,
    pub(in crate::maven) artifact_id: String,
    pub(in crate::maven) version: Option<String>,
    pub(in crate::maven) kind: Option<String>,
    pub(in crate::maven) classifier: Option<String>,
    pub(in crate::maven) scope: Option<String>,
    pub(super) system_path: Option<String>,
    pub(in crate::maven) optional: Option<String>,
}

impl RawDep {
    /// Inheritance uses raw keys. Dependency management matches after property expansion.
    pub(super) fn resolved_key(&self, props: &HashMap<String, String>) -> String {
        let key = self.key();
        if key.contains("${") { interpolate(&key, props) } else { key }
    }

    pub(super) fn key(&self) -> String {
        format!(
            "{}:{}:{}:{}",
            self.group_id,
            self.artifact_id,
            self.kind.as_deref().unwrap_or("jar"),
            self.classifier.as_deref().unwrap_or("")
        )
    }
}

#[derive(Clone, Debug, Default)]
pub(in crate::maven) struct RawPlugin {
    pub(in crate::maven) group_id: String,
    pub(in crate::maven) artifact_id: String,
    pub(in crate::maven) version: Option<String>,
    /// Goals bound by `<executions>`.
    pub(in crate::maven) goals: Vec<String>,
}

impl RawPlugin {
    pub(super) fn key(&self) -> String {
        format!("{}:{}", self.group_id, self.artifact_id)
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct RawProfile {
    pub(in crate::maven) id: String,
    pub(super) activation: Activation,
    pub(in crate::maven) modules: Vec<String>,
    pub(in crate::maven) properties: Vec<(String, String)>,
    pub(super) deps: Vec<RawDep>,
    pub(in crate::maven) managed: Vec<RawDep>,
    pub(super) plugins: Vec<RawPlugin>,
    pub(super) managed_plugins: Vec<RawPlugin>,
    pub(super) compiler: CompilerLevel,
    pub(super) managed_compiler: CompilerLevel,
    pub(super) has_extensions: bool,
}

#[derive(Clone, Debug, Default)]
pub(in crate::maven) struct RawPom {
    pub(in crate::maven) group_id: Option<String>,
    pub(in crate::maven) artifact_id: String,
    pub(super) version: Option<String>,
    packaging: Option<String>,
    pub(super) name: Option<String>,
    pub(in crate::maven) parent: Option<ParentRef>,
    pub(in crate::maven) properties: Vec<(String, String)>,
    pub(in crate::maven) modules: Vec<String>,
    pub(in crate::maven) deps: Vec<RawDep>,
    pub(in crate::maven) managed: Vec<RawDep>,
    pub(in crate::maven) plugins: Vec<RawPlugin>,
    pub(super) managed_plugins: Vec<RawPlugin>,
    pub(in crate::maven) profiles: Vec<RawProfile>,
    /// Of `<build><plugins>`.
    pub(super) compiler: CompilerLevel,
    /// Of `<pluginManagement>`.
    pub(super) managed_compiler: CompilerLevel,
    pub(super) has_extensions: bool,
}

impl RawPom {
    pub(in crate::maven) fn packaging(&self) -> &str {
        self.packaging.as_deref().unwrap_or("jar")
    }

    /// Whether this POM is the `<parent>` that `parent` declares; `version` also compares the
    /// version. A range may select this local parent, so conservatively fingerprint it
    /// without reimplementing Maven's version ordering.
    pub(super) fn is(&self, parent: &ParentRef, version: bool) -> bool {
        let group = self.group_id.as_ref().or(self.parent.as_ref().map(|p| &p.group_id));
        let own = self.version.as_ref().or(self.parent.as_ref().map(|p| &p.version));
        self.artifact_id == parent.artifact_id
            && group == Some(&parent.group_id)
            && (!version || own == Some(&parent.version) || parent.version.starts_with(['[', '(']))
    }
}

/// The Java level and `<compilerId>` of a `maven-compiler-plugin` `<configuration>`.
#[derive(Clone, Debug, Default)]
pub(in crate::maven) struct CompilerLevel {
    pub(super) release: Option<String>,
    pub(super) source: Option<String>,
    pub(super) target: Option<String>,
    pub(super) compiler_id: Option<String>,
}

impl CompilerLevel {
    /// The configuration of the compiler plugin among the plugins at `path` of `e`.
    fn read(e: &Element, path: &str) -> Self {
        let plugin = e
            .list(path, "plugin")
            .into_iter()
            .find(|p| p.text_of("artifactId").as_deref() == Some("maven-compiler-plugin"));
        let config = plugin.and_then(|p| p.child("configuration"));
        let value = |name: &str| config.and_then(|c| c.text_of(name));
        // An execution may override `<compilerId>` (e.g. `groovy-eclipse-compiler`) even when
        // plugin-level `<configuration>` leaves it at default `javac`.
        let exec_compiler_id = plugin.into_iter().flat_map(|p| p.list("executions", "execution")).find_map(|exec| {
            exec.child("configuration")
                .and_then(|c| c.text_of("compilerId"))
                .filter(|id| !id.trim().eq_ignore_ascii_case("javac"))
        });
        let compiler_id = exec_compiler_id.or_else(|| value("compilerId"));
        Self { release: value("release"), source: value("source"), target: value("target"), compiler_id }
    }

    /// Maven merges a plugin's configuration element by element: what `own` sets wins.
    pub(super) fn merge(&mut self, own: &Self) {
        for (value, own) in [
            (&mut self.release, &own.release),
            (&mut self.source, &own.source),
            (&mut self.target, &own.target),
            (&mut self.compiler_id, &own.compiler_id),
        ] {
            if own.is_some() {
                value.clone_from(own);
            }
        }
    }

    /// The configuration the plugin runs with: its own, then what `<pluginManagement>` adds.
    pub(super) fn with_managed(&self, managed: &Self) -> Self {
        let mut config = managed.clone();
        config.merge(self);
        config
    }
}

fn read_dep(e: &Element) -> Option<RawDep> {
    Some(RawDep {
        group_id: e.text_of("groupId")?,
        artifact_id: e.text_of("artifactId")?,
        version: e.text_of("version"),
        kind: e.text_of("type"),
        classifier: e.text_of("classifier"),
        scope: e.text_of("scope"),
        system_path: e.text_of("systemPath"),
        optional: e.text_of("optional"),
    })
}

fn read_plugin(e: &Element) -> Option<RawPlugin> {
    let mut goals: Vec<String> = Vec::new();
    for exec in e.list("executions", "execution") {
        for g in exec.list("goals", "goal") {
            let g = g.text.trim();
            if !g.is_empty() && !goals.iter().any(|x| x == g) {
                goals.push(g.to_owned());
            }
        }
    }
    Some(RawPlugin {
        group_id: e.text_of("groupId").unwrap_or_else(|| "org.apache.maven.plugins".into()),
        artifact_id: e.text_of("artifactId")?,
        version: e.text_of("version"),
        goals,
    })
}

pub(crate) fn read_properties(e: Option<&Element>) -> Vec<(String, String)> {
    e.map(|p| p.children.iter().map(|c| (c.name.clone(), c.text.trim().to_owned())).collect()).unwrap_or_default()
}

fn texts(e: &Element, path: &str, item: &str) -> Vec<String> {
    e.list(path, item).iter().map(|m| m.text.trim().to_owned()).filter(|m| !m.is_empty()).collect()
}

/// Child modules of a project or profile: `<modules>` (model 4.0.0) plus `<subprojects>`,
/// which Maven 4 (model 4.1.0) uses instead.
pub(super) fn module_names(e: &Element) -> Vec<String> {
    let mut names = texts(e, "modules", "module");
    names.extend(texts(e, "subprojects", "subproject"));
    names
}

fn build_has_extensions(e: &Element) -> bool {
    e.child("build").and_then(|b| b.child("extensions")).is_some()
        || e.list("build/plugins", "plugin")
            .into_iter()
            .any(|p| p.text_of("extensions").is_some_and(|v| v.trim().eq_ignore_ascii_case("true")))
}

fn read_build(e: &Element, plugins: &mut Vec<RawPlugin>, managed: &mut Vec<RawPlugin>) {
    plugins.extend(e.list("build/plugins", "plugin").into_iter().filter_map(read_plugin));
    managed.extend(e.list("build/pluginManagement/plugins", "plugin").into_iter().filter_map(read_plugin));
}

pub(in crate::maven) fn read_raw(project: &Element) -> RawPom {
    let parent = project.child("parent").and_then(|p| {
        Some(ParentRef {
            group_id: p.text_of("groupId")?,
            artifact_id: p.text_of("artifactId")?,
            version: p.text_of("version").unwrap_or_default(),
            // `<relativePath/>` (empty) means "look it up in the repository".
            relative_path: p.child("relativePath").map(|r| r.text.trim().to_owned()),
        })
    });
    let mut pom = RawPom {
        group_id: project.text_of("groupId"),
        artifact_id: project.text_of("artifactId").unwrap_or_default(),
        version: project.text_of("version"),
        packaging: project.text_of("packaging"),
        name: project.text_of("name"),
        parent,
        properties: read_properties(project.child("properties")),
        modules: module_names(project),
        deps: project.list("dependencies", "dependency").into_iter().filter_map(read_dep).collect(),
        managed: project
            .list("dependencyManagement/dependencies", "dependency")
            .into_iter()
            .filter_map(read_dep)
            .collect(),
        ..RawPom::default()
    };
    read_build(project, &mut pom.plugins, &mut pom.managed_plugins);
    pom.compiler = CompilerLevel::read(project, "build/plugins");
    pom.managed_compiler = CompilerLevel::read(project, "build/pluginManagement/plugins");
    pom.has_extensions = build_has_extensions(project);
    for p in project.list("profiles", "profile") {
        let mut profile = RawProfile {
            id: p.text_of("id").unwrap_or_else(|| "default".into()),
            activation: Activation::read(p),
            modules: module_names(p),
            properties: read_properties(p.child("properties")),
            deps: p.list("dependencies", "dependency").into_iter().filter_map(read_dep).collect(),
            managed: p
                .list("dependencyManagement/dependencies", "dependency")
                .into_iter()
                .filter_map(read_dep)
                .collect(),
            compiler: CompilerLevel::read(p, "build/plugins"),
            managed_compiler: CompilerLevel::read(p, "build/pluginManagement/plugins"),
            has_extensions: build_has_extensions(p),
            ..RawProfile::default()
        };
        read_build(p, &mut profile.plugins, &mut profile.managed_plugins);
        pom.profiles.push(profile);
    }
    pom
}

pub(in crate::maven) fn parse_pom(text: &str) -> Option<RawPom> {
    let root = xml::parse(text)?;
    (root.name == "project").then(|| read_raw(&root))
}
