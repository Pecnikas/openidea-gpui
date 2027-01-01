//! Postgres DDL.

use crate::source::DbDriver;
use crate::sql::{qualified, quote_ident, quote_literal};

/// Rows: `oid, relkind, owner, comment, persistence, partition key, parent schema, parent name, bound`.
pub fn postgres_relation(schema: &str, name: &str) -> String {
    format!(
        "SELECT c.oid::text, c.relkind::text, pg_get_userbyid(c.relowner), obj_description(c.oid, 'pg_class'), \
         c.relpersistence::text, pg_get_partkeydef(c.oid), pn.nspname, p.relname, pg_get_expr(c.relpartbound, c.oid) \
         FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
         LEFT JOIN pg_inherits i ON i.inhrelid = c.oid AND c.relispartition \
         LEFT JOIN pg_class p ON p.oid = i.inhparent LEFT JOIN pg_namespace pn ON pn.oid = p.relnamespace \
         WHERE n.nspname = {} AND c.relname = {}",
        quote_literal(DbDriver::Postgres, schema),
        quote_literal(DbDriver::Postgres, name)
    )
}

/// Rows: `name, type, not null (0/1), expression, comment, identity, generated, collation` of
/// relation `oid`. On a partition, the not-null flag and expression describe overrides of the
/// parent column.
///
/// Read from `pg_attribute` with `format_type` rather than from `information_schema.columns`:
/// that view reports `character varying` without the length, `numeric` without the precision,
/// `ARRAY` for every array and `USER-DEFINED` for an enum, so a script built from it would not
/// recreate the table. It also lists only the columns the current role holds privileges on.
///
/// Columns inherited from a parent table are left out: `INHERITS` brings them back.
pub fn postgres_ddl_columns(oid: u32, partition: bool) -> String {
    // Generated clauses add their own parentheses. Keep the original deparser style for defaults.
    let pretty = "(a.attgenerated::text IN ('s', 'v')) IS TRUE";
    let expression = format!("pg_get_expr(d.adbin, d.adrelid, {pretty})");
    let (not_null, expression, identity, parent_join) = if partition {
        let parent_expression = format!("pg_get_expr(pd.adbin, pd.adrelid, {pretty})");
        (
            "a.attnotnull AND NOT pa.attnotnull",
            format!(
                "CASE WHEN {expression} IS DISTINCT FROM {parent_expression} THEN COALESCE({expression}, 'NULL') END"
            ),
            "NULL",
            "JOIN pg_inherits i ON i.inhrelid = a.attrelid \
             JOIN pg_attribute pa ON pa.attrelid = i.inhparent AND pa.attname = a.attname AND NOT pa.attisdropped \
             LEFT JOIN pg_attrdef pd ON pd.adrelid = pa.attrelid AND pd.adnum = pa.attnum",
        )
    } else {
        ("a.attnotnull", expression, "a.attidentity::text", "")
    };
    let local = if partition { "" } else { " AND a.attislocal" };
    format!(
        "SELECT a.attname, format_type(a.atttypid, a.atttypmod), CASE WHEN {not_null} THEN 1 ELSE 0 END, \
         {expression}, col_description(a.attrelid, a.attnum), {identity}, a.attgenerated::text, \
         CASE WHEN a.attcollation <> t.typcollation THEN \
         CASE WHEN con.nspname = 'pg_catalog' THEN quote_ident(co.collname) \
         ELSE quote_ident(con.nspname) || '.' || quote_ident(co.collname) END END \
         FROM pg_attribute a JOIN pg_type t ON t.oid = a.atttypid \
         LEFT JOIN pg_collation co ON co.oid = a.attcollation \
         LEFT JOIN pg_namespace con ON con.oid = co.collnamespace \
         LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum {parent_join} \
         WHERE a.attrelid = {oid} AND a.attnum > 0 AND NOT a.attisdropped{local} ORDER BY a.attnum"
    )
}

/// Rows: `name, definition` of the constraints of relation `oid` (primary key first).
pub fn postgres_ddl_constraints(oid: u32, partition: bool) -> String {
    let local = if partition { " AND conislocal AND coninhcount = 0" } else { "" };
    format!(
        "SELECT conname, pg_get_constraintdef(oid, true) FROM pg_constraint WHERE conrelid = {oid}{local} \
         ORDER BY CASE contype WHEN 'p' THEN 0 WHEN 'u' THEN 1 WHEN 'c' THEN 2 WHEN 'f' THEN 3 ELSE 4 END, conname"
    )
}

