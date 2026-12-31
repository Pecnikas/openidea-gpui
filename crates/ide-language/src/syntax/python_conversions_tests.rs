//! The cases of the web version's `semantic/python/*.test.ts` for [`super::python_conversions`]. `¦` is the caret.
//! Its parser cannot read the quotes of a string inside the fields of that string, nor `match` before a bracket or a
//! sign; those cases have the result here instead of none.

use super::python_conversions::PythonFile;
use crate::{Intention, IntentionStyle, LanguageId, Syntax};

fn found(marked: &str, titles: &[&str], python: &PythonFile) -> (String, Option<Intention>) {
    thread_local!(static SYNTAX: Syntax = Syntax::new());
    let at = marked.find('¦').expect("a caret");
    let text = marked.replacen('¦', "", 1);
    let unit = if text.contains("\n\t") { "\t" } else { "    " };
    let style = IntentionStyle { unit: unit.into(), python: python.clone(), ..Default::default() };
    let found = SYNTAX.with(|s| s.intentions(&LanguageId::new("python"), &text, at..at, &style));
    let found = found.into_iter().find(|i| titles.iter().any(|title| i.title.starts_with(title)));
    (text, found)
}

fn converted(marked: &str, titles: &[&str], python: &PythonFile) -> Option<String> {
    let (mut text, found) = found(marked, titles, python);
    let found = found?;
    if let Some(copied) = found.copy {
        return Some(copied);
    }
    for (range, insert) in found.edits.iter().rev() {
        text.replace_range(range.clone(), insert);
    }
    assert!(text.is_char_boundary(found.select.start) && found.select.start <= text.len());
    Some(text)
}

fn check(titles: &[&str], python: &PythonFile, cases: &[(&str, Option<&str>)]) {
    let wrong: Vec<String> = cases
        .iter()
        .filter_map(|(marked, expected)| {
            let actual = converted(marked, titles, python);
            (actual.as_deref() != *expected)
                .then(|| format!("{marked:?}\n  expected {expected:?}\n  actual   {actual:?}"))
        })
        .collect();
    assert!(wrong.is_empty(), "{} of {} cases:\n{}", wrong.len(), cases.len(), wrong.join("\n"));
}

fn supporting(minor: u32) -> PythonFile {
    PythonFile { minor, ..Default::default() }
}

fn module(name: &str, is_package: bool) -> PythonFile {
    PythonFile { module: Some(name.into()), is_package, ..Default::default() }
}

#[test]
fn a_comparison_is_negated() {
    check(
        &["Negate '"],
        &PythonFile::default(),
        &[
            ("a ¦< b", Some("not a >= b")),
            ("a ¦> b", Some("not a <= b")),
            ("a ¦<= b", Some("not a > b")),
            ("a ¦>= b", Some("not a < b")),
            ("a ¦== b", Some("not a != b")),
            ("a ¦!= b", Some("not a == b")),
            ("a ¦<> b", Some("not a == b")),
            ("if x and len(a) ¦< 3 or y: pass", Some("if x and not len(a) >= 3 or y: pass")),
            ("x = await a | 1 ¦== b if c else d", Some("x = not await a | 1 != b if c else d")),
            ("f(key=a ¦< b, *c)", Some("f(key=not a >= b, *c)")),
            ("(a ¦< b) == c", Some("(not a >= b) == c")),
            ("f(a ¦< b) == c", Some("f(not a >= b) == c")),
            ("x = lambda:a ¦< b", Some("x = lambda:not a >= b")),
            ("f'{a ¦!= b!r:>5}'", Some("f'{not a == b!r:>5}'")),
            ("f'{ {1} ¦< a}'", Some("f'{ not {1} >= a}'")),
            ("if(a)¦<b: pass", Some("if not (a)>=b: pass")),
            ("if a < b¦: pass", Some("if not a >= b: pass")),
            ("if not a ¦< b: pass", Some("if a >= b: pass")),
            ("if not (a ¦< b): pass", Some("if a >= b: pass")),
            ("if not(( a ¦< b )): pass", Some("if a >= b: pass")),
            ("if not a ¦< b and c or d: pass", Some("if a >= b and c or d: pass")),
            ("if x and not (a ¦< b) and c: pass", Some("if x and a >= b and c: pass")),
            ("x = not not a ¦< b", Some("x = not a >= b")),
            ("x = (not (a ¦< b)) == c", Some("x = (a >= b) == c")),
            ("x = not (a ¦< b)if c else d", Some("x = a >= b if c else d")),
            ("x = not (a ¦< f(b))if c else d", Some("x = a >= f(b)if c else d")),
            ("f'{not {1} ¦< a}'", Some("f'{ {1} >= a}'")),
            ("f'{not ({1} ¦< a)}'", Some("f'{ {1} >= a}'")),
            ("not (a ¦< b) == c", Some("not (not a >= b) == c")),
            ("not (a ¦< b) in c", Some("not (not a >= b) in c")),
            ("not (a ¦< b).x", Some("not (not a >= b).x")),
            ("not f(a ¦< b)", Some("not f(not a >= b)")),
            ("not (a ¦< b and c)", Some("not (not a >= b and c)")),
            ("not c and a ¦< b", Some("not c and not a >= b")),
            ("not (c and a ¦< b)", Some("not (c and not a >= b)")),
            ("x = (\n    a  # one\n    ¦< b  # two\n)", Some("x = (\n    not a  # one\n    >= b  # two\n)")),
            ("x = not (\n    a  # one\n    ¦< b\n)", Some("x = (\n    a  # one\n    >= b\n)")),
            ("x = not \\\n    a ¦< b", Some("x = \\\n    a >= b")),
            ("a ¦< b < c", None),
            ("a < b ¦< c", None),
            ("a ¦== b is c", None),
            ("not a < b ¦< c", None),
            ("a ¦is b", None),
            ("a ¦not in b", None),
            ("a ¦+ b", None),
            ("x ¦= a < b", None),
            ("a ¦< ", None),
            ("not (a ¦< b", None),
            ("match (a) ¦< b:\n    case True: pass", Some("match not (a) >= b:\n    case True: pass")),
            ("match -a ¦< b:\n    case True: pass", Some("match not -a >= b:\n    case True: pass")),
            ("not ((a ¦< b)", None),
            ("a ¦<¦ b", None),
            ("f'{a ¦< b=}'", None),
            ("s = 'a ¦< b'", None),
            ("# a ¦< b", None),
            ("x = a ¦< b", Some("x = not a >= b")),
            ("x: bool = a ¦< b", Some("x: bool = not a >= b")),
            ("x = a ¦< b, c", Some("x = not a >= b, c")),
            ("x = y, a ¦< b, c", Some("x = y, not a >= b, c")),
        ],
    );
}

