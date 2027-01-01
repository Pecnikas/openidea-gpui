//! The DDL of a table.

use super::DbManager;
use crate::conn::Pool;
use crate::engine::mongo;
use crate::manager::schema::{MAX_META_ROWS, catalog_rows, flag};
use crate::source::DbDriver;
use crate::sql;
use ide_core::{IdeError, IdeResult};

impl DbManager {
    /// The DDL of table or view `name`: SQLite's stored statements, MySQL's
    /// `SHOW CREATE`, PostgreSQL's generated from the catalog.
    pub async fn ddl(&self, id: &str, schema: &str, name: &str) -> IdeResult<String> {
        let pool = self.pool(id).await?;
        let driver = pool.driver();
        let missing = || IdeError::not_found(format!("{schema}.{name}"));
        if let Pool::Jdbc(jdbc) = &*pool {
            return jdbc
                .metadata(&["tableDdl", schema, name])
                .await?
                .into_iter()
                .find_map(|row| row.into_iter().next().flatten())
                .ok_or_else(missing);
        }
        let cells = |rows: Vec<Vec<Option<String>>>, i: usize| -> Vec<String> {
            rows.into_iter().filter_map(|r| r.into_iter().nth(i).flatten()).collect()
        };
        match driver {
            DbDriver::Jdbc => unreachable!("JDBC uses driver metadata"),
            DbDriver::Mongodb => Err(mongo::unsupported()),
            DbDriver::Sqlite => {
                let stmts = cells(pool.rows(&sql::sqlite_ddl(schema, name), MAX_META_ROWS).await?, 0);
                if stmts.is_empty() {
                    return Err(missing());
                }
                Ok(stmts
                    .iter()
                    .map(|s| format!("{};\n", s.trim_end().trim_end_matches(';')))
                    .collect::<Vec<_>>()
                    .join("\n"))
            }
            DbDriver::Mysql => {
                let q = format!("SHOW CREATE TABLE {}", sql::qualified(driver, schema, name));
                let ddl = cells(pool.rows(&q, 1).await?, 1).into_iter().next();
                ddl.map(|d| format!("{d};\n")).ok_or_else(missing)
            }
            DbDriver::Clickhouse => {
                let q = format!("SHOW CREATE TABLE {}", sql::qualified(driver, schema, name));
                let ddl = cells(pool.rows(&q, 1).await?, 0).into_iter().next();
                ddl.map(|d| format!("{};\n", d.trim_end().trim_end_matches(';'))).ok_or_else(missing)
            }
            DbDriver::SqlServer => {
                // A table has no OBJECT_DEFINITION: build its CREATE TABLE from the catalog.
                if let Some(object_id) = pool
                    .rows(&sql::sqlserver_table_object(schema, name), 1)
                    .await?
                    .into_iter()
                    .next()
                    .and_then(|row| row.into_iter().next().flatten())
                {
                    let oid = object_id.parse::<i64>().map_err(|e| IdeError::invalid(e.to_string()))?;
                    let (columns_query, keys_query, foreign_keys_query, checks_query, indexes_query) = (
                        sql::sqlserver_ddl_columns(oid),
                        sql::sqlserver_ddl_keys(oid),
                        sql::sqlserver_ddl_foreign_keys(oid),
                        sql::sqlserver_ddl_checks(oid),
                        sql::sqlserver_ddl_indexes(oid),
                    );
                    let (column_rows, key_rows, foreign_key_rows, check_rows, index_rows) = futures::join!(
                        pool.rows(&columns_query, MAX_META_ROWS),
                        pool.rows(&keys_query, MAX_META_ROWS),
                        pool.rows(&foreign_keys_query, MAX_META_ROWS),
                        pool.rows(&checks_query, MAX_META_ROWS),
                        pool.rows(&indexes_query, MAX_META_ROWS),
                    );
                    let columns = column_rows?
                        .into_iter()
                        .filter_map(|row| {
                            let mut it = row.into_iter();
                            let mut next = || it.next().flatten();
                            let name = next()?;
                            let data_type = next()?;
                            let not_null = !flag(&next());
                            let is_identity = flag(&next());
                            let seed = next();
                            let increment = next();
                            let computed = next().filter(|value| !value.is_empty());
                            let default = next().filter(|value| !value.is_empty());
                            let identity = is_identity
                                .then(|| (seed.unwrap_or_else(|| "1".into()), increment.unwrap_or_else(|| "1".into())));
                            Some(sql::SqlServerDdlColumn { name, data_type, not_null, identity, computed, default })
                        })
                        .collect::<Vec<_>>();
                    let mut constraints: Vec<(String, String)> = Vec::new();
                    // One row per key column; gather them by constraint.
                    let mut keys: Vec<(String, String, Vec<String>)> = Vec::new();
                    for row in key_rows? {
                        let mut it = row.into_iter();
                        let mut next = || it.next().flatten();
                        let (Some(key_name), Some(kind), Some(column)) = (next(), next(), next()) else { continue };
                        match keys.iter_mut().find(|(existing, ..)| existing == &key_name) {
                            Some(entry) => entry.2.push(column),
                            None => keys.push((key_name, kind, vec![column])),
                        }
                    }
                    for (key_name, kind, key_columns) in keys {
                        let list =
                            key_columns.iter().map(|c| sql::quote_ident(driver, c)).collect::<Vec<_>>().join(", ");
                        constraints.push((key_name, format!("{kind} ({list})")));
                    }
                    // One row per foreign key column.
                    struct ForeignKeyDdl {
                        name: String,
                        columns: Vec<String>,
                        referenced_schema: String,
                        referenced_table: String,
                        referenced_columns: Vec<String>,
                        on_delete: String,
                        on_update: String,
                    }
                    let mut foreign_keys: Vec<ForeignKeyDdl> = Vec::new();
                    for row in foreign_key_rows? {
                        let mut it = row.into_iter();
                        let mut next = || it.next().flatten();
                        let (
                            Some(fk_name),
                            Some(column),
                            Some(referenced_schema),
                            Some(referenced_table),
                            Some(referenced_column),
                            on_delete,
                            on_update,
                        ) = (next(), next(), next(), next(), next(), next(), next())
                        else {
                            continue;
                        };
                        match foreign_keys.iter_mut().find(|fk| fk.name == fk_name) {
                            Some(fk) => {
                                fk.columns.push(column);
                                fk.referenced_columns.push(referenced_column);
                            }
                            None => foreign_keys.push(ForeignKeyDdl {
                                name: fk_name,
                                columns: vec![column],
                                referenced_schema,
                                referenced_table,
                                referenced_columns: vec![referenced_column],
                                on_delete: on_delete.unwrap_or_default(),
                                on_update: on_update.unwrap_or_default(),
                            }),
                        }
                    }
                    let referential_action = |clause: &str, description: &str| match description {
                        "CASCADE" => Some(format!(" ON {clause} CASCADE")),
                        "SET_NULL" => Some(format!(" ON {clause} SET NULL")),
                        "SET_DEFAULT" => Some(format!(" ON {clause} SET DEFAULT")),
                        _ => None,
                    };
                    for fk in foreign_keys {
                        let columns =
                            fk.columns.iter().map(|c| sql::quote_ident(driver, c)).collect::<Vec<_>>().join(", ");
                        let referenced = fk
                            .referenced_columns
                            .iter()
                            .map(|c| sql::quote_ident(driver, c))
                            .collect::<Vec<_>>()
                            .join(", ");
                        let target = sql::qualified(driver, &fk.referenced_schema, &fk.referenced_table);
                        let mut definition = format!("FOREIGN KEY ({columns}) REFERENCES {target} ({referenced})");
                        if let Some(action) = referential_action("DELETE", &fk.on_delete) {
                            definition.push_str(&action);
                        }
                        if let Some(action) = referential_action("UPDATE", &fk.on_update) {
                            definition.push_str(&action);
                        }
                        constraints.push((fk.name, definition));
                    }
                    for row in check_rows? {
                        let mut it = row.into_iter();
                        let mut next = || it.next().flatten();
                        if let (Some(check_name), Some(definition)) = (next(), next()) {
                            constraints.push((check_name, format!("CHECK {definition}")));
                        }
                    }
                    // One row per index column, the included ones last.
                    struct IndexDdl {
                        name: String,
                        unique: bool,
                        kind: String,
                        filter: Option<String>,
                        key_columns: Vec<String>,
                        include_columns: Vec<String>,
                    }
                    let mut index_ddls: Vec<IndexDdl> = Vec::new();
                    for row in index_rows? {
                        let mut it = row.into_iter();
                        let mut next = || it.next().flatten();
                        let (Some(index_name), unique, Some(kind), filter, Some(column), included, descending) =
                            (next(), next(), next(), next(), next(), next(), next())
                        else {
                            continue;
                        };
                        let position = match index_ddls.iter().position(|index| index.name == index_name) {
                            Some(position) => position,
                            None => {
                                index_ddls.push(IndexDdl {
                                    name: index_name,
                                    unique: flag(&unique),
                                    kind,
                                    filter: filter.filter(|value| !value.is_empty()),
                                    key_columns: Vec::new(),
                                    include_columns: Vec::new(),
                                });
                                index_ddls.len() - 1
                            }
                        };
                        let index = &mut index_ddls[position];
                        let quoted = sql::quote_ident(driver, &column);
                        if flag(&included) {
                            index.include_columns.push(quoted);
                        } else if flag(&descending) {
                            index.key_columns.push(format!("{quoted} DESC"));
                        } else {
                            index.key_columns.push(quoted);
                        }
                    }
                    let target = sql::qualified(driver, schema, name);
                    let indexes = index_ddls
                        .into_iter()
                        .map(|index| {
                            let unique = if index.unique { "UNIQUE " } else { "" };
                            let kind = if index.kind == "CLUSTERED" { "CLUSTERED " } else { "NONCLUSTERED " };
                            let mut statement = format!(
                                "CREATE {unique}{kind}INDEX {} ON {target} ({})",
                                sql::quote_ident(driver, &index.name),
                                index.key_columns.join(", "),
                            );
                            if !index.include_columns.is_empty() {
                                statement.push_str(&format!(" INCLUDE ({})", index.include_columns.join(", ")));
                            }
                            if let Some(filter) = &index.filter {
                                statement.push_str(&format!(" WHERE {filter}"));
                            }
                            statement
                        })
                        .collect::<Vec<_>>();
                    return Ok(sql::sqlserver_table_ddl(schema, name, &columns, &constraints, &indexes));
                }
                let obj = format!("{}.{}", schema, name).replace('\'', "''");
                let ddl = cells(pool.rows(&format!("SELECT OBJECT_DEFINITION(OBJECT_ID('{}'))", obj), 1).await?, 0)
                    .into_iter()
                    .next();
                ddl.map(|d| format!("{d};\n")).ok_or_else(missing)
            }
            DbDriver::Oracle => {
                let (s, n) = (sql::quote_literal(driver, schema), sql::quote_literal(driver, name));
                let kind = pool
                    .rows(
                        &format!(
                            "SELECT object_type FROM all_objects WHERE owner = {s} AND object_name = {n} \
                             AND object_type IN ('TABLE', 'VIEW') AND ROWNUM = 1"
                        ),
                        1,
                    )
                    .await?
                    .into_iter()
                    .next()
                    .and_then(|r| r.into_iter().next().flatten())
                    .ok_or_else(missing)?;
                let ddl = cells(
                    pool.rows(
                        &format!("SELECT DBMS_METADATA.GET_DDL('{}', {n}, {s}) FROM DUAL", kind.replace('\'', "''")),
                        1,
                    )
                    .await?,
                    0,
                )
                .into_iter()
                .next();
                ddl.map(|d| format!("{};\n", d.trim_end().trim_end_matches(';'))).ok_or_else(missing)
            }
            DbDriver::Snowflake => {
                let path = match &*pool {
                    Pool::Snowflake(p) => p.database_ident().map(|db| format!("{db}.")).unwrap_or_default(),
                    _ => String::new(),
                };
                let target = sql::quote_literal(driver, &format!("{path}{}", sql::qualified(driver, schema, name)));
                let mut ddl = None;
                // Views answer to their own object type on some accounts.
                for kind in ["TABLE", "VIEW"] {
                    match pool.rows(&format!("SELECT GET_DDL('{kind}', {target})"), 1).await {
                        Ok(rows) => {
                            ddl = cells(rows, 0).into_iter().next();
                            break;
                        }
                        Err(_) if kind == "TABLE" => {}
                        Err(e) => return Err(e),
                    }
                }
                ddl.map(|d| format!("{};\n", d.trim_end().trim_end_matches(';'))).ok_or_else(missing)
            }
            DbDriver::Postgres => {
                // Everything the script needs depends on the relation oid, so read that first and
                // then the rest at once — five queries in flight (a foreign table adds one) against a
                // pool of four, so one waits, but that is still two round trips instead of six.
                let rel = catalog_rows(&pool, &sql::postgres_relation(schema, name)).await?.into_iter().next();
                let Some([Some(oid), Some(kind), owner, comment, persistence, partition_key, parent @ ..]) =
                    rel.as_deref()
                else {
                    return Err(missing());
                };
                let oid = oid.parse::<u32>().map_err(|e| IdeError::invalid(e.to_string()))?;
                if kind == "v" || kind == "m" {
                    let def = cells(pool.rows(&format!("SELECT pg_get_viewdef({oid}, true)"), 1).await?, 0);
                    let what = if kind == "m" { "materialized view" } else { "view" };
                    let body = def.into_iter().next().unwrap_or_default();
                    let target = sql::qualified(driver, schema, name);
                    return Ok(format!("create {what} {target} as\n{};\n", body.trim_end().trim_end_matches(';')));
                }
                let partition = match parent {
                    [Some(parent_schema), Some(parent_table), Some(bound)] => Some(sql::DdlPartition {
                        parent_schema: parent_schema.clone(),
                        parent_table: parent_table.clone(),
                        bound: bound.clone(),
                    }),
                    _ => None,
                };
                let is_partition = partition.is_some();
                let foreign_q = (kind == "f").then(|| sql::postgres_foreign_options(oid));
                let (cols_q, keys_q, grants_q, index_q, trigger_q, inherits_q) = (
                    sql::postgres_ddl_columns(oid, is_partition),
                    sql::postgres_ddl_constraints(oid, is_partition),
                    sql::postgres_ddl_grants(oid),
                    sql::postgres_ddl_indexes(oid, is_partition),
                    sql::postgres_ddl_triggers(oid, is_partition),
                    sql::postgres_ddl_inherits(oid),
                );
                let (col_rows, key_rows, grant_rows, index_rows, trigger_rows, inherits_rows, foreign_rows) = futures::join!(
                    catalog_rows(&pool, &cols_q),
                    pool.rows(&keys_q, MAX_META_ROWS),
                    pool.rows(&grants_q, MAX_META_ROWS),
                    pool.rows(&index_q, MAX_META_ROWS),
                    catalog_rows(&pool, &trigger_q),
                    catalog_rows(&pool, &inherits_q),
                    async {
                        match &foreign_q {
                            Some(q) => pool.rows(q, MAX_META_ROWS).await,
                            None => Ok(Vec::new()),
                        }
                    },
                );
                let columns = col_rows?
                    .into_iter()
                    .filter_map(|r| {
                        let mut it = r.into_iter();
                        let name = it.next().flatten()?;
                        let data_type = it.next().flatten()?;
                        let not_null = flag(&it.next().flatten());
                        let expression = it.next().flatten();
                        let comment = it.next().flatten().filter(|c| !c.is_empty());
                        let identity = it.next().flatten();
                        let generated = it.next().flatten();
                        let value =
                            sql::DdlColumnValue::from_catalog(identity.as_deref(), generated.as_deref(), expression);
                        let collation = it.next().flatten();
                        Some(sql::DdlColumn { name, data_type, collation, not_null, value, comment })
                    })
                    .collect::<Vec<_>>();
                let constraints = key_rows?
                    .into_iter()
                    .filter_map(|r| {
                        let mut it = r.into_iter();
                        Some((it.next().flatten()?, it.next().flatten()?))
                    })
                    .collect::<Vec<_>>();
                let indexes =
                    index_rows?.into_iter().filter_map(|r| r.into_iter().next().flatten()).collect::<Vec<_>>();
                let grants = grant_rows?
                    .into_iter()
                    .filter_map(|r| {
                        let mut it = r.into_iter();
                        Some(sql::DdlGrant {
                            grantee: it.next().flatten()?,
                            privileges: it.next().flatten()?,
                            grantable: flag(&it.next().flatten()),
                            column: it.next().flatten().filter(|c| !c.is_empty()),
                        })
                    })
                    .collect::<Vec<_>>();
                let triggers =
                    trigger_rows?.into_iter().filter_map(|r| r.into_iter().next().flatten()).collect::<Vec<_>>();
                let inherits = inherits_rows?
                    .into_iter()
                    .filter_map(|r| {
                        let mut it = r.into_iter();
                        Some((it.next().flatten()?, it.next().flatten()?))
                    })
                    .collect::<Vec<_>>();
                let foreign_rows = foreign_rows?;
                let foreign = foreign_q.map(|_| {
                    let mut foreign = sql::DdlForeign::default();
                    for row in foreign_rows {
                        let mut it = row.into_iter();
                        match (it.next().flatten(), it.next().flatten(), it.next().flatten()) {
                            (Some(column), _, Some(options)) => foreign.columns.push((column, options)),
                            (None, Some(server), options) => (foreign.server, foreign.options) = (server, options),
                            _ => {}
                        }
                    }
                    foreign
                });
                let options = sql::DdlTableOptions {
                    unlogged: persistence.as_deref() == Some("u"),
                    inherits,
                    partition_key: partition_key.clone(),
                    partition,
                    foreign,
                };
                let extras = sql::DdlExtras { comment: comment.clone(), owner: owner.clone(), grants, triggers };
                Ok(sql::postgres_table_ddl(schema, name, &columns, &constraints, &indexes, &options, &extras))
            }
        }
    }
}