/// Rows: `CREATE INDEX …` of relation `oid`, except the indexes behind constraints.
pub fn postgres_ddl_indexes(oid: u32, partition: bool) -> String {
    let local =
        if partition { " AND NOT EXISTS (SELECT 1 FROM pg_inherits WHERE inhrelid = i.indexrelid)" } else { "" };
    format!(
        "SELECT pg_get_indexdef(i.indexrelid) FROM pg_index i WHERE i.indrelid = {oid} \
         AND NOT EXISTS (SELECT 1 FROM pg_constraint c WHERE c.conindid = i.indexrelid AND c.conrelid = i.indrelid){local} \
         ORDER BY 1"
    )
}

/// Rows: `grantee` (`PUBLIC` for everyone), privileges (`insert, select`), grantable (0/1),
/// column (empty for a table privilege) of the privileges relation `oid` grants beyond its
/// owner's, on the table and on its columns. A relation whose ACL was never changed (`relacl`
/// null) grants none.
pub fn postgres_ddl_grants(oid: u32) -> String {
    format!(
        "SELECT g.grantee, g.privileges, g.grantable, g.col \
         FROM (SELECT CASE WHEN a.grantee = 0 THEN 'PUBLIC' ELSE pg_get_userbyid(a.grantee) END AS grantee, \
         string_agg(lower(a.privilege_type), ', ' ORDER BY a.privilege_type) AS privileges, \
         CASE WHEN a.is_grantable THEN 1 ELSE 0 END AS grantable, NULL::text AS col, 0 AS part \
         FROM pg_class c CROSS JOIN LATERAL aclexplode(c.relacl) a \
         WHERE c.oid = {oid} AND a.grantee <> c.relowner GROUP BY 1, 3 \
         UNION ALL \
         SELECT CASE WHEN a.grantee = 0 THEN 'PUBLIC' ELSE pg_get_userbyid(a.grantee) END, \
         string_agg(lower(a.privilege_type), ', ' ORDER BY a.privilege_type), \
         CASE WHEN a.is_grantable THEN 1 ELSE 0 END, col.attname, 1 \
         FROM pg_class c JOIN pg_attribute col ON col.attrelid = c.oid AND col.attacl IS NOT NULL \
         AND NOT col.attisdropped CROSS JOIN LATERAL aclexplode(col.attacl) a \
         WHERE c.oid = {oid} AND a.grantee <> c.relowner GROUP BY col.attname, 1, 3) g \
         ORDER BY g.part, g.grantee, g.grantable, g.col"
    )
}

/// Rows: `schema, table` of the parents of `oid` in `INHERITS` order. A declarative partition's
/// parent is reported by [`postgres_relation`] instead (`partition of`).
pub fn postgres_ddl_inherits(oid: u32) -> String {
    format!(
        "SELECT pn.nspname, p.relname FROM pg_inherits i \
         JOIN pg_class c ON c.oid = i.inhrelid AND NOT c.relispartition \
         JOIN pg_class p ON p.oid = i.inhparent JOIN pg_namespace pn ON pn.oid = p.relnamespace \
         WHERE i.inhrelid = {oid} ORDER BY i.inhseqno"
    )
}

/// Rows of foreign table `oid`: `NULL, server, options` of the table, then `name, NULL, options` of each
/// column that has any. Options are SQL already: `name 'value', …`.
pub fn postgres_foreign_options(oid: u32) -> String {
    let options = |array: &str| {
        format!(
            "(SELECT string_agg(quote_ident(option_name) || ' ' || quote_literal(option_value), ', ' \
             ORDER BY option_name) FROM pg_options_to_table({array}))"
        )
    };
    format!(
        "SELECT NULL::text, s.srvname::text, {} FROM pg_foreign_table t \
         JOIN pg_foreign_server s ON s.oid = t.ftserver WHERE t.ftrelid = {oid} \
         UNION ALL SELECT a.attname::text, NULL, {} FROM pg_attribute a \
         WHERE a.attrelid = {oid} AND a.attfdwoptions IS NOT NULL AND NOT a.attisdropped",
        options("t.ftoptions"),
        options("a.attfdwoptions")
    )
}

/// Rows: `CREATE TRIGGER …` of the user triggers of relation `oid`.
pub fn postgres_ddl_triggers(oid: u32, partition: bool) -> String {
    let local = if partition { " AND tgparentid = 0" } else { "" };
    format!(
        "SELECT pg_get_triggerdef(oid, true) FROM pg_trigger t WHERE tgrelid = {oid} AND NOT tgisinternal{local} \
         ORDER BY tgname"
    )
}

