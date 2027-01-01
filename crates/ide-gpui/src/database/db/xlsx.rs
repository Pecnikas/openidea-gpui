//! An Excel workbook with one sheet. Numbers and dates are written as such where Excel keeps them exactly; every
//! other value is text, so nothing is rounded and no value is run as a formula.

use super::{booleans, heatmap::numeric};
use crate::app::locale;
use ide_core::{IdeError, IdeResult};
use ide_db::{DbDriver, QueryResult};
use std::io::Write;

/// Excel's own limits; it repairs or refuses a file that goes over them.
const MAX_ROWS: usize = 1_048_576;
const MAX_COLUMNS: usize = 16_384;
const MAX_CELL: usize = 32_767;

/// Positions in the `cellXfs` of [`styles`].
const HEADER: usize = 1;
const DATE: usize = 2;
const DATE_TIME: usize = 3;
const DATE_TIME_MS: usize = 4;
const INTEGER: usize = 5;

#[derive(Debug, PartialEq)]
enum Value {
    Text,
    Number,
    /// Excel's day number and the style that shows it.
    Date(f64, usize),
}

/// Whether Excel shows this number with all its digits: it keeps 15.
fn fits(value: &str, type_name: &str) -> bool {
    let unsigned = value.strip_prefix('-').unwrap_or(value);
    let (mantissa, exponent) = match unsigned.find(['e', 'E']) {
        Some(at) => (&unsigned[..at], Some(&unsigned[at + 1..])),
        None => (unsigned, None),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let (whole, fraction) = mantissa.split_once('.').map_or((mantissa, None), |(w, f)| (w, Some(f)));
    let written = digits(whole)
        && (whole.len() == 1 || !whole.starts_with('0'))
        && fraction.is_none_or(digits)
        && exponent.is_none_or(|e| digits(e.strip_prefix(['+', '-']).unwrap_or(e)));
    if !written || !value.parse::<f64>().is_ok_and(f64::is_finite) {
        return false;
    }
    // Binary floating point already, like Excel's own numbers.
    let name = type_name.to_ascii_lowercase();
    if ["float", "double", "real"].iter().any(|t| name.contains(t)) {
        return true;
    }
    let significant: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    significant.trim_start_matches('0').len() <= 15
}

/// A date or a time without a zone as Excel's day number; `None` when Excel can't hold it exactly.
fn date(value: &str) -> Option<Value> {
    fn part<T: std::str::FromStr>(s: &str, len: usize) -> Option<T> {
        (s.len() == len && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok())?
    }
    let (day, time) = match value.split_once([' ', 'T']) {
        Some((day, time)) => (day, Some(time)),
        None => (value, None),
    };
    let mut parts = day.split('-');
    let (y, m, d): (i16, i8, i8) = (part(parts.next()?, 4)?, part(parts.next()?, 2)?, part(parts.next()?, 2)?);
    if parts.next().is_some() {
        return None;
    }
    let day = jiff::civil::Date::new(y, m, d).ok()?;
    // Excel counts a 29 February 1900, so what is before 1 March 1900 is a day off.
    let serial = i64::from(jiff::civil::date(1899, 12, 30).until(day).ok()?.get_days());
    if serial < 61 {
        return None;
    }
    let Some(time) = time else { return Some(Value::Date(serial as f64, DATE)) };
    let mut parts = time.split(':');
    let (hours, minutes): (i64, i64) = (part(parts.next()?, 2)?, part(parts.next()?, 2)?);
    let (seconds, fraction) = parts.next().map_or(("00", ""), |s| s.split_once('.').unwrap_or((s, "")));
    let seconds: i64 = part(seconds, 2)?;
    let fraction = fraction.trim_end_matches('0');
    if parts.next().is_some() || hours > 23 || minutes > 59 || seconds > 59 || fraction.len() > 3 {
        return None;
    }
    let ms: i64 = part(&format!("{fraction:0<3}"), 3)?;
    let of_day = ((hours * 60 + minutes) * 60 + seconds) * 1000 + ms;
    let style = if ms > 0 { DATE_TIME_MS } else { DATE_TIME };
    Some(Value::Date((serial * 86_400_000 + of_day) as f64 / 86_400_000., style))
}

fn classify(value: &str, type_name: &str) -> Value {
    if numeric(type_name) && fits(value, type_name) {
        return Value::Number;
    }
    let name = type_name.to_ascii_lowercase();
    let dated = name.contains("date") || name.contains("timestamp");
    dated.then(|| date(value)).flatten().unwrap_or(Value::Text)
}

/// A column's letters: 0 is A, 26 is AA.
fn column_name(col: usize) -> String {
    let mut name = Vec::new();
    let mut n = col + 1;
    while n > 0 {
        name.push(b'A' + ((n - 1) % 26) as u8);
        n = (n - 1) / 26;
    }
    name.iter().rev().map(|b| char::from(*b)).collect()
}

/// Text for XML; a character XML can't hold is written as Office writes it, `_x0007_`.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, c) in text.char_indices() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            // Text that already looks like such an escape would otherwise be read as one.
            '_' => {
                let rest = &text.as_bytes()[i + 1..];
                let escaped = rest.len() >= 6
                    && matches!(rest[0], b'x' | b'X')
                    && rest[1..5].iter().all(u8::is_ascii_hexdigit)
                    && rest[5] == b'_';
                out.push_str(if escaped { "_x005F_" } else { "_" });
            }
            '\t' | '\n' => out.push(c),
            c if c < ' ' || matches!(c, '\u{fffe}' | '\u{ffff}') => out.push_str(&format!("_x{:04X}_", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn text_cell(at: &str, text: &str, style: Option<usize>) -> String {
    let style = style.map(|s| format!(" s=\"{s}\"")).unwrap_or_default();
    format!("<c r=\"{at}\"{style} t=\"inlineStr\"><is><t xml:space=\"preserve\">{}</t></is></c>", escape(text))
}

/// A name Excel accepts for a sheet: at most 31 characters, none of `[]:*?/\`, no quote at either end.
fn sheet_name(table: &str) -> String {
    let allowed = |c: char| if c.is_control() || "[]:*?/\\".contains(c) { '_' } else { c };
    let (mut name, mut units) = (String::new(), 0);
    for c in table.chars().map(allowed) {
        units += c.len_utf16();
        if units > 31 {
            break;
        }
        name.push(c);
    }
    let name = name.trim_matches('\'').trim();
    // Excel keeps "History" for itself.
    if name.is_empty() || name.eq_ignore_ascii_case("history") { "Sheet1".into() } else { name.into() }
}

const HEAD: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";
const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const PACKAGE: &str = "http://schemas.openxmlformats.org/package/2006";
const DOCUMENT: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const OFFICE: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml";

fn styles() -> String {
    let format = |number: usize, font: usize| {
        format!(
            "<xf numFmtId=\"{number}\" fontId=\"{font}\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyNumberFormat=\"1\" applyFont=\"1\"/>"
        )
    };
    let formats = [format(0, 0), format(0, 1), format(164, 0), format(165, 0), format(166, 0), format(1, 0)];
    format!(
        "{HEAD}<styleSheet xmlns=\"{MAIN}\">\
         <numFmts count=\"3\"><numFmt numFmtId=\"164\" formatCode=\"yyyy\\-mm\\-dd\"/>\
         <numFmt numFmtId=\"165\" formatCode=\"yyyy\\-mm\\-dd\\ hh:mm:ss\"/>\
         <numFmt numFmtId=\"166\" formatCode=\"yyyy\\-mm\\-dd\\ hh:mm:ss.000\"/></numFmts>\
         <fonts count=\"2\"><font><sz val=\"11\"/><name val=\"Calibri\"/></font>\
         <font><b/><sz val=\"11\"/><name val=\"Calibri\"/></font></fonts>\
         <fills count=\"2\"><fill><patternFill patternType=\"none\"/></fill>\
         <fill><patternFill patternType=\"gray125\"/></fill></fills>\
         <borders count=\"1\"><border><left/><right/><top/><bottom/><diagonal/></border></borders>\
         <cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs>\
         <cellXfs count=\"6\">{}</cellXfs>\
         <cellStyles count=\"1\"><cellStyle name=\"Normal\" xfId=\"0\" builtinId=\"0\"/></cellStyles></styleSheet>",
        formats.concat()
    )
}

/// Room for the values of the first rows: East Asian characters take two places.
fn width<'a>(values: impl Iterator<Item = &'a str>) -> usize {
    let wide = |c: char| 1 + usize::from(('\u{2e80}'..='\u{ffdc}').contains(&c));
    let line = |v: &str| v.lines().next().unwrap_or_default().chars().take(60).map(wide).sum::<usize>();
    values.map(line).max().unwrap_or(0).clamp(8, 60) + 2
}

/// `result` as the grid shows it, with a header row, on a sheet named after `table`.
pub fn workbook(driver: DbDriver, result: &QueryResult, table: &str) -> IdeResult<Vec<u8>> {
    let too_much = |text: &str, limit: usize| IdeError::invalid(locale::message(text, "limit", &limit.to_string()));
    if result.rows.len() + 1 > MAX_ROWS {
        return Err(too_much("An Excel sheet holds at most {limit} rows", MAX_ROWS));
    }
    if result.columns.len() > MAX_COLUMNS {
        return Err(too_much("An Excel sheet holds at most {limit} columns", MAX_COLUMNS));
    }
    let broken = |e: &dyn std::fmt::Display| IdeError::internal(e.to_string());
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default().large_file(false);
    let part = |name: &str, kind: &str| format!("<Override PartName=\"{name}\" ContentType=\"{OFFICE}.{kind}+xml\"/>");
    let relation = |id: usize, kind: &str, target: &str| {
        format!("<Relationship Id=\"rId{id}\" Type=\"{DOCUMENT}/{kind}\" Target=\"{target}\"/>")
    };
    let files = [
        (
            "[Content_Types].xml",
            format!(
                "{HEAD}<Types xmlns=\"{PACKAGE}/content-types\">\
                 <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
                 <Default Extension=\"xml\" ContentType=\"application/xml\"/>{}{}{}</Types>",
                part("/xl/workbook.xml", "sheet.main"),
                part("/xl/worksheets/sheet1.xml", "worksheet"),
                part("/xl/styles.xml", "styles")
            ),
        ),
        (
            "_rels/.rels",
            format!(
                "{HEAD}<Relationships xmlns=\"{PACKAGE}/relationships\">{}</Relationships>",
                relation(1, "officeDocument", "xl/workbook.xml")
            ),
        ),
        (
            "xl/workbook.xml",
            format!(
                "{HEAD}<workbook xmlns=\"{MAIN}\" xmlns:r=\"{DOCUMENT}\"><sheets>\
                 <sheet name=\"{}\" sheetId=\"1\" r:id=\"rId1\"/></sheets></workbook>",
                escape(&sheet_name(table))
            ),
        ),
        (
            "xl/_rels/workbook.xml.rels",
            format!(
                "{HEAD}<Relationships xmlns=\"{PACKAGE}/relationships\">{}{}</Relationships>",
                relation(1, "worksheet", "worksheets/sheet1.xml"),
                relation(2, "styles", "styles.xml")
            ),
        ),
        ("xl/styles.xml", styles()),
    ];
    for (name, text) in files {
        zip.start_file(name, options).map_err(|e| broken(&e))?;
        zip.write_all(text.as_bytes())?;
    }

    zip.start_file("xl/worksheets/sheet1.xml", options).map_err(|e| broken(&e))?;
    let names: Vec<String> = (0..result.columns.len()).map(column_name).collect();
    let mut head = format!(
        "{HEAD}<worksheet xmlns=\"{MAIN}\"><sheetViews><sheetView workbookViewId=\"0\">\
         <pane ySplit=\"1\" topLeftCell=\"A2\" activePane=\"bottomLeft\" state=\"frozen\"/></sheetView></sheetViews>"
    );
    if !names.is_empty() {
        head.push_str("<cols>");
        for (i, c) in result.columns.iter().enumerate() {
            let shown = result.rows.iter().take(100).filter_map(|r| r.get(i)?.as_deref());
            let (n, w) = (i + 1, width(shown.chain([c.name.as_str()])));
            head.push_str(&format!("<col min=\"{n}\" max=\"{n}\" width=\"{w}\" customWidth=\"1\"/>"));
        }
        head.push_str("</cols>");
    }
    head.push_str("<sheetData><row r=\"1\">");
    for (name, c) in names.iter().zip(&result.columns) {
        head.push_str(&text_cell(&format!("{name}1"), &c.name, Some(HEADER)));
    }
    head.push_str("</row>");
    zip.write_all(head.as_bytes())?;
    for (i, row) in result.rows.iter().enumerate() {
        let n = i + 2;
        let mut out = format!("<row r=\"{n}\">");
        for ((name, c), value) in names.iter().zip(&result.columns).zip(row) {
            let Some(value) = value else { continue };
            let value = booleans::shown(driver, &c.type_name, value);
            let at = format!("{name}{n}");
            match classify(value, &c.type_name) {
                Value::Number => {
                    // Excel's General format turns a whole number of more than 11 digits into 1.23E+11.
                    let digits = value.strip_prefix('-').unwrap_or(value);
                    let long = digits.len() > 11 && digits.bytes().all(|b| b.is_ascii_digit());
                    let style = if long { format!(" s=\"{INTEGER}\"") } else { String::new() };
                    out.push_str(&format!("<c r=\"{at}\"{style}><v>{value}</v></c>"));
                }
                Value::Date(serial, style) => out.push_str(&format!("<c r=\"{at}\" s=\"{style}\"><v>{serial}</v></c>")),
                Value::Text if value.encode_utf16().count() > MAX_CELL => {
                    return Err(IdeError::invalid(locale::messages(
                        "Cell {cell} is too long for Excel, which allows {limit} characters in a cell",
                        &[("cell", &at), ("limit", &MAX_CELL.to_string())],
                    )));
                }
                Value::Text => out.push_str(&text_cell(&at, value, None)),
            }
        }
        out.push_str("</row>");
        zip.write_all(out.as_bytes())?;
    }
    zip.write_all(b"</sheetData></worksheet>")?;
    Ok(zip.finish().map_err(|e| broken(&e))?.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use std::io::Read;

    fn result(columns: &[(&str, &str)], rows: Vec<Vec<Option<&str>>>) -> QueryResult {
        let columns: Vec<_> = columns.iter().map(|(n, t)| serde_json::json!({"name": n, "typeName": t})).collect();
        serde_json::from_value(serde_json::json!({
            "columns": columns, "rows": rows, "affected": null, "elapsedMs": 0.0, "executionMs": 0.0, "hasMore": false,
            "statement": "", "truncated": [],
        }))
        .unwrap()
    }

    fn file(bytes: Vec<u8>, name: &str) -> String {
        let mut text = String::new();
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        zip.by_name(name).unwrap().read_to_string(&mut text).unwrap();
        text
    }

    const SHEET: &str = "xl/worksheets/sheet1.xml";

    #[test]
    fn numbers_and_dates_are_written_as_such_and_everything_else_as_text() {
        let r = result(
            &[("id", "bigint"), ("total", "numeric(12,2)"), ("note", "text"), ("day", "date"), ("paid", "bool")],
            vec![
                vec![Some("1"), Some("19.50"), Some("=1+1"), Some("2026-12-24"), Some("t")],
                vec![Some("9223372036854775807"), None, Some("a <b> & \"c\"\u{7}\r\n_x0041_"), None, None],
            ],
        );
        let bytes = workbook(DbDriver::Postgres, &r, "a/b[c]").unwrap();
        assert!(file(bytes.clone(), "xl/workbook.xml").contains("<sheet name=\"a_b_c_\""));
        let xml = file(bytes, SHEET);
        for expected in [
            "<c r=\"A1\" s=\"1\" t=\"inlineStr\"><is><t xml:space=\"preserve\">id</t></is></c>",
            "<c r=\"A2\"><v>1</v></c><c r=\"B2\"><v>19.50</v></c>",
            "<c r=\"C2\" t=\"inlineStr\"><is><t xml:space=\"preserve\">=1+1</t></is></c>",
            "<c r=\"D2\" s=\"2\"><v>46380</v></c>",
            "<t xml:space=\"preserve\">true</t>",
            "<t xml:space=\"preserve\">9223372036854775807</t>",
            "a &lt;b&gt; &amp; &quot;c&quot;_x0007__x000D_\n_x005F_x0041_",
        ] {
            assert!(xml.contains(expected), "{expected}\n{xml}");
        }
        assert!(!xml.contains("r=\"B3\""));
    }

    #[test]
    fn values_excel_would_change_stay_text() {
        for (type_name, value, expected) in [
            ("numeric(38,19)", "1.0000000000000000002", "text"),
            ("bigint", "1234567890123456", "text"),
            ("bigint", "123456789012345", "number"),
            ("int zerofill", "007", "text"),
            ("double precision", "0.30000000000000004", "number"),
            ("double precision", "NaN", "text"),
            ("varchar(20)", "42", "text"),
            ("timestamp", "2026-12-24 10:30:00.125", "date"),
            ("timestamp", "2026-12-24 10:30:00.123456", "text"),
            ("timestamp with time zone", "2026-12-24 10:30:00+05:30", "text"),
            ("date", "1899-12-31", "text"),
            ("date", "2026-02-30", "text"),
            ("text", "2026-12-24", "text"),
        ] {
            let kind = match classify(value, type_name) {
                Value::Text => "text",
                Value::Number => "number",
                Value::Date(..) => "date",
            };
            assert_eq!(kind, expected, "{type_name} {value}");
        }
        assert_eq!(classify("2026-12-24 12:00:00", "timestamp"), Value::Date(46380.5, DATE_TIME));
        assert_eq!(classify("1900-03-01", "date"), Value::Date(61., DATE));
        assert_eq!(classify("2024-02-29", "date"), Value::Date(45351., DATE));
    }

    #[test]
    fn what_a_sheet_cannot_hold_is_refused() {
        let long = "x".repeat(MAX_CELL + 1);
        let e = workbook(DbDriver::Sqlite, &result(&[("a", "text")], vec![vec![Some(&long)]]), "t").unwrap_err();
        assert!(e.message.contains("A2"), "{}", e.message);
        let wide = vec![("a", "text"); MAX_COLUMNS + 1];
        assert!(workbook(DbDriver::Sqlite, &result(&wide, vec![]), "t").is_err());
    }

    #[test]
    fn columns_and_sheets_are_named_as_excel_does() {
        assert_eq!([0, 25, 26, 701, 702, 16_383].map(column_name), ["A", "Z", "AA", "ZZ", "AAA", "XFD"]);
        assert_eq!(sheet_name("'quoted'"), "quoted");
        assert_eq!(sheet_name(&"t".repeat(40)).len(), 31);
        assert_eq!([sheet_name(""), sheet_name("History")], ["Sheet1", "Sheet1"]);
    }
}
