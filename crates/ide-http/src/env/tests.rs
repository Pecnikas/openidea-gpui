use super::*;
use crate::env::dynamic::{MAX_RANDOM_TEXT, dynamic, iso8601};
use crate::env::files::{PRIVATE_FILE, PUBLIC_FILE, environment_file, environment_file_for, environment_sources};
use crate::env::resolver::Resolver;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

#[test]
fn env_reads_a_variable_of_the_operating_system() {
    let path = std::env::var("PATH").unwrap();
    assert_eq!(dynamic("$env.PATH").as_deref(), Some(path.as_str()));
    for unset in ["$env.OPENIDEA_NO_SUCH_VARIABLE", "$env.", "$env", "$env.A=B"] {
        assert_eq!(dynamic(unset), None, "{unset}");
    }
}

#[test]
fn preserves_exact_numeric_environment_tokens() {
    for token in [
        "0",
        "-0",
        "0.0",
        "-0.000",
        "1",
        "-1",
        "9007199254740991",
        "9007199254740992",
        "9007199254740993",
        "9223372036854775807",
        "-9223372036854775808",
        "18446744073709551615",
        "18446744073709551616",
        "123456789012345678901234567890",
        "-123456789012345678901234567890",
        "1.0000000000000000002",
        "-1.0000000000000000002",
        "0.12345678901234567890123456789",
        "-0.0000000000000000000000000001",
        "1e-400",
        "-1e-400",
        "1e400",
        "-1e400",
        "1.2300e+20",
        "1.2300E+020",
    ] {
        let json = format!(r#"{{"dev":{{"value":{token}}}}}"#);
        let envs = Environments::from_json(&json, "").unwrap();
        let vars = envs.variables(Some("dev"));
        assert_eq!(vars["value"], token);
        let empty = HashMap::new();
        let resolver = Resolver {
            overrides: &[],
            file_vars: &[],
            env: Rc::new(vars),
            globals: &empty,
            request_vars: &empty,
            env_first: true,
            dynamic: None,
            budget: Default::default(),
        };
        let mut missing = BTreeSet::new();
        assert_eq!(resolver.substitute("{\"value\":{{value}}}", &mut missing), format!(r#"{{"value":{token}}}"#));
        assert!(missing.is_empty());
    }
}

#[test]
fn rejects_malformed_numeric_environment_tokens() {
    for token in ["01", "+1", "1.", ".1", "NaN", "Infinity", "--1", "1e", "1e+", "1e--2", "0xFF"] {
        let json = format!(r#"{{"dev":{{"value":{token}}}}}"#);
        assert!(Environments::from_json(&json, "").is_err(), "accepted {token}");
    }
    assert!(Environments::from_json(r#"{"dev":{"ssl":{"invalid":01}}}"#, "").is_err());
}

#[test]
fn reads_numeric_tokens_with_whitespace_and_escaped_names() {
    let envs = Environments::from_json(
        "\u{feff} \n { \"de\\u0076\": \n {\"va\\u006cue\": \t 1.2300E+020, \"value\": 1.0000000000000000002 }} \n",
        "",
    )
    .unwrap();
    assert_eq!(envs.names(), vec!["dev"]);
    assert_eq!(envs.variables(Some("dev"))["value"], "1.0000000000000000002");
}

#[test]
fn exact_environment_parsing_keeps_types_and_precedence() {
    let envs = Environments::from_json(
            r#"{"$shared":{"shared":1.0000000000000000002},"dev":{"v":1,"v":9007199254740993,"enabled":true,"disabled":false,"s":"a\n\"b","null":null,"ssl":{},"arr":[]},"other":42}"#,
            r#"{"dev":{"v":9223372036854775807}}"#,
        ).unwrap();
    let vars = envs.variables(Some("dev"));
    assert_eq!(vars["v"], "9223372036854775807");
    assert_eq!(vars["shared"], "1.0000000000000000002");
    assert_eq!(vars["enabled"], "true");
    assert_eq!(vars["disabled"], "false");
    assert_eq!(vars["s"], "a\n\"b");
    assert!(!vars.contains_key("null"));
    assert!(!vars.contains_key("ssl"));
    assert!(!vars.contains_key("arr"));
    assert_eq!(Environments::from_json("[]", "").unwrap().names(), Vec::<String>::new());
    assert!(Environments::from_json(r#"{"dev":{"v":01}}"#, "").is_err());
}

#[test]
fn finds_variable_keys_in_every_environment_private_first() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("api")).unwrap();
    std::fs::write(
            root.join(PUBLIC_FILE),
            "{\n  \"$shared\": { \"host\": \"shared\" },\n  \"dev\": {\n    \"name\": \"host\",\n    \"host\": \"localhost\",\n    \"ssl\": { \"host\": \"nested\" }\n  },\n  \"prod\": { \"hostname\": \"x\", \"host\": \"example.com\" }\n}\n",
        )
        .unwrap();
    std::fs::write(root.join("api").join(PRIVATE_FILE), "{ \"dev\": { \"😀\": 1, \"host\": \"secret\" } }").unwrap();
    let file = root.join("api").join("requests.http");
    let found = variable_definitions(&file, Some(root), "host", None);
    let at: Vec<_> = found
        .iter()
        .map(|l| {
            (
                l.path.0.file_name().unwrap().to_string_lossy().into_owned(),
                l.range.start.line,
                l.range.start.col,
                l.range.end.col,
            )
        })
        .collect();
    assert_eq!(
        at,
        vec![
            (PRIVATE_FILE.to_owned(), 0, 20, 26),
            (PUBLIC_FILE.to_owned(), 1, 15, 21),
            (PUBLIC_FILE.to_owned(), 4, 4, 10),
            (PUBLIC_FILE.to_owned(), 7, 29, 35),
        ],
        "values and nested objects are not definitions"
    );
    assert!(variable_definitions(&file, Some(root), "missing", None).is_empty());
}

#[test]
fn finds_the_variable_key_the_selected_environment_reads() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let private = r#"{
            "$shared": { "host": 1, "key": 1 },
            "stage": { "token": 1 },
            "dev": { "token": 1, "ssl": { "x": 1 }, "empty": null }
        }"#;
    let public = r#"{
            "$shared": { "key": 1, "name": 1 },
            "dev": { "host": 1, "token": 1, "ssl": "x", "empty": true },
            "stage": { "token": 1 },
            "prod": { "host": 1, "only": 1 },
            "\u6d4b\u8bd5": {
                "na\u006de": 1
            },
            "twice": {
                "host": 1,
                "host": 2
            }
        }"#;
    std::fs::write(root.join(PRIVATE_FILE), private).unwrap();
    std::fs::write(root.join(PUBLIC_FILE), public).unwrap();
    let file = root.join("requests.http");
    let at = |name: &str, env: &str| {
        let found = variable_definitions(&file, Some(root), name, Some(env));
        found
            .iter()
            .map(|l| (l.path.0.file_name().unwrap().to_string_lossy().into_owned(), l.range.start.line))
            .collect::<Vec<_>>()
    };
    assert_eq!(at("host", "prod"), [(PUBLIC_FILE.to_owned(), 4)]);
    assert_eq!(at("host", "dev"), [(PUBLIC_FILE.to_owned(), 2)], "the environment comes before private $shared");
    assert_eq!(at("host", "stage"), [(PRIVATE_FILE.to_owned(), 1)]);
    assert_eq!(at("token", "dev"), [(PRIVATE_FILE.to_owned(), 3)], "private comes before public");
    assert_eq!(at("key", "prod"), [(PRIVATE_FILE.to_owned(), 1)]);
    assert_eq!(at("only", "dev"), []);
    assert_eq!(at("ssl", "dev"), [(PUBLIC_FILE.to_owned(), 2)], "an object is not a variable");
    assert_eq!(at("empty", "dev"), [(PUBLIC_FILE.to_owned(), 2)], "null is not a variable");
    assert_eq!(at("name", "测试"), [(PUBLIC_FILE.to_owned(), 6)], "keys may be escaped");
    assert_eq!(at("host", "twice"), [(PUBLIC_FILE.to_owned(), 10)], "the last duplicate wins");

    // Half-typed files.
    std::fs::write(root.join(PUBLIC_FILE), r#"{ "prod": { "host": 1 }, "dev": { "测"#).unwrap();
    assert_eq!(at("host", "prod"), [(PUBLIC_FILE.to_owned(), 0)]);
}

#[test]
fn merges_private_public_and_shared() {
    let envs = Environments::from_json(
        r#"{"$shared":{"v":"1","host":"shared"},"dev":{"host":"localhost","port":8080,"ssl":{"x":1}},"prod":{}}"#,
        r#"{"dev":{"token":"secret"},"$shared":{"v":"2"}}"#,
    )
    .unwrap();
    assert_eq!(envs.names(), vec!["dev", "prod"]);
    let vars = envs.variables(Some("dev"));
    assert_eq!(vars["host"], "localhost");
    assert_eq!(vars["port"], "8080");
    assert_eq!(vars["token"], "secret");
    assert_eq!(vars["v"], "2");
    assert!(!vars.contains_key("ssl"));
    assert_eq!(envs.variables(None)["host"], "shared");
}

#[test]
fn the_private_file_turns_certificate_checks_off() {
    let off = r#"{"SSLConfiguration":{"verifyHostCertificate":false},"host":"h"}"#;
    let envs = Environments::from_json("", &format!(r#"{{"dev":{off},"prod":{{}}}}"#)).unwrap();
    assert!(!envs.verifies_certificate(Some("dev")));
    assert!(envs.verifies_certificate(Some("prod")));
    assert!(envs.verifies_certificate(None));
    assert!(!envs.variables(Some("dev")).contains_key("SSLConfiguration"));

    let shared = Environments::from_json(
        "",
        &format!(r#"{{"$shared":{off},"prod":{{"SSLConfiguration":{{"verifyHostCertificate":true}}}}}}"#),
    )
    .unwrap();
    assert!(!shared.verifies_certificate(None));
    assert!(!shared.verifies_certificate(Some("dev")));
    assert!(shared.verifies_certificate(Some("prod")));

    // The public file is committed, so it cannot; neither can a value that is not a boolean.
    let public = Environments::from_json(&format!(r#"{{"dev":{off}}}"#), "").unwrap();
    assert!(public.verifies_certificate(Some("dev")));
    let text =
        Environments::from_json("", r#"{"dev":{"SSLConfiguration":{"verifyHostCertificate":"false"}}}"#).unwrap();
    assert!(text.verifies_certificate(Some("dev")));
}

#[test]
fn substitutes_file_env_and_dynamic_variables() {
    let file_vars =
        vec![("host".to_owned(), "localhost".to_owned()), ("base".to_owned(), "https://{{host}}".to_owned())];
    let env = HashMap::from([("host".to_owned(), "example.com".to_owned())]);
    let empty = HashMap::new();
    let r = Resolver {
        overrides: &[],
        file_vars: &file_vars,
        env: Rc::new(env.clone()),
        globals: &empty,
        request_vars: &empty,
        env_first: true,
        dynamic: None,
        budget: Default::default(),
    };
    let mut missing = BTreeSet::new();
    // The environment's `host` overrides the file's, also inside a file variable.
    assert_eq!(r.substitute("{{ base }}/a?x={{nope}}", &mut missing), "https://example.com/a?x={{nope}}");
    let file_first = Resolver {
        overrides: &[],
        file_vars: &file_vars,
        env: Rc::new(env),
        globals: &empty,
        request_vars: &empty,
        env_first: false,
        dynamic: None,
        budget: Default::default(),
    };
    assert_eq!(file_first.substitute("{{base}}", &mut BTreeSet::new()), "https://localhost");
    assert_eq!(missing.into_iter().collect::<Vec<_>>(), vec!["nope"]);
    let mut missing = BTreeSet::new();
    let id = r.substitute("{{$uuid}}", &mut missing);
    assert_eq!(id.len(), 36);
    assert!(missing.is_empty());
    assert_eq!(r.substitute("{{unterminated", &mut missing), "{{unterminated");
}

#[test]
fn globals_resolve_between_env_and_file() {
    let file_vars = vec![("token".to_owned(), "file".to_owned())];
    let env = HashMap::from([("token".to_owned(), "env".to_owned())]);
    let globals = HashMap::from([("token".to_owned(), "global".to_owned())]);
    let request_vars = HashMap::new();
    let with_env = Resolver {
        overrides: &[],
        file_vars: &file_vars,
        env: Rc::new(env.clone()),
        globals: &globals,
        request_vars: &request_vars,
        env_first: true,
        dynamic: None,
        budget: Default::default(),
    };
    assert_eq!(with_env.substitute("{{token}}", &mut BTreeSet::new()), "env");
    let no_env = Resolver {
        overrides: &[],
        file_vars: &file_vars,
        env: Rc::new(HashMap::new()),
        globals: &globals,
        request_vars: &request_vars,
        env_first: false,
        dynamic: None,
        budget: Default::default(),
    };
    assert_eq!(no_env.substitute("{{token}}", &mut BTreeSet::new()), "global");
}

#[test]
fn self_reference_terminates() {
    let file_vars = vec![("a".to_owned(), "{{a}}".to_owned())];
    let empty = HashMap::new();
    let r = Resolver {
        overrides: &[],
        file_vars: &file_vars,
        env: Rc::new(HashMap::new()),
        globals: &empty,
        request_vars: &empty,
        env_first: true,
        dynamic: None,
        budget: Default::default(),
    };
    let mut missing = BTreeSet::new();
    assert_eq!(r.substitute("{{a}}", &mut missing), "{{a}}");
}

#[test]
fn random_integer_with_bounds_stays_in_the_half_open_range() {
    for _ in 0..200 {
        let v: i64 = dynamic("$random.integer(100, 105)").unwrap().parse().unwrap();
        assert!((100..105).contains(&v), "{v}");
        let v: i64 = dynamic("$random.integer( -3 ,-1 )").unwrap().parse().unwrap();
        assert!((-3..-1).contains(&v), "{v}");
    }
    assert_eq!(dynamic("$random.integer(7, 8)").as_deref(), Some("7"));
    let wide = format!("$random.integer({}, {})", i64::MIN, i64::MAX);
    assert!(dynamic(&wide).unwrap().parse::<i64>().is_ok());
    // A power-of-two span reaches both halves (UUID variant bits are fixed).
    let half = format!("$random.integer({}, {})", -(1_i64 << 62), 1_i64 << 62);
    let signs: BTreeSet<bool> = (0..64).map(|_| dynamic(&half).unwrap().starts_with('-')).collect();
    assert_eq!(signs.len(), 2);
    for _ in 0..200 {
        let v: i64 = dynamic("$randomInt").unwrap().parse().unwrap();
        assert!((0..1000).contains(&v), "{v}");
    }
    for bad in [
        "$random.integer(5, 5)",
        "$random.integer(9, 1)",
        "$random.integer(1)",
        "$random.integer(1, 2, 3)",
        "$random.integer(a, 10)",
        "$random.integer(1.5, 10)",
        "$random.integer(1, 10",
        "$random.integer(, 10)",
        "$random.integer(1, 99999999999999999999)",
    ] {
        assert_eq!(dynamic(bad), None, "{bad}");
    }
}

#[test]
fn random_float_stays_in_the_half_open_range() {
    let float = |name: &str| dynamic(name).unwrap().parse::<f64>().unwrap();
    for _ in 0..200 {
        assert!((10.5..20.3).contains(&float("$random.float(10.5, 20.3)")));
        assert!((-3.0..-1.0).contains(&float("$random.float( -3 ,-1 )")));
        assert!((0.0..1000.0).contains(&float("$random.float")));
        assert!((0.0..1000.0).contains(&float("$random.float()")));
        // Adjacent numbers: only `from` is in the range.
        assert_eq!(float(&format!("$random.float(1, {})", 1_f64.next_up())), 1.0);
        // The span is above f64::MAX.
        assert!(float("$random.float(-1.7e308, 1.7e308)").is_finite());
    }
    // The value is written without an exponent, and both halves of the range are reached.
    let halves: BTreeSet<bool> = (0..64).map(|_| float("$random.float(0, 1)") < 0.5).collect();
    assert_eq!(halves.len(), 2);
    assert!(!dynamic("$random.float(1e-20, 2e-20)").unwrap().contains(['e', 'E']));
    for bad in ["(5, 5)", "(9.5, 1)", "(1)", "(1, 2, 3)", "(a, 10)", "(NaN, 1)", "(0, inf)", "(0, 1e999)", "(1, 10"] {
        assert_eq!(dynamic(&format!("$random.float{bad}")), None, "{bad}");
    }
}

#[test]
fn random_text_has_the_length_and_characters_of_its_kind() {
    type Kind = (&'static str, usize, fn(char) -> bool);
    let kinds: [Kind; 3] = [
        ("alphabetic", 52, |c| c.is_ascii_alphabetic()),
        ("alphanumeric", 63, |c| c.is_ascii_alphanumeric() || c == '_'),
        ("hexadecimal", 16, |c| matches!(c, '0'..='9' | 'a'..='f')),
    ];
    for (kind, characters, allowed) in kinds {
        let text = |args: &str| dynamic(&format!("$random.{kind}{args}"));
        for len in [1, 9, 10, 11, 64] {
            assert_eq!(text(&format!("({len})")).unwrap().len(), len, "{kind}");
        }
        let long = text("( 20000 )").unwrap();
        assert!(long.chars().all(allowed), "{kind}");
        assert_eq!(long.chars().collect::<BTreeSet<_>>().len(), characters, "{kind}");
        assert_ne!(text("(32)"), text("(32)"), "{kind}");
        assert_eq!(text(&format!("({MAX_RANDOM_TEXT})")).unwrap().len(), MAX_RANDOM_TEXT);
        let too_long = format!("({})", MAX_RANDOM_TEXT + 1);
        for bad in ["", "()", "(0)", "(-1)", "(1.5)", "(a)", "(1, 2)", "(5", "(99999999999999999999)", &too_long] {
            assert_eq!(text(bad), None, "{kind}{bad}");
        }
    }
    assert_eq!(dynamic("$random.unknown(5)"), None);
}

#[test]
fn random_email_is_a_new_address_at_example_com() {
    let email = dynamic("$random.email").unwrap();
    let local = email.strip_suffix("@example.com").unwrap();
    assert_eq!(local.len(), 12);
    assert!(local.chars().all(|c| matches!(c, 'a'..='z' | '0'..='9')), "{email}");
    assert_ne!(dynamic("$random.email").unwrap(), email);
    assert_eq!(dynamic("$random.email(5)"), None);
}

#[test]
fn random_values_are_substituted_and_bad_bounds_are_reported_missing() {
    let empty = HashMap::new();
    let r = Resolver {
        overrides: &[],
        file_vars: &[],
        env: Rc::new(HashMap::new()),
        globals: &empty,
        request_vars: &empty,
        env_first: true,
        dynamic: None,
        budget: Default::default(),
    };
    let mut missing = BTreeSet::new();
    let page: i64 = r.substitute("{{ $random.integer(1, 3) }}", &mut missing).parse().unwrap();
    assert!((1..3).contains(&page), "{page}");
    assert!(missing.is_empty());
    let body = r.substitute(r#"{"id": "{{$random.hexadecimal(8)}}", "price": {{$random.float(1, 2)}}}"#, &mut missing);
    let body: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["id"].as_str().unwrap().len(), 8);
    assert!((1.0..2.0).contains(&body["price"].as_f64().unwrap()), "{body}");
    assert!(missing.is_empty());
    assert_eq!(r.substitute("n={{$random.integer(3, 1)}}", &mut missing), "n={{$random.integer(3, 1)}}");
    assert_eq!(missing.into_iter().collect::<Vec<_>>(), vec!["$random.integer(3, 1)"]);
}

#[test]
fn iso_timestamps() {
    assert_eq!(iso8601(0), "1970-01-01T00:00:00Z");
    assert_eq!(iso8601(1_700_000_000), "2023-11-14T22:13:20Z");
}

#[test]
fn rejects_oversized_environment_files() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("a.http");
    std::fs::File::create(tmp.path().join(PUBLIC_FILE)).unwrap().set_len(ide_vfs::MAX_OPEN_SIZE + 1).unwrap();
    let error = Environments::load(Some(&file), Some(tmp.path())).unwrap_err();
    assert!(error.message.contains("too large"), "{}", error.message);
}

#[test]
fn finds_env_files_in_ancestors_up_to_root() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("api/v1")).unwrap();
    std::fs::write(root.join(PUBLIC_FILE), r#"{"dev":{"host":"root"}}"#).unwrap();
    std::fs::write(root.join("api").join(PRIVATE_FILE), r#"{"dev":{"token":"t"}}"#).unwrap();
    let envs = Environments::load(Some(&root.join("api/v1/a.http")), Some(root)).unwrap();
    let vars = envs.variables(Some("dev"));
    assert_eq!(vars["host"], "root");
    assert_eq!(vars["token"], "t");
    // A scratch file outside the project still sees the project's environments.
    let other = tempfile::tempdir().unwrap();
    let envs = Environments::load(Some(&other.path().join("s.http")), Some(root)).unwrap();
    assert_eq!(envs.names(), vec!["dev"]);
}

#[test]
fn reads_env_files_in_the_encodings_windows_editors_save() {
    let utf16: Vec<u8> = [0xFF, 0xFE]
        .into_iter()
        .chain("{\"dev\":{\"name\":\"测试环境\"}}".encode_utf16().flat_map(u16::to_le_bytes))
        .collect();
    // Notepad's "ANSI" on a Chinese system: GBK.
    let gbk: Vec<u8> =
        [&b"{\"dev\":{\"name\":\""[..], &[0xB2, 0xE2, 0xCA, 0xD4, 0xBB, 0xB7, 0xBE, 0xB3], b"\"}}"].concat();
    for bytes in ["\u{feff}{\"dev\":{\"name\":\"测试环境\"}}".as_bytes().to_vec(), utf16, gbk] {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join(PUBLIC_FILE), &bytes).unwrap();
        let envs = Environments::load(Some(&tmp.path().join("a.http")), Some(tmp.path())).unwrap();
        assert_eq!(envs.names(), vec!["dev"]);
        assert_eq!(envs.variables(Some("dev"))["name"], "测试环境");
    }
}

#[test]
fn an_environment_file_is_found_up_the_tree_or_created_next_to_the_request() {
    let tmp = tempfile::tempdir().unwrap();
    let api = tmp.path().join("api");
    std::fs::create_dir_all(&api).unwrap();
    let request = api.join("a.http");
    std::fs::write(tmp.path().join(PUBLIC_FILE), "{}").unwrap();
    assert_eq!(environment_file(&request, Some(tmp.path()), false).unwrap(), tmp.path().join(PUBLIC_FILE));
    let private = environment_file(&request, Some(tmp.path()), true).unwrap();
    assert_eq!(private, api.join(PRIVATE_FILE));
    let envs = Environments::load(Some(&request), Some(tmp.path())).unwrap();
    assert_eq!(envs.names(), vec!["dev"], "the new file is a valid environment file");
}

fn layer<'a>(
    file_vars: &'a [(String, String)],
    env: HashMap<String, String>,
    globals: &'a HashMap<String, String>,
    request_vars: &'a HashMap<String, String>,
    env_first: bool,
    dynamic: Rc<RefCell<HashMap<String, String>>>,
) -> Resolver<'a> {
    Resolver {
        overrides: &[],
        file_vars,
        env: Rc::new(env),
        globals,
        request_vars,
        env_first,
        dynamic: Some(dynamic),
        budget: Default::default(),
    }
}

#[test]
fn request_variables_come_after_file_variables_when_an_environment_is_selected() {
    // private env, public env, private $shared and public $shared are already
    // merged into `env` by `Environments::variables` (first wins).
    let file_vars = vec![
        ("only_file".into(), "file".into()),
        ("file_and_request".into(), "file".into()),
        ("global_and_file".into(), "file".into()),
    ];
    let env = HashMap::from([
        ("only_env".into(), "env".into()),
        ("env_and_global".into(), "env".into()),
        ("env_and_request".into(), "env".into()),
    ]);
    let globals = HashMap::from([
        ("env_and_global".into(), "global".into()),
        ("global_and_file".into(), "global".into()),
        ("only_global".into(), "global".into()),
    ]);
    let request_vars = HashMap::from([
        ("only_env".into(), "request".into()),
        ("env_and_request".into(), "request".into()),
        ("only_global".into(), "request".into()),
        ("only_file".into(), "request".into()),
        ("file_and_request".into(), "request".into()),
        ("only_request".into(), "request".into()),
    ]);
    let r = layer(&file_vars, env, &globals, &request_vars, true, Rc::new(RefCell::new(HashMap::new())));
    let got = |name: &str| r.substitute(&format!("{{{{{name}}}}}"), &mut BTreeSet::new());
    assert_eq!(got("only_env"), "env");
    assert_eq!(got("env_and_global"), "env");
    assert_eq!(got("env_and_request"), "env");
    assert_eq!(got("only_global"), "global");
    assert_eq!(got("global_and_file"), "global");
    assert_eq!(got("only_file"), "file");
    assert_eq!(got("file_and_request"), "file");
    assert_eq!(got("only_request"), "request");
}

#[test]
fn without_an_environment_shared_comes_after_file_and_before_request_variables() {
    let file_vars = vec![
        ("only_file".into(), "file".into()),
        ("file_and_shared".into(), "file".into()),
        ("global_and_file".into(), "file".into()),
    ];
    let shared = HashMap::from([
        ("only_shared".into(), "shared".into()),
        ("file_and_shared".into(), "shared".into()),
        ("shared_and_request".into(), "shared".into()),
    ]);
    let globals = HashMap::from([("only_global".into(), "global".into()), ("global_and_file".into(), "global".into())]);
    let request_vars = HashMap::from([
        ("only_shared".into(), "request".into()),
        ("shared_and_request".into(), "request".into()),
        ("only_file".into(), "request".into()),
        ("only_request".into(), "request".into()),
        ("only_global".into(), "request".into()),
    ]);
    let r = layer(&file_vars, shared, &globals, &request_vars, false, Rc::new(RefCell::new(HashMap::new())));
    let got = |name: &str| r.substitute(&format!("{{{{{name}}}}}"), &mut BTreeSet::new());
    assert_eq!(got("only_global"), "global");
    assert_eq!(got("global_and_file"), "global");
    assert_eq!(got("only_file"), "file");
    assert_eq!(got("file_and_shared"), "file");
    assert_eq!(got("only_shared"), "shared");
    assert_eq!(got("shared_and_request"), "shared");
    assert_eq!(got("only_request"), "request");
}

#[test]
fn two_uuid_placeholders_in_one_scripted_request_are_equal() {
    let empty = HashMap::new();
    let dynamic = Rc::new(RefCell::new(HashMap::new()));
    let r = layer(&[], HashMap::new(), &empty, &empty, false, Rc::clone(&dynamic));
    let both = r.substitute("{{$uuid}} {{$uuid}} {{$random.uuid}}", &mut BTreeSet::new());
    let mut parts = both.split_whitespace();
    let first = parts.next().unwrap();
    let second = parts.next().unwrap();
    let other = parts.next().unwrap();
    assert_eq!(first, second);
    assert_eq!(first.len(), 36);
    assert_eq!(other.len(), 36);
    assert!(dynamic.borrow().contains_key("$uuid"));
    assert!(dynamic.borrow().contains_key("$random.uuid"));
    assert_eq!(r.substitute("{{$uuid}}", &mut BTreeSet::new()), first);
}

#[test]
fn substituted_body_with_uuid_matches_the_sent_body() {
    let text = "< {% %}\nPOST https://example.com/x\nContent-Type: text/plain\n\nid={{$uuid}}\n";
    let parsed = crate::parse::parse(text).unwrap();
    let raw = parsed.request(0);
    let envs = Environments::default();
    let empty = HashMap::new();
    let dynamic = Rc::new(RefCell::new(HashMap::new()));
    let resolver = layer(&[], envs.variables(None), &empty, &empty, false, Rc::clone(&dynamic));
    let seen = crate::exec::preview_substituted_body(&raw.body, &raw.headers, &resolver, None).unwrap();
    let prepared = crate::exec::prepare_with(
        raw,
        &crate::exec::Substitution {
            budget: Default::default(),
            file_vars: &[],
            envs: &envs,
            env: None,
            globals: &empty,
            base_dir: None,
            request_vars: &empty,
            dynamic: &dynamic,
            overrides: &[],
        },
    )
    .unwrap();
    assert_eq!(prepared.0.body.unwrap().display(), seen);
    assert!(seen.starts_with("id="), "{seen}");
    assert!(!seen.contains("{{"));
    assert_eq!(seen, format!("id={}", dynamic.borrow()["$uuid"]));
}

#[test]
fn override_wins_over_private_and_public_env_shared_client_global_file_and_request_variables() {
    let envs = Environments::from_json(
            r#"{"$shared":{"host":"public-shared","only_public_shared":"ps"},"dev":{"host":"public","only_public":"public"}}"#,
            r#"{"$shared":{"host":"private-shared","only_private_shared":"prs"},"dev":{"host":"private","only_private":"private"}}"#,
        )
        .unwrap();
    let overrides = [("host".to_owned(), "override".to_owned()), ("only_override".to_owned(), "override".to_owned())];
    let file_vars = vec![("host".to_owned(), "file".to_owned()), ("only_file".to_owned(), "file".to_owned())];
    let globals =
        HashMap::from([("host".to_owned(), "global".to_owned()), ("only_global".to_owned(), "global".to_owned())]);
    let request_vars =
        HashMap::from([("host".to_owned(), "request".to_owned()), ("only_request".to_owned(), "request".to_owned())]);
    let dynamic = Rc::new(RefCell::new(HashMap::new()));
    let resolver = Resolver {
        overrides: &overrides,
        file_vars: &file_vars,
        env: Rc::new(envs.variables(Some("dev"))),
        globals: &globals,
        request_vars: &request_vars,
        env_first: true,
        dynamic: Some(dynamic),
        budget: Default::default(),
    };
    let mut missing = BTreeSet::new();
    assert_eq!(resolver.substitute("{{host}}", &mut missing), "override");
    assert_eq!(resolver.substitute("{{only_override}}", &mut missing), "override");
    assert_eq!(resolver.substitute("{{only_private}}", &mut missing), "private");
    assert_eq!(resolver.substitute("{{only_public}}", &mut missing), "public");
    assert_eq!(resolver.substitute("{{only_private_shared}}", &mut missing), "prs");
    assert_eq!(resolver.substitute("{{only_public_shared}}", &mut missing), "ps");
    assert_eq!(resolver.substitute("{{only_global}}", &mut missing), "global");
    assert_eq!(resolver.substitute("{{only_file}}", &mut missing), "file");
    assert_eq!(resolver.substitute("{{only_request}}", &mut missing), "request");
    assert!(missing.is_empty());
}

#[test]
fn precedence_unchanged_without_override() {
    let file_vars = vec![
        ("only_file".into(), "file".into()),
        ("file_and_request".into(), "file".into()),
        ("global_and_file".into(), "file".into()),
        ("host".into(), "file".into()),
    ];
    let env = HashMap::from([
        ("only_env".into(), "env".into()),
        ("env_and_global".into(), "env".into()),
        ("host".into(), "env".into()),
    ]);
    let globals = HashMap::from([
        ("only_global".into(), "global".into()),
        ("global_and_file".into(), "global".into()),
        ("env_and_global".into(), "global".into()),
        ("host".into(), "global".into()),
    ]);
    let request_vars = HashMap::from([
        ("only_request".into(), "request".into()),
        ("file_and_request".into(), "request".into()),
        ("host".into(), "request".into()),
    ]);
    let dynamic = Rc::new(RefCell::new(HashMap::new()));
    let with_env = layer(&file_vars, env, &globals, &request_vars, true, Rc::clone(&dynamic));
    assert_eq!(with_env.substitute("{{host}}", &mut BTreeSet::new()), "env");
    assert_eq!(with_env.substitute("{{only_env}}", &mut BTreeSet::new()), "env");
    assert_eq!(with_env.substitute("{{env_and_global}}", &mut BTreeSet::new()), "env");
    assert_eq!(with_env.substitute("{{only_global}}", &mut BTreeSet::new()), "global");
    assert_eq!(with_env.substitute("{{global_and_file}}", &mut BTreeSet::new()), "global");
    assert_eq!(with_env.substitute("{{only_file}}", &mut BTreeSet::new()), "file");
    assert_eq!(with_env.substitute("{{file_and_request}}", &mut BTreeSet::new()), "file");
    assert_eq!(with_env.substitute("{{only_request}}", &mut BTreeSet::new()), "request");
    let no_env = layer(&file_vars, HashMap::new(), &globals, &request_vars, false, dynamic);
    assert_eq!(no_env.substitute("{{host}}", &mut BTreeSet::new()), "global");
    assert_eq!(no_env.substitute("{{only_file}}", &mut BTreeSet::new()), "file");
    assert_eq!(no_env.substitute("{{file_and_request}}", &mut BTreeSet::new()), "file");
    assert_eq!(no_env.substitute("{{only_request}}", &mut BTreeSet::new()), "request");
}

#[test]
fn var_inside_override_value_is_substituted() {
    let overrides = [("host".to_owned(), "{{base}}".to_owned()), ("base".to_owned(), "from-override".to_owned())];
    let env = HashMap::from([("base".to_owned(), "from-env".to_owned())]);
    let empty = HashMap::new();
    let resolver = Resolver {
        overrides: &overrides,
        file_vars: &[],
        env: Rc::new(env),
        globals: &empty,
        request_vars: &empty,
        env_first: true,
        dynamic: None,
        budget: Default::default(),
    };
    assert_eq!(resolver.substitute("{{host}}", &mut BTreeSet::new()), "from-env");
}

#[test]
fn environment_resolves_from_env_file_while_bodies_handlers_and_script_js_resolve_from_file() {
    let tmp = tempfile::tempdir().unwrap();
    let caller = tmp.path().join("orders.http");
    std::fs::write(&caller, "GET https://example.test/\n").unwrap();
    std::fs::write(tmp.path().join(PUBLIC_FILE), r#"{"dev":{"host":"from-caller"}}"#).unwrap();
    let nested = tmp.path().join("nested");
    std::fs::create_dir(&nested).unwrap();
    std::fs::write(nested.join(PUBLIC_FILE), r#"{"dev":{"host":"from-leaf"}}"#).unwrap();
    std::fs::write(nested.join("body.txt"), "BODY").unwrap();
    std::fs::write(nested.join("sign.js"), "client.log(\"signed\");\n").unwrap();
    std::fs::write(nested.join("handler.js"), "client.log(\"handled\");\n").unwrap();
    let leaf = nested.join("leaf.http");
    let text = "< ./sign.js\nGET https://{{host}}/x\n\n< ./body.txt\n\n> ./handler.js\n";
    std::fs::write(&leaf, text).unwrap();
    let prepared = crate::prepare_run(
        &crate::RunInput {
            text,
            index: 0,
            file: Some(&leaf),
            root: Some(tmp.path()),
            env: Some("dev"),
            overrides: &[],
            env_file: Some(&caller),
            env_mount: None,
            env_dir: None,
            cookies: None,
            script_time: crate::SCRIPT_TIME,
        },
        &HashMap::new(),
        &ide_core::CancellationToken::new(),
    )
    .unwrap();
    assert!(prepared.request.url.contains("from-caller"), "{}", prepared.request.url);
    assert!(!prepared.request.url.contains("from-leaf"), "{}", prepared.request.url);
    assert_eq!(prepared.request.body.unwrap().display(), "BODY");
    let logs = prepared.pre_result.expect("pre-request ran").logs;
    assert_eq!(logs, vec!["signed".to_owned()]);
    assert!(matches!(prepared.handlers.last(), Some(crate::parse::Script::File(path)) if path == "./handler.js"));
}

#[test]
fn discovers_nested_mount_sources_nearest_first_skipping_siblings_and_stopping_at_mount_root() {
    let tmp = tempfile::tempdir().unwrap();
    let outer = tmp.path();
    let mount = outer.join("scratches");
    let requests = mount.join("requests");
    let orders = requests.join("orders");
    let billing = requests.join("billing");
    let project = outer.join("project");
    for dir in [&orders, &billing, &project] {
        std::fs::create_dir_all(dir).unwrap();
    }
    // Outside mount (must never be discovered) and sibling (must be skipped).
    std::fs::write(outer.join(PUBLIC_FILE), r#"{"outside":{"host":"outside.test"}}"#).unwrap();
    std::fs::write(billing.join(PUBLIC_FILE), r#"{"billing":{"host":"billing.test"}}"#).unwrap();
    std::fs::write(project.join(PUBLIC_FILE), r#"{"project":{"host":"project.test"}}"#).unwrap();
    std::fs::write(project.join(PRIVATE_FILE), r#"{"dev":{"token":"project-secret"}}"#).unwrap();
    // Inside mount: mount root, requests (public + private), orders (public only).
    std::fs::write(mount.join(PUBLIC_FILE), r#"{"rootOnly":{"host":"root.test"}}"#).unwrap();
    std::fs::write(requests.join(PUBLIC_FILE), r#"{"dev":{"host":"shared.test","sharedOnly":"yes"}}"#).unwrap();
    std::fs::write(requests.join(PRIVATE_FILE), r#"{"dev":{"token":"shared-secret"}}"#).unwrap();
    std::fs::write(orders.join(PUBLIC_FILE), r#"{"dev":{"host":"orders.test"}}"#).unwrap();
    let list = orders.join("list.http");
    std::fs::write(&list, "GET https://{{host}}/orders\n").unwrap();

    let search = EnvSearch { project_root: Some(&project), mount_root: Some(&mount), env_dir: None };
    let sources = environment_sources(Some(&list), search);
    let labels: Vec<&str> = sources.iter().map(|s| s.label.as_str()).collect();
    assert_eq!(
        labels,
        vec!["requests/orders/http-client.env.json", "requests/http-client.env.json", "http-client.env.json"]
    );
    assert_eq!(sources[0].environments, vec!["dev"]);
    assert_eq!(sources[1].environments, vec!["dev"]);
    assert_eq!(sources[2].environments, vec!["rootOnly"]);

    // Default (no choice made): nearest directory only, no private override mixed from `requests` or `project`.
    let default_envs = Environments::load_for(Some(&list), search).unwrap();
    let default_vars = default_envs.variables(Some("dev"));
    assert_eq!(default_vars.get("host").map(String::as_str), Some("orders.test"));
    assert!(!default_vars.contains_key("sharedOnly"));
    assert!(!default_vars.contains_key("token"));

    // Explicit choice (`requests`): public + private from `requests` only, never `orders`.
    let shared_search = EnvSearch { env_dir: Some(&requests), ..search };
    let shared_envs = Environments::load_for(Some(&list), shared_search).unwrap();
    let shared_vars = shared_envs.variables(Some("dev"));
    assert_eq!(shared_vars.get("host").map(String::as_str), Some("shared.test"));
    assert_eq!(shared_vars.get("sharedOnly").map(String::as_str), Some("yes"));
    assert_eq!(shared_vars.get("token").map(String::as_str), Some("shared-secret"));

    // Variable definitions follow the active source without leaking across directories.
    let default_host = variable_definitions_for(&list, search, "host", Some("dev"));
    assert_eq!(default_host.len(), 1);
    assert_eq!(default_host[0].path.0, orders.join(PUBLIC_FILE));
    assert!(variable_definitions_for(&list, search, "token", Some("dev")).is_empty());

    let shared_token = variable_definitions_for(&list, shared_search, "token", Some("dev"));
    assert_eq!(shared_token.len(), 1);
    assert_eq!(shared_token[0].path.0, requests.join(PRIVATE_FILE));

    // Sibling and outside-mount directories are refused as explicit env_dir.
    assert!(Environments::load_for(Some(&list), EnvSearch { env_dir: Some(&billing), ..search }).is_err());
    assert!(Environments::load_for(Some(&list), EnvSearch { env_dir: Some(outer), ..search }).is_err());
    assert!(
        variable_definitions_for(&list, EnvSearch { env_dir: Some(&billing), ..search }, "host", Some("dev"))
            .is_empty()
    );

    // `environment_file_for` targets the selected directory.
    assert_eq!(environment_file_for(&list, shared_search, false).unwrap(), requests.join(PUBLIC_FILE));
    assert_eq!(environment_file_for(&list, shared_search, true).unwrap(), requests.join(PRIVATE_FILE));
    assert_eq!(environment_file_for(&list, search, true).unwrap(), orders.join(PRIVATE_FILE));
}

#[test]
fn never_mixes_public_and_private_across_directories_in_mount() {
    let tmp = tempfile::tempdir().unwrap();
    let mount = tmp.path().join("scratches");
    let requests = mount.join("requests");
    let orders = requests.join("orders");
    std::fs::create_dir_all(&orders).unwrap();
    std::fs::write(requests.join(PRIVATE_FILE), r#"{"dev":{"token":"parent-secret"}}"#).unwrap();
    std::fs::write(orders.join(PUBLIC_FILE), r#"{"dev":{"host":"orders.test"}}"#).unwrap();
    let list = orders.join("list.http");
    std::fs::write(&list, "GET https://{{host}}/orders\n").unwrap();

    let search = EnvSearch { project_root: None, mount_root: Some(&mount), env_dir: None };
    let sources = environment_sources(Some(&list), search);
    let labels: Vec<&str> = sources.iter().map(|s| s.label.as_str()).collect();
    assert_eq!(labels, vec!["requests/orders/http-client.env.json", "requests/http-client.private.env.json"]);

    let orders_vars = Environments::load_for(Some(&list), search).unwrap().variables(Some("dev"));
    assert_eq!(orders_vars.get("host").map(String::as_str), Some("orders.test"));
    assert!(!orders_vars.contains_key("token"));

    let parent_vars = Environments::load_for(Some(&list), EnvSearch { env_dir: Some(&requests), ..search })
        .unwrap()
        .variables(Some("dev"));
    assert_eq!(parent_vars.get("token").map(String::as_str), Some("parent-secret"));
    assert!(!parent_vars.contains_key("host"));
}

#[test]
fn empty_mount_falls_back_to_project_root_while_populated_mount_stays_inside_mount() {
    let tmp = tempfile::tempdir().unwrap();
    let mount = tmp.path().join("scratches");
    let project = tmp.path().join("project");
    let orders = mount.join("requests/orders");
    std::fs::create_dir_all(&orders).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join(PUBLIC_FILE), r#"{"dev":{"host":"project.test"}}"#).unwrap();
    std::fs::write(project.join(PRIVATE_FILE), r#"{"dev":{"token":"project-secret"}}"#).unwrap();
    let list = orders.join("list.http");
    std::fs::write(&list, "GET https://{{host}}/orders\n").unwrap();

    let search = EnvSearch { project_root: Some(&project), mount_root: Some(&mount), env_dir: None };
    let fallback_sources = environment_sources(Some(&list), search);
    assert_eq!(fallback_sources.len(), 1);
    assert_eq!(fallback_sources[0].dir.0, project);
    assert_eq!(Environments::load_for(Some(&list), search).unwrap().variables(Some("dev"))["host"], "project.test");

    // Once the mount itself has an env file, never leave the mount or pull project private overrides.
    std::fs::write(mount.join("requests").join(PUBLIC_FILE), r#"{"dev":{"host":"scratch.test"}}"#).unwrap();
    let mount_sources = environment_sources(Some(&list), search);
    assert_eq!(mount_sources.len(), 1);
    assert_eq!(mount_sources[0].label, "requests/http-client.env.json");
    let vars = Environments::load_for(Some(&list), search).unwrap().variables(Some("dev"));
    assert_eq!(vars.get("host").map(String::as_str), Some("scratch.test"));
    assert!(!vars.contains_key("token"));
}

#[test]
fn invalid_json_in_one_source_does_not_hide_valid_sources_and_dot_dot_cannot_escape_mount() {
    let tmp = tempfile::tempdir().unwrap();
    let mount = tmp.path().join("scratches");
    let requests = mount.join("requests");
    let orders = requests.join("orders");
    std::fs::create_dir_all(&orders).unwrap();
    std::fs::write(orders.join(PUBLIC_FILE), "{ broken").unwrap();
    std::fs::write(requests.join(PUBLIC_FILE), r#"{"dev":{"host":"shared.test"}}"#).unwrap();
    let list = orders.join("list.http");

    let sources =
        environment_sources(Some(&list), EnvSearch { project_root: None, mount_root: Some(&mount), env_dir: None });
    assert_eq!(sources.len(), 2);
    assert!(sources[0].error.is_some());
    assert!(sources[0].environments.is_empty());
    assert!(sources[1].error.is_none());
    assert_eq!(sources[1].environments, vec!["dev"]);

    let escaped = mount.join("requests").join("..").join("..").join("outside.http");
    assert!(!contains_file(&mount, &escaped));
}
