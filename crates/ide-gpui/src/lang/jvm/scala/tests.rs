use super::*;
use core::prelude::v1::test;

// The names are the ones ScalaTest 3.2.19 gives these specs (`Suite.testNames`).

const REL: &str = "src/test/scala/StackSpec.scala";

fn source(style: &str, body: &str) -> String {
    let package = style.to_lowercase();
    format!("package com.acme\nimport org.scalatest.{package}.{style}\nclass StackSpec extends {style} {{\n{body}\n}}")
}

/// `line kind path` of each target after the class, lines counted from the first one of the class body.
fn pick(text: &str) -> Vec<String> {
    let line = |t: &Target| {
        let kind = if t.kind == Kind::Suite { "suite" } else { "test" };
        format!("{} {kind} {}", t.row - 3, t.path[1..].join(" | "))
    };
    targets(text).iter().skip(1).map(line).collect()
}

fn check(style: &str, body: &str, expected: &[&str]) {
    assert_eq!(pick(&source(style, body)), expected, "{body}");
}

fn tasks(style: &str, body: &str) -> Vec<Option<String>> {
    let text = source(style, body);
    targets(&text).iter().map(|t| task(t, &text)).collect()
}

/// The tests of each scope.
fn scopes(style: &str, body: &str) -> Vec<Vec<String>> {
    let found = read(&source(style, body)).into_iter().filter(|(t, _)| t.kind == Kind::Suite);
    found.filter_map(|(_, select)| if let Select::ScalaTest(tests) = select { Some(tests) } else { None }).collect()
}

const FLAT: &str = r#""A Stack" should "pop" in {
  val s = new Stack
  s should be ("empty")
}
it must "peek" taggedAs (Slow, Db) in {}
they can "fly" taggedAs Slow in { x => }
ignore should "be ignored" in {}
it should "be ignored too" ignore {}
it should "be pending" is (pending)
it should "wrap a name that is too long for the line" in
  withStack { s => }
it should
  "wrap before the name" in {}
behavior of "An empty Set"
it should "have size 0" in {}
"Other" should "x" ignore {}
it should "follow an ignored test" in {}"#;

#[test]
fn flat_spec_tests_have_the_last_subject() {
    check(
        "AnyFlatSpec",
        FLAT,
        &[
            "0 test A Stack | should pop",
            "4 test A Stack | must peek",
            "5 test A Stack | can fly",
            "9 test A Stack | should wrap a name that is too long for the line",
            "11 test A Stack | should wrap before the name",
            "13 suite An empty Set",
            "14 test An empty Set | should have size 0",
            "16 test Other | should follow an ignored test",
        ],
    );
    let tasks = tasks("AnyFlatSpec", FLAT);
    assert_eq!(tasks[0].as_deref(), Some("testOnly com.acme.StackSpec"));
    assert_eq!(tasks[1].as_deref(), Some("testOnly com.acme.StackSpec -- -t \"A Stack should pop\""));
    assert_eq!(tasks[6].as_deref(), Some("testOnly com.acme.StackSpec -- -t \"An empty Set should have size 0\""));
    check("AnyFlatSpec", "behavior.of(\"A\")\nit should \"a\" in {}", &["0 suite A", "1 test A | should a"]);
}

#[test]
fn word_spec_scopes_nest() {
    let body = r#""A Set" when {
  "empty" should {
    "have size 0" in {}
    "throw" when { "head is called" in {} }
    "be ignored" ignore {}
  }
  "full" which {
    "is big" must {
      "be tagged" taggedAs Slow in {}
    }
  }
}
it should {
  "repeat the subject" in {}
}
"top" in {}"#;
    check(
        "AnyWordSpec",
        body,
        &[
            "0 suite A Set",
            "1 suite A Set | when empty",
            "2 test A Set | when empty | should have size 0",
            "3 suite A Set | when empty | should throw",
            "6 suite A Set | when full which",
            "7 suite A Set | when full which | is big",
            "8 test A Set | when full which | is big | must be tagged",
            "12 suite A Set",
            "13 test A Set | should repeat the subject",
            "15 test top",
        ],
    );
    let expected = "testOnly com.acme.StackSpec -- -t \"A Set when empty should have size 0\" \
                    -t \"A Set when empty should throw when head is called\"";
    assert_eq!(tasks("AnyWordSpec", body)[2].as_deref(), Some(expected));
    let text = source("AnyWordSpec", body);
    assert_eq!(targets(&text)[2].name, "StackSpec.A Set when empty");
    let that = scopes("AnyWordSpec", "\"B\" which {\n  \"p\" in {}\n}\nit must {\n  \"q\" in {}\n}");
    assert_eq!(that.last().unwrap(), &["B which must q"]);
}

