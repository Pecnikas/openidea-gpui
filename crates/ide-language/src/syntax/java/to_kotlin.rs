//! Java to Kotlin over the tree-sitter-java tree, for Code › Convert Java File to Kotlin File and for
//! Java code pasted into a Kotlin file. Types come from the declarations in the text only, so the
//! result follows the usual conventions (non-null types unless the code compares or assigns
//! `null`, `lateinit` for fields set later); what cannot be converted is left as commented Java
//! under a `TODO` line and reported in [`JavaToKotlin::problems`].

mod declarations;
mod expressions;
mod statements;
mod types;
use crate::Syntax;
pub(crate) use declarations::{INTERFACES, property_of, vis};
use ide_core::LanguageId;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;
pub(crate) use types::{
    array_of, default_value, float_literal, int_literal, is_primitive_kt, mapped, rank, star_projected,
};

/// Kotlin converted from Java.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct JavaToKotlin {
    pub text: String,
    /// What was left as commented Java, as `line N: what` with the line of the Java text.
    pub problems: Vec<String>,
}

type R = Result<String, String>;

const INDENT: &str = "    ";
const KEYWORDS: &[&str] = &["as", "fun", "in", "is", "object", "typealias", "typeof", "val", "var", "when"];
fn pad(ind: usize) -> String {
    INDENT.repeat(ind)
}

fn esc(name: &str) -> String {
    if KEYWORDS.contains(&name) { format!("`{name}`") } else { name.to_owned() }
}

fn is_comment(n: Node) -> bool {
    matches!(n.kind(), "line_comment" | "block_comment")
}

fn kids<'t>(n: Node<'t>) -> Vec<Node<'t>> {
    let mut c = n.walk();
    n.named_children(&mut c).filter(|k| !is_comment(*k)).collect()
}

fn all_kids<'t>(n: Node<'t>) -> Vec<Node<'t>> {
    let mut c = n.walk();
    n.named_children(&mut c).collect()
}

fn fields<'t>(n: Node<'t>, name: &str) -> Vec<Node<'t>> {
    let mut c = n.walk();
    n.children_by_field_name(name, &mut c).collect()
}

fn declarators<'t>(n: Node<'t>) -> Vec<Node<'t>> {
    fields(n, "declarator")
}

#[derive(Default)]
struct Mods {
    words: Vec<String>,
    annotations: Vec<String>,
}

impl Mods {
    fn has(&self, w: &str) -> bool {
        self.words.iter().any(|x| x == w)
    }

    fn nullable(&self) -> bool {
        self.annotations.iter().any(|a| a.trim_start_matches('@').ends_with("Nullable"))
    }

    fn overrides(&self) -> bool {
        self.annotations.iter().any(|a| a.trim() == "@Override")
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Class,
    Interface,
    Enum,
    Record,
    Object,
}

#[derive(Default)]
struct ClassCx {
    fields: HashMap<String, String>,
    nullable: HashSet<String>,
    /// Properties named by a `getX`, `isX` or `setX` method: a non-private field of that name
    /// gets `@JvmField`, or its accessors would clash with the method on the JVM.
    accessors: HashSet<String>,
}

/// How the constructors of a class become Kotlin.
#[derive(Default)]
struct Plan {
    /// Fields declared by the primary constructor.
    folded: HashSet<String>,
    /// The `init` block of the only constructor's statements.
    init: Option<String>,
    /// Fields the `init` block assigns, declared without a value.
    assigned: HashSet<String>,
    /// Several constructors: secondary ones.
    secondary: bool,
    superclass: bool,
}

struct Conv<'a> {
    src: &'a str,
    problems: Vec<String>,
    scopes: Vec<HashMap<String, String>>,
    classes: Vec<ClassCx>,
    extended: HashSet<String>,
    interfaces: HashSet<String>,
    enums: HashSet<String>,
    declared: HashSet<String>,
    records: HashMap<String, Vec<String>>,
    aliases: HashMap<String, String>,
    returns: Vec<String>,
    ind: usize,
    kinds: Vec<Kind>,
    /// Locals assigned inside an expression (`(line = r.readLine()) != null`): set in a lambda, so
    /// declared nullable and read with `!!`.
    captured: HashSet<String>,
    /// A pasted fragment: static members stay where they are.
    fragment: bool,
}

