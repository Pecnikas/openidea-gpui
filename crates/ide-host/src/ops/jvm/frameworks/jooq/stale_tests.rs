use super::super::read_index;
use super::*;

/// A generated Kotlin class of `table`.
fn class(table: &str, columns: &str) -> String {
    let name = table.to_uppercase();
    let columns = columns.split_whitespace().map(|c| {
        format!(
            "    val {}: TableField<R, Int?> = createField(DSL.name(\"{c}\"), SQLDataType.INTEGER, this, \"\")\n",
            c.to_uppercase()
        )
    });
    let columns: String = columns.collect();
    format!(
        "open class {name} : TableImpl<R>() {{\n{columns}    constructor(): this(DSL.name(\"{table}\"), null)\n}}\n"
    )
}

const DIR: &str = "src/main/resources/db/migration";

/// The differences of a module with these migrations, by name below [`DIR`] or by path, generated classes and other
/// files: `+table.column file` when it is missing, `-` when it is left over.
fn found(migrations: &[(&str, &str)], tables: &[(&str, &str)], others: &[(&str, &str)]) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let write = |name: &str, text: &str| {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write("build.gradle.kts", "");
    for (name, sql) in migrations {
        write(&if name.contains('/') { (*name).to_owned() } else { format!("{DIR}/{name}") }, sql);
    }
    for (table, columns) in tables {
        write(&format!("src/generated/kotlin/com/example/db/tables/{table}.kt"), &class(table, columns));
    }
    others.iter().for_each(|(name, text)| write(name, text));
    let index = read_index(&[(root.clone(), Vec::new())], &[], &std::collections::HashMap::new());
    let Some(migrations) = index.get(&root) else { return Vec::new() };
    let mut found: Vec<String> = check(migrations, &root, &root, vec![root.join("src/generated/kotlin")])
        .iter()
        .map(|d| {
            let column = d.column.as_ref().map_or(String::new(), |c| format!(".{c}"));
            let file = d.migration.path.0.file_stem().unwrap().to_string_lossy();
            format!("{}{}{column} {file}", if d.missing { '+' } else { '-' }, d.table)
        })
        .collect();
    found.sort();
    found
}

const ORDERS: (&str, &str) = ("V1__a.sql", "create table orders (id int, amount int);\ncreate table audit (id int);");

#[test]
fn columns_the_migrations_changed_since() {
    let none: [&str; 0] = [];
    let with = |sql: &str, columns: &str| found(&[ORDERS, ("V2__b.sql", sql)], &[("orders", columns)], &[]);
    assert_eq!(found(&[ORDERS], &[("orders", "id amount")], &[]), none);
    assert_eq!(found(&[ORDERS], &[("orders", "ID AMOUNT")], &[]), none);
    let added = "alter table orders add column status text";
    assert_eq!(with(added, "id amount"), ["+orders.status V2__b"]);
    assert_eq!(with(added, "id amount status"), none);
    let renamed = "alter table orders rename column amount to total";
    assert_eq!(with(renamed, "id amount"), ["+orders.total V2__b"]);
    assert_eq!(with(renamed, "id total"), none);
    let dropped = "alter table orders drop column amount";
    assert_eq!(with(dropped, "id amount"), ["-orders.amount V2__b"]);
    assert_eq!(with(dropped, "id"), none);
    assert_eq!(
        with("alter table orders drop column amount;\nalter table orders add column amount text", "id amount"),
        none
    );
    // A column of the class that no migration knows.
    assert_eq!(found(&[ORDERS], &[("orders", "id amount computed")], &[]), none);
    // A table that was there before Flyway.
    assert_eq!(
        found(&[("V2__b.sql", "alter table people add column age int")], &[("people", "id name")], &[]),
        ["+people.age V2__b"]
    );
}

#[test]
fn tables_the_migrations_changed_since() {
    let none: [&str; 0] = [];
    let with = |sql: &str, tables: &[(&str, &str)]| found(&[ORDERS, ("V2__b.sql", sql)], tables, &[]);
    let orders = ("orders", "id amount");
    // `audit` is as old as `orders`, which is generated: left out on purpose.
    let made = "create table invoices (id int)";
    assert_eq!(with(made, &[orders]), ["+invoices V2__b"]);
    assert_eq!(with(made, &[orders, ("invoices", "id")]), none);
    let later = [ORDERS, ("V2__b.sql", made), ("V3__c.sql", "alter table orders add column note text")];
    assert_eq!(found(&later, &[("orders", "id amount note")], &[]), none, "a newer change is generated");
    let renamed = "alter table orders rename to purchases";
    assert_eq!(with(renamed, &[orders]), ["+purchases V2__b"]);
    assert_eq!(with(renamed, &[("purchases", "id amount")]), none);
    assert_eq!(with("drop table orders", &[orders]), ["-orders V2__b"]);
    assert_eq!(with("drop table orders;\ncreate view orders as select 1", &[orders]), none);
    // Views, temporary tables and tables of another schema may not be generated.
    assert_eq!(with("create view totals as select 1", &[orders]), none);
    assert_eq!(with("create temporary table copy as select * from orders", &[orders]), none);
    assert_eq!(with("create table history.events (id int)", &[orders]), none);
    // Classes of another database.
    assert_eq!(with(made, &[("people", "id")]), none);
    assert_eq!(with(made, &[]), none, "nothing is generated yet");
}