#[test]
fn an_explicit_iteration_becomes_yield_from() {
    check(
        &["Transform explicit iterations"],
        &PythonFile::default(),
        &[
            ("for x in items:\n    yield ¦x\n", Some("yield from items\n")),
            ("for x in items: yield ¦x\n", Some("yield from items\n")),
            ("for x in items:\n    yield x¦", Some("yield from items")),
            ("for x in items:\n    yield ¦x\npass\n", Some("yield from items\npass\n")),
            (
                "def f():\n    for x in items:\n        yield ¦x\n    return 1\n",
                Some("def f():\n    yield from items\n    return 1\n"),
            ),
            ("for x in items:\n\n    yield ¦x\n", Some("yield from items\n")),
            ("for x in items:\n¦\n    yield x\n", Some("yield from items\n")),
            ("¦for x in items:\n    yield x\n", Some("yield from items\n")),
            ("for ¦x in items:\n    yield x\n", Some("yield from items\n")),
            ("for x ¦in items:\n    yield x\n", Some("yield from items\n")),
            ("for x in ¦items:\n    yield x\n", Some("yield from items\n")),
            ("for x in items¦:\n    yield x\n", Some("yield from items\n")),
            ("for x in items:¦\n    yield x\n", Some("yield from items\n")),
            ("for x in items:\n    ¦yield x\n", Some("yield from items\n")),
            ("for x in items:\n    yield x¦\n", Some("yield from items\n")),
            ("def f():\n    ¦for x in items:\n        yield x\n", Some("def f():\n    yield from items\n")),
            ("for x in get_items():\n    yield ¦x\n", Some("yield from get_items()\n")),
            ("for x in get_¦items():\n    yield x\n", Some("yield from get_items()\n")),
            ("for x in self.items:\n    yield ¦x\n", Some("yield from self.items\n")),
            ("for x in (a, b):\n    yield ¦x\n", Some("yield from (a, b)\n")),
            ("for x in a, b:\n    yield ¦x\n", Some("yield from (a, b)\n")),
            ("for x in [a for a in b]:\n    yield ¦x\n", Some("yield from [a for a in b]\n")),
            ("for x in (\n    items\n):\n    yield ¦x\n", Some("yield from (\n    items\n)\n")),
            ("for x in  items :\n    yield ¦x\n", Some("yield from items\n")),
            ("for x in items:\n    yield ¦y\n", None),
            ("for a, b in items:\n    yield ¦a\n", None),
            ("for (a, b) in items:\n    yield ¦a\n", None),
            ("for (a) in items:\n    yield ¦a\n", None),
            ("for *a, b in items:\n    yield ¦a\n", None),
            ("for x in items:\n    yield ¦from x\n", None),
            ("for x in items:\n    yield from ¦x\n", None),
            ("for x in items:\n    yield ¦f(x)\n", None),
            ("for x in items:\n    yield ¦x.y\n", None),
            ("for x in items:\n    yield ¦(x)\n", None),
            ("for x in items:\n    yield ¦((x))\n", None),
            ("for x in items:\n    yield ¦x[0]\n", None),
            ("for x in items:\n    yield ¦x, y\n", None),
            ("for x in items:\n    yield ¦x,\n", None),
            ("for x in items:\n    yield ¦-x\n", None),
            ("for x in items:\n    yield¦\n", None),
            ("for x in items:\n    yield ¦x\n    pass\n", None),
            ("for x in items:\n    pass\n    yield ¦x\n", None),
            ("for x in items:\n    yield ¦x; pass\n", None),
            ("for x in items:\n    yield x; ¦pass\n", None),
            ("for x in items:\n    yield ¦x\nelse:\n    pass\n", None),
            ("for x in items:\n    yield ¦x\nelse:\n    yield x\n", None),
            ("for x in items:\n    yield x\nelse¦:\n    pass\n", None),
            ("for x in items:\n    yield ¦x  # hi\n", None),
            ("for x in items:  # hi\n    yield ¦x\n", None),
            ("for x in items:\n    # hi\n    yield ¦x\n", None),
            ("for x in (\n    items  # hi\n):\n    yield ¦x\n", None),
            ("for x in items \\\n    :  # hi\n    yield ¦x\n", None),
            ("async for x in items:\n    yield ¦x\n", None),
            ("¦async for x in items:\n    yield x\n", None),
            ("for x in items:\n    if a:\n        yield ¦x\n", None),
            ("for x in items:\n    yield x\n    yield ¦x\n", None),
            ("for x in items:\n    yield ¦x\n    x(\n", None),
            ("async def f():\n    for x in items:\n        yield ¦x\n", None),
            (
                "async def f():\n    def g():\n        for x in items:\n            yield ¦x\n",
                Some("async def f():\n    def g():\n        yield from items\n"),
            ),
            ("for x in items:\n    for y in x:\n        yield ¦y\n", Some("for x in items:\n    yield from x\n")),
            ("for x in items:\n    ¦for y in x:\n        yield y\n", Some("for x in items:\n    yield from x\n")),
            ("¦for x in items:\n    for y in x:\n        yield y\n", None),
            ("for x in items:\n    for y in x:\n        pass\n    yield ¦x\n", None),
            ("# keep\nfor x in items:\n    yield ¦x\n", Some("# keep\nyield from items\n")),
            ("for x in items:\n    yield ¦x\n# after\npass\n", Some("yield from items\n# after\npass\n")),
        ],
    );
}

