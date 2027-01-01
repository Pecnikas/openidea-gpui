; OpenIDEA: the roles the grammar tells apart, before the conventions below: the first pattern of a node names it.

((type_identifier) @keyword (#eq? @keyword "Self"))
((identifier) @keyword (#eq? @keyword "Self"))

(type_parameter name: (type_identifier) @type.parameter)
(const_parameter name: (identifier) @constant)
(enum_item name: (type_identifier) @type.enum)
(enum_variant name: (identifier) @constant.variant)
(static_item name: (identifier) @constant.static)
(const_item name: (identifier) @constant)
(mod_item name: (identifier) @type.namespace)

(trait_item name: (type_identifier) @type.trait)
(impl_item trait: (type_identifier) @type.trait)
(impl_item trait: (generic_type type: (type_identifier) @type.trait))
(impl_item trait: (scoped_type_identifier name: (type_identifier) @type.trait))
(impl_item trait: (generic_type type: (scoped_type_identifier name: (type_identifier) @type.trait)))
(trait_bounds (type_identifier) @type.trait)
(trait_bounds (generic_type type: (type_identifier) @type.trait))
(trait_bounds (scoped_type_identifier name: (type_identifier) @type.trait))
(trait_bounds (generic_type type: (scoped_type_identifier name: (type_identifier) @type.trait)))
(dynamic_type trait: (type_identifier) @type.trait)
(dynamic_type trait: (generic_type type: (type_identifier) @type.trait))
(dynamic_type trait: (scoped_type_identifier name: (type_identifier) @type.trait))
(dynamic_type trait: (generic_type type: (scoped_type_identifier name: (type_identifier) @type.trait)))
(abstract_type trait: (type_identifier) @type.trait)
(abstract_type trait: (generic_type type: (type_identifier) @type.trait))
(abstract_type trait: (scoped_type_identifier name: (type_identifier) @type.trait))
(abstract_type trait: (generic_type type: (scoped_type_identifier name: (type_identifier) @type.trait)))
(bounded_type (type_identifier) @type.trait)
(bounded_type (generic_type type: (type_identifier) @type.trait))

(attribute_item ["#" "[" "]"] @attribute)
(inner_attribute_item ["#" "!" "[" "]"] @attribute)

; `#[derive(Debug, Parser)]`: the traits of the standard library, and macros.
((attribute
  (identifier) @attribute
  arguments: (token_tree (identifier) @type.trait))
 (#eq? @attribute "derive")
 (#any-of? @type.trait "Clone" "Copy" "Debug" "Default" "Eq" "Hash" "Ord" "PartialEq" "PartialOrd"))
((attribute
  (identifier) @attribute
  arguments: (token_tree (identifier) @function.macro))
 (#eq? @attribute "derive")
 (#match? @function.macro "^[A-Z]")
 (#not-any-of? @function.macro
  "Clone" "Copy" "Debug" "Default" "Eq" "Hash" "Ord" "PartialEq" "PartialOrd"))

; The variants of the prelude, and the last name of `Enum::Variant`.
((identifier) @constant.variant (#any-of? @constant.variant "Some" "None" "Ok" "Err"))
((scoped_identifier
  path: (identifier) @type
  name: (identifier) @constant.variant)
 (#match? @type "^[A-Z]")
 (#not-eq? @type "Self")
 (#match? @constant.variant "^[A-Z][A-Za-z0-9]*[a-z][A-Za-z0-9]*$"))
((scoped_identifier
  path: (identifier) @keyword
  name: (identifier) @constant.variant)
 (#eq? @keyword "Self")
 (#match? @constant.variant "^[A-Z][A-Za-z0-9]*[a-z][A-Za-z0-9]*$"))

; Modules in front of `::`.
((scoped_identifier path: (identifier) @type.builtin)
 (#any-of? @type.builtin
  "u8" "u16" "u32" "u64" "u128" "usize" "i8" "i16" "i32" "i64" "i128" "isize" "f32" "f64" "bool" "char" "str"))
((scoped_identifier path: (identifier) @type.namespace) (#match? @type.namespace "^[a-z_]"))
((scoped_identifier path: (scoped_identifier name: (identifier) @type.namespace))
 (#match? @type.namespace "^[a-z_]"))
((scoped_type_identifier path: (identifier) @type.namespace) (#match? @type.namespace "^[a-z_]"))
((scoped_type_identifier path: (scoped_identifier name: (identifier) @type.namespace))
 (#match? @type.namespace "^[a-z_]"))
((scoped_use_list path: (identifier) @type.namespace) (#match? @type.namespace "^[a-z_]"))
((scoped_use_list path: (scoped_identifier name: (identifier) @type.namespace))
 (#match? @type.namespace "^[a-z_]"))

; Identifiers

(type_identifier) @type
(primitive_type) @type.builtin
(field_identifier) @property

; Identifier conventions

; Assume all-caps names are constants
((identifier) @constant
 (#match? @constant "^[A-Z][A-Z\\d_]+$"))

; Assume uppercase names are enum constructors
((identifier) @constructor
 (#match? @constructor "^[A-Z]"))

; Assume that uppercase names in paths are types
((scoped_identifier
  path: (identifier) @type)
 (#match? @type "^[A-Z]")
 (#not-eq? @type "Self"))
((scoped_identifier
  path: (scoped_identifier
    name: (identifier) @type))
 (#match? @type "^[A-Z]"))
((scoped_type_identifier
  path: (identifier) @type)
 (#match? @type "^[A-Z]")
 (#not-eq? @type "Self"))
((scoped_type_identifier
  path: (scoped_identifier
    name: (identifier) @type))
 (#match? @type "^[A-Z]"))

; Assume all qualified names in struct patterns are enum constructors. (They're
; either that, or struct names; highlighting both as constructors seems to be
; the less glaring choice of error, visually.)
(struct_pattern
  type: (scoped_type_identifier
    name: (type_identifier) @constructor))

; Function calls

; `Some(…)` and `Point(…)` are no functions.
((call_expression
  function: (identifier) @function.call)
 (#match? @function.call "^[a-z_]"))
(call_expression
  function: (field_expression
    field: (field_identifier) @function.method))
((call_expression
  function: (scoped_identifier
    "::"
    name: (identifier) @function.call))
 (#match? @function.call "^[a-z_]"))

(generic_function
  function: (identifier) @function.call)
(generic_function
  function: (scoped_identifier
    name: (identifier) @function.call))
(generic_function
  function: (field_expression
    field: (field_identifier) @function.method))

(macro_invocation
  macro: (identifier) @function.macro
  "!" @function.macro)
(macro_invocation
  macro: (scoped_identifier
    name: (identifier) @function.macro)
  "!" @function.macro)
(macro_definition name: (identifier) @function.macro)
(metavariable) @variable

; Function definitions

(function_item (identifier) @function)
(function_signature_item (identifier) @function)

; By the text: the marks of a comment are children, and a pattern with a child comes after one without.
((line_comment) @comment.doc (#match? @comment.doc "^//(/([^/]|$)|!)"))
((block_comment) @comment.doc (#match? @comment.doc "^/\\*([*][^*/]|!)"))

[
  (line_comment)
  (block_comment)
] @comment

"(" @punctuation.bracket
")" @punctuation.bracket
"[" @punctuation.bracket
"]" @punctuation.bracket
"{" @punctuation.bracket
"}" @punctuation.bracket

(type_arguments
  "<" @punctuation.bracket
  ">" @punctuation.bracket)
(type_parameters
  "<" @punctuation.bracket
  ">" @punctuation.bracket)

"::" @punctuation.delimiter
":" @punctuation.delimiter
"." @punctuation.delimiter
"," @punctuation.delimiter
";" @punctuation.delimiter

(parameter (identifier) @variable.parameter)

(lifetime) @attribute.lifetime
(label) @attribute.lifetime

"as" @keyword
"async" @keyword
"await" @keyword
"break" @keyword
"const" @keyword
"continue" @keyword
"default" @keyword
"dyn" @keyword
"else" @keyword
"enum" @keyword
"extern" @keyword
"fn" @keyword
"for" @keyword
"gen" @keyword
"if" @keyword
"impl" @keyword
"in" @keyword
"let" @keyword
"loop" @keyword
"macro_rules!" @keyword
"match" @keyword
"mod" @keyword
"move" @keyword
"pub" @keyword
"raw" @keyword
"ref" @keyword
"return" @keyword
"static" @keyword
"struct" @keyword
"trait" @keyword
"type" @keyword
"union" @keyword
"unsafe" @keyword
"use" @keyword
"where" @keyword
"while" @keyword
"yield" @keyword
(crate) @keyword
(mutable_specifier) @keyword
(use_list (self) @keyword)
(scoped_use_list (self) @keyword)
(scoped_identifier (self) @keyword)
(super) @keyword

(self) @variable.builtin

(char_literal) @string
(string_literal) @string
(raw_string_literal) @string

(boolean_literal) @constant.builtin
(integer_literal) @number
(float_literal) @number

(escape_sequence) @string.escape

(try_expression "?" @keyword)

(attribute_item) @attribute
(inner_attribute_item) @attribute

"*" @operator
"&" @operator
