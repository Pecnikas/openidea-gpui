//! Finding and checking a Tomcat installation.

use super::{TomcatHome, TomcatInstallation, invalid};
use crate::RunConfig;
use ide_core::IdeResult;
use quick_xml::Reader;
use quick_xml::events::Event;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

pub fn is_tomee(home: &Path) -> bool {
    let Ok(entries) = fs::read_dir(home.join("lib")) else { return false };
    entries.flatten().any(|e| {
        e.path().file_name().and_then(|n| n.to_str()).is_some_and(|n| {
            let lower = n.to_ascii_lowercase();
            lower.ends_with(".jar") && (lower.starts_with("tomee-") || lower.starts_with("openejb-core-"))
        })
    })
}

pub fn read_server_xml_ports(xml: &str) -> (Option<u16>, Option<u16>, Option<u16>, Option<u16>) {
    let mut reader = Reader::from_str(xml);
    let mut http = None;
    let mut https = None;
    let mut ajp = None;
    let mut shutdown = None;
    while let Ok(event) = reader.read_event() {
        match event {
            Event::Eof => break,
            Event::Start(ref tag) | Event::Empty(ref tag) => {
                let name = tag.name().as_ref().to_owned();
                let attrs: Vec<(String, String)> = tag
                    .attributes()
                    .filter_map(|a| {
                        let a = a.ok()?;
                        let v = a.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok()?.into_owned();
                        Some((a.key.as_ref().to_owned(), v))
                    })
                    .collect();
                let attr_val =
                    |k: &str| attrs.iter().find(|(key, _)| key.eq_ignore_ascii_case(k)).map(|(_, v)| v.as_str());
                let port = attr_val("port").and_then(|p| p.parse::<u16>().ok()).filter(|&p| p > 0);
                if name == "Server" && shutdown.is_none() {
                    shutdown = port;
                } else if name == "Connector" {
                    let protocol = attr_val("protocol").unwrap_or_default();
                    let ssl = attr_val("SSLEnabled").is_some_and(|v| v.eq_ignore_ascii_case("true"))
                        || attr_val("scheme").is_some_and(|v| v.eq_ignore_ascii_case("https"))
                        || attr_val("secure").is_some_and(|v| v.eq_ignore_ascii_case("true"));
                    let is_ajp = protocol.to_ascii_uppercase().contains("AJP");
                    if ssl && https.is_none() {
                        https = port;
                    } else if is_ajp && ajp.is_none() {
                        ajp = port;
                    } else if !ssl
                        && !is_ajp
                        && http.is_none()
                        && (protocol.is_empty() || protocol.contains("HTTP") || protocol.contains("Http"))
                    {
                        http = port;
                    }
                }
            }
            _ => {}
        }
    }
    (http, https, ajp, shutdown)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdeaTomcatServer {
    pub name: String,
    pub home: PathBuf,
    pub base: Option<PathBuf>,
    pub libraries: Vec<String>,
}

pub fn parse_idea_app_servers(xml: &str, user_home: &Path) -> Vec<IdeaTomcatServer> {
    let home_str = user_home.to_string_lossy();
    let expand = |raw: &str| -> String { raw.replace("$USER_HOME$", &home_str) };
    let mut reader = Reader::from_str(xml);
    let mut servers: Vec<IdeaTomcatServer> = Vec::new();
    let mut lib_map: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
    let mut cur_server_name: Option<String> = None;
    let mut cur_integration: Option<String> = None;
    let mut cur_home: Option<String> = None;
    let mut cur_base: Option<String> = None;
    let mut cur_lib_name: Option<String> = None;
    let mut in_classes = false;

    while let Ok(event) = reader.read_event() {
        match event {
            Event::Eof => break,
            Event::Start(ref tag) | Event::Empty(ref tag) => {
                let tag_name = tag.name().as_ref().to_owned();
                let attr = |key: &str| -> Option<String> {
                    tag.attributes().flatten().find(|a| a.key.as_ref().eq_ignore_ascii_case(key)).and_then(|a| {
                        a.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok().map(|v| v.into_owned())
                    })
                };
                match tag_name.as_str() {
                    "ServerDK" => {
                        cur_server_name = attr("NAME");
                        cur_integration = None;
                        cur_home = None;
                        cur_base = None;
                    }
                    "option" if cur_server_name.is_some() => {
                        if let (Some(n), Some(v)) = (attr("name"), attr("value")) {
                            match n.as_str() {
                                "SOURCE_INTEGRATION_NAME" | "INTEGRATION_ID" => cur_integration = Some(v),
                                "CATALINA_HOME" if !v.trim().is_empty() => cur_home = Some(expand(v.trim())),
                                "CATALINA_BASE" if !v.trim().is_empty() => cur_base = Some(expand(v.trim())),
                                _ => {}
                            }
                        }
                    }
                    "library" => {
                        cur_lib_name = attr("name");
                    }
                    "CLASSES" if cur_lib_name.is_some() => {
                        in_classes = true;
                    }
                    "root" if in_classes && cur_lib_name.is_some() => {
                        if let Some(url) = attr("url") {
                            let cleaned =
                                url.strip_prefix("jar://").or_else(|| url.strip_prefix("file://")).unwrap_or(&url);
                            let cleaned = cleaned.strip_suffix("!/").unwrap_or(cleaned);
                            let expanded = expand(cleaned);
                            if !expanded.is_empty()
                                && let Some(ref lib_name) = cur_lib_name
                            {
                                lib_map.entry(lib_name.clone()).or_default().push(expanded);
                            }
                        }
                    }
                    _ => {}
                }
            }
            Event::End(ref tag) => match tag.name().as_ref() {
                "ServerDK" => {
                    let is_tomcat =
                        cur_integration.as_deref().is_none_or(|i| i.contains("Tomcat") || i.contains("TomEE"));
                    if is_tomcat && let (Some(name), Some(home)) = (cur_server_name.take(), cur_home.take()) {
                        servers.push(IdeaTomcatServer {
                            name,
                            home: PathBuf::from(home),
                            base: cur_base.take().map(PathBuf::from),
                            libraries: Vec::new(),
                        });
                    }
                    cur_server_name = None;
                    cur_integration = None;
                    cur_home = None;
                    cur_base = None;
                }
                "CLASSES" => {
                    in_classes = false;
                }
                "library" => {
                    cur_lib_name = None;
                    in_classes = false;
                }
                _ => {}
            },
            _ => {}
        }
    }
    for srv in &mut servers {
        if let Some(libs) = lib_map.remove(&srv.name) {
            srv.libraries = libs;
        }
    }
    servers
}

pub fn discover_tomcat_libraries(home: &Path) -> Vec<String> {
    let lib_dir = home.join("lib");
    let mut out = Vec::new();
    for preferred in ["jsp-api.jar", "servlet-api.jar"] {
        let p = lib_dir.join(preferred);
        if p.is_file() {
            out.push(p.to_string_lossy().into_owned());
        }
    }
    if let Ok(entries) = fs::read_dir(&lib_dir) {
        let mut extras: Vec<String> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.ends_with("-api.jar") && !matches!(n, "jsp-api.jar" | "servlet-api.jar"))
            })
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        extras.sort();
        out.extend(extras);
    }
    out
}

