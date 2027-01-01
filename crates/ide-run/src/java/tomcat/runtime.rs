//! The private Tomcat folder of a run.

use super::{effective_context, invalid, script_command, wants_attach_listener};
use crate::RunConfig;
use crate::java::tomcat::artifact::{ARTIFACT_RECORDS, copy_tree, deployment, deployment_configs, state_dir};
use crate::java::tomcat::context::{context_name, deployed_context_xml_with_descriptor, descriptor_context_path};
use crate::java::tomcat::installation::{effective_base_dir, source_base_dir, validate_home};
use crate::java::tomcat::server_xml::{
    InlineContexts, TomcatPorts, free_port, parse_optional_port, patch_catalina_properties,
    patch_server_xml_with_ports, strip_inline_contexts,
};
use ide_core::IdeResult;
use std::fs;
use std::path::Path;

pub fn prepare(root: &Path, cache: &Path, config: &mut RunConfig) -> IdeResult<()> {
    // Batch scripts and their environment variables require ordinary Windows paths.
    let home = dunce::canonicalize(root.join(
        config.extras.params.get("tomcatHome").ok_or_else(|| invalid("Choose a Tomcat installation directory"))?,
    ))?;
    validate_home(&home)?;
    let base = effective_base_dir(root, cache, config)?;
    let source = source_base_dir(root, config)?;
    let port: u16 =
        config.extras.params.get("httpPort").map(String::as_str).unwrap_or("8080").parse().map_err(invalid)?;
    if port == 0 {
        return Err(invalid("HTTP port must be between 1 and 65535"));
    }
    let https = parse_optional_port(&config.extras.params, "httpsPort", "HTTPS port")?;
    let ajp = parse_optional_port(&config.extras.params, "ajpPort", "AJP port")?;
    let shutdown =
        parse_optional_port(&config.extras.params, "shutdownPort", "Shutdown port")?.map_or_else(free_port, Ok)?;
    let jmx = parse_optional_port(&config.extras.params, "jmxPort", "JMX port")?.map_or_else(free_port, Ok)?;
    let secret = format!(
        "OPENIDEA_{}_{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(invalid)?.as_nanos()
    );
    let server = patch_server_xml_with_ports(
        &fs::read_to_string(source.join("conf/server.xml"))?,
        TomcatPorts { http: port, https, ajp, shutdown },
        &secret,
    )?;
    // Build runs before prepare; retain each deployment's archive identity while recreating the runtime.
    let deployments = deployment_configs(config)?;
    let metadata: Vec<_> = deployments
        .iter()
        .map(|d| state_dir(&base, d))
        .flat_map(|dir| ARTIFACT_RECORDS.map(|name| dir.join(name)))
        .filter_map(|path| {
            let bytes = fs::read(&path).ok()?;
            let modified = fs::metadata(&path).and_then(|m| m.modified()).ok();
            Some((path, bytes, modified))
        })
        .collect();
    if base.exists() {
        fs::remove_dir_all(&base)?;
    }
    fs::create_dir_all(&base)?;
    for (path, bytes, modified) in metadata {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(&path, bytes)?;
        // Recreating the runtime must not move Maven's pre-package probe past the WAR.
        if path.ends_with("artifact-project.txt")
            && let Some(time) = modified
        {
            fs::OpenOptions::new().write(true).open(path)?.set_modified(time)?;
        }
    }
    copy_tree(&source.join("conf"), &base.join("conf"))?;
    let deploy_apps = config.extras.params.get("deployTomcatApps").is_some_and(|v| v == "true");
    let hosts = base.join("conf/Catalina");
    if !deploy_apps && hosts.is_dir() {
        for host in fs::read_dir(hosts)? {
            let host = host?;
            if host.file_type()?.is_dir() {
                for descriptor in fs::read_dir(host.path())? {
                    let path = descriptor?.path();
                    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("xml")) {
                        fs::remove_file(path)?;
                    }
                }
            }
        }
    }
    for dir in ["logs", "temp", "work", "webapps", "conf/Catalina/localhost"] {
        fs::create_dir_all(base.join(dir))?;
    }
    if deploy_apps && source.join("webapps").is_dir() {
        copy_tree(&source.join("webapps"), &base.join("webapps"))?;
    }
    let contexts = base.join("conf/Catalina/localhost");
    let debug = config.extras.params.get("tomcatDebug").is_some_and(|v| v == "true");
    let mut deployed = std::collections::HashSet::new();
    for d in &deployments {
        let doc = deployment(root, &state_dir(&base, d), d, false)?;
        let path = effective_context(d, &doc);
        let context = context_name(&path)?;
        if !deployed.insert(context.clone()) {
            return Err(invalid(format!("Two deployments use the application context {path}")));
        }
        let custom_descriptor =
            d.extras.params.get("contextDescriptor").map(|s| s.trim()).filter(|s| !s.is_empty()).map(|s| root.join(s));
        let context_xml_content = deployed_context_xml_with_descriptor(&doc, custom_descriptor.as_deref(), !debug)?;
        fs::write(contexts.join(format!("{context}.xml")), context_xml_content)?;
    }
    let deployed_paths = deployed.iter().map(|name| descriptor_context_path(name)).collect();
    let inline_contexts =
        if deploy_apps { InlineContexts::StripConflicting(&deployed_paths) } else { InlineContexts::StripAll };
    let server = strip_inline_contexts(&server, inline_contexts)?;
    fs::write(base.join("conf/server.xml"), server)?;
    if let Some(jre) = config.extras.params.get("jre").filter(|s| !s.trim().is_empty()) {
        let jre = dunce::canonicalize(root.join(jre))?;
        config.env.insert("JAVA_HOME".into(), jre.to_string_lossy().into_owned());
        config.env.insert("JRE_HOME".into(), jre.to_string_lossy().into_owned());
    } else if let Some(java) = config.env.get("JAVA_HOME").cloned() {
        config.env.insert("JRE_HOME".into(), java);
    }
    let vm = config.extras.params.get("vmOptions").cloned().unwrap_or_default();
    let mut opts = config.env.get("CATALINA_OPTS").cloned().unwrap_or_default();
    opts.push_str(&format!(" {vm} -Dcom.sun.management.jmxremote.port={jmx} -Dcom.sun.management.jmxremote.rmi.port={jmx} -Dcom.sun.management.jmxremote.host=127.0.0.1 -Djava.rmi.server.hostname=127.0.0.1 -Dcom.sun.management.jmxremote.authenticate=false -Dcom.sun.management.jmxremote.ssl=false"));
    if debug {
        if wants_attach_listener(&opts, cfg!(windows)) {
            opts.push_str(" -XX:+StartAttachListener");
        }
        let jdwp_port = parse_optional_port(&config.extras.params, "debugPort", "Debug port")?.unwrap_or(0);
        opts.push_str(&format!(" -agentlib:jdwp=transport=dt_socket,server=y,suspend=n,address=127.0.0.1:{jdwp_port}"));
    }
    config.env.insert("CATALINA_OPTS".into(), opts);
    if let Some(libs) = config.extras.params.get("tomcatLibraries").map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let sep = if cfg!(windows) { ";" } else { ":" };
        let lib_items: Vec<String> = libs.split(';').map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect();
        let joined = lib_items.join(sep);
        if !joined.is_empty() {
            config.env.insert("CLASSPATH".into(), joined);
        }
        let home_lib = home.join("lib");
        let extra_jars: Vec<String> = lib_items.into_iter().filter(|j| !Path::new(j).starts_with(&home_lib)).collect();
        let cat_props_path = base.join("conf/catalina.properties");
        if !extra_jars.is_empty()
            && let Ok(props) = fs::read_to_string(&cat_props_path)
        {
            fs::write(&cat_props_path, patch_catalina_properties(&props, &extra_jars))?;
        }
    }
    if config.extras.params.get("passEnvVars").map(String::as_str) != Some("false") {
        let env_key = if debug { "startupEnvDebug" } else { "startupEnvRun" };
        if let Some(raw_env) = config.extras.params.get(env_key).or_else(|| config.extras.params.get("startupEnv")) {
            for pair in raw_env.split('\n').map(str::trim).filter(|s| !s.is_empty()) {
                if let Some((k, v)) = pair.split_once('=') {
                    let k = k.trim();
                    if !k.is_empty() {
                        config.env.insert(k.to_owned(), v.to_owned());
                    }
                }
            }
        }
    }
    config.env.insert("CATALINA_HOME".into(), home.to_string_lossy().into_owned());
    config.env.insert("CATALINA_BASE".into(), base.to_string_lossy().into_owned());
    let use_custom_start = config.extras.params.get("useDefaultStartup").map(String::as_str) == Some("false");
    if use_custom_start
        && let Some(custom_start) =
            config.extras.params.get("startupScript").map(|s| s.trim()).filter(|s| !s.is_empty())
    {
        let script = root.join(custom_start);
        if cfg!(windows) {
            config.command = format!("\"{}\"", script.display());
            config.args = vec![];
        } else {
            config.command = "sh".into();
            config.args = vec![script.to_string_lossy().into_owned()];
        }
    } else {
        (config.command, config.args) = script_command(&home, cfg!(windows), "run");
    }
    let use_custom_stop = config.extras.params.get("useDefaultShutdown").map(String::as_str) == Some("false");
    config.extras.stop_command = Some(
        if use_custom_stop
            && let Some(custom_stop) =
                config.extras.params.get("shutdownScript").map(|s| s.trim()).filter(|s| !s.is_empty())
        {
            let script = root.join(custom_stop);
            if cfg!(windows) {
                format!("\"{}\"", script.display())
            } else {
                format!("sh '{}'", script.to_string_lossy().replace('\'', "'\\''"))
            }
        } else if cfg!(windows) {
            script_command(&home, true, "stop").0
        } else {
            format!("sh '{}' stop", home.join("bin/catalina.sh").to_string_lossy().replace('\'', "'\\''"))
        },
    );
    config.extras.emulate_terminal = false;
    Ok(())
}

pub fn update(root: &Path, cache: &Path, config: &RunConfig, mode: &str) -> IdeResult<()> {
    if !matches!(mode, "resources" | "classes" | "redeploy" | "reloadSynced") {
        return Err(invalid("Unknown Tomcat update operation"));
    }
    let base = effective_base_dir(root, cache, config)?;
    for d in deployment_configs(config)? {
        let state = state_dir(&base, &d);
        let doc = if mode == "reloadSynced" {
            // HotSwap declined a structural change. Re-exploding the older WAR would undo the sync.
            let dest = state.join("deployment");
            if !state.join("synced-files.json").is_file() || !dest.join("WEB-INF").is_dir() {
                return Err(invalid("No synced Tomcat deployment to reload"));
            }
            dest
        } else {
            deployment(root, &state, &d, mode == "resources")?
        };
        let context = context_name(&effective_context(&d, &doc))?;
        let file = base.join("conf/Catalina/localhost").join(format!("{context}.xml"));
        if !file.is_file() {
            return Err(invalid("Start this Tomcat configuration before updating it"));
        }
        if matches!(mode, "redeploy" | "reloadSynced") {
            let content = fs::read(&file)?;
            fs::write(file, content)?;
        }
    }
    Ok(())
}
