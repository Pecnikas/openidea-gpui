//! SQL in the strings of a Rust program and Diesel's schema against real servers, skipped as the tests of
//! `database_servers`: what a server understands is not marked, what it does not have is.

use crate::common;
use crate::database_servers::connect;
use common::Rig;
use gpui_kit::TestAppContext;
use ide_db::{DataSource, DbDriver};
use std::time::Duration;

const DATABASE: &str = "oi_rust";

const POSTGRES: &str = r#"
CREATE SCHEMA audit;
CREATE TYPE mood AS ENUM ('happy', 'sad');
CREATE DOMAIN email AS text CHECK (VALUE LIKE '%@%');
CREATE TABLE users (id uuid PRIMARY KEY DEFAULT gen_random_uuid(), "Full Name" text NOT NULL, mail email, tags text[] NOT NULL DEFAULT '{}', mood mood, profile jsonb, created_at timestamptz NOT NULL DEFAULT now(), "type" varchar(20), balance numeric(10,2), ip inet, photo bytea, seen interval);
CREATE TABLE orders (id bigserial PRIMARY KEY, user_id uuid NOT NULL REFERENCES users(id), total money, placed date, small smallint, r real, d double precision, c char(3), t time);
CREATE TABLE audit.events (id serial PRIMARY KEY, order_id bigint REFERENCES orders(id), what text NOT NULL);
CREATE VIEW big_orders AS SELECT id, user_id FROM orders WHERE id > 10;
CREATE MATERIALIZED VIEW totals AS SELECT user_id, count(*) AS n FROM orders GROUP BY user_id;
CREATE TABLE measure (at timestamp NOT NULL, v int, PRIMARY KEY (at, v)) PARTITION BY RANGE (at);
CREATE TABLE measure_1 PARTITION OF measure DEFAULT;
CREATE FUNCTION recent(n int) RETURNS SETOF orders LANGUAGE sql AS 'select * from orders limit n';
"#;

/// `diesel print-schema --include-views`, and the same with `--schema audit`, of Diesel CLI 2.4.1.
const POSTGRES_SCHEMA: &str = r#"// @generated automatically by Diesel CLI.

pub mod sql_types {
    #[derive(diesel::sql_types::SqlType)]
    #[diesel(postgres_type(name = "mood"))]
    #[diesel(enum_type)]
    pub struct Mood;
}

pub mod rust_types {
    #[derive(Clone, Copy, Debug, Eq, PartialEq, diesel::types::Enum)]
    #[diesel(sql_type = super::sql_types::Mood)]
    pub enum Mood {
        #[diesel(rename = "happy")]
        Happy,
        #[diesel(rename = "sad")]
        Sad,
    }
}

diesel::view! {
    big_orders {
        id -> Nullable<Int8>,
        user_id -> Nullable<Uuid>,
    }
}

diesel::table! {
    measure (at, v) {
        at -> Timestamp,
        v -> Int4,
    }
}

diesel::table! {
    measure_1 (at, v) {
        at -> Timestamp,
        v -> Int4,
    }
}

diesel::table! {
    orders (id) {
        id -> Int8,
        user_id -> Uuid,
        total -> Nullable<Money>,
        placed -> Nullable<Date>,
        small -> Nullable<Int2>,
        r -> Nullable<Float4>,
        d -> Nullable<Float8>,
        #[max_length = 3]
        c -> Nullable<Bpchar>,
        t -> Nullable<Time>,
    }
}

diesel::view! {
    totals {
        user_id -> Nullable<Uuid>,
        n -> Nullable<Int8>,
    }
}

diesel::table! {
    use diesel::sql_types::*;
    use super::sql_types::Mood;

    users (id) {
        id -> Uuid,
        #[sql_name = "Full Name"]
        Full_Name -> Text,
        mail -> Nullable<Text>,
        tags -> Array<Nullable<Text>>,
        mood -> Nullable<Mood>,
        profile -> Nullable<Jsonb>,
        created_at -> Timestamptz,
        #[sql_name = "type"]
        #[max_length = 20]
        type_ -> Nullable<Varchar>,
        balance -> Nullable<Numeric>,
        ip -> Nullable<Inet>,
        photo -> Nullable<Bytea>,
        seen -> Nullable<Interval>,
    }
}

diesel::joinable!(orders -> users (user_id));

diesel::allow_tables_to_appear_in_same_query!(
    big_orders, measure, measure_1, orders, totals, users,
);
pub mod audit {
    diesel::table! {
        audit.events (id) {
            id -> Int4,
            order_id -> Nullable<Int8>,
            what -> Text,
        }
    }
}"#;

