//! Xcode's `project.pbxproj`: which files each target compiles, and the Swift packages the project asks for.

use super::plist::{self, Value};
use super::spm::{PackageRequest, identity_of};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TestBundle {
    Unit,
    Ui,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Target {
    pub name: String,
    /// Set for a test target.
    pub tests: Option<TestBundle>,
    /// The sources it names, relative to the folder of the `.xcodeproj`, with `/`.
    pub files: Vec<String>,
    /// Its synchronized folders.
    pub folders: Vec<Folder>,
    /// The name of its product, when the project says it itself.
    pub product: Option<String>,
    /// The `TEST_HOST` of a unit test target: the app its tests run in.
    pub test_host: Option<String>,
}

/// A folder whose files belong to a target because they are in it (Xcode 16).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Folder {
    pub path: String,
    /// Relative to the folder: left out of the target.
    pub without: Vec<String>,
}

impl Target {
    /// Whether the target compiles the file at `path`, relative to the folder of the `.xcodeproj`.
    pub fn has(&self, path: &str) -> bool {
        self.files.iter().any(|f| f == path)
            || self.folders.iter().any(|folder| {
                let inside = if folder.path.is_empty() {
                    Some(path)
                } else {
                    path.strip_prefix(&folder.path).and_then(|rest| rest.strip_prefix('/'))
                };
                inside.is_some_and(|inside| {
                    let out =
                        |w: &String| inside == w || inside.strip_prefix(w.as_str()).is_some_and(|r| r.starts_with('/'));
                    !folder.without.iter().any(out)
                })
            })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Project {
    pub targets: Vec<Target>,
    pub packages: Vec<PackageRequest>,
}

/// More levels of groups than any project has; a broken file may have a loop.
const MAX_DEPTH: usize = 64;

/// `a/./b/../c` → `a/c`; a path that leaves the folder keeps its `..`.
fn tidy(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." if out.last().is_some_and(|last| *last != "..") => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out.join("/")
}

pub fn parse(text: &str) -> Project {
    let Some(file) = plist::parse(text) else { return Project::default() };
    let Some(Value::Map(entries)) = file.get("objects") else { return Project::default() };
    let objects: HashMap<&str, &Value> = entries.iter().map(|(id, object)| (id.as_str(), object)).collect();
    let project = file.string("rootObject").and_then(|id| objects.get(id)).copied();

    // Where each file and folder is, going down the groups.
    let mut paths: HashMap<&str, String> = HashMap::new();
    let base = project.and_then(|p| p.string("projectDirPath")).unwrap_or_default();
    let mut open: Vec<(&str, String, usize)> =
        project.and_then(|p| p.string("mainGroup")).map(|id| (id, base.to_owned(), 0)).into_iter().collect();
    while let Some((id, above, depth)) = open.pop() {
        let Some(object) = objects.get(id).filter(|_| depth < MAX_DEPTH) else { continue };
        let own = object.string("path").unwrap_or_default();
        let path = match object.string("sourceTree") {
            Some("SOURCE_ROOT") => tidy(&format!("{base}/{own}")),
            Some("<group>") | None => tidy(&format!("{above}/{own}")),
            // In the SDK, the build products, or anywhere on the disk.
            _ => continue,
        };
        open.extend(object.strings("children").into_iter().map(|child| (child, path.clone(), depth + 1)));
        paths.insert(id, path);
    }

    let synchronized_folders: Vec<(&str, &Value, &String)> = objects
        .iter()
        .filter(|(_, object)| object.string("isa") == Some("PBXFileSystemSynchronizedRootGroup"))
        .filter_map(|(id, object)| Some((*id, *object, paths.get(id)?)))
        .collect();

    let target = |id: &str, object: &Value| {
        let product = object.string("productType").unwrap_or_default();
        let tests = match product.rsplit('.').next() {
            Some("unit-test") => Some(TestBundle::Unit),
            Some("ui-testing") => Some(TestBundle::Ui),
            _ => None,
        };
        let phases = object.strings("buildPhases").into_iter().filter_map(|phase| objects.get(phase));
        let sources = phases.filter(|p| p.string("isa") == Some("PBXSourcesBuildPhase"));
        let files = sources
            .flat_map(|phase| phase.strings("files"))
            .filter_map(|build| paths.get(objects.get(build)?.string("fileRef")?).cloned());
        let exceptions = |folder: &Value| {
            let sets = folder.strings("exceptions").into_iter().filter_map(|set| objects.get(set));
            let sets = sets.filter(|set| set.string("target") == Some(id));
            sets.flat_map(|set| set.strings("membershipExceptions")).map(str::to_owned).collect::<Vec<_>>()
        };
        let synchronized = object.strings("fileSystemSynchronizedGroups");
        let folders = synchronized.iter().filter_map(|group| {
            Some(Folder { path: paths.get(group)?.clone(), without: exceptions(objects.get(group)?) })
        });
        let mut files: Vec<String> = files.collect();
        // The exceptions of a folder that is another target's are files this one has of it.
        for (_, folder, path) in synchronized_folders.iter().filter(|(id, ..)| !synchronized.contains(id)) {
            files.extend(exceptions(folder).into_iter().map(|file| tidy(&format!("{path}/{file}"))));
        }
        files.sort();
        files.dedup();
        let name = object.string("name").unwrap_or_default().to_owned();
        let list = object.string("buildConfigurationList").and_then(|id| objects.get(id));
        let configurations = list.map(|l| l.strings("buildConfigurations")).unwrap_or_default();
        let setting = |key: &str| {
            let of = |id: &&str| objects.get(*id)?.get("buildSettings")?.string(key);
            let value = configurations.iter().find_map(of)?;
            Some(value.replace("$(TARGET_NAME)", &name)).filter(|v| !v.is_empty())
        };
        let (product, test_host) = (setting("PRODUCT_NAME"), setting("TEST_HOST"));
        Target { name, tests, files, folders: folders.collect(), product, test_host }
    };
    let ids = project.map(|p| p.strings("targets")).unwrap_or_default();
    let targets = ids.into_iter().filter_map(|id| Some(target(id, objects.get(id)?)));
    let targets = targets.filter(|t| !t.name.is_empty()).collect();

    let references = project.map(|p| p.strings("packageReferences")).unwrap_or_default();
    let packages = references.into_iter().filter_map(|id| package(objects.get(id)?)).collect();
    Project { targets, packages }
}

fn package(object: &Value) -> Option<PackageRequest> {
    if let Some(path) = object.string("relativePath") {
        return Some(PackageRequest {
            identity: identity_of(path),
            location: path.to_owned(),
            local: true,
            ..Default::default()
        });
    }
    let location = object.string("repositoryURL")?;
    let wanted = object.get("requirement");
    let of = |key: &str| wanted.and_then(|w| w.string(key)).unwrap_or_default();
    let requirement = match of("kind") {
        "upToNextMajorVersion" => format!("{} \u{2013} Next Major", of("minimumVersion")),
        "upToNextMinorVersion" => format!("{} \u{2013} Next Minor", of("minimumVersion")),
        "versionRange" => format!("{} ..< {}", of("minimumVersion"), of("maximumVersion")),
        "exactVersion" => format!("exactly {}", of("version")),
        "branch" => format!("branch {}", of("branch")),
        "revision" => format!("revision {}", of("revision")),
        _ => String::new(),
    };
    Some(PackageRequest {
        identity: identity_of(location),
        location: location.to_owned(),
        local: false,
        requirement,
        row: 0,
    })
}