#[test]
fn fun_spec_and_free_spec_scopes_nest() {
    let body = r#"describe("A Set") {
  describe("empty") {
    it("has size 0") { assert(f("it") === 0) }
    they("are tagged", Slow, Db) {}
    ignore("is ignored") {}
  }
  it("""has "quotes" and \ """) {}
}
it("top") {}"#;
    check(
        "AnyFunSpec",
        body,
        &[
            "0 suite A Set",
            "1 suite A Set | empty",
            "2 test A Set | empty | has size 0",
            "3 test A Set | empty | are tagged",
            "6 test A Set | has \"quotes\" and \\",
            "8 test top",
        ],
    );
    let expected = r#"testOnly com.acme.StackSpec -- -t "A Set has \"quotes\" and \\""#;
    assert_eq!(tasks("AnyFunSpec", body)[5].as_deref(), Some(expected));
    let free = "\"A Set\" - {\n  \"empty\" - {\n    \"has size 0\" in {}\n  }\n}";
    check("AnyFreeSpec", free, &["0 suite A Set", "1 suite A Set | empty", "2 test A Set | empty | has size 0"]);
}

fn rows(text: &str) -> Vec<String> {
    targets(text).iter().map(|t| format!("{} {}", t.row, t.path.join(" | "))).collect()
}

#[test]
fn indented_bodies_and_long_headings_are_read() {
    let src = r#"import org.scalatest.funspec.AnyFunSpec
class FunTest extends AnyFunSpec:
  describe("A"):
    it("b"):
      assert(true)
    describe("c"):
      it("d") {}
  it("top") {}

class WordTest extends org.scalatest.wordspec.AnyWordSpec:
  "A" should:
    "b" in:
      assert(true)"#;
    let expected = [
        "1 FunTest",
        "2 FunTest | A",
        "3 FunTest | A | b",
        "5 FunTest | A | c",
        "6 FunTest | A | c | d",
        "7 FunTest | top",
        "9 WordTest",
        "10 WordTest | A",
        "11 WordTest | A | should b",
    ];
    assert_eq!(rows(src), expected);
    let wrapped = r#"import org.scalatest.matchers._
@Slow
class StackSpec(using Db)
    extends UnitSpec
    with Matchers
    with BeforeAndAfterEach {
  "A Stack" should "pop" in {}
}
class Marker
class Other extends UnitSpec {
  "Other" should "run" in {}
}"#;
    let expected = ["2 StackSpec", "6 StackSpec | A Stack | should pop", "9 Other", "10 Other | Other | should run"];
    assert_eq!(rows(wrapped), expected);
    // The same words in another framework (Specs2) aren't ScalaTest's.
    assert_eq!(rows(&wrapped.replace("org.scalatest.matchers", "org.specs2.mutable")), [""; 0]);
}

#[test]
fn computed_names_have_no_test_and_no_scope() {
    let word = r#""A" when {
  "plain" should { "run" in {} }
  "looped" should {
    "run" in {}
    for (n <- 1 to 3) { s"run $n" in {} }
  }
  s"computed $x" should { "run" in {} }
}
"shared" should { "run" in {}
  behave like stack(1)
}"#;
    let expected = ["1 suite A | when plain", "3 test A | when looped | should run", "8 test shared | should run"];
    check("AnyWordSpec", word, &expected);
    let flat = r#""A" should "a" in {}
s"B $x" should "b" in {}
it should "not be A's" in {}
"C" should behave like stack(1)
it should "be C's" in {}
behavior of name
it should "not be C's" in {}
behavior of "D"
it should "d" in {}
it should s"d $x" in {}"#;
    check("AnyFlatSpec", flat, &["0 test A | should a", "4 test C | should be C's", "8 test D | should d"]);
}

