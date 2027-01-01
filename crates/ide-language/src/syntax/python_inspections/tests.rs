//! `cases.json` holds the texts of the web version's inspection tests with what its inspections said of them:
//! `[producer, options that are on, text, [[from, to, text after the fix or null], …]]`, in UTF-16 offsets.

use crate::{LanguageId, PythonFix, Syntax};

type Case = (String, Vec<String>, String, Vec<(usize, usize, Option<String>)>);

fn fixed(text: &str, fix: &PythonFix) -> String {
    let mut out = text.to_owned();
    for (range, insert) in fix.edits.iter().rev() {
        out.replace_range(range.clone(), insert);
    }
    out
}

/// Texts the two parsers read differently, each with the reason.
const DIFFERENT: &[(&str, &str)] = &[
    ("@property\n@a[0]\n@classmethod\ndef f(cls):\n    pass\n", "any expression is a decorator since Python 3.9"),
    ("@property\n@classmethod\ndef f(cls):\n    x = (\n", "an open bracket takes the function with it"),
    ("def f(x=[]):\n    return [\n", "an open bracket takes the function with it"),
    (
        "def f(a, b):\n    \"\"\"Doc.\n\n    :param a: x\n    \"\"\"\n    x = (\n",
        "an open bracket takes the function with it",
    ),
];

#[test]
fn problems_and_fixes_are_those_of_the_web_version() {
    let syntax = Syntax::new();
    let cases: Vec<Case> = serde_json::from_str(include_str!("cases.json")).unwrap();
    let mut wrong = Vec::new();
    for (producer, options, text, expected) in &cases {
        let found = syntax.python_problems(
            &LanguageId::new("python"),
            text,
            "    ",
            |p| p == producer,
            |_, option| options.iter().any(|o| o == option),
        );
        let units = |at: usize| text[..at].encode_utf16().count();
        let found: Vec<(usize, usize, Option<String>)> = found
            .iter()
            .map(|p| (units(p.bytes.start), units(p.bytes.end), p.fix.as_ref().map(|f| fixed(text, f))))
            .collect();
        if found != *expected && !DIFFERENT.iter().any(|(t, _)| t == text) {
            wrong.push(format!("{producer} {options:?}\n{text}\n  expected {expected:?}\n  found    {found:?}\n"));
        }
    }
    assert!(wrong.is_empty(), "{} of {}\n{}", wrong.len(), cases.len(), wrong.join("\n"));
}

fn suppressed(text: &str, producer: &str, at: &str) -> Vec<(String, String)> {
    let at = text.find(at).unwrap();
    let fixes = Syntax::new().python_suppressions(&LanguageId::new("python"), text, producer, at);
    fixes.iter().map(|f| (f.title.clone(), fixed(text, f))).collect()
}

#[test]
fn a_problem_is_suppressed_for_its_statement_function_and_class() {
    let text = "class A:\n    @cached\n    def f(self):\n        x = 1 / 0\n";
    let of = |title: &str, line: &str, indent: &str| {
        let comment = format!("{indent}# noinspection PyDivisionByZero\n{indent}{line}");
        (title.to_owned(), text.replacen(&format!("{indent}{line}"), &comment, 1))
    };
    let expected = [
        of("Suppress for statement", "x = 1 / 0", "        "),
        of("Suppress for function", "@cached", "    "),
        of("Suppress for class", "class A", ""),
    ];
    let suppressed = suppressed(text, "python-division-by-zero", "1 / 0");
    assert_eq!(suppressed, expected);
    let problems = |text: &str| {
        Syntax::new().python_problems(
            &LanguageId::new("python"),
            text,
            "    ",
            |p| p.contains("division"),
            |_, _| false,
        )
    };
    assert_eq!(problems(text).len(), 1);
    for (title, text) in suppressed {
        assert!(problems(&text).is_empty(), "{title}\n{text}");
    }
}

#[test]
fn an_id_joins_the_comment_that_is_there() {
    let text = "# noinspection PyList\nx = 1 / 0\n";
    let found = suppressed(text, "python-division-by-zero", "1 / 0");
    assert_eq!(
        found,
        [("Suppress for statement".into(), "# noinspection PyList,PyDivisionByZero\nx = 1 / 0\n".into())]
    );
}

