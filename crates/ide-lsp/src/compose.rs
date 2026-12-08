//! Docker Compose, Kubernetes and OpenAPI content detection and `yaml-language-server` schema
//! association for open YAML documents whose filename does not already map them
//! (`*compose*.y(a)ml`, `openapi.yaml`), and Helm values files with their chart's schema.

use ide_language::{COMPOSE_SCHEMA_URL, LanguageServerConfig};
use serde_json::{Value, json};
use std::borrow::Cow;
use std::path::{Path, PathBuf};

pub const SERVER: &str = "yaml-language-server";

const TOP_SECTIONS: &[&str] = &["version", "name", "networks", "volumes", "configs", "secrets", "include"];

const SERVICE_KEYS: &[&str] = &[
    "image",
    "build",
    "container_name",
    "hostname",
    "domainname",
    "ports",
    "expose",
    "environment",
    "env_file",
    "volumes",
    "volumes_from",
    "networks",
    "network_mode",
    "depends_on",
    "command",
    "entrypoint",
    "restart",
    "pull_policy",
    "healthcheck",
    "deploy",
    "develop",
    "labels",
    "annotations",
    "platform",
    "profiles",
    "user",
    "working_dir",
    "privileged",
    "read_only",
    "stdin_open",
    "tty",
    "init",
    "cap_add",
    "cap_drop",
    "cgroup",
    "cgroup_parent",
    "configs",
    "secrets",
    "cpus",
    "cpu_count",
    "cpu_percent",
    "cpu_shares",
    "cpu_period",
    "cpu_quota",
    "cpuset",
    "devices",
    "dns",
    "dns_opt",
    "dns_search",
    "extends",
    "external_links",
    "extra_hosts",
    "group_add",
    "ipc",
    "isolation",
    "links",
    "logging",
    "mac_address",
    "mem_limit",
    "mem_reservation",
    "oom_kill_disable",
    "oom_score_adj",
    "pid",
    "pids_limit",
    "post_start",
    "pre_stop",
    "runtime",
    "scale",
    "security_opt",
    "shm_size",
    "stop_grace_period",
    "stop_signal",
    "storage_opt",
    "sysctls",
    "tmpfs",
    "ulimits",
    "userns_mode",
    "uts",
];

fn parse_key(trimmed: &str) -> Option<&str> {
    let colon = trimmed.find(':')?;
    let after = &trimmed[colon + 1..];
    if !after.is_empty() && !after.starts_with(char::is_whitespace) {
        return None;
    }
    let key = trimmed[..colon].trim_end();
    let key = key
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| key.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or(key);
    (!key.is_empty() && key.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')))
        .then_some(key)
}

/// Whether `path`'s filename already matches the Compose schema globs in `languages/yaml.toml`.
pub fn is_named_compose_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return false };
    let Some(stem) = name.strip_suffix(".yaml").or_else(|| name.strip_suffix(".yml")) else {
        return false;
    };
    // `<head>` or `<head>.*`, where `<head>` is `compose`, `docker-compose`, `*-compose` or `*.compose`.
    let is_head = |head: &str| {
        head == "compose"
            || head == "docker-compose"
            || head.strip_suffix("-compose").is_some_and(|p| !p.is_empty())
            || head.strip_suffix(".compose").is_some_and(|p| !p.is_empty())
    };
    is_head(stem) || stem.match_indices('.').any(|(i, _)| i + 1 < stem.len() && is_head(&stem[..i]))
}

/// Whether `text` looks like a Docker Compose YAML configuration.
pub fn is_compose_content(text: &str) -> bool {
    let mut has_services = false;
    let mut has_compose_top = false;
    let mut has_api_version = false;
    let mut has_kind = false;
    let mut has_on = false;
    let mut has_jobs = false;
    let mut in_services = false;
    let mut service_indent = None;
    let mut prop_indent = None;
    let mut has_service_prop = false;

    for raw in text.lines().take(600) {
        let line = raw.trim_end_matches('\r');
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let lead = line.len() - trimmed.len();
        if lead == 0 {
            in_services = false;
            if let Some(key) = parse_key(trimmed) {
                if matches!(key, "openapi" | "swagger" | "AWSTemplateFormatVersion") {
                    return false;
                }
                has_api_version |= key == "apiVersion";
                has_kind |= key == "kind";
                has_on |= key == "on";
                has_jobs |= key == "jobs";
                if (has_api_version && has_kind) || (has_on && has_jobs) {
                    return false;
                }
                if key == "services" {
                    has_services = true;
                    in_services = true;
                    service_indent = None;
                    prop_indent = None;
                } else if TOP_SECTIONS.contains(&key) || key.starts_with("x-") {
                    has_compose_top = true;
                }
            }
            continue;
        }
        if in_services && !has_service_prop {
            let svc_indent = *service_indent.get_or_insert(lead);
            if lead == svc_indent {
                prop_indent = None;
            } else if lead > svc_indent {
                let p_indent = *prop_indent.get_or_insert(lead);
                if lead == p_indent
                    && let Some(prop) = parse_key(trimmed)
                    && (SERVICE_KEYS.contains(&prop) || prop.starts_with("x-"))
                {
                    has_service_prop = true;
                }
            }
        }
    }
    has_services && (has_compose_top || has_service_prop)
}

