//! SQL in the strings of a program, against the databases the project is connected to: completion of tables and
//! columns, and the inspection of the ones no database has. `ide_language`'s `embedded_sql` finds the texts whatever
//! the language, `ide_db`'s `names` reads them. Nothing here connects a data source.

use crate::backend::BackendEvent;
use crate::code::analysis::inspections;
use crate::edit::editor::DocView;
use gpui_kit::*;
use ide_core::{Diagnostic, IdeEvent, LanguageId, Pos, Severity};
use ide_db::names::{self, Name, NameKind, Unresolved};
use ide_db::{CompletionModel, DbDriver};
use ide_host::Host;
use ide_language::{EmbeddedSql, Quote};
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

pub const PRODUCER: &str = "sql-unresolved";

/// How long the text rests before it is checked, and the length from which it is not.
const DELAY: Duration = Duration::from_millis(500);
const MAX_LENGTH: usize = 500_000;
/// How long a read catalog is used before it is read again; connecting and refreshing the source reads it at once.
const FRESH: Duration = Duration::from_secs(300);

pub fn applies(language: &str) -> bool {
    ide_language::takes_language_comments(language)
}

/// The tables of a connected data source.
pub(crate) struct Catalog {
    pub(crate) source: String,
    /// The data source's name.
    pub(crate) name: String,
    pub(crate) database: String,
    pub(crate) driver: DbDriver,
    pub(crate) model: CompletionModel,
}

/// By window, as the folders of two machines may have one path, then by the project's folder and the data source.
type Catalogs = HashMap<(String, PathBuf, String), (Instant, Arc<Catalog>)>;
/// Held while a catalog is read, so that the check and the completion of one file read it once.
static CATALOGS: LazyLock<tokio::sync::Mutex<Catalogs>> = LazyLock::new(Default::default);

/// The catalogs of the connected data sources, in the order of the Database view.
pub(crate) async fn catalogs(host: &Host, window: &str) -> Vec<Arc<Catalog>> {
    use ide_host::ops::db;
    let connected = db::db_connected(host, window).unwrap_or_default();
    if connected.is_empty() {
        return Vec::new();
    }
    let (Ok(sources), Ok(root)) = (db::db_sources(host, window), host.project_root(window)) else { return Vec::new() };
    let mut known = CATALOGS.lock().await;
    known.retain(|(of, _, id), (read, _)| read.elapsed() < FRESH && (*of != window || connected.contains(id)));
    let mut found = Vec::new();
    for source in sources.into_iter().filter(|s| connected.contains(&s.id)) {
        let key = (window.to_owned(), root.clone(), source.id.clone());
        if let Some((_, catalog)) = known.get(&key).filter(|(read, _)| read.elapsed() < FRESH) {
            found.push(catalog.clone());
            continue;
        }
        let id = source.id.clone();
        match db::db_completion(host, window, source.id.clone()).await {
            Ok(model) => {
                // Of a data source given by its URL, the database is in the URL.
                let database = source.resolved().map(|s| s.database).unwrap_or_default();
                let catalog =
                    Arc::new(Catalog { source: id, name: source.name, database, driver: source.driver, model });
                known.insert(key, (Instant::now(), catalog.clone()));
                found.push(catalog);
            }
            Err(e) => tracing::debug!("reading the tables for SQL in strings: {}", e.message),
        }
    }
    found
}

async fn texts(host: &Host, language: &str, text: &str) -> Vec<EmbeddedSql> {
    let (syntax, language, text) = (host.syntax(), LanguageId::new(language), text.to_owned());
    tokio::task::spawn_blocking(move || syntax.embedded_sql(&language, &text)).await.unwrap_or_default()
}

/// The names that complete at the byte `at` of a file, and the bytes they replace; `None` outside SQL and without a
/// connected database.
pub async fn complete(
    host: &Host,
    window: &str,
    language: &str,
    text: &str,
    at: usize,
) -> Option<(Range<usize>, Vec<Name>)> {
    if ide_host::ops::db::db_connected(host, window).ok()?.is_empty() || text.len() > MAX_LENGTH {
        return None;
    }
    let texts = texts(host, language, text).await;
    let (sql, own) = texts.iter().find_map(|sql| Some((sql, sql.offset(at)?)))?;
    options(sql, own, at, &catalogs(host, window).await)
}