#[test]
fn comments_strings_and_other_blocks_hold_no_tests() {
    let fun = r#"// it("commented") {}
/* describe("commented") { it("x") {} } */
val note = """
it("in a string") {}
"""
def helper(): Unit = { it("in a method") {} }
it("real") {
  "a" should be ("a")
}"#;
    check("AnyFunSpec", fun, &["6 test real"]);
    let quotes = r#"val key = 'name
val raw = Seq("""say "hi"""")
val open = Map('id -> {
  1
})
"A Stack" should "pop" in {}"#;
    check("AnyFlatSpec", quotes, &["5 test A Stack | should pop"]);
    let wrapped = r#"describe("A") {
  it("a") { f(MediaRanges.`application/*`) }
  it("b") { s"set: ${request.attrs
    .get("}")} \" $$" }
  it("c") { s"""${ Map("k" -> 1).map { x => x } }"""" }
  it("d") {}
}"#;
    check("AnyFunSpec", wrapped, &["0 suite A", "1 test A | a", "2 test A | b", "4 test A | c", "5 test A | d"]);
    assert_eq!(scopes("AnyFunSpec", wrapped), [["A a", "A b", "A c", "A d"]]);
}

#[test]
fn the_subject_outlives_declarations_and_wrapped_statements() {
    let flat = r#""A" should "a" in
  program.asserting(_ should be (1))
import should.Matchers._
val can = 1
def check(s: Stack) =
  "abc" should be ("abc")
it should "b" taggedAs Tag("slow") in {}
it should "c" taggedAs (Tag("slow"), Db) in {}
{ x should be (1) }
it should "d" in {}; it should "same line" in {}"#;
    let expected = ["0 test A | should a", "6 test A | should b", "7 test A | should c", "9 test A | should d"];
    check("AnyFlatSpec", flat, &expected);
}

#[test]
fn a_scope_whose_tests_a_helper_may_add_to_is_not_offered() {
    let flat = "behavior of \"A\"\nit should \"a\" in {}\nignore should \"b\" in {}\nit should \"c\" in {}";
    assert_eq!(scopes("AnyFlatSpec", flat), [["A should a", "A should c"]]);
    let fun = |call: &str| {
        scopes("AnyFunSpec", &format!("describe(\"A\") {{\n  val s = new Stack()\n  {call}\n  it(\"a\") {{}}\n}}"))
    };
    assert_eq!(fun("info(\"note\")"), [["A a"]]);
    for call in [
        "commonTests(1)",
        "commonTests",
        "Shared.commonTests()",
        "stacks.foreach(commonTests)",
        "for (s <- stacks) commonTests(s)",
        "if (linux) { commonTests() }",
    ] {
        assert!(fun(call).is_empty(), "{call}");
    }
}

#[test]
fn part_of_a_name_and_a_test_in_a_method_have_no_icon() {
    check(
        "AnyWordSpec",
        "\"A\" should {\n  \"a long \" +\n  \"name\" in {}\n  \"k\" in {}\n}",
        &["3 test A | should k"],
    );
    check("AnyFlatSpec", "\"A\" should \"x \" +\n  \"y\" in {}\nit should \"z\" in {}", &["2 test A | should z"]);
    let fun = "def shared(s: Stack) =\n    it(\"in a method\") {}\n    it(\"in a method too\") {}\nit(\"real\") {}";
    check("AnyFunSpec", fun, &["3 test real"]);
}

#[test]
fn long_and_large_specs_are_read_quickly() {
    let names = |count: usize| {
        let tests: String = (0..count).map(|i| format!("  it(\"{}{i}\") {{}}\n", "x".repeat(80))).collect();
        targets(&source("AnyFunSpec", &format!("describe(\"A\") {{\n{tests}}}"))).len()
    };
    // No scope has more names than a command line can hold.
    assert_eq!((names(50), names(100)), (52, 101));
    let start = std::time::Instant::now();
    let long = format!("\"\"\"{}\"\"\"", "x ".repeat(20_000));
    let flat = format!("val json =\n{long}\nval other =\n  {long}\n\"A\" should \"a\" in {{}}");
    check("AnyFlatSpec", &flat, &["4 test A | should a"]);
    let block = "describe(\"s\") {\n  it(\"t\") { assert(x.in(y) === \"z\") }\n}\n";
    assert_eq!(targets(&source("AnyFunSpec", &block.repeat(5000))).len(), 10_001);
    // Unfinished code nested without end.
    targets(&source("AnyFunSpec", &"describe(\"s\") {\n".repeat(5000)));
    targets(&source("AnyFunSpec", &"s\"${".repeat(5000)));
    assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
}