/// `yaml-language-server`'s `yaml.schemas` key for its built-in Kubernetes schema.
pub const KUBERNETES: &str = "kubernetes";

/// Kinds whose files SchemaStore maps by name and the Kubernetes schema does not describe.
const NOT_KUBERNETES_KINDS: &[&str] = &["Kustomization", "Component"];

/// Whether a document of `text` has `apiVersion` and `kind` at its top level, as every
/// Kubernetes object (and custom resource) does. Documents are split at `---`.
pub fn is_kubernetes_content(text: &str) -> bool {
    let (mut api_version, mut kind) = (false, None::<String>);
    for raw in text.lines().take(2000) {
        let line = raw.trim_end_matches('\r');
        if line.starts_with("---") || line.starts_with("...") {
            if api_version && kind.as_deref().is_some_and(|k| !NOT_KUBERNETES_KINDS.contains(&k)) {
                return true;
            }
            (api_version, kind) = (false, None);
            continue;
        }
        if line.starts_with([' ', '\t', '#']) {
            continue;
        }
        let Some(key) = parse_key(line) else { continue };
        match key {
            "openapi" | "swagger" | "AWSTemplateFormatVersion" | "services" | "jobs" => return false,
            "apiVersion" => api_version = true,
            "kind" => {
                let value = line[line.find(':').unwrap_or(0) + 1..].split('#').next().unwrap_or("").trim();
                kind = Some(value.trim_matches(['"', '\'']).to_owned());
            }
            _ => {}
        }
    }
    api_version && kind.as_deref().is_some_and(|k| !k.is_empty() && !NOT_KUBERNETES_KINDS.contains(&k))
}

/// SchemaStore's OpenAPI 3.x schema (3.0, 3.1 and 3.2 by the `openapi` version).
pub const OPENAPI_SCHEMA_URL: &str = "https://www.schemastore.org/openapi-3.X.json";
/// The Swagger 2.0 schema SchemaStore's catalog maps to `swagger.json`.
pub const SWAGGER_SCHEMA_URL: &str = "https://spec.openapis.org/oas/2.0/schema/2017-08-27";

/// The OpenAPI or Swagger schema of a spec, by its top-level `openapi: 3.x` or
/// `swagger: "2.0"`; none for one SchemaStore maps by name (`openapi.yaml`, `*.openapi.yml`).
fn openapi_schema(path: &Path, text: &str) -> Option<&'static str> {
    let name = path.file_name()?.to_string_lossy().to_ascii_lowercase();
    let named = ["openapi.yaml", "openapi.yml"].contains(&name.as_str())
        || name.ends_with(".openapi.yaml")
        || name.ends_with(".openapi.yml");
    let mut started = false;
    // The first document only, and only its head: a spec says what it is at the top.
    for line in text.lines().take(2000) {
        if line.trim_end() == "---" {
            if started {
                break;
            }
            continue;
        }
        started |= !line.trim().is_empty() && !line.starts_with('#');
        let value = |key: &str| {
            let rest = line.strip_prefix(key)?.strip_prefix(':')?;
            let rest = rest.split(" #").next().unwrap_or_default().trim();
            Some(rest.trim_matches(['"', '\'']).to_owned())
        };
        if let Some(version) = value("openapi") {
            return (version.starts_with("3.") && !named).then_some(OPENAPI_SCHEMA_URL);
        }
        if let Some(version) = value("swagger") {
            return (version == "2.0").then_some(SWAGGER_SCHEMA_URL);
        }
    }
    None
}

