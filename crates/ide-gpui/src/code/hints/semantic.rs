//! Semantic tokens: what the language server says a name is, over the colours of the grammar.

use super::*;

pub(crate) const TOKEN_TYPES: [&str; 43] = [
    "keyword",
    "comment",
    "string",
    "number",
    "operator",
    "type",
    "function",
    "property",
    "variable",
    "constant",
    "function.call",
    // clangd's inactive preprocessor branches (`comment` tokens in C-family files), greyed out as CLion does.
    "comment.inactive",
    "comment.doc",
    // Finer kinds of the languages `refined` knows; a theme without a colour of their own shows the kind before the dot.
    "keyword.control",
    "keyword.type",
    "type.abstract",
    "type.enum",
    "type.interface",
    "type.namespace",
    "type.parameter",
    "type.struct",
    "type.trait",
    "type.builtin",
    "property.final",
    "property.static",
    "property.static.final",
    "variable.exported",
    "variable.reassigned",
    "variable.parameter.reassigned",
    "variable.self",
    "constant.static",
    "constant.variant",
    "function.call.macro",
    "function.call.trait",
    "attribute",
    "attribute.lifetime",
    "string.escape",
    "variable.mutable",
    "variable.builtin",
    "constant.builtin",
    "function.builtin",
    "function.call.static",
    "attribute.member",
];

/// What the highlighting knows of a file besides the server's tokens.
#[derive(Clone, Default)]
pub struct FileKind {
    /// The editor's grammar (`crate::edit::paint::syntax::grammar_of`).
    pub grammar: String,
    /// `comment` tokens are inactive code.
    pub c_family: bool,
    pub roles: std::sync::Arc<ide_language::VariableRoles>,
}

/// One token of the server, by the names of its legend.
pub(crate) struct Token<'a> {
    pub kind: &'a str,
    pub modifiers: &'a dyn Fn(&str) -> bool,
    /// The text the token starts with, longer than any name `refined` looks for.
    pub word: &'a str,
    /// Line and UTF-16 column.
    pub at: (u32, u32),
}

const CSHARP_TYPES: &[&str] = &[
    "bool", "byte", "char", "decimal", "double", "dynamic", "float", "int", "long", "nint", "nuint", "object", "sbyte",
    "short", "string", "uint", "ulong", "ushort",
];

const CSHARP_CONTROL: &[&str] = &[
    "if", "else", "for", "foreach", "while", "switch", "case", "return", "break", "continue", "throw", "try", "catch",
    "finally", "yield", "goto",
];

