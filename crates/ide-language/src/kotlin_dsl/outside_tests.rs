use super::*;
use crate::{KotlinRole, KtorVersion, kotlin_paints_with};

/// `role: word` of the words of `text` that other files say something about.
fn words(text: &str, others: &[&str]) -> Vec<String> {
    words_of(text, others, KtorVersion(3, 3, 1))
}

fn words_of(text: &str, others: &[&str], ktor: KtorVersion) -> Vec<String> {
    let others: Vec<KotlinDeclared> = others.iter().map(|t| kotlin_declared(t)).collect();
    let names = KotlinNames::of(text, others.iter());
    let found = kotlin_paints_with(text, ktor, &names);
    assert!(found.windows(2).all(|w| w[0].0.end <= w[1].0.start), "{found:?}");
    let quiet = [KotlinRole::LambdaBrace, KotlinRole::Template, KotlinRole::InstanceProperty];
    found.into_iter().filter(|(_, r)| !quiet.contains(r)).map(|(at, role)| format!("{role:?}: {}", &text[at])).collect()
}

const ORDERS: &str = "package shop.orders\n\nimport io.ktor.server.routing.Route\n\nconst val LIMIT = 10\nvar total = 0\nprivate val secret = 1\nfun parse(text: String) = 1\nsuspend fun load() = 1\nfun Order.describe() = \"\"\ninfix fun Order.joins(o: Order) = 1\nfun Route.orders() { }\nprivate fun hidden() {}\n\ndata class Order(val id: Int, var note: String) {\n    val size = 1\n    fun close() {}\n    enum class Status(val code: Int) { @Deprecated(\"x\") NEW(1), SENT(2) { override fun a() = 1 }; fun next() = NEW }\n}\nenum class Kind { A, B }\n";

#[test]
fn a_file_tells_what_others_see_of_it() {
    let found = kotlin_declared(ORDERS);
    assert_eq!(found.package, "shop.orders");
    let mut functions: Vec<_> = found.functions.keys().map(String::as_str).collect();
    functions.sort_unstable();
    assert_eq!(functions, ["describe", "joins", "load", "orders", "parse"]);
    assert!(found.functions["load"].as_ref().unwrap().suspends);
    assert_eq!(found.functions["orders"].as_ref().unwrap().scope.as_deref(), Some("Route"));
    assert_eq!(found.properties, [("LIMIT".to_owned(), false), ("total".to_owned(), true)].into());
    let order = &found.types["Order"];
    assert_eq!(
        order.properties,
        [("id", false), ("note", true), ("size", false)].map(|(n, m)| (n.to_owned(), m)).into()
    );
    assert_eq!(order.own, ["id", "note", "size", "close"].map(str::to_owned).into());
    assert_eq!(found.types["Order.Status"].entries, ["NEW", "SENT"]);
    assert_eq!(found.types["Kind"].entries, ["A", "B"]);
}

#[test]
fn names_of_the_package_and_of_imports_have_their_colour() {
    let body = "fun Order.f() {\n    parse(LIMIT); load(); total\n    describe(); this joins this; secret; hidden()\n}\nfun Route.g() { orders() }\n";
    let head = "import io.ktor.server.routing.Route\n\n";
    let expected = [
        "PackageCall: parse",
        "PackageProperty: LIMIT",
        "SuspendCall: load",
        "MutablePackageProperty: total",
        "ExtensionCall: describe",
        "ExtensionCall: joins",
        "ExtensionCall: orders",
    ];
    assert_eq!(words(&format!("package shop.orders\n{head}{body}"), &[ORDERS]), expected);
    assert_eq!(words(&format!("package shop\nimport shop.orders.*\n{head}{body}"), &[ORDERS]), expected);
    // Ktor 2 marks its routes as a DSL.
    let old = words_of(&format!("package shop.orders\n{head}{body}"), &[ORDERS], KtorVersion(2, 3, 0));
    assert_eq!(old.last().unwrap(), "Dsl(2): orders");
    // Of another package without an import, and of a library.
    assert_eq!(words(&format!("package shop\n{head}{body}"), &[ORDERS]), [""; 0]);
    let imported = "package shop\nimport shop.orders.parse as read\nimport shop.orders.LIMIT\nimport other.load\nval a = read(LIMIT)\nval b = parse(total)\n";
    let found = words(imported, &[ORDERS]);
    assert_eq!(found, ["PackageProperty: a", "PackageCall: read", "PackageProperty: LIMIT", "PackageProperty: b"]);
}

#[test]
fn a_name_that_may_be_something_else_stays_plain() {
    let other = "package shop\nfun String.render() = 1\nfun String.close() = 1\nfun String.only() = 1\nclass Page { fun render() {} }\nval title = 1\nfun twice() = 1\n";
    let more = "package shop\nsuspend fun twice() = 1\n";
    let of = |body: &str| words(&format!("package shop\nfun f(title: Int, s: String) {{ {body} }}\n"), &[other, more]);
    assert_eq!(of("s.render(); s.close(); s.only()"), ["ExtensionCall: only"]);
    assert_eq!(of("g(title); twice()"), [""; 0], "a parameter, and two functions of different kinds");
    assert_eq!(of("x.title; x.twice()"), [""; 0]);
    let own = "package shop\nfun only() = 1\nval title = 2\nval a = only() + title\n";
    assert_eq!(
        words(own, &[other]),
        ["PackageProperty: title", "PackageProperty: a", "PackageCall: only", "PackageProperty: title"]
    );
}

#[test]
fn constants_of_enums_are_told_by_their_enum() {
    let of = |text: &str| -> Vec<String> {
        words(text, &[ORDERS]).into_iter().filter_map(|w| Some(w.strip_prefix("EnumEntry: ")?.to_owned())).collect()
    };
    assert_eq!(of("package shop.orders\nval a = Kind.A.name + Order.Status.SENT + Kind.C + other.A\n"), ["A", "SENT"]);
    assert_eq!(of("package shop\nimport shop.orders.Kind\nval a = Kind.B\n"), ["B"]);
    assert_eq!(
        of(
            "package shop\nimport shop.orders.Kind.*\nimport shop.orders.Order.Status.NEW\nval a = f(A, B, NEW, SENT)\n"
        ),
        ["A", "B", "NEW"]
    );
    assert_eq!(of("package shop\nval a = Kind.A\n"), [""; 0]);
    let own =
        "enum class Own(val a: Int) {\n    ONE(1),\n    TWO(2) { },\n    ;\n    fun f() = ONE\n}\nval x = Own.TWO\n";
    assert_eq!(of(own), ["ONE", "TWO", "TWO"]);
}

#[test]
fn a_var_of_a_class_of_another_file_is_underlined() {
    let text = "package shop.orders\nfun f(order: Order) { order.note = order.id.toString() }\n";
    assert_eq!(words(text, &[ORDERS]), ["MutableProperty: note"]);
}

#[test]
fn broken_and_cyrillic_files_are_read() {
    let other = "package магазин\r\nfun заказать() {}\r\nenum class Вид { ОДИН, ДВА }\r\n";
    assert_eq!(
        words("package магазин\r\nval а = заказать(Вид.ДВА)\r\n", &[other]),
        ["PackageProperty: а", "PackageCall: заказать", "EnumEntry: ДВА"]
    );
    for end in 0..ORDERS.len() {
        kotlin_declared(&ORDERS[..end]);
        kotlin_declared(&ORDERS[end..]);
    }
}