/// The chart's `values.schema.json` for a Helm values file (`values*.yaml`: `values.yaml`,
/// `values-prod.yaml`, `values.prod.yaml`, `values_prod.yaml`) next to one, as a `file://` URI.
pub fn helm_values_schema(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    let stem = name.strip_suffix(".yaml").or_else(|| name.strip_suffix(".yml"))?;
    if !stem.strip_prefix("values").is_some_and(|rest| rest.is_empty() || rest.starts_with(['-', '.', '_'])) {
        return None;
    }
    if stem == "values.schema" {
        return None;
    }
    let schema = path.parent()?.join("values.schema.json");
    schema.is_file().then(|| crate::uri::path_to_uri_string(&schema))
}

/// The `yaml.schemas` key a YAML document is associated with by its content or its chart, when
/// its name does not do that already: the Compose, Kubernetes, OpenAPI or Swagger schema, or a
/// Helm chart's `values.schema.json`.
pub fn detected_schema(path: &Path, text: &str) -> Option<Cow<'static, str>> {
    detected_schema_with(path, helm_values_schema(path).as_deref(), text)
}

/// [`detected_schema`] with the chart schema `helm` found for the file when it was opened: an
/// edit changes only what the content gives, so typing does not look for the chart on disk.
pub fn detected_schema_with(path: &Path, helm: Option<&str>, text: &str) -> Option<Cow<'static, str>> {
    if is_named_compose_file(path) {
        return None;
    }
    if let Some(schema) = helm {
        return Some(Cow::Owned(schema.to_owned()));
    }
    if let Some(spec) = openapi_schema(path, text) {
        return Some(Cow::Borrowed(spec));
    }
    if is_compose_content(text) {
        Some(Cow::Borrowed(COMPOSE_SCHEMA_URL))
    } else if is_kubernetes_content(text) {
        Some(Cow::Borrowed(KUBERNETES))
    } else {
        None
    }
}