/// The kinds JetBrains' IDE for a language tells apart: Rider's C#, IDEA's Java and Kotlin, RustRover's Rust and
/// WebStorm's exported variables. `None` leaves the token to the common kinds.
fn refined(t: &Token<'_>, file: &FileKind) -> Option<&'static str> {
    use ide_language::VariableRole::{Exported, ReassignedLocal, ReassignedParameter};
    let is = t.modifiers;
    let role = || file.roles.get(&t.at).copied();
    Some(match (file.grammar.as_str(), t.kind) {
        // csharp-ls and Roslyn send these words as keywords or as the type they name.
        ("csharp", "keyword" | "type" | "class" | "struct" | "interface" | "enum" | "builtinType")
            if CSHARP_TYPES.contains(&t.word) =>
        {
            "keyword.type"
        }
        ("csharp", "keyword") if CSHARP_CONTROL.contains(&t.word) => "keyword.control",
        ("java", "class" | "enum" | "record") if is("constructor") && is("declaration") => "function",
        ("csharp" | "java", "interface") => "type.interface",
        ("csharp" | "java" | "rust", "enum") => "type.enum",
        ("csharp", "struct") => "type.struct",
        ("csharp" | "java" | "kotlin" | "rust", "typeParameter") => "type.parameter",
        ("java", "class") if is("abstract") => "type.abstract",
        // IDEA colours an enum constant as the `static final` field it is.
        ("java", "enumMember") => "property.static.final",
        ("java", "property") => match (is("static"), is("readonly")) {
            (true, true) => "property.static.final",
            (true, false) => "property.static",
            (false, true) => "property.final",
            (false, false) => "property",
        },
        ("java", "recordComponent") => "property",
        ("java", "annotationMember") => "attribute.member",
        ("java", "method") if is("static") && !is("declaration") => "function.call.static",
        ("java", "variable" | "parameter") => match role()? {
            ReassignedLocal => "variable.reassigned",
            ReassignedParameter => "variable.parameter.reassigned",
            Exported => return None,
        },
        ("go", "namespace") => "type.namespace",
        ("go", "type") if is("defaultLibrary") => "type.builtin",
        ("go", "function") if is("defaultLibrary") => "function.builtin",
        ("go", "variable") if is("defaultLibrary") => "constant.builtin",
        ("go", "variable") if is("readonly") => "constant",
        // `console` and `document`; the names of classes keep the colour of a type.
        ("javascript" | "typescript" | "tsx", "variable")
            if is("defaultLibrary") && t.word.starts_with(|c: char| c.is_lowercase()) =>
        {
            "variable.builtin"
        }
        // The server marks what is declared inside a function `local`: the rest belongs to the module.
        ("javascript" | "typescript" | "tsx", "variable")
            if !is("local") && !is("defaultLibrary") && role() == Some(Exported) =>
        {
            "variable.exported"
        }
        ("rust", "macro") => "function.call.macro",
        ("rust", "derive") if is("defaultLibrary") => "type.trait",
        ("rust", "derive") => "function.call.macro",
        // The names and operators of an attribute have one colour, its derives their own.
        ("rust", "keyword" | "operator" | "decorator" | "namespace") if is("attribute") => "attribute",
        ("rust", "selfParameter") => "variable.self",
        ("rust", "selfTypeKeyword") => "keyword",
        ("rust", "enumMember") => "constant.variant",
        ("rust", "interface") => "type.trait",
        ("rust", "namespace") => "type.namespace",
        ("rust", "typeAlias" | "union") => "type",
        ("rust", "builtinType") => "type.builtin",
        ("rust", "const" | "constParameter") => "constant",
        ("rust", "static") => "constant.static",
        ("rust", "lifetime" | "label") => "attribute.lifetime",
        ("rust", "attribute" | "attributeBracket" | "builtinAttribute" | "deriveHelper") => "attribute",
        ("rust", "comment") if is("documentation") => "comment.doc",
        ("rust", "function" | "method") if is("trait") && !is("declaration") => "function.call.trait",
        ("rust", "formatSpecifier" | "escapeSequence") => "string.escape",
        // `b'a'`, which is a number to the server.
        ("rust", "number") if t.word.starts_with("b'") => "string",
        ("rust", "operator") if t.word == "?" => "keyword",
        ("rust", "variable" | "parameter") if is("mutable") => "variable.mutable",
        // The code of a documentation example keeps nothing of the comment's colour.
        ("rust", "generic" | "punctuation") if is("injected") && !t.word.trim().is_empty() => "variable",
        _ => return None,
    })
}

/// The highlight of a token, an index into [`TOKEN_TYPES`]; `None` leaves the text to the syntax highlighting.
pub(crate) fn token_name(t: &Token<'_>, file: &FileKind) -> Option<usize> {
    // gopls and rust-analyzer name whole strings, which would cover the colours of the language in them.
    if matches!(file.grammar.as_str(), "go" | "rust") && t.kind == "string" {
        return None;
    }
    // The grammar tells the value `self` from the module, and `macro_rules!` from the `!` of a call.
    if file.grammar == "rust" && (t.kind == "selfKeyword" || (t.kind == "macro" && t.word == "!")) {
        return None;
    }
    // kotlin-lsp calls `in`, `is` and infix functions operators: they keep what the grammar knows them as.
    if file.grammar == "kotlin" && t.kind == "operator" && t.word.starts_with(char::is_alphabetic) {
        return None;
    }
    let declaration = (t.modifiers)("declaration") || (t.modifiers)("definition");
    let c_family = file.c_family;
    let name = refined(t, file).or_else(|| common(t.kind, declaration, c_family))?;
    TOKEN_TYPES.iter().position(|known| *known == name)
}

fn common(lsp_type: &str, declaration: bool, c_family: bool) -> Option<&'static str> {
    Some(match lsp_type {
        "keyword" | "modifier" => "keyword",
        "comment" if c_family => "comment.inactive",
        "comment" => "comment",
        "string" | "regexp" => "string",
        "number" => "number",
        "operator" => "operator",
        "class" | "struct" | "enum" | "interface" | "type" | "typeParameter" | "namespace" | "builtinType" => "type",
        "decorator" => "attribute",
        "function" | "method" if declaration => "function",
        "function" | "method" | "macro" => "function.call",
        "property" | "field" => "property",
        "variable" | "parameter" | "selfKeyword" => "variable",
        "enumMember" => "constant",
        _ => return None,
    })
}

