use super::*;

/// What `flutter test --machine` of Flutter 3.50 printed for a file with two groups and three tests, shortened.
const RUN: &str = r#"{"protocolVersion":"0.1.1","runnerVersion":null,"pid":15060,"type":"start","time":0}
{"suite":{"id":0,"platform":"vm","path":"/w/shop/test/cart_test.dart"},"type":"suite","time":0}
{"test":{"id":1,"name":"loading /w/shop/test/cart_test.dart","suiteID":0,"groupIDs":[],"metadata":{"skip":false,"skipReason":null},"line":null,"column":null,"url":null},"type":"testStart","time":0}

[{"event":"test.startedProcess","params":{"vmServiceUri":null}}]
{"testID":1,"result":"success","skipped":false,"hidden":true,"type":"testDone","time":8963}
{"group":{"id":2,"suiteID":0,"parentID":null,"name":"","metadata":{"skip":false,"skipReason":null},"testCount":3,"line":null,"column":null,"url":null},"type":"group","time":8965}
{"group":{"id":3,"suiteID":0,"parentID":2,"name":"cart","metadata":{"skip":false,"skipReason":null},"testCount":3,"line":4,"column":3,"url":"file:///w/shop/test/cart_test.dart"},"type":"group","time":8969}
{"test":{"id":4,"name":"cart adds","suiteID":0,"groupIDs":[2,3],"metadata":{"skip":false,"skipReason":null},"line":5,"column":5,"url":"file:///w/shop/test/cart_test.dart"},"type":"testStart","time":8970}
{"testID":4,"messageType":"print","message":"hello from adds","type":"print","time":8994}
{"testID":4,"result":"success","skipped":false,"hidden":false,"type":"testDone","time":9000}
{"group":{"id":5,"suiteID":0,"parentID":3,"name":"cart coupons","metadata":{"skip":false,"skipReason":null},"testCount":2,"line":9,"column":5,"url":"file:///w/shop/test/cart_test.dart"},"type":"group","time":9001}
{"test":{"id":6,"name":"cart coupons fails on 'request'","suiteID":0,"groupIDs":[2,3,5],"metadata":{"skip":false,"skipReason":null},"line":473,"column":18,"url":"package:flutter_test/src/widget_tester.dart","root_line":10,"root_column":7,"root_url":"file:///w/shop/test/cart_test.dart"},"type":"testStart","time":9001}
{"testID":6,"error":"Expected: <3>\n  Actual: <2>\nno match\n","stackTrace":"package:matcher                                     expect\npackage:flutter_test/src/widget_tester.dart 473:18  expect\ntest/cart_test.dart 11:9                            main.<fn>.<fn>.<fn>\n","isFailure":true,"type":"error","time":9024}
{"testID":6,"result":"failure","skipped":false,"hidden":false,"type":"testDone","time":9024}
{"test":{"id":7,"name":"cart coupons later","suiteID":0,"groupIDs":[2,3,5],"metadata":{"skip":true,"skipReason":"not yet"},"line":13,"column":7,"url":"file:///w/shop/test/cart_test.dart"},"type":"testStart","time":9025}
{"testID":7,"messageType":"skip","message":"Skip: not yet","type":"print","time":9025}
{"testID":7,"result":"success","skipped":true,"hidden":false,"type":"testDone","time":9025}
{"success":false,"type":"done","time":9035}
"#;

fn config(command: &str, args: &[&str]) -> RunConfig {
    let value = serde_json::json!({"id": "c", "name": "c", "kind": "dart-test", "command": command, "args": args,
        "env": {}, "detected": false, "isTest": true, "allowParallel": false});
    serde_json::from_value(value).unwrap()
}

fn results(events: &[Event]) -> Vec<(String, Status, Option<f64>)> {
    let done = events.iter().filter_map(|e| match e {
        Event::Result { path, status, ms } if *status != Status::Running => Some((path.join(" > "), *status, *ms)),
        _ => None,
    });
    done.collect()
}

#[test]
fn results_are_named_by_file_groups_and_test() {
    let mut parser = Parser::default();
    parser.set_cwd("/w/shop");
    let events: Vec<Event> = RUN.lines().flat_map(|l| parser.feed(l)).collect();
    assert!(parser.end().is_empty());
    let file = "test/cart_test.dart";
    assert_eq!(
        results(&events),
        [
            (format!("{file} > cart > adds"), Status::Passed, Some(30.)),
            (format!("{file} > cart > coupons > fails on 'request'"), Status::Failed, Some(23.)),
            (format!("{file} > cart > coupons > later"), Status::Skipped, Some(0.)),
        ]
    );
    let places: Vec<(&str, Option<u32>)> = events
        .iter()
        .filter_map(|e| {
            if let Event::Location { target, .. } = e { Some((target.path.as_str(), target.line)) } else { None }
        })
        .collect();
    // The user's line of a `testWidgets`, then the line that failed.
    assert_eq!(places, [(file, Some(5)), (file, Some(10)), (file, Some(11)), (file, Some(13))]);
    let printed = events.iter().any(|e| matches!(e, Event::Output { line, .. } if line == "hello from adds"));
    assert!(printed);
}

