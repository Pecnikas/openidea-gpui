use crate::{KotlinNames, KotlinRole, KtorVersion, kotlin_declared, kotlin_paints_with};

const TYPES: &str = "interface Shape { val name: String }\nclass Circle(val r: Int, override val name: String) : Shape { fun grow() {}\n override fun toString() = \"\" }\nclass Box<T>(val side: T)\n";

/// The uses with a smart cast in the body of a function, each with what it takes.
fn cast(body: &str) -> Vec<String> {
    let text = format!("class K(private val kept: Shape?) {{\n fun f(x: Shape?, y: Any) {{\n{body}\n }}\n}}\n");
    let other = [kotlin_declared(TYPES)];
    let found = kotlin_paints_with(&text, KtorVersion::default(), &KotlinNames::of(&text, other.iter()));
    assert!(found.windows(2).all(|w| w[0].0.end <= w[1].0.start), "{found:?}");
    let cast = [KotlinRole::SmartCast, KotlinRole::SmartCastProperty];
    let shown = |at: std::ops::Range<usize>| {
        let rest = &text[at.end + 1..];
        let end = rest.find(|c: char| !c.is_alphanumeric()).unwrap_or(rest.len());
        format!("{}.{}", &text[at], &rest[..end])
    };
    found.into_iter().filter(|(_, role)| cast.contains(role)).map(|(at, _)| shown(at)).collect()
}

#[test]
fn a_tested_value_is_cast_where_the_test_holds() {
    for (body, expected) in [
        ("if (x is Circle) { x.grow() }\nx.grow()", vec!["x.grow"]),
        ("if (x is Circle) x.grow() else x.r", vec!["x.grow"]),
        ("if (x is Circle && x.r > 1) print(x.r)", vec!["x.r", "x.r"]),
        ("if (x !is Circle || x.r > 1) return\nx.r", vec!["x.r", "x.r"]),
        ("if (x !is Circle) { log()\n return }\nx.r\nx.grow()", vec!["x.r", "x.grow"]),
        ("if (x !is Circle) { log() } else { x.r }", vec!["x.r"]),
        ("if (y is Box<*>) { y.side }", vec!["y.side"]),
        (
            "when (x) {\n is Circle -> x.r\n is Box<*> -> { x.side }\n is A, is B -> x.r\n else -> x.r\n}",
            vec!["x.r", "x.side"],
        ),
        ("when (val z = make()) { is Circle -> z.r }", vec!["z.r"]),
        ("require(y is Circle)\ny.r", vec!["y.r"]),
        ("if (x != null) { x.name }\nif (null != x) x.name", vec!["x.name"]),
        ("if (x == null) return\nx.name", vec!["x.name"]),
        ("checkNotNull(x) { \"no\" }\nprint(\"${x.name}\")", vec!["x.name"]),
        ("if (kept != null) kept.name", vec!["kept.name"]),
        ("while (x != null) { x.name }", vec!["x.name"]),
    ] {
        assert_eq!(cast(body), expected, "{body}");
    }
}

#[test]
fn what_needs_no_cast_or_may_not_be_one_is_left_alone() {
    for body in [
        // The supertype has them.
        "if (x is Circle) { x.name\n x.toString() }",
        "if (x is Unknown) x.r",
        "if (x is Circle || y is Circle) x.r",
        "if (!(x is Circle)) x.r",
        "if (x != null) { x?.name\n x.let { }\n x.orEmpty()\n print(x) }",
        "if (x == null) log()\nx.name",
        "if (x != null) { val x = 1\n x.dec() }",
        "var v = x\nif (v != null) { v = make()\n v.name }",
        "if (a.x != null) a.x.name",
        "if (x == null) return else log()",
        "if (x is Circle",
        "when (x) { is Circle",
        "if (x != null)",
    ] {
        assert_eq!(cast(body), [""; 0], "{body}");
    }
}

/// It runs on every key typed.
#[test]
fn a_long_file_takes_linear_time() {
    let of = |functions: usize| {
        let one = "fun f(x: Shape?) {\n    if (x == null) return\n    if (x is Circle) { x.grow(); x.r }\n    when (x) { is Circle -> x.r }\n}\n";
        let text = one.repeat(functions);
        let names = KotlinNames::of(&text, [kotlin_declared(TYPES)].iter());
        let start = std::time::Instant::now();
        assert!(!kotlin_paints_with(&text, KtorVersion::default(), &names).is_empty());
        start.elapsed()
    };
    of(100);
    let (short, long) = (of(1_000), of(8_000));
    assert!(long < short * 40, "{short:?} {long:?}");
}