const SUITES: &str = r#"package com.acme
package calc

import org.junit.Test

class CalcTest extends munit.FunSuite {
  test("adds (numbers)") {}
  test("a*b") {}
  test(s"computed $x") {}
}

class JUnitTest {
  @Test def adds(): Unit = {}
  def helper(): Unit = {}
}

class Other extends Base {
  test("unknown") {}
}"#;

#[test]
fn fun_suites_and_junit_tests_run_by_their_name() {
    let found = targets(SUITES);
    let runs: Vec<_> = found.iter().map(|t| (t.row, task(t, SUITES).unwrap_or_default())).collect();
    let munit = |filter: &str| format!("testOnly com.acme.calc.CalcTest{filter}");
    let expected = [
        (5, munit("")),
        (6, munit(r#" -- "com.acme.calc.CalcTest.adds (numbers)""#)),
        (7, munit(r#" -- "--tests=^a\\*b$""#)),
        (11, "testOnly com.acme.calc.JUnitTest".to_owned()),
        (12, r#"testOnly com.acme.calc.JUnitTest -- "--tests=^adds$""#.to_owned()),
        (16, "testOnly com.acme.calc.Other".to_owned()),
        (17, String::new()),
    ];
    assert_eq!(runs, expected);
    check("AnyFunSuite", "test(\"adds\") {}", &["0 test adds"]);
    assert_eq!(
        tasks("AnyFunSuite", "test(\"adds\") {}")[1].as_deref(),
        Some("testOnly com.acme.StackSpec -- -t \"adds\"")
    );
}

#[test]
fn a_test_runs_in_the_project_of_its_folder() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(root.join("project")).unwrap();
    std::fs::write(root.join("project/build.properties"), "sbt.version=1.11.7").unwrap();
    let script = "lazy val root = (project in file(\".\")).aggregate(core)\n// val old = project in file(\"web\")\nlazy val core = (project in file(\"modules/core\"))\nlazy val api = project.dependsOn(core)\n";
    std::fs::write(root.join("build.sbt"), script).unwrap();
    let text = source("AnyFlatSpec", FLAT);
    let run = |module: &str| {
        let rel = format!("{module}{REL}");
        let c = crate::exec::targets::config_in(&targets(&text)[1], &root.join(&rel), &rel, Some(&text)).unwrap();
        assert_eq!((c.kind.as_str(), c.cwd.unwrap().as_ref()), ("sbt", root));
        assert_eq!(c.command, "sbt");
        c.args
    };
    let one = "testOnly com.acme.StackSpec -- -t \"A Stack should pop\"";
    assert_eq!(run(""), [one]);
    assert_eq!(run("modules/core/"), [format!("core/{one}")]);
    assert_eq!(run("api/"), [format!("api/{one}")]);
    assert_eq!(run("web/"), [one]);
}

#[test]
fn gradle_runs_only_what_it_can_select() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("build.gradle"), "").unwrap();
    let file = dir.path().join(REL);
    let kept = |text: &str| {
        let mut found = targets(text);
        retain_runnable(&mut found, &file, REL, text);
        let args = |t: &Target| crate::exec::targets::config_in(t, &file, REL, Some(text)).unwrap().args.pop().unwrap();
        found.iter().map(args).collect::<Vec<_>>()
    };
    assert_eq!(kept(&source("AnyFlatSpec", FLAT)), ["com.acme.StackSpec"]);
    let junit =
        ["com.acme.calc.CalcTest", "com.acme.calc.JUnitTest", "com.acme.calc.JUnitTest.adds", "com.acme.calc.Other"];
    assert_eq!(kept(SUITES), junit);
}

#[test]
fn results_belong_to_the_test_the_scope_and_the_class() {
    let path = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
    let result = path(&["StackSpec", "A", "when x", "should pop"]);
    for of in [
        &["com.acme.StackSpec"][..],
        &["com.acme.StackSpec", "A"],
        &["com.acme.StackSpec", "A", "when x", "should pop"],
    ] {
        assert!(covers(&path(of), &result), "{of:?}");
    }
    assert!(!covers(&path(&["com.acme.StackSpec", "when x"]), &result));
    assert!(!covers(&path(&["com.acme.Other"]), &result));
}
