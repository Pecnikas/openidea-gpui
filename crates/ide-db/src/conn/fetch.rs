//! The macros that run a statement on any SQLx connection.

use crate::conn::result::ResultColumn;
use std::time::Instant;

/// Streams the results of `$sql` on executor `$exec`, reading past the first `$skip`
/// rows without decoding them, then keeping at most `$max` rows with their cells read as `$mode`.
macro_rules! fetch {
    ($exec:expr, $sql:expr, $max:expr, $mode:expr) => {
        $crate::conn::fetch::fetch!($exec, $sql, 0usize, $max, $mode)
    };
    ($exec:expr, $sql:expr, $skip:expr, $max:expr, $mode:expr) => {{
        let mut stream = sqlx::raw_sql(sqlx::AssertSqlSafe($sql.to_owned())).fetch_many($exec);
        $crate::conn::cells::drain(
            &mut stream,
            &mut $crate::conn::cells::Reader::default(),
            $skip,
            $max,
            $mode,
            |done| done.rows_affected(),
        )
        .await
    }};
}

pub(super) use fetch;

/// Columns, rows, rows affected, more rows beyond the limit, time of the first answer.
pub(crate) type Fetched = (Vec<ResultColumn>, Vec<Vec<Option<String>>>, Option<u64>, bool, Option<Instant>);

/// The server-side id of a connection (to cancel its statement from another one).
macro_rules! backend_id {
    ($conn:expr, $sql:expr) => {{
        let fetched: ide_core::IdeResult<$crate::conn::fetch::Fetched> =
            $crate::conn::fetch::fetch!($conn, $sql, 1, $crate::conn::cells::Cells::Text);
        fetched
            .ok()
            .and_then(|f| f.1.into_iter().next())
            .and_then(|r| r.into_iter().next().flatten())
            .filter(|id| id.chars().all(|c| c.is_ascii_digit()))
    }};
}

pub(super) use backend_id;
