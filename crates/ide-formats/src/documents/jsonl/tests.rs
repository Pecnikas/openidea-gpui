use super::*;
use crate::schema::Schema;
use std::sync::Arc;

const NEVER: &dyn Fn() -> bool = &|| false;

fn found(records: &Records, text: &str) -> Vec<String> {
    let lines = Text::new(text);
    let shown = |(line, p): (usize, &Problem)| {
        let at = lines.start(line) + p.span.start..lines.start(line) + p.span.end;
        let mark = if p.severity == Severity::Hint { "hint " } else { "" };
        format!("{mark}{}: {}: {}", line + 1, &text[at], p.message)
    };
    records.problems().map(shown).collect()
}

fn problems(text: &str) -> Vec<String> {
    let mut records = Records::default();
    assert!(records.check(&Text::new(text), None, NEVER));
    found(&records, text)
}

#[test]
fn every_line_is_a_document() {
    for text in [
        "",
        "\n",
        "{\"a\": 1}\n{\"b\": [1, 2]}\n",
        "{\"a\": 1}\n\n  \n\"text\"\n3\nnull\n[true]",
        "{\"a\": 1}\r\n\r\n{\"b\": 2}\r\n",
        "\u{feff}{\"имя\": \"Жар-птица\"}\r\n{\"имя\": \"🦊\\ud83e\\udd8a\"}\r\n",
        "{\"a\": \"\u{2028}\u{85}\"}\n",
    ] {
        assert_eq!(problems(text), [""; 0], "{text:?}");
    }
}

#[test]
fn a_mistake_stays_on_its_line() {
    let long = format!("{{\"a\": {}}}", "[".repeat(150) + &"]".repeat(150));
    for (line, expected) in [
        ("{\"a\": 1,}", "2: ,: Trailing comma."),
        ("{\"a\": 1} {\"b\": 2}", "2: {: A line holds one record: this one belongs on the next line."),
        ("{\"a\": 1}{\"b\": 2}{\"c\": 3}", "2: {: A line holds one record: this one belongs on the next line."),
        ("{\"a\": 1},", "2: ,: Records are not separated by commas."),
        ("{\"a\": 1} конец", "2: конец: A line holds one record, and nothing after it."),
        ("{\"a\": 1} // note", "2: // note: Comments are not permitted in JSON."),
        ("// note", "2: // note: Comments are not permitted in JSON."),
        ("# заметка", "2: #: Value expected."),
        ("\u{a0}", "2: \u{a0}: Unexpected"),
        ("{\"a\": 1, \"a\": 2}", "2: \"a\": Duplicate key \"a\"."),
        ("{\"a\": 1", "2: {: Unclosed `{`: `}` expected."),
        ("{\"ключ\": \"без конца", "2: \"без конца: Unclosed string."),
        ("{'a': 1}", "2: 'a': Property names take double quotes in JSON."),
        ("}", "2: }: Value expected."),
        (&long, ""),
    ] {
        for end in ["\n", "\r\n"] {
            let text = format!("{{\"b\": 1}}{end}{line}{end}{{\"b\": 2}}{end}");
            let found = problems(&text);
            assert!(found.len() <= 2 && found.iter().all(|f| f.starts_with("2: ")), "{line}: {found:?}");
            assert!(found.first().map_or("", |f| f).starts_with(expected), "{line}: {found:?}, wanted {expected}");
            assert_eq!(found.is_empty(), expected.is_empty(), "{line}");
        }
    }
}

#[test]
fn a_value_over_several_lines_is_one_problem() {
    let text = "{\"a\": 1}\n{\n  \"b\": [\n    1\n  ]\n}\n{\"c\": }\n";
    assert_eq!(
        problems(text),
        ["2: {: This value takes 5 lines: a record of JSON Lines takes one.", "7: :: Value expected."]
    );
    // One that is never closed leaves the lines after it alone.
    assert_eq!(problems("{\"a\": [1\n{\"b\": 2}\n{\"c\": 3}\n").len(), 2);
}

#[test]
fn the_record_being_written_is_no_error() {
    let text = "{\"a\": 1}\n{\"msg\": \"при";
    assert_eq!(problems(text), ["hint 2: {\"msg\": \"при: The last record is not complete yet."]);
    // What is wrong already will not get better, and a line that has ended is as long as it gets.
    assert_eq!(problems("{\"a\": 1}\n{\"b\": x, ").len(), 1);
    assert!(!problems("{\"a\": 1}\n{\"b\": x, ")[0].starts_with("hint"));
    assert!(!problems("{\"msg\": \"a\n")[0].starts_with("hint"));
}