/// The highlight of the host token `t` (`[line, utf16 col, utf16 len, type, modifiers]`) whose text is `word`.
pub(crate) fn host_token_name(
    t: &[u32; 5],
    types: &[String],
    modifiers: &[String],
    word: &str,
    file: &FileKind,
) -> Option<usize> {
    let has = |name: &str| modifiers.iter().take(32).enumerate().any(|(i, m)| m == name && t[4] >> i & 1 == 1);
    token_name(&Token { kind: types.get(t[3] as usize)?, modifiers: &has, word, at: (t[0], t[1]) }, file)
}

/// Host tokens (absolute `[line, utf16 col, utf16 len, type, modifiers]`) as the kit's delta encoding in
/// character columns. `line` yields the text of a line.
pub fn delta_tokens(
    data: &[u32],
    types: &[String],
    modifiers: &[String],
    file: &FileKind,
    line: impl Fn(u32) -> String,
) -> Vec<lsp_types::SemanticToken> {
    let (mut out, mut prev) = (Vec::with_capacity(data.len() / 5), (0u32, 0u32));
    let mut cached: Option<(u32, String)> = None;
    for t in data.as_chunks::<5>().0 {
        if cached.as_ref().is_none_or(|(l, _)| *l != t[0]) {
            cached = Some((t[0], line(t[0])));
        }
        let text = &cached.as_ref().expect("set above").1;
        let (from, to) = (utf16_to_byte(text, t[1]), utf16_to_byte(text, t[1] + t[2]));
        let word = text.get(from..to).unwrap_or_default();
        let Some(kind) = host_token_name(t, types, modifiers, word, file) else { continue };
        let chars = |byte: usize| text[..byte].chars().count() as u32;
        let (start, end) = (chars(from), chars(to));
        if end <= start {
            continue;
        }
        let (dl, ds) = if t[0] == prev.0 { (0, start.saturating_sub(prev.1)) } else { (t[0] - prev.0, start) };
        out.push(lsp_types::SemanticToken {
            delta_line: dl,
            delta_start: ds,
            length: end - start,
            token_type: kind as u32,
            token_modifiers_bitset: 0,
        });
        prev = (t[0], start);
    }
    out
}

/// The highlight of a token of a language inside a string.
pub(crate) fn embedded_name(kind: ide_language::SyntaxHighlightKind) -> &'static str {
    use ide_language::SyntaxHighlightKind as K;
    match kind {
        K::Keyword => "keyword",
        K::Comment => "comment",
        K::Number => "number",
        K::Operator => "operator",
        K::Property => "property",
        K::FunctionCall => "function.call",
        K::Attribute => "attribute",
        K::Escape => "string.escape",
        K::Regexp => "string.regex",
        _ => "variable",
    }
}

/// The languages inside a Java file's annotation strings as absolute `(line, first column, length, highlight)`, in
/// characters.
fn embedded_tokens(syntax: &ide_language::Syntax, text: &Rope) -> Vec<[u32; 4]> {
    let full = text.to_string();
    let found = syntax.java_embedded(&full).into_iter().filter_map(|(range, kind)| {
        let name = embedded_name(kind);
        let highlight = TOKEN_TYPES.iter().position(|known| *known == name)?;
        let line = full[..range.start].rfind('\n').map_or(0, |at| at + 1);
        let row = text.offset_to_point(range.start).row;
        let chars = |r: Range<usize>| full[r].chars().count() as u32;
        Some([row as u32, chars(line..range.start), chars(range.clone()), highlight as u32])
    });
    found.collect()
}