#[test]
fn a_docstring_is_fixed_in_one_edit() {
    let cases = [
        (
            "def f(a, b):\n    \"\"\"Doc.\n\n    :param a: first\n    :param z: extra\n    \"\"\"\n",
            "def f(a, b):\n    \"\"\"Doc.\n\n    :param a: first\n    :param b:\n    \"\"\"\n",
        ),
        (
            "def f(a, b):\n    \"\"\"Doc.\n\n    @param a: first\n    @param z: extra\n    \"\"\"\n",
            "def f(a, b):\n    \"\"\"Doc.\n\n    @param a: first\n    @param b:\n    \"\"\"\n",
        ),
        (
            "def f(a, b):\n    \"\"\"Doc.\n\n    Args:\n        a (int): first\n        z: extra\n    \"\"\"\n",
            "def f(a, b):\n    \"\"\"Doc.\n\n    Args:\n        a (int): first\n        b:\n    \"\"\"\n",
        ),
        (
            "def f(a, b):\n    \"\"\"Doc.\n\n    Parameters\n    ----------\n    a : int\n    z : str\n    \"\"\"\n",
            "def f(a, b):\n    \"\"\"Doc.\n\n    Parameters\n    ----------\n    a : int\n    b\n    \"\"\"\n",
        ),
        (
            "def f(a):\n    \"\"\"Doc.\n\n    :param z: extra\n    \"\"\"\n",
            "def f(a):\n    \"\"\"Doc.\n\n    :param a:\n    \"\"\"\n",
        ),
        (
            "def f(a, omega, beta):\n    \"\"\"Doc.\n\n    :param a: first\n    \"\"\"\n",
            "def f(a, omega, beta):\n    \"\"\"Doc.\n\n    :param a: first\n    :param omega:\n    :param beta:\n    \"\"\"\n",
        ),
        (
            "def f(a, b):\n    \"\"\"Doc.\n\n    :param a: first\n    :param z: one\n    :param z: two\n    \"\"\"\n",
            "def f(a, b):\n    \"\"\"Doc.\n\n    :param a: first\n    :param z: one\n    :param z: two\n    :param b:\n    \"\"\"\n",
        ),
    ];
    for (text, expected) in cases {
        let found = Syntax::new().python_problems(
            &LanguageId::new("python"),
            text,
            "    ",
            |p| p == "python-incorrect-docstring",
            |_, _| false,
        );
        let fixes: Vec<&PythonFix> = found.iter().filter_map(|p| p.all.as_ref().or(p.fix.as_ref())).collect();
        assert_eq!(fixed(text, fixes[0]), expected, "{text}");
        assert!(fixes.iter().all(|f| *f == fixes[0]));
    }
}

#[test]
fn a_path_parameter_the_route_s_function_lacks_is_marked() {
    let found = |signature: &str, decorator: &str| -> Vec<(String, String)> {
        let text = format!(
            "from fastapi import APIRouter\nclass Item(BaseModel): ...\n@router.{decorator}\ndef f({signature}): ...\n"
        );
        let only = |p: &str| p == "python-fastapi-path-parameter";
        let all = Syntax::new().python_problems(&LanguageId::new("python"), &text, "    ", only, |_, _| false);
        all.iter().map(|p| (text[p.bytes.clone()].to_owned(), fixed(&text, p.fix.as_ref().unwrap()))).collect()
    };
    let one = found("", "get(\"/items/{id}/{file:path}\")");
    assert_eq!(one.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["id", "file"]);
    assert!(one[0].1.contains("def f(id): ..."));
    let one = found("item: Item, q: str | None = None", "post('/items/{id}')");
    assert!(one[0].1.contains("def f(id, item: Item, q: str | None = None): ..."), "{one:?}");
    for (signature, decorator) in [
        ("id: int", "get(\"/items/{id}\")"),
        ("*, id: Annotated[int, Path(ge=1)] = 1", "get(\"/items/{id:int}\")"),
        // What these take is not known here.
        ("item = Depends(load)", "get(\"/items/{id}\")"),
        ("item: LoadedItem", "get(\"/items/{id}\")"),
        ("request: Request", "get(\"/items/{id}\")"),
        ("item_id: Annotated[int, Path(alias=\"id\")]", "get(\"/items/{id}\")"),
        ("**values", "get(\"/items/{id}\")"),
        ("self", "get(\"/items/{id}\")"),
        ("", "get(\"/items/{id}\", dependencies=[Depends(load)])"),
        ("", "get(f\"/items/{id}\")"),
        ("", "patch(\"app.{id}\")"),
    ] {
        assert!(found(signature, decorator).is_empty(), "{signature} {decorator}");
    }
}