/// The edit that turns `from..to` into `new`, in lines, as an editor reports it.
fn edit(text: &mut String, records: &mut Records, range: Range<usize>, new: &str) {
    let line = |text: &str, at: usize| text[..at].matches('\n').count();
    let (first, last) = (line(text, range.start), line(text, range.end));
    text.replace_range(range, new);
    records.edited(first, last, first + new.matches('\n').count());
}

/// After any edits the problems are those of a file read anew.
#[test]
fn edits_leave_what_a_new_reading_finds() {
    let parts = [
        "{\"a\": 1}",
        "\n",
        "{",
        "}",
        "[",
        "]",
        "\"ж",
        "\"",
        ",",
        "{\"a\": 1,}\n",
        "\n\n",
        " ",
        "{\n\"b\":\n2}\n",
        "]\n}",
        "",
    ];
    let mut seed = 7u64;
    let mut random = |below: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as usize % below.max(1)
    };
    for round in 0..300 {
        let mut text: String = (0..12).map(|_| parts[random(parts.len())]).collect();
        let mut records = Records::default();
        assert!(records.check(&Text::new(&text), None, NEVER));
        for step in 0..12 {
            // Several edits may come before a check.
            for _ in 0..=random(3) {
                let mut at = [random(text.len() + 1), random(text.len() + 1)];
                at.sort_unstable();
                if random(2) == 0 {
                    at[1] = at[0];
                }
                let at = at.map(|a| (0..=a).rev().find(|i| text.is_char_boundary(*i)).unwrap());
                edit(&mut text, &mut records, at[0]..at[1], parts[random(parts.len())]);
            }
            assert!(records.check(&Text::new(&text), None, NEVER));
            assert_eq!(found(&records, &text), problems(&text), "round {round}, step {step}: {text:?}");
        }
    }
}

/// Counts the lines that are read.
struct Counted<'t>(Text<'t>, std::cell::Cell<usize>);

impl Lines for Counted<'_> {
    fn count(&self) -> usize {
        self.0.count()
    }

    fn from(&self, line: usize) -> Box<dyn Iterator<Item = Cow<'_, str>> + '_> {
        Box::new(self.0.from(line).inspect(|_| self.1.set(self.1.get() + 1)))
    }

    fn at_byte(&self, byte: usize) -> usize {
        self.0.at_byte(byte)
    }
}

#[test]
fn only_the_lines_of_an_edit_are_read_again() {
    let mut text = "{\"a\": 1}\n".repeat(10_000);
    let mut records = Records::default();
    records.check(&Text::new(&text), None, NEVER);
    edit(&mut text, &mut records, 900..900, "{\"b\": }\n");
    let counted = Counted(Text::new(&text), Default::default());
    assert!(records.check(&counted, None, NEVER));
    assert!(counted.1.get() <= 3, "{}", counted.1.get());
    assert_eq!(found(&records, &text), ["101: :: Value expected."]);
    // A log that grows: its new lines.
    let end = text.len();
    edit(&mut text, &mut records, end..end, "{\"c\": 1}\n{\"d");
    let counted = Counted(Text::new(&text), Default::default());
    records.check(&counted, None, NEVER);
    assert!(counted.1.get() <= 3, "{}", counted.1.get());
    assert_eq!(found(&records, &text).len(), 2);
}

#[test]
fn the_beginning_of_a_file_is_checked_without_its_end() {
    let good = "{\"a\": 1}\n";
    // The value goes on in what is not there.
    let text = format!("{{\"b\": }}\n{}[1,\n", good.repeat(100_000));
    let beginning = |text: &str| {
        let mut records = Records::default();
        assert!(records.check_beginning(&Text::new(text), text.len(), None, NEVER));
        (found(&records, text), records.stopped().unwrap())
    };
    let (problems, (line, why)) = beginning(&text);
    assert_eq!((problems, why), (vec!["1: :: Value expected.".to_owned()], Stopped::Size));
    assert!((60_000..100_000).contains(&line), "{line}");
    // Less than a line was read, or a few.
    assert_eq!(beginning(""), (Vec::new(), (0, Stopped::Size)));
    assert_eq!(beginning(good), (Vec::new(), (1, Stopped::Size)));
}

