# tree-sitter-kotlin-ng (vendored copy)

Source of `tree-sitter-kotlin-ng` 1.2.0 (https://github.com/tree-sitter-grammars/tree-sitter-kotlin, tag `v1.2.0`, MIT,
`LICENSE` kept). One construct the published grammar does not know often left the rest of a file without colours and
structure. Wired in with `[patch.crates-io]` in the root `Cargo.toml`.

Left out: bindings other than Rust, tests, `src/grammar.json`.

Changes in `grammar.js`:

- an empty `[]`; `$$"…"` and `$$"""…"""`; quotes before the closing ones of a raw string;
- `context(a: A)` before a declaration and in a function type; `when` branches with `if`; an explicit `field = …`;
- trailing commas in type parameters, type arguments and indices; `String?::plus`; annotations and `suspend` before a type
  in parentheses; `(f)(x)` in a lambda; a loop behind `if (…)` or an annotation;
- `open`, `override`, `protected`, `context`, `dynamic` and other soft keywords as names, and the hard keywords as
  `reserved`, so `annotation class A` is no run of names.

In `src/scanner.c`: `get("/") { }`, `set = 0`, `by = ""` and `::name` at the start of a line are statements; an annotated or
`actual` primary constructor and an annotated accessor may start a line; `in1` is a name.

To change the grammar: edit `grammar.js`, run `tree-sitter generate` (CLI 0.25.10, about a minute) here and delete the new
`src/grammar.json`. Check with `tree-sitter parse -q --stat` over some Kotlin projects: 6061 of the 6062 files of Ktor,
Koin, kotlinx.coroutines, OkHttp and detekt parse without an error (5903 with the published grammar).
