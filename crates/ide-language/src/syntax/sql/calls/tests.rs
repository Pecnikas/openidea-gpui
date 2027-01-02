use super::*;
use crate::syntax::langcomment::comment_injections;
use crate::{LanguageId, Syntax};

const JOOQ: &str = "import org.jooq.DSLContext\nimport org.jooq.impl.DSL\n";

/// The SQL in the body of a function, its parts divided by `|`.
fn sql_in(imports: &str, body: &str) -> Vec<String> {
    let text = format!("package com.example\n\n{imports}\nfun find(dsl: DSLContext, id: Long) {{\n    {body}\n}}\n");
    let read = |p: crate::ParsedTree<'_>| {
        // What a comment names is not found again.
        let root = p.tree.root_node();
        let named = comment_injections("kotlin", root, &text).into_iter().flat_map(|(_, ranges)| ranges);
        find(root, &text, &named.collect::<Vec<_>>())
    };
    let found = Syntax::new().with_parsed(&LanguageId::new("kotlin"), &text, &|| false, read).unwrap();
    let parts = |ranges: &[Range<usize>]| ranges.iter().map(|r| &text[r.clone()]).collect::<Vec<_>>().join("|");
    found.iter().map(|ranges| parts(ranges)).collect()
}

#[test]
fn plain_sql_methods_of_jooq_take_sql() {
    for (body, expected) in [
        (r#"dsl.fetch("select 1")"#, "select 1"),
        (r#"dsl.query("delete from orders where id = ?", id)"#, "delete from orders where id = ?"),
        (r#"this.dsl.execute("delete from orders")"#, "delete from orders"),
        (r#"ctx.fetch("select 1").map { it }"#, "select 1"),
        (r#"create.fetch("select 1")"#, "select 1"),
        (r#"dslContext.fetch("select 1")"#, "select 1"),
        (r#"tx.dsl().execute("select 1")"#, "select 1"),
        (r#"DSL.using(connection).fetch("select 1")"#, "select 1"),
        (r#"dsl?.fetch("select 1")"#, "select 1"),
        (r#"dsl.fetchOne("select 1")!!.value1()"#, "select 1"),
        (r#"dsl.fetchValue("select 1")"#, "select 1"),
        (r#"dsl.fetchMany("select 1")"#, "select 1"),
        (r#"dsl.fetchOptional("select 1")"#, "select 1"),
        (r#"tx.dsl().fetchSingle("select 1 where a = ?", id)"#, "select 1 where a = ?"),
        (r#"dsl.fetchOptionalValue("select 1")"#, "select 1"),
        (r#"dsl.fetchValues("select 1")"#, "select 1"),
        (r#"val f = DSL.field("lower({0})", String::class.java, name)"#, "lower({0})"),
        (r#"val f = DSL.field("count(*)")"#, "count(*)"),
        (r#"dsl.selectFrom(ORDERS).where(DSL.condition("total > 5"))"#, "total > 5"),
        (r#"val t = DSL.table("orders as o")"#, "orders as o"),
        (r#"val s = DSL.sql("now() - {0}", x)"#, "now() - {0}"),
        (r#"dsl.execute("a = \"b\" and c")"#, "a = |b| and c"),
    ] {
        assert_eq!(sql_in(JOOQ, body), [expected], "{body}");
    }
}

#[test]
fn result_queries_and_jdbc_statements_need_no_import() {
    assert_eq!(sql_in("", r#"db.resultQuery("select 1").fetch()"#), ["select 1"]);
    assert_eq!(sql_in("", r#"connection.prepareStatement("select 1", 2).use { }"#), ["select 1"]);
    assert_eq!(sql_in("", r#"prepareStatement("select 1")"#), ["select 1"]);
}

#[test]
fn raw_joined_and_trimmed_strings_are_one_text_with_holes() {
    let raw =
        "dsl.fetch(\"\"\"\n      select * from $table\n      where id = ${id + 1} and x\n    \"\"\".trimIndent())";
    assert_eq!(sql_in(JOOQ, raw), ["\n      select * from |\n      where id = | and x\n    "]);
    assert_eq!(sql_in(JOOQ, r#"dsl.fetch("select * " + columns + "from orders")"#), ["select * |from orders"]);
    assert_eq!(sql_in(JOOQ, r#"dsl.fetch(("select * " + "from orders").trimIndent())"#), ["select * |from orders"]);
    assert_eq!(sql_in(JOOQ, r#"dsl.fetch("""select * """.trimIndent() + "from orders")"#), ["select * |from orders"]);
    assert_eq!(
        sql_in(JOOQ, "dsl.fetch(\n        \"select * \" +\n            \"from orders\",\n    )"),
        ["select * |from orders"]
    );
}

#[test]
fn margins_and_escapes_are_no_text() {
    let raw = "dsl.fetch(\"\"\"\n      |select a || b\n      |from $table\n      \"\"\".trimMargin())";
    assert_eq!(sql_in(JOOQ, raw), ["\n|select a || b\n|from |\n      "]);
    let first = "dsl.fetch(\"\"\"|select 1\"\"\".trimMargin())";
    assert_eq!(sql_in(JOOQ, first), ["select 1"]);
    // Two words that only a line break keeps apart are read on their own.
    assert_eq!(sql_in(JOOQ, r#"dsl.fetch("select 1\nfrom a \n where b")"#), ["select 1", "from a | where b"]);
    assert_eq!(sql_in(JOOQ, r#"dsl.fetch("""select 1""".trimMargin("|"))"#), Vec::<String>::new());
}

#[test]
fn static_imports_count_as_jooq() {
    let field = "import org.jooq.impl.DSL.field\n";
    assert_eq!(sql_in(field, r#"val f = field("count(*)")"#), ["count(*)"]);
    assert_eq!(sql_in(field, r#"val f = condition("a = b")"#), Vec::<String>::new());
    assert_eq!(sql_in("import org.jooq.impl.DSL.*\n", r#"val f = condition("a = b")"#), ["a = b"]);
    assert_eq!(sql_in(JOOQ, r#"val f = field("count(*)")"#), Vec::<String>::new());
}

#[test]
fn other_calls_and_other_strings_are_left_alone() {
    for body in [
        r#"json.field("total > 5")"#,
        r#"dsl.selectFrom(ORDERS).fetch("total cost")"#,
        r#"dsl.selectFrom(ORDERS).fetchOne("total cost")"#,
        r#"dsl.select(ORDERS.ID).from(ORDERS).fetchValue("total cost")"#,
        r#"dsl.resultQuery(sql).fetchOptional("total cost")"#,
        r#"query.fetchSingle("total cost")"#,
        r#"record.fetchValue("total cost")"#,
        r#"dsl.fetchValue("status")"#,
        r#"fetchOne("total cost")"#,
        r#"val n = DSL.name("order lines")"#,
        r#"val f = DSL.field("status")"#,
        r#"val t = DSL.table("shop.orders")"#,
        r#"dsl.fetch(build("select 1"))"#,
        r#"dsl.fetch(query, "select 1")"#,
        r#"dsl.fetch("select 1".length)"#,
        r#"dsl.prefetch("select 1")"#,
        r#"dsl.fetch"#,
        r#"val s = "dsl.fetch('select 1')""#,
        r#"// dsl.fetch("select 1")"#,
        r#"dsl.fetch("")"#,
        r#"dsl.fetch("#,
    ] {
        assert_eq!(sql_in(JOOQ, body), Vec::<String>::new(), "{body}");
    }
    // Without jOOQ in the file, the common names mean something else.
    assert_eq!(sql_in("import com.example.http.dsl\n", r#"dsl.fetch("get it")"#), Vec::<String>::new());
}

#[test]
fn a_language_comment_wins() {
    let json = "dsl.fetch(/* language=JSON */ \"[1, 2]\")\n    dsl.fetch(\"select 1\")";
    assert_eq!(sql_in(JOOQ, json), ["select 1"]);
    let above = "// language=SQL\n    val q = connection.prepareStatement(\"select 1\")";
    assert_eq!(sql_in(JOOQ, above), Vec::<String>::new());
}