#[test]
fn a_long_file_is_read_up_to_a_limit_and_says_so() {
    let line = "{\"a\": 1}\n";
    let mut text = format!("{}{{\"b\": }}\n", line.repeat(1000));
    let mut records = Records::default();
    assert!(records.check_within(&Text::new(&text), None, NEVER, 90));
    assert_eq!((records.problems().count(), records.stopped()), (0, Some((11, Stopped::Size))));
    assert!(records.stop_notice(false).unwrap().1.message.contains("the first 100 MB"));
    // What moves below the limit is read then.
    edit(&mut text, &mut records, 0..line.len() * 995, "");
    assert!(records.check_within(&Text::new(&text), None, NEVER, 90));
    assert_eq!((found(&records, &text), records.stopped()), (vec!["6: :: Value expected.".to_owned()], None));

    // Something else altogether, like a program in a `.jsonl`.
    let mut text = "let a = 1;\n".repeat(5000);
    let mut records = Records::default();
    records.check(&Text::new(&text), None, NEVER);
    assert_eq!((records.problems().count(), records.stopped()), (1000, Some((1000, Stopped::Problems))));
    // As problems go, the reading goes on.
    edit(&mut text, &mut records, 0..11 * 4500, "");
    records.check(&Text::new(&text), None, NEVER);
    assert_eq!((records.problems().count(), records.stopped()), (500, None));
}

#[test]
fn a_cancelled_check_says_so() {
    assert!(!Records::default().check(&Text::new("{}\n{\n"), None, &|| true));
}

fn schema() -> Arc<Schema> {
    let value = serde_json::json!({
        "type": "object",
        "required": ["id"],
        "properties": {
            "id": { "type": "integer", "description": "The number of the event" },
            "level": { "enum": ["debug", "info"] },
        }
    });
    let value = Arc::new(value);
    Arc::new(Schema::load("https://example.com/e.json", &mut |_| Some(value.clone())).unwrap())
}

#[test]
fn a_schema_describes_each_record() {
    let schema = schema();
    let pick = |_: &Node| Some(schema.clone());
    let text = "{\"id\": 1}\n{\"id\": \"ж\"}\n\n{\"level\": \"info\"}\n{\"id\": \n{\"id\": 2, \"level\": \"x\"}\n";
    let mut records = Records::default();
    assert!(records.check(&Text::new(text), Some(&pick), NEVER));
    let found = found(&records, text);
    assert_eq!(found[0], "2: \"ж\": Incorrect type. Expected \"integer\".");
    assert!(found[1].starts_with("4: ") && found[1].ends_with("Missing property \"id\"."), "{found:?}");
    assert!(found.iter().filter(|f| f.starts_with("5: ")).count() > 0 && found.last().unwrap().starts_with("6: \"x\""));
}

fn completed(text: &str, pick: Pick<'_>) -> Vec<(String, String)> {
    let at = text.find('|').unwrap();
    let text = text.replacen('|', "", 1);
    let apply = |i: Item| {
        assert!(text.get(i.replace.clone()).is_some());
        (i.label, i.insert)
    };
    complete(&text, at, pick).into_iter().map(apply).collect()
}

#[test]
fn keys_come_from_other_records() {
    let none = |_: &Node| None;
    let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
    let text = "{\"id\": 1, \"имя\": \"a\", \"user\": {\"mail\": \"x\"}}\r\n{\"id\": 2, |}\r\n{\"tags\": [], \"id\": 3}\r\nоборвано {\r\n";
    assert_eq!(
        completed(text, &none),
        [pair("имя", "\"имя\": \"$1\""), pair("user", "\"user\": {$1}"), pair("tags", "\"tags\": [$1]")]
    );
    // In nested objects, and in lists of them.
    let text = "{\"user\": {\"mail\": \"x\", \"id\": 1}}\n{\"user\": {\"|\"}}";
    assert_eq!(completed(text, &none).iter().map(|i| i.0.as_str()).collect::<Vec<_>>(), ["mail", "id"]);
    let text = "{\"u\": [{\"mail\": \"x\"}, {\"id\": 1}]}\n{\"u\": [{\"mail\": \"\"}, {|}]}";
    assert_eq!(completed(text, &none).iter().map(|i| i.0.as_str()).collect::<Vec<_>>(), ["mail", "id"]);
    // Those of a schema come first.
    let schema = schema();
    let text = "{\"other\": 1, \"id\": 2}\n{|}\n";
    let labels: Vec<String> = completed(text, &|_| Some(schema.clone())).into_iter().map(|i| i.0).collect();
    assert_eq!(labels, ["id", "level", "other"]);
    // A value and an empty line have no keys.
    assert_eq!(completed("{\"a\": 1}\n{\"a\": |}", &none), []);
    assert_eq!(completed("{\"a\": 1}\n|\n", &none), []);
}