#[test]
fn a_triple_quoted_string_becomes_single_quoted() {
    check(
        &["Convert triple-quoted"],
        &PythonFile::default(),
        &[
            ("x = '''abc¦'''\n", Some("x = 'abc'\n")),
            ("x = \"\"\"abc¦\"\"\"\n", Some("x = \"abc\"\n")),
            ("x = r\"\"\"abc¦\"\"\"\n", Some("x = r\"abc\"\n")),
            ("x = b'''abc¦'''\n", Some("x = b'abc'\n")),
            ("x = F\"\"\"abc¦\"\"\"\n", Some("x = F\"abc\"\n")),
            ("x = '''it's¦'''\n", Some("x = 'it\\'s'\n")),
            ("x = '''it\\'s¦'''\n", Some("x = 'it\\'s'\n")),
            ("x = \"\"\"say \"hi\" ok¦\"\"\"\n", Some("x = \"say \\\"hi\\\" ok\"\n")),
            ("x = \"\"\"say \\\"hi\\\" ok¦\"\"\"\n", Some("x = \"say \\\"hi\\\" ok\"\n")),
            ("x = \"\"\"it's¦\"\"\"\n", Some("x = \"it's\"\n")),
            ("x = \"\"\"a\nb¦\"\"\"\n", Some("x = (\"a\\n\"\n\"b\")\n")),
            ("x = \"\"\"a\nb\n¦\"\"\"\n", Some("x = (\"a\\n\"\n\"b\\n\")\n")),
            ("x = \"\"\"a\n¦\"\"\"\n", Some("x = \"a\\n\"\n")),
            ("x = '''a\nb¦'''\n", Some("x = ('a\\n'\n'b')\n")),
            ("x = \"\"\"\"\"\"¦\n", Some("x = \"\"\n")),
            ("x = r\"\"\"a'b\\\"c¦\"\"\"\n", Some("x = r\"a'b\\\"c\"\n")),
            ("x = r\"\"\"a\\\"b'c¦\"\"\"\n", Some("x = r\"a\\\"b'c\"\n")),
            ("x = r\"\"\"a\\\\¦\"\"\"\n", Some("x = r\"a\\\\\"\n")),
            ("x = r\"\"\"a\\\"\nb¦\"\"\"\n", Some("x = (r\"a\\\"\" \"\\n\"\nr\"b\")\n")),
            ("x = r\"\"\"a\\\nb¦\"\"\"\n", None),
            ("x = \"\"\"a\\\nb¦\"\"\"\n", Some("x = (\"a\"\n\"b\")\n")),
            ("x = '''a\\\nb¦'''\n", Some("x = ('a'\n'b')\n")),
            ("x = \"\"\"a\\\\\nb¦\"\"\"\n", Some("x = (\"a\\\\\\n\"\n\"b\")\n")),
            ("x = f\"\"\"a\\\n{x}b¦\"\"\"\n", Some("x = (f\"a\"\nf\"{x}b\")\n")),
            ("x = r\"\"\"a'b\"c\\d¦\"\"\"\n", Some("x = r\"a'b\" r'\"c\\d'\n")),
            ("x = r'''a'b\"c\\d¦'''\n", Some("x = r\"a'b\" r'\"c\\d'\n")),
            ("x = r\"\"\"a\"b'c¦\"\"\"\n", Some("x = r'a\"b' r\"'c\"\n")),
            ("x = r\"\"\"a\\b¦\"\"\"\n", Some("x = r\"a\\b\"\n")),
            ("x = r\"\"\"a\nb¦\"\"\"\n", Some("x = (r\"a\" \"\\n\"\nr\"b\")\n")),
            ("x = r\"\"\"a\n¦\"\"\"\n", Some("x = r\"a\" \"\\n\"\n")),
            ("x = r\"\"\"a'b\nc\"d¦\"\"\"\n", Some("x = (r\"a'b\" \"\\n\"\nr'c\"d')\n")),
            ("x = br\"\"\"a\nb¦\"\"\"\n", Some("x = (br\"a\" b\"\\n\"\nbr\"b\")\n")),
            ("x = rb\"\"\"a\nb¦\"\"\"\n", Some("x = (rb\"a\" b\"\\n\"\nrb\"b\")\n")),
            ("x = rf\"\"\"a\nb¦\"\"\"\n", Some("x = (rf\"a\" f\"\\n\"\nrf\"b\")\n")),
            ("x = b\"\"\"a\nb¦\"\"\"\n", Some("x = (b\"a\\n\"\nb\"b\")\n")),
            ("x = '''a¦''' 'b'\n", Some("x = ('a'\n'b')\n")),
            ("x = '''a¦''' \"b\"\n", Some("x = ('a'\n\"b\")\n")),
            ("x = '''a''' '''b¦'''\n", Some("x = ('a'\n'b')\n")),
            ("x = '''a\nb¦''' 'c'\n", Some("x = ('a\\n'\n'b'\n'c')\n")),
            ("x = ('''a¦''' # keep\n '''b''')\n", None),
            ("x = ('''a''' # keep\n '''b¦''')\n", None),
            ("x = '''a''' 'b¦'\n", None),
            ("x = '''a''' ¦'b'\n", None),
            ("x = '''a\nb''' 'c¦'\n", None),
            ("\"\"\"mod¦ule\"\"\"\nx = 1\n", None),
            ("'''mod¦ule'''\nx = 1\n", None),
            ("class C:\n    \"\"\"cl¦ass\"\"\"\n", None),
            ("def f():\n    \"\"\"fu¦nc\"\"\"\n", None),
            ("async def f():\n    \"\"\"fu¦nc\"\"\"\n", None),
            ("def f():\n    (\"\"\"fu¦nc\"\"\")\n", None),
            ("def f():\n    x = \"\"\"a¦b\"\"\"\n", Some("def f():\n    x = \"ab\"\n")),
            ("def f():\n    x = 1\n    \"\"\"a¦b\"\"\"\n", Some("def f():\n    x = 1\n    \"ab\"\n")),
            ("def f():\n    b\"\"\"by¦tes\"\"\"\n", Some("def f():\n    b\"bytes\"\n")),
            ("def f():\n    f\"\"\"{x}¦\"\"\"\n", Some("def f():\n    f\"{x}\"\n")),
            ("x = (\"\"\"a\nb¦\"\"\")\n", Some("x = (\"a\\n\"\n\"b\")\n")),
            ("x = (  # c\n \"\"\"a\nb¦\"\"\")\n", Some("x = (  # c\n \"a\\n\"\n\"b\")\n")),
            ("x = (\"\"\"a\nb¦\"\"\",)\n", Some("x = (\"a\\n\"\n\"b\",)\n")),
            ("x = (1, \"\"\"a\nb¦\"\"\")\n", Some("x = (1, \"a\\n\"\n\"b\")\n")),
            ("f(\"\"\"a\nb¦\"\"\")\n", Some("f(\"a\\n\"\n\"b\")\n")),
            ("f(  # c\n \"\"\"a\nb¦\"\"\")\n", Some("f(  # c\n \"a\\n\"\n\"b\")\n")),
            ("f(2, \"\"\"a\nb¦\"\"\")\n", Some("f(2, (\"a\\n\"\n\"b\"))\n")),
            ("x = (\"\"\"a\nb¦\"\"\" + \"c\")\n", Some("x = ((\"a\\n\"\n\"b\") + \"c\")\n")),
            ("x = (\"\"\"a¦b\"\"\")\n", Some("x = (\"ab\")\n")),
            ("x = f\"\"\"a{x}b¦\"\"\"\n", Some("x = f\"a{x}b\"\n")),
            ("x = f\"\"\"say \"hi\" {x}¦\"\"\"\n", Some("x = f\"say \\\"hi\\\" {x}\"\n")),
            ("x = f\"\"\"a{x}\nb¦\"\"\"\n", Some("x = (f\"a{x}\\n\"\nf\"b\")\n")),
            ("x = f\"\"\"a\n{x}b¦\"\"\"\n", Some("x = (f\"a\\n\"\nf\"{x}b\")\n")),
            ("x = f\"\"\"a{{b}}\n{x}¦\"\"\"\n", Some("x = (f\"a{{b}}\\n\"\nf\"{x}\")\n")),
            ("x = f\"\"\"{x:{w}}¦\"\"\"\n", Some("x = f\"{x:{w}}\"\n")),
            ("x = f\"\"\"{d['k']}¦\"\"\"\n", Some("x = f\"{d['k']}\"\n")),
            ("x = f\"\"\"{d[\"k\"]}¦\"\"\"\n", None),
            ("x = f\"\"\"{d[\"¦k\"]}\"\"\"\n", None),
            ("x = f'''{d['k']}¦'''\n", None),
            ("x = f\"\"\"{a\nb}¦\"\"\"\n", None),
            ("x = rf\"\"\"a¦\"\"\"\n", Some("x = rf\"a\"\n")),
            ("x = rf\"\"\"a{x}¦\"\"\"\n", None),
            ("x = rf\"\"\"{d['k']}¦\"\"\"\n", None),
            ("x = t\"\"\"abc¦\"\"\"\n", None),
            ("x = t'''abc¦'''\n", None),
            ("x = rt\"\"\"abc¦\"\"\"\n", None),
            ("x = tr\"\"\"abc¦\"\"\"\n", None),
            ("x = t'''a¦''' 'b'\n", None),
            ("x = (t\"\"\"abc¦\"\"\")\n", None),
            ("x = \"\"\"abc¦\n", None),
            ("x = \"\"\"abc¦\"\"\n", None),
            ("x = '''abc¦\n", None),
            ("x = r\"\"\"abc¦\n", None),
            ("x = ¦1\n", None),
        ],
    );
}

