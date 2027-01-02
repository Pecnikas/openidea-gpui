use super::*;
use core::prelude::v1::test;

#[derive(serde::Deserialize)]
struct Sample {
    driver: String,
    /// As a code style scheme holds it; case is kept where it says nothing.
    style: serde_json::Value,
    input: String,
    output: String,
}

fn dialect(name: &str) -> Dialect {
    match name {
        "duckdb" => Dialect::Duckdb,
        name => Dialect::Db(serde_json::from_value(name.into()).unwrap()),
    }
}

fn formatted(text: &str, dialect: Dialect, style: &Style) -> String {
    let mut out: Vec<u16> = text.encode_utf16().collect();
    for e in format(text, dialect, None, style).into_iter().rev() {
        out.splice(e.from as usize..e.to as usize, e.insert.encode_utf16());
    }
    String::from_utf16(&out).unwrap()
}

/// The layouts of every dialect and option: what goes in, and what comes out.
#[test]
fn statements_are_laid_out_as_their_style_says() {
    let cases: Vec<Sample> = serde_json::from_str(include_str!("../../format/cases.json")).unwrap();
    let mut wrong = Vec::new();
    for case in &cases {
        let own: LanguageCodeStyle = serde_json::from_value(case.style.clone()).unwrap();
        let mut style = Style::of(&own, 120);
        if own.keyword_case.is_none() {
            style.keywords = Case::Keep;
        }
        let out = formatted(&case.input, dialect(&case.driver), &style);
        if out != case.output {
            wrong.push(format!(
                "{} {}\n{}\n-- expected\n{}\n-- got\n{out}",
                case.driver, case.style, case.input, case.output
            ));
        }
    }
    assert!(wrong.is_empty(), "{} of {}\n\n{}", wrong.len(), cases.len(), wrong.join("\n\n"));
}

#[test]
fn only_the_statements_in_the_range_change_and_offsets_are_utf16() {
    let sql = "select '\u{1f600}';\n\nselect   1;\nselect 2;";
    let sqlite = Dialect::Db(DbDriver::Sqlite);
    let edit = Edit { from: 14, to: 25, insert: "select 1;".into() };
    assert_eq!(
        format(sql, sqlite, None, &Style::default()),
        std::slice::from_ref(&edit),
        "the others are laid out already"
    );
    assert_eq!(format(sql, sqlite, Some(24..24), &Style::default()), [edit]);
    assert_eq!(format(sql, sqlite, Some(0..5), &Style::default()), []);
}

#[test]
fn a_scheme_without_sql_options_writes_keywords_in_capitals() {
    let style = Style::of(&LanguageCodeStyle::default(), 100);
    assert_eq!(style, Style { keywords: Case::Upper, margin: 100, ..Style::default() });
}
