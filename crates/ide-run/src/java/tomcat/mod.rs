//! Isolated local Tomcat installations and deployments. Never writes to CATALINA_HOME.

mod artifact;
mod console;
mod context;
mod installation;
mod runtime;
mod server_xml;
#[cfg(test)]
mod tests;

use crate::RunConfig;
pub use artifact::{
    artifact_is_current, deployment, deployment_configs, explode, state_dir, sync_outputs, web_sources,
};
pub use console::{deployment_action, deployment_info, read_log};
pub use context::{context_name, context_xml, deployed_context_xml, deployed_context_xml_with_descriptor};
use ide_core::IdeError;
pub use installation::{
    IdeaTomcatServer, base_dir, detect_installations, discover_tomcat_libraries, effective_base_dir, is_tomee,
    parse_idea_app_servers, read_server_xml_ports, validate_home,
};
pub use runtime::{prepare, update};
use serde::{Deserialize, Serialize};
pub use server_xml::{
    TomcatPorts, free_port, patch_catalina_properties, patch_server_xml, patch_server_xml_with_ports,
};
use specta::Type;
use std::path::Path;

fn invalid(e: impl std::fmt::Display) -> IdeError {
    IdeError::invalid(e.to_string())
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TomcatHome {
    pub version: String,
    #[serde(default)]
    pub libraries: Vec<String>,
    #[serde(default)]
    pub tomee: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub http_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub https_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub ajp_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub shutdown_port: Option<u16>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TomcatLogChunk {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub file: Option<String>,
    pub text: String,
    pub next_offset: u64,
    pub reset: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TomcatDeploymentInfo {
    pub index: u32,
    pub name: String,
    pub deployment: String,
    pub context_path: String,
    pub descriptor_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TomcatInstallation {
    pub path: String,
    pub version: String,
    #[serde(default)]
    pub libraries: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub base: Option<String>,
    #[serde(default)]
    pub tomee: bool,
}

fn escape(text: &str) -> String {
    quick_xml::escape::escape(text).into_owned()
}

pub fn effective_context(config: &RunConfig, doc: &Path) -> String {
    config.extras.params.get("contextPath").filter(|s| !s.is_empty()).cloned().unwrap_or_else(|| {
        let name = config
            .extras
            .params
            .get("artifactName")
            .cloned()
            .unwrap_or_else(|| doc.file_stem().unwrap_or_default().to_string_lossy().into_owned());
        if name == "ROOT" { "/".into() } else { format!("/{name}") }
    })
}

/// Platform-neutral plan; Windows uses the process manager's raw cmd quoting for batch scripts.
pub fn script_command(home: &Path, windows: bool, verb: &str) -> (String, Vec<String>) {
    if windows {
        (format!("\"{}\" {verb}", home.join("bin/catalina.bat").display()), vec![])
    } else {
        ("sh".into(), vec![home.join("bin/catalina.sh").to_string_lossy().into_owned(), verb.into()])
    }
}

/// The memory view finds the debuggee through its attach socket, and has no Windows support;
/// a user's own choice about the attach mechanism wins.
fn wants_attach_listener(opts: &str, windows: bool) -> bool {
    !windows && !opts.contains("StartAttachListener") && !opts.contains("DisableAttachMechanism")
}