/// PostgreSQL catalog query `sql` of this module for servers whose catalog predates a column
/// it reads: PostgreSQL before 11 (`prokind`), and the servers built on an older PostgreSQL
/// (openGauss, GaussDB). `None` when it reads none.
pub fn postgres_legacy(sql: &str) -> Option<String> {
    let legacy = sql
        .replace("CASE WHEN p.prokind = 'p' THEN 'procedure' ELSE 'function' END", "'function'")
        .replace("p.prokind IN ('f', 'p')", "NOT p.proisagg AND NOT p.proiswindow")
        // Table access methods (PostgreSQL 12) and partitioned tables (10).
        .replace(" LEFT JOIN pg_am am ON am.oid = c.relam", "")
        .replace("am.amname", "NULL")
        .replace("pg_get_partkeydef(c.oid)", "NULL")
        .replace("c.relispartition", "false")
        .replace("pg_get_expr(c.relpartbound, c.oid)", "NULL")
        // These flags entered the catalog in different releases. Keep whichever ones exist.
        .replace("a.attidentity::text", "to_jsonb(a)->>'attidentity'")
        .replace("a.attgenerated::text", "to_jsonb(a)->>'attgenerated'")
        .replace("tgparentid = 0", "COALESCE(to_jsonb(t)->>'tgparentid', '0') = '0'")
        .replace("c.relkind IN ('r', 'p', 'f')", "c.relkind IN ('r', 'f')");
    (legacy != sql).then_some(legacy)
}

/// A column of [`postgres_table_ddl`].
pub struct DdlColumn {
    pub name: String,
    pub data_type: String,
    /// `COLLATE …` identifier when it differs from the type's default collation.
    pub collation: Option<String>,
    pub not_null: bool,
    pub value: Option<DdlColumnValue>,
    pub comment: Option<String>,
}

pub enum DdlColumnValue {
    Default(String),
    IdentityByDefault,
    IdentityAlways,
    GeneratedStored(String),
    GeneratedVirtual(String),
}

impl DdlColumnValue {
    pub fn from_catalog(identity: Option<&str>, generated: Option<&str>, expression: Option<String>) -> Option<Self> {
        match (identity, generated) {
            (Some("d"), _) => Some(Self::IdentityByDefault),
            (Some("a"), _) => Some(Self::IdentityAlways),
            (_, Some("s")) => expression.map(Self::GeneratedStored),
            (_, Some("v")) => expression.map(Self::GeneratedVirtual),
            (_, None | Some("")) => expression.map(Self::Default),
            _ => None,
        }
    }
}

#[derive(Default)]
pub struct DdlTableOptions {
    pub unlogged: bool,
    /// `INHERITS` parents as `(schema, table)`.
    pub inherits: Vec<(String, String)>,
    pub partition_key: Option<String>,
    pub partition: Option<DdlPartition>,
    pub foreign: Option<DdlForeign>,
}

/// What makes a table a foreign one. Options as [`postgres_foreign_options`] writes them.
#[derive(Default)]
pub struct DdlForeign {
    pub server: String,
    pub options: Option<String>,
    /// `(column, options)`.
    pub columns: Vec<(String, String)>,
}

pub struct DdlPartition {
    pub parent_schema: String,
    pub parent_table: String,
    pub bound: String,
}

/// A privilege grant on a relation or on one of its columns.
pub struct DdlGrant {
    pub grantee: String,
    pub privileges: String,
    pub grantable: bool,
    /// The column for a column privilege (`grant select (col) …`), `None` for the relation.
    pub column: Option<String>,
}

/// What [`postgres_table_ddl`] adds after `create table` so the script rebuilds the table.
#[derive(Default)]
pub struct DdlExtras {
    pub comment: Option<String>,
    pub owner: Option<String>,
    pub grants: Vec<DdlGrant>,
    /// `CREATE TRIGGER …` statements.
    pub triggers: Vec<String>,
}