/// Appends each open content-detected file to `yaml-language-server`'s `yaml.schemas[schema]`
/// unless excluded there by user settings (`!path`).
pub fn configure_detected_schemas<S: AsRef<str>>(cfg: &mut LanguageServerConfig, files: &[(S, PathBuf)]) {
    if cfg.name != SERVER || files.is_empty() {
        return;
    }
    let mut settings = cfg.settings.take().filter(Value::is_object).unwrap_or_else(|| json!({}));
    let schemas = settings
        .as_object_mut()
        .expect("object")
        .entry("yaml")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .and_then(|yaml| yaml.entry("schemas").or_insert_with(|| json!({})).as_object_mut());
    if let Some(schemas) = schemas {
        // A file settings map to a schema (the status bar's choice) keeps only that one.
        let mapped: std::collections::HashSet<String> = schemas
            .values()
            .flat_map(|v| match v {
                Value::Array(list) => list.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
                Value::String(single) => vec![single.clone()],
                _ => Vec::new(),
            })
            .collect();
        for (schema, path) in files {
            let entry = schemas.entry(schema.as_ref()).or_insert_with(|| json!([]));
            if let Value::String(single) = entry {
                *entry = json!([single.clone()]);
            }
            if let Some(list) = entry.as_array_mut() {
                let p = path.to_string_lossy().replace('\\', "/");
                let negated = format!("!{p}");
                if list.iter().any(|v| v.as_str() == Some(&negated)) || mapped.contains(&p) {
                    continue;
                }
                list.push(Value::String(p));
            }
        }
    }
    cfg.settings = Some(settings);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ide_language::LanguageRegistry;

    fn detected(path: &Path, text: &str) -> Option<&'static str> {
        detected_schema(path, text).map(|schema| &*Box::leak(schema.into_owned().into_boxed_str()))
    }

    #[test]
    fn an_edit_reuses_the_chart_schema_found_at_open() {
        let path = Path::new("/nowhere/chart/values.yaml");
        let found = detected_schema_with(path, Some("file:///nowhere/chart/values.schema.json"), "a: 1\n");
        assert_eq!(found.as_deref(), Some("file:///nowhere/chart/values.schema.json"));
        assert_eq!(detected_schema_with(path, None, "a: 1\n"), None);
        let late = format!("{}openapi: 3.1.0\n", "a: 1\n".repeat(3000));
        assert_eq!(detected_schema_with(Path::new("/r/big.yaml"), None, &late), None, "only the head is read");
    }

    #[test]
    fn helm_values_files_use_their_charts_schema() {
        let dir = tempfile::tempdir().unwrap();
        let chart = dir.path().join("web");
        std::fs::create_dir_all(&chart).unwrap();
        let values = chart.join("values.yaml");
        assert_eq!(detected(&values, "replicaCount: 1\n"), None, "no schema next to it");
        std::fs::write(chart.join("values.schema.json"), "{}").unwrap();
        let uri = crate::uri::path_to_uri_string(&chart.join("values.schema.json"));
        assert!(uri.starts_with("file://"), "{uri}");
        for name in ["values.yaml", "values.yml", "values-prod.yaml", "values.prod.yaml", "values_prod.yml"] {
            assert_eq!(detected(&chart.join(name), "a: 1\n"), Some(uri.as_str()), "{name}");
        }
        for name in ["Chart.yaml", "values.schema.yaml", "my-values.yaml", "valuesx.yaml"] {
            assert_eq!(detected(&chart.join(name), "a: 1\n"), None, "{name}");
        }
    }

    #[test]
    fn openapi_and_swagger_specs_by_their_version_key() {
        let spec = |name: &str, text: &str| detected(Path::new(name), text);
        assert_eq!(spec("/w/petstore.yaml", "openapi: 3.0.3\ninfo: {}\n"), Some(OPENAPI_SCHEMA_URL));
        assert_eq!(spec("/w/api.yml", "# API\nopenapi: \"3.1.0\"\n"), Some(OPENAPI_SCHEMA_URL));
        assert_eq!(spec("/w/legacy.yaml", "---\nswagger: '2.0'\n"), Some(SWAGGER_SCHEMA_URL));
        assert_eq!(spec("/w/two.yaml", "a: 1\n---\nopenapi: 3.0.0\n"), None, "the first document only");
        assert_eq!(spec("/w/openapi.yaml", "openapi: 3.0.3\n"), None, "SchemaStore maps it by name");
        assert_eq!(spec("/w/pets.openapi.yml", "openapi: 3.0.3\n"), None);
        assert_eq!(spec("/w/old.yaml", "openapi: 2.0\n"), None);
        assert_eq!(spec("/w/x.yaml", "info:\n  openapi: 3.0.0\n"), None, "only a top-level key");
    }

    #[test]
    fn detects_compose_content_and_ignores_other_manifests() {
        assert!(is_compose_content("services:\n  db:\n    image: postgres:16\n"));
        assert!(is_compose_content("version: \"3.9\"\nservices:\n  app:\n    foo: bar\n"));
        assert!(!is_compose_content("apiVersion: v1\nkind: Service\nservices:\n  db:\n    image: x\n"));
        assert!(!is_compose_content("on: push\njobs:\n  build:\n    runs-on: ubuntu-latest\n"));
        assert!(is_named_compose_file(Path::new("/work/docker-compose.yml")));
        assert!(is_named_compose_file(Path::new("/work/playground-compose.yaml")));
        assert!(!is_named_compose_file(Path::new("/work/custom-stack.yml")));
        for named in
            ["compose.yaml", "compose.override.yml", "docker-compose.prod.yaml", "a.compose.yml", "x-compose.ci.yml"]
        {
            assert!(is_named_compose_file(Path::new(named)), "{named}");
        }
        for unnamed in ["docker-compose-dev.yml", "compose-prod.yaml", "composer.yml", "decompose.yaml", "-compose.yml"]
        {
            assert!(!is_named_compose_file(Path::new(unnamed)), "{unnamed}");
        }
        assert_eq!(
            detected(Path::new("/work/docker-compose-dev.yml"), "services:\n  db:\n    image: postgres:16\n"),
            Some(COMPOSE_SCHEMA_URL)
        );
        assert_eq!(detected(Path::new("/work/docker-compose.yml"), "services:\n  db:\n    image: postgres:16\n"), None);
        assert_eq!(
            detected(Path::new("/work/custom-stack.yml"), "services:\n  db:\n    image: postgres:16\n"),
            Some(COMPOSE_SCHEMA_URL)
        );
    }

    #[test]
    fn detects_kubernetes_objects_in_any_document() {
        let deployment = "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: web\n";
        assert!(is_kubernetes_content(deployment));
        assert!(is_kubernetes_content(&format!("# app\n---\n{deployment}---\napiVersion: v1\nkind: Service\n")));
        assert!(is_kubernetes_content("kind: \"ConfigMap\" # comment\napiVersion: v1\n"));
        assert!(is_kubernetes_content(
            "apiVersion: kustomize.config.k8s.io/v1beta1\nkind: Kustomization\n---\napiVersion: v1\nkind: Pod\n"
        ));
        assert!(!is_kubernetes_content("apiVersion: kustomize.config.k8s.io/v1beta1\nkind: Kustomization\n"));
        assert!(!is_kubernetes_content("apiVersion: v2\nname: chart\nversion: 0.1.0\n"), "Chart.yaml has no kind");
        assert!(!is_kubernetes_content("metadata:\n  apiVersion: v1\n  kind: Pod\n"), "nested keys are not top level");
        assert!(!is_kubernetes_content("openapi: 3.0.0\napiVersion: v1\nkind: Pod\n"));
        assert_eq!(detected(Path::new("/w/k8s/web.yaml"), deployment), Some(KUBERNETES));
        assert_eq!(
            detected(Path::new("/w/stack.yml"), "services:\n  db:\n    image: postgres:16\n"),
            Some(COMPOSE_SCHEMA_URL)
        );
        assert_eq!(detected(Path::new("/w/compose.yaml"), "services:\n  db:\n    image: x\n"), None);
        assert_eq!(detected(Path::new("/w/config.yaml"), "a: 1\n"), None);
    }

    #[test]
    fn detected_kubernetes_files_join_the_kubernetes_key() {
        let reg = LanguageRegistry::load(None).unwrap();
        let yaml = reg.get(&ide_core::LanguageId::new("yaml")).unwrap();
        let mut cfg = yaml.language_servers[0].clone();
        cfg.settings.as_mut().unwrap()["yaml"]["schemas"][KUBERNETES] = json!("!/w/skip.yaml");
        configure_detected_schemas(
            &mut cfg,
            &[(KUBERNETES, PathBuf::from("/w/web.yaml")), (KUBERNETES, PathBuf::from("/w/skip.yaml"))],
        );
        let schemas = &cfg.settings.as_ref().unwrap()["yaml"]["schemas"];
        assert_eq!(schemas[KUBERNETES], json!(["!/w/skip.yaml", "/w/web.yaml"]));
        assert!(schemas[COMPOSE_SCHEMA_URL].as_array().unwrap().iter().all(|v| v != "/w/web.yaml"));
    }

    #[test]
    fn a_file_mapped_by_settings_is_not_detected_again() {
        let reg = LanguageRegistry::load(None).unwrap();
        let yaml = reg.get(&ide_core::LanguageId::new("yaml")).unwrap();
        let mut cfg = yaml.language_servers[0].clone();
        cfg.settings.as_mut().unwrap()["yaml"]["schemas"]["vscode://schemas/empty"] = json!(["/w/k8s/web.yaml"]);
        configure_detected_schemas(
            &mut cfg,
            &[(KUBERNETES, PathBuf::from("/w/k8s/web.yaml")), (KUBERNETES, PathBuf::from("/w/k8s/api.yaml"))],
        );
        let schemas = &cfg.settings.as_ref().unwrap()["yaml"]["schemas"];
        assert_eq!(schemas[KUBERNETES], json!(["/w/k8s/api.yaml"]));
    }

    #[test]
    fn merges_content_detected_files_into_yaml_schemas_unless_excluded() {
        let reg = LanguageRegistry::load(None).unwrap();
        let yaml = reg.get(&ide_core::LanguageId::new("yaml")).unwrap();
        let mut cfg = yaml.language_servers[0].clone();
        let a = PathBuf::from("/work/custom-stack.yml");
        let b = PathBuf::from("/work/excluded.yml");
        cfg.settings.as_mut().unwrap()["yaml"]["schemas"][COMPOSE_SCHEMA_URL]
            .as_array_mut()
            .unwrap()
            .push(json!("!/work/excluded.yml"));

        configure_detected_schemas(&mut cfg, &[(COMPOSE_SCHEMA_URL, a), (COMPOSE_SCHEMA_URL, b)]);
        let list = cfg.settings.as_ref().unwrap()["yaml"]["schemas"][COMPOSE_SCHEMA_URL]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>();
        assert!(list.contains(&"compose.yml"));
        assert!(list.contains(&"*-compose.yml"));
        assert!(list.contains(&"/work/custom-stack.yml"));
        assert!(!list.contains(&"/work/excluded.yml"));
        assert!(list.contains(&"!/work/excluded.yml"));
    }
}