/// `tokens` with `embedded` in place of the ones they overlap.
fn with_embedded(tokens: Vec<lsp_types::SemanticToken>, embedded: &[[u32; 4]]) -> Vec<lsp_types::SemanticToken> {
    if embedded.is_empty() {
        return tokens;
    }
    let (mut line, mut start) = (0, 0);
    let absolute = tokens.into_iter().map(|t| {
        start = if t.delta_line == 0 { start + t.delta_start } else { t.delta_start };
        line += t.delta_line;
        [line, start, t.length, t.token_type]
    });
    let free = |t: &[u32; 4]| {
        let next = embedded.partition_point(|e| (e[0], e[1] + e[2]) <= (t[0], t[1]));
        embedded.get(next).is_none_or(|e| (e[0], e[1]) >= (t[0], t[1] + t[2]))
    };
    let mut all: Vec<[u32; 4]> = absolute.filter(free).chain(embedded.iter().copied()).collect();
    all.sort_unstable();
    let mut prev = (0, 0);
    all.into_iter()
        .map(|[line, start, length, token_type]| {
            let delta_start = if line == prev.0 { start - prev.1 } else { start };
            let delta_line = line - prev.0;
            prev = (line, start);
            lsp_types::SemanticToken { delta_line, delta_start, length, token_type, token_modifiers_bitset: 0 }
        })
        .collect()
}

/// `tokens` without those on the words the editor paints itself (`paintedhl.rs`): a server knows them as functions only.
pub(super) fn without_painted(
    tokens: Vec<lsp_types::SemanticToken>,
    painted: &[[u32; 3]],
) -> Vec<lsp_types::SemanticToken> {
    if painted.is_empty() {
        return tokens;
    }
    let (mut line, mut start, mut next, mut prev) = (0, 0, 0, (0, 0));
    let mut out = Vec::with_capacity(tokens.len());
    for t in tokens {
        start = if t.delta_line == 0 { start + t.delta_start } else { t.delta_start };
        line += t.delta_line;
        while painted.get(next).is_some_and(|p| (p[0], p[1] + p[2]) <= (line, start)) {
            next += 1;
        }
        // One that reaches over several words, such as the string of a path, has the colour of its grammar then.
        if painted.get(next).is_some_and(|p| (p[0], p[1]) < (line, start + t.length)) {
            continue;
        }
        let delta_start = if line == prev.0 { start - prev.1 } else { start };
        out.push(lsp_types::SemanticToken { delta_line: line - prev.0, delta_start, ..t });
        prev = (line, start);
    }
    out
}

/// `types` without the one clangd reports inactive code as: that code keeps its syntax colours.
pub(super) fn without_comments(types: &[String]) -> Vec<String> {
    types.iter().map(|t| if t == "comment" { String::new() } else { t.clone() }).collect()
}

pub struct Semantic {
    pub(super) provider: Rc<Provider>,
    pub(super) slot: Slot,
    pub(super) answer: crate::edit::paint::tokeninfo::Answer,
}

impl DocumentRangeSemanticTokensProvider for Semantic {
    fn legend(&self) -> lsp_types::SemanticTokensLegend {
        lsp_types::SemanticTokensLegend {
            token_types: TOKEN_TYPES.iter().map(|t| lsp_types::SemanticTokenType::new(t)).collect(),
            token_modifiers: Vec::new(),
        }
    }

