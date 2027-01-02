//! What a Kotlin expression gives in a stopped frame of the fake JVM. The expected values are what Kotlin itself gives.

use super::fake::{CODE_INDEX, Fake, Frame, Heap, Local, THREAD, Val};

/// `signature` decides the tag that the value is asked with.
fn local(name: &str, signature: &str, value: Val) -> Local {
    Local { name: name.into(), signature: signature.into(), start: 0, length: 100, value }
}

/// One frame with `locals` and `this`, in a class without statics.
fn stop(heap: &mut Heap, this: Val, locals: Vec<Local>) {
    let class = heap.class("Lcom/x/MainKt;", heap.object_class, &[]);
    heap.frames = vec![Frame { class, this, locals }];
}

async fn eval_at(fake: &Fake, depth: u32, text: &str) -> String {
    let result =
        tokio::time::timeout(std::time::Duration::from_secs(20), fake.inspector.evaluate_kotlin(THREAD, depth, text));
    match result.await.expect("timed out") {
        Ok(got) => format!("{}: {}", got.value, got.type_name),
        Err(e) => format!("! {e}"),
    }
}

/// Each row is an expression and `value: type`, or `! ` and a part of the error. All wrong rows are listed at once.
async fn check(fake: &Fake, rows: &[(&str, &str)]) {
    let mut wrong = Vec::new();
    for (text, expected) in rows {
        let got = eval_at(fake, 0, text).await;
        let ok = match expected.strip_prefix("! ") {
            Some(part) => got.starts_with("! ") && got.contains(part),
            None => got == *expected,
        };
        if !ok {
            wrong.push(format!("{text}\n    got  {got}\n    want {expected}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

async fn empty_frame() -> Fake {
    let mut heap = Heap::new();
    stop(&mut heap, Val::Null, Vec::new());
    Fake::start(heap).await
}

/// An instance of the class `signature` with these fields, all of it made for the call.
fn instance(heap: &mut Heap, signature: &str, fields: &[(&str, Val)]) -> u64 {
    let class = match heap.class_id(signature) {
        0 => {
            let fields: Vec<_> = fields.iter().map(|(name, _)| (*name, "Ljava/lang/Object;", false)).collect();
            heap.class(signature, heap.object_class, &fields)
        }
        id => id,
    };
    heap.object(class, fields)
}

fn strings(heap: &mut Heap, texts: &[&str]) -> Vec<Val> {
    texts.iter().map(|t| Val::Obj(heap.string(t))).collect()
}

fn integers(heap: &mut Heap, values: &[i32]) -> Vec<Val> {
    values.iter().map(|v| Val::Obj(heap.integer(*v))).collect()
}

/// An `ArrayList` whose array has room for more, as a grown one has.
fn array_list(heap: &mut Heap, items: &[Val]) -> u64 {
    let spare = [items, &[Val::Null, Val::Null]].concat();
    let data = heap.array("[Ljava/lang/Object;", spare.len() as u32, spare);
    instance(heap, "Ljava/util/ArrayList;", &[("size", Val::Int(items.len() as i32)), ("elementData", Val::Obj(data))])
}

fn linked_hash_map(heap: &mut Heap, entries: &[(Val, Val)]) -> u64 {
    let mut head = Val::Null;
    for (key, value) in entries.iter().rev() {
        let entry =
            instance(heap, "Ljava/util/LinkedHashMap$Entry;", &[("key", *key), ("value", *value), ("after", head)]);
        head = Val::Obj(entry);
    }
    instance(heap, "Ljava/util/LinkedHashMap;", &[("head", head)])
}

/// A `HashMap`: one bucket with every entry, between empty ones.
fn hash_map(heap: &mut Heap, entries: &[(Val, Val)]) -> u64 {
    let mut first = Val::Null;
    for (key, value) in entries.iter().rev() {
        let node = instance(heap, "Ljava/util/HashMap$Node;", &[("key", *key), ("value", *value), ("next", first)]);
        first = Val::Obj(node);
    }
    let table = heap.array("[Ljava/util/HashMap$Node;", 4, vec![Val::Null, first, Val::Null, Val::Null]);
    instance(heap, "Ljava/util/HashMap;", &[("table", Val::Obj(table))])
}

#[tokio::test]
async fn numbers_and_operators() {
    let fake = empty_frame().await;
    check(
        &fake,
        &[
            ("7 / 2", "3: Int"),
            ("-7 / 2", "-3: Int"),
            ("-7 % 3", "-1: Int"),
            ("7 - 10", "-3: Int"),
            ("2 + 3 * 4", "14: Int"),
            ("7.5 - 2", "5.5: Double"),
            ("1.5 + 2", "3.5: Double"),
            ("1.5 * 2", "3.0: Double"),
            ("7.5 % 2", "1.5: Double"),
            ("1 / 4.0", "0.25: Double"),
            ("1.0 / 0", "Infinity: Double"),
            ("-1.0 / 0", "-Infinity: Double"),
            ("0.0 / 0", "NaN: Double"),
            ("2L * 3", "6: Long"),
            ("3 - 1L", "2: Long"),
            ("1 / 0", "! / by zero"),
            ("1L % 0", "! / by zero"),
            ("2147483647 + 1", "-2147483648: Int"),
            ("2147483647L + 1", "2147483648: Long"),
            ("3000000000 + 1", "3000000001: Long"),
            ("0xFF", "255: Int"),
            ("0xFFFFFFFF", "4294967295: Long"),
            ("-(2147483647 + 1)", "-2147483648: Int"),
            ("-(9223372036854775807 + 1)", "-9223372036854775808: Long"),
            ("-2.5", "-2.5: Double"),
            ("-5L", "-5: Long"),
            ("-\"a\"", "! cannot negate String"),
            ("!true", "false: Boolean"),
            ("!1", "! expected a Boolean, got Int"),
            ("true - 1", "! not defined for Boolean and Int"),
            ("1 + null", "! not defined for Int and Nothing?"),
            ("10000000.0", "1.0E7: Double"),
            ("0.0001", "1.0E-4: Double"),
            ("1234567.5", "1234567.5: Double"),
            ("100.0", "100.0: Double"),
            ("5 + 'a'", "! not defined"),
        ],
    )
    .await;
}

#[tokio::test]
async fn comparisons_and_logic() {
    let fake = empty_frame().await;
    check(
        &fake,
        &[
            ("1 < 2", "true: Boolean"),
            ("2 < 2", "false: Boolean"),
            ("2 <= 2", "true: Boolean"),
            ("3 <= 2", "false: Boolean"),
            ("3 > 2", "true: Boolean"),
            ("2 > 2", "false: Boolean"),
            ("2 >= 2", "true: Boolean"),
            ("1 >= 2", "false: Boolean"),
            ("1.5 > 1", "true: Boolean"),
            ("1 < 0.5", "false: Boolean"),
            ("'a' < 'b'", "true: Boolean"),
            ("\"b\" > \"a\"", "true: Boolean"),
            ("false < true", "true: Boolean"),
            ("1 < \"a\"", "! cannot compare Int and String"),
            ("1 == 1", "true: Boolean"),
            ("1 == 2", "false: Boolean"),
            ("1 != 2", "true: Boolean"),
            ("1 != 1", "false: Boolean"),
            ("1.0 == 1.5", "false: Boolean"),
            ("'a' == 'a'", "true: Boolean"),
            ("'a' == 'b'", "false: Boolean"),
            ("true == false", "false: Boolean"),
            ("true == true", "true: Boolean"),
            ("\"a\" == 1", "false: Boolean"),
            ("\"a\" == true", "false: Boolean"),
            // A Double does not hold these numbers: they must not be compared as such.
            ("9007199254740993 == 9007199254740992", "false: Boolean"),
            ("9007199254740993 > 9007199254740992", "true: Boolean"),
            ("listOf(1).withIndex() == listOf(1).withIndex()", "true: Boolean"),
            ("listOf(1).withIndex() == listOf(2).withIndex()", "false: Boolean"),
            ("listOf(1).withIndex() == listOf(0, 1).withIndex().drop(1)", "false: Boolean"),
            ("\"a\" === \"a\"", "true: Boolean"),
            ("\"a\" !== \"b\"", "true: Boolean"),
            ("\"a\" !== \"a\"", "false: Boolean"),
            ("null == null", "true: Boolean"),
            ("null == 1", "false: Boolean"),
            ("listOf(1, 2) == listOf(1, 2)", "true: Boolean"),
            ("listOf(1, 2) == listOf(1, 3)", "false: Boolean"),
            ("listOf(1, 2) == listOf(1)", "false: Boolean"),
            ("true && false", "false: Boolean"),
            ("true && true", "true: Boolean"),
            ("false || true", "true: Boolean"),
            ("false || false", "false: Boolean"),
            // The right side is not evaluated where the left one decides.
            ("false && missing", "false: Boolean"),
            ("true || missing", "true: Boolean"),
            ("true && missing", "! unresolved reference `missing`"),
            ("false || 1", "! expected a Boolean"),
            ("null ?: 3", "3: Int"),
            ("2 ?: missing", "2: Int"),
            ("if (1 < 2) 5 else 6", "5: Int"),
            ("if (1 > 2) 5 else 6", "6: Int"),
            ("if (1) 5 else 6", "! expected a Boolean"),
            ("null!!", "! NullPointerException"),
            ("4!!", "4: Int"),
            ("3 in 1..5", "true: Boolean"),
            ("6 in 1..5", "false: Boolean"),
            ("6 !in 1..5", "true: Boolean"),
            ("\"ell\" in \"hello\"", "true: Boolean"),
            ("'z' in \"hello\"", "false: Boolean"),
            ("1 in 5", "! `in` needs a collection, got Int"),
        ],
    )
    .await;
}

#[tokio::test]
async fn characters_and_ranges() {
    let fake = empty_frame().await;
    check(
        &fake,
        &[
            ("'a' + 1", "'b': Char"),
            ("'c' - 1", "'b': Char"),
            ("'c' - 'a'", "2: Int"),
            ("'a' + 'b'", "! not defined"),
            ("'a' - 200", "! not a character"),
            ("1..3", "[1, 2, 3]: List"),
            ("3..1", "[]: List"),
            ("1L..2", "[1, 2]: List"),
            ("(1L..2).first()", "1: Long"),
            ("(1..2).first()", "1: Int"),
            ("('a'..'c').joinToString(\"\")", "\"abc\": String"),
            ("(1..10000).size", "10000: Int"),
            ("1..20000", "! too long"),
            ("1.5..2", "! Int bounds"),
            ("'7'.isDigit()", "true: Boolean"),
            ("'x'.isDigit()", "false: Boolean"),
            ("'x'.isLetter()", "true: Boolean"),
            ("'7'.isLetter()", "false: Boolean"),
            ("'X'.isLetter()", "true: Boolean"),
            ("'a'.code", "97: Int"),
            ("' '.isWhitespace()", "true: Boolean"),
            ("'x'.isWhitespace()", "false: Boolean"),
            ("'X'.isUpperCase()", "true: Boolean"),
            ("'x'.isUpperCase()", "false: Boolean"),
            ("'x'.isLowerCase()", "true: Boolean"),
            ("'X'.isLowerCase()", "false: Boolean"),
            ("1.isDigit()", "! is a Char function"),
            ("'x'.uppercaseChar()", "'X': Char"),
            ("'X'.lowercaseChar()", "'x': Char"),
            ("1.uppercaseChar()", "! is a Char function"),
            ("'a'.toInt()", "97: Int"),
            ("97.toChar()", "'a': Char"),
        ],
    )
    .await;
}

#[tokio::test]
async fn calls_on_numbers() {
    let fake = empty_frame().await;
    check(
        &fake,
        &[
            ("3.9.toInt()", "3: Int"),
            ("3.9.toLong()", "3: Long"),
            ("4294967297.toInt()", "1: Int"),
            ("7.toLong()", "7: Long"),
            ("7.toDouble()", "7.0: Double"),
            ("7.plus(2)", "9: Int"),
            ("7.minus(2)", "5: Int"),
            ("7.times(2)", "14: Int"),
            ("7.div(2)", "3: Int"),
            ("7.rem(4)", "3: Int"),
            ("7.plus()", "! needs an argument"),
            ("1.rangeTo(3)", "[1, 2, 3]: List"),
            ("5.coerceAtLeast(7)", "7: Int"),
            ("5.coerceAtLeast(3)", "5: Int"),
            ("5.coerceAtMost(3)", "3: Int"),
            ("5.coerceAtMost(7)", "5: Int"),
            ("5.compareTo(3)", "1: Int"),
            ("3.compareTo(3)", "0: Int"),
            ("2.compareTo(3)", "-1: Int"),
            ("5.toString()", "\"5\": String"),
            ("5.nothing()", "! `Int.nothing()` is not supported"),
            ("maxOf(3, 9, 4)", "9: Int"),
            ("minOf(3, 9, 2)", "2: Int"),
            ("maxOf()", "! `maxOf()` is not called"),
        ],
    )
    .await;
}

#[tokio::test]
async fn calls_on_strings() {
    let fake = empty_frame().await;
    check(
        &fake,
        &[
            ("\"ab\" + 1", "\"ab1\": String"),
            ("1 + \"ab\"", "! needs a String on the left"),
            ("\"a${1 + 2}b$missing\"", "! unresolved"),
            ("\"a${1 + 2}b${listOf(1, null)}${'c'}\"", "\"a3b[1, null]c\": String"),
            ("\"Ab\".uppercase()", "\"AB\": String"),
            ("\"Ab\".lowercase()", "\"ab\": String"),
            ("\" a \".trim()", "\"a\": String"),
            ("\" a \".trimStart()", "\"a \": String"),
            ("\" a \".trimEnd()", "\" a\": String"),
            ("\"abc\".reversed()", "\"cba\": String"),
            ("\"\".isEmpty()", "true: Boolean"),
            ("\"a\".isEmpty()", "false: Boolean"),
            ("\"\".isNotEmpty()", "false: Boolean"),
            ("\"a\".isNotEmpty()", "true: Boolean"),
            ("\"  \".isBlank()", "true: Boolean"),
            ("\"a\".isBlank()", "false: Boolean"),
            ("\"  \".isNotBlank()", "false: Boolean"),
            ("\"a\".isNotBlank()", "true: Boolean"),
            ("\"abc\".startsWith(\"ab\")", "true: Boolean"),
            ("\"abc\".startsWith(\"b\")", "false: Boolean"),
            ("\"abc\".endsWith(\"bc\")", "true: Boolean"),
            ("\"abc\".endsWith(\"b\")", "false: Boolean"),
            ("\"abc\".contains('b')", "true: Boolean"),
            ("\"abc\".contains(\"x\")", "false: Boolean"),
            ("\"abc\".contains(1)", "! needs a String argument"),
            ("\"a\u{1F600}b\".indexOf(\"b\")", "3: Int"),
            ("\"abc\".indexOf(\"x\")", "-1: Int"),
            ("\"ab\".repeat(3)", "\"ababab\": String"),
            ("\"ab\".repeat(2000000000)", "! too long"),
            ("\"abcd\".substring(1)", "\"bcd\": String"),
            ("\"abcd\".substring(1, 3)", "\"bc\": String"),
            ("\"abcd\".substring(3, 1)", "! StringIndexOutOfBounds"),
            ("\"abcd\".substring(0, 9)", "! StringIndexOutOfBounds"),
            ("\"a,b\".split(\",\")", "[a, b]: List"),
            ("\"a\\nb\\n\".lines().size", "3: Int"),
            ("\"12\".toInt()", "12: Int"),
            ("\"3000000000\".toInt()", "! NumberFormatException: For input string: \"3000000000\""),
            ("\" 12\".toInt()", "! NumberFormatException"),
            ("\"3000000000\".toLong()", "3000000000: Long"),
            ("\"x\".toLong()", "! NumberFormatException"),
            ("\"1.5\".toDouble()", "1.5: Double"),
            ("\"x\".toDouble()", "! NumberFormatException"),
            ("\"12\".toIntOrNull()", "12: Int"),
            ("\"3000000000\".toIntOrNull()", "null: Nothing?"),
            ("\"ab\".toList()", "[a, b]: List"),
            ("\"ab\".first()", "'a': Char"),
            ("\"ab\".last()", "'b': Char"),
            ("\"\".first()", "! Char sequence is empty"),
            ("\"\".last()", "! Char sequence is empty"),
            ("\"7\".padStart(3, '0')", "\"007\": String"),
            ("\"7\".padEnd(3)", "\"7  \": String"),
            ("\"7777\".padStart(3)", "\"7777\": String"),
            ("\"7\".padStart(2000000000)", "! too long"),
            ("\"a\".equals(\"a\")", "true: Boolean"),
            ("\"a\".equals(\"b\")", "false: Boolean"),
            ("\"a\".equals(1)", "false: Boolean"),
            ("\"a\".compareTo(\"b\")", "-1: Int"),
            ("\"b\".compareTo(\"b\")", "0: Int"),
            ("\"c\".compareTo(\"b\")", "1: Int"),
            ("\"abc\".toString()", "\"abc\": String"),
            ("\"abc\".nothing()", "! `String.nothing()` is not supported"),
            ("\"a\u{1F600}\".length", "3: Int"),
            ("\"abc\"[1]", "'b': Char"),
            ("\"abc\"[3]", "! index 3 out of bounds for length 3"),
            ("\"abc\"[-1]", "! index -1 out of bounds"),
            ("\"abc\"[\"a\"]", "! must be an Int"),
        ],
    )
    .await;
}

#[tokio::test]
async fn calls_on_lists() {
    let fake = empty_frame().await;
    // No more are shown.
    let hundred = (1..=100).map(|n| n.to_string()).collect::<Vec<_>>().join(", ");
    let pairs = (1..=100).map(|n| format!("{n}=0")).collect::<Vec<_>>().join(", ");
    check(
        &fake,
        &[
            ("listOf(3, 1, 2).map { it * 2 }", "[6, 2, 4]: List"),
            ("listOf(3, 1).mapIndexed { i, v -> i * 10 + v }", "[3, 11]: List"),
            ("listOf(3, 1).map { _ -> 7 }", "[7, 7]: List"),
            ("listOf(1, null, 2).mapNotNull { it }", "[1, 2]: List"),
            ("listOf(1, 2).flatMap { listOf(it, it) }", "[1, 1, 2, 2]: List"),
            ("listOf(1).flatMap { it }", "! needs a collection"),
            ("listOf(listOf(1), listOf(2, 3)).flatten()", "[1, 2, 3]: List"),
            ("listOf(1, 2, 3).filter { it > 1 }", "[2, 3]: List"),
            ("listOf(1, 2, 3).filterNot { it > 1 }", "[1]: List"),
            ("listOf(1, null).filterNotNull()", "[1]: List"),
            ("listOf(1).forEach { it }", "! has no value to show"),
            ("listOf(1).map()", "! needs a lambda"),
            ("listOf(1, 2, 3).count()", "3: Int"),
            ("listOf(1, 2, 3).count { it > 1 }", "2: Int"),
            ("listOf(1, 2).size", "2: Int"),
            ("listOf(1, 2, 3).lastIndex", "2: Int"),
            ("listOf(5, 6).indices", "[0, 1]: List"),
            ("listOf().isEmpty()", "true: Boolean"),
            ("listOf(1).isEmpty()", "false: Boolean"),
            ("listOf().isNotEmpty()", "false: Boolean"),
            ("listOf(1).isNotEmpty()", "true: Boolean"),
            ("listOf().any()", "false: Boolean"),
            ("listOf(1).any()", "true: Boolean"),
            ("listOf().none()", "true: Boolean"),
            ("listOf(1).none()", "false: Boolean"),
            ("listOf(1, 2).any { it > 1 }", "true: Boolean"),
            ("listOf(1, 2).any { it > 2 }", "false: Boolean"),
            ("listOf(1, 2).all { it > 0 }", "true: Boolean"),
            ("listOf(1, 2).all { it > 1 }", "false: Boolean"),
            ("listOf(1, 2).none { it > 2 }", "true: Boolean"),
            ("listOf(1, 2).none { it > 1 }", "false: Boolean"),
            ("listOf(1, 2).contains(2)", "true: Boolean"),
            ("listOf(1, 2).contains(3)", "false: Boolean"),
            ("2 in listOf(1, 2)", "true: Boolean"),
            ("listOf(1, 2).indexOf(2)", "1: Int"),
            ("listOf(1, 2).indexOf(3)", "-1: Int"),
            ("listOf(1, 2)[1]", "2: Int"),
            ("listOf(1, 2)[2]", "! index 2 out of bounds for length 2"),
            ("listOf(1, 2)[\"a\"]", "! must be an Int"),
            ("5[0]", "! Int cannot be indexed"),
            ("listOf(1, 2).get(1)", "2: Int"),
            ("listOf(1, 2).get(2)", "! IndexOutOfBounds"),
            ("listOf(1, 2).getOrNull(1)", "2: Int"),
            ("listOf(1, 2).getOrNull(5)", "null: Nothing?"),
            ("listOf(1, 2, 3).first()", "1: Int"),
            ("listOf(1, 2, 3).first { it > 1 }", "2: Int"),
            ("listOf(1).first { it > 1 }", "! Collection is empty"),
            ("listOf().first()", "! Collection is empty"),
            ("listOf(1).firstOrNull { it > 1 }", "null: Nothing?"),
            ("listOf(1).firstOrNull()", "1: Int"),
            ("listOf().firstOrNull()", "null: Nothing?"),
            ("listOf(1, 2, 3).find { it > 1 }", "2: Int"),
            ("listOf(1, 2, 3).last()", "3: Int"),
            ("listOf(1, 2, 3).last { it < 3 }", "2: Int"),
            ("listOf(1).last { it > 1 }", "! Collection is empty"),
            ("listOf(1).lastOrNull { it > 1 }", "null: Nothing?"),
            ("listOf(1, 2).lastOrNull()", "2: Int"),
            ("listOf().lastOrNull()", "null: Nothing?"),
            ("listOf(1, 2, 3).findLast { it < 3 }", "2: Int"),
            ("listOf(4).single()", "4: Int"),
            ("listOf(4, 5).single()", "! not supported"),
            ("listOf(1, 2, 3).take(2)", "[1, 2]: List"),
            ("listOf(1, 2, 3).drop(2)", "[3]: List"),
            ("listOf(1, 2, 3).takeLast(2)", "[2, 3]: List"),
            ("listOf(1, 2, 3).dropLast(2)", "[1]: List"),
            ("listOf(1).takeLast(5)", "[1]: List"),
            ("listOf(1).take()", "! needs an Int argument"),
            ("listOf(1, 2, 3).reversed()", "[3, 2, 1]: List"),
            ("listOf(1, 1, 2).toSet()", "[1, 2]: List"),
            ("listOf(1, 1, 2).toList()", "[1, 1, 2]: List"),
            ("listOf(2, 1, 2).distinct()", "[2, 1]: List"),
            ("listOf(3, 1, 2).sorted()", "[1, 2, 3]: List"),
            ("listOf(3, 1, 2).sortedDescending()", "[3, 2, 1]: List"),
            ("listOf(3, \"a\").sorted()", "! cannot compare"),
            ("listOf(\"ccc\", \"a\", \"bb\").sortedBy { it.length }", "[a, bb, ccc]: List"),
            ("listOf(\"ccc\", \"a\", \"bb\").sortedByDescending { it.length }", "[ccc, bb, a]: List"),
            // Both sorts are stable: equal keys keep their order.
            ("listOf(\"b\", \"a\", \"cc\").sortedByDescending { it.length }", "[cc, b, a]: List"),
            ("listOf(1, \"a\").sortedBy { it }", "! cannot compare"),
            ("listOf(1, 2, 3).sum()", "6: Int"),
            ("listOf(1, 2L).sum()", "3: Long"),
            ("listOf(1, 2).sumOf { it * 10 }", "30: Int"),
            ("listOf(1, 2).average()", "1.5: Double"),
            ("listOf().average()", "NaN: Double"),
            ("listOf(1, 3, 2).max()", "3: Int"),
            ("listOf(2, 1, 3).min()", "1: Int"),
            ("listOf().max()", "! Collection is empty"),
            ("listOf().maxOrNull()", "null: Nothing?"),
            ("listOf(1, 3).minOrNull()", "1: Int"),
            ("listOf(\"a\", \"ccc\", \"bb\").maxOf { it.length }", "3: Int"),
            ("listOf(\"aa\", \"c\", \"bb\").minOf { it.length }", "1: Int"),
            ("listOf(\"a\", \"cc\", \"bb\").maxBy { it.length }", "\"cc\": String"),
            ("listOf(\"aa\", \"c\", \"b\").minByOrNull { it.length }", "\"c\": String"),
            ("listOf().maxByOrNull { it }", "null: Nothing?"),
            ("listOf().maxBy { it }", "! Collection is empty"),
            ("listOf(1, \"a\").joinToString()", "\"1, a\": String"),
            ("listOf(1, 2).joinToString(\"-\") { it * 2 }", "\"2-4\": String"),
            ("listOf(1, 2, 3).fold(10) { acc, v -> acc - v }", "4: Int"),
            ("listOf(1).fold { a, b -> a }", "! initial value"),
            ("listOf(10, 2, 3).reduce { acc, v -> acc - v }", "5: Int"),
            ("listOf().reduce { a, b -> a }", "! can't be reduced"),
            ("listOf(1, 2, 3).groupBy { it % 2 }", "{1=[1, 3], 0=[2]}: Map"),
            ("listOf(1, 2, 3).associateBy { it % 2 }", "{1=3, 0=2}: Map"),
            ("listOf(listOf(1), listOf(2)).associateBy { 0 }", "{0=[2]}: Map"),
            ("listOf(1, 2).associateWith { it * 2 }", "{1=2, 2=4}: Map"),
            ("listOf(1).associate { it }", "! needs a Pair"),
            ("listOf(1, 2).zip(listOf(3, 4)).associate { it }", "{1=3, 2=4}: Map"),
            ("listOf(1, 2, 3).partition { it > 1 }.first", "[2, 3]: List"),
            ("listOf(1, 2, 3).partition { it > 1 }.second", "[1]: List"),
            ("listOf(1, 2).zip(listOf(3))", "[1=3]: List"),
            ("listOf(1).zip()", "! needs a collection"),
            ("listOf(1).zip(2)", "! needs a collection"),
            ("listOf(1, 2, 3).chunked(2)", "[[1, 2], [3]]: List"),
            ("listOf(5).withIndex()", "[0=5]: List"),
            ("listOf(1).nothing()", "! `nothing` is not supported"),
            ("listOf(1, 2, 1) + 3", "[1, 2, 1, 3]: List"),
            ("listOf(1, 2, 1) + listOf(4, 5)", "[1, 2, 1, 4, 5]: List"),
            ("listOf(1, 2, 1) - 1", "[2, 1]: List"),
            ("listOf(1, 2, 1) - 9", "[1, 2, 1]: List"),
            ("listOf(1, 2, 1) - listOf(1)", "[2]: List"),
            ("listOf(1, 2).toString()", "\"[1, 2]\": String"),
            ("(1..100).toList()", &format!("[{hundred}]: List")),
            ("(1..150).toList()", &format!("[{hundred}, \u{2026} 50 more]: List")),
            ("\"\" + (1..100).toList()", &format!("\"[{hundred}]\": String")),
            ("\"\" + (1..101).toList()", &format!("\"[{hundred}, \u{2026} 1 more]\": String")),
            ("(1..100).associateWith { 0 }", &format!("{{{pairs}}}: Map")),
            ("(1..102).associateWith { 0 }", &format!("{{{pairs}, \u{2026} 2 more}}: Map")),
            ("\"\" + (1..100).associateWith { 0 }", &format!("\"{{{pairs}}}\": String")),
            ("\"\" + (1..102).associateWith { 0 }", &format!("\"{{{pairs}, \u{2026} 2 more}}\": String")),
            ("(1..300).map { a -> (1..1000).count { it > a } }.size", "! too many steps"),
        ],
    )
    .await;
}

#[tokio::test]
async fn maps_and_entries() {
    let fake = empty_frame().await;
    // `m` stands for a map the expressions make: {a=1, bb=2}.
    let m = "listOf(\"a\", \"bb\").associateWith { it.length }";
    for (text, expected) in [
        ("", "{a=1, bb=2}: Map"),
        (".size", "2: Int"),
        (".keys", "[a, bb]: List"),
        (".values", "[1, 2]: List"),
        (".entries.map { it.key }", "[a, bb]: List"),
        (".entries.map { it.value }", "[1, 2]: List"),
        ("[\"bb\"]", "2: Int"),
        ("[\"x\"]", "null: Nothing?"),
        (".get(\"a\")", "1: Int"),
        (".get(\"x\")", "null: Nothing?"),
        (".getValue(\"a\")", "1: Int"),
        (".getValue(\"x\")", "! Key x is missing in the map"),
        (".getOrDefault(\"a\", 9)", "1: Int"),
        (".getOrDefault(\"x\", 9)", "9: Int"),
        (".containsKey(\"a\")", "true: Boolean"),
        (".containsKey(\"x\")", "false: Boolean"),
        (".containsKey()", "! needs an argument"),
        (".containsValue(2)", "true: Boolean"),
        (".containsValue(3)", "false: Boolean"),
        (".containsValue()", "! needs an argument"),
        (".isEmpty()", "false: Boolean"),
        (".isNotEmpty()", "true: Boolean"),
        (".filterKeys { it == \"x\" }.isEmpty()", "true: Boolean"),
        (".filterKeys { it == \"x\" }.isNotEmpty()", "false: Boolean"),
        (".filterKeys { it == \"a\" }", "{a=1}: Map"),
        (".filterValues { it > 1 }", "{bb=2}: Map"),
        (".mapValues { it.value + 1 }", "{a=2, bb=3}: Map"),
        (".mapKeys { it.key.length }", "{1=1, 2=2}: Map"),
        (".map { it.key + it.value }", "[a1, bb2]: List"),
        (".filter { it.value > 1 }.size", "1: Int"),
        (".toMap()", "{a=1, bb=2}: Map"),
        (".toString()", "\"{a=1, bb=2}\": String"),
        (".nothing()", "! `nothing` is not supported"),
    ] {
        check(&fake, &[(&format!("{m}{text}"), expected)]).await;
    }
    check(&fake, &[(&format!("\"a\" in {m}"), "true: Boolean"), (&format!("1 in {m}"), "false: Boolean")]).await;
}

#[tokio::test]
async fn scope_functions() {
    let fake = empty_frame().await;
    check(
        &fake,
        &[
            ("5.let { it + 1 }", "6: Int"),
            ("5.let { n -> n + 1 }", "6: Int"),
            ("5.let()", "! needs a lambda"),
            ("\"ab\".run { this.length }", "2: Int"),
            ("with(\"abc\") { this.length }", "3: Int"),
            ("with() { 1 }", "! needs an argument"),
            ("run { 4 }", "4: Int"),
            ("5.takeIf { it > 3 }", "5: Int"),
            ("5.takeIf { it > 7 }", "null: Nothing?"),
            ("5.takeUnless { it > 3 }", "null: Nothing?"),
            ("5.takeUnless { it > 7 }", "5: Int"),
            ("null?.length", "null: Nothing?"),
            ("null.length", "! `the value` is null"),
            ("null?.let { missing }", "null: Nothing?"),
            ("this", "! no `this` in a static frame"),
            ("println(1)", "! `println()` is not called"),
            ("5.size", "! Int has no property `size`"),
            ("1 is Int", "true: Boolean"),
            ("1 is Number", "true: Boolean"),
            ("1 is Long", "false: Boolean"),
            ("1 !is Long", "true: Boolean"),
            ("1L is Long", "true: Boolean"),
            ("1L is Int", "false: Boolean"),
            ("1.5 is Double", "true: Boolean"),
            ("1.5 is Int", "false: Boolean"),
            ("true is Boolean", "true: Boolean"),
            ("true is Int", "false: Boolean"),
            ("'a' is Char", "true: Boolean"),
            ("'a' is String", "false: Boolean"),
            ("\"a\" is String", "true: Boolean"),
            ("\"a\" is kotlin.CharSequence", "true: Boolean"),
            ("\"a\" is Int", "false: Boolean"),
            ("listOf(1) is List", "true: Boolean"),
            ("listOf(1) is Map", "false: Boolean"),
            ("listOf(1).associateWith { it } is Map", "true: Boolean"),
            ("listOf(1).associateWith { it } is List", "false: Boolean"),
            ("listOf(1).withIndex().first() is Entry", "true: Boolean"),
            ("listOf(1).withIndex().first() is Map", "false: Boolean"),
            ("null is String", "false: Boolean"),
        ],
    )
    .await;
}

#[tokio::test]
async fn locals_of_every_type_and_boxed_ones() {
    let mut heap = Heap::new();
    let object = heap.object_class;
    let boxed = |heap: &mut Heap, class: &str, signature: &str, value: Val| {
        let class = heap.class(class, object, &[("value", signature, false)]);
        Val::Obj(heap.object(class, &[("value", value)]))
    };
    let locals = vec![
        local("z", "Z", Val::Bool(true)),
        local("c", "C", Val::Char(0x416)),
        local("lone", "C", Val::Char(0xD800)),
        local("j", "J", Val::Long(-5_000_000_000)),
        local("f", "F", Val::Float(0.5)),
        local("d", "D", Val::Double(2.25)),
        local("b", "B", Val::Byte(0xFF)),
        local("s", "S", Val::Short(-300)),
        local("i", "I", Val::Int(-7)),
        local("nothing", "Ljava/lang/String;", Val::Null),
        local("text", "Ljava/lang/String;", Val::Obj(heap.string("hi"))),
        local("boxedInt", "Ljava/lang/Integer;", Val::Obj(heap.integer(41))),
        local("boxedLong", "Ljava/lang/Long;", boxed(&mut heap, "Ljava/lang/Long;", "J", Val::Long(6))),
        local("boxedChar", "Ljava/lang/Character;", boxed(&mut heap, "Ljava/lang/Character;", "C", Val::Char(65))),
        local("boxedFalse", "Ljava/lang/Boolean;", boxed(&mut heap, "Ljava/lang/Boolean;", "Z", Val::Bool(false))),
        local("boxedDouble", "Ljava/lang/Double;", boxed(&mut heap, "Ljava/lang/Double;", "D", Val::Double(1.5))),
        local("numbers", "[I", Val::Obj(heap.array("[I", 3, vec![Val::Int(3), Val::Int(1), Val::Int(2)]))),
        local("none", "[I", Val::Obj(heap.array("[I", 0, Vec::new()))),
    ];
    stop(&mut heap, Val::Null, locals);
    let fake = Fake::start(heap).await;
    check(
        &fake,
        &[
            ("z", "true: Boolean"),
            ("c", "'\u{416}': Char"),
            ("lone", "'\u{FFFD}': Char"),
            ("j", "-5000000000: Long"),
            ("f", "0.5: Double"),
            ("d", "2.25: Double"),
            ("b", "-1: Int"),
            ("s", "-300: Int"),
            ("i", "-7: Int"),
            ("nothing", "null: Nothing?"),
            ("nothing?.length", "null: Nothing?"),
            ("nothing.length", "! `nothing` is null"),
            ("this.length", "! no `this` in a static frame"),
            ("text", "\"hi\": String"),
            ("boxedInt + 1", "42: Int"),
            ("boxedLong + 1", "7: Long"),
            ("boxedChar", "'A': Char"),
            ("boxedFalse || z", "true: Boolean"),
            ("boxedDouble", "1.5: Double"),
            ("numbers.sorted()", "[1, 2, 3]: List"),
            ("numbers[0]", "3: Int"),
            ("numbers", "[3, 1, 2]: int[]"),
            ("none.isEmpty()", "true: Boolean"),
        ],
    )
    .await;
}

/// A slot holds several variables in turn; the last one in the table wins among those that live here.
#[tokio::test]
async fn only_the_variables_that_live_at_the_stop_are_read() {
    let mut heap = Heap::new();
    let at = |name: &str, start, length, value| Local { start, length, ..local(name, "I", Val::Int(value)) };
    stop(
        &mut heap,
        Val::Null,
        vec![
            at("starts_here", CODE_INDEX, 1, 1),
            at("ends_here", CODE_INDEX - 5, 5, 2),
            at("starts_after", CODE_INDEX + 1, 5, 3),
            at("shadowed", 0, 100, 4),
            at("shadowed", 5, 100, 5),
            at("$inlined", 0, 100, 6),
        ],
    );
    let fake = Fake::start(heap).await;
    check(
        &fake,
        &[
            ("starts_here", "1: Int"),
            ("ends_here", "! unresolved reference `ends_here`"),
            ("starts_after", "! unresolved reference"),
            ("shadowed", "5: Int"),
            ("inlined", "6: Int"),
            ("listOf(9).map { shadowed -> shadowed }", "[9]: List"),
        ],
    )
    .await;
}

#[tokio::test]
async fn the_frame_asked_for_is_the_one_that_is_read() {
    let mut heap = Heap::new();
    let class = heap.class("Lcom/x/MainKt;", heap.object_class, &[]);
    let frame = |value| Frame { class, this: Val::Null, locals: vec![local("n", "I", Val::Int(value))] };
    heap.frames = vec![frame(1), frame(2)];
    let fake = Fake::start(heap).await;
    assert_eq!(eval_at(&fake, 0, "n").await, "1: Int");
    assert_eq!(eval_at(&fake, 1, "n").await, "2: Int");
    assert!(eval_at(&fake, 2, "n").await.starts_with("! "));
}

#[tokio::test]
async fn collections_of_the_jdk_and_of_kotlin() {
    let mut heap = Heap::new();
    let h = &mut heap;
    let words = strings(h, &["x", "y"]);
    let (x, y) = (words[0], words[1]);
    let one = integers(h, &[1, 2]);
    let object = |h: &mut Heap| Val::Obj(h.object(h.object_class, &[]));
    let list = |id| local("", "Ljava/util/List;", Val::Obj(id));
    let mut locals = Vec::new();
    let mut add = |name: &str, id: u64| locals.push(Local { name: name.into(), ..list(id) });

    add("arrayList", array_list(h, &words));
    let data = h.array("[Ljava/lang/Object;", 3, vec![x, y, Val::Null]);
    add("vector", instance(h, "Ljava/util/Vector;", &[("elementCount", Val::Int(2)), ("elementData", Val::Obj(data))]));
    let exact = h.array("[Ljava/lang/Object;", 2, words.clone());
    add("asList", instance(h, "Ljava/util/Arrays$ArrayList;", &[("a", Val::Obj(exact))]));
    add("singleton", instance(h, "Ljava/util/Collections$SingletonList;", &[("element", x)]));
    add("emptyList", instance(h, "Lkotlin/collections/EmptyList;", &[]));
    let sparse = h.array("[Ljava/lang/Object;", 4, vec![Val::Null, x, Val::Null, y]);
    add("setN", instance(h, "Ljava/util/ImmutableCollections$SetN;", &[("elements", Val::Obj(sparse))]));
    add("list2", instance(h, "Ljava/util/ImmutableCollections$List12;", &[("e0", x), ("e1", y)]));
    let absent = object(h);
    add("list1", instance(h, "Ljava/util/ImmutableCollections$List12;", &[("e0", x), ("e1", absent)]));
    let last = instance(h, "Ljava/util/LinkedList$Node;", &[("item", y), ("next", Val::Null)]);
    let first = instance(h, "Ljava/util/LinkedList$Node;", &[("item", x), ("next", Val::Obj(last))]);
    add("linkedList", instance(h, "Ljava/util/LinkedList;", &[("first", Val::Obj(first))]));
    let present = object(h);
    let map = hash_map(h, &[(x, present), (y, present)]);
    add("hashSet", instance(h, "Ljava/util/HashSet;", &[("map", Val::Obj(map))]));
    let map = linked_hash_map(h, &[(y, present), (x, present)]);
    add("linkedHashSet", instance(h, "Ljava/util/LinkedHashSet;", &[("map", Val::Obj(map))]));
    let inner = array_list(h, &words);
    add("unmodifiable", instance(h, "Ljava/util/Collections$UnmodifiableList;", &[("c", Val::Obj(inner))]));
    add("synchronized", instance(h, "Ljava/util/Collections$SynchronizedList;", &[("c", Val::Obj(inner))]));
    add("range", instance(h, "Lkotlin/ranges/IntRange;", &[("first", Val::Int(2)), ("last", Val::Int(4))]));

    add("linkedHashMap", linked_hash_map(h, &[(y, one[0]), (x, one[1])]));
    add("hashMap", hash_map(h, &[(x, one[0]), (y, one[1])]));
    add("singletonMap", instance(h, "Ljava/util/Collections$SingletonMap;", &[("k", x), ("v", one[0])]));
    add("emptyMap", instance(h, "Lkotlin/collections/EmptyMap;", &[]));
    add("map1", instance(h, "Ljava/util/ImmutableCollections$Map1;", &[("k0", x), ("v0", one[0])]));
    let pairs = h.array("[Ljava/lang/Object;", 6, vec![Val::Null, Val::Null, x, one[0], y, one[1]]);
    add("mapN", instance(h, "Ljava/util/ImmutableCollections$MapN;", &[("table", Val::Obj(pairs))]));
    let inner = linked_hash_map(h, &[(x, one[0])]);
    add("unmodifiableMap", instance(h, "Ljava/util/Collections$UnmodifiableMap;", &[("m", Val::Obj(inner))]));
    add("synchronizedMap", instance(h, "Ljava/util/Collections$SynchronizedMap;", &[("m", Val::Obj(inner))]));
    let nested = [Val::Obj(array_list(h, &one)), Val::Null];
    add("nested", array_list(h, &nested));
    add("unknown", instance(h, "Ljava/util/TreeMap;", &[("root", Val::Null)]));
    let many = integers(h, &(0..103).collect::<Vec<_>>());
    add("many", array_list(h, &many));
    add("exactlyShown", array_list(h, &many[..100]));
    stop(h, Val::Null, locals);
    let fake = Fake::start(heap).await;
    let hundred = (0..100).map(|n| n.to_string()).collect::<Vec<_>>().join(", ");
    check(
        &fake,
        &[
            ("arrayList", "[x, y]: java.util.ArrayList"),
            ("arrayList.size", "2: Int"),
            ("arrayList.lastIndex", "1: Int"),
            ("arrayList[1]", "\"y\": String"),
            ("arrayList + 1", "! not defined"),
            ("arrayList == vector", "true: Boolean"),
            ("arrayList === vector", "false: Boolean"),
            ("arrayList === arrayList", "true: Boolean"),
            ("arrayList != list1", "true: Boolean"),
            ("arrayList == listOf(\"x\", \"y\")", "true: Boolean"),
            ("\"$arrayList\"", "\"[x, y]\": String"),
            ("\"y\" in arrayList", "true: Boolean"),
            ("vector", "[x, y]: java.util.Vector"),
            ("asList.reversed()", "[y, x]: List"),
            ("singleton.toList()", "[x]: List"),
            ("emptyList", "[]: kotlin.collections.EmptyList"),
            ("setN.toList()", "[x, y]: List"),
            ("list2.toList()", "[x, y]: List"),
            ("list1.toList()", "[x]: List"),
            ("linkedList.toList()", "[x, y]: List"),
            ("hashSet.toList()", "[x, y]: List"),
            ("linkedHashSet.toList()", "[y, x]: List"),
            ("unmodifiable.toList()", "[x, y]: List"),
            ("synchronized.toList()", "[x, y]: List"),
            ("range.toList()", "[2, 3, 4]: List"),
            ("linkedHashMap", "{y=1, x=2}: java.util.LinkedHashMap"),
            ("linkedHashMap[\"x\"]", "2: Int"),
            ("linkedHashMap.size", "2: Int"),
            ("linkedHashMap.keys", "[y, x]: List"),
            ("linkedHashMap.map { it.value }", "[1, 2]: List"),
            ("linkedHashMap.getOrDefault(\"z\", 0)", "0: Int"),
            ("\"z\" in linkedHashMap", "false: Boolean"),
            ("\"$linkedHashMap\"", "\"{y=1, x=2}\": String"),
            ("hashMap", "{x=1, y=2}: java.util.HashMap"),
            ("singletonMap", "{x=1}: java.util.Collections$SingletonMap"),
            ("emptyMap.size", "0: Int"),
            ("map1", "{x=1}: java.util.ImmutableCollections$Map1"),
            ("mapN", "{x=1, y=2}: java.util.ImmutableCollections$MapN"),
            ("unmodifiable", "[x, y]: java.util.Collections$UnmodifiableList"),
            ("unmodifiableMap[\"x\"]", "1: Int"),
            ("unmodifiableMap", "{x=1}: java.util.Collections$UnmodifiableMap"),
            ("synchronizedMap.keys", "[x]: List"),
            ("nested", "[[1, 2], null]: java.util.ArrayList"),
            ("nested.toList()", "[[1, 2], null]: List"),
            ("unknown.size", "! has no field `size`; getters are not called"),
            ("unknown.first()", "! `TreeMap.first()` is not called"),
            ("unknown[0]", "! cannot be indexed"),
            ("many", &format!("[{hundred}, \u{2026} 3 more]: java.util.ArrayList")),
            ("exactlyShown", &format!("[{hundred}]: java.util.ArrayList")),
        ],
    )
    .await;
}

#[tokio::test]
async fn properties_of_this_of_outer_objects_and_of_the_file() {
    let mut heap = Heap::new();
    let object = heap.object_class;
    let uninitialized = instance(&mut heap, "Lkotlin/UNINITIALIZED_VALUE;", &[]);
    let pending = instance(&mut heap, "Lkotlin/SynchronizedLazyImpl;", &[("_value", Val::Obj(uninitialized))]);
    let (ready, forty) = (heap.integer(7), heap.integer(40));
    let computed = instance(&mut heap, "Lkotlin/SynchronizedLazyImpl;", &[("_value", Val::Obj(ready))]);
    let constant = instance(&mut heap, "Lkotlin/InitializedLazyImpl;", &[("value", Val::Obj(forty))]);
    let base = heap.class("Lcom/x/Base;", object, &[("inherited", "I", false)]);
    let outer = heap.class("Lcom/x/Outer;", object, &[("title", "I", false)]);
    let outer = heap.object(outer, &[("title", Val::Int(3))]);
    let inner = heap.class(
        "Lcom/x/Outer$Inner;",
        base,
        &[
            ("count", "I", false),
            ("$captured", "I", false),
            ("lazyCount$delegate", "Lkotlin/Lazy;", false),
            ("pending$delegate", "Lkotlin/Lazy;", false),
            ("this$0", "Lcom/x/Outer;", false),
        ],
    );
    let this = heap.object(
        inner,
        &[
            ("inherited", Val::Int(1)),
            ("count", Val::Int(2)),
            ("$captured", Val::Int(8)),
            ("lazyCount$delegate", Val::Obj(computed)),
            ("pending$delegate", Val::Obj(pending)),
            ("this$0", Val::Obj(outer)),
        ],
    );
    let file =
        heap.class("Lcom/x/MainKt;", object, &[("VERSION", "I", true), ("config$delegate", "Lkotlin/Lazy;", true)]);
    heap.set_static(file, "VERSION", Val::Int(12));
    heap.set_static(file, "config$delegate", Val::Obj(computed));
    let locals = vec![
        local("count", "I", Val::Int(99)),
        local("late$delegate", "Lkotlin/Lazy;", Val::Obj(pending)),
        local("done$delegate", "Lkotlin/Lazy;", Val::Obj(constant)),
        local("holder", "Lkotlin/Lazy;", Val::Obj(computed)),
        local("waiting", "Lkotlin/Lazy;", Val::Obj(pending)),
    ];
    heap.frames = vec![Frame { class: file, this: Val::Obj(this), locals }];
    let fake = Fake::start(heap).await;
    check(
        &fake,
        &[
            ("count", "99: Int"),
            ("this.count", "2: Int"),
            ("inherited", "1: Int"),
            ("captured", "8: Int"),
            ("title", "3: Int"),
            ("lazyCount", "7: Int"),
            ("this.lazyCount", "7: Int"),
            ("pending", "! Lazy value not initialized yet"),
            ("VERSION", "12: Int"),
            ("config", "7: Int"),
            ("late", "! Lazy value not initialized yet"),
            ("done", "40: Int"),
            ("holder.value", "7: Int"),
            ("holder", "7: kotlin.SynchronizedLazyImpl"),
            ("holder.isInitialized()", "true: Boolean"),
            ("waiting.isInitialized()", "false: Boolean"),
            ("waiting", "Lazy value not initialized yet.: kotlin.SynchronizedLazyImpl"),
            ("this.missing", "! `Inner` has no field `missing`"),
            ("missing", "! unresolved reference `missing`"),
            ("this.run { count }", "99: Int"),
            ("this is Inner", "true: Boolean"),
            ("this is com.x.Base", "true: Boolean"),
            ("this is Outer", "false: Boolean"),
            ("this == this", "true: Boolean"),
            ("this.toString()", "! would run code in the VM"),
        ],
    )
    .await;
    assert!(eval_at(&fake, 0, "this").await.starts_with("Inner@"));
}

#[tokio::test]
async fn results_lazies_and_value_classes() {
    let mut heap = Heap::new();
    let h = &mut heap;
    let (seven, text) = (h.integer(7), h.string("out of stock"));
    let exception = instance(h, "Ljava/lang/IllegalStateException;", &[("detailMessage", Val::Obj(text))]);
    let bare = instance(h, "Ljava/lang/StackOverflowError;", &[("detailMessage", Val::Null)]);
    let failure = instance(h, "Lkotlin/Result$Failure;", &[("exception", Val::Obj(exception))]);
    let boxed_failure = instance(h, "Lkotlin/Result;", &[("value", Val::Obj(failure))]);
    let boxed_success = instance(h, "Lkotlin/Result;", &[("value", Val::Obj(seven))]);
    let cents = h.class("Lcom/x/Cents;", h.object_class, &[("ZERO", "I", true), ("amount", "I", false)]);
    h.method(cents, "toString");
    h.method(cents, "box-impl");
    let cents = h.object(cents, &[("amount", Val::Int(250))]);
    let plain = h.class("Lcom/x/Plain;", h.object_class, &[("amount", "I", false)]);
    h.method(plain, "toString");
    let plain = h.object(plain, &[("amount", Val::Int(1))]);
    let uninitialized = instance(h, "Lkotlin/UNINITIALIZED_VALUE;", &[]);
    let pending = instance(h, "Lkotlin/UnsafeLazyImpl;", &[("_value", Val::Obj(uninitialized))]);
    let constant = instance(h, "Lkotlin/InitializedLazyImpl;", &[("value", Val::Obj(text))]);
    let locals = [
        ("failed", failure),
        ("boxedFailure", boxed_failure),
        ("boxedSuccess", boxed_success),
        ("cents", cents),
        ("plain", plain),
        ("exception", exception),
        ("bare", bare),
        ("total$delegate", pending),
        ("name$delegate", constant),
    ];
    let mut locals: Vec<_> = locals.iter().map(|(n, id)| local(n, "Ljava/lang/Object;", Val::Obj(*id))).collect();
    locals.push(local("five", "I", Val::Int(5)));
    stop(h, Val::Null, locals);
    let fake = Fake::start(heap).await;
    let out_of_stock = "java.lang.IllegalStateException: out of stock";
    check(
        &fake,
        &[
            ("failed", &format!("Failure({out_of_stock}): kotlin.Result$Failure")),
            ("failed.isFailure", "true: Boolean"),
            ("failed.isSuccess", "false: Boolean"),
            ("failed.getOrNull()", "null: Nothing?"),
            ("failed.getOrDefault(5)", "5: Int"),
            ("failed.getOrThrow()", &format!("! {out_of_stock}")),
            ("failed.exceptionOrNull()", &format!("{out_of_stock}: java.lang.IllegalStateException")),
            ("boxedFailure", &format!("Failure({out_of_stock}): kotlin.Result")),
            ("boxedFailure.isFailure", "true: Boolean"),
            ("boxedFailure.getOrDefault(5)", "5: Int"),
            ("boxedFailure.getOrThrow()", &format!("! {out_of_stock}")),
            ("boxedSuccess", "Success(7): kotlin.Result"),
            ("boxedSuccess.isSuccess", "true: Boolean"),
            ("boxedSuccess.isFailure", "false: Boolean"),
            ("boxedSuccess.getOrNull()", "7: Int"),
            ("boxedSuccess.getOrDefault(5)", "7: Int"),
            ("boxedSuccess.getOrThrow()", "7: Int"),
            ("boxedSuccess.exceptionOrNull()", "null: Nothing?"),
            // A Result that is a local is not boxed: its value stands there itself.
            ("five.isSuccess", "true: Boolean"),
            ("five.getOrNull()", "5: Int"),
            ("five.getOrThrow()", "5: Int"),
            ("cents.getOrThrow()", "Cents(amount=250): com.x.Cents"),
            ("cents.exceptionOrNull()", "null: Nothing?"),
            ("boxedSuccess.value", "7: Int"),
            ("cents", "Cents(amount=250): com.x.Cents"),
            ("\"$cents\"", "\"Cents(amount=250)\": String"),
            ("listOf(cents, cents)", "[Cents(amount=250), Cents(amount=250)]: List"),
            ("exception", &format!("{out_of_stock}: java.lang.IllegalStateException")),
            ("bare", "java.lang.StackOverflowError: java.lang.StackOverflowError"),
            ("exception.message", "! getters are not called"),
        ],
    )
    .await;
    assert!(eval_at(&fake, 0, "plain").await.starts_with("Plain@"));

    let shown = fake.inspector.kotlin_locals_display(THREAD, 0).await.unwrap();
    let shown: Vec<_> = shown.iter().map(|(name, e)| (name.as_str(), e.value.as_str(), e.type_name.as_str())).collect();
    let failure = format!("Failure({out_of_stock})");
    assert_eq!(
        shown,
        [
            ("failed", failure.as_str(), "Failure"),
            ("boxedFailure", failure.as_str(), "Result"),
            ("boxedSuccess", "Success(7)", "Result"),
            ("cents", "Cents(amount=250)", "Cents"),
            ("total$delegate", "Lazy value not initialized yet.", "Lazy"),
            ("name$delegate", "\"out of stock\"", "Lazy"),
        ]
    );
    let one = fake.inspector.kotlin_local_display(THREAD, 0, "cents").await.unwrap().unwrap();
    assert_eq!(one.value, "Cents(amount=250)");
    assert_eq!(fake.inspector.kotlin_local_display(THREAD, 0, "five").await.unwrap(), None);
}

/// Nothing an expression does may run code in the VM or change it.
#[tokio::test]
async fn an_evaluation_only_reads() {
    let mut heap = Heap::new();
    let items = integers(&mut heap, &[1, 2]);
    let list = array_list(&mut heap, &items);
    stop(&mut heap, Val::Null, vec![local("items", "Ljava/util/List;", Val::Obj(list))]);
    let fake = Fake::start(heap).await;
    assert_eq!(eval_at(&fake, 0, "items.map { it + 1 }.sum()").await, "5: Int");
    const READS: &[(u8, u8)] =
        &[(1, 9), (1, 14), (2, 1), (2, 4), (3, 1), (6, 2), (9, 1), (9, 2), (11, 6), (13, 1), (13, 2), (16, 1), (16, 3)];
    let other: Vec<_> = fake.commands().into_iter().filter(|c| !READS.contains(c)).collect();
    assert_eq!(other, [], "commands that are no reads");
}
