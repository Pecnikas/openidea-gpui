//! `database`.

use crate::wit_host::*;

impl bindings::openidea::plugin::database::Host for StoreData {
    fn describe_table(
        &mut self,
        project: Resource<ProjectRes>,
        table: bindings::openidea::plugin::database::TableRef,
    ) -> Fallible<bindings::openidea::plugin::database::TableSchema> {
        if let Err(e) = self.require(Capability::DatabaseSchema) {
            return Ok(Err(e));
        }
        let root = self.table.get(&project)?.root.clone();
        let table = crate::PluginDatabaseTableRef {
            source_id: table.source_id,
            catalog: table.catalog,
            schema: table.schema,
            table: table.table,
        };
        let result =
            self.host.database_table_schema(&root, self.client(), &table, &self.cancel.token(), self.io_timeout());
        if result.is_err() {
            self.grant_io_error_grace();
        }
        use bindings::openidea::plugin::database as db;
        Ok(result
            .map(|s| db::TableSchema {
                comment: s.comment,
                columns: s
                    .columns
                    .into_iter()
                    .map(|c| db::ColumnSchema {
                        name: c.name,
                        data_type: c.data_type,
                        nullable: c.nullable,
                        default_value: c.default_value,
                        primary_key: c.primary_key,
                        comment: c.comment,
                    })
                    .collect(),
                indexes: s
                    .indexes
                    .into_iter()
                    .map(|i| db::IndexSchema { name: i.name, unique: i.unique, columns: i.columns })
                    .collect(),
                foreign_keys: s
                    .foreign_keys
                    .into_iter()
                    .map(|f| db::ForeignKeySchema {
                        columns: f.columns,
                        referenced_schema: f.referenced_schema,
                        referenced_table: f.referenced_table,
                        referenced_columns: f.referenced_columns,
                    })
                    .collect(),
            })
            .map_err(to_wit))
    }
    fn connected_sources(
        &mut self,
        project: Resource<ProjectRes>,
    ) -> Fallible<Vec<bindings::openidea::plugin::database::ConnectedSource>> {
        if let Err(e) = self.require(Capability::DatabaseSchema) {
            return Ok(Err(e));
        }
        let root = self.table.get(&project)?.root.clone();
        let result = self.host.database_connected_sources(&root, self.client());
        if result.is_err() {
            self.grant_io_error_grace();
        }
        use bindings::openidea::plugin::database as db;
        Ok(result
            .map(|sources| {
                sources
                    .into_iter()
                    .map(|s| db::ConnectedSource {
                        source_id: s.source_id,
                        name: s.name,
                        driver: s.driver,
                        database: s.database,
                    })
                    .collect()
            })
            .map_err(to_wit))
    }
    fn list_schemas(&mut self, project: Resource<ProjectRes>, source_id: String) -> Fallible<Vec<String>> {
        if let Err(e) = self.require(Capability::DatabaseSchema) {
            return Ok(Err(e));
        }
        let root = self.table.get(&project)?.root.clone();
        let result =
            self.host.database_list_schemas(&root, self.client(), &source_id, &self.cancel.token(), self.io_timeout());
        if result.is_err() {
            self.grant_io_error_grace();
        }
        Ok(result.map_err(to_wit))
    }
    fn list_tables(
        &mut self,
        project: Resource<ProjectRes>,
        source_id: String,
        schema: String,
    ) -> Fallible<Vec<bindings::openidea::plugin::database::TableSummary>> {
        if let Err(e) = self.require(Capability::DatabaseSchema) {
            return Ok(Err(e));
        }
        let root = self.table.get(&project)?.root.clone();
        let result = self.host.database_list_tables(
            &root,
            self.client(),
            &source_id,
            &schema,
            &self.cancel.token(),
            self.io_timeout(),
        );
        if result.is_err() {
            self.grant_io_error_grace();
        }
        use bindings::openidea::plugin::database as db;
        Ok(result
            .map(|tables| {
                tables
                    .into_iter()
                    .map(|t| db::TableSummary { name: t.name, kind: t.kind, comment: t.comment })
                    .collect()
            })
            .map_err(to_wit))
    }
    fn execute_query(
        &mut self,
        project: Resource<ProjectRes>,
        source_id: String,
        sql: String,
        max_rows: Option<u32>,
    ) -> Fallible<bindings::openidea::plugin::database::QueryResult> {
        if let Err(e) = self.require(Capability::DatabaseQuery) {
            return Ok(Err(e));
        }
        let root = self.table.get(&project)?.root.clone();
        let result = self.host.database_execute_query(
            &root,
            self.client(),
            &source_id,
            &sql,
            max_rows,
            &self.cancel.token(),
            self.io_timeout(),
        );
        if result.is_err() {
            self.grant_io_error_grace();
        }
        use bindings::openidea::plugin::database as db;
        Ok(result
            .map(|r| db::QueryResult {
                columns: r
                    .columns
                    .into_iter()
                    .map(|c| db::QueryColumn { name: c.name, type_name: c.type_name })
                    .collect(),
                rows: r.rows,
                affected: r.affected,
                has_more: r.has_more,
                elapsed_ms: r.elapsed_ms,
            })
            .map_err(to_wit))
    }
    fn open_console(
        &mut self,
        project: Resource<ProjectRes>,
        source_id: String,
        sql: Option<String>,
        schema: Option<String>,
    ) -> Fallible<()> {
        if let Err(e) = self.require(Capability::DatabaseSchema) {
            return Ok(Err(e));
        }
        if let Err(e) = self.require_window() {
            return Ok(Err(e));
        }
        let root = self.table.get(&project)?.root.clone();
        let client = self.invocation.client.clone().unwrap_or_default();
        Ok(self
            .host
            .database_open_console(&root, &client, &source_id, sql.as_deref(), schema.as_deref())
            .map_err(to_wit))
    }
    fn open_table_data(
        &mut self,
        project: Resource<ProjectRes>,
        table: bindings::openidea::plugin::database::TableRef,
    ) -> Fallible<()> {
        if let Err(e) = self.require(Capability::DatabaseQuery) {
            return Ok(Err(e));
        }
        if let Err(e) = self.require_window() {
            return Ok(Err(e));
        }
        let root = self.table.get(&project)?.root.clone();
        let client = self.invocation.client.clone().unwrap_or_default();
        let table = crate::PluginDatabaseTableRef {
            source_id: table.source_id,
            catalog: table.catalog,
            schema: table.schema,
            table: table.table,
        };
        Ok(self.host.database_open_table_data(&root, &client, &table).map_err(to_wit))
    }
    fn upsert_source(
        &mut self,
        project: Resource<ProjectRes>,
        source: bindings::openidea::plugin::database::DataSource,
    ) -> Fallible<()> {
        if let Err(e) = self.require(Capability::DatabaseSources) {
            return Ok(Err(e));
        }
        let root = self.table.get(&project)?.root.clone();
        Ok(self
            .host
            .database_upsert(
                &root,
                crate::PluginDataSource {
                    id: source.id,
                    name: source.name,
                    driver: source.driver,
                    host: source.host,
                    port: source.port,
                    database: source.database,
                    user: source.user,
                    url: source.url,
                    options: source.options,
                },
            )
            .map_err(to_wit))
    }
    fn remove_source(&mut self, project: Resource<ProjectRes>, id: String) -> Fallible<()> {
        if let Err(e) = self.require(Capability::DatabaseSources) {
            return Ok(Err(e));
        }
        let root = self.table.get(&project)?.root.clone();
        Ok(self.host.database_remove(&root, &id).map_err(to_wit))
    }
    fn sources(&mut self, project: Resource<ProjectRes>) -> Fallible<Vec<String>> {
        if let Err(e) = self.require(Capability::DatabaseSources) {
            return Ok(Err(e));
        }
        let root = self.table.get(&project)?.root.clone();
        Ok(self.host.database_sources(&root).map_err(to_wit))
    }
    fn set_credential(&mut self, project: Resource<ProjectRes>, id: String, password: String) -> Fallible<()> {
        if let Err(e) = self.require(Capability::DatabaseSources) {
            return Ok(Err(e));
        }
        if password.len() > 64 << 10 {
            return Ok(Err(wit::Error::Invalid("credential exceeds 64 KiB".into())));
        }
        let root = self.table.get(&project)?.root.clone();
        Ok(self.host.database_credential(&root, &id, password).map_err(to_wit))
    }
    fn connect(&mut self, project: Resource<ProjectRes>, id: String) -> Fallible<()> {
        if let Err(e) = self.require(Capability::DatabaseSources).and_then(|_| self.require_window()) {
            return Ok(Err(e));
        }
        let root = self.table.get(&project)?.root.clone();
        let started = Instant::now();
        let result =
            self.host.database_connect(&root, self.window()?, &id, &self.cancel.token(), Duration::from_secs(180));
        let waited = started.elapsed();
        self.deadline += waited;
        self.call_started += waited;
        Ok(result.map_err(to_wit))
    }
}