    fn semantic_tokens(
        &self,
        text: &Rope,
        _: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<lsp_types::SemanticTokens>> {
        let (provider, slot, text) = (self.provider.clone(), self.slot.clone(), text.clone());
        let answer = self.answer.clone();
        let (host, language) = (provider.backend().host.clone(), provider.language(cx));
        let c_family = provider.is_c_family(cx);
        let dim = provider.dims_inactive();
        let painter = provider.view().upgrade().and_then(|v| {
            let v = v.read(cx);
            crate::edit::paint::paintedhl::painter(&v.language, &v.path)
                .or_else(|| crate::edit::paint::manifesthl::painter(&v.language, &v.path))
        });
        cx.spawn(async move |cx| {
            let len = text.len();
            let off = cx.update(|cx| {
                let level = provider.view().upgrade().map(|v| v.read(cx).highlighting());
                level == Some(crate::edit::editor::Highlighting::None)
            });
            if off {
                return Ok(lsp_types::SemanticTokens::default());
            }
            let custom = language
                .as_ref()
                .and_then(|l| crate::config::customtype::of(&provider.backend().effective().files, l.as_str()));
            if let Some(custom) = custom {
                let data = cx
                    .background_spawn(async move { crate::config::customtype::tokens(&custom, &text.to_string()) })
                    .await;
                return Ok(lsp_types::SemanticTokens { result_id: None, data });
            }
            let known = answer.borrow().as_ref().filter(|l| l.by_range() && l.text == text).and_then(|l| {
                let tokens = l.answer.as_ref().ok()?.clone();
                Some((tokens, l.asked.clone(), l.file.clone()))
            });
            let (mut tokens, mut asked, file) = match known {
                Some((tokens, asked, file)) => (tokens, asked, Some(file)),
                None => {
                    cx.background_executor().timer(SEMANTIC_DELAY).await;
                    let ask = cx.update(|cx| {
                        provider.ask(&slot, len, cx, |host, w, _, doc| async move {
                            ide_host::ops::lsp::lsp_semantic_tokens(&host, &w, doc).await
                        })
                    });
                    match ask.await {
                        Ok(tokens) => (tokens, Vec::new(), None),
                        Err(e) => {
                            let failure = failure(e.as_ref());
                            let served = answer.borrow().as_ref().is_some_and(|l| matches!(l.answer, Ok(Some(_))));
                            let current = cx.update(|cx| {
                                let view = provider.view().upgrade();
                                // A request cancelled for the same text was not superseded by an edit: nothing newer will answer.
                                let current = view.as_ref().is_some_and(|v| *v.read(cx).state.read(cx).text() == text);
                                if failure.kind != ide_core::error::ErrorKind::Cancelled || current {
                                    let last = crate::edit::paint::tokeninfo::Last {
                                        text: text.clone(),
                                        answer: Err(failure),
                                        ..Default::default()
                                    };
                                    crate::edit::paint::tokeninfo::publish(&answer, view, last, cx);
                                }
                                current
                            });
                            // Without a server the strings of annotations have their languages all the same.
                            if !current || served || language.as_ref().is_none_or(|l| l.as_str() != "java") {
                                return Err(e);
                            }
                            let embedded =
                                cx.background_spawn(async move { embedded_tokens(&host.syntax(), &text) }).await;
                            let data = with_embedded(Vec::new(), &embedded);
                            return Ok(lsp_types::SemanticTokens { result_id: None, data });
                        }
                    }
                }
            };
            if let Some(tokens) = tokens.as_mut().filter(|t| t.by_range)
                && let Some((first, last)) = cx.update(|cx| {
                    let state = provider.view().upgrade().map(|v| v.read(cx).state.clone());
                    missing_lines(&asked, lines_around(state.map(|s| s.read(cx)), text.lines_len()))
                })
            {
                let end = pos_at(&text, text.line_end_offset(last as usize));
                let range = ide_core::Range::new(Pos::new(first, 0), end);
                let ask = cx.update(|cx| {
                    provider.ask(&slot, len, cx, move |host, w, id, doc| async move {
                        ide_host::ops::lsp::lsp_semantic_tokens_range(&host, &w, id, doc, range).await
                    })
                });
                match ask.await {
                    Ok(found) => {
                        asked.push((first, last));
                        if let Some(found) = found {
                            merge_range(tokens, &found, first, last);
                        }
                    }
                    // The lines stay unanswered; other ones are asked for when they come into view.
                    Err(e) if failure(e.as_ref()).kind == ide_core::error::ErrorKind::Cancelled => return Err(e),
                    Err(e) => tracing::debug!("semantic tokens of lines {first}-{last}: {e}"),
                }
            }
            let (data, tokens, text, file) = cx
                .background_spawn(async move {
                    let java = language.as_ref().is_some_and(|l| l.as_str() == "java");
                    let embedded = if java { embedded_tokens(&host.syntax(), &text) } else { Vec::new() };
                    let file = file.unwrap_or_else(|| match (&tokens, &language) {
                        (Some(_), Some(language)) => FileKind {
                            grammar: crate::edit::paint::syntax::grammar_of(&host, language.as_str()),
                            c_family,
                            roles: std::sync::Arc::new(host.syntax().variable_roles(language, &text.to_string())),
                        },
                        _ => FileKind { c_family, ..FileKind::default() },
                    });
                    let line = |l: u32| {
                        let row = (l as usize).min(text.lines_len().saturating_sub(1));
                        text.slice(text.line_start_offset(row)..text.line_end_offset(row)).to_string()
                    };
                    let data = tokens.as_ref().map_or_else(Vec::new, |t| {
                        let types =
                            if c_family && !dim { without_comments(&t.token_types) } else { t.token_types.clone() };
                        let data = delta_tokens(&t.data, &types, &t.token_modifiers, &file, line);
                        let painted = painter.map(|p| {
                            crate::edit::paint::paintedhl::places(
                                &crate::edit::paint::paintedhl::paints(&p, &text),
                                &text,
                            )
                        });
                        without_painted(data, &painted.unwrap_or_default())
                    });
                    (with_embedded(data, &embedded), tokens, text, file)
                })
                .await;
            let last =
                crate::edit::paint::tokeninfo::Last { text, answer: Ok(tokens), servers: Vec::new(), file, asked };
            cx.update(|cx| crate::edit::paint::tokeninfo::publish(&answer, provider.view().upgrade(), last, cx));
            Ok(lsp_types::SemanticTokens { result_id: None, data })
        })
    }
}

/// The host's error behind the one the editor's providers return.
pub(crate) fn failure(e: &(dyn std::error::Error + Send + Sync + 'static)) -> ide_core::IdeError {
    e.downcast_ref::<ide_core::IdeError>().cloned().unwrap_or_else(|| ide_core::IdeError::internal(e.to_string()))
}

/// Lines asked for above and below the visible ones of a server that answers by range.
const RANGE_MARGIN: usize = 100;

/// The first and last line around what the editor shows, of a text of `lines` lines.
pub(super) fn lines_around(state: Option<&EditorState>, lines: usize) -> (u32, u32) {
    let shown = state.and_then(EditorState::visible_row_range).unwrap_or(0..1);
    let last = (shown.end + RANGE_MARGIN).min(lines.saturating_sub(1));
    (shown.start.saturating_sub(RANGE_MARGIN).min(last) as u32, last as u32)
}

/// The first and last of the lines `from..=to` that `asked` does not cover.
pub(super) fn missing_lines(asked: &[(u32, u32)], (from, to): (u32, u32)) -> Option<(u32, u32)> {
    let open = |line: &u32| !asked.iter().any(|(a, b)| (a..=b).contains(&line));
    Some(((from..=to).find(open)?, (from..=to).rev().find(open)?))
}

/// Replaces the tokens of `into` on the lines `first..=last` by those `answer` has there, in the legend of `into`.
pub(super) fn merge_range(
    into: &mut ide_lsp::types::SemanticTokens,
    answer: &ide_lsp::types::SemanticTokens,
    first: u32,
    last: u32,
) {
    let index = |names: &mut Vec<String>, name: &String| {
        names.iter().position(|n| n == name).unwrap_or_else(|| {
            names.push(name.clone());
            names.len() - 1
        }) as u32
    };
    let types: Vec<u32> = answer.token_types.iter().map(|t| index(&mut into.token_types, t)).collect();
    let bits: Vec<u32> = answer.token_modifiers.iter().map(|m| index(&mut into.token_modifiers, m)).collect();
    let inside = |t: &[u32; 5]| (first..=last).contains(&t[0]);
    let plugin = |of: &ide_lsp::types::SemanticTokens, i: usize| of.plugin_tokens.binary_search(&(i as u32)).is_ok();
    let kept = into.data.as_chunks::<5>().0.iter().enumerate().filter(|(_, t)| !inside(t));
    let mut all: Vec<([u32; 5], bool)> = kept.map(|(i, t)| (*t, plugin(into, i))).collect();
    let found = answer.data.as_chunks::<5>().0.iter().enumerate().filter(|(_, t)| inside(t));
    all.extend(found.filter_map(|(i, t)| {
        let modifiers = (0..bits.len().min(32)).filter(|b| t[4] >> b & 1 == 1 && bits[*b] < 32);
        let modifiers = modifiers.fold(0, |mask, b| mask | 1 << bits[b]);
        Some(([t[0], t[1], t[2], *types.get(t[3] as usize)?, modifiers], plugin(answer, i)))
    }));
    all.sort_by_key(|(t, _)| (t[0], t[1]));
    into.plugin_tokens = all.iter().enumerate().filter(|(_, (_, p))| *p).map(|(i, _)| i as u32).collect();
    into.data = all.into_iter().flat_map(|(t, _)| t).collect();
    into.server = into.server.take().or_else(|| answer.server.clone());
}
