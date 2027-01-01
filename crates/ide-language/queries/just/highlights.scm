; Justfile highlighting. Later patterns win.

(identifier) @variable
(comment) @comment
(string) @string
(format_string) @string
(backtick) @string.special
(escape_sequence) @string.escape
(boolean) @boolean
(shebang) @comment

(recipe name: (identifier) @function.definition)
(alias name: (identifier) @function.definition)
(alias target: (namepath (identifier) @function))
(function_definition name: (identifier) @function.definition)
(dependency name: (namepath (identifier) @function))
(function_call name: (identifier) @function.builtin)
(module name: (identifier) @module)
(setting name: (identifier) @property)
(attribute name: (identifier) @attribute)
(keyword_argument name: (identifier) @property)
(line_prefix) @operator

[
  "alias" "assert" "eager" "else" "export" "if" "import" "mod" "set" "unexport"
] @keyword

[
  ":=" "==" "!=" "=~" "!~" "&&" "||" "+" "++" "/" "!" "=" "*" "$" "?" "@"
] @operator

["(" ")" "[" "]" "{" "}" "{{" "}}"] @punctuation.bracket
["," ":" "::"] @punctuation.delimiter
