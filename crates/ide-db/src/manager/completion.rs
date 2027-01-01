//! What completion knows of a source.

use super::DbManager;
use crate::conn::Pool;
use crate::engine::{mongo, snowflake};
use crate::manager::schema::{MAX_META_ROWS, MAX_SCHEMA_COMPLETION_ROWS, flag, group_foreign_keys};
use crate::model::{CompletionColumn, CompletionModel, CompletionTable, DbTableKind};
use crate::source::DbDriver;
use crate::sql;
use ide_core::IdeResult;

impl DbManager {
    pub async fn completion(&self, id: &str) -> IdeResult<CompletionModel> {
        let pool = self.pool(id).await?;
        let driver = pool.driver();
        let mut tables: Vec<CompletionTable> = Vec::new();
        if let Pool::Jdbc(p) = &*pool {
            return self.jdbc_completion(id, p).await;
        }
        if let Pool::Mongo(_) = &*pool {
            return Err(mongo::unsupported());
        }
        let default_schema = match sql::current_schema(driver) {
            None => "main".to_owned(),
            Some(q) => pool
                .rows(q, 1)
                .await?
                .into_iter()
                .next()
                .and_then(|r| r.into_iter().next().flatten())
                .unwrap_or_default(),
        };
        // Resolve wildcard patterns against schema names before reading any columns.
        let mut selected = None;
        if driver == DbDriver::Mysql {
            let rules = self.source(id)?.introspection;
            if !rules.all_databases || !rules.all_schemas {
                let mut names = Self::schemas_on(&pool, false).await?;
                names.retain(|name| rules.shows_mysql_schema(name));
                if names.is_empty() {
                    return Ok(CompletionModel { default_schema, tables, foreign_keys: Vec::new() });
                }
                selected = Some(names);
            }
        }
        let mut rows = Vec::new();
        if let Pool::Snowflake(p) = &*pool {
            tables = snowflake::meta::completion(p).await?;
        } else {
            // Read the default schema in full when visible (#6118). Other schemas share the cap.
            if !default_schema.is_empty() && selected.as_ref().is_none_or(|names| names.contains(&default_schema)) {
                let only = sql::completion_columns(driver, sql::CompletionScope::Only(&default_schema))?;
                rows = pool.rows(&only, MAX_SCHEMA_COMPLETION_ROWS).await?;
            }
            let others: Vec<_>;
            let rest = match &selected {
                Some(names) => {
                    others = names.iter().map(String::as_str).filter(|name| *name != default_schema).collect();
                    (!others.is_empty()).then_some(sql::CompletionScope::Selected(&others))
                }
                None if default_schema.is_empty() => Some(sql::CompletionScope::All),
                None => Some(sql::CompletionScope::Except(&default_schema)),
            };
            if let Some(scope) = rest {
                rows.extend(pool.rows(&sql::completion_columns(driver, scope)?, MAX_META_ROWS).await?);
            }
        }
        for r in rows {
            let mut it = r.into_iter().map(Option::unwrap_or_default);
            let mut next = || it.next().unwrap_or_default();
            let (schema, name, kind) = (next(), next(), next());
            let column = CompletionColumn {
                name: next(),
                data_type: next(),
                nullable: flag(&Some(next())),
                primary_key: flag(&Some(next())),
                has_default: flag(&Some(next())),
                comment: Some(next()).filter(|c| !c.trim().is_empty()),
            };
            if name.is_empty() || column.name.is_empty() {
                continue;
            }
            match tables.last_mut() {
                Some(t) if t.schema == schema && t.name == name => t.columns.push(column),
                _ => tables.push(CompletionTable {
                    schema,
                    name,
                    kind: DbTableKind::from_catalog(Some(&kind)),
                    columns: vec![column],
                }),
            }
        }
        // Foreign keys are a nicety (JOIN completion): a server that refuses the catalog query still completes.
        let fk_rows = if matches!(driver, DbDriver::Clickhouse | DbDriver::Snowflake) {
            Vec::new()
        } else {
            let query = match &selected {
                Some(names) => {
                    sql::mysql_completion_foreign_keys(&names.iter().map(String::as_str).collect::<Vec<_>>())
                }
                None => sql::foreign_keys(driver)?.to_owned(),
            };
            pool.rows(&query, MAX_META_ROWS).await.unwrap_or_else(|e| {
                tracing::warn!("foreign keys: {}", e.message);
                Vec::new()
            })
        };
        let foreign_keys = group_foreign_keys(fk_rows, &tables);
        Ok(CompletionModel { default_schema, tables, foreign_keys })
    }
}
