//! Which Maven a project runs with.

use crate::maven::model::raw::read_properties;
use crate::xml;
use ide_core::maven_config::interpolate;
use std::io::Read;
use std::path::Path;

/// A Maven version as `(major, minor, patch)`.
pub type MavenVersion = (u64, u64, u64);

fn parse_maven_version(v: &str) -> Option<MavenVersion> {
    let mut parts = v.trim().split(['.', '-']).map(str::parse::<u64>);
    let major = parts.next()?.ok()?;
    let minor = parts.next().and_then(Result::ok).unwrap_or(0);
    let patch = parts.next().and_then(Result::ok).unwrap_or(0);
    Some((major, minor, patch))
}

/// True when `command` launches mvnd (the Maven daemon) rather than plain mvn.
/// Matches the launcher's file name: `mvnd`, `mvnd.cmd`, `mvnd.sh`, `mvnd.exe`, or a `mvnd`
/// wrapper script anywhere on the path. Unknown names count as plain Maven,
/// which is the safe default: plain mvn is serial already, so a missed daemon
/// only loses the `-T1` pin, while flagging mvn as mvnd would crash its
/// multi-threaded builder (issue #9099).
pub fn is_mvnd_command(command: &str) -> bool {
    let name = Path::new(command).file_name().and_then(|n| n.to_str()).unwrap_or(command).to_ascii_lowercase();
    let stem = [".cmd", ".sh", ".exe"].iter().find_map(|ext| name.strip_suffix(ext)).unwrap_or(&name);
    stem == "mvnd" || stem == "mvnd-debug"
}

/// The version of the Maven that `command` starts: a wrapper's `distributionUrl`, else the
/// `maven-core` jar of the installation the launcher belongs to (`<home>/lib`, or
/// `<home>/libexec/lib` for Homebrew's layout). `None` when it can't be told (mvnd, another
/// layout); callers then keep their defaults.
pub fn maven_version(command: &str) -> Option<MavenVersion> {
    let path = Path::new(command);
    let name = path.file_name()?.to_str()?;
    if name.eq_ignore_ascii_case("mvnw") || name.eq_ignore_ascii_case("mvnw.cmd") {
        let props = path.parent()?.join(".mvn").join("wrapper").join("maven-wrapper.properties");
        let text = std::fs::read_to_string(props).ok()?;
        let url = text.lines().find_map(|l| l.trim().strip_prefix("distributionUrl"))?;
        let archive = url.split(['?', '#']).next()?.rsplit('/').next()?;
        let (_, version) = archive.split_once("apache-maven-")?;
        return parse_maven_version(version);
    }
    let launcher = if path.components().count() > 1 {
        path.to_path_buf()
    } else {
        ide_core::process::find_executable(command, &ide_core::tool_path::search_path())?
    };
    let launcher = dunce::canonicalize(launcher).ok()?;
    let home = launcher.parent()?.parent()?;
    [home.join("lib"), home.join("libexec").join("lib")].iter().find_map(|lib| {
        std::fs::read_dir(lib).ok()?.flatten().find_map(|e| {
            let name = e.file_name().into_string().ok()?;
            parse_maven_version(name.strip_prefix("maven-core-")?.strip_suffix(".jar")?)
        })
    })
}

/// Newer plugins record their Maven prerequisite in the descriptor. Older ones such as
/// maven-help-plugin 3.4.0 only declare it in the POM embedded in the jar.
pub(super) fn required_maven_version(jar: &Path, artifact: &str) -> Option<MavenVersion> {
    let file = std::fs::File::open(jar).ok()?;
    let mut archive = zip::ZipArchive::new(file).ok()?;
    let mut read_xml = |path: &str| {
        let mut text = String::new();
        archive.by_name(path).ok()?.read_to_string(&mut text).ok()?;
        xml::parse(&text)
    };
    if let Some(version) = read_xml("META-INF/maven/plugin.xml")
        .and_then(|descriptor| descriptor.text_of("requiredMavenVersion"))
        .and_then(|text| parse_maven_version(&text))
    {
        return Some(version);
    }
    let pom = read_xml(&format!("META-INF/maven/org.apache.maven.plugins/{artifact}/pom.xml"))?;
    let required = pom.child("prerequisites")?.text_of("maven")?;
    let properties = read_properties(pom.child("properties")).into_iter().collect();
    parse_maven_version(&interpolate(&required, &properties))
}
