mod models;
mod schema;

use diesel::prelude::*;
use diesel_migrations::{EmbeddedMigrations, MigrationHarness, embed_migrations};
use models::{NewReader, Reader};

const MIGRATIONS: EmbeddedMigrations = embed_migrations!();

fn connect(url: &str) -> SqliteConnection {
    let mut connection = SqliteConnection::establish(url).expect("the database opens");
    connection.run_pending_migrations(MIGRATIONS).expect("the migrations run");
    connection
}

fn add(connection: &mut SqliteConnection, name: &str) -> QueryResult<Reader> {
    let new = NewReader { name, kind: Some("student") };
    diesel::insert_into(schema::readers::table).values(&new).returning(Reader::as_returning()).get_result(connection)
}

fn main() -> QueryResult<()> {
    let mut connection = connect("readers.db"); // Set a breakpoint here
    println!("{:?}", add(&mut connection, "Ada")?);
    // Highlighted, checked and completed like the strings of sqlx.
    let removed = diesel::sql_query("DELETE FROM readers WHERE name = ''").execute(&mut connection)?;
    println!("{removed} nameless readers removed");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reader_comes_back_as_added() {
        let wanted = if std::env::var_os("OPENIDEA_FAIL").is_some() { "Grace" } else { "Ada" };
        let reader = add(&mut connect(":memory:"), "Ada").unwrap();
        assert_eq!((reader.name.as_str(), reader.kind.as_deref()), (wanted, Some("student")));
    }
}
