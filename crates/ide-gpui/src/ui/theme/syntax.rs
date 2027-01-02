//! The colours of code: per theme, and per language where it has its own.

use super::*;

fn style(c: Hsla) -> serde_json::Value {
    serde_json::json!({ "color": hex(c) })
}

fn italic(c: Hsla) -> serde_json::Value {
    serde_json::json!({ "color": hex(c), "font_style": "italic" })
}

/// Editor syntax colours of a scheme (`--syn-*`).
struct Syn {
    keyword: u32,
    string: u32,
    ty: u32,
    plain: u32,
    property: u32,
    link: u32,
    number: u32,
    comment: u32,
    doc: u32,
    function: u32,
    attribute: u32,
    escape: u32,
    regex: u32,
    tag: u32,
    hint: u32,
    /// Unused symbols and inactive preprocessor branches (`--fg-unused`).
    unused: u32,
}

fn scheme(id: &str, red_green: bool) -> Syn {
    let (id, _, dark) = builtin(id);
    let mut syn = match id {
        "dark-hc" => Syn {
            keyword: 0xe8a885,
            string: 0x8ccc94,
            ty: 0xe3e4e8,
            plain: 0xe3e4e8,
            property: 0xe0a0d6,
            link: 0x8fb3ff,
            number: 0x4fd0dc,
            comment: 0xa5a9b0,
            doc: 0x8fb89c,
            function: 0x7cc0ff,
            attribute: 0xd6d17a,
            escape: 0xe8a885,
            regex: 0x6ad8e6,
            tag: 0xecd39a,
            hint: 0xccced3,
            unused: 0x8b8e95,
        },
        "solarized-light" | "solarized-dark" => {
            let (fg, comment) = if dark { (0x839496, 0x586e75) } else { (0x657b83, 0x93a1a1) };
            Syn {
                keyword: GREEN,
                string: CYAN,
                ty: YELLOW,
                plain: fg,
                property: BLUE,
                link: BLUE,
                number: CYAN,
                comment,
                doc: comment,
                function: BLUE,
                attribute: ORANGE,
                escape: RED,
                regex: CYAN,
                tag: BLUE,
                hint: fg,
                unused: comment,
            }
        }
        _ => {
            let p = |d: u32, l: u32| if dark { d } else { l };
            Syn {
                keyword: p(0xcf8e6d, 0x0033b3),
                string: p(0x6aab73, 0x067d17),
                ty: p(0xbcbec4, 0x080808),
                plain: p(0xbcbec4, 0x080808),
                property: p(0xc77dbb, 0x871094),
                link: p(0x548af7, 0x006dcc),
                number: p(0x2aacb8, 0x1750eb),
                comment: p(0x7a7e85, 0x8c8c8c),
                doc: p(0x5f826b, 0x8c8c8c),
                function: p(0x56a8f5, 0x00627a),
                attribute: p(0xb3ae60, 0x9e880d),
                escape: p(0xcf8e6d, 0x0037a6),
                regex: p(0x42c3d4, 0x264eff),
                tag: p(0xd5b778, 0x0033b3),
                hint: p(0x868a91, 0x73767c),
                unused: p(0x6f737a, 0x8c8c8c),
            }
        }
    };
    // The Islands schemes' red-green variants: no green-red and purple-blue pairs.
    if red_green && id == "dark" {
        // IDEA's keyword is #597cc2, a contrast of 4.2: a little lighter, it can be read.
        (syn.keyword, syn.string, syn.number, syn.property) = (0x6082c6, 0x94907f, 0x66a6ff, 0x828eba);
        (syn.function, syn.attribute, syn.escape) = (0xd9af6c, 0x66a6ff, 0x6082c6);
    } else if red_green && id == "light" {
        (syn.keyword, syn.string, syn.number, syn.property) = (0x00428c, 0x6a84db, 0x3777e6, 0x004b9f);
        (syn.function, syn.attribute) = (0x121314, 0x3381ff);
    }
    syn
}

/// The colours a scheme gives single languages: grammar name, highlight name, style.
type LanguageStyles = serde_json::Map<String, serde_json::Value>;