pub fn validate_home(home: &Path) -> IdeResult<TomcatHome> {
    if !(home.join("bin/catalina.sh").is_file() || home.join("bin/catalina.bat").is_file())
        || !home.join("lib/catalina.jar").is_file()
    {
        return Err(invalid("Tomcat home must contain bin/catalina.sh or bin/catalina.bat and lib/catalina.jar"));
    }
    let mut jar = zip::ZipArchive::new(fs::File::open(home.join("lib/catalina.jar"))?).map_err(invalid)?;
    let mut properties = String::new();
    jar.by_name("org/apache/catalina/util/ServerInfo.properties").map_err(invalid)?.read_to_string(&mut properties)?;
    let version =
        properties.lines().find_map(|l| l.strip_prefix("server.info=")).unwrap_or("Apache Tomcat").trim().to_owned();
    let libraries = discover_tomcat_libraries(home);
    let tomee = is_tomee(home);
    let (http_port, https_port, ajp_port, shutdown_port) = fs::read_to_string(home.join("conf/server.xml"))
        .ok()
        .map(|xml| read_server_xml_ports(&xml))
        .unwrap_or((None, None, None, None));
    Ok(TomcatHome { version, libraries, tomee, http_port, https_port, ajp_port, shutdown_port })
}

pub fn detect_installations() -> Vec<TomcatInstallation> {
    let mut seen = std::collections::HashSet::new();
    let mut found = Vec::new();
    let user_home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from);

    if let Some(ref home) = user_home {
        let mut jetbrains_roots =
            vec![home.join("Library/Application Support/JetBrains"), home.join(".config/JetBrains")];
        if let Some(appdata) = std::env::var_os("APPDATA") {
            jetbrains_roots.push(PathBuf::from(appdata).join("JetBrains"));
        }
        for jb_root in jetbrains_roots {
            let Ok(entries) = fs::read_dir(&jb_root) else { continue };
            let mut idea_dirs: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("IntelliJIdea") || n.starts_with("IdeaIC"))
                })
                .collect();
            idea_dirs.sort_by(|a, b| b.cmp(a));
            for dir in idea_dirs {
                let xml_path = dir.join("options/javaeeAppServers.xml");
                let Ok(xml) = fs::read_to_string(&xml_path) else { continue };
                for srv in parse_idea_app_servers(&xml, home) {
                    let Ok(canon) = dunce::canonicalize(&srv.home) else { continue };
                    if !seen.insert(canon.clone()) {
                        continue;
                    }
                    if let Ok(info) = validate_home(&canon) {
                        let base = srv
                            .base
                            .and_then(|b| dunce::canonicalize(b).ok())
                            .filter(|b| b != &canon)
                            .map(|b| b.to_string_lossy().into_owned());
                        let libraries = if srv.libraries.is_empty() { info.libraries } else { srv.libraries };
                        found.push(TomcatInstallation {
                            path: canon.to_string_lossy().into_owned(),
                            version: info.version,
                            libraries,
                            name: Some(srv.name).filter(|s| !s.trim().is_empty()),
                            base,
                            tomee: info.tomee,
                        });
                    }
                }
            }
        }
    }

    let mut candidates = Vec::new();
    for var in ["CATALINA_HOME", "TOMCAT_HOME"] {
        if let Some(val) = std::env::var_os(var).filter(|v| !v.is_empty()) {
            candidates.push(PathBuf::from(val));
        }
    }
    for brew_opt in ["/opt/homebrew/opt", "/usr/local/opt"] {
        let opt = Path::new(brew_opt);
        if let Ok(entries) = fs::read_dir(opt) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                if name.to_string_lossy().starts_with("tomcat") {
                    candidates.push(entry.path().join("libexec"));
                    candidates.push(entry.path());
                }
            }
        }
    }
    let mut roots = vec![
        PathBuf::from("/Library"),
        PathBuf::from("/opt"),
        PathBuf::from("/usr/share"),
        PathBuf::from("/usr/local"),
        PathBuf::from("C:/Program Files/Apache Software Foundation"),
        PathBuf::from("C:/"),
    ];
    if let Some(ref home) = user_home {
        roots.push(home.join("Documents/tomcat"));
        roots.push(home.join("Documents"));
        roots.push(home.join("Downloads"));
        roots.push(home.join("Library"));
        roots.push(home.clone());
    }
    for root in roots {
        let Ok(entries) = fs::read_dir(&root) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name.starts_with("tomcat") || name.starts_with("apache-tomcat") || name.starts_with("apache-tomee") {
                candidates.push(entry.path());
                candidates.push(entry.path().join("libexec"));
            }
        }
    }
    for candidate in candidates {
        let Ok(canon) = dunce::canonicalize(&candidate) else { continue };
        if !seen.insert(canon.clone()) {
            continue;
        }
        if let Ok(info) = validate_home(&canon) {
            found.push(TomcatInstallation {
                path: canon.to_string_lossy().into_owned(),
                version: info.version,
                libraries: info.libraries,
                name: None,
                base: None,
                tomee: info.tomee,
            });
        }
    }
    found
}

