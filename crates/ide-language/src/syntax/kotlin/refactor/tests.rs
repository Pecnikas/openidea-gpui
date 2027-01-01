use super::*;

fn lang() -> LanguageId {
    LanguageId::new("kotlin")
}

fn apply(text: &str, mut edits: Vec<(Range<usize>, String)>) -> String {
    edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
    let mut out = text.to_owned();
    for (r, t) in edits {
        out.replace_range(r, &t);
    }
    out
}

const SHOP: &str = "class Shop {
    fun price(item: Item, qty: Int = 1, note: String): Int {
        val total = item.price * qty
        return total + note.length
    }
}

fun main() {
    val s = Shop()
    s.price(Item(), 2, \"a\")
    s.price(item = Item(), note = \"b\")
    s.price(Item(), note = \"c\")
}
";

fn params(spec: &[(&str, &str, Option<usize>, &str)]) -> Vec<NewParam> {
    spec.iter()
        .map(|(n, t, o, d)| NewParam {
            name: (*n).into(),
            type_name: (*t).into(),
            original: *o,
            default: Some((*d).to_owned()).filter(|d| !d.is_empty()),
        })
        .collect()
}

fn calls(
    text: &str,
    name: &str,
    new_name: Option<&str>,
    f: &KotlinFunction,
    new: &[NewParam],
) -> Result<String, String> {
    let s = Syntax::new();
    let mut edits = Vec::new();
    for (at, _) in text.match_indices(&format!("{name}(")).chain(text.match_indices(&format!("{name} {{"))) {
        let Some(call) = s.kotlin_call_at(&lang(), text, at) else { continue };
        edits.extend(kotlin_call_edits(text, &call, new_name, &f.params, new)?);
    }
    Ok(apply(text, edits))
}

#[test]
fn reads_a_functions_signature() {
    let s = Syntax::new();
    let f = s.kotlin_function_at(&lang(), SHOP, SHOP.find("price").unwrap()).unwrap();
    assert_eq!(f.name, "price");
    assert_eq!(f.return_type.as_deref(), Some("Int"));
    let names: Vec<_> =
        f.params.iter().map(|p| (p.name.as_str(), p.type_name.as_str(), p.default.as_deref())).collect();
    assert_eq!(names, [("item", "Item", None), ("qty", "Int", Some("1")), ("note", "String", None)]);
    assert!(!f.inherited);
    let vararg = "fun f(vararg tags: String, block: (Int) -> Unit) {}";
    let f = s.kotlin_function_at(&lang(), vararg, 2).unwrap();
    assert_eq!(f.params[0].prefix, "vararg ");
    assert!(f.params[1].is_function() && f.params[0].is_vararg());
}

#[test]
fn reordering_parameters_updates_the_declaration_and_every_call() {
    let s = Syntax::new();
    let at = SHOP.find("price").unwrap();
    let f = s.kotlin_function_at(&lang(), SHOP, at).unwrap();
    let new = params(&[("note", "String", Some(2), ""), ("item", "Item", Some(0), ""), ("qty", "Int", Some(1), "1")]);
    let decl = s.kotlin_change_declaration(&lang(), SHOP, at, "price", "Int", &new).unwrap();
    let text = apply(SHOP, decl);
    assert!(text.contains("fun price(note: String, item: Item, qty: Int = 1): Int {"), "{text}");
    let text = calls(&text, "price", None, &f, &new).unwrap();
    assert!(text.contains("s.price(\"a\", Item(), 2)"), "{text}");
    assert!(text.contains("s.price(note = \"b\", item = Item())"), "{text}");
    assert!(text.contains("s.price(note = \"c\", item = Item())"), "{text}");
}

#[test]
fn positional_arguments_after_an_in_order_named_argument_survive_reordering() {
    let s = Syntax::new();
    let f = s.kotlin_function_at(&lang(), SHOP, SHOP.find("price").unwrap()).unwrap();
    let new = params(&[("note", "String", Some(2), ""), ("item", "Item", Some(0), ""), ("qty", "Int", Some(1), "1")]);
    let caller = "fun main() { Shop().price(item = Item(), 2, \"paid\") }";
    let text = calls(caller, "price", None, &f, &new).unwrap();
    assert_eq!(text, "fun main() { Shop().price(\"paid\", item = Item(), qty = 2) }");
}

#[test]
fn renames_add_and_remove_parameters() {
    let s = Syntax::new();
    let at = SHOP.find("price").unwrap();
    let f = s.kotlin_function_at(&lang(), SHOP, at).unwrap();
    let new =
        params(&[("product", "Item", Some(0), ""), ("count", "Int", Some(1), "1"), ("rush", "Boolean", None, "false")]);
    let decl = s.kotlin_change_declaration(&lang(), SHOP, at, "cost", "Long", &new).unwrap();
    let text = apply(SHOP, decl);
    assert!(text.contains("fun cost(product: Item, count: Int = 1, rush: Boolean = false): Long {"), "{text}");
    assert!(text.contains("val total = product.price * count"), "the body uses the new names: {text}");
    assert!(text.contains("return total + note.length"), "a removed parameter's uses stay: {text}");
    let text = calls(&text, "price", Some("cost"), &f, &new).unwrap();
    assert!(text.contains("s.cost(Item(), 2)"), "{text}");
    assert!(text.contains("s.cost(product = Item())"), "{text}");
    assert!(text.contains("s.cost(Item())"), "{text}");
}

#[test]
fn trailing_lambdas_and_varargs_survive() {
    let src = "fun run(tag: String, vararg ids: Int, block: () -> Unit) {}\nfun main() {\n    run(\"a\", 1, 2) { println() }\n}\n";
    let s = Syntax::new();
    let f = s.kotlin_function_at(&lang(), src, 4).unwrap();
    let swap =
        params(&[("tag", "String", Some(0), ""), ("block", "() -> Unit", Some(2), ""), ("ids", "Int", Some(1), "")]);
    let text = calls(src, "run", None, &f, &swap).unwrap();
    assert!(text.contains("run(\"a\", { println() }, 1, 2)"), "{text}");
    let src2 =
        "fun put(a: Int = 0, vararg ids: Int) {}\nfun main() {\n    put(ids = *intArrayOf(1))\n    put(1, 2, 3)\n}\n";
    let put = s.kotlin_function_at(&lang(), src2, 4).unwrap();
    let named = params(&[("first", "Int", None, "7"), ("a", "Int", Some(0), "0"), ("ids", "Int", Some(1), "")]);
    let text = calls(src2, "put", None, &put, &named).unwrap();
    assert!(text.contains("put(ids = *intArrayOf(1))"), "{text}");
    assert!(text.contains("put(a = 1, ids = *intArrayOf(2, 3))"), "after a new parameter left to its default: {text}");
    let dropped = params(&[("ids", "Int", Some(1), "")]);
    let text = calls(src2, "put", None, &put, &dropped).unwrap();
    assert!(text.contains("put(2, 3)"), "the argument of a removed parameter goes: {text}");
    let keep =
        params(&[("ids", "Int", Some(1), ""), ("tag", "String", Some(0), ""), ("block", "() -> Unit", Some(2), "")]);
    let text = calls(src, "run", None, &f, &keep).unwrap();
    assert!(text.contains("run(1, 2, \"a\") { println() }"), "{text}");
    let decl = s.kotlin_change_declaration(&lang(), src, 4, "run", "", &keep).unwrap();
    assert!(apply(src, decl).starts_with("fun run(vararg ids: Int, tag: String, block: () -> Unit) {}"));
}

#[test]
fn a_call_without_a_required_argument_is_refused() {
    let src = "fun f(a: Int, b: Int) {}\nfun g() { f(b = 1) }\n";
    let s = Syntax::new();
    let f = s.kotlin_function_at(&lang(), src, 4).unwrap();
    let new = params(&[("b", "Int", Some(1), ""), ("a", "Int", Some(0), "")]);
    assert!(calls(src, "f", None, &f, &new).unwrap_err().contains("does not pass `a`"));
    let new = params(&[("a", "Int", Some(0), ""), ("c", "Int", None, "")]);
    let decl = s.kotlin_change_declaration(&lang(), src, 4, "f", "", &new).unwrap();
    assert_eq!(apply(src, decl).lines().next(), Some("fun f(a: Int, c: Int) {}"));
}

#[test]
fn multi_line_parameter_lists_keep_their_layout() {
    let src = "fun f(\n    a: Int,\n    b: String,\n) {}\n";
    let s = Syntax::new();
    let new = params(&[("b", "String", Some(1), ""), ("a", "Int", Some(0), "")]);
    let decl = s.kotlin_change_declaration(&lang(), src, 4, "f", "", &new).unwrap();
    assert_eq!(apply(src, decl), "fun f(\n    b: String,\n    a: Int,\n) {}\n");
}

const API: &str = "package com.example.shop

import java.math.BigDecimal
import kotlin.random.Random

class Shop(val name: String, private val key: Int) : Base() {
    val tax: Int = 3
    var count = 0
    private val secret = 1
    fun price(item: Item, qty: Int = 1): BigDecimal = item.cost(qty)
    suspend fun load(id: Long) { }
    fun guess() = compute()
    override fun toString() = name
}
";

#[test]
fn extract_interface_lists_public_members_and_moves_defaults_to_the_interface() {
    let s = Syntax::new();
    let class = s.kotlin_class_at(&lang(), API, API.find("fun load").unwrap()).unwrap();
    assert_eq!(class.name, "Shop");
    let names: Vec<_> =
        class.members.iter().filter(|m| !m.private).map(|m| (m.name.as_str(), m.missing_type)).collect();
    assert_eq!(
        names,
        [("name", false), ("tax", false), ("count", false), ("price", false), ("load", false), ("guess", true)]
    );
    let private: Vec<_> = class.members.iter().filter(|m| m.private).map(|m| m.name.as_str()).collect();
    assert_eq!(private, ["key", "secret"]);
    let chosen = [0, 2, 5, 6];
    let (edits, file) = kotlin_extract_interface(API, &class, "ShopApi", &chosen).unwrap();
    assert_eq!(
        file,
        "package com.example.shop\n\nimport java.math.BigDecimal\n\ninterface ShopApi {\n    val name: String\n    val tax: Int\n    fun price(item: Item, qty: Int = 1): BigDecimal\n    suspend fun load(id: Long)\n}\n"
    );
    let text = apply(API, edits);
    assert!(text.contains("class Shop(override val name: String, private val key: Int) : Base(), ShopApi {"), "{text}");
    assert!(text.contains("    override val tax: Int = 3"), "{text}");
    assert!(text.contains("    override fun price(item: Item, qty: Int): BigDecimal"), "{text}");
    assert!(text.contains("    override suspend fun load(id: Long)"), "{text}");
    assert!(kotlin_extract_interface(API, &class, "ShopApi", &[7]).unwrap_err().contains("`guess`"));
    assert!(kotlin_extract_interface(API, &class, "ShopApi", &[4]).unwrap_err().contains("`secret` is not public"));
}

#[test]
fn a_class_without_supertypes_gets_one() {
    let src = "class Cart {\n    fun total(): Int = 0\n}\n";
    let s = Syntax::new();
    let class = s.kotlin_class_at(&lang(), src, 15).unwrap();
    let (edits, file) = kotlin_extract_interface(src, &class, "Totals", &[0]).unwrap();
    assert_eq!(apply(src, edits), "class Cart : Totals {\n    override fun total(): Int = 0\n}\n");
    assert_eq!(file, "interface Totals {\n    fun total(): Int\n}\n");
}

const CART: &str = "package com.example.shop

import java.math.BigDecimal
import kotlin.random.Random

class Cart(val owner: String, private val discount: Int) {
    val currency = \"EUR\"

    /** The price of [qty] items. */
    fun price(unit: BigDecimal, qty: Int): BigDecimal = unit * qty.toBigDecimal()

    fun label(): String = \"$owner's cart\"

    fun total(): Int = 100 - discount
}
";

#[test]
fn extract_superclass_moves_the_members_and_declares_constructor_properties_abstract() {
    let s = Syntax::new();
    let class = s.kotlin_class_at(&lang(), CART, CART.find("fun label").unwrap()).unwrap();
    let names: Vec<_> = class.members.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["owner", "discount", "currency", "price", "label", "total"]);
    assert!(class.members[1].private && class.members[1].constructor && class.others.is_empty());
    let (edits, file) = kotlin_extract_superclass(CART, &class, "AbstractCart", &[0, 2, 3, 4]).unwrap();
    assert_eq!(
        file,
        "package com.example.shop\n\nimport java.math.BigDecimal\n\nabstract class AbstractCart {\n    abstract val owner: String\n\n    val currency = \"EUR\"\n\n    /** The price of [qty] items. */\n    fun price(unit: BigDecimal, qty: Int): BigDecimal = unit * qty.toBigDecimal()\n\n    fun label(): String = \"$owner's cart\"\n}\n"
    );
    assert_eq!(
        apply(CART, edits),
        CART.replace(
            "class Cart(val owner: String, private val discount: Int) {\n    val currency = \"EUR\"\n\n    /** The price of [qty] items. */\n    fun price(unit: BigDecimal, qty: Int): BigDecimal = unit * qty.toBigDecimal()\n\n    fun label(): String = \"$owner's cart\"\n\n",
            "class Cart(override val owner: String, private val discount: Int) : AbstractCart() {\n",
        )
    );
    let refused = kotlin_extract_superclass(CART, &class, "AbstractCart", &[5]).unwrap_err();
    assert!(refused.contains("`total` uses `discount`"), "{refused}");
    let refused = kotlin_extract_superclass(CART, &class, "AbstractCart", &[4]).unwrap_err();
    assert!(refused.contains("`label` uses `owner`"), "{refused}");
    let refused = kotlin_extract_superclass(CART, &class, "AbstractCart", &[1]).unwrap_err();
    assert!(refused.contains("`discount` is a private constructor property"), "{refused}");
}

#[test]
fn a_moved_private_member_the_class_still_uses_becomes_protected() {
    let src = "class Shelf {\n    private val books = mutableListOf<String>()\n    private val tags = mutableListOf<String>()\n\n    fun add(b: String) {\n        books += b\n    }\n\n    fun count() = books.size\n}\n";
    let s = Syntax::new();
    let class = s.kotlin_class_at(&lang(), src, src.find("fun add").unwrap()).unwrap();
    let (edits, file) = kotlin_extract_superclass(src, &class, "Base", &[0, 1, 2]).unwrap();
    assert_eq!(
        file,
        "open class Base {\n    protected val books = mutableListOf<String>()\n\n    private val tags = mutableListOf<String>()\n\n    fun add(b: String) {\n        books += b\n    }\n}\n"
    );
    assert_eq!(apply(src, edits), "class Shelf : Base() {\n    fun count() = books.size\n}\n");
}

#[test]
fn extract_superclass_keeps_the_old_superclass_above_the_new_one() {
    let src =
        "class Shop : Base(), Runnable {\n    fun open() {}\n\n    fun close() {}\n\n    override fun run() {}\n}\n";
    let s = Syntax::new();
    let class = s.kotlin_class_at(&lang(), src, src.find("fun close").unwrap()).unwrap();
    assert_eq!(class.superclass.as_ref().map(|(_, t)| t.as_str()), Some("Base()"));
    let (edits, file) = kotlin_extract_superclass(src, &class, "Store", &[1]).unwrap();
    assert_eq!(file, "open class Store : Base() {\n    fun close() {}\n}\n");
    assert_eq!(
        apply(src, edits),
        "class Shop : Store(), Runnable {\n    fun open() {}\n\n    override fun run() {}\n}\n"
    );
    let with_args = src.replace("Base()", "Base(1)");
    let class = s.kotlin_class_at(&lang(), &with_args, with_args.find("fun close").unwrap()).unwrap();
    assert!(kotlin_extract_superclass(&with_args, &class, "Store", &[1]).unwrap_err().contains("Base(1)"));
}

fn superclass_of(src: &str, at: &str, name: &str, chosen: &[usize]) -> Result<(KotlinEdits, String), String> {
    let class = Syntax::new().kotlin_class_at(&lang(), src, src.find(at).unwrap()).unwrap();
    kotlin_extract_superclass(src, &class, name, chosen)
}

#[test]
fn extract_superclass_sees_init_companion_and_nested_declarations() {
    let src = "class A {\n    companion object {\n        const val LIMIT = 3\n    }\n\n    private val seed = 1\n\n    init {\n        println(seed)\n    }\n\n    fun cap() = LIMIT\n}\n";
    let refused = superclass_of(src, "fun cap", "B", &[1]).unwrap_err();
    assert!(refused.contains("`cap` uses `LIMIT`"), "{refused}");
    let (edits, file) = superclass_of(src, "fun cap", "B", &[0]).unwrap();
    assert!(file.contains("protected val seed = 1"), "{file}");
    assert!(apply(src, edits).contains("init {"));
    let nested = "class A {\n    class Key\n\n    fun key() = Key()\n}\n";
    assert!(superclass_of(nested, "fun key", "B", &[0]).unwrap_err().contains("`Key`"));
}

#[test]
fn extract_superclass_refuses_classes_it_cannot_extend() {
    let generic = "class Repo<T>(val items: List<T>) {\n    fun size() = 1\n}\n";
    assert!(superclass_of(generic, "fun size", "B", &[1]).unwrap_err().contains("type parameters"));
    let enumeration = "enum class Mode(val n: Int) {\n    A(1)\n}\n";
    let refused = superclass_of(enumeration, "enum class", "B", &[0]).unwrap_err();
    assert!(refused.contains("not a plain class"), "{refused}");
}

#[test]
fn extract_superclass_of_an_abstract_member_is_abstract_and_keeps_the_old_import() {
    let src = "import a.Base\n\nabstract class A : Base() {\n    abstract fun run()\n}\n";
    let (_, file) = superclass_of(src, "abstract fun", "B", &[0]).unwrap();
    assert_eq!(file, "import a.Base\n\nabstract class B : Base() {\n    abstract fun run()\n}\n");
}

#[test]
fn a_volatile_private_member_becomes_protected() {
    let src =
        "class A {\n    @Volatile private var n = 0\n\n    fun bump() {\n        n++\n    }\n\n    fun read() = n\n}\n";
    let (_, file) = superclass_of(src, "fun bump", "B", &[0, 1]).unwrap();
    assert!(file.contains("@Volatile protected var n = 0"), "{file}");
}

#[test]
fn an_override_constructor_property_is_not_a_member() {
    let src = "class A(override val id: Int) : Base() {\n    fun a() = id\n}\n";
    let class = Syntax::new().kotlin_class_at(&lang(), src, src.find("fun a").unwrap()).unwrap();
    assert_eq!(class.members.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["a"]);
    assert!(superclass_of(src, "fun a", "B", &[0]).unwrap_err().contains("`a` uses `id`"));
}

const BILL: &str = "class Bill(val rate: Int) {
    fun total(amount: Int, block: (Int) -> Unit): Int {
        val fee = 25
        block(amount * 3 + fee)
        return amount * 3
    }
}
";

#[test]
fn introduce_parameter_adds_a_defaulted_parameter_before_a_trailing_lambda() {
    let s = Syntax::new();
    let at = BILL.rfind("amount * 3").unwrap();
    let found = s.kotlin_introduce_at(&lang(), BILL, at..at + "amount * 3".len()).unwrap();
    assert_eq!(found.expression, "amount * 3");
    assert_eq!(found.params, ["amount"]);
    let edits = kotlin_introduce_parameter(BILL, &found, "base", "Int").unwrap();
    let text = apply(BILL, edits);
    assert!(text.contains("fun total(amount: Int, base: Int = amount * 3, block: (Int) -> Unit): Int {"), "{text}");
    assert!(text.contains("        return base\n"), "{text}");

    let at = BILL.find("amount * 3 + fee").unwrap();
    let found = s.kotlin_introduce_at(&lang(), BILL, at..at + "amount * 3 + fee".len()).unwrap();
    assert_eq!(found.locals, ["fee"]);
    assert!(kotlin_introduce_parameter(BILL, &found, "x", "Int").unwrap_err().contains("`fee`"));
}

#[test]
fn introduce_property_moves_a_constant_expression_into_the_class() {
    let s = Syntax::new();
    let at = BILL.find("25").unwrap();
    let found = s.kotlin_introduce_at(&lang(), BILL, at..at + 2).unwrap();
    assert_eq!(found.type_name.as_deref(), Some("Int"));
    let text = apply(BILL, kotlin_introduce_property(BILL, &found, "baseFee", "").unwrap());
    assert!(text.starts_with("class Bill(val rate: Int) {\n    private val baseFee = 25\n    fun total("), "{text}");
    assert!(text.contains("val fee = baseFee"), "{text}");
    let at = BILL.rfind("amount * 3").unwrap();
    let found = s.kotlin_introduce_at(&lang(), BILL, at..at + "amount * 3".len()).unwrap();
    assert!(kotlin_introduce_property(BILL, &found, "x", "").unwrap_err().contains("`amount`"));
}

#[test]
fn a_string_template_reads_the_names_it_interpolates() {
    let s = Syntax::new();
    let text = "class L {\n    fun lend(isbn: String): String {\n        return \"unknown ISBN $isbn ${isbn.length}\"\n    }\n}\n";
    let at = text.find('"').unwrap();
    let end = text.rfind('"').unwrap() + 1;
    let found = s.kotlin_introduce_at(&lang(), text, at..end).unwrap();
    assert_eq!(found.params, ["isbn"]);
    let text = "class Library(private val loanDays: Long = 14) {\n    fun lend(member: String, isbn: String, on: LocalDate = LocalDate.now(), days: Long = loanDays): LoanResult {\n        val book = books[isbn] ?: return LoanResult.Unavailable(\"unknown ISBN $isbn\")\n        return LoanResult.Ok(book)\n    }\n}\n";
    let at = text.find("\"unknown").unwrap();
    let end = at + "\"unknown ISBN $isbn\"".len();
    let found = s.kotlin_introduce_at(&lang(), text, at..end).unwrap();
    assert_eq!(found.params, ["isbn"]);
    assert_eq!(template_names("a $x \\$y ${z.length} $"), ["x", "z"]);
}

#[test]
fn literal_types() {
    let t = |e: &str| kotlin_literal_type(e);
    assert_eq!(t("3").as_deref(), Some("Int"));
    assert_eq!(t("3L").as_deref(), Some("Long"));
    assert_eq!(t("1.5").as_deref(), Some("Double"));
    assert_eq!(t("\"x\"").as_deref(), Some("String"));
    assert_eq!(t("Item(1)").as_deref(), Some("Item"));
    assert_eq!(t("a.b.Item()").as_deref(), Some("Item"));
    assert_eq!(t("compute()"), None);
}

/// Fills the call at `|` against the first declaration of `name` in the text; the snippet stands in the result.
fn fill(src: &str, name: &str, defaults: bool) -> Result<Option<String>, String> {
    let s = Syntax::new();
    let at = src.find('|').unwrap();
    let text = src.replacen('|', "", 1);
    let call = s.kotlin_call_around(&lang(), &text, at).expect("a call");
    let decls = s.kotlin_declarations(&lang(), &text, name);
    let vars = s.kotlin_variables_at(&lang(), &text, call.callee.start);
    let types = s.kotlin_types(&lang(), &text);
    Ok(kotlin_fill_arguments(&text, &call, &decls[0], defaults, &vars, &types)?.map(|(r, snippet)| {
        let mut out = text.clone();
        out.replace_range(r, &snippet);
        out
    }))
}

fn filled(src: &str, name: &str) -> String {
    fill(src, name, false).unwrap().expect("something to fill")
}

#[test]
fn fills_a_constructor_and_a_function() {
    let ctor = "class Item(val name: String, val qty: Int = 1)\nfun f() = Item(|)\n";
    assert_eq!(
        filled(ctor, "Item"),
        "class Item(val name: String, val qty: Int = 1)\nfun f() = Item(name = ${1:TODO()})\n"
    );
    let top = "fun order(id: Int, note: String, tags: List<String>) {}\nfun f() = order(7|)\n";
    assert!(filled(top, "order").ends_with("order(7, note = ${1:TODO()}, tags = ${2:TODO()})\n"));
}

#[test]
fn keeps_what_the_call_has_and_follows_a_trailing_lambda() {
    let src = "fun on(a: Int, name: String, block: () -> Unit) {}\nfun f() { on(name = \"x\"|) { println() } }\n";
    assert!(filled(src, "on").contains("on(name = \"x\", a = ${1:TODO()}) { println() }"));
    let bare = "fun on(a: Int, block: () -> Unit) {}\nfun f() { on| { println() } }\n";
    assert!(filled(bare, "on").contains("on(a = ${1:TODO()}) { println() }"));
    let both = "fun on(a: Int, b: Int, block: () -> Unit) {}\nfun f() { on(1|) {} }\n";
    assert!(filled(both, "on").contains("on(1, b = ${1:TODO()}) {}"));
}

#[test]
fn omits_defaults_unless_asked() {
    let src = "fun g(a: Int, b: Int = 2, vararg rest: String) {}\nfun f() = g(|)\n";
    assert!(filled(src, "g").ends_with("g(a = ${1:TODO()})\n"));
    let all = fill(src, "g", true).unwrap().unwrap();
    assert!(all.ends_with("g(a = ${1:TODO()}, b = ${2:TODO()})\n"), "{all}");
    let none = "fun g(a: Int, b: Int = 2) {}\nfun f() = g(1|)\n";
    assert_eq!(fill(none, "g", false), Ok(None));
}

#[test]
fn lays_out_a_list_over_several_lines_and_keeps_comments() {
    let comma = "fun g(a: Int, b: Int, c: Int) {}\nfun f() = g(\n    a = 1, // first\n    |\n)\n";
    assert!(
        filled(comma, "g").contains("g(\n    a = 1, // first\n    b = ${1:TODO()},\n    c = ${2:TODO()},\n    \n)"),
        "{}",
        filled(comma, "g")
    );
    let none = "fun g(a: Int, b: Int) {}\nfun f() = g(\n    a = 1 // first\n|)\n";
    assert!(filled(none, "g").contains("g(\n    a = 1, // first\n    b = ${1:TODO()}\n)"), "{}", filled(none, "g"));
    let single = "fun g(a: Int, b: Int) {}\nfun f() = g(1 /* one */|)\n";
    assert!(filled(single, "g").contains("g(1, b = ${1:TODO()} /* one */)"));
    let trailing = "fun g(a: Int, b: Int) {}\nfun f() = g(1,|)\n";
    assert!(filled(trailing, "g").contains("g(1, b = ${1:TODO()},)"));
}

#[test]
fn takes_a_visible_variable_only_when_it_is_the_one() {
    let src = "val b: Int = 5\nfun g(a: String, b: Int, c: Int?) {}\nfun f(a: String, c: Int) { g(|) }\n";
    assert!(filled(src, "g").contains("g(a = a, b = b, c = c)"), "{}", filled(src, "g"));
    let wrong = "fun g(a: String) {}\nfun f(a: Int) { g(|) }\n";
    assert!(filled(wrong, "g").contains("g(a = ${1:TODO()})"));
    let shadowed = "val a = \"x\"\nfun g(a: String) {}\nfun f() { val a = \"y\"; g(|) }\n";
    assert!(filled(shadowed, "g").contains("g(a = ${1:TODO()})"));
    let unknown = "fun g(a: String) {}\nfun f() { val a = compute(); g(|) }\n";
    assert!(filled(unknown, "g").contains("g(a = ${1:TODO()})"));
    let local = "fun g(a: String) {}\nfun f() { val a = \"y\"\n g(|) }\n";
    assert!(filled(local, "g").contains("g(a = a)"));
    let later = "fun g(a: String) {}\nfun f() { g(|)\n val a = \"y\" }\n";
    assert!(filled(later, "g").contains("g(a = ${1:TODO()})"));
    let lambda = "fun g(a: String) {}\nfun f() { run { a: String -> g(|) } }\n";
    assert!(filled(lambda, "g").contains("g(a = a)"));
    let property = "class K(val a: String) { val n = 1\n fun h() { g(|) } }\nfun g(a: String, n: Int) {}\n";
    assert!(filled(property, "g").contains("g(a = a, n = n)"));
}

#[test]
fn refuses_a_call_the_signature_does_not_fit() {
    let src = "fun g(a: Int, b: String) {}\n";
    assert!(fill(&format!("{src}fun f() = g(1, \"x\", 3|)\n"), "g", false).is_err());
    assert!(fill(&format!("{src}fun f() = g(c = 1|)\n"), "g", false).is_err());
    assert!(fill(&format!("{src}fun f() = g(\"x\"|)\n"), "g", false).is_err());
    assert!(fill(&format!("{src}fun f() = g(1.5|)\n"), "g", false).is_err());
    assert!(fill(&format!("{src}fun f() = g(1, a = 2|)\n"), "g", false).is_err());
    assert!(fill(&format!("{src}fun f() = g(1|) {{ }}\n"), "g", false).is_err());
    assert_eq!(fill(&format!("{src}fun f() = g(-1, b = \"s\"|)\n"), "g", false), Ok(None));
    assert!(fill("fun h(a: Long) {}\nfun f() = h(1|)\n", "h", false).is_ok());
    assert!(fill("fun h(a: Any?, b: Int) {}\nfun f() = h(\"s\"|)\n", "h", false).unwrap().is_some());
}

#[test]
fn a_vararg_takes_the_rest_and_a_second_run_adds_nothing() {
    let src = "fun g(a: Int, vararg tags: String, b: Int) {}\nfun f() = g(1, \"x\", \"y\"|)\n";
    let first = filled(src, "g");
    assert!(first.ends_with("g(1, \"x\", \"y\", b = ${1:TODO()})\n"), "{first}");
    let again = first.replace("${1:TODO()}", "0").replace("g(1,", "g(|1,");
    assert_eq!(fill(&again, "g", false), Ok(None));
}

#[test]
fn reads_generics_and_function_types() {
    let src = "fun <T> g(map: Map<String, List<Int>>, pick: (Int, String) -> T, items: Array<out T>?, n: Int = 1) {}\nfun f() = g(|)\n";
    assert!(filled(src, "g").ends_with("g(map = ${1:TODO()}, pick = ${2:TODO()}, items = ${3:TODO()})\n"));
    let lambda = "fun <T> g(map: Map<String, Int>, pick: (Int) -> T) {}\nfun f() = g(|) { it }\n";
    assert!(filled(lambda, "g").contains("g(map = ${1:TODO()}) { it }"));
}

#[test]
fn finds_the_call_around_the_caret_and_the_declarations() {
    let s = Syntax::new();
    let text = "package a.b\nclass K { constructor(x: Int) : this() ; fun k(a: Int) = outer(inner(1), 2) }\nfun String.ext(a: Int) {}\nclass K()\n";
    let at = |needle: &str, d: usize| text.find(needle).unwrap() + d;
    let call = |p| s.kotlin_call_around(&lang(), text, p).map(|c| text[c.callee].to_owned());
    assert_eq!(call(at("outer", 2)).as_deref(), Some("outer"));
    assert_eq!(call(at("inner", 0)).as_deref(), Some("inner"));
    assert_eq!(call(at("1)", 0)).as_deref(), Some("inner"));
    assert_eq!(call(at(", 2", 2)).as_deref(), Some("outer"));
    assert_eq!(call(at("fun k", 0)), None);
    let k = s.kotlin_declarations(&lang(), text, "K");
    assert_eq!(k.len(), 2, "a class with a secondary constructor has no implicit one");
    assert!(k.iter().all(|d| d.constructor && d.package == "a.b" && d.container.is_empty()));
    assert_eq!(k.iter().filter(|d| d.params.len() == 1).count(), 1);
    let ext = s.kotlin_declarations(&lang(), text, "ext");
    assert_eq!(ext[0].receiver.as_deref(), Some("String"));
}

#[test]
fn the_members_of_the_classes_around_are_visible_only_where_they_are_in_scope() {
    let head = "class User(val name: String, val age: Int) {\n";
    let member = format!("{head} fun copy() = User(|)\n}}\n");
    assert!(filled(&member, "User").contains("User(name = name, age = age)"));
    let companion = format!("{head} companion object {{ fun create() = User(|) }}\n}}\n");
    assert!(filled(&companion, "User").contains("User(name = ${1:TODO()}, age = ${2:TODO()})"));
    let nested = "fun g(size: Int) {}\nclass A { val size = 1\n class B { fun f() = g(|) } }\n";
    assert!(filled(nested, "g").contains("g(size = ${1:TODO()})"));
    let inner =
        "fun g(size: Int) {}\nclass A {\n    inner class B {\n        fun f() = g(|)\n    }\n    val size = 1\n}\n";
    assert!(filled(inner, "g").contains("g(size = size)"));
    let local = "fun g(size: Int) {}\nclass A {\n    val size = 1\n    fun h() {\n        class L {\n            fun f() = g(|)\n        }\n    }\n}\n";
    assert!(filled(local, "g").contains("g(size = size)"));
}

#[test]
fn a_class_with_only_secondary_constructors_fills_the_one_the_server_chose() {
    let src = "class V { constructor(ctx: Int, id: Int) }\nfun f() = V(|)\n";
    assert!(filled(src, "V").contains("V(ctx = ${1:TODO()}, id = ${2:TODO()})"));
    let s = Syntax::new();
    assert_eq!(s.kotlin_declarations(&lang(), "class W\nclass X()\n", "W").len(), 1);
    let text = "class V { private constructor(a: Int); constructor() }\n";
    let all = s.kotlin_declarations(&lang(), text, "V");
    assert_eq!(
        all.iter().map(|d| (d.private, &text[d.name_at[0].clone()])).collect::<Vec<_>>(),
        [(true, "private constructor"), (false, "constructor")]
    );
    assert!(all.iter().all(|d| hit(d, text.find("V").unwrap())), "a lookup of the class finds its constructors");
}

#[test]
fn a_comment_with_dollars_is_kept_as_written() {
    let src = "fun g(a: Int, b: Int) {}\nfun f() = g(\n    a = 1 // from $HOME ${BASE} $1\n|)\n";
    let out = filled(src, "g");
    assert!(out.contains("a = 1, // from \\$HOME \\${BASE\\} \\$1\n    b = ${1:TODO()}"), "{out}");
    let wide = "fun g(a: Int, b: Int) {}\nfun f() = g(\n    a = 1 // привет\n|)\n";
    assert!(filled(wide, "g").contains("a = 1, // привет\n    b = ${1:TODO()}"));
}

#[test]
fn variables_come_from_the_call_not_the_caret() {
    let src = "fun order(n: Int, note: String) {}\nfun f() { order(run { val note = \"x\"; note.length }) }\n";
    let s = Syntax::new();
    let at = src.find("note.length").unwrap();
    let call = s.kotlin_call_around(&lang(), src, at).expect("the call around the caret");
    assert_eq!(&src[call.callee.clone()], "order");
    let vars = s.kotlin_variables_at(&lang(), src, call.callee.start);
    assert!(vars.iter().all(|v| v.name != "note"), "{vars:?}");
}

#[test]
fn what_hides_a_name_blocks_the_guess() {
    let g = "fun g(name: String) {}\n";
    let plain = |body: &str| filled(&format!("{g}{body}"), "g");
    let destructured = plain("fun r(name: String, rows: List<Pair<Int, Int>>) { for ((name, n) in rows) g(|) }\n");
    assert!(destructured.contains("g(name = ${1:TODO()})"), "{destructured}");
    assert!(
        plain("fun r(name: String, m: Map<Int, Int>) { m.forEach { (name, n) -> g(|) } }\n")
            .contains("g(name = ${1:TODO()})")
    );
    assert!(
        plain("fun r(name: String) { try { } catch (name: Exception) { g(|) } }\n").contains("g(name = ${1:TODO()})")
    );
    assert!(
        plain("fun r(name: String, x: Int) { when (val name = x) { else -> g(|) } }\n")
            .contains("g(name = ${1:TODO()})")
    );
    assert!(plain("fun r(name: String) { val (name, n) = Pair(1, 2)\n g(|) }\n").contains("g(name = ${1:TODO()})"));
    let ctor = plain("val name: String = \"a\"\nclass K(name: String) { val x = g(|) }\n");
    assert!(ctor.contains("g(name = ${1:TODO()})"), "{ctor}");
    assert!(plain("fun r(name: String, rows: List<String>) { for (n in g(|)) {} }\n").contains("g(name = name)"));
    let extension = format!("{g}class User\nval User.name: String get() = \"\"\nfun f() = g(|)\n");
    assert!(filled(&extension, "g").contains("g(name = ${1:TODO()})"));
    let own = format!("{g}class User\nclass K {{ val name: String = g(|) }}\n");
    assert!(filled(&own, "g").contains("g(name = ${1:TODO()})"));
    let top = format!("{g}val name: String = g(|)\n");
    assert!(filled(&top, "g").contains("g(name = ${1:TODO()})"));
}

#[test]
fn a_call_the_fill_cannot_name_is_not_its_callers() {
    let s = Syntax::new();
    let around = |src: &str| {
        let at = src.find('|').unwrap();
        s.kotlin_call_around(&lang(), &src.replacen('|', "", 1), at).is_some()
    };
    assert!(!around("fun f(h: List<() -> Unit>) = configure(h[0](|))\n"));
    assert!(!around("fun f() = register(object : Base(|) {})\n"));
    assert!(!around("class K : Base { constructor() : super(|) }\n"));
    assert!(!around("@Anno(|) fun f() {}\n"));
    assert!(around("fun f() = outer(inner(|))\n"));
}

#[test]
fn a_declaration_is_found_by_its_name_not_by_its_parameters() {
    let s = Syntax::new();
    let text = "fun action(action: (Int) -> Unit) { action(1) }\n";
    let found = s.kotlin_declarations(&lang(), text, "action");
    let d = &found[0];
    assert_eq!(&text[d.name_at[0].clone()], "fun action");
    assert!(hit(d, 4) && !hit(d, text.find("action:").unwrap()), "the parameter is not the function");
    let class = "class Box private constructor(val v: Int)\n";
    let found = s.kotlin_declarations(&lang(), class, "Box");
    let d = &found[0];
    assert!(d.private);
    assert_eq!(&class[d.name_at[0].clone()], "class Box private constructor");
}

fn hit(d: &KotlinDecl, byte: usize) -> bool {
    d.name_at.iter().any(|r| r.start <= byte && byte <= r.end)
}

#[test]
fn a_lookup_may_point_anywhere_in_a_constructor_header() {
    let s = Syntax::new();
    let at = |text: &str, name: &str, needle: &str| {
        let found = s.kotlin_declarations(&lang(), text, name);
        hit(&found[0], text.find(needle).unwrap())
    };
    let generic = "class Box<T>(val v: T)\n";
    assert!(at(generic, "Box", "<T>") && at(generic, "Box", "(val") && !at(generic, "Box", "val v"));
    let inject = "class A @Inject constructor(val x: Int)\n";
    assert!(at(inject, "A", "@Inject") && at(inject, "A", "constructor") && !at(inject, "A", "x:"));
    let private = "class M private constructor(val c: Long)\n";
    assert!(at(private, "M", "private") && at(private, "M", "(val"));
    let secondary = "class P {\n @Inject constructor(a: Int)\n}\n";
    assert!(at(secondary, "P", "@Inject") && at(secondary, "P", "P {") && !at(secondary, "P", "a: Int"));
}

#[test]
fn the_same_name_from_another_package_is_not_the_same_type() {
    let s = Syntax::new();
    let decl = "package a\nclass User\nfun render(user: User) {}\n";
    let fill_in = |call: &str| {
        let at = call.find('|').unwrap();
        let call = call.replacen('|', "", 1);
        let c = s.kotlin_call_around(&lang(), &call, at).unwrap();
        let found = s.kotlin_declarations(&lang(), decl, "render");
        let d = &found[0];
        let vars = s.kotlin_variables_at(&lang(), &call, c.callee.start);
        let types = s.kotlin_types(&lang(), &call);
        kotlin_fill_arguments(&call, &c, d, false, &vars, &types).unwrap().unwrap().1
    };
    assert_eq!(fill_in("package b\nimport c.User\nfun f(user: User) { render(|) }\n"), "user = ${1:TODO()}");
    assert_eq!(fill_in("package b\nclass User\nfun f(user: User) { render(|) }\n"), "user = ${1:TODO()}");
    assert_eq!(fill_in("package b\nimport a.User\nfun f(user: User) { render(|) }\n"), "user = user");
    assert_eq!(fill_in("package a\nfun f(user: User) { render(|) }\n"), "user = user");
    assert_eq!(fill_in("package b\nfun f(user: String) { render(|) }\n"), "user = ${1:TODO()}");
}

#[test]
fn a_constructor_parameter_that_is_no_property_is_read_in_initializers_only() {
    let g = "fun greet(name: String) {}\n";
    let src = |body: &str| filled(&format!("{g}val name: String = \"a\"\n{body}"), "greet");
    assert!(src("class S(name: String) { val x = greet(|) }\n").contains("greet(name = ${1:TODO()})"));
    assert!(src("class S(name: String) { init { greet(|) } }\n").contains("greet(name = ${1:TODO()})"));
    let member = src("class S(name: String) { fun f() = greet(|) }\n");
    assert!(member.contains("greet(name = name)"), "{member}");
    let accessor = src("class S(name: String) { val x: String get() = greet(|) }\n");
    assert!(accessor.contains("greet(name = name)"), "{accessor}");
}

#[test]
fn a_private_companion_function_is_visible_in_its_class() {
    let src = "class A {\n    companion object {\n        private fun make(a: Int, b: Int) = a\n    }\n    fun f() = make(1)\n}\n";
    let found = Syntax::new().kotlin_declarations(&lang(), src, "make");
    let range = found[0].visible_in.clone().expect("private");
    assert!(found[0].private && range.contains(&src.find("make(1").unwrap()));
    assert_eq!(&src[range], &src[..src.len() - 1]);
}

#[test]
fn a_type_of_the_same_name_in_another_package_is_not_the_same_type() {
    let s = Syntax::new();
    let decl = "package domain\nfun save(user: User, name: String) {}\n";
    let fill_in = |call: &str| {
        let at = call.find('|').unwrap();
        let call = call.replacen('|', "", 1);
        let c = s.kotlin_call_around(&lang(), &call, at).unwrap();
        let found = s.kotlin_declarations(&lang(), decl, "save");
        let vars = s.kotlin_variables_at(&lang(), &call, c.callee.start);
        let types = s.kotlin_types(&lang(), &call);
        kotlin_fill_arguments(&call, &c, &found[0], false, &vars, &types).unwrap().unwrap().1
    };
    let head = "fun f(user: User, name: String) { save(|) }\n";
    assert_eq!(fill_in(&format!("package web\n{head}")), "user = ${1:TODO()}, name = name");
    assert_eq!(fill_in(&format!("package domain\n{head}")), "user = user, name = name");
}

#[test]
fn an_object_literal_reads_the_constructor_parameters_of_its_class() {
    let src = "fun greet(name: String) {}\nclass P(name: String?) {\n    private val name: String = name ?: \"\"\n    val l = object : L {\n        override fun on() { greet(|) }\n    }\n}\n";
    let out = filled(src, "greet");
    assert!(out.contains("greet(name = ${1:TODO()})"), "{out}");
}

#[test]
fn a_setter_parameter_hides_the_property_it_shares_a_name_with() {
    let src = "fun store(value: String) {}\nclass K(val value: String) { var n: Int = 0\n set(value) { store(|) } }\n";
    let out = filled(src, "store");
    assert!(out.contains("store(value = ${1:TODO()})"), "{out}");
}

#[test]
fn a_property_being_initialized_keeps_its_name_taken() {
    let src = "fun wrap(name: String) = name\ninterface Named {\n    val name: String\n}\nfun named(name: String): Named {\n    return object : Named {\n        override val name: String = wrap(|)\n    }\n}\n";
    let out = filled(src, "wrap");
    assert!(out.contains("wrap(name = ${1:TODO()})"), "{out}");
}

#[test]
fn a_type_parameter_never_fits_and_enum_companions_are_found() {
    let src = "class Repo<T> { fun save(item: T) {} }\nfun <T> f(repo: Repo<String>, item: T) { repo.save(|) }\n";
    assert!(filled(src, "save").contains("save(item = ${1:TODO()})"));
    let s = Syntax::new();
    let text = "enum class Mode {\n    A;\n\n    companion object {\n        fun of(id: Int) = A\n    }\n}\n";
    let of = s.kotlin_declarations(&lang(), text, "of");
    assert_eq!(of.len(), 1);
    assert_eq!(of[0].container, ["Mode", "Companion"]);
}

#[test]
fn an_override_is_filled_like_any_function() {
    let plain =
        "class UserRepo : Repo() {\n    override fun save(user: User) {}\n}\nfun f(r: UserRepo) {\n    r.save(|)\n}\n";
    assert!(filled(plain, "save").contains("    r.save(user = ${1:TODO()})\n"));
    let defaults =
        "class R : S() {\n    override fun save(id: Int, force: Boolean) {}\n}\nfun f(r: R) {\n    r.save(|)\n}\n";
    assert!(filled(defaults, "save").contains("r.save(id = ${1:TODO()}, force = ${2:TODO()})"));
    let complete = "class R : S() {\n    override fun save(id: Int, force: Boolean) {}\n}\nfun f(r: R) {\n    r.save(1, true|)\n}\n";
    assert_eq!(fill(complete, "save", false), Ok(None));
}

#[test]
fn escapes_snippet_text() {
    assert_eq!(snippet_text("a$b}c\\d"), "a\\$b\\}c\\\\d");
}