#[test]
fn migrations_that_are_not_known_completely_say_nothing() {
    let changed = ("V2__b.sql", "alter table orders add column status text");
    let orders = [("orders", "id amount")];
    assert_eq!(found(&[ORDERS, changed], &orders, &[]).len(), 1);
    for (name, sql) in [
        ("V3__c.sql", "do $$ begin perform f(); end $$"),
        ("V3__c.sql", "create table copy as select * from orders"),
        ("V3__c.sql", "create table if not exists orders (id int, note text)"),
        ("V2__other.sql", "select 1"),
        ("src/main/kotlin/db/migration/V3__Fill.kt", "class V3__Fill"),
        ("src/main/java/db/migration/V3__Fill.java", "class V3__Fill {}"),
        ("src/test/resources/db/migration/V9__t.sql", "create table fake (id int)"),
    ] {
        assert_eq!(found(&[ORDERS, changed, (name, sql)], &orders, &[]), [""; 0], "{name}: {sql}");
    }
    let seed = ("src/test/resources/db/migration/R__seed.sql", "insert into orders values (1, 2)");
    assert_eq!(found(&[ORDERS, changed, seed], &orders, &[]).len(), 1);
    // Two classes of one table.
    let copy = ("src/main/java/com/example/other/tables/Orders.java", class("orders", "id"));
    assert_eq!(found(&[ORDERS, changed], &orders, &[(copy.0, &copy.1)]), [""; 0]);
}

#[test]
fn the_generator_may_leave_tables_out() {
    let made = ("V2__b.sql", "create table invoices (id int);\nalter table orders add column status text;");
    let with = |build: &str| {
        let build = format!("jooq {{\n    {build}\n}}\n");
        found(&[ORDERS, made], &[("orders", "id amount")], &[("build.gradle.kts", &build)])
    };
    assert_eq!(with(""), ["+invoices V2__b", "+orders.status V2__b"]);
    assert_eq!(with("excludes = \"flyway_.*\""), ["+invoices V2__b", "+orders.status V2__b"]);
    assert_eq!(with("excludes = \"invoices|flyway_.*\""), ["+orders.status V2__b"]);
    assert_eq!(with("includes = \"orders\""), ["+orders.status V2__b"]);
    assert_eq!(with("excludes = excluded.joinToString(\"|\")"), [""; 0]);
}

#[test]
fn migrations_are_where_flyway_is_told_to_look() {
    let folder = "src/main/resources/db/shop";
    let (first, second) = (format!("{folder}/V1__a.sql"), format!("{folder}/V2__b.sql"));
    let moved = [(first.as_str(), ORDERS.1), (second.as_str(), "alter table orders add column status text")];
    let orders = [("orders", "id amount")];
    let flyway = |locations: &str| format!("flyway {{\n    locations = {locations}\n}}\n");
    assert_eq!(found(&moved, &orders, &[]), [""; 0]);
    let build = flyway("arrayOf(\"classpath:db/shop\")");
    assert_eq!(found(&moved, &orders, &[("build.gradle.kts", &build)]), ["+orders.status V2__b"]);
    let folder = flyway("arrayOf(\"filesystem:src/main/resources/db/shop\")");
    assert_eq!(found(&moved, &orders, &[("build.gradle.kts", &folder)]), ["+orders.status V2__b"]);
    let spring = "spring:\n  flyway:\n    locations: classpath:db/shop\n";
    let yaml = ("src/main/resources/application.yml", spring);
    assert_eq!(found(&moved, &orders, &[yaml]), ["+orders.status V2__b"]);
    // The default location is none then.
    let default = [moved[0], ("V2__b.sql", "alter table orders add column status text")];
    assert_eq!(found(&default, &orders, &[yaml]), [""; 0]);
    let computed = flyway("arrayOf(\"classpath:db/shop\", folder)");
    assert_eq!(found(&moved, &orders, &[("build.gradle.kts", &computed)]), [""; 0]);
}

#[test]
fn names_need_not_be_ascii_and_lines_may_end_as_on_windows() {
    let build = "jooq {\r\n    excludes = \"времен.*\" // ё\r\n}\r\nflyway {\r\n    locations = arrayOf(\"classpath:база/ё\")\r\n}\r\n";
    let folder = "src/main/resources/база/ё";
    let (first, second) = (format!("{folder}/V1__а.sql"), format!("{folder}/V2__ё.sql"));
    let added =
        "alter table \"заказы\"\r\n    add column \"имя\" text;\r\ncreate table \"временная\" (\"номер\" int);\r\n";
    let migrations =
        [(first.as_str(), "create table \"заказы\" (\r\n    \"номер\" int\r\n);\r\n"), (second.as_str(), added)];
    let class = class("заказы", "номер").replace('\n', "\r\n");
    let others =
        [("build.gradle.kts", build), ("src/generated/kotlin/com/example/db/tables/Заказы.kt", class.as_str())];
    assert_eq!(found(&migrations, &[], &others), ["+заказы.имя V2__ё"]);
}

#[test]
fn the_fixture_is_behind_its_last_migration_only() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/kotlin-jooq");
    let root = dunce::canonicalize(root).unwrap();
    let index = read_index(&[(root.clone(), Vec::new())], &[], &std::collections::HashMap::new());
    let found = check(&index[&root], &root, &root, vec![root.join("src/generated/kotlin")]);
    let [one] = &found[..] else { panic!("{found:?}") };
    assert_eq!((one.table.as_str(), one.column.as_deref(), one.missing), ("orders", Some("note"), true));
    assert!(one.migration.path.0.ends_with("db/migration/V4__add_note.sql"));
    assert!(one.class.as_ref().is_some_and(|c| c.0.ends_with("tables/Orders.kt")));
}

#[test]
fn only_files_of_tables_are_classes() {
    assert!(is_class(Path::new("/p/com/example/db/tables/Orders.kt")));
    assert!(!is_class(Path::new("/p/com/example/db/tables/records/OrdersRecord.kt")));
    assert!(!is_class(Path::new("/p/com/example/db/Tables.kt")));
}
