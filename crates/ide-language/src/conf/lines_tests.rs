use super::Paint;
use super::lines::*;

/// The coloured pieces of `text`, `name text` each. Every painter keeps them in order, apart and on characters.
fn painted(paint: fn(&str) -> Vec<Paint>, text: &str) -> Vec<String> {
    let found = paint(text);
    assert!(found.iter().all(|(r, _)| r.start < r.end && text.get(r.clone()).is_some()), "{text:?}: {found:?}");
    assert!(found.windows(2).all(|w| w[0].0.end <= w[1].0.start), "{text:?}: {found:?}");
    found.into_iter().map(|(r, name)| format!("{name} {}", &text[r])).collect()
}

const ALL: [fn(&str) -> Vec<Paint>; 4] = [env, owners, ignore, requirements];

#[test]
fn env_names_values_and_variables() {
    assert_eq!(
        painted(
            env,
            "# Shop\nexport HOST=shop.local # where\nPORT = 8080\nDEBUG=true\nURL=\"http://$HOST:${PORT:-80}/\\n\"\n"
        ),
        [
            "comment # Shop",
            "keyword export",
            "property HOST",
            "operator =",
            "string shop.local",
            "comment # where",
            "property PORT",
            "operator =",
            "number 8080",
            "property DEBUG",
            "operator =",
            "constant true",
            "property URL",
            "operator =",
            "string \"http://",
            "variable $HOST",
            "string :",
            "variable ${PORT",
            "operator :-",
            "string 80",
            "variable }",
            "string /",
            "string.escape \\n",
            "string \"",
        ]
    );
    // No variables between single quotes; `#` without a blank before it is part of the value.
    assert_eq!(painted(env, "A='$B' # c")[2..], ["string '$B'", "comment # c"]);
    assert_eq!(painted(env, "A=a#b")[2..], ["string a#b"]);
    assert_eq!(painted(env, "A= # empty")[2..], ["comment # empty"]);
    assert_eq!(
        painted(env, "export A\nexport=1"),
        ["keyword export", "property A", "property export", "operator =", "number 1"]
    );
    assert_eq!(painted(env, "A=${B:-${C}}x")[2..], ["variable ${B", "operator :-", "variable ${C}}", "string x"]);
}

#[test]
fn env_quotes_over_lines_and_unclosed() {
    assert_eq!(
        painted(env, "KEY=\"one\r\n# two\r\n\" # c\r\nB=1\r\n"),
        [
            "property KEY",
            "operator =",
            "string \"one\r\n# two\r\n\"",
            "comment # c",
            "property B",
            "operator =",
            "number 1"
        ]
    );
    // An unclosed quote takes its own line, not the rest of the file.
    assert_eq!(
        painted(env, "A=\"open # x\r\nB=1\r\n"),
        ["property A", "operator =", "string \"open # x", "property B", "operator =", "number 1"]
    );
    assert_eq!(painted(env, "A='")[2..], ["string '"]);
    assert_eq!(painted(env, "A=${B")[2..], ["variable ${B"]);
}

#[test]
fn owners_people_roles_and_sections() {
    assert_eq!(
        painted(owners, "# Who\n*.rs @ann @org/core  ann@example.com # note\n!/src/generated/\n/a\\ b/ nobody\n"),
        [
            "comment # Who",
            "string.regex *",
            "string .rs",
            "property @ann",
            "property @org/core",
            "property ann@example.com",
            "comment # note",
            "keyword !",
            "string /src/generated/",
            "string /a",
            "string.escape \\ ",
            "string b/",
        ]
    );
    assert_eq!(
        painted(owners, "^[Тесты][2] @@maintainer @qa\r\n[Docs]\r\n"),
        [
            "operator ^",
            "punctuation.bracket [",
            "keyword Тесты",
            "punctuation.bracket ][",
            "number 2",
            "punctuation.bracket ]",
            "constant @@maintainer",
            "property @qa",
            "punctuation.bracket [",
            "keyword Docs",
            "punctuation.bracket ]",
        ]
    );
}

#[test]
fn headings_are_told_from_patterns() {
    let heading = |line| heading(line).map(|h| (h.optional, h.name, h.approvals, &line[h.end..]));
    assert_eq!(heading("[Docs]"), Some((false, "Docs", None, "")));
    assert_eq!(heading("^[Data base][2] @a"), Some((true, "Data base", Some("2"), " @a")));
    for line in ["[ab]*.rb @a", "[", "[]", "[ ] @a", "[a", "[a][b]", "^a", "", "/a/"] {
        assert_eq!(heading(line), None, "{line}");
    }
}

