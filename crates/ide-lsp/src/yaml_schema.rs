//! The JSON Schemas yaml-language-server validates a document with, and every schema it knows,
//! through its `yaml/get/jsonSchema` and `yaml/get/all/jsonSchemas` requests (the status bar's
//! schema widget).

use crate::{DEFAULT_TIMEOUT, LspManager, compose::SERVER};
use ide_core::{DocId, IdeResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The schema yaml-language-server maps to a file to validate it with nothing ("No JSON Schema").
pub const NO_SCHEMA_URL: &str = "vscode://schemas/empty";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct YamlSchema {
    pub uri: String,
    pub name: Option<String>,
    pub description: Option<String>,
    /// In the list of every schema: whether the document is validated with it.
    pub used_for_current_file: bool,
}

impl YamlSchema {
    /// Its name, or the last segment of its URI.
    pub fn label(&self) -> String {
        match self.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            Some(name) => name.to_owned(),
            None => {
                let uri = self.uri.trim_end_matches('/');
                uri.rsplit('/').next().unwrap_or(uri).to_owned()
            }
        }
    }
}

impl LspManager {
    /// The schemas of the document (`all`: every schema the server knows, the document's first);
    /// `None` when yaml-language-server does not serve the document or is not running.
    pub async fn yaml_schemas(&self, doc: DocId, all: bool) -> IdeResult<Option<Vec<YamlSchema>>> {
        let snap = self.snapshot(doc)?;
        let yaml: Vec<_> = snap.servers.iter().filter(|s| s.name == SERVER).cloned().collect();
        let Some(t) = self.ready_targets(&yaml, |_| true).await.into_iter().next() else { return Ok(None) };
        let method = if all { "yaml/get/all/jsonSchemas" } else { "yaml/get/jsonSchema" };
        let found: Value = self.call(&t, method, snap.uri.as_str(), None, DEFAULT_TIMEOUT).await?;
        Ok(Some(serde_json::from_value::<Vec<YamlSchema>>(found).unwrap_or_default()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schemas_read_the_servers_answer_and_are_labelled() {
        let answer = serde_json::json!([
            { "uri": "https://json.schemastore.org/github-workflow.json", "name": "GitHub Workflow", "usedForCurrentFile": true, "fromStore": true },
            { "uri": "file:///w/charts/web/values.schema.json", "fromStore": false, "usedForCurrentFile": false },
        ]);
        let schemas: Vec<YamlSchema> = serde_json::from_value(answer).unwrap();
        assert_eq!(schemas[0].label(), "GitHub Workflow");
        assert!(schemas[0].used_for_current_file);
        assert_eq!(schemas[1].label(), "values.schema.json");
    }
}