fn options(sql: &EmbeddedSql, own: usize, at: usize, catalogs: &[Arc<Catalog>]) -> Option<(Range<usize>, Vec<Name>)> {
    // Of several databases, the one that has the most of what the text names.
    let answers = catalogs.iter().filter_map(|c| {
        let (word, found) = names::complete(&sql.text, own, c.driver, &c.model)?;
        let missing = names::unresolved(&sql.text, sql.open, &[(c.driver, &c.model)], &[]).len();
        Some(((missing, found.is_empty()), word, found))
    });
    let (_, word, mut found) = answers.min_by_key(|(rank, ..)| *rank)?;
    let replaced = sql.up_to(word.start, at)?;
    if let Some(Quote { mark, escapes }) = sql.quote(at) {
        found.retain(|n| escapes || !n.name.contains(mark));
        for name in &mut found {
            name.name = name.name.replace(mark, &format!("\\{mark}"));
        }
    }
    Some((replaced, found))
}

pub fn kind(kind: NameKind) -> ide_lsp::types::CompletionKind {
    use ide_lsp::types::CompletionKind as K;
    match kind {
        NameKind::Schema => K::Module,
        NameKind::Table | NameKind::View => K::Class,
        NameKind::Column => K::Field,
        NameKind::Alias => K::Variable,
    }
}

/// The names in `texts` that no catalog has, by the bytes of the file.
fn unresolved(texts: &[EmbeddedSql], catalogs: &[Arc<Catalog>]) -> Vec<Unresolved> {
    let Some(first) = catalogs.first() else { return Vec::new() };
    let models: Vec<_> = catalogs.iter().map(|c| (c.driver, &c.model)).collect();
    let defined: Vec<String> = texts.iter().flat_map(|sql| names::created(&sql.text, first.driver)).collect();
    let found = texts.iter().flat_map(|sql| {
        let own = names::unresolved(&sql.text, sql.open, &models, &defined);
        own.into_iter().filter_map(|u| Some(Unresolved { range: sql.in_file(u.range)?, ..u }))
    });
    found.collect()
}

#[derive(Default)]
pub struct Check {
    task: Option<Task<()>>,
    published: bool,
}

/// Checks the file again once its text has rested (`now`: at once).
pub fn schedule(view: &mut DocView, now: bool, cx: &mut Context<DocView>) {
    if !applies(&view.language) || view.read_only {
        return;
    }
    view.sql.task = Some(cx.spawn(async move |this, cx| {
        if !now {
            cx.background_executor().timer(DELAY).await;
        }
        let asked = this.update(cx, |v, cx| {
            let (of, language) = (v.text(cx), v.language.clone());
            let on = inspections::is_on(&inspections::profile_of(&v.backend.effective()), PRODUCER);
            let whole = Some(of.clone()).filter(|t| on && t.len() <= MAX_LENGTH);
            let task = v.backend.call_trusted(cx, move |host, w| async move {
                let Some(text) = whole else { return Ok(Vec::new()) };
                let catalogs = catalogs(&host, &w).await;
                if catalogs.is_empty() {
                    return Ok(Vec::new());
                }
                Ok(unresolved(&texts(&host, &language, &text).await, &catalogs))
            });
            (of, task)
        });
        let Ok((of, task)) = asked else { return };
        let found = task.await.unwrap_or_default();
        this.update(cx, |v, cx| {
            if v.text(cx) != of || found.is_empty() && !v.sql.published {
                return;
            }
            v.sql.published = !found.is_empty();
            let found = found.into_iter().map(|u| diagnostic(u, &of)).collect();
            let path = v.path.clone();
            v.intel.clone().update(cx, |i, cx| i.publish(path, PRODUCER, found, cx));
        })
        .ok();
    }));
}

fn diagnostic(problem: Unresolved, text: &str) -> Diagnostic {
    let at = |byte: usize| {
        let (line, col) = ide_language::django::line_col(text, byte);
        Pos { line, col }
    };
    Diagnostic {
        range: ide_core::Range { start: at(problem.range.start), end: at(problem.range.end) },
        severity: Severity::Warning,
        message: crate::code::analysis::langactions::title(&problem.message),
        source: Some("SQL".into()),
        code: None,
        unnecessary: false,
        deprecated: false,
        server: None,
    }
}

/// Another inspection profile, other data sources, or one of them connected or refreshed.
pub fn on_event(view: &mut DocView, event: &BackendEvent, cx: &mut Context<DocView>) {
    if matches!(
        event,
        BackendEvent::DatabaseRead | BackendEvent::Ide(IdeEvent::SettingsChanged { .. } | IdeEvent::DbSourcesChanged)
    ) {
        schedule(view, true, cx);
    }
}