const POSTGRES_QUERIES: &str = r##"async fn right(pool: &Pool) {
    sqlx::query("SELECT id, \"Full Name\", mail FROM users WHERE id = $1").fetch_all(pool).await;
    sqlx::query("SELECT u.id, o.total::numeric FROM users u JOIN orders o ON o.user_id = u.id WHERE u.tags @> $1 AND u.mood = 'happy'::mood").fetch_all(pool).await;
    sqlx::query("SELECT e.what FROM audit.events e").fetch_all(pool).await;
    sqlx::query("INSERT INTO orders (user_id, placed) VALUES ($1, $2) ON CONFLICT (id) DO UPDATE SET placed = EXCLUDED.placed RETURNING id").execute(pool).await;
    sqlx::query("WITH r AS (SELECT user_id, row_number() OVER (PARTITION BY user_id ORDER BY id) AS n FROM orders) SELECT r.n FROM r").fetch_all(pool).await;
    sqlx::query("SELECT b.user_id FROM big_orders b JOIN totals t ON t.user_id = b.user_id WHERE t.n > 1").fetch_all(pool).await;
    sqlx::query("SELECT x.id FROM unnest($1::int[]) AS x(id)").fetch_all(pool).await;
    sqlx::query("SELECT g FROM generate_series(1, 3) g").fetch_all(pool).await;
    sqlx::query("SELECT r.id FROM recent(3) r").fetch_all(pool).await;
    sqlx::query("SELECT u.profile->>'a', u.ctid FROM users u").fetch_all(pool).await;
    sqlx::query("SELECT t.table_name FROM information_schema.tables t").fetch_all(pool).await;
    sqlx::query("SELECT c.relname FROM pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace").fetch_all(pool).await;
    sqlx::query("SELECT u.id FROM users u, LATERAL (SELECT o.id FROM orders o WHERE o.user_id = u.id LIMIT 1) x WHERE x.id > 1").fetch_all(pool).await;
    sqlx::query("UPDATE users SET balance = users.balance + 1 WHERE mail IS NOT NULL").execute(pool).await;
    sqlx::query!(r#"SELECT count(*) AS "count!", u.id AS "id: Uuid" FROM users u GROUP BY u.id"#).fetch_all(pool).await;
    sqlx::query("SELECT o.id FROM oi_rust.public.orders o").fetch_all(pool).await;
    sqlx::query("SELECT m.v FROM measure_1 m UNION SELECT v FROM measure").fetch_all(pool).await;
    diesel::sql_query("DELETE FROM orders o USING users u WHERE o.user_id = u.id AND u.ip << inet '10.0.0.0/8'").execute(conn);
}
async fn wrong(pool: &Pool) {
    sqlx::query("SELECT u.nme FROM users u").fetch_all(pool).await;
    sqlx::query("SELECT id FROM ordrs").fetch_all(pool).await;
    sqlx::query("SELECT e.wat FROM audit.events e").fetch_all(pool).await;
    diesel::sql_query("SELECT b.total FROM big_orders b").execute(conn);
}
"##;

const MYSQL: &str = r#"
CREATE DATABASE IF NOT EXISTS oi_rust_stats;
CREATE TABLE IF NOT EXISTS oi_rust_stats.daily (day date PRIMARY KEY, n int);
CREATE TABLE users (id bigint unsigned AUTO_INCREMENT PRIMARY KEY, name varchar(50) NOT NULL, flags set('a','b'), kind enum('x','y') NOT NULL, active tinyint(1) NOT NULL DEFAULT 1, data json, created datetime NOT NULL DEFAULT CURRENT_TIMESTAMP, `order` int, pic mediumblob, y year, small tinyint unsigned, b bit(8), price decimal(8,2));
CREATE TABLE Orders (id int PRIMARY KEY, user_id bigint unsigned NOT NULL, note text, FOREIGN KEY (user_id) REFERENCES users(id));
CREATE VIEW big_orders AS SELECT id, user_id FROM Orders WHERE id > 10;
"#;

/// `diesel print-schema --include-views` of Diesel CLI 2.4.1.
const MYSQL_SCHEMA: &str = r#"// @generated automatically by Diesel CLI.

pub mod sql_types {
    #[derive(diesel::sql_types::SqlType)]
    #[diesel(mysql_type(name = "Set"))]
    #[diesel(mariadb_type(name = "Set"))]
    pub struct UsersFlagsSet;

    #[derive(diesel::sql_types::SqlType)]
    #[diesel(mysql_type(name = "Enum"))]
    #[diesel(mariadb_type(name = "Enum"))]
    #[diesel(enum_type)]
    pub struct UsersKindEnum;

    #[derive(diesel::sql_types::SqlType)]
    #[diesel(mysql_type(name = "Year"))]
    #[diesel(mariadb_type(name = "Year"))]
    pub struct UsersYYear;
}