impl<'a> Conv<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            problems: Vec::new(),
            scopes: vec![HashMap::new()],
            classes: Vec::new(),
            extended: HashSet::new(),
            interfaces: HashSet::new(),
            enums: HashSet::new(),
            declared: HashSet::new(),
            records: HashMap::new(),
            aliases: HashMap::new(),
            returns: Vec::new(),
            ind: 0,
            kinds: Vec::new(),
            captured: HashSet::new(),
            fragment: false,
        }
    }

    fn t(&self, n: Node) -> &'a str {
        &self.src[n.byte_range()]
    }

    fn fail<T>(&self, n: Node, why: impl std::fmt::Display) -> Result<T, String> {
        Err(format!("line {}: {why}", n.start_position().row + 1))
    }

    fn field_of<'t>(&self, n: Node<'t>, name: &str) -> Result<Node<'t>, String> {
        n.child_by_field_name(name).map_or_else(|| self.fail(n, format!("{} without {name}", n.kind())), Ok)
    }

    /// `n` as commented Java at `ind`, with the reason in a `TODO` line; the reason is reported.
    fn commented(&mut self, n: Node, why: String, ind: usize) -> String {
        let p = pad(ind);
        let reason = why.split_once(": ").map_or(why.as_str(), |(_, r)| r).to_owned();
        self.problems.push(why);
        let col = n.start_position().column;
        let mut out = format!("{p}// TODO: not converted from Java ({reason}):\n");
        for (i, line) in self.t(n).lines().enumerate() {
            let line = if i == 0 {
                line
            } else {
                let strip = line.len() - line.trim_start().len();
                &line[strip.min(col)..]
            };
            out.push_str(format!("{p}// {line}").trim_end());
            out.push('\n');
        }
        out
    }

    fn declare(&mut self, name: &str, ty: String) {
        if let Some(s) = self.scopes.last_mut() {
            s.insert(name.to_owned(), ty);
        }
    }

    fn var_type(&self, name: &str) -> Option<String> {
        for s in self.scopes.iter().rev() {
            if let Some(t) = s.get(name) {
                return Some(t.clone());
            }
        }
        self.classes.iter().rev().find_map(|c| c.fields.get(name).cloned())
    }

    fn nullable_field(&self, name: &str, explicit: bool) -> bool {
        if !explicit && self.scopes.iter().any(|s| s.contains_key(name)) {
            return false;
        }
        self.classes.iter().rev().find(|c| c.fields.contains_key(name)).is_some_and(|c| c.nullable.contains(name))
    }

    fn mods(&self, n: Node) -> Mods {
        let mut m = Mods::default();
        let mut c = n.walk();
        let Some(node) = n.children(&mut c).find(|k| k.kind() == "modifiers") else { return m };
        let mut c2 = node.walk();
        for k in node.children(&mut c2) {
            match k.kind() {
                "marker_annotation" | "annotation" => m.annotations.push(self.t(k).to_owned()),
                _ => m.words.push(self.t(k).to_owned()),
            }
        }
        m
    }

    fn annotations(&self, m: &Mods, p: &str) -> String {
        let mut out = String::new();
        for a in &m.annotations {
            let name = a.trim_start_matches('@').split('(').next().unwrap_or("").trim();
            let line = match name.rsplit('.').next().unwrap_or(name) {
                "Override"
                | "FunctionalInterface"
                | "SafeVarargs"
                | "SuppressWarnings"
                | "Nullable"
                | "NotNull"
                | "NonNull"
                | "Nonnull" => continue,
                "Deprecated" => "@Deprecated(\"\")".to_owned(),
                _ => a.replace('{', "[").replace('}', "]"),
            };
            out += &format!("{p}{line}\n");
        }
        out
    }
}

fn is_comment_kind(k: &str) -> bool {
    matches!(k, "line_comment" | "block_comment")
}

impl Syntax {
    /// A Java file as Kotlin; `None` when no Java grammar is loaded.
    pub fn java_to_kotlin(&self, text: &str) -> Option<JavaToKotlin> {
        self.analyze(&LanguageId::new("java"), text, |_, tree, src| {
            let root = tree.root_node();
            let mut c = Conv::new(src);
            let text = c.file(root);
            let mut problems = c.problems;
            if root.has_error() {
                problems.insert(0, "the Java text has syntax errors: check the result".to_owned());
            }
            Some(JavaToKotlin { text, problems })
        })
    }

