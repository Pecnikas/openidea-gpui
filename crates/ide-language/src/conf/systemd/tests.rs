use super::super::test_files::Memory;
use super::*;

fn load(files: &Memory, name: &str) -> Unit {
    Unit::load(&Memory::path(name), files).unwrap()
}

fn problems(name: &str, text: &str) -> Vec<String> {
    let unit = load(&Memory::new(&[(name, text)]), name);
    unit.problems().into_iter().map(|p| format!("{}: {}", p.span.of(text), p.message)).collect()
}

fn complete(files: &[(&str, &str)]) -> Vec<String> {
    Memory::complete(files, |memory, path, at| Unit::load(path, memory).unwrap().suggestions(at, memory))
}

const SHOP: &str = "[Unit]\nDescription=Shop for %i\nAfter=network.target db.service\nAfter=cache@1.service\n\n[Service]\nType=notify\nEnvironment=API_TOKEN=abc LEVEL=info\nExecStart=/srv/shop --port ${PORT} \\\n  # the folder\n  --data /var/lib/shop\nExecStartPre=/bin/true\nExecStartPre=/bin/true\nRestart=on-failure\nPrivateTmp=disconnected\nX-Note=1\n\n[Install]\nWantedBy=multi-user.target\n\n[X-Tool]\nany=thing\n";

#[test]
fn a_correct_unit_has_no_problems() {
    assert_eq!(problems("shop.service", SHOP), [""; 0]);
    let drop_in = "[Service]\nExecStart=\nExecStart=/srv/other\nExecStart=/srv/more\nRestart=\nCPUShares=1\n";
    assert_eq!(problems("shop.service.d/10-local.conf", drop_in), [""; 0]);
    assert_eq!(problems("shop.service", "[Service]\nExecStart=/a\nExecStart=\nExecStart=/b\n"), [""; 0]);
    assert_eq!(problems("a.service", "[Service]\nType=oneshot\nExecStart=/a\nExecStart=/b\n"), [""; 0]);
    let timer = "[Timer]\nOnCalendar=daily\nOnCalendar=Mon *-*-* 03:00:00\nPersistent=true\nUnit=a.service\n";
    assert_eq!(problems("a.timer", timer), [""; 0]);
    assert_eq!(problems("a@.socket", "\u{feff}[Socket]\r\nListenStream=80\r\nAccept=Yes\r\n"), [""; 0]);
}

#[test]
fn problems_name_their_reason_and_place() {
    for (name, text, expected) in [
        ("a.service", "Type=simple\n[Service]", "Type: A setting before the first section: systemd ignores it"),
        ("a.service", "[Service\nType=simple", "[Service: The section has no closing `]`"),
        ("a.service", "[Service]\nType simple", "Type simple: `=` is missing: systemd ignores this line"),
        ("a.service", "[Servise]\n", "Servise: Unknown section [Servise]; did you mean [Service]?"),
        ("a.service", "[Timer]\n", "Timer: A .service file has no section [Timer]: systemd ignores it"),
        ("a.service", "[Tool]\n", "Tool: Unknown section [Tool]: systemd ignores it"),
        (
            "a.service",
            "[Service]\nExecStrat=/a",
            "ExecStrat: Unknown key `ExecStrat` in [Service]; did you mean `ExecStart`?",
        ),
        (
            "a.service",
            "[Service]\nexecstart=/a",
            "execstart: Unknown key `execstart` in [Service]; did you mean `ExecStart`?",
        ),
        (
            "a.service",
            "[Service]\nAfter=b",
            "After: `After` belongs in [Unit], not in [Service]: systemd ignores it here",
        ),
        ("a.service", "[Unit]\nColour=red", "Colour: Unknown key `Colour` in [Unit]: systemd ignores it"),
        (
            "a.service",
            "[Service]\nRestart=allways",
            "allways: Unknown value `allways` of `Restart`; did you mean `always`?",
        ),
        (
            "a.service",
            "[Service]\nKillMode=everything",
            "everything: Unknown value `everything` of `KillMode`; it takes control-group, mixed, process, none",
        ),
        ("a.service", "[Service]\nRemainAfterExit=maybe", "maybe: `RemainAfterExit` takes yes or no"),
        (
            "a.service",
            "[Service]\nExecStart=/a\nExecStart=/b",
            "ExecStart: Only a service with `Type=oneshot` may have more than one `ExecStart`",
        ),
    ] {
        assert_eq!(problems(name, text), [expected], "{text}");
    }
}

