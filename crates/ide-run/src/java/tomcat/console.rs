//! Logs and deployments of a running Tomcat.

use super::{TomcatDeploymentInfo, TomcatLogChunk, effective_context, invalid};
use crate::RunConfig;
use crate::java::tomcat::artifact::{deployment, deployment_configs, recorded_artifact, state_dir};
use crate::java::tomcat::context::{context_name, deployed_context_xml_with_descriptor};
use crate::java::tomcat::installation::effective_base_dir;
use ide_core::IdeResult;
use ide_core::atomic_file::write_atomic_unsynced;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const MAX_LOG_READ_BYTES: u64 = 256 * 1024;

fn matches_log_file(log_kind: &str, file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    match log_kind {
        "catalina" => {
            lower == "catalina.log"
                || lower == "catalina.out"
                || (lower.starts_with("catalina.") && lower.ends_with(".log"))
        }
        "localhost" => lower == "localhost.log" || (lower.starts_with("localhost.") && lower.ends_with(".log")),
        _ => false,
    }
}

pub fn read_log(
    root: &Path,
    cache: &Path,
    config: &RunConfig,
    log_kind: &str,
    current_file: Option<&str>,
    offset: u64,
) -> IdeResult<TomcatLogChunk> {
    if !matches!(log_kind, "catalina" | "localhost") {
        return Err(invalid("Unknown Tomcat log type"));
    }
    let logs_dir = effective_base_dir(root, cache, config)?.join("logs");
    if !logs_dir.is_dir() {
        return Ok(TomcatLogChunk { file: None, text: String::new(), next_offset: 0, reset: false });
    }
    let mut candidates: Vec<(std::time::SystemTime, String, PathBuf)> = Vec::new();
    for entry in fs::read_dir(&logs_dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !matches_log_file(log_kind, name) {
            continue;
        }
        let modified = entry.metadata().and_then(|m| m.modified()).unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        candidates.push((modified, name.to_owned(), path));
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    let Some((_, _, path)) = candidates.into_iter().next() else {
        return Ok(TomcatLogChunk { file: None, text: String::new(), next_offset: 0, reset: false });
    };
    let file_str = path.to_string_lossy().into_owned();
    let mut file = fs::File::open(&path)?;
    let file_len = file.metadata()?.len();
    let reset = current_file != Some(file_str.as_str()) || offset > file_len;
    let start = if reset { file_len.saturating_sub(MAX_LOG_READ_BYTES) } else { offset };
    file.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    file.take(MAX_LOG_READ_BYTES).read_to_end(&mut buf)?;
    let next_offset = start + buf.len() as u64;
    Ok(TomcatLogChunk { file: Some(file_str), text: String::from_utf8_lossy(&buf).into_owned(), next_offset, reset })
}

fn resolve_deployment_info(root: &Path, base: &Path, d: &RunConfig, index: usize) -> IdeResult<TomcatDeploymentInfo> {
    let p = &d.extras.params;
    let deployment_kind = p.get("deployment").map(String::as_str).unwrap_or("artifact").to_owned();
    let state = state_dir(base, d);
    let doc_hint = if deployment_kind == "artifact" {
        recorded_artifact(&state, d)
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| state.join("deployment"))
    } else {
        p.get("deploymentPath")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| root.join(s))
            .unwrap_or_else(|| state.join("deployment"))
    };
    let name = p
        .get("artifactName")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| doc_hint.file_name().and_then(|n| n.to_str()).filter(|s| !s.is_empty()).map(ToOwned::to_owned))
        .or_else(|| p.get("artifact").map(|s| s.trim()).filter(|s| !s.is_empty()).map(ToOwned::to_owned))
        .unwrap_or_else(|| d.name.clone());
    let mut context_path = effective_context(d, &doc_hint);
    if context_path.is_empty() {
        context_path = "/".into();
    }
    let descriptor_name = context_name(&context_path)?;
    Ok(TomcatDeploymentInfo {
        index: u32::try_from(index).unwrap_or(u32::MAX),
        name,
        deployment: deployment_kind,
        context_path,
        descriptor_name,
    })
}

/// Describes configured deployments. Runtime state comes from the server process.
pub fn deployment_info(root: &Path, cache: &Path, config: &RunConfig) -> IdeResult<Vec<TomcatDeploymentInfo>> {
    let base = effective_base_dir(root, cache, config)?;
    deployment_configs(config)?.iter().enumerate().map(|(i, d)| resolve_deployment_info(root, &base, d, i)).collect()
}

pub fn deployment_action(
    root: &Path,
    cache: &Path,
    config: &RunConfig,
    deployment_index: u32,
    action: &str,
) -> IdeResult<TomcatDeploymentInfo> {
    if !matches!(action, "deploy" | "redeploy" | "undeploy") {
        return Err(invalid("Unknown Tomcat deployment operation"));
    }
    let base = effective_base_dir(root, cache, config)?;
    let deployments = deployment_configs(config)?;
    let idx = deployment_index as usize;
    let d = deployments.get(idx).ok_or_else(|| invalid("Unknown Tomcat deployment index"))?;
    let contexts = base.join("conf/Catalina/localhost");
    if action == "undeploy" {
        let info = resolve_deployment_info(root, &base, d, idx)?;
        let file = contexts.join(format!("{}.xml", info.descriptor_name));
        if let Err(error) = fs::remove_file(file)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            return Err(error.into());
        }
        return Ok(info);
    }
    let doc = deployment(root, &state_dir(&base, d), d, false)?;
    let context_path = effective_context(d, &doc);
    let descriptor_name = context_name(&context_path)?;
    let debug = config.extras.params.get("tomcatDebug").is_some_and(|v| v == "true");
    let custom_descriptor =
        d.extras.params.get("contextDescriptor").map(|s| s.trim()).filter(|s| !s.is_empty()).map(|s| root.join(s));
    let xml = deployed_context_xml_with_descriptor(&doc, custom_descriptor.as_deref(), !debug)?;
    fs::create_dir_all(&contexts)?;
    // The running Tomcat watches this folder and deploys what it reads.
    write_atomic_unsynced(&contexts.join(format!("{descriptor_name}.xml")), xml.as_ref())?;
    resolve_deployment_info(root, &base, d, idx)
}
