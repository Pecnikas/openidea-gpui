# The colours of IntelliJ IDEA, word by word

One table per language: a word of a file in `fixtures/`, the text attribute key IDEA gives it, and the colour and font
that key has in Islands Dark and Islands Light. `text` is the editor's default text colour, `?` a colour the open sources
do not have (the plugins for Go, JavaScript, CSS and SQL are closed: their rows have what the schemes name and the
platform's default for a keyword, a string and the like).

`src/ideacolours.rs` checks the editor against the tables of every language but Kotlin and Gradle, which
`src/paintedhl.rs` and `src/manifesthl.rs` check. A note `server: …`
is the token of a language server the row is about; `owner => dark / light` are the colours the project's owner chose
instead of IDEA's (`DIFFERENCES.md`).

The tables come from the sources of IntelliJ IDEA 2026.3.2 (JetBrains/intellij-community, tag `idea/2026.3.2`, Apache
2.0), not from a running IDE: the keys from the highlighters and analyzers of each plugin, the colours from the schemes,
resolved as `EditorColorsSchemeImpl` resolves them. Notes name the rows that depend on how a library is resolved and
were not seen in a running IDE.

Kotlin calls of a DSL have one of four styles, `abs(hashCode(marker's qualified name) % 4) + 1`:

| Marker | Style | Islands Dark | Islands Light |
|---|---|---|---|
| `io.ktor.utils.io.KtorDsl` (Ktor 3) | 1 | `#cf8e6d` | `#0033b3` |
| `org.koin.core.module.KoinDslMarker` (`module`, `single`, `get`) | 1 | `#cf8e6d` | `#0033b3` |
| `io.ktor.util.KtorDsl` (Ktor 2) | 2 | `#c77dbb` | `#74118c` |
| `org.koin.core.module.KoinApplicationDslMarker` (`startKoin`, `modules`) | 3 | `#0da19e` | `#008080` |
| `org.gradle.kotlin.dsl.GradleDsl` (`plugins`, `id`, `alias`) | 4 | `#b3ae60` | `#800000` |

Ktor 3 marks `routing` and the builders of plugins. It marked `route`, `get` and the other functions of a route up to
3.3.1; since then they are extensions like any other, as in the table, which is for the 3.6 of the fixture.

kotlinx.coroutines has no marker: `launch` and `async` are extensions, `runBlocking` a package function, and every call
of a `suspend` function (`delay`, `withContext`, `call.respond`) is plain text. The editor differs there on purpose: such
a call has the colour of an extension without its italics, and the tables have that colour. **Suspend function call** in the
colour scheme settings brings IDEA's look back.