#[test]
fn a_list_comprehension_becomes_a_loop() {
    check(
        &["Convert list comprehension to for loop"],
        &PythonFile::default(),
        &[
            (
                "result = [x * 2 for x in ¦items if x > 0]\n",
                Some("result = []\nfor x in items:\n    if x > 0:\n        result.append(x * 2)\n"),
            ),
            (
                "result = [x * 2 ¦for x in items if x > 0]\n",
                Some("result = []\nfor x in items:\n    if x > 0:\n        result.append(x * 2)\n"),
            ),
            (
                "result = [x * 2 for x in items if x > 0¦]\n",
                Some("result = []\nfor x in items:\n    if x > 0:\n        result.append(x * 2)\n"),
            ),
            (
                "result = [x * 2 for x in items if x > 0]¦\n",
                Some("result = []\nfor x in items:\n    if x > 0:\n        result.append(x * 2)\n"),
            ),
            (
                "pairs = [(x, y) for x in ¦xs for y in ys]\n",
                Some("pairs = []\nfor x in xs:\n    for y in ys:\n        pairs.append((x, y))\n"),
            ),
            (
                "result = [x for x in ¦items if x > 0 if x < 10]\n",
                Some("result = []\nfor x in items:\n    if x > 0:\n        if x < 10:\n            result.append(x)\n"),
            ),
            (
                "result = [x + y for x in ¦a if x for y in b if y]\n",
                Some(
                    "result = []\nfor x in a:\n    if x:\n        for y in b:\n            if y:\n                result.append(x + y)\n",
                ),
            ),
            (
                "def f(items):\n    result = [x * 2 for x in ¦items if x > 0]\n    return result\n",
                Some(
                    "def f(items):\n    result = []\n    for x in items:\n        if x > 0:\n            result.append(x * 2)\n    return result\n",
                ),
            ),
            (
                "result = [x  *  2 for x in  ¦data[ 0 ] if x  >  0]\n",
                Some("result = []\nfor x in data[ 0 ]:\n    if x  >  0:\n        result.append(x  *  2)\n"),
            ),
            (
                "result = [k for k, v in ¦pairs if v > 0]\n",
                Some("result = []\nfor k, v in pairs:\n    if v > 0:\n        result.append(k)\n"),
            ),
            (
                "self.items = [x for x in ¦items]\n",
                Some("self.items = []\nfor x in items:\n    self.items.append(x)\n"),
            ),
            (
                "result = [\n    x * 2\n    for x in ¦items\n    if x > 0\n]\n",
                Some("result = []\nfor x in items:\n    if x > 0:\n        result.append(x * 2)\n"),
            ),
            (
                "result = [x for x in ¦items]  # note\n",
                Some("result = []  # note\nfor x in items:\n    result.append(x)\n"),
            ),
            (
                "def f():\n    result = [x for x in ¦items]  # why\n    return result\n",
                Some(
                    "def f():\n    result = []  # why\n    for x in items:\n        result.append(x)\n    return result\n",
                ),
            ),
            (
                "result = [\n    x\n    for x in ¦items\n]  # note\n",
                Some("result = []  # note\nfor x in items:\n    result.append(x)\n"),
            ),
            (
                "result = [[y for y in ¦row] for row in grid]\n",
                Some("result = []\nfor row in grid:\n    result.append([y for y in row])\n"),
            ),
            ("result = {y for y in [x ¦for x in items]}\n", None),
            ("items = [x * 2 for x in ¦items]\n", None),
            ("self.items = [x for x in ¦self.items if x]\n", None),
            ("x = [x for x in ¦items]\n", None),
            (
                "result = [\n    x\n    for x in ¦items\n    if x > 0\n    and x < 9\n]\n",
                Some("result = []\nfor x in items:\n    if (x > 0\n    and x < 9):\n        result.append(x)\n"),
            ),
            ("result = {x ¦for x in items}\n", None),
            ("result = {x: x ¦for x in items}\n", None),
            ("result = (x ¦for x in items)\n", None),
            ("a, b = [x ¦for x in items]\n", None),
            ("(a, b) = [x ¦for x in items]\n", None),
            ("[a, b] = [x ¦for x in items]\n", None),
            ("*a, b = [x ¦for x in items]\n", None),
            ("a = b = [x ¦for x in items]\n", None),
            ("a = [x ¦for x in items] = c\n", None),
            ("a: list[int] = [x ¦for x in items]\n", None),
            ("result = 1 + [x ¦for x in items]\n", None),
            ("result = [x ¦for x in items] + [1]\n", None),
            ("result = f([x ¦for x in items])\n", None),
            ("result = ([x ¦for x in items])\n", None),
            ("result = [x ¦for x in items] if c else []\n", None),
            ("[x ¦for x in items]\n", None),
            ("result = [x ¦async for x in items]\n", None),
            ("async def f():\n    result = [x ¦async for x in items]\n", None),
            ("result = [x\n    ¦for x in items  # why\n]\n", None),
            ("result = [\n    x  # why\n    for x in ¦items\n]\n", None),
            ("if c: result = [x ¦for x in items]\n", None),
            ("y = 1; result = [x ¦for x in items]\n", None),
            ("result = [x ¦for x in items]; y = 1\n", None),
            ("if c: \\\n    result = [x ¦for x in items]\n", None),
            ("y = 1; \\\nresult = [x ¦for x in items]\n", None),
            ("result = [x ¦for x in]\n", None),
            ("result = [x ¦for x in items\n", None),
            ("result = [x ¦for x in items if]\n", None),
            ("¦result = [x for x in items]\n", None),
            ("result ¦= [x for x in items]\n", None),
            ("result = [x for x in items]\n¦next = 1\n", None),
            ("result = [x for x in items]  ¦# note\n", None),
        ],
    );
}

