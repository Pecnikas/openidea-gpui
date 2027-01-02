//! GraphQL schemas behind an address of the project's configuration: which there are, and loading one.

use crate::Host;
use crate::formats::RemoteSchema;
use ide_command::command;
use ide_core::{DocId, IdeResult, Pos};

/// The addresses that the GraphQL configuration `doc` takes its schema from, each of which can be loaded. Sends nothing.
#[command(trust = trusted)]
pub async fn graphql_remote_schemas(host: &Host, window: &str, doc: DocId) -> IdeResult<Vec<RemoteSchema>> {
    host.require_trust(window)?;
    host.project(window)?.formats.remote_schemas(doc)
}

/// Loads the schema from the address at `at` of the configuration `doc`, also when there is a copy of it already.
/// Sends the headers the configuration has for it, so only when the user asked for it.
#[command(trust = trusted)]
pub async fn graphql_load_schema(host: &Host, window: &str, doc: DocId, at: Pos) -> IdeResult<()> {
    host.require_trust(window)?;
    let project = host.project(window)?;
    project.formats.load_schema(doc, at).await
}

ide_command::domain!(graphql: graphql_remote_schemas, graphql_load_schema);