pub mod rust_types {
    #[derive(Clone, Copy, Debug, Eq, PartialEq, diesel::types::Enum)]
    #[diesel(sql_type = super::sql_types::UsersKindEnum)]
    pub enum UsersKindEnum {
        #[diesel(rename = "x")]
        X,
        #[diesel(rename = "y")]
        Y,
    }
}

diesel::table! {
    Orders (id) {
        id -> Integer,
        user_id -> Unsigned<Bigint>,
        note -> Nullable<Text>,
    }
}

diesel::view! {
    big_orders {
        id -> Integer,
        user_id -> Unsigned<Bigint>,
    }
}

diesel::table! {
    use diesel::sql_types::*;
    use super::sql_types::UsersFlagsSet;
    use super::sql_types::UsersKindEnum;
    use super::sql_types::UsersYYear;

    users (id) {
        #[auto_increment]
        id -> Unsigned<Bigint>,
        #[max_length = 50]
        name -> Varchar,
        flags -> Nullable<UsersFlagsSet>,
        kind -> UsersKindEnum,
        active -> Bool,
        data -> Nullable<Json>,
        created -> Datetime,
        order -> Nullable<Integer>,
        pic -> Nullable<Mediumblob>,
        y -> Nullable<UsersYYear>,
        small -> Nullable<Unsigned<Tinyint>>,
        b -> Nullable<Bit>,
        price -> Nullable<Decimal>,
    }
}

diesel::joinable!(Orders -> users (user_id));

diesel::allow_tables_to_appear_in_same_query!(Orders, big_orders, users,);"#;

const MYSQL_QUERIES: &str = r#"async fn right(pool: &Pool) {
    sqlx::query("SELECT u.id, u.`order` FROM users u WHERE u.kind = ? LIMIT ?, ?").fetch_all(pool).await;
    sqlx::query("INSERT INTO users (name, kind) VALUES (?, 'x') ON DUPLICATE KEY UPDATE name = VALUES(name)").execute(pool).await;
    sqlx::query("INSERT INTO users (name, kind) VALUES (?, ?) AS new ON DUPLICATE KEY UPDATE name = new.name").execute(pool).await;
    sqlx::query("SELECT d.n FROM oi_rust_stats.daily d").fetch_all(pool).await;
    sqlx::query("SELECT o.note FROM Orders o JOIN users USE INDEX (PRIMARY) ON users.id = o.user_id").fetch_all(pool).await;
    sqlx::query("SELECT b.user_id FROM big_orders b").fetch_all(pool).await;
    sqlx::query("REPLACE INTO Orders (id, user_id) SELECT id, id FROM users").execute(pool).await;
    sqlx::query("SELECT u.data->>'$.a' FROM users u").fetch_all(pool).await;
    sqlx::query("SELECT t.table_name FROM information_schema.tables t").fetch_all(pool).await;
    sqlx::query("SELECT jt.a FROM users u, JSON_TABLE(u.data, '$[*]' COLUMNS (a INT PATH '$')) jt").fetch_all(pool).await;
    sqlx::query("SELECT 1 FROM DUAL").fetch_all(pool).await;
    diesel::sql_query("DELETE o FROM Orders o JOIN users u ON u.id = o.user_id WHERE u.active = 0").execute(conn);
}
async fn wrong(pool: &Pool) {
    sqlx::query("SELECT u.nme FROM users u").fetch_all(pool).await;
    sqlx::query("SELECT id FROM ordrs").fetch_all(pool).await;
    diesel::sql_query("SELECT b.note FROM big_orders b").execute(conn);
}
"#;

/// Makes [`DATABASE`] anew on the server that `variable` names.
fn prepare(variable: &str, driver: DbDriver, statements: &str) -> Option<()> {
    let need = if driver == DbDriver::Mysql { "mysql" } else { "postgres" };
    let server = ide_core::needs::variable(variable, need)?;
    let mut parts = server.splitn(4, ':').map(str::to_owned);
    let mut part = || parts.next().unwrap_or_default();
    let (host, port, user, password) = (part(), part().parse().ok(), part(), part());
    let source = DataSource { id: "a".into(), name: "a".into(), driver, host, port, user, ..Default::default() };
    let drop = match driver {
        DbDriver::Mysql => format!("DROP DATABASE IF EXISTS {DATABASE}"),
        _ => format!("DROP DATABASE IF EXISTS {DATABASE} WITH (FORCE)"),
    };
    let work = async {
        let server = ide_db::Pool::connect(&source, Some(&password), None).await?;
        server.rows(&drop, 1).await?;
        server.rows(&format!("CREATE DATABASE {DATABASE}"), 1).await?;
        server.close().await;
        let source = DataSource { database: DATABASE.into(), ..source.clone() };
        let database = ide_db::Pool::connect(&source, Some(&password), None).await?;
        for statement in statements.split(';').map(str::trim).filter(|s| !s.is_empty()) {
            database.rows(statement, 1).await.inspect_err(|e| eprintln!("{statement}: {}", e.message))?;
        }
        database.close().await;
        ide_core::IdeResult::Ok(())
    };
    tokio::runtime::Runtime::new().unwrap().block_on(work).unwrap();
    Some(())
}