/// The catalog of the data source `id` may differ from what was read.
pub async fn forget(host: &Host, window: &str, id: &str) {
    if let Ok(root) = host.project_root(window) {
        CATALOGS.lock().await.remove(&(window.to_owned(), root, id.to_owned()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use ide_db::{CompletionColumn, CompletionTable, DbTableKind};

    fn catalog(table: &str, columns: &[&str]) -> Arc<Catalog> {
        let column = |name: &&str| CompletionColumn {
            name: (*name).to_owned(),
            data_type: "text".into(),
            nullable: true,
            primary_key: false,
            has_default: false,
            comment: None,
        };
        let table = CompletionTable {
            schema: "public".into(),
            name: table.into(),
            kind: DbTableKind::Table,
            columns: columns.iter().map(column).collect(),
        };
        let model = CompletionModel { default_schema: "public".into(), tables: vec![table], foreign_keys: Vec::new() };
        Arc::new(Catalog {
            source: "a".into(),
            name: "db".into(),
            database: "a".into(),
            driver: DbDriver::Postgres,
            model,
        })
    }

    fn found(text: &str) -> Vec<EmbeddedSql> {
        ide_language::Syntax::new().embedded_sql(&LanguageId::new("go"), text)
    }

    fn names(marked: &str, catalogs: &[Arc<Catalog>]) -> Vec<String> {
        let at = marked.find('|').unwrap();
        let text = marked.replacen('|', "", 1);
        let texts = found(&text);
        let (sql, own) = texts.iter().find_map(|s| Some((s, s.offset(at)?))).unwrap();
        let (range, names) = options(sql, own, at, catalogs).unwrap();
        names.into_iter().map(|n| format!("{}>{}", &text[range.clone()], n.name)).collect()
    }

    #[test]
    fn columns_complete_in_a_go_string() {
        let book = catalog("book", &["id", "Title"]);
        let raw = "package a\n\nconst q = `SELECT b.i| FROM book b`\n";
        assert_eq!(names(raw, std::slice::from_ref(&book)), ["i>id", "i>\"Title\""]);
        // The quotes of a name are escaped in a string of theirs.
        let quoted = "package a\n\nconst q = \"SELECT \" + x + \", b.| FROM book b\"\n";
        assert_eq!(names(quoted, &[catalog("author", &["name"]), book]), [">id", ">\\\"Title\\\""]);
    }

    /// The file after each name on offer at `|` is accepted; nothing where no name can be.
    fn accepted(language: &str, marked: &str, catalogs: &[Arc<Catalog>]) -> Vec<String> {
        let at = marked.find('|').unwrap();
        let text = marked.replacen('|', "", 1);
        let texts = ide_language::Syntax::new().embedded_sql(&LanguageId::new(language), &text);
        let (sql, own) = texts.iter().find_map(|s| Some((s, s.offset(at)?))).unwrap();
        let (range, names) = options(sql, own, at, catalogs).unwrap_or_default();
        let insert = |n: Name| format!("{}{}{}", &text[..range.start], n.name, &text[range.end..]);
        names.into_iter().filter(|n| n.kind != NameKind::Schema).map(insert).collect()
    }

    #[test]
    fn a_name_is_written_for_the_literal_at_the_caret() {
        let book = [catalog("Book", &["id"])];
        for (language, marked, expected) in [
            ("go", r#"`SELECT id ` + "FROM |""#, r#"`SELECT id ` + "FROM \"Book\"""#),
            ("go", r#"`SELECT id ` + "\nFROM |""#, r#"`SELECT id ` + "\nFROM \"Book\"""#),
            ("go", r#"`SELECT id ` + "FROM a, |""#, r#"`SELECT id ` + "FROM a, \"Book\"""#),
            ("go", r#""SELECT id " + `FROM |`"#, r#""SELECT id " + `FROM "Book"`"#),
            ("go", r#""SELECT id\nFROM |""#, r#""SELECT id\nFROM \"Book\"""#),
            ("go", r#""SELECT \"a\" FROM |""#, r#""SELECT \"a\" FROM \"Book\"""#),
            // The caret is at the end of the first string, not at the start of the next.
            ("go", r#""SELECT id FROM |" + " WHERE id = 1""#, r#""SELECT id FROM \"Book\"" + " WHERE id = 1""#),
            ("rust", r##"sqlx::query(r#"SELECT id FROM |"#)"##, r##"sqlx::query(r#"SELECT id FROM "Book""#)"##),
            (
                "kotlin",
                r#"db.resultQuery("""select id """ + "from |")"#,
                r#"db.resultQuery("""select id """ + "from \"Book\"")"#,
            ),
            (
                "kotlin",
                r#"db.resultQuery("select id " + """from | """)"#,
                r#"db.resultQuery("select id " + """from "Book" """)"#,
            ),
        ] {
            let file = |value: &str| match language {
                "go" => format!("package a\n\nconst q = {value}\n"),
                "rust" => format!("fn f() {{\n    {value};\n}}\n"),
                _ => format!("val rows = {value}\n"),
            };
            assert_eq!(accepted(language, &file(marked), &book), [file(expected)], "{marked}");
        }
    }

    #[test]
    fn a_name_in_two_literals_is_not_completed() {
        let book = [catalog("book", &["id"])];
        for value in [r#""SELECT id FROM bo" + "o|""#, r#"`SELECT id FROM bo` + "o|""#] {
            let text = format!("package a\n\nconst q = {value}\n");
            assert!(accepted("go", &text, &book).is_empty(), "{value}");
        }
        let whole = "package a\n\nconst q = \"SELECT id \" + \"FROM bo|\"\n";
        assert_eq!(accepted("go", whole, &book), ["package a\n\nconst q = \"SELECT id \" + \"FROM book\"\n"]);
    }

    #[test]
    fn unresolved_names_are_found_in_the_file() {
        let text = "package a\n\nconst c = `b.id, b.titel`\n\nconst q = `SELECT ` + c + ` FROM book b WHERE b.nme = 1`\n\n\
                    const made = `CREATE TABLE extra (id int)`\n\nconst r = \"SELECT id\\nFROM bok\"\n\nconst s = `SELECT id FROM extra`\n";
        let found = unresolved(&found(text), &[catalog("book", &["id", "title"])]);
        let found: Vec<_> = found.iter().map(|u| (&text[u.range.clone()], u.message.as_str())).collect();
        assert_eq!(found, [("nme", "Unresolved column 'nme' of table 'book'"), ("bok", "Unresolved table 'bok'")]);
    }

    #[test]
    fn kotlin_calls_are_checked_and_completed() {
        let kotlin = |text: &str| ide_language::Syntax::new().embedded_sql(&LanguageId::new("kotlin"), text);
        let book = [catalog("book", &["id", "title"])];
        let raw = "\"\"\"";
        let problems = |sql: &str| {
            let text = format!("import org.jooq.DSLContext\n\nval rows = dsl.fetch({sql})\n");
            let found = unresolved(&kotlin(&text), &book);
            found.iter().map(|u| text[u.range.clone()].to_owned()).collect::<Vec<_>>()
        };
        for (sql, expected) in [
            ("\"select b.titel from book b\"".to_owned(), &["titel"][..]),
            ("\"select id from bok\"".to_owned(), &["bok"]),
            (format!("{raw}\n    select b.titel\n    from book b\n    {raw}.trimIndent()"), &["titel"]),
            (format!("{raw}\n    |select b.titel\n    |from book b\n    {raw}.trimMargin()"), &["titel"]),
            (format!("{raw}select b.titel {raw}.trimIndent() + \"from book b\""), &["titel"]),
            ("\"select b.titel from book b where b.id = ${id + 1}\"".to_owned(), &["titel"]),
            // What is joined in may name the table or the rest of the name.
            ("\"select id from $table\"".to_owned(), &[]),
            ("\"select id from bok_$year\"".to_owned(), &[]),
            ("\"select b.${column}_id from book b\"".to_owned(), &[]),
            ("\"$with select id from recent\"".to_owned(), &[]),
            (format!("{raw}select id from recent {raw}.trimIndent() + where"), &[]),
            (format!("with + {raw}select id from recent{raw}.trimIndent()"), &[]),
            ("\"select id from {0}\", table".to_owned(), &[]),
            ("\"select b.id from book b where b.title = ?\", title".to_owned(), &[]),
        ] {
            assert_eq!(problems(&sql), expected, "{sql}");
        }

        let marked =
            format!("val rows = db.resultQuery({raw}\n    select b.t|\n    from book b\n    {raw}.trimIndent())\n");
        let at = marked.find('|').unwrap();
        let text = marked.replacen('|', "", 1);
        let texts = kotlin(&text);
        let own = texts[0].offset(at).unwrap();
        let (range, names) = options(&texts[0], own, at, &book).unwrap();
        assert_eq!(&text[range], "t");
        assert!(names.iter().any(|n| n.name == "title"));
    }

    #[test]
    fn the_inspection_is_in_the_settings() {
        let builtin = inspections::BUILTINS.iter().find(|b| b.producer == PRODUCER);
        assert_eq!(builtin.map(|b| b.id), Some("builtin:sql-unresolved"));
    }
}