/// The parts of a documentation comment (`doctags`); the markup of the Solarized schemes keeps the comment's colour.
fn doc_tags(id: &str, keyword: u32, plain: u32) -> Vec<(&'static str, u32)> {
    let (tag, value, markup) = match id {
        "dark" => (0x67a37c, 0xabadb3, Some(0x68a67e)),
        "light" => (0x8c8c8c, 0x3d3d3d, Some(0x8c8c8c)),
        "dark-hc" => (0x8fcca3, 0xd2d4d9, Some(0x90c9a3)),
        _ => (keyword, plain, None),
    };
    let markup = markup.map(|color| ("comment.doc.markup", color));
    [("comment.doc.tag", tag), ("comment.doc.value", value)].into_iter().chain(markup).collect()
}

/// The styles of Kotlin DSLs (`KOTLIN_DSL_STYLE1` to `4` of IDEA, which are its `CUSTOM_KEYWORD1_ATTRIBUTES` to `4`), and
/// the parameters in the path of a route, which IDEA does not tell apart.
fn dsl(id: &str, red_green: bool) -> [(&'static str, u32); 5] {
    let [one, two, three, four, parameter] = match id {
        "dark" if red_green => [0x6082c6, 0x66a6ff, 0x0da19e, 0xb3ae60, 0x828eba],
        "light" if red_green => [0x00428c, 0x3777e6, 0x008080, 0x800000, 0x004b9f],
        "dark" => [0xcf8e6d, 0xc77dbb, 0x0da19e, 0xb3ae60, 0xc77dbb],
        "light" => [0x0033b3, 0x74118c, 0x008080, 0x800000, 0x871094],
        "dark-hc" => [0xe8a885, 0xe0a0d6, 0x4fd0cc, 0xd6d17a, 0xe0a0d6],
        _ => [GREEN, MAGENTA, CYAN, ORANGE, VIOLET],
    };
    [
        ("dsl.style1", one),
        ("dsl.style2", two),
        ("dsl.style3", three),
        ("dsl.style4", four),
        ("dsl.parameter", parameter),
    ]
}

/// What IntelliJ IDEA tells apart by resolving names, in Kotlin (`KotlinHighlightingColors`), its Gradle scripts and
/// Groovy: calls of extensions and of functions at the top level of a file, both `DEFAULT_STATIC_METHOD`; Groovy's static
/// methods; properties at the top level of a file and extensions, both `DEFAULT_STATIC_FIELD`; what a `var` declares; the
/// name of an argument; the braces of a lambda; the background of a smart cast (`KOTLIN_SMART_CAST_VALUE`).
fn resolved(id: &str, s: &Syn, red_green: bool) -> [(&'static str, serde_json::Value); 12] {
    let (function, argument) = match id {
        "dark" if !red_green => (0x57aaf7, 0x56c1d6),
        "light" if !red_green => (0x00627a, 0x4a86e8),
        "dark-hc" => (s.function, 0x7fd8ea),
        _ => (s.function, s.number),
    };
    let underlined = serde_json::json!({ "underline": true });
    let cast = h(match id {
        "light" => 0xdbffdb,
        "solarized-light" => 0xe3edc4,
        "solarized-dark" => 0x123f33,
        _ => 0x223c23,
    });
    [
        ("function.extension", italic(h(function))),
        ("function.package", italic(h(function))),
        // IDEA leaves calls of `suspend` functions plain; they are lost between coloured neighbours then.
        ("function.suspend", style(h(function))),
        ("function.static", italic(h(if id == "dark" && !red_green { 0xc77dba } else { s.plain }))),
        ("property.package", italic(h(s.property))),
        ("property.package.mutable", underlined.clone()),
        ("property.mutable", underlined.clone()),
        ("variable.mutable", underlined),
        ("variable.smartCast", serde_json::json!({ "background_color": hex(cast) })),
        ("property.smartCast", serde_json::json!({ "color": hex(h(s.property)), "background_color": hex(cast) })),
        ("argument.named", style(h(argument))),
        ("punctuation.lambda", serde_json::json!({ "font_weight": 700 })),
    ]
}

/// Kotlin's own: labels, and comments as the schemes have them.
fn kotlin(id: &str) -> LanguageStyles {
    let label = match id {
        "dark" => 0x32b8af,
        "light" => 0x4a86e8,
        "dark-hc" => 0x5fd8cf,
        _ => BLUE,
    };
    let mut out = LanguageStyles::new();
    out.insert("label".into(), style(h(label)));
    out.insert("comment.doc".into(), serde_json::json!({ "font_style": "italic" }));
    if id == "light" {
        out.insert("comment".into(), serde_json::json!({ "font_style": "italic" }));
    }
    out
}

/// The colour of Java's and Kotlin's type parameters; `None` keeps the type colour.
fn type_parameter(id: &str) -> Option<u32> {
    match id {
        "dark" => Some(0x16baac),
        "light" => Some(0x007e8a),
        "dark-hc" => Some(0x37cccc),
        _ => None,
    }
}

/// Rider's C# colours in its Islands Dark and Light schemes.
fn rider(dark: bool) -> LanguageStyles {
    let p = |d: u32, l: u32| h(if dark { d } else { l });
    let (keyword, text, member) = (p(0x6c95eb, 0x0f54d6), p(0xbdbdbd, 0x383838), p(0x66c3cc, 0x0093a1));
    let (method, ty, value_type) = (p(0x39cc9b, 0x00855f), p(0xc191ff, 0x6b2fba), p(0xe1bfff, 0x300073));
    let (string, comment) = (p(0xc9a26d, 0x8c6c41), p(0x85c46c, 0x248700));
    let mut out = LanguageStyles::new();
    let mut set = |names: &[&str], style: serde_json::Value| {
        names.iter().for_each(|n| _ = out.insert((*n).to_owned(), style.clone()));
    };
    set(&["keyword", "preproc", "boolean", "constant.builtin", "type.builtin"], style(keyword));
    set(&["variable", "variable.special", "embedded"], style(text));
    set(PUNCTUATION, style(text));
    set(&["type", "constructor", "attribute"], style(ty));
    set(&["type.enum", "type.struct", "enum"], style(value_type));
    set(&["constant"], serde_json::json!({ "color": hex(member), "font_weight": 700 }));
    set(&["property"], style(member));
    set(&["function", "function.call", "function.method", "function.macro"], style(method));
    set(&["number"], style(p(0xed94c0, 0xab2f6b)));
    set(&["string", "string.special"], style(string));
    set(&["string.escape"], style(p(0xd688d4, 0x941290)));
    set(&["comment", "comment.doc"], italic(comment));
    out
}

/// RustRover's Rust colours in the Islands Dark and Light schemes.
fn rust_rover(dark: bool) -> LanguageStyles {
    let p = |d: u32, l: u32| h(if dark { d } else { l });
    let (text, member, function) = (p(0xbcbec4, 0x080808), p(0xc77dbb, 0x871094), p(0x56a8f5, 0x00627a));
    let (ty, of_crate, parameter) = (p(0x86985d, 0xa04908), p(0x8d91dc, 0x835dda), p(0x20999d, 0x007e8a));
    let (own_macro, keyword) = (p(0x4eade5, 0xc27203), p(0xcf8e6d, 0x0033b3));
    let mut out = LanguageStyles::new();
    let mut set = |names: &[&str], style: serde_json::Value| {
        names.iter().for_each(|n| _ = out.insert((*n).to_owned(), style.clone()));
    };
    set(&["keyword", "boolean", "constant.builtin", "type.builtin"], style(keyword));
    set(&["variable", "variable.special"], style(text));
    set(&["variable.self", "variable.builtin"], style(p(0xd98eb3, 0x1c5dfe)));
    set(&["type", "constructor"], style(ty));
    set(&["type.enum"], italic(ty));
    set(&["type.trait", "type.namespace"], style(of_crate));
    set(&["type.parameter"], style(parameter));
    set(&["attribute.lifetime", "label"], italic(parameter));
    set(&["variable.mutable"], serde_json::json!({ "underline": true }));
    set(&["constant"], italic(member));
    set(&["constant.static"], style(p(0x9876aa, 0x871094)));
    set(&["constant.variant"], italic(p(0x6da1ab, 0x0e7fc5)));
    set(&["property"], style(member));
    set(&["function", "function.call", "function.method"], style(function));
    set(&["function.call.trait"], italic(function));
    set(&["function.macro", "function.call.macro"], style(own_macro));
    set(&["comment.doc"], italic(p(0x5f826b, 0x8c8c8c)));
    if !dark {
        set(&["comment"], italic(p(0x7a7e85, 0x8c8c8c)));
    }
    out
}

/// What the Islands schemes of IDEA colour in their own way in the other languages.
fn islands_languages(id: &str, red_green: bool, out: &mut LanguageStyles) {
    let (s, dark) = (scheme(id, red_green), id == "dark");
    let mut set = |languages: &[&str], names: &[&str], style: serde_json::Value| {
        for language in languages {
            let styles = out.entry(*language).or_insert_with(|| serde_json::json!({}));
            names.iter().for_each(|name| styles[*name] = style.clone());
        }
    };
    let (keyword, plain) = (style(h(s.keyword)), style(h(s.plain)));
    // IDEA colours neither constants nor built-in functions of Python.
    set(&["python"], &["constant", "function.builtin"], plain.clone());
    set(&["yaml", "toml", "properties"], &["property"], keyword.clone());
    set(&["toml"], &["type"], keyword);
    // Values keep the colours of their kind, which IDEA leaves plain.
    let number = style(h(s.number));
    set(&["yaml", "toml"], &["boolean", "constant.builtin"], number.clone());
    set(&["toml"], &["string.special"], number);
    // An option is no constant of the script.
    set(&["bash"], &["constant"], serde_json::json!({ "color": hex(h(s.property)), "font_style": "normal" }));
    set(&["yaml"], &["type"], plain.clone());
    // The open sources have no dark colours for Go's own names.
    set(&["go"], &["type.builtin", "function.builtin"], plain.clone());
    // `Int` is a class of Kotlin.
    set(&["kotlin"], &["type.builtin"], plain.clone());
    set(&["html", "xml"], &["attribute"], style(h(if dark { s.plain } else { 0x174ad4 })));
    if dark {
        set(
            &["html", "xml"],
            &["punctuation", "punctuation.bracket", "punctuation.delimiter", "constant"],
            style(h(s.tag)),
        );
    } else {
        set(&["html"], &["constant"], plain.clone());
    }
    let attribute = style(h(if dark { s.plain } else { 0x174ad4 }));
    set(&["xml"], &["property"], attribute);
    set(&["xml"], &["number", "string.special"], style(h(s.string)));
    set(&["markdown", "markdown_inline"], &["punctuation.special", "punctuation.list_marker"], style(h(s.keyword)));
    let static_function = if dark && !red_green { 0x57aaf7 } else { s.function };
    set(&["markdown", "markdown_inline"], &["link_uri"], italic(h(static_function)));
    let link = h(if dark { s.function } else { s.link });
    set(&["markdown", "markdown_inline"], &["link_text"], serde_json::json!({ "color": hex(link), "underline": true }));
    let call = style(h(s.function));
    let static_call = if dark { static_function } else { s.plain };
    set(&["java"], &["function.call.static"], italic(h(static_call)));
    set(&["java"], &["attribute.member"], if dark { plain } else { style(h(s.attribute)) });
    set(SCRIPT, &["function.call", "function.builtin"], call);
    if red_green {
        return;
    }
    let global = if dark { italic(h(0xc77dba)) } else { style(h(0x830091)) };
    set(SCRIPT, &["variable.builtin"], global);
    set(&["yaml"], &["label"], style(h(if dark { 0x32b8af } else { 0x0000e6 })));
    if dark {
        set(&["css"], &["string.special"], style(h(0x56a8f5)));
    }
    if !dark {
        set(&["properties"], &["property"], style(h(0x083080)));
        set(&["go"], &["boolean", "constant.builtin", "function.builtin", "type.builtin"], style(h(s.keyword)));
        for (name, color) in [
            ("constant", 0x871094),
            ("function", 0x286d73),
            ("function.call", 0x36666b),
            ("type", 0x336ecc),
            ("type.namespace", 0x805900),
        ] {
            set(&["go"], &[name], style(h(color)));
        }
    }
}

/// What the languages colour in their own way in a scheme. The red-green variants keep to their own colours.
fn language_styles(id: &str, red_green: bool) -> LanguageStyles {
    let mut java = LanguageStyles::new();
    let mut kotlin = kotlin(id);
    if let Some(color) = type_parameter(id) {
        java.insert("type.parameter".into(), style(h(color)));
        kotlin.insert("type.parameter".into(), style(h(color)));
    }
    java.insert("property.static".into(), serde_json::json!({ "font_style": "italic" }));
    for reassigned in ["variable.reassigned", "variable.parameter.reassigned"] {
        java.insert(reassigned.into(), serde_json::json!({ "underline": true }));
    }
    let mut out = LanguageStyles::new();
    // Keys and the names of tables, as the TOML plugin of IntelliJ IDEA has them.
    let keyword = style(h(scheme(id, red_green).keyword));
    let mut toml = LanguageStyles::new();
    toml.insert("property".into(), keyword.clone());
    toml.insert("type".into(), keyword);
    out.insert("toml".into(), toml.into());
    if id == "light" && !red_green {
        let mut groovy = LanguageStyles::new();
        groovy.insert("comment".into(), italic(h(scheme(id, red_green).comment)));
        out.insert("groovy".into(), groovy.into());
    }
    out.insert("java".into(), java.into());
    out.insert("kotlin".into(), kotlin.into());
    if matches!(id, "dark" | "light") {
        islands_languages(id, red_green, &mut out);
    }
    if !red_green && matches!(id, "dark" | "light") {
        out.insert("csharp".into(), rider(id == "dark").into());
        out.insert("rust".into(), rust_rover(id == "dark").into());
    }
    out
}

/// The highlight styles of a scheme for gpui-component.
pub(super) fn syntax(id: &str, red_green: bool) -> serde_json::Value {
    let s = scheme(id, red_green);
    let solarized = id.starts_with("solarized");
    let keyword = style(h(s.keyword));
    let string = style(h(s.string));
    let ty = style(h(s.ty));
    let plain = style(h(s.plain));
    let property = style(h(s.property));
    let link = style(h(s.link));
    let number = style(h(s.number));
    let islands = matches!(builtin(id).0, "dark" | "light");
    // Solarized sets `--syn-comment-style: italic`, as the Light scheme of IDEA has it.
    let comment = if solarized || builtin(id).0 == "light" { italic(h(s.comment)) } else { style(h(s.comment)) };
    let mut syntax = serde_json::json!({
        "attribute": style(h(s.attribute)),
        "boolean": if islands { keyword.clone() } else { number.clone() },
        "comment": comment,
        "comment.doc": if solarized || islands { italic(h(s.doc)) } else { style(h(s.doc)) },
        "comment.inactive": style(h(s.unused)),
        "constant": if islands { italic(h(s.property)) } else { property.clone() },
        "constructor": ty,
        "embedded": plain,
        "emphasis": { "font_style": "italic" },
        "emphasis.strong": { "font_weight": 700 },
        "enum": ty,
        "function": style(h(s.function)),
        "hint": style(h(s.hint)),
        "keyword": keyword,
        "label": plain,
        "link_text": link,
        "link_uri": link,
        "number": number,
        "operator": plain,
        "predictive": style(h(s.hint)),
        "preproc": keyword,
        "primary": plain,
        "property": property,
        "punctuation": plain,
        "punctuation.bracket": plain,
        "punctuation.delimiter": plain,
        "punctuation.list_marker": plain,
        "punctuation.special": plain,
        "string": string,
        "string.escape": style(h(s.escape)),
        "string.regex": style(h(s.regex)),
        "string.special": string,
        "string.special.symbol": string,
        "tag": style(h(s.tag)),
        "tag.doctype": comment,
        "text.literal": string,
        "title": italic(h(if builtin(id).2 && !islands { s.keyword } else { s.property })),
        "type": ty,
        "variable": plain,
        "variable.special": plain,
        "variant": ty,
    });
    // IDEA's keyword covers the primitive types.
    if islands {
        syntax["type.builtin"] = keyword.clone();
    }
    for (name, color) in doc_tags(id, s.keyword, s.plain) {
        syntax[name] = if islands { italic(h(color)) } else { style(h(color)) };
    }
    for (name, color) in dsl(id, red_green) {
        syntax[name] = style(h(color));
    }
    for (name, style) in resolved(id, &s, red_green) {
        syntax[name] = style;
    }
    if id == "light" {
        syntax["comment.doc.tag"]["underline"] = true.into();
        syntax["comment.doc.markup"]["background"] = hex(h(0xe2ffe2)).into();
    }
    syntax["languages"] = language_styles(id, red_green).into();
    syntax
}

pub(super) const PUNCTUATION: &[&str] = &[
    "operator",
    "punctuation",
    "punctuation.bracket",
    "punctuation.delimiter",
    "punctuation.list_marker",
    "punctuation.special",
];

/// The Color Scheme attributes the editor draws: their stable id (the key of `editor.colorOverrides`),
/// their name in the settings, and the highlight names they colour.
pub const ATTRIBUTES: &[(&str, &str, &[&str])] = &[
    ("text", "Default text", &[]),
    ("keyword", "Keyword", &["keyword", "preproc"]),
    ("literalKeyword", "Literal keyword", &["boolean"]),
    ("identifier", "Identifiers › Local variable", &["variable", "variable.special"]),
    ("constant", "Identifiers › Constant", &["constant"]),
    ("field", "Identifiers › Instance field", &["property"]),
    ("functionDeclaration", "Identifiers › Function", &["function"]),
    ("className", "Classes › Class name", &["type", "constructor", "enum", "variant"]),
    ("number", "Number", &["number"]),
    ("string", "String › String text", &["string", "string.special", "string.special.symbol", "text.literal"]),
    ("escape", "String › Valid escape sequence", &["string.escape"]),
    ("lineComment", "Comments › Line comment", &["comment"]),
    ("docComment", "Comments › Doc comment", &["comment.doc"]),
    ("metadata", "Metadata", &["attribute"]),
    ("operator", "Braces and Operators", PUNCTUATION),
    ("markupTag", "Markup › Tag", &["tag"]),
    ("mdHeading", "Markdown › Heading", &["title"]),
    ("mdLink", "Markdown › Link", &["link_text", "link_uri"]),
    ("regexp", "Regular expression", &["string.regex"]),
];

const CSHARP: &[&str] = &["csharp"];

const JAVA: &[&str] = &["java"];

const JSON: &[&str] = &["json"];

const KOTLIN: &[&str] = &["kotlin"];

const RUST: &[&str] = &["rust"];

const SCRIPT: &[&str] = &["javascript", "typescript", "tsx"];

/// The attributes of one language: their stable id, their name, the grammars they apply to, and the highlight
/// names they colour there. Unset, they keep the colour of the attribute they are a part of.
pub const LANGUAGE_ATTRIBUTES: &[(&str, &str, &[&str], &[&str])] = &[
    ("csharp.controlFlowKeyword", "Keyword › Control flow keyword", CSHARP, &["keyword.control"]),
    ("csharp.predefinedKeyword", "Classes › Predefined type", CSHARP, &["keyword.type", "type.builtin"]),
    ("csharp.interface", "Classes › Interface name", CSHARP, &["type.interface"]),
    ("csharp.enum", "Classes › Enum name", CSHARP, &["type.enum"]),
    ("csharp.struct", "Classes › Struct name", CSHARP, &["type.struct"]),
    ("csharp.typeParameter", "Classes › Type parameter", CSHARP, &["type.parameter"]),
    ("java.interface", "Classes › Interface name", JAVA, &["type.interface"]),
    ("java.abstractClass", "Classes › Abstract class name", JAVA, &["type.abstract"]),
    ("java.enum", "Classes › Enum name", JAVA, &["type.enum"]),
    // IDEA's Kotlin type parameter falls back to Java's.
    ("java.typeParameter", "Classes › Type parameter", &["java", "kotlin"], &["type.parameter"]),
    ("java.instanceField", "Class Fields › Instance field", JAVA, &["property"]),
    ("java.instanceFinalField", "Class Fields › Instance final field", JAVA, &["property.final"]),
    ("java.staticField", "Class Fields › Static field", JAVA, &["property.static"]),
    ("java.staticFinalField", "Class Fields › Constant (static final field)", JAVA, &["property.static.final"]),
    ("java.reassignedLocal", "Variables › Reassigned local variable", JAVA, &["variable.reassigned"]),
    ("java.reassignedParameter", "Parameters › Reassigned parameter", JAVA, &["variable.parameter.reassigned"]),
    ("javascript.exportedVariable", "Identifiers › Exported variable", SCRIPT, &["variable.exported"]),
    ("jsonBraces", "Braces", JSON, &["punctuation.brace"]),
    ("jsonBrackets", "Brackets", JSON, &["punctuation.square"]),
    ("jsonColon", "Colon", JSON, &["punctuation.colon"]),
    ("jsonComma", "Comma", JSON, &["punctuation.comma"]),
    ("jsonKeyword", "Keyword", JSON, &["boolean", "constant.builtin"]),
    ("jsonNumber", "Number", JSON, &["number"]),
    ("jsonPropertyKey", "Property key", JSON, &["property"]),
    ("jsonString", "String", JSON, &["string"]),
    ("jsonValidEscape", "Valid escape sequence", JSON, &["string.escape"]),
    ("jsonInvalidEscape", "Invalid escape sequence", JSON, &["string.escape.invalid"]),
    ("kotlin.dslStyle1", "DSL › Style 1", KOTLIN, &["dsl.style1"]),
    ("kotlin.dslStyle2", "DSL › Style 2", KOTLIN, &["dsl.style2"]),
    ("kotlin.dslStyle3", "DSL › Style 3", KOTLIN, &["dsl.style3"]),
    ("kotlin.dslStyle4", "DSL › Style 4", KOTLIN, &["dsl.style4"]),
    ("kotlin.pathParameter", "DSL › Path parameter", KOTLIN, &["dsl.parameter"]),
    ("kotlin.extensionFunctionCall", "Functions › Extension function call", KOTLIN, &["function.extension"]),
    ("kotlin.packageFunctionCall", "Functions › Package-level function call", KOTLIN, &["function.package"]),
    ("kotlin.suspendFunctionCall", "Functions › Suspend function call", KOTLIN, &["function.suspend"]),
    ("kotlin.packageProperty", "Properties and Variables › Package-level property", KOTLIN, &["property.package"]),
    ("kotlin.mutableVariable", "Properties and Variables › Var", KOTLIN, &["variable.mutable", "property.mutable"]),
    (
        "kotlin.smartCast",
        "Properties and Variables › Smart-cast value",
        KOTLIN,
        &["variable.smartCast", "property.smartCast"],
    ),
    ("kotlin.namedArgument", "Named argument", KOTLIN, &["argument.named"]),
    ("kotlin.label", "Label", KOTLIN, &["label"]),
    ("kotlin.lambdaBraces", "Lambda braces and arrow", KOTLIN, &["punctuation.lambda"]),
    ("kotlin.typeParameter", "Classes › Type parameter", KOTLIN, &["type.parameter"]),
    ("rust.macro", "Functions › Macro", RUST, &["function.call.macro", "function.macro"]),
    ("rust.self", "Parameters › Self parameter", RUST, &["variable.self", "variable.builtin"]),
    ("rust.enum", "Types › Enum", RUST, &["type.enum"]),
    ("rust.enumVariant", "Types › Enum variant", RUST, &["constant.variant"]),
    ("rust.trait", "Types › Trait", RUST, &["type.trait"]),
    ("rust.typeParameter", "Types › Type parameter", RUST, &["type.parameter"]),
    ("rust.mutable", "Variables › Mutable variable", RUST, &["variable.mutable"]),
    ("rust.lifetime", "Lifetime", RUST, &["attribute.lifetime", "label"]),
];