#[test]
fn ignore_rules_and_masks() {
    assert_eq!(
        painted(ignore, "# Build\r\n/dist/**/*.[ch]  \r\n!кэш/?.txt\r\n\\#a\r\nb #c"),
        [
            "comment # Build",
            "string /dist/",
            "string.regex **",
            "string /",
            "string.regex *",
            "string .",
            "string.regex [ch]",
            "keyword !",
            "string кэш/",
            "string.regex ?",
            "string .txt",
            "string.escape \\#",
            "string a",
            "string b #c",
        ]
    );
    assert_eq!(painted(ignore, "a[b"), ["string a[b"]);
}

#[test]
fn requirements_packages_options_and_markers() {
    assert_eq!(
        painted(
            requirements,
            "# Web\nrequests[socks,http2]>=2.31, <3 ; python_version >= \"3.8\" and extra == 'x'  # c\n"
        ),
        [
            "comment # Web",
            "keyword requests",
            "punctuation.bracket [",
            "variable socks",
            "punctuation.delimiter ,",
            "variable http2",
            "punctuation.bracket ]",
            "operator >=",
            "string 2.31",
            "punctuation.delimiter ,",
            "operator <",
            "string 3",
            "punctuation.delimiter ;",
            "variable python_version",
            "operator >=",
            "string \"3.8\"",
            "keyword and",
            "variable extra",
            "operator ==",
            "string 'x'",
            "comment # c",
        ]
    );
    assert_eq!(
        painted(requirements, "-r base.txt\n-cлимиты.txt\n--index-url=https://${USER}@example.com/?a=b\n"),
        [
            "keyword -r",
            "string base.txt",
            "keyword -c",
            "string лимиты.txt",
            "keyword --index-url",
            "operator =",
            "string https://",
            "variable ${USER}",
            "string @example.com/?a=b",
        ]
    );
    // A hash on the next line still belongs to the package.
    assert_eq!(
        painted(requirements, "flask==3.0 \\\r\n    --hash=sha256:ab\r\nattrs\r\n"),
        [
            "keyword flask",
            "operator ==",
            "string 3.0",
            "operator \\",
            "keyword --hash",
            "operator =",
            "string sha256:ab",
            "keyword attrs",
        ]
    );
    assert_eq!(painted(requirements, "./libs/a.whl"), ["string ./libs/a.whl"]);
    assert_eq!(
        painted(requirements, "pip @ https://example.com/pip.zip#sha1=da"),
        ["keyword pip", "operator @", "string https://example.com/pip.zip#sha1=da"]
    );
}

/// Whatever is written, the colours are in order, apart and on whole characters, and the line breaks of Windows
/// change none of them.
#[test]
fn nothing_written_breaks_the_colours() {
    let parts = [
        "A", "=", "\"", "'", "`", "$", "{", "}", "${", ":-", "\\", "#", " #", " ", "\n", "!", "*", "[", "]", "^", "@",
        "@@", "-", "--", ";", ",", "(", "<", "ж", "💡", "\u{feff}", "\u{a0}", "export ", "\t", "1",
    ];
    let mut seed = 3u32;
    let mut random = |n: usize| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
        (seed >> 16) as usize % n
    };
    for _ in 0..20_000 {
        let text: String = (0..random(14)).map(|_| parts[random(parts.len())]).collect();
        for paint in ALL {
            let unix = painted(paint, &text);
            let windows = painted(paint, &text.replace('\n', "\r\n"));
            let windows: Vec<String> = windows.iter().map(|p| p.replace("\r\n", "\n")).collect();
            assert_eq!(unix, windows, "{text:?}");
        }
    }
}

/// Whether the time to paint `text` grows with its length, not with the square of it.
fn takes_one_pass(paint: fn(&str) -> Vec<Paint>, text: &str) -> bool {
    const PARTS: usize = 16;
    let timed = |text: &str, times| {
        let started = std::time::Instant::now();
        (0..times).for_each(|_| drop(paint(text)));
        started.elapsed()
    };
    // One pass takes some 40 ms in a debug build, a search of the rest at each byte over a second.
    if timed(text, 1) < std::time::Duration::from_millis(400) {
        return true;
    }
    // A busy machine is as slow with as much text in short pieces.
    let short = &text[..text.floor_char_boundary(text.len() / PARTS)];
    (0..5).any(|_| timed(text, 1) < timed(short, PARTS) * 3)
}

#[test]
fn very_long_lines_take_one_pass() {
    for part in [
        "a", "ж", "[", "[a", "a==1", "${", "${A:-", "\"", "\\", "#", " #", "@a ", "*", ",", "=", "'", " \"A", "[a],",
        "A=\"\n",
    ] {
        let long = part.repeat(256 * 1024 / part.len());
        for paint in ALL {
            for text in
                [long.clone(), format!("A={long}"), format!("A=\"{long}"), format!("a;{long}"), format!("a[{long}")]
            {
                assert!(takes_one_pass(paint, &text), "{:?}…", text.chars().take(20).collect::<String>());
            }
        }
    }
}