/// `create table` or `create foreign table` of a PostgreSQL table from its catalog (the server has
/// no `SHOW CREATE`).
pub fn postgres_table_ddl(
    schema: &str,
    table: &str,
    columns: &[DdlColumn],
    constraints: &[(String, String)],
    indexes: &[String],
    options: &DdlTableOptions,
    extras: &DdlExtras,
) -> String {
    let d = DbDriver::Postgres;
    let partition = options.partition.as_ref();
    let foreign = options.foreign.as_ref();
    let what = if foreign.is_some() { "foreign table" } else { "table" };
    let mut items: Vec<String> = columns
        .iter()
        .filter(|c| partition.is_none() || c.not_null || c.value.is_some())
        .map(|c| {
            let mut s = format!("    {}", quote_ident(d, &c.name));
            if partition.is_none() {
                s.push(' ');
                s.push_str(&c.data_type);
                if let Some(collation) = &c.collation {
                    s.push_str(&format!(" collate {collation}"));
                }
                if let Some((_, o)) = foreign.and_then(|f| f.columns.iter().find(|(name, _)| *name == c.name)) {
                    s.push_str(&format!(" options ({o})"));
                }
            }
            match &c.value {
                Some(DdlColumnValue::Default(v)) => s.push_str(&format!(" default {v}")),
                Some(DdlColumnValue::IdentityByDefault) => s.push_str(" generated by default as identity"),
                Some(DdlColumnValue::IdentityAlways) => s.push_str(" generated always as identity"),
                Some(DdlColumnValue::GeneratedStored(v)) => s.push_str(&format!(" generated always as ({v}) stored")),
                Some(DdlColumnValue::GeneratedVirtual(v)) => s.push_str(&format!(" generated always as ({v}) virtual")),
                None => {}
            }
            if c.not_null
                && !matches!(c.value, Some(DdlColumnValue::IdentityByDefault | DdlColumnValue::IdentityAlways))
            {
                s.push_str(" not null");
            }
            s
        })
        .collect();
    items.extend(constraints.iter().map(|(name, def)| format!("    constraint {} {def}", quote_ident(d, name))));
    let target = qualified(d, schema, table);
    let persistence = if options.unlogged { "unlogged " } else { "" };
    let mut out = format!("create {persistence}{what} {target}");
    if let Some(partition) = partition {
        let parent = qualified(d, &partition.parent_schema, &partition.parent_table);
        out.push_str(&format!(" partition of {parent}"));
    }
    if partition.is_none() || !items.is_empty() {
        out.push_str(&format!("\n(\n{}\n)", items.join(",\n")));
    }
    if !options.inherits.is_empty() {
        let parents: Vec<String> = options.inherits.iter().map(|(schema, table)| qualified(d, schema, table)).collect();
        out.push_str(&format!("\n    inherits ({})", parents.join(", ")));
    }
    if let Some(partition) = partition {
        out.push_str("\n    ");
        // pg_get_expr deparses bounds as keywords and constants. Preserve quoted constants,
        // including doubled quotes, while matching the casing of the generated DDL.
        for (i, part) in partition.bound.split('\'').enumerate() {
            if i != 0 {
                out.push('\'');
            }
            if i % 2 == 0 {
                out.push_str(&part.to_ascii_lowercase());
            } else {
                out.push_str(part);
            }
        }
    }
    if let Some(key) = &options.partition_key {
        let (method, expression) = key.split_at(key.find(' ').unwrap_or(key.len()));
        out.push_str(&format!("\n    partition by {}{expression}", method.to_ascii_lowercase()));
    }
    if let Some(foreign) = foreign {
        out.push_str(&format!("\n    server {}", quote_ident(d, &foreign.server)));
        if let Some(o) = &foreign.options {
            out.push_str(&format!("\n    options ({o})"));
        }
    }
    out.push_str(";\n");
    // `partition of` takes no column options.
    for (column, o) in foreign.filter(|_| partition.is_some()).iter().flat_map(|f| &f.columns) {
        let column = quote_ident(d, column);
        out.push_str(&format!("\nalter foreign table {target}\n    alter column {column} options ({o});\n"));
    }
    // The order a script runs in: comments, owner and privileges, then indexes and triggers.
    if let Some(comment) = &extras.comment {
        out.push_str(&format!("\ncomment on {what} {target} is {};\n", quote_literal(d, comment)));
    }
    for c in columns {
        if let Some(comment) = &c.comment {
            let column = format!("{target}.{}", quote_ident(d, &c.name));
            out.push_str(&format!("\ncomment on column {column} is {};\n", quote_literal(d, comment)));
        }
    }
    if let Some(owner) = &extras.owner {
        out.push_str(&format!("\nalter {what} {target}\n    owner to {};\n", quote_ident(d, owner)));
    }
    if !extras.grants.is_empty() {
        out.push('\n');
    }
    for grant in &extras.grants {
        let to = if grant.grantee == "PUBLIC" { "public".to_owned() } else { quote_ident(d, &grant.grantee) };
        let option = if grant.grantable { " with grant option" } else { "" };
        let privileges = match &grant.column {
            Some(column) => {
                let column = quote_ident(d, column);
                grant
                    .privileges
                    .split(", ")
                    .map(|privilege| format!("{privilege} ({column})"))
                    .collect::<Vec<_>>()
                    .join(", ")
            }
            None => grant.privileges.clone(),
        };
        out.push_str(&format!("grant {privileges} on {target} to {to}{option};\n"));
    }
    for statement in indexes.iter().chain(&extras.triggers) {
        out.push_str(&format!("\n{};\n", statement.trim_end().trim_end_matches(';')));
    }
    out
}