    /// Java code pasted into a Kotlin file, as Kotlin: a whole file, class members or statements.
    /// `None` when the text is not Java (or is already Kotlin).
    pub fn java_fragment_to_kotlin(&self, text: &str) -> Option<JavaToKotlin> {
        let java = LanguageId::new("java");
        if !text.contains(';') && !text.contains("class ") {
            return None;
        }
        let whole = self.analyze(&java, text, |_, tree, src| {
            let root = tree.root_node();
            let declares = kids(root).iter().any(|k| {
                matches!(
                    k.kind(),
                    "class_declaration"
                        | "interface_declaration"
                        | "enum_declaration"
                        | "record_declaration"
                        | "import_declaration"
                        | "package_declaration"
                )
            });
            if root.has_error() || !declares {
                return None;
            }
            let mut c = Conv::new(src);
            c.fragment = true;
            let text = c.file(root);
            Some(JavaToKotlin { text, problems: c.problems })
        });
        if whole.is_some() {
            return whole;
        }
        let members = format!("class J2kFragment {{\n{text}\n}}\n");
        let as_members = self.analyze(&java, &members, |_, tree, src| {
            let root = tree.root_node();
            let class = kids(root).into_iter().find(|k| k.kind() == "class_declaration")?;
            let body = class.child_by_field_name("body")?;
            let list = all_kids(body);
            let only_members = list.iter().any(|m| m.kind().ends_with("_declaration"))
                && list.iter().all(|m| is_comment(*m) || m.kind().ends_with("_declaration"));
            if root.has_error() || !only_members {
                return None;
            }
            let mut c = Conv::new(src);
            c.fragment = true;
            c.scan(root);
            c.classes.push(ClassCx::default());
            let text = c.body(Kind::Class, &list, 0, &Plan::default(), false, true);
            Some(JavaToKotlin { text, problems: c.problems })
        });
        if as_members.is_some() {
            return as_members;
        }
        let statements = format!("class J2kFragment {{ void fragment() {{\n{text}\n}} }}\n");
        self.analyze(&java, &statements, |_, tree, src| {
            let root = tree.root_node();
            if root.has_error() {
                return None;
            }
            let class = kids(root).into_iter().find(|k| k.kind() == "class_declaration")?;
            let method =
                kids(class.child_by_field_name("body")?).into_iter().find(|k| k.kind() == "method_declaration")?;
            let block = method.child_by_field_name("body")?;
            let mut c = Conv::new(src);
            c.fragment = true;
            c.scan(root);
            c.classes.push(ClassCx::default());
            c.returns.push(String::new());
            let text = c.block_inner(block, 0);
            Some(JavaToKotlin { text, problems: c.problems })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kt(java: &str) -> JavaToKotlin {
        Syntax::new().java_to_kotlin(java).unwrap()
    }

    #[test]
    fn a_class_with_fields_a_constructor_and_methods() {
        let java = r#"package com.example.shop;

import java.util.ArrayList;
import java.util.List;

/** A basket. */
public class Basket {
    private static final int LIMIT = 10;
    private final String owner;
    private final List<String> items = new ArrayList<>();
    private int count;

    public Basket(String owner) {
        this.owner = owner;
    }

    public String getOwner() {
        return owner;
    }

    // Adds one.
    public boolean add(String item) {
        if (items.size() >= LIMIT) {
            return false;
        }
        items.add(item);
        count++;
        return true;
    }

    public double average(int[] prices) {
        int total = 0;
        for (int i = 0; i < prices.length; i++) {
            total += prices[i];
        }
        return prices.length == 0 ? 0 : (double) total / prices.length;
    }
}
"#;
        let out = kt(java);
        assert!(out.problems.is_empty(), "{:?}", out.problems);
        let expected = r#"package com.example.shop

import java.util.ArrayList

/** A basket. */
class Basket(private val owner: String) {
    private val items: MutableList<String> = ArrayList()
    private var count: Int = 0

    fun getOwner(): String {
        return owner
    }

    // Adds one.
    fun add(item: String): Boolean {
        if (items.size >= LIMIT) {
            return false
        }
        items.add(item)
        count++
        return true
    }

    fun average(prices: IntArray): Double {
        var total: Int = 0
        for (i in 0 until prices.size) {
            total += prices[i]
        }
        return if (prices.size == 0) 0.0 else total.toDouble() / prices.size
    }

    companion object {
        private const val LIMIT: Int = 10
    }
}
"#;
        assert_eq!(out.text, expected);
    }

    #[test]
    fn statements_and_expressions() {
        let java = r#"class Shapes {
    static String describe(Object o, int n) {
        String label = null;
        if (o instanceof String s) {
            label = s.toUpperCase();
        } else if (o == null) {
            label = "none";
        }
        switch (n) {
            case 1:
            case 2:
                label = label + n;
                break;
            default:
                label = n + " items";
        }
        for (String part : label.split(",")) {
            System.out.println(part.length() + part.charAt(0));
        }
        int flags = n & 4 | 1;
        long big = n;
        return label != null && label.equals("x") ? "$" + flags : label + big;
    }
}
"#;
        let out = kt(java);
        assert!(out.problems.is_empty(), "{:?}", out.problems);
        let text = &out.text;
        for wanted in [
            "internal object Shapes {",
            "@JvmStatic",
            "internal fun describe(o: Any?, n: Int): String {",
            "var label: String? = null",
            "if (o is String) {",
            "label = (o as String).uppercase()",
            "} else if (o == null) {",
            "when (n) {",
            "1, 2 -> {",
            "label = label + n",
            "else -> {",
            "label = n.toString() + \" items\"",
            "for (part in label.split(\",\".toRegex()).dropLastWhile { it.isEmpty() }.toTypedArray()) {",
            "println(part.length + part[0])",
            "val flags: Int = (n and 4) or 1",
            "val big: Long = n.toLong()",
            "return if (label != null && label == \"x\") \"\\$\" + flags else label + big",
        ] {
            assert!(text.contains(wanted), "{wanted}\n{text}");
        }
    }

    #[test]
    fn what_cannot_be_converted_is_commented_with_a_notice() {
        let java = "class A {\n    void f(int a, int b) {\n        a = b = 0;\n        g();\n    }\n}\n";
        let out = kt(java);
        assert_eq!(out.problems, ["line 3: a chained assignment"]);
        assert!(
            out.text
                .contains("        // TODO: not converted from Java (a chained assignment):\n        // a = b = 0;\n"),
            "{}",
            out.text
        );
        assert!(out.text.contains("        g()\n"), "{}", out.text);
        assert!(out.text.contains("var a = a"), "a reassigned parameter becomes a local: {}", out.text);
    }

    #[test]
    fn interfaces_enums_records_and_lambdas() {
        let java = r#"import java.util.function.Function;
interface Shape { double area(); default String name() { return "shape"; } }
enum Color { RED("r"), GREEN("g"); private final String code; Color(String code) { this.code = code; } String code() { return code; } }
record Point(int x, int y) { int sum() { return x + y; } }
class Square implements Shape {
    private final double side;
    Square(double side) { this.side = side; }
    @Override public double area() { return side * side; }
    Runnable printer() { return () -> System.out.println(area()); }
    Function<Integer, Integer> twice() { return v -> { int w = v * 2; return w; }; }
    int code(Color c) { switch (c) { case RED: return 1; default: return 2; } }
    int sum(Point p) { return p.x() + p.y(); }
}
"#;
        let out = kt(java);
        assert!(out.problems.is_empty(), "{:?}", out.problems);
        let text = &out.text;
        for wanted in [
            "import java.util.function.Function",
            "internal interface Shape {\n    fun area(): Double\n\n    fun name(): String {",
            "internal enum class Color(private val code: String) {\n    RED(\"r\"),\n    GREEN(\"g\");",
            "internal data class Point(val x: Int, val y: Int) {",
            "internal class Square(private val side: Double) : Shape {",
            "override fun area(): Double {",
            "return Runnable { println(area()) }",
            "return Function<Int, Int> { v ->\n            val w: Int = v * 2\n            w\n        }",
            "when (c) {\n            Color.RED -> {",
            "return p.x + p.y",
        ] {
            assert!(text.contains(wanted), "{wanted}\n{text}");
        }
    }

    #[test]
    fn several_constructors_become_secondary_ones() {
        let java = "public class Range extends Base {\n    private int from;\n    private String name;\n    public Range() { this(0); }\n    public Range(int from) { super(from); this.from = from; }\n}\n";
        let out = kt(java);
        assert!(out.problems.is_empty(), "{:?}", out.problems);
        assert!(out.text.contains("class Range : Base {"), "{}", out.text);
        assert!(out.text.contains("private var from: Int = 0\n    private lateinit var name: String"), "{}", out.text);
        assert!(out.text.contains("constructor() : this(0)\n"), "{}", out.text);
        assert!(
            out.text.contains("constructor(from: Int) : super(from) {\n        this.from = from\n    }"),
            "{}",
            out.text
        );
    }

    #[test]
    fn pasted_java_is_converted_as_members_or_statements() {
        let s = Syntax::new();
        let members = s.java_fragment_to_kotlin("public int twice(int x) {\n    return x * 2;\n}\n").unwrap();
        assert_eq!(members.text, "fun twice(x: Int): Int {\n    return x * 2\n}\n");
        let statements = s.java_fragment_to_kotlin("int total = 0;\nfor (int v : values) total += v;\n").unwrap();
        assert_eq!(statements.text, "var total: Int = 0\nfor (v in values) {\n    total += v\n}\n");
        assert!(s.java_fragment_to_kotlin("val x = listOf(1)\nprintln(x)").is_none());
        assert!(s.java_fragment_to_kotlin("fun f() = 1").is_none());
    }

    #[test]
    fn literals() {
        assert_eq!(int_literal("010"), "8");
        assert_eq!(int_literal("10l"), "10L");
        assert_eq!(float_literal("1d"), "1.0");
        assert_eq!(float_literal(".5f"), "0.5f");
        assert_eq!(float_literal("1.e3"), "1.0e3");
        assert_eq!(star_projected("MutableMap<String, Int>"), "MutableMap<*, *>");
    }
}
