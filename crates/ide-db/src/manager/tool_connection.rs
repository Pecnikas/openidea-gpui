//! A data source as the settings of a tool that reads the database itself, such as a code generator: a URL without the
//! password, and the variables libpq's clients (Go's `lib/pq` and pgx among them) read the rest from.

use crate::manager::DbManager;
use crate::source::{DataSource, DbDriver, DbSslMode};
use ide_core::{IdeError, IdeResult};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::BTreeMap;

/// What a tool is told of a data source; no secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[serde(rename = "DbToolConnection")]
pub struct ToolConnection {
    pub url: String,
    /// The database the connection ends up in.
    pub database: String,
}

/// `text` as a part of a URL.
fn encoded(text: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-._~".contains(&b);
    text.bytes().map(|b| if plain(b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// Whether a tool can reach the data source on its own, as the IDE does.
fn reachable(source: &DataSource) -> IdeResult<()> {
    if source.driver != DbDriver::Postgres {
        return Err(IdeError::invalid(format!("'{}' is not a PostgreSQL data source", source.name)));
    }
    if source.ssh.as_ref().is_some_and(|ssh| ssh.enabled) || source.external_tunnel.is_some() {
        return Err(IdeError::invalid(format!(
            "'{}' is reached through a tunnel, which other programs can't use",
            source.name
        )));
    }
    Ok(())
}

fn url(source: &DataSource, database: &str, encrypted: bool) -> String {
    // `lib/pq` has no "prefer": what the IDE's own connection got is what the server offers.
    let ssl = match source.ssl {
        DbSslMode::Disable => "disable",
        DbSslMode::Prefer if !encrypted => "disable",
        DbSslMode::Prefer | DbSslMode::Require => "require",
        DbSslMode::VerifyCa => "verify-ca",
        DbSslMode::VerifyFull => "verify-full",
    };
    let host = if source.host.contains(':') { format!("[{}]", source.host) } else { encoded(&source.host) };
    let user = if source.user.is_empty() { String::new() } else { format!("{}@", encoded(&source.user)) };
    let port = source.port.unwrap_or(5432);
    format!("postgres://{user}{host}:{port}/{}?sslmode={ssl}", encoded(database))
}

impl DbManager {
    /// The settings for a tool that reads the data source `id`, connecting it when it is not.
    pub async fn tool_connection(&self, id: &str) -> IdeResult<ToolConnection> {
        let source = self.source(id)?;
        reachable(&source)?;
        let pool = self.pool(id).await?;
        // CockroachDB has no `pg_stat_ssl`.
        let ssl = "SELECT current_database(), (SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid())::text";
        let rows = match pool.rows(ssl, 1).await {
            Ok(rows) => rows,
            Err(_) => pool.rows("SELECT current_database()", 1).await?,
        };
        let mut row = rows.into_iter().next().unwrap_or_default().into_iter();
        let database = row.next().flatten().unwrap_or_else(|| source.database.clone());
        let encrypted = row.next().flatten().is_some_and(|ssl| ssl == "true");
        Ok(ToolConnection { url: url(&source, &database, encrypted), database })
    }

    /// The variables that go with [`DbManager::tool_connection`], the password among them: for the process alone.
    pub async fn tool_environment(&self, id: &str) -> IdeResult<BTreeMap<String, String>> {
        let source = self.source(id)?;
        reachable(&source)?;
        let files = [
            ("PGSSLROOTCERT", &source.ssl_ca_file),
            ("PGSSLCERT", &source.ssl_cert_file),
            ("PGSSLKEY", &source.ssl_key_file),
        ];
        let files = files.into_iter().filter(|(_, file)| !file.trim().is_empty());
        let mut found: BTreeMap<_, _> = files.map(|(key, file)| (key.to_owned(), file.clone())).collect();
        if let Some(password) = self.password(&source).await {
            found.insert("PGPASSWORD".into(), password);
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::{DataSource, DbDriver, DbSsh, DbSslMode};

    fn source() -> DataSource {
        DataSource {
            id: "a".into(),
            name: "library".into(),
            driver: DbDriver::Postgres,
            host: "db.example.com".into(),
            user: "me@home".into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_url_names_everything_but_the_password() {
        assert_eq!(url(&source(), "my db", false), "postgres://me%40home@db.example.com:5432/my%20db?sslmode=disable");
        assert_eq!(url(&source(), "a", true), "postgres://me%40home@db.example.com:5432/a?sslmode=require");
        let own = DataSource { host: "::1".into(), port: Some(6000), user: String::new(), ..source() };
        let own = DataSource { ssl: DbSslMode::VerifyFull, ..own };
        assert_eq!(url(&own, "a", false), "postgres://[::1]:6000/a?sslmode=verify-full");
    }

    #[test]
    fn a_tunnel_and_another_database_are_refused() {
        assert!(reachable(&source()).is_ok());
        let ssh = DbSsh { enabled: true, ..Default::default() };
        assert!(reachable(&DataSource { ssh: Some(ssh), ..source() }).is_err());
        assert!(reachable(&DataSource { driver: DbDriver::Mysql, ..source() }).is_err());
    }
}
