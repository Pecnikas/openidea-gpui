use sqlx::sqlite::{SqliteConnectOptions, SqlitePool, SqlitePoolOptions};
use std::time::Duration;

#[derive(Debug, PartialEq, sqlx::FromRow)]
struct Balance {
    owner: String,
    total: i64,
}

async fn open(options: SqliteConnectOptions) -> sqlx::Result<SqlitePool> {
    // Each connection to a database in memory has one of its own.
    let pool = SqlitePoolOptions::new().max_connections(1).connect_with(options.create_if_missing(true)).await?;
    sqlx::raw_sql(include_str!("../schema.sql")).execute(&pool).await?;
    Ok(pool)
}

async fn deposit(pool: &SqlitePool, owner: &str, amount: i64) -> sqlx::Result<()> {
    let id: i64 =
        sqlx::query_scalar("INSERT INTO accounts (owner) VALUES ($1) RETURNING id").bind(owner).fetch_one(pool).await?;
    sqlx::query("INSERT INTO entries (account_id, amount) VALUES ($1, $2)").bind(id).bind(amount).execute(pool).await?;
    Ok(())
}

async fn balances(pool: &SqlitePool) -> sqlx::Result<Vec<Balance>> {
    sqlx::query_as(
        r#"
        SELECT a.owner, sum(e.amount) AS total
        FROM accounts a
        JOIN entries e ON e.account_id = a.id
        GROUP BY a.owner
        ORDER BY a.owner
        "#,
    )
    .fetch_all(pool)
    .await
}

/// Wrong on purpose. Connect `ledger.db` in the Database tool window: the IDE marks the column and the table.
async fn outdated(pool: &SqlitePool) -> bool {
    let column = sqlx::query("SELECT a.id, a.holder FROM accounts a").fetch_all(pool).await;
    let table = sqlx::query("DELETE FROM entry WHERE id = 1").execute(pool).await;
    column.is_err() && table.is_err()
}

#[derive(sqlx::FromRow)]
struct Owner {
    id: i64,
    owner: String,
}

/// Wrong on purpose: the IDE marks `Owner`, whose `owner` the query does not return. sqlx finds out at the first row.
async fn owners(pool: &SqlitePool) -> sqlx::Result<Vec<String>> {
    let found = sqlx::query_as::<_, Owner>("SELECT id FROM accounts").fetch_all(pool).await?;
    Ok(found.into_iter().map(|o| format!("{} {}", o.id, o.owner)).collect())
}

/// Intentional warning: it holds up a thread of the runtime.
async fn settle() {
    std::thread::sleep(Duration::from_millis(1));
}

#[tokio::main]
async fn main() -> sqlx::Result<()> {
    let pool = open(SqliteConnectOptions::new().filename("ledger.db")).await?; // Set a breakpoint here
    deposit(&pool, "Ada", 40).await?;
    settle().await;
    println!("{:?}, outdated queries fail: {}", balances(&pool).await?, outdated(&pool).await && owners(&pool).await.is_err());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn deposits_add_up() {
        let pool = open(SqliteConnectOptions::new().in_memory(true)).await.unwrap();
        deposit(&pool, "Ada", 40).await.unwrap();
        deposit(&pool, "Ada", 2).await.unwrap();
        let wanted = if std::env::var_os("OPENIDEA_FAIL").is_some() { 0 } else { 42 };
        assert_eq!(balances(&pool).await.unwrap(), [Balance { owner: "Ada".into(), total: wanted }]);
        assert!(outdated(&pool).await);
        assert!(owners(&pool).await.is_err());
    }
}