#[test]
fn a_description_has_the_value_and_lays_a_record_out() {
    let none = |_: &Node| None;
    let text = "{\"id\": 1}\n{\"a b\": {\"c\": [1, \"стро\\nка\"]}, \"n\": 1700000000}\n";
    let about = |word: &str| {
        let (span, about) = hover(text, text.rfind(word).unwrap(), &none).unwrap();
        (text[span].to_owned(), about)
    };
    assert_eq!(about("\"стро"), ("\"стро\\nка\"".into(), "`[\"a b\"].c[1]`\n\n```text\nстро\nка\n```".into()));
    assert_eq!(about("1700"), ("1700000000".into(), "`n`\n\n```json\n1700000000\n```".into()));
    assert!(about("{\"a b").1.starts_with("```json\n{\n  \"a b\": {\n    \"c\": ["), "{}", about("{\"a b").1);
    let schema = schema();
    let (_, described) = hover(text, 3, &|_| Some(schema.clone())).unwrap();
    assert!(described.starts_with("The number of the event") && described.contains("`id`"), "{described}");
    assert_eq!(hover("\n", 0, &none), None);
}

#[test]
fn formatting_keeps_a_record_on_its_line() {
    for (text, expected) in [
        ("  {\"a\" :  1 ,\t\"b\":[ 1,2 ]}  \r\n\r\n{\"c\": 1}", "{\"a\": 1, \"b\":[1,2]}\r\n\r\n{\"c\": 1}"),
        ("{\"a\":1}\n{\"a\": \"x  \\\"  y\"}\n", "{\"a\":1}\n{\"a\": \"x  \\\"  y\"}\n"),
        ("{\"a\":  }\n {  } \n", "{\"a\":  }\n{}\n"),
        ("{\n  \"a\": 1\n}\n", "{\n  \"a\": 1\n}\n"),
        ("{\"ключ\":   \"знач  ение\" }\n", "{\"ключ\": \"знач  ение\"}\n"),
    ] {
        assert_eq!(format(text), expected);
        assert_eq!(format(expected), expected);
    }
}

#[test]
fn the_structure_has_a_line_for_a_record() {
    let text = format!("\u{feff}{{\"a\": {{\"b\": 1}}}}\r\n\r\n{}", "{\"ж\": \"ж\"}\n".repeat(2000));
    let items = outline(&text);
    assert_eq!(items.len(), MAX_RECORDS + 1);
    assert!(items.iter().all(|i| i.children.is_empty()));
    assert_eq!((items[0].name.as_str(), items[0].detail.as_deref()), ("1", Some("{\"a\": {\"b\": 1}}")));
    assert_eq!((items[1].name.as_str(), &text[items[1].span.clone()]), ("3", "{\"ж\": \"ж\"}"));
    assert_eq!(items.last().unwrap().detail.as_deref(), Some("more lines, from 502"));
    assert!(outline(&format!("\"{}\"", "ж".repeat(1000)))[0].detail.as_ref().unwrap().chars().count() <= PREVIEW + 1);
}

/// Nothing panics on a part of a file, wherever it is cut and asked about.
#[test]
fn every_prefix_is_read() {
    let text =
        "\u{feff}{\"ж\": [1, {\"🦊\": \"\\n\\u00e9\"}]}\r\n{\"ж\": tru\r\n\u{2028}\u{a0}\n,\n{\"ж\": {}} [\n\"\\";
    for end in (0..=text.len()).filter(|i| text.is_char_boundary(*i)) {
        for start in [0, end / 2].into_iter().filter(|i| text.is_char_boundary(*i)) {
            let part = &text[start..end];
            problems(part);
            format(part);
            outline(part);
            for at in (0..=part.len()).filter(|i| part.is_char_boundary(*i)) {
                complete(part, at, &|_| None);
                hover(part, at, &|_| None);
            }
        }
    }
}

#[test]
fn a_record_is_laid_out_over_several_lines() {
    let laid = |line: &str| laid_out(line);
    assert_eq!(laid("{\"a\": [1], \"b\": {}}\r").unwrap().trim_end(), "{\n  \"a\": [\n    1\n  ],\n  \"b\": {}\n}");
    assert_eq!(laid("{\"a\": "), None);
    assert_eq!(laid(""), None);
}