pub fn base_dir(cache: &Path, id: &str) -> PathBuf {
    // Stable and collision-free for configuration IDs, including Windows path characters.
    let key: String = id.as_bytes().iter().map(|b| format!("{b:02x}")).collect();
    cache.join("tomcat").join(key)
}

/// Resolve existing ancestors before comparing paths, including aliases of a not-yet-created base.
fn canonical_path(path: &Path) -> IdeResult<PathBuf> {
    let mut resolved = PathBuf::new();
    for component in std::path::absolute(path)?.components() {
        match component {
            std::path::Component::Prefix(_) => {
                resolved.push(component);
                continue;
            }
            std::path::Component::ParentDir => {
                resolved.pop();
            }
            std::path::Component::CurDir => {}
            _ => resolved.push(component),
        }
        match dunce::canonicalize(&resolved) {
            Ok(path) => resolved = path,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && fs::symlink_metadata(&resolved).is_err() => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(resolved)
}

pub(super) fn source_base_dir(root: &Path, config: &RunConfig) -> IdeResult<PathBuf> {
    let source = config
        .extras
        .params
        .get("tomcatBase")
        .filter(|s| !s.trim().is_empty())
        .or_else(|| config.extras.params.get("tomcatHome"))
        .ok_or_else(|| invalid("Choose a Tomcat installation directory"))?;
    canonical_path(&root.join(source.trim()))
}

/// All launch, build and update writes use this IDE-owned directory, never an installation source.
pub fn effective_base_dir(root: &Path, cache: &Path, config: &RunConfig) -> IdeResult<PathBuf> {
    let base = canonical_path(&base_dir(cache, &config.id))?;
    let home =
        config.extras.params.get("tomcatHome").ok_or_else(|| invalid("Choose a Tomcat installation directory"))?;
    for source in [canonical_path(&root.join(home.trim()))?, source_base_dir(root, config)?] {
        if base.starts_with(&source) || source.starts_with(&base) {
            return Err(invalid("IDE-managed Tomcat runtime directory must not overlap Tomcat home or base directory"));
        }
    }
    Ok(base)
}