#[test]
fn a_file_that_does_not_compile_fails_as_a_whole() {
    let mut parser = Parser::default();
    parser.set_cwd("/w/shop");
    let run = r#"{"suite":{"id":0,"platform":"vm","path":"/w/shop/test/a_test.dart"},"type":"suite","time":0}
{"test":{"id":1,"name":"loading /w/shop/test/a_test.dart","suiteID":0,"groupIDs":[]},"type":"testStart","time":0}
{"testID":1,"error":"Failed to load \"/w/shop/test/a_test.dart\": Compilation failed","stackTrace":"","isFailure":false,"type":"error","time":5}
{"testID":1,"result":"error","skipped":false,"hidden":false,"type":"testDone","time":6}"#;
    let events: Vec<Event> = run.lines().flat_map(|l| parser.feed(l)).collect();
    assert_eq!(results(&events), [("test/a_test.dart".to_owned(), Status::Failed, Some(6.))]);
}

#[test]
fn the_console_shows_lines_and_not_json() {
    let mut console = Console::default();
    let chunks = RUN.as_bytes().chunks(37).map(|c| std::str::from_utf8(c).unwrap());
    let shown: String = chunks.map(|c| console.filter(c)).collect::<String>() + &console.flush();
    let expected = "\nhello from adds\n\u{2713} cart adds (30 ms)\n\u{2717} cart coupons fails on 'request'\n    Expected: <3>\n      Actual: <2>\n    no match\n    package:matcher                                     expect\n    package:flutter_test/src/widget_tester.dart 473:18  expect\n    test/cart_test.dart 11:9                            main.<fn>.<fn>.<fn>\nSkip: not yet\n\u{25cb} cart coupons later\n\n1 passed, 1 failed, 1 skipped\n";
    assert_eq!(shown, expected);
    let mut console = Console::default();
    assert_eq!(console.filter("Building the app..."), "Building the app...", "shown before its line ends");
}

#[test]
fn a_run_reports_as_json_and_reruns_its_failed_tests() {
    let run = with_reporter(config("flutter", &["test", "test/cart_test.dart", "--name", "^cart "]));
    assert_eq!(run.args[..3], ["test", "--reporter", "json"]);
    assert!(reports(&run) && with_reporter(run.clone()).args == run.args);
    let own = with_reporter(config("dart", &["test", "-r", "expanded"]));
    assert!(own.args.len() == 3 && !reports(&own));
    assert_eq!(debug_args(&run), (Some("test/cart_test.dart".into()), vec!["--name".into(), "^cart ".into()]));

    let failed = ["test/cart_test.dart", "cart", "costs $2"].map(str::to_owned).to_vec();
    let args = rerun_args(&run, &[&failed]).unwrap();
    assert_eq!(args[3..], ["test/cart_test.dart", "--name", r"^(?:cart costs \$2)$"]);
    let patrol = config("patrol", &["test", "--target", "patrol_test/a_test.dart"]);
    assert!(is_patrol(&patrol) && !reports(&patrol));
    let failed = vec!["patrol_test/b_test.dart".to_owned(), "signs in".into()];
    assert_eq!(rerun_args(&patrol, &[&failed]).unwrap(), ["test", "--target", "patrol_test/b_test.dart"]);
}

#[test]
fn patrols_lines_are_results() {
    // As `patrol_log` prints them, colours included.
    let run = "🧪 app_test signs in\n\u{1b}[90m✓ 1. tap widgets with text \"Sign in\".\u{1b}[0m\n\
        ✅ signs in \u{1b}[90m(patrol_test/app_test.dart)\u{1b}[0m \u{1b}[90m(12s)\u{1b}[0m\n\
        🧪 flows.pay_test pays\n❌ pays \u{1b}[90m(patrol_test/flows/pay_test.dart)\u{1b}[0m\nExpected: exactly one widget\n\
        ⏩ app_test later\n\nTest summary:\n📝 Total: 3\n✅ Successful: 1\n❌ Failed: 1\n  - pays (patrol_test/flows/pay_test.dart)\n⏩ Skipped: 1\n";
    let mut parser = PatrolParser::default();
    let events: Vec<Event> = run.lines().flat_map(|l| parser.feed(l)).collect();
    assert_eq!(
        results(&events),
        [
            ("patrol_test/app_test.dart > signs in".to_owned(), Status::Passed, Some(12_000.)),
            ("patrol_test/flows/pay_test.dart > pays".to_owned(), Status::Failed, None),
            ("app_test.dart > later".to_owned(), Status::Skipped, None),
        ]
    );
    let output: Vec<&str> = events
        .iter()
        .filter_map(|e| if let Event::Output { line, .. } = e { Some(line.as_str()) } else { None })
        .collect();
    assert_eq!(output, ["Expected: exactly one widget"]);
}
