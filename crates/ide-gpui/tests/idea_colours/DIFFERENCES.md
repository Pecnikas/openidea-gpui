# Where the editor differed from IntelliJ IDEA

Islands Dark / Islands Light. "Before" is release/0.5.0 at `52dd2255`; a dash in a server's column means that it sends
no token for the word, so the colour of the grammar stays. The values of IDEA, word by word, are in the tables here.

## Changed

| Language | Word | Role in IDEA | IDEA | Before, no server | Before, with a server | Now |
|---|---|---|---|---|---|---|
| All | `// comment` | line comment | `#7a7e85` / `#8c8c8c` italic | light not italic | – | as IDEA |
| All | `/** doc */` | doc comment, its tags | `#5f826b` italic / `#8c8c8c` italic | not italic | – | as IDEA |
| All | `true`, `false`, `null` | keyword | `#cf8e6d` / `#0033b3` | number, `#2aacb8` / `#1750eb` | – | as IDEA |
| All | `MAX_SIZE` | constant | `#c77dbb` italic / `#871094` italic | not italic | – | as IDEA |
| All | class name | class | `#bcbec4` / `#080808` | light `#000000` | same | as IDEA |
| Java | `int`, `void` | keyword | `#cf8e6d` / `#0033b3` | plain | – | as IDEA |
| Java | `this`, `super` | keyword | `#cf8e6d` / `#0033b3` | plain, function | – | as IDEA |
| Java | `@Override` | annotation, with its `@` | `#b3ae60` / `#9e880d` | `@` plain | name plain | as IDEA |
| Java | a constructor where it is declared | constructor | `#56a8f5` / `#00627a` | plain | plain | as IDEA |
| Java | `List.of(…)` | static method | `#57aaf7` italic / text italic | plain | plain | as IDEA with a server |
| Java | a field where it is declared, `a.b` | field | `#c77dbb` / `#871094` | plain | as IDEA | as IDEA |
| Java | a record's component where it is declared | record component | `#c77dbb` / `#871094` | plain | – | as IDEA |
| Java | `value =` in an annotation | annotation attribute | plain / `#9e880d` | plain | – | as IDEA with a server |
| Python | `@dataclass` | decorator | `#b3ae60` / `#9e880d` | function, `@` too | plain | as IDEA |
| Python | `and`, `in`, `is`, `not`, `or` | keyword | `#cf8e6d` / `#0033b3` | plain | – | as IDEA |
| Python | `"""doc"""` | documentation | `#5f826b` italic / `#8c8c8c` italic | string | – | as IDEA |
| Python | `{` `}` of an f-string, `\n` | escape | `#cf8e6d` / `#0037a6` | plain | – | as IDEA |
| Python | `self.done`, `LOW` | none | plain | property, constant | property, constant | as IDEA |
| Python | `print`, `len` | built-in name | plain, see below | function | plain | as IDEA |
| JS, TS | `this`, `super`, `string`, `void` | keyword | `#cf8e6d` / `#0033b3` | plain | – | as IDEA |
| JS, TS | `cart.add(…)` | member function | `#56a8f5` / not known | plain | plain | `#56a8f5` / `#00627a` |
| JS, TS | `console`, `window` | global variable | `#c77dba` italic / `#830091` | plain | plain | as IDEA |
| JS, TS | `/a+/` | regular expression | `#42c3d4` / `#264eff` | string | – | as IDEA |
| Go | types, calls, packages, `nil`, `len` | `GO_*` | not known / `#336ecc`, `#36666b`, `#805900`, `#0033b3` | plain, number, function | plain | light as the scheme, dark without the blink of `len` |
| HTML, XML | attribute name | attribute | `#bcbec4` / `#174ad4` | metadata, `#b3ae60` / `#9e880d` | – | as IDEA |
| HTML, XML | `<`, `>`, `/>` | tag | `#d5b778` / text | plain | – | as IDEA |
| CSS | `#3574f0` | colour | `#56a8f5` / not known | string | – | as IDEA |
| YAML | key | key | `#cf8e6d` / `#0033b3` | property | – | as IDEA |
| YAML | value without quotes, number, `true` | text | plain | string, number | – | as IDEA |
| YAML | `# comment` | documentation | `#5f826b` italic / `#8c8c8c` italic | comment | – | as IDEA |
| YAML | `&anchor`, `*alias` | anchor | plain / `#0000e6` | plain | – | as IDEA |
| TOML | key, `[table]` | key | `#cf8e6d` / `#0033b3` | property, type | – | as IDEA |
| TOML | `true`, a date | predefined symbol | plain | number, string | – | `true` as IDEA |
| `.properties` | key, separator, value, comment | the same | `#cf8e6d`, plain, `#6aab73` / `#083080`, text, `#067d17` | no colours at all | – | as IDEA |
| Markdown | `# Title` | header | `#c77dbb` italic / `#871094` italic | dark keyword | – | as IDEA |
| Markdown | `[text](target)` | link text, destination | `#56a8f5` / `#006dcc` underlined, `#57aaf7` / `#00627a` italic | one link colour | – | as IDEA |
| Markdown | `#`, `-`, `1.` | markers | `#cf8e6d` / `#0033b3` | plain | – | as IDEA |
| Shell | `docker`, `-euo`, `$tag` | command, text, variable | plain, see below | function, constant, property | – | as IDEA |
| XML | `<?xml version="1.0"?>` | prologue | name as an attribute, value as a string | property, number | – | as IDEA |
| SQL | `UNIQUE`, `CASCADE`, `TEXT`, `DEFAULT` | keyword | `#cf8e6d` / `#0033b3` | plain, metadata | – | as the platform's default |

## Colours IDEA has and the editor does not

- A smart cast in Kotlin: a background, `#1a3b2d` / `#dbffdb`. An underline under a `var`: `#84868c` / `#000000`.
- Labels: a grey underline in Islands Light.
- Regular expressions in strings: character classes `#b2ae60` bold, quantifiers as numbers, groups of their own.
- Markdown: a background behind code, the markers of emphasis, code and tables as keywords.
- JavaScript: local variables `#2a8c7c` in Islands Light, client components of React `#9c9cff` / `#ad6339`.
- CSS: `!important` bold, the path in `url()` `#5c92ff`, dark only.
- Java: names that are deprecated, struck through; an implicit parameter of an anonymous class, underlined.
- HTML and XML: entities `#56a8f5` / `#174be6`, custom tags `#2fbaa3`.

## Differences kept on purpose

- The path parameter `{id}` of a Ktor route, the parts of a dependency's coordinates, `.env` and CODEOWNERS have colours
  IDEA has not.
- High Contrast and the Solarized schemes are not IDEA's and keep their own colours, literals as numbers among them.
- The variants of Islands for red-green vision use the changed roles with their own colours.

## Not verified

- Nothing was seen in a running IDEA: its releases could not be downloaded. Everything follows from the sources.
- Python's `self`, `print`, `__init__` and keyword arguments: the plugin adds `#94558d`, `#8888c6`, `#b200b2` and `#aa4926`
  to Darcula, the one for shell scripts `#c57633` for commands, but Islands Dark finds the fallback key in itself first, so by the sources they are plain.
- Go in Islands Dark, and most of JavaScript, CSS, SQL and Dockerfile: the plugins are closed, and only the keys the open
  schemes name are known.

The tokens of the servers are those gopls 0.24.0, basedpyright 1.40.2, vtsls 0.3.0 and jdtls 1.63.0 sent for these files.
