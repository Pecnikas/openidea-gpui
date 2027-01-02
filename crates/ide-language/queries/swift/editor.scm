; What the grammar's own query leaves plain or tells apart too little, added after it: the last pattern wins.

; Attributes anywhere: property wrappers (`@State`), macros (`@Observable`, `@Test`), `@escaping`, `@available`.
(attribute "@" @attribute)
(attribute (user_type (type_identifier) @attribute))
; `@escaping` and `@autoclosure` are one token to the grammar, as `inout` is.
((parameter_modifier) @attribute (#match? @attribute "^@"))

; `#expect(…)`, `#Preview { … }`, `#Predicate<T> { … }`: macros, as the attributes above are
(macro_invocation "#" @attribute (simple_identifier) @attribute)
(macro_declaration (simple_identifier) @attribute)

[(self_expression) (super_expression)] @keyword
(init_declaration "init" @keyword)

; `Text("…")` makes a value of a type; the assertions of XCTest are functions in spite of their names.
((call_expression . (simple_identifier) @type)
  (#match? @type "^[A-Z]"))
((call_expression . (simple_identifier) @function.call)
  (#match? @function.call "^(XCT[A-Z]|CGRect(Make|Get)|NS[A-Z]+Log$)"))

(enum_entry name: (simple_identifier) @constant)

; The code inside a string, and what opens and closes it.
(line_string_literal ["\\(" ")"] @string.escape)
(multi_line_string_literal ["\\(" ")"] @string.escape)
(raw_str_interpolation [(raw_str_interpolation_start) ")"] @string.escape)