#[test]
fn a_string_is_copied_with_its_escapes_decoded() {
    check(
        &["Copy string literal content"],
        &PythonFile::default(),
        &[
            (r#"x = "a¦\tb\u0041\x42\101\n""#, Some("a\tbABA\n")),
            (r#"x = "\u00e9\U0001F600¦""#, Some("é😀")),
            (r#"x = "\a\b\f\v\r\t\\\'\"¦""#, Some("\x07\x08\x0c\x0b\r\t\\'\"")),
            (
                r#"x = "\q\8\x4\u12\U00110000\N{GREEK SMALL LETTER ALPHA}¦""#,
                Some(r"\q\8\x4\u12\U00110000\N{GREEK SMALL LETTER ALPHA}"),
            ),
            ("x = \"line \\\n¦continued\"", Some("line continued")),
            (r"x = r'C:\d¦ir\n'", Some(r"C:\dir\n")),
            (r#"x = R"\u0041¦""#, Some(r"\u0041")),
            ("x = '''multi\n¦line\\tend'''", Some("multi\nline\tend")),
            ("x = '''¦'''", Some("")),
            (r#"x = """¦""""#, Some("")),
            (r#"x = b"\x41\101\u1234\n¦""#, Some("AA\\u1234\n")),
            (r#"x = b"\N{GREEK}¦""#, Some(r"\N{GREEK}")),
            (r#"x = "a¦" "b\n" f"{c}""#, Some("ab\n?")),
            ("x = (\"a¦\"\n     \"b\")", Some("ab")),
            ("x = \"a¦\" \\\n    \"b\"", Some("ab")),
            (r#"x = "a" ¦ "b""#, Some("ab")),
            (r#"x = f"pre¦ {b} post""#, Some("pre ? post")),
            (r#"x = f"{a¦}{b}""#, Some("??")),
            (r#"x = f"{a:{w}.2f}¦""#, Some("?")),
            (r#"x = f"{a!r:>10¦}""#, Some("?")),
            (r#"x = f"text {a}¦ more {b} end""#, Some("text ? more ? end")),
            (r#"x = f"{d["¦k"]} {y}""#, Some("k")),
            (r#"x = f"{d["k"]}¦ {y}""#, Some("? ?")),
            (r#"x = f"{{a}} {b!r:>10} c¦""#, Some("{a} ? c")),
            (r#"x = f"{{{a}}}¦""#, Some("{?}")),
            (r#"x = f"{{}}¦""#, Some("{}")),
            (r#"x = f"\x7b {a} \x7d¦""#, Some("{ ? }")),
            (r#"x = rf"\d{a}¦\n""#, Some(r"\d?\n")),
            (r#"x = rf"C:\{folder}¦\file.txt""#, Some(r"C:\?\file.txt")),
            (r#"x = rf"\{{2¦}}""#, Some(r"\{2}")),
            (r#"x = rf"\{¦{""#, Some(r"\{")),
            (r#"x = f"\¦{{a}}""#, Some(r"\{a}")),
            (r#"x = f"\¦}}""#, Some(r"\}")),
            ("x = '¦'", Some("")),
            (r#"x = f"¦""#, Some("")),
            (r#"x = "wor¦d""#, Some("word")),
            (r#"x = "word¦""#, Some("word")),
            (r#"x = "word"¦"#, None),
            (r#"x = ¦"word""#, None),
            (r#"x = "a"¦"#, None),
            (r#"x = ¦"a""#, None),
            ("x = ¦1\n", None),
            ("# 'co¦mment'\n", None),
            (r#"x = "a" + ¦"b""#, None),
            (r#"x = t"te¦xt""#, None),
            (r"x = rt'\d{y}¦'", None),
            (r#"x = t"{a}¦""#, None),
            (r#"x = "a" t"b¦""#, None),
            (r#"x = "unterminated¦"#, None),
            (r#"x = r"abc\¦""#, None),
            (r#"x = f"{a¦""#, None),
            (r#"x = f"{a b}¦""#, None),
            (r#"x = f"{a + }¦""#, None),
            (r#"x = f"{a[b}¦""#, None),
            (r#"x = f"a}b¦""#, None),
            (r#"x = f"}¦""#, None),
        ],
    );
}

#[test]
fn a_type_comment_becomes_an_annotation() {
    check(
        &["Convert to variable annotation"],
        &supporting(10),
        &[
            ("¦x = 1  # type: int\ny = 2\n", Some("x: int = 1\ny = 2\n")),
            ("x = ¦1 # type: int", Some("x: int = 1")),
            ("x=¦1#type:int", Some("x: int = 1")),
            ("x = 1 ¦ #  type:  int  ", Some("x: int = 1")),
            ("x = 1  # type: int¦", Some("x: int = 1")),
            ("x = 1  # ty¦pe: int\n", Some("x: int = 1\n")),
            ("x = 1¦\t# type: int\n", Some("x: int = 1\n")),
            ("a = 1; b = ¦2  # type: int\n", Some("a = 1; b: int = 2\n")),
            ("if a: b = ¦2  # type: int\n", Some("if a: b: int = 2\n")),
            ("x = ¦[\n    1,\n]  # type: list[int]\ny\n", Some("x: list[int] = [\n    1,\n]\ny\n")),
            ("x = [\n    1,\n]  # type: list¦[int]\n", Some("x: list[int] = [\n    1,\n]\n")),
            (
                "def f(self):\n  ¦  self.x.y = {}  # type: Dict[str, A]\n",
                Some("def f(self):\n    self.x.y: Dict[str, A] = {}\n"),
            ),
            ("def f():\n    x = ¦1  # type: int", Some("def f():\n    x: int = 1")),
            ("def f():\n    x = 1 ¦ # type: int", Some("def f():\n    x: int = 1")),
            ("def f():\n    x = 1  # type: int¦", Some("def f():\n    x: int = 1")),
            ("x = 1, ¦2  # type: tuple[int, int]\n", Some("x: tuple[int, int] = (1, 2)\n")),
            ("def f():\n    x = ¦y  # type: int | None\n", Some("def f():\n    x: int | None = y\n")),
            ("def f():\n    x = ¦y  # type: a.b.C[int, str]\n", Some("def f():\n    x: a.b.C[int, str] = y\n")),
            ("def f():\n    x = ¦y  # type: Callable[..., None]\n", Some("def f():\n    x: Callable[..., None] = y\n")),
            (
                "def f():\n    x = ¦y  # type: Callable[[int], 'A']\n",
                Some("def f():\n    x: Callable[[int], 'A'] = y\n"),
            ),
            (
                "def f():\n    x = ¦y  # type: Literal[-1, True, 'a # b']\n",
                Some("def f():\n    x: Literal[-1, True, 'a # b'] = y\n"),
            ),
            ("def f():\n    x = ¦y  # type: Tuple[()]\n", Some("def f():\n    x: Tuple[()] = y\n")),
            ("def f():\n    x = ¦y  # type: 'A'\n", Some("def f():\n    x: 'A' = y\n")),
            ("x = ¦1  # type: int  # the size\n", Some("x: int = 1  # the size\n")),
            ("x = ¦1  # type: int # type: ignore[a]\n", Some("x: int = 1  # type: ignore[a]\n")),
            ("x = ¦1\n", None),
            ("x = ¦1  # int\n", None),
            ("x = ¦1\n# type: int\n", None),
            ("x = 1\n# type:¦ int\n", None),
            ("x = ¦1;  # type: int\n", None),
            ("x = ¦[  # type: list[int]\n    1,\n]\n", None),
            ("x = ¦1  # type: ignore\n", None),
            ("x = ¦1  # type: ignore[assignment]\n", None),
            ("x = ¦1  # type:\n", None),
            ("x = ¦1  # type: the size\n", None),
            ("x = ¦1  # type: int or None\n", None),
            ("x = ¦1  # type: int, str\n", None),
            ("x = ¦1  # type: int) + (str\n", None),
            ("x = ¦1  # type: f(int)\n", None),
            ("x = ¦1  # type: int/float\n", None),
            ("x = ¦1  # type: read-only\n", None),
            ("x = ¦1  # type: 5\n", None),
            ("x = ¦1  # type: [int]\n", None),
            ("x = ¦1  # type: List[int\n", None),
            ("x: int = ¦1  # type: int\n", None),
            ("x = y = ¦1  # type: int\n", None),
            ("x, y = ¦z  # type: int, str\n", None),
            ("x, = ¦z  # type: int\n", None),
            ("(x) = ¦z  # type: int\n", None),
            ("x[0] = ¦z  # type: int\n", None),
            ("x += ¦1  # type: int\n", None),
            ("x = ¦(1  # type: int\n", None),
            ("for x in ¦y:  # type: int\n    pass\n", None),
            ("y = 1  # type: int\n¦\n", None),
            ("def f():\n    global x\n    x = ¦1  # type: int\n", None),
            ("def f():\n    global y\n    x = ¦1  # type: int\n", Some("def f():\n    global y\n    x: int = 1\n")),
            ("def f():\n    global y, \\\n        x\n    x = ¦1  # type: int\n", None),
            ("class A:\n    global x\n    x = ¦1  # type: int\n", None),
            ("@dataclass\nclass A:\n    x = ¦1  # type: int\n", None),
            ("class A(typing.NamedTuple):\n    x = ¦1  # type: int\n", None),
            ("class A(msgspec.Struct):\n    x = ¦1  # type: int\n", None),
            ("@attr.s\nclass A:\n    x = ¦attr.ib(type=int)  # type: int\n", None),
            ("class A(B):\n    x = ¦1  # type: int\n", Some("class A(B):\n    x: int = 1\n")),
            (
                "@attr.s\nclass A:\n    x = ¦attr.ib()  # type: int\n",
                Some("@attr.s\nclass A:\n    x: int = attr.ib()\n"),
            ),
            (
                "@dataclass\nclass A:\n    def f(self):\n        x = ¦1  # type: int\n",
                Some("@dataclass\nclass A:\n    def f(self):\n        x: int = 1\n"),
            ),
            ("x = ¦y  # type: A\n", Some("x: \"A\" = y\n")),
            ("x = ¦y  # type: List['A']\n", Some("x: \"List['A']\" = y\n")),
            ("x = ¦y  # type: List[\"A\"]\n", Some("x: 'List[\"A\"]' = y\n")),
            (
                "if TYPE_CHECKING:\n    from typing import List\nx = ¦y  # type: List[int]\n",
                Some("if TYPE_CHECKING:\n    from typing import List\nx: \"List[int]\" = y\n"),
            ),
            ("from typing import *\nx = ¦y  # type: List[int]\n", Some("from typing import *\nx: \"List[int]\" = y\n")),
            ("import a.b\nx = ¦y  # type: b.C\n", Some("import a.b\nx: \"b.C\" = y\n")),
            ("import a as b\nx = ¦y  # type: a.C\n", Some("import a as b\nx: \"a.C\" = y\n")),
            ("a.b = A\nx = ¦y  # type: A\n", Some("a.b = A\nx: \"A\" = y\n")),
            (
                "import os.path as p\nx = ¦y  # type: os.PathLike\n",
                Some("import os.path as p\nx: \"os.PathLike\" = y\n"),
            ),
            ("A: type\nx = ¦y  # type: A\n", Some("A: type\nx: \"A\" = y\n")),
            ("import A\ndel A\nx = ¦y  # type: A\n", Some("import A\ndel A\nx: \"A\" = y\n")),
            ("A = None\nx = ¦y  # type: A\n", Some("A = None\nx: \"A\" = y\n")),
            ("import x\nx = ¦y  # type: x\n", Some("import x\nx: \"x\" = y\n")),
            (
                "try:\n    from a import A\nexcept ImportError:\n    pass\nx = ¦y  # type: A\n",
                Some("try:\n    from a import A\nexcept ImportError:\n    pass\nx: \"A\" = y\n"),
            ),
            (
                "try:\n    import a\nexcept ImportError:\n    a = None\nx = ¦y  # type: a.A\n",
                Some("try:\n    import a\nexcept ImportError:\n    a = None\nx: \"a.A\" = y\n"),
            ),
            ("import hashlib\nx = ¦y  # type: hashlib._Hash\n", Some("import hashlib\nx: \"hashlib._Hash\" = y\n")),
            ("x = ¦y  # type: int | 'A'\n", Some("x: \"int | 'A'\" = y\n")),
            ("from a import A\nx = ¦y  # type: A[int]\n", Some("from a import A\nx: \"A[int]\" = y\n")),
            ("def f():\n    A = 1\nx = ¦y  # type: A\n", Some("def f():\n    A = 1\nx: \"A\" = y\n")),
            ("x = ¦y  # type: 'A'\n", Some("x: 'A' = y\n")),
            (
                "from typing import (Any, List as L)\nx = ¦y  # type: L[Any]\n",
                Some("from typing import (Any, List as L)\nx: L[Any] = y\n"),
            ),
            (
                "import a.b, c as d, e\nx = ¦y  # type: dict[a.b.C, dict[d.E, e.F]]\n",
                Some("import a.b, c as d, e\nx: dict[a.b.C, dict[d.E, e.F]] = y\n"),
            ),
            (
                "import typing, typing_extensions as t\nx = ¦y  # type: typing.List[t.Any]\n",
                Some("import typing, typing_extensions as t\nx: typing.List[t.Any] = y\n"),
            ),
            (
                "from typing import List\nA = List[int]\nx = ¦y  # type: List[A]\n",
                Some("from typing import List\nA = List[int]\nx: List[A] = y\n"),
            ),
            (
                "try:\n    from a import A\nexcept ImportError:\n    from b import A\nx = ¦y  # type: A\n",
                Some("try:\n    from a import A\nexcept ImportError:\n    from b import A\nx: A = y\n"),
            ),
            ("@d\nclass A: pass\nx = ¦y  # type: A\n", Some("@d\nclass A: pass\nx: A = y\n")),
            ("A = int; B = str\nx = ¦y  # type: dict[A, B]\n", Some("A = int; B = str\nx: dict[A, B] = y\n")),
            ("type A = int\nx = ¦y  # type: A\n", Some("type A = int\nx: A = y\n")),
            (
                "from __future__ import annotations\nx = ¦y  # type: A\n",
                Some("from __future__ import annotations\nx: A = y\n"),
            ),
            (
                "class __A: pass\nclass B:\n    x = ¦y  # type: __A\n",
                Some("class __A: pass\nclass B:\n    x: \"__A\" = y\n"),
            ),
            (
                "from a import A\ndef f():\n    class B:\n        x = ¦y  # type: A\n",
                Some("from a import A\ndef f():\n    class B:\n        x: \"A\" = y\n"),
            ),
            ("x = ¦y  # type: Dict['A', \"B\"]\n", None),
            ("class A:\n    x = ¦None  # type: A\n", Some("class A:\n    x: \"A\" = None\n")),
            (
                "class A:\n    class B: pass\n    x = ¦None  # type: B\n",
                Some("class A:\n    class B: pass\n    x: B = None\n"),
            ),
            (
                "class A:\n    def list(self): pass\n    x = ¦y  # type: list\n",
                Some("class A:\n    def list(self): pass\n    x: \"list\" = y\n"),
            ),
        ],
    );
}

#[test]
fn an_f_string_becomes_a_t_string_and_back() {
    check(
        &["Convert f-string", "Convert t-string"],
        &PythonFile { templates: true, ..Default::default() },
        &[
            ("x = f\"Hi {name}\"¦\n", Some("x = t\"Hi {name}\"\n")),
            ("x = t\"Hi {name}\"¦\n", Some("x = f\"Hi {name}\"\n")),
            ("x = f\"a{b}\"¦\n", Some("x = t\"a{b}\"\n")),
            ("x = t\"a{b}\"¦\n", Some("x = f\"a{b}\"\n")),
            ("x = f\"plain\"¦\n", Some("x = t\"plain\"\n")),
            ("x = t\"plain\"¦\n", Some("x = f\"plain\"\n")),
            ("x = ¦f\"Hi {name}\"\n", Some("x = t\"Hi {name}\"\n")),
            ("x = f¦\"Hi {name}\"\n", Some("x = t\"Hi {name}\"\n")),
            ("x = f\"H¦i {name}\"\n", Some("x = t\"Hi {name}\"\n")),
            ("x = f\"Hi {name}¦\"\n", Some("x = t\"Hi {name}\"\n")),
            ("x = ¦t\"Hi {name}\"\n", Some("x = f\"Hi {name}\"\n")),
            ("x = t¦\"Hi {name}\"\n", Some("x = f\"Hi {name}\"\n")),
            ("x = t\"H¦i {name}\"\n", Some("x = f\"Hi {name}\"\n")),
            ("x = t\"Hi {name}¦\"\n", Some("x = f\"Hi {name}\"\n")),
            ("x = rf\"a{b}\"¦\n", Some("x = rt\"a{b}\"\n")),
            ("x = fr\"a{b}\"¦\n", Some("x = tr\"a{b}\"\n")),
            ("x = rt\"a{b}\"¦\n", Some("x = rf\"a{b}\"\n")),
            ("x = tr\"a{b}\"¦\n", Some("x = fr\"a{b}\"\n")),
            ("x = F\"a{b}\"¦\n", Some("x = T\"a{b}\"\n")),
            ("x = T\"a{b}\"¦\n", Some("x = F\"a{b}\"\n")),
            ("x = Rf\"a{b}\"¦\n", Some("x = Rt\"a{b}\"\n")),
            ("x = rF\"a{b}\"¦\n", Some("x = rT\"a{b}\"\n")),
            ("x = RF\"a{b}\"¦\n", Some("x = RT\"a{b}\"\n")),
            ("x = FR\"a{b}\"¦\n", Some("x = TR\"a{b}\"\n")),
            ("x = fR\"a{b}\"¦\n", Some("x = tR\"a{b}\"\n")),
            ("x = Fr\"a{b}\"¦\n", Some("x = Tr\"a{b}\"\n")),
            ("x = Rt\"a{b}\"¦\n", Some("x = Rf\"a{b}\"\n")),
            ("x = rT\"a{b}\"¦\n", Some("x = rF\"a{b}\"\n")),
            ("x = RT\"a{b}\"¦\n", Some("x = RF\"a{b}\"\n")),
            ("x = TR\"a{b}\"¦\n", Some("x = FR\"a{b}\"\n")),
            ("x = tR\"a{b}\"¦\n", Some("x = fR\"a{b}\"\n")),
            ("x = Tr\"a{b}\"¦\n", Some("x = Fr\"a{b}\"\n")),
            ("x = f\"\"\"a {b}\"\"\"¦\n", Some("x = t\"\"\"a {b}\"\"\"\n")),
            ("x = t\"\"\"a {b}\"\"\"¦\n", Some("x = f\"\"\"a {b}\"\"\"\n")),
            ("x = f\"\"\"line 1\n{b}\nline 2\"\"\"¦\n", Some("x = t\"\"\"line 1\n{b}\nline 2\"\"\"\n")),
            ("x = t\"\"\"line 1\n{b}\nline 2\"\"\"¦\n", Some("x = f\"\"\"line 1\n{b}\nline 2\"\"\"\n")),
            ("x = f'''a {b}'''¦\n", Some("x = t'''a {b}'''\n")),
            ("x = t'''a {b}'''¦\n", Some("x = f'''a {b}'''\n")),
            ("x = rf\"\"\"\\d+ {x}\"\"\"¦\n", Some("x = rt\"\"\"\\d+ {x}\"\"\"\n")),
            ("x = RT\"\"\"\\d+ {x}\"\"\"¦\n", Some("x = RF\"\"\"\\d+ {x}\"\"\"\n")),
            ("x = rf'\\d+ {d[\"k\"]!r:>{w}} {{lit}} {x=}'¦\n", Some("x = rt'\\d+ {d[\"k\"]!r:>{w}} {{lit}} {x=}'\n")),
            ("x = rt'\\d+ {d[\"k\"]!r:>{w}} {{lit}} {x=}'¦\n", Some("x = rf'\\d+ {d[\"k\"]!r:>{w}} {{lit}} {x=}'\n")),
            ("x = t\"a {d['k']} {{{x}}}\"¦\n", Some("x = f\"a {d['k']} {{{x}}}\"\n")),
            ("x = f\"a {d['k']} {{{x}}}\"¦\n", Some("x = t\"a {d['k']} {{{x}}}\"\n")),
            ("x = f\"{value:#x}\"¦\n", Some("x = t\"{value:#x}\"\n")),
            ("x = t\"{value:#x}\"¦\n", Some("x = f\"{value:#x}\"\n")),
            ("x = f\"{value:^#10}\"¦\n", Some("x = t\"{value:^#10}\"\n")),
            ("x = f\"{f'{y}'} |\"¦\n", Some("x = t\"{f'{y}'} |\"\n")),
            ("x = f\"{f\"{y}\"} |\"¦\n", Some("x = t\"{f\"{y}\"} |\"\n")),
            ("x = f\"{f'{y¦}'} |\"\n", Some("x = t\"{f'{y}'} |\"\n")),
            ("x = \"a\"¦\n", None),
            ("x = 'a'¦\n", None),
            ("x = b\"a\"¦\n", None),
            ("x = rb\"a\"¦\n", None),
            ("x = br\"a\"¦\n", None),
            ("x = B\"a\"¦\n", None),
            ("x = u\"a\"¦\n", None),
            ("x = ur\"a\"¦\n", None),
            ("x = ru\"a\"¦\n", None),
            ("x = r\"a\"¦\n", None),
            ("x = R\"a\"¦\n", None),
            ("x = ff\"a\"¦\n", None),
            ("x = tf\"a\"¦\n", None),
            ("x = ft\"a\"¦\n", None),
            ("x = rrt\"a\"¦\n", None),
            ("x = bt\"a\"¦\n", None),
            ("x = rft\"a\"¦\n", None),
            ("x = obj.t\"a\"¦\n", None),
            ("x = xt\"a\"¦\n", None),
            ("x = 1¦\n", None),
            ("x = name¦\n", None),
            ("x = f\"a\" + 1¦\n", None),
            ("x = f\"a\" ¦\n", None),
            ("x = ¦ f\"a\"\n", None),
            ("x = f\"a\" +¦ f\"b\"\n", None),
            ("x = t\"a\" + 1¦\n", None),
            ("f\"doc\"¦\n", None),
            ("t\"doc\"¦\n", None),
            ("# leading\nf\"doc\"¦\n", None),
            ("# leading\nt\"doc\"¦\n", None),
            ("(f\"doc\")¦\n", None),
            ("((t\"doc\"))¦\n", None),
            ("(\n    # c\n    f\"doc\"¦\n)\n", None),
            ("f\"doc\"¦; x = 1\n", None),
            ("f\"\"\"multi\nline\"\"\"¦\n", None),
            ("t\"\"\"multi\nline\"\"\"¦\n", None),
            ("class A:\n    f\"doc\"¦\n", None),
            ("class A:\n    t\"doc\"¦\n", None),
            ("class A: t\"doc\"¦\n", None),
            ("class A:\n    # c\n    t\"doc\"¦\n", None),
            ("def g():\n    f\"doc\"¦\n    pass\n", None),
            ("def g():\n    t\"doc\"¦\n    pass\n", None),
            ("def g():\n    # c\n    t\"doc\"¦\n", None),
            ("def g():\n    (f\"doc\")¦\n", None),
            ("def g():\n    : t\"doc\"¦\n", None),
            ("def g(): t\"doc\"¦\n", None),
            ("def g(): f\"doc\"¦\n", None),
            ("async def g():\n    t\"doc\"¦\n", None),
            ("@dec\ndef g():\n    t\"doc\"¦\n", None),
            ("@dec\nclass A:\n    f\"doc\"¦\n", None),
            ("def g():\n    t\"doc\"¦; x = 1\n", None),
            ("x = 1\nf\"a\"¦\n", Some("x = 1\nt\"a\"\n")),
            ("x = 1\nt\"a\"¦\n", Some("x = 1\nf\"a\"\n")),
            ("if x:\n    t\"a\"¦\n", Some("if x:\n    f\"a\"\n")),
            ("def g():\n    x = 1\n    t\"a\"¦\n", Some("def g():\n    x = 1\n    f\"a\"\n")),
            ("x = f\"a\"¦ f\"b\"\n", None),
            ("x = f\"a\" f\"b\"¦\n", None),
            ("x = \"a\" f\"b\"¦\n", None),
            ("x = f\"a\"¦ \"b\"\n", None),
            ("x = t\"a\"¦ t\"b\"\n", None),
            ("x = t\"a\" t\"b\"¦\n", None),
            ("x = t\"a\"¦ \"b\"\n", None),
            ("x = \"a\" t\"b\"¦\n", None),
            ("x = (\n    f\"a\"\n    f\"b\"¦\n)\n", None),
            ("x = (\n    f\"a\"¦\n    f\"b\"\n)\n", None),
            ("x = (\n    t\"a\"\n    t\"b\"¦\n)\n", None),
            ("x = (\n    t\"a\"¦\n    t\"b\"\n)\n", None),
            ("x = (\n    f\"a\"  # one\n    f\"b\"¦\n)\n", None),
            ("x = (\n    t\"a\"  # one\n    t\"b\"¦\n)\n", None),
            ("x = f\"a\" \\\n    f\"b\"¦\n", None),
            ("x = t\"a\" \\\n    t\"b\"¦\n", None),
            ("x = f\"abc¦\n", None),
            ("x = t\"abc¦\n", None),
            ("x = f\"abc\\\"¦\n", None),
            ("x = t\"abc\\\"¦\n", None),
            ("x = f\"a{b¦\"\n", None),
            ("x = t\"a{b¦\"\n", None),
            ("x = f\"a¦}b\"\n", None),
            ("x = t\"a¦}b\"\n", None),
            ("x = f\"{a¦\n", None),
            ("x = t\"{a¦\n", None),
            ("x = f\"\"\"{a¦\n", None),
            ("x = t\"\"\"{a¦\n", None),
            ("x = t'{d¦['k']}'\n", Some("x = f'{d['k']}'\n")),
            ("x = ¦t'{d['k']}'\n", Some("x = f'{d['k']}'\n")),
            ("x = t'{d['k']}'¦\n", Some("x = f'{d['k']}'\n")),
            ("x = t\"{d[\"k\"]}\"¦\n", Some("x = f\"{d[\"k\"]}\"\n")),
            ("x = t\"\"\"{f'{x}'}\"\"\"¦\n", None),
            ("x = t\"{f'{x}'}\"¦\n", None),
            ("x = t\"{rf'{x}'}\"¦\n", None),
            ("x = t\"{f'{x}'}¦\"\n", None),
            ("# x = f\"a\"¦\n", None),
            ("#¦ x = f\"a\"\n", None),
            ("x = f\"a\" # comment¦\n", None),
            ("x = f\"a\" # f\"b\"¦\n", None),
            ("x = t\"a\" # comment¦\n", None),
        ],
    );
}

#[test]
fn an_import_changes_between_relative_and_absolute() {
    check(
        &["Convert relative import", "Convert absolute import"],
        &module("one.two.test", false),
        &[
            ("from .three import fo¦o\n", Some("from one.two.three import foo\n")),
            ("from ..three import fo¦o\n", Some("from one.three import foo\n")),
            ("from . import fo¦o\n", Some("from one.two import foo\n")),
            ("from .three import (a, ¦b)\n", Some("from one.two.three import (a, b)\n")),
            ("from .three import foo as ¦f, bar\n", Some("from one.two.three import foo as f, bar\n")),
            ("from .three import fo¦o  # c\n", Some("from one.two.three import foo  # c\n")),
            ("from one.two.three import fo¦o\n", Some("from .three import foo\n")),
            ("from one.two.imported import ¦x\n", Some("from .imported import x\n")),
            ("from one.two import fo¦o\n", Some("from . import foo\n")),
            ("from one.other import ¦x\n", Some("from ..other import x\n")),
            ("from one import ¦x\n", Some("from .. import x\n")),
            ("def f():\n    from .three import fo¦o\n", Some("def f():\n    from one.two.three import foo\n")),
            (
                "from one.x import y\nfrom .three imp¦ort foo\n",
                Some("from one.x import y\nfrom one.two.three import foo\n"),
            ),
            ("import ¦os\n", None),
            ("from __future__ import ¦annotations\n", None),
            ("from ...three import fo¦o\n", None),
            ("from one . two import ¦x\n", None),
            ("from .. three import fo¦o\n", None),
            ("from .class import ¦x\n", None),
            ("from one.two.test import ¦x\n", None),
            ("from one.two.test.sub import ¦x\n", None),
            ("x = ¦1\n", None),
            ("from .three import foo\nx = ¦1\n", None),
            ("from .three import foo  # ca¦ret\n", None),
            ("from .three import foo  # caret¦\n", None),
        ],
    );
}

#[test]
fn an_import_in_a_package_is_relative_to_it() {
    let titles = &["Convert relative import", "Convert absolute import"];
    for (python, from, to) in [
        (module("pkg", true), "from .lib import fo¦o\n", Some("from pkg.lib import foo\n")),
        (module("pkg", true), "from pkg.lib import fo¦o\n", Some("from .lib import foo\n")),
        (module("pkg.sub", true), "from pkg.sub import ¦x\n", Some("from . import x\n")),
        (module("pkg.test", false), "from pkg import ¦x\n", Some("from . import x\n")),
        (module("a.b.c.d", false), "from ...three import fo¦o\n", Some("from a.three import foo\n")),
        (module("a.b.c.d", false), "from ... import fo¦o\n", Some("from a import foo\n")),
        (module("pkg.test", false), "from foo.bar import ¦baz\n", None),
        (module("test", false), "from .x import ¦y\n", None),
        (module("test", false), "from test.x import ¦y\n", None),
        (PythonFile::default(), "from .x import ¦y\n", None),
    ] {
        check(titles, &python, &[(from, to)]);
    }
}

#[test]
fn an_annotation_that_the_projects_python_cannot_evaluate_is_quoted() {
    let title = &["Convert to variable annotation"];
    let stub = PythonFile { is_stub: true, ..supporting(3) };
    for (python, from, to) in [
        (supporting(9), "x = ¦y  # type: int | None\n", Some("x: \"int | None\" = y\n")),
        (supporting(9), "x = ¦y  # type: list[int]\n", Some("x: list[int] = y\n")),
        (supporting(8), "x = ¦y  # type: list[int]\n", Some("x: \"list[int]\" = y\n")),
        (supporting(0), "x = ¦y  # type: list[int]\n", Some("x: \"list[int]\" = y\n")),
        (supporting(0), "x = ¦y  # type: int\n", Some("x: int = y\n")),
        (supporting(14), "x = ¦y  # type: A\n", Some("x: A = y\n")),
        (stub, "x = ¦y  # type: A\n", Some("x: A = y\n")),
        (supporting(5), "def f():\n    x = ¦1  # type: int\n", None),
        (supporting(6), "def f():\n    x = ¦1  # type: int\n", Some("def f():\n    x: int = 1\n")),
    ] {
        check(title, &python, &[(from, to)]);
    }
}

#[test]
fn template_strings_need_a_python_that_has_them() {
    check(&["Convert f-string", "Convert t-string"], &supporting(13), &[("x = f\"a¦\"\n", None)]);
}

#[test]
fn the_negation_names_both_operators() {
    let (_, found) = found("a ¦<> b", &["Negate "], &PythonFile::default());
    assert_eq!(found.unwrap().title, "Negate '<>' to '=='");
}

type Case = (Vec<String>, String, String, Option<String>);

/// A backslash joins these lines with or without the parentheses the web version writes.
const JOINED: &[&str] = &["¦if c:\n    x = a + \\\n", "¦if a and \\\n"];

/// `python_intention_cases.json` holds the texts of the web version's tests with what its intentions made of them:
/// `[titles, unit, text with the caret, text after or null]`.
#[test]
fn intentions_are_those_of_the_web_version() {
    let syntax = Syntax::new();
    let cases: Vec<Case> = serde_json::from_str(include_str!("python_intention_cases.json")).unwrap();
    let mut wrong = Vec::new();
    for (titles, unit, marked, expected) in &cases {
        let at = marked.find('¦').expect("a caret");
        let mut text = marked.replacen('¦', "", 1);
        let style = IntentionStyle { unit: unit.clone(), python: supporting(14), ..Default::default() };
        let found = syntax.intentions(&LanguageId::new("python"), &text, at..at, &style);
        let actual = found.into_iter().find(|i| titles.iter().any(|t| i.title.starts_with(t))).map(|found| {
            for (range, insert) in found.edits.iter().rev() {
                text.replace_range(range.clone(), insert);
            }
            assert!(text.is_char_boundary(found.select.start), "{marked:?}");
            text
        });
        if actual != *expected && !JOINED.iter().any(|j| marked.starts_with(j)) {
            wrong.push(format!("{} {marked:?}\n  expected {expected:?}\n  actual   {actual:?}", titles[0]));
        }
    }
    assert!(wrong.is_empty(), "{} of {}\n{}", wrong.len(), cases.len(), wrong.join("\n"));
}