#[test]
fn units_lead_to_their_files() {
    let files = Memory::new(&[
        ("shop.service", SHOP),
        ("db.service", "[Unit]\nDescription=The database\n"),
        ("cache@.service", "[Unit]\nDescription=Cache\n"),
        ("shop.service.d/a.conf", "[Unit]\nRequires=db.service\n"),
        ("wide.service", "[Unit]\nAfter=a.service\u{3000}db.service\n"),
    ]);
    let unit = load(&files, "shop.service");
    let to = |unit: &Unit, name: &str, word: &str| files.lines(&unit.targets(files.after(name, word), &files));
    assert_eq!(to(&unit, "shop.service", "network.target db."), ["db.service: [Unit]"]);
    assert_eq!(to(&unit, "shop.service", "cache@"), ["cache@.service: [Unit]"]);
    assert_eq!(to(&unit, "shop.service", "netw"), [""; 0]);
    assert_eq!(to(&load(&files, "wide.service"), "wide.service", "\u{3000}db"), ["db.service: [Unit]"]);
    assert_eq!(to(&load(&files, "shop.service.d/a.conf"), "shop.service.d/a.conf", "=db"), ["db.service: [Unit]"]);
    let hover = |word: &str| unit.hover(files.after("shop.service", word), &files).map(|(_, text)| text);
    assert_eq!(hover("target db").as_deref(), Some("**db.service**\n\nThe database"));
    assert!(hover("Resta").unwrap().contains("Values: `no`, `on-success`"));
    assert_eq!(hover("Restart=on"), None);
}

#[test]
fn completion_of_sections_keys_and_values() {
    assert_eq!(complete(&[("a.timer", "[|")]), ["Unit", "Install", "Timer"]);
    let keys = complete(&[("a.timer", "[Timer]\nOn|\n")]);
    assert!(keys.contains(&"OnCalendar".into()) && !keys.contains(&"ExecStart".into()));
    let keys = complete(&[("a.service", "[Service]\nExecStart=/a \\\n  -b\n|")]);
    assert!(keys.contains(&"ProtectSystem".into()) && !keys.contains(&"CPUShares".into()));
    assert_eq!(complete(&[("a.service", "[Service]\nKillMode=|")]), ["control-group", "mixed", "process", "none"]);
    assert_eq!(complete(&[("a.service", "[Service]\nNoNewPrivileges=|\nUser=a")]), ["yes", "no"]);
    let units = complete(&[("a.service", "[Unit]\nAfter=b.service |"), ("b.timer", ""), ("c.txt", "")]);
    assert_eq!(&units[..2], ["b.timer", "basic.target"]);
    for text in ["[Service]\n# Kill|", "[Service]\nExecStart=/a|", "|"] {
        assert_eq!(complete(&[("a.service", text)]), [""; 0], "{text}");
    }
}

#[test]
fn structure_folding_and_colours() {
    let items = outline(SHOP);
    assert_eq!(items.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["Unit", "Service", "Install", "X-Tool"]);
    let service: Vec<_> = items[1].children.iter().map(|i| (i.name.as_str(), i.detail.as_deref())).take(3).collect();
    let start = "/srv/shop --port ${PORT} --data /var/lib/shop";
    assert_eq!(service, [("Type", Some("notify")), ("Environment", None), ("ExecStart", Some(start))]);
    let folds: Vec<_> = folding(SHOP).iter().map(|f| (f.start_line, f.end_line)).collect();
    assert_eq!(folds, [(0, 3), (5, 15), (8, 10), (17, 18), (20, 21)]);
    let text = "[Service]\nExecStart=/a %i \\\n # c\n $B\nNice=5";
    let painted: Vec<_> = paints(text).iter().map(|(r, n)| (text[r.clone()].trim(), *n)).collect();
    assert_eq!(
        painted,
        [
            ("[", "punctuation.bracket"),
            ("Service", "keyword"),
            ("]", "punctuation.bracket"),
            ("ExecStart", "property"),
            ("=", "operator"),
            ("/a", "string"),
            ("%i", "variable"),
            ("\\", "string"),
            ("# c", "comment"),
            ("", "string"),
            ("$B", "variable"),
            ("Nice", "property"),
            ("=", "operator"),
            ("5", "number"),
        ]
    );
}

/// Any part of a file is read without a panic, and the ranges stay inside of it.
#[test]
fn every_prefix_is_read() {
    let text = "\u{feff}[Sé]\r\nA=é%é $ \\\r\n# й\n;x\n  b\\\n[\n=\nC = %\\";
    for end in (0..=text.len()).filter(|i| text.is_char_boundary(*i)) {
        for start in (0..=end).filter(|i| text.is_char_boundary(*i)) {
            let part = &text[start..end];
            let files = Memory::new(&[("a.service", part)]);
            let unit = load(&files, "a.service");
            for p in unit.problems() {
                assert!(part.get(p.span.start..p.span.end).is_some(), "{part}: {p:?}");
            }
            let mut at = 0;
            for (range, name) in paints(part) {
                assert!(range.start >= at && part.get(range.clone()).is_some(), "{part:?}: {range:?} {name}");
                at = range.end;
            }
            outline(part);
            folding(part);
            for at in (0..=part.len()).filter(|i| part.is_char_boundary(*i)) {
                unit.suggestions(at, &files);
                unit.hover(at, &files);
            }
        }
    }
}
