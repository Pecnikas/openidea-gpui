//! Manual commit.

use super::{ConsoleId, DbManager, postgres_console_mode_changed};
use crate::engine::mongo;
use crate::manager::access::end_session;
use crate::source::DbDriver;
use ide_core::{IdeError, IdeResult};

impl DbManager {
    /// Switches `id` between auto-commit and manual commit. Leaving manual
    /// mode rolls back what was not committed.
    pub async fn set_manual_commit(&self, id: &str, manual: bool) -> IdeResult<()> {
        if manual && self.source(id)?.driver == DbDriver::Jdbc {
            return Err(IdeError::invalid("Custom JDBC manual transactions are unsupported"));
        }
        if manual {
            if self.source(id)?.driver == DbDriver::Clickhouse {
                return Err(IdeError::invalid("ClickHouse manual transactions are unsupported"));
            }
            if self.source(id)?.driver == DbDriver::Mongodb {
                return Err(mongo::unsupported());
            }
            if self.source(id)?.driver != DbDriver::Postgres
                && let Some(connection) = self.opened_connection(id)
            {
                // Their statements now run in the transaction of the whole data source.
                connection.console_transactions.release_all_auto().await;
            }
            self.sessions.lock().entry(id.to_owned()).or_default();
        } else {
            let session = self.sessions.lock().remove(id);
            if let Some(s) = session {
                end_session(&s).await;
            }
        }
        Ok(())
    }

    /// Commits (or rolls back) the open transaction of a manual-commit data source.
    pub async fn finish_transaction(&self, id: &str, commit: bool) -> IdeResult<()> {
        if self.source(id).is_ok_and(|s| s.driver == DbDriver::Clickhouse) {
            return Err(IdeError::invalid("ClickHouse manual transactions are unsupported"));
        }
        if self.source(id).is_ok_and(|s| s.driver == DbDriver::Jdbc) {
            return Err(IdeError::invalid("Custom JDBC manual transactions are unsupported"));
        }
        let session = self.sessions.lock().get(id).cloned();
        let Some(session) = session else { return Ok(()) };
        session.finish(commit).await
    }

    /// Changes manual-commit mode for one PostgreSQL console. Returns whether it opened a new mode entry.
    pub async fn set_postgres_console_manual(&self, id: &str, console: ConsoleId<'_>, manual: bool) -> IdeResult<bool> {
        if self.source(id)?.driver != DbDriver::Postgres {
            return Err(IdeError::invalid("Scoped manual transactions require a PostgreSQL data source"));
        }
        if manual {
            let connection = self.connection(id).await?;
            connection.console_transactions.release_auto(console).await;
            connection.console_transactions.enable(console)
        } else {
            if let Some(connection) = self.opened_connection(id) {
                connection.console_transactions.release(console).await?;
            }
            Ok(false)
        }
    }

    /// Commits or rolls back work held by this PostgreSQL console.
    pub async fn finish_postgres_console_transaction(
        &self,
        id: &str,
        console: ConsoleId<'_>,
        commit: bool,
    ) -> IdeResult<()> {
        let session =
            self.opened_connection(id).and_then(|connection| connection.console_transactions.session(console));
        match session {
            Some(session) => session.finish(commit).await,
            None => Err(postgres_console_mode_changed()),
        }
    }
}
