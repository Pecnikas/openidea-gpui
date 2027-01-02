use crate::syntax::{LanguageId, Syntax};
use std::sync::LazyLock;

static SYNTAX: LazyLock<Syntax> = LazyLock::new(Syntax::new);

/// The SQL texts in `text`; a value at the end of one is left out.
fn found(language: &str, text: &str) -> Vec<String> {
    let sql = SYNTAX.embedded_sql(&LanguageId::new(language), text);
    sql.into_iter().map(|s| s.text.split_whitespace().collect::<Vec<_>>().join(" ")).collect()
}

fn check(language: &str, cases: &[(&str, &[&str])]) {
    for (text, expected) in cases {
        assert_eq!(found(language, text), *expected, "{language}: {text}");
    }
}

#[test]
fn python_gives_sql_to_cursors_and_sqlalchemy() {
    const IMPORT: &str = "from sqlalchemy import select, text, CheckConstraint as Check\nimport sqlalchemy as sa\n";
    check(
        "python",
        &[
            ("cur.execute('select id from users where id = %s', (1,))", &["select id from users where id = %s"]),
            ("self.db().execute(\"\"\"\n  select id\n  from users\n\"\"\")", &["select id from users"]),
            ("cur.execute('select id ' 'from users')", &["select id from users"]),
            ("cur.execute('select id '\n  f'from {table}')", &["select id from"]),
            ("pd.read_sql(\"SELECT 1\", con)", &["SELECT 1"]),
            ("User.objects.raw('SELECT * FROM auth_user')", &["SELECT * FROM auth_user"]),
            ("QUERY = '''SELECT id FROM users'''", &["SELECT id FROM users"]),
            ("user_query = 'select id from users'", &["select id from users"]),
            ("spark.sql(f'select id from {table}')", &["select id from"]),
            ("x = dedent('''\n select id\n from users''').strip()", &["select id from users"]),
            ("user_sql = dedent('''\n select id\n from users''').strip()", &["select id from users"]),
        ],
    );
    let alchemy = |code: &str| found("python", &format!("{IMPORT}{code}"));
    assert_eq!(alchemy("session.execute(text('select id from users'))"), ["select id from users"]);
    assert_eq!(alchemy("q.where(text('users.id = :id'))"), ["users.id = :id"]);
    assert_eq!(alchemy("Column(server_default=sa.text('now()'))"), ["now()"]);
    assert_eq!(alchemy("Check('price > 0', name='positive')"), ["price > 0"]);
    assert_eq!(alchemy("op.execute('UPDATE users SET name = 1')"), ["UPDATE users SET name = 1"]);
    // `text` of something else.
    check("python", &[("text('users.id')", &[]), ("ui.text('now()')", &[])]);
    assert_eq!(alchemy("ui.text('now()')"), [""; 0]);
}

#[test]
fn scripts_give_sql_to_clients_and_tags() {
    for language in ["javascript", "typescript", "typescriptreact"] {
        check(
            language,
            &[
                (
                    "await pool.query('select id from users where id = $1', [id])",
                    &["select id from users where id = $1"],
                ),
                ("db.prepare(`SELECT * FROM users`).all()", &["SELECT * FROM users"]),
                ("await prisma.$queryRaw`select id from users where id = ${id}`", &["select id from users where id ="]),
                ("const a = sql`lower(${users.name})`", &["lower(\u{FFFC})"]),
                ("knex('users').whereRaw('age > ?', [18])", &["age > ?"]),
                ("client.query({ text: 'SELECT 1 AS one', values: [] })", &["SELECT 1 AS one"]),
                ("const userQuery = 'select id from users'", &["select id from users"]),
            ],
        );
    }
    check(
        "typescript",
        &[
            ("await sql<User[]>`select id from users`", &["select id from users"]),
            ("const n = sql<number>`count(*)`", &["count(*)"]),
            ("return `select the best`", &[]),
            ("repo.createQueryBuilder('u').where('u.name = :name', { name })", &["u.name = :name"]),
        ],
    );
}