/// The problems of a new file `name`, as the text each is at and its message, once `last` is among them.
fn problems(rig: &mut Rig, name: &str, text: &str, last: &str) -> Vec<(String, String)> {
    let path = dunce::canonicalize(rig.project()).unwrap().join(name);
    std::fs::write(&path, text).unwrap();
    let ws = rig.ws.clone();
    let to = path.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(to, None, window, cx)));
    let found = |cx: &mut gpui_kit::VisualTestContext| {
        ws.read_with(cx, |w, cx| {
            let mut found: Vec<_> = w.intel().read(cx).diagnostics_for(&path).to_vec();
            found.retain(|d| !d.message.starts_with("Typo"));
            found.sort_by_key(|d| d.range.start);
            let at = |d: &ide_core::Diagnostic| {
                let line = text.lines().nth(d.range.start.line as usize).unwrap();
                line[d.range.start.col as usize..d.range.end.col as usize].to_owned()
            };
            found.iter().map(|d| (at(d), d.message.clone())).collect::<Vec<_>>()
        })
    };
    rig.until(last, |cx| {
        cx.executor().advance_clock(Duration::from_millis(500));
        found(cx).iter().any(|(at, _)| at == last)
    });
    found(&mut rig.cx)
}

fn check(rig: &mut Rig, queries: &str, wrong: &[&str], schema: &str, stale: &str, missing: &[&str]) {
    let names =
        |found: Vec<(String, String)>| found.iter().map(|(at, message)| format!("{at}: {message}")).collect::<Vec<_>>();
    let found = names(problems(rig, "queries.rs", queries, wrong[0].split(':').next().unwrap()));
    assert_eq!(found, wrong);
    // The schema as Diesel printed it has nothing to say of the database it was printed from: only the lines added
    // to it are marked.
    let text = format!("{schema}\n{stale}");
    let found = names(problems(rig, "schema.rs", &text, missing[0].split(':').next().unwrap()));
    assert_eq!(found, missing);
}

#[gpui_kit::test]
fn a_program_for_postgresql(cx: &mut TestAppContext) {
    let server = "OPENIDEA_TEST_POSTGRES";
    let Some(()) = prepare(server, DbDriver::Postgres, POSTGRES) else { return };
    let mut client = connect(cx, server, DbDriver::Postgres, DATABASE).unwrap();
    let stale = "diesel::table! {\n    audit.people (id) {\n        id -> Int4,\n    }\n}\ndiesel::view! {\n    totals {\n        sum -> Int8,\n    }\n}\n";
    let wrong = [
        "nme: Unresolved column 'nme' of table 'users'",
        "ordrs: Unresolved table 'ordrs'",
        "wat: Unresolved column 'wat' of table 'events'",
        "total: Unresolved column 'total' of table 'big_orders'",
    ];
    let stale_found = [
        "people: Table 'people' is not in server",
        "totals: Columns of 'totals' in server are missing here: user_id, n",
        "sum: Table 'totals' has no column 'sum'",
    ];
    check(&mut client.rig, POSTGRES_QUERIES, &wrong, POSTGRES_SCHEMA, stale, &stale_found);
}

#[gpui_kit::test]
fn a_program_for_mysql(cx: &mut TestAppContext) {
    let server = "OPENIDEA_TEST_MYSQL";
    let Some(()) = prepare(server, DbDriver::Mysql, MYSQL) else { return };
    let mut client = connect(cx, server, DbDriver::Mysql, DATABASE).unwrap();
    let stale = "diesel::table! {\n    people (id) {\n        id -> Integer,\n    }\n}\ndiesel::table! {\n    oi_rust_stats.daily (day) {\n        day -> Date,\n        sum -> Integer,\n    }\n}\n";
    let wrong = [
        "nme: Unresolved column 'nme' of table 'users'",
        "ordrs: Unresolved table 'ordrs'",
        "note: Unresolved column 'note' of table 'big_orders'",
    ];
    let stale_found = [
        "people: Table 'people' is not in server",
        "daily: Columns of 'daily' in server are missing here: n",
        "sum: Table 'daily' has no column 'sum'",
    ];
    check(&mut client.rig, MYSQL_QUERIES, &wrong, MYSQL_SCHEMA, stale, &stale_found);
}
