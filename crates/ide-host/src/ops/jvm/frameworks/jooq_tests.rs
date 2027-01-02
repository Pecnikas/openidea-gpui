use super::*;

/// Writes `files` below a new folder and reads their migrations.
fn project(files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf, Index) {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    for (name, text) in files {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let index = read_index(&[(root.clone(), Vec::new())], &[], &HashMap::new());
    (dir, root, index)
}

/// The migrations of `schema.table.column` as `file:line:col`.
fn migrations(root: &Path, index: &Index, module: &str, name: &str) -> Vec<String> {
    let mut parts: Vec<Option<String>> = name.split('.').map(|p| (p != "_").then(|| p.to_owned())).collect();
    parts.resize(3, None);
    let query = Query { schema: parts[0].clone(), table: parts[1].clone(), column: parts[2].clone() };
    let module = if module.is_empty() { root.to_path_buf() } else { root.join(module) };
    let found = find(index, &[module], &[query]);
    let name = |p: &IpcPath| p.0.file_name().unwrap().to_string_lossy().into_owned();
    found.iter().map(|m| format!("{}:{}:{}", name(&m.path), m.pos.line, m.pos.col)).collect()
}

const DIR: &str = "src/main/resources/db/migration";

#[test]
fn versions_are_ordered_by_number_and_repeatables_come_last() {
    let mut names =
        ["R__b.sql", "V1_10__a.sql", "V1_2__a.sql", "R__a.sql", "V20240101120000__a.sql", "V2.1__a.sql", "V2__a.sql"];
    names.sort_by_key(|n| order_of(n).unwrap());
    assert_eq!(
        names,
        ["V1_2__a.sql", "V1_10__a.sql", "V2__a.sql", "V2.1__a.sql", "V20240101120000__a.sql", "R__a.sql", "R__b.sql"]
    );
    assert_eq!(order_of("V1.0__a.sql"), order_of("V1__a.sql"));
    for other in ["U1__a.sql", "V__a.sql", "Vx__a.sql", "R1__a.sql", "V1__a.txt", "seed.sql", "\u{e9}.sql", ".sql"] {
        assert_eq!(order_of(other), None, "{other}");
    }
}

#[test]
fn the_creator_comes_first_then_the_changes() {
    let (_dir, root, index) = project(&[
        ("build.gradle.kts", ""),
        (&format!("{DIR}/V1_10__note.sql"), "alter table orders add column note text;\n"),
        (
            &format!("{DIR}/V1_2__status.sql"),
            "-- é\nalter table orders\n    add column status text,\n    add column priority int;\n",
        ),
        (
            &format!("{DIR}/V1__orders.sql"),
            "create table orders (\r\n    id bigint primary key,\r\n    total int\r\n);\r\n",
        ),
        (&format!("{DIR}/U1_2__status.sql"), "alter table orders drop column status;"),
        (&format!("{DIR}/R__totals.sql"), "create or replace view order_totals as select total from orders;"),
        ("src/test/resources/other/V1__orders.sql", "create table orders (id int);"),
    ]);
    let find = |name: &str| migrations(&root, &index, "", name);
    assert_eq!(find("_.ORDERS"), ["V1__orders.sql:0:13", "V1_2__status.sql:1:12", "V1_10__note.sql:0:12"]);
    assert_eq!(find("_.orders.ID"), ["V1__orders.sql:1:4"]);
    assert_eq!(find("_.orders.status"), ["V1_2__status.sql:2:15"]);
    assert_eq!(find("PUBLIC.ORDER_TOTALS"), ["R__totals.sql:0:23"]);
    assert_eq!(find("_._.note"), ["V1_10__note.sql:0:30"]);
    assert_eq!(find("_.customers"), Vec::<String>::new());
    assert_eq!(find("_.orders.missing"), Vec::<String>::new());
}

#[test]
fn renames_are_followed() {
    let (_dir, root, index) = project(&[
        ("build.gradle", ""),
        (&format!("{DIR}/V1__a.sql"), "create table purchase (id int, state text);"),
        (
            &format!("{DIR}/V2__b.sql"),
            "alter table purchase rename to orders;\nalter table orders rename column state to status;",
        ),
        (&format!("{DIR}/V3__c.sql"), "alter table orders alter column status set not null;"),
        (&format!("{DIR}/V4__d.sql"), "drop table if exists old;\ncreate table purchase (id int);"),
    ]);
    let find = |name: &str| migrations(&root, &index, "", name);
    assert_eq!(find("_.orders"), ["V1__a.sql:0:13", "V2__b.sql:0:12", "V2__b.sql:1:12", "V3__c.sql:0:12"]);
    assert_eq!(find("_.orders.status"), ["V1__a.sql:0:31", "V2__b.sql:1:33", "V3__c.sql:0:32"]);
    // The name before the rename, as classes generated earlier have it.
    assert_eq!(find("_.orders.state"), find("_.orders.status"));
    // A name in use again is the new table's.
    assert_eq!(find("_.purchase"), ["V4__d.sql:1:13"]);
}

#[test]
fn schemas_tell_tables_of_one_name_apart() {
    let (_dir, root, index) = project(&[
        ("build.gradle.kts", ""),
        (&format!("{DIR}/V1__a.sql"), "create table orders (id int);\ncreate table audit.orders (id int);"),
        (&format!("{DIR}/V2__b.sql"), "alter table audit.orders add column at timestamp;"),
    ]);
    let find = |name: &str| migrations(&root, &index, "", name);
    assert_eq!(find("PUBLIC.ORDERS"), ["V1__a.sql:0:13"]);
    assert_eq!(find("AUDIT.ORDERS"), ["V1__a.sql:1:19", "V2__b.sql:0:18"]);
    // Without a schema both are offered.
    assert_eq!(find("_.ORDERS").len(), 3);
}

#[test]
fn a_statement_that_cannot_be_read_does_not_hide_the_others() {
    let (_dir, root, index) = project(&[
        ("build.gradle.kts", ""),
        (
            &format!("{DIR}/V1__a.sql"),
            "create table broken (((;\ncreate function f() returns int as $$ begin; return 1; end $$ language plpgsql;\ncreate table orders (id int);",
        ),
        (&format!("{DIR}/V2__b.sql"), "alter table unknown add column x int;"),
    ]);
    assert_eq!(migrations(&root, &index, "", "_.orders"), ["V1__a.sql:2:13"]);
    assert_eq!(migrations(&root, &index, "", "_.unknown.x"), ["V2__b.sql:0:31"]);
}

#[test]
fn a_module_sees_its_own_migrations_before_the_others() {
    let (_dir, root, index) = project(&[
        ("settings.gradle.kts", ""),
        ("shop/build.gradle.kts", ""),
        (&format!("shop/{DIR}/V1__shop.sql"), "create table orders (id int);"),
        ("stock/build.gradle.kts", ""),
        (
            &format!("stock/{DIR}/postgresql/V1__stock.sql"),
            "create table orders (id int);\ncreate table items (id int);",
        ),
        ("web/build.gradle.kts", ""),
    ]);
    assert_eq!(migrations(&root, &index, "shop", "_.orders"), ["V1__shop.sql:0:13"]);
    assert_eq!(migrations(&root, &index, "stock", "_.orders"), ["V1__stock.sql:0:13"]);
    assert_eq!(migrations(&root, &index, "shop", "_.items"), ["V1__stock.sql:1:13"]);
    assert_eq!(migrations(&root, &index, "web", "_.orders").len(), 2);
}

#[test]
fn generated_classes_name_the_table_and_its_columns() {
    let class = "open class OrderLines : TableImpl<OrderLinesRecord>() {\n    val AMOUNT: TableField<OrderLinesRecord, Int?> = createField(DSL.name(\"qty\"), SQLDataType.INTEGER, this, \"\")\n    constructor(): this(DSL.name(\"order_line\"), null)\n    override fun getSchema(): Schema? = if (aliased()) null else Shop.SHOP\n}\n";
    let (_dir, root, _) = project(&[("build/generated/com/example/db/tables/OrderLines.kt", class)]);
    let sources = [root.join("src/main/kotlin"), root.join("build/generated")];
    let generated = |column: Option<&str>| JooqReference::Generated {
        packages: vec!["com.example.db".into()],
        table: "ORDER_LINES".into(),
        column: column.map(str::to_owned),
    };
    let query = |column: Option<&str>| Query {
        schema: Some("SHOP".into()),
        table: Some("order_line".into()),
        column: column.map(str::to_owned),
    };
    assert_eq!(resolve(&generated(None), &sources), (vec![query(None)], vec![sources[1].clone()]));
    assert_eq!(resolve(&generated(Some("AMOUNT")), &sources).0, [query(Some("qty"))]);
    assert_eq!(resolve(&generated(Some("as")), &sources).0, []);
    // Not generated yet: the name as it is written.
    let written = Query { table: Some("ORDER_LINES".into()), column: Some("AMOUNT".into()), schema: None };
    assert_eq!(resolve(&generated(Some("AMOUNT")), &sources[..1]).0, [written]);
}

#[test]
fn a_module_is_compared_once_for_all_its_files() {
    let migration = |n: u32| IpcPath::from(PathBuf::from(format!("/p/{}/V{n}__a.sql", if n < 10 { "a" } else { "b" })));
    let paths: Vec<IpcPath> = (0..20).map(migration).chain([PathBuf::from("/p/notes.txt").into()]).collect();
    let compared = Mutex::new(Vec::new());
    let module = |path: &IpcPath| {
        let sql = path.0.extension().is_some_and(|e| e == "sql");
        sql.then(|| (path.0.parent().unwrap().to_path_buf(), PathBuf::from("/p")))
    };
    let found = by_module(&paths, module, |module, _| {
        compared.lock().unwrap().push(module.to_path_buf());
        let difference = |n: u32| JooqDifference {
            table: format!("t{n}"),
            column: None,
            missing: true,
            migration: JooqMigration { path: migration(n), pos: Pos::new(0, 0), text: String::new() },
            class: None,
        };
        if module.ends_with("a") { vec![difference(3), difference(4)] } else { vec![difference(13)] }
    });
    assert_eq!(compared.into_inner().unwrap(), [PathBuf::from("/p/a"), PathBuf::from("/p/b")]);
    let found: Vec<_> = found.iter().enumerate().flat_map(|(i, d)| d.iter().map(move |d| (i, &*d.table))).collect();
    assert_eq!(found, [(3, "t3"), (4, "t4"), (13, "t13")]);
}

#[test]
fn only_migrations_and_build_files_drop_the_index() {
    let root = PathBuf::from("/p/jooq-cache-test");
    let cached = |path: &str| {
        CACHE.lock().unwrap().insert(root.clone(), Default::default());
        files_changed(&root, &[PathBuf::from(path)]);
        CACHE.lock().unwrap().contains_key(&root)
    };
    assert!(cached("/p/jooq-cache-test/A.kt"));
    assert!(!cached("/p/jooq-cache-test/db/migration/V1__a.sql"));
    assert!(!cached("/p/jooq-cache-test/build.gradle.kts"));
    assert!(!cached("/p/jooq-cache-test/db"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sync_of_the_build_moves_migrations_to_their_module() {
    let temp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(temp.path()).unwrap();
    let root = base.join("project");
    let write = |name: &str, text: &str| {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    };
    write("settings.gradle.kts", "include(\":orders\")\n");
    write("build.gradle.kts", "");
    // The subproject has no build script: only Gradle tells that it is one.
    write("orders/src/main/resources/db/migration/V1__a.sql", "create table orders (id int);");
    let added = "alter table orders add column note text;";
    let migration = write("orders/src/main/resources/db/migration/V2__b.sql", added);
    write(
        "orders/src/main/kotlin/com/example/db/tables/Orders.kt",
        "open class Orders : TableImpl<R>() {\n    val ID: TableField<R, Int?> = createField(DSL.name(\"id\"), \
         SQLDataType.INTEGER, this, \"\")\n    constructor(): this(DSL.name(\"orders\"), null)\n}\n",
    );
    let host =
        Host::new(crate::HostConfig { local_data_dir: base.join("local"), ..crate::HostConfig::for_test(&base) });
    let project = host.open_project("main", &root).unwrap();
    let stale = || async {
        let found = jooq_stale(&host, "main", vec![migration.clone().into()]).await.unwrap();
        found.into_iter().flatten().map(|d| (d.table, d.column)).collect::<Vec<_>>()
    };
    assert_eq!(stale().await, [], "the migrations are taken for those of the root project");

    let projects = serde_json::json!([{"path": ":", "dir": root}, {"path": ":orders", "dir": root.join("orders")}]);
    let sync = serde_json::json!({"hash": "", "at_ms": 1.0, "error": null, "tasks": [], "projects": projects});
    std::fs::create_dir_all(project.build_cache_dir()).unwrap();
    std::fs::write(project.build_cache_dir().join("gradle.json"), sync.to_string()).unwrap();
    assert_eq!(stale().await, [("orders".to_owned(), Some("note".to_owned()))]);
    host.close_project("main");
}