#[test]
fn java_and_kotlin_give_sql_to_templates_and_annotations() {
    let java = |code: &str| found("java", &format!("class A {{ void f() {{ {code} }} }}"));
    assert_eq!(
        java("jdbc.queryForObject(\"select count(*) from users\", Long.class);"),
        ["select count(*) from users"]
    );
    assert_eq!(java("c.prepareStatement(\"select id \" + \"from users\");"), ["select id from users"]);
    assert_eq!(java("String sql = \"\"\"\n  select id\n  from users\"\"\";"), ["select id from users"]);
    assert_eq!(java("em.createQuery(\"select u from User u\");"), ["select u from User u"]);
    assert_eq!(java("log.info(\"SELECT id FROM users\");"), [""; 0]);
    check(
        "java",
        &[("interface D { @SqlQuery(\"select id from users\") List<Long> ids(); }", &["select id from users"])],
    );
    check(
        "kotlin",
        &[
            (
                "val n = jdbc.queryForObject(\"select count(*) from users\", Long::class.java)",
                &["select count(*) from users"],
            ),
            (
                "@Dao interface D { @Query(\"SELECT * FROM users WHERE id = :id\") fun one(id: Long): User }",
                &["SELECT * FROM users WHERE id = :id"],
            ),
            ("val sql = \"select id from users\"", &["select id from users"]),
        ],
    );
}

#[test]
fn php_csharp_and_ruby_give_sql_to_databases() {
    let php = |code: &str| found("php", &format!("<?php {code}"));
    assert_eq!(php("$pdo->prepare('select id from users where id = ?');"), ["select id from users where id = ?"]);
    assert_eq!(php("DB::select(\"select id from users\");"), ["select id from users"]);
    assert_eq!(php("$q->whereRaw('price > ?', [1]);"), ["price > ?"]);
    assert_eq!(php("$sql = 'select id ' . 'from users';"), ["select id from users"]);
    assert_eq!(php("mysqli_query($db, 'select id from users');"), ["select id from users"]);

    let csharp = |code: &str| found("csharp", &format!("class A {{ void F() {{ {code} }} }}"));
    assert_eq!(csharp("var c = new SqlCommand(\"select id from users\", db);"), ["select id from users"]);
    assert_eq!(csharp("db.Query<User>(@\"select id\n from users\");"), ["select id from users"]);
    assert_eq!(
        csharp("ctx.Users.FromSqlInterpolated($\"select * from users where id = {id}\");"),
        ["select * from users where id ="]
    );
    assert_eq!(csharp("cmd.CommandText = \"select id from users\";"), ["select id from users"]);

    check(
        "ruby",
        &[
            ("User.find_by_sql('select * from users')", &["select * from users"]),
            (
                "ActiveRecord::Base.connection.execute(\"select id from users where id = #{id}\")",
                &["select id from users where id ="],
            ),
            ("q = <<~SQL\n  select id\n  from users\nSQL\n", &["select id from users"]),
        ],
    );
}

#[test]
fn sentences_docstrings_and_messages_are_text() {
    check(
        "python",
        &[
            ("def f():\n    \"\"\"Select the rows from a table.\"\"\"\n", &[]),
            ("def f():\n    \"\"\"SELECT id FROM users\"\"\"\n", &[]),
            ("label = 'Select a product from the list'", &[]),
            ("query = 'select a product'", &[]),
            ("logger.info('SELECT id FROM users')", &[]),
            ("raise ValueError('update failed: %s' % e)", &[]),
            ("print('delete from the list')", &[]),
            ("cur.execute(b'select id from users')", &[]),
            ("options = ['select', 'update', 'delete']", &[]),
        ],
    );
    check(
        "typescript",
        &[
            ("app.get('/users', f)", &[]),
            ("t('Select all items from the list')", &[]),
            ("emitter.on('update', f)", &[]),
            ("const label = `Update ${name}`", &[]),
            ("cy.get('select').select('from')", &[]),
            ("console.log('SELECT id FROM users')", &[]),
            ("cache.get('order by name')", &[]),
        ],
    );
    check("ruby", &[("puts 'SELECT id FROM users'", &[]), ("title = 'Select one from the list'", &[])]);
}

#[test]
fn a_comment_names_strings_of_csharp_and_ruby() {
    check("csharp", &[("class A { void F() {\n// language=sql\nvar q = \"users.id\";\n} }", &["users.id"])]);
    check("ruby", &[("# language=sql\nq = 'users.id'\n", &["users.id"])]);
}
