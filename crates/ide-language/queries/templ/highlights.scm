; templ highlighting: the Go grammar's nodes and the markup (our captures). Later patterns win.

(identifier) @variable
(package_identifier) @variable
(field_identifier) @property
(type_identifier) @type
(comment) @comment
(element_comment) @comment
[(interpreted_string_literal) (raw_string_literal) (rune_literal)] @string
(escape_sequence) @string.escape
[(int_literal) (float_literal) (imaginary_literal)] @number
[(true) (false) (nil) (iota)] @constant.builtin

(call_expression function: (identifier) @function.call)
(call_expression function: (selector_expression field: (field_identifier) @function.call))
(function_declaration name: (identifier) @function)
(method_declaration name: (field_identifier) @function)

["break" "case" "chan" "const" "continue" "default" "defer" "else" "fallthrough" "for" "func" "go" "goto" "if"
 "import" "interface" "map" "package" "range" "return" "select" "struct" "switch" "type" "var"
 "templ" "css" "script"] @keyword

(component_declaration name: (component_identifier) @function)
(component_import name: (component_identifier) @function.call)
(css_declaration name: (css_identifier) @function)
(css_property name: (css_property_name) @property)
(css_property value: (css_property_value) @string)
"@" @operator

[(tag_start) (tag_end) (self_closing_tag) (style_tag_start) (style_tag_end) (self_closing_style_tag)] @punctuation
(element_identifier) @tag
(attribute name: (attribute_name) @attribute)
(attribute value: (quoted_attribute_value) @string)
