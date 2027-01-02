//! Completion: what the server, the index and the templates offer, how it ranks, and what accepting inserts.

use super::*;

/// Where the identifier that continues behind `offset` ends.
pub fn identifier_end(text: &Rope, offset: usize) -> usize {
    offset
        + text
            .chars_at(offset)
            .take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '$'))
            .map(char::len_utf8)
            .sum::<usize>()
}

pub fn word_start(text: &Rope, offset: usize) -> usize {
    let len: usize =
        text.chars_at(offset).reversed().take_while(|c| c.is_alphanumeric() || *c == '_').map(char::len_utf8).sum();
    offset - len
}

/// Namesakes can carry different imports in their resolve data, even with identical labels and insertions. Only those
/// are compared as a whole.
pub(super) fn without_duplicates(items: &mut Vec<CompletionItem>) {
    let mut first = std::collections::HashMap::<(&str, &str), Vec<&CompletionItem>>::new();
    let kept: Vec<bool> = items
        .iter()
        .map(|i| {
            let same = first.entry((&i.label, &i.insert_text)).or_default();
            let repeated = same.iter().any(|s| {
                (s.server, &s.label_detail, &s.label_description, &s.detail, s.kind, &s.data, &s.additional_edits)
                    == (
                        i.server,
                        &i.label_detail,
                        &i.label_description,
                        &i.detail,
                        i.kind,
                        &i.data,
                        &i.additional_edits,
                    )
            });
            if !repeated {
                same.push(i);
            }
            !repeated
        })
        .collect();
    let mut kept = kept.into_iter();
    items.retain(|_| kept.next().unwrap_or(true));
}

/// What the list filters on: a `filterText` that is not the label plus an insertion tail (`String(${0})`).
fn filter_label<'a>(label: &'a str, filter: Option<&'a str>) -> &'a str {
    match filter {
        Some(f)
            if f != label
                && !(f.starts_with(label)
                    && f[label.len()..].starts_with(|c: char| !c.is_alphanumeric() && c != '_' && c != '$')) =>
        {
            f
        }
        _ => label,
    }
}

/// The rank a server gives an item: its `sortText` up to the item's own name. basedpyright writes
/// `12.9999.print`, clangd a score and the name; both leave equal ranks to the name. A `sortText` without the name
/// (rust-analyzer, JDT LS) is the server's whole ranking.
fn server_rank(i: &CompletionItem) -> &str {
    let Some(sort) = i.sort_text.as_deref() else { return "" };
    let bare = i.label.trim_end_matches(['=', '(', ':']);
    let at = [i.label.as_str(), bare].into_iter().filter(|n| !n.is_empty()).filter_map(|n| sort.find(n));
    &sort[..at.filter(|at| *at > 0).min().unwrap_or(sort.len())]
}

/// Values first, then callables, then types: a plain name is what a call is usually written from.
fn kind_rank(kind: Option<ide_lsp::types::CompletionKind>) -> u8 {
    use ide_lsp::types::CompletionKind::*;
    match kind {
        Some(Variable | Field | Property | Constant | Text) => 0,
        Some(Class | Interface | Struct | TypeParameter | Enum) => 2,
        Some(Keyword | Snippet) => 3,
        _ => 1,
    }
}

/// The items each matches its own typed text, best first: match score plus boost (preselect 99, deprecated -20, a
/// template's own), then the server's own rank, the nearest declaration, and values before callables.
pub(super) fn rank(items: Vec<(i32, String, CompletionItem)>) -> Vec<CompletionItem> {
    let mut hits: Vec<(i32, CompletionItem)> = items
        .into_iter()
        .filter_map(|(extra, typed, i)| {
            let m = crate::ui::fuzzy::fuzzy(&typed, filter_label(&i.label, i.filter_text.as_deref()))?;
            let boost = if i.preselect {
                99
            } else if i.deprecated {
                -20
            } else {
                0
            };
            Some((m.score + boost + extra, i))
        })
        .collect();
    let key = |i: &CompletionItem| i.sort_text.clone().unwrap_or_else(|| i.label.clone()).to_lowercase();
    hits.sort_by_cached_key(|(score, i)| {
        let distance = i.distance.unwrap_or(u32::MAX);
        (std::cmp::Reverse(*score), server_rank(i).to_lowercase(), distance, kind_rank(i.kind), key(i))
    });
    hits.into_iter().map(|(_, i)| i).collect()
}

/// Whether the word before `offset` finds one of `items`.
fn any_matches(items: &[CompletionItem], text: &Rope, offset: usize) -> bool {
    let typed = text.slice(word_start(text, offset)..offset).to_string();
    items.iter().any(|i| crate::ui::fuzzy::fuzzy(&typed, filter_label(&i.label, i.filter_text.as_deref())).is_some())
}

/// A template row as a snippet item that replaces `from` bytes before the caret.
fn template_item(row: &crate::edit::snippets::templates::Row, text: &Rope, offset: usize) -> CompletionItem {
    let range = ide_core::Range { start: pos_at(text, offset - row.from), end: pos_at(text, offset) };
    CompletionItem {
        label: row.label.clone(),
        label_detail: None,
        label_description: Some(row.description.clone()).filter(|d| !d.is_empty()),
        detail: None,
        kind: Some(ide_lsp::types::CompletionKind::Snippet),
        documentation: None,
        sort_text: None,
        filter_text: None,
        preselect: false,
        deprecated: false,
        insert_text: row.snippet.clone(),
        is_snippet: true,
        replace_range: Some(range),
        replace_range_tab: None,
        additional_edits: Vec::new(),
        commit_characters: Vec::new(),
        data: None,
        command: None,
        server: ide_core::ServerId(0),
        distance: None,
    }
}

/// A Docker Compose reference replacing `range` (bytes) of `text`.
fn compose_item(item: &ide_buildfiles::compose::Item, text: &Rope, range: Range<usize>) -> CompletionItem {
    CompletionItem {
        insert_text: item.insert.clone(),
        kind: Some(ide_lsp::types::CompletionKind::Reference),
        replace_range: Some(ide_core::Range { start: pos_at(text, range.start), end: pos_at(text, range.end) }),
        ..named_item(&item.label, item.detail, text, range.end)
    }
}

fn django_item(option: &ide_language::django::Completion, text: &Rope, range: Range<usize>) -> CompletionItem {
    CompletionItem {
        kind: Some(crate::lang::py::django::kind(option.kind)),
        replace_range: Some(ide_core::Range { start: pos_at(text, range.start), end: pos_at(text, range.end) }),
        ..named_item(&option.label, &option.detail, text, range.end)
    }
}

/// A table or column in the SQL of a string.
fn sql_item(name: &ide_db::names::Name, text: &Rope, range: Range<usize>) -> CompletionItem {
    CompletionItem {
        kind: Some(crate::database::sqlstrings::kind(name.kind)),
        // The list shows this one.
        detail: Some(name.detail.clone()).filter(|d| !d.is_empty()),
        replace_range: Some(ide_core::Range { start: pos_at(text, range.start), end: pos_at(text, range.end) }),
        ..named_item(&name.name, &name.detail, text, range.end)
    }
}

/// The name of an element that a UI test looks for, or of a variable, with the file that has it.
fn test_id_item((name, file): &(String, String), text: &Rope, range: Range<usize>) -> CompletionItem {
    CompletionItem {
        kind: Some(ide_lsp::types::CompletionKind::Reference),
        replace_range: Some(ide_core::Range { start: pos_at(text, range.start), end: pos_at(text, range.end) }),
        ..named_item(name, file, text, range.end)
    }
}

/// A method that starts a request, or a name of the script API.
fn http_item(item: &crate::http::httpedit::Item, text: &Rope, range: Range<usize>) -> CompletionItem {
    use ide_lsp::types::CompletionKind as K;
    CompletionItem {
        insert_text: item.insert.clone(),
        is_snippet: true,
        label_detail: item.params.clone(),
        kind: Some(match &item.params {
            _ if item.keyword => K::Keyword,
            Some(_) => K::Method,
            None => K::Property,
        }),
        replace_range: Some(ide_core::Range { start: pos_at(text, range.start), end: pos_at(text, range.end) }),
        ..named_item(item.label, "", text, range.end)
    }
}

/// A Sass member of another file, replacing the text from byte `from` to the caret.
fn sass_item(item: &crate::lang::web::sassmembers::Item, text: &Rope, from: usize, offset: usize) -> CompletionItem {
    CompletionItem {
        label_detail: item.detail.clone(),
        kind: Some(match item.kind {
            ide_workspace::sass_members::SassMemberKind::Variable => ide_lsp::types::CompletionKind::Variable,
            _ => ide_lsp::types::CompletionKind::Function,
        }),
        insert_text: item.snippet.clone(),
        is_snippet: true,
        replace_range: Some(ide_core::Range { start: pos_at(text, from), end: pos_at(text, offset) }),
        ..named_item(&item.label, &item.value, text, offset)
    }
}

/// A row of the expressions of a GitHub workflow.
fn expression_item(item: crate::lang::config::workflowexpr::Item, text: &Rope, range: Range<usize>) -> CompletionItem {
    use crate::lang::config::workflowexpr::Item;
    use ide_lsp::types::CompletionKind;
    let (name, kind, parameters) = match item {
        Item::Context(name) => (name, CompletionKind::Variable, None),
        Item::Property(name) => (name, CompletionKind::Property, None),
        Item::Function(name, parameters) => (name.to_owned(), CompletionKind::Function, Some(parameters)),
    };
    CompletionItem {
        kind: Some(kind),
        label_detail: parameters.map(|p| format!("({p})")),
        replace_range: Some(ide_core::Range { start: pos_at(text, range.start), end: pos_at(text, range.end) }),
        ..named_item(&name, "", text, range.end)
    }
}

pub(crate) fn line_before(text: &Rope, offset: usize) -> String {
    text.slice(text.line_start_offset(text.offset_to_point(offset).row)..offset).to_string()
}

/// A plain name that replaces the word before the caret, with `description` (its file) beside it.
fn named_item(name: &str, description: &str, text: &Rope, offset: usize) -> CompletionItem {
    let range = ide_core::Range { start: pos_at(text, word_start(text, offset)), end: pos_at(text, offset) };
    CompletionItem {
        label: name.to_owned(),
        label_detail: None,
        label_description: Some(description.to_owned()).filter(|d| !d.is_empty()),
        detail: None,
        kind: Some(ide_lsp::types::CompletionKind::Variable),
        documentation: None,
        sort_text: None,
        filter_text: None,
        preselect: false,
        deprecated: false,
        insert_text: name.to_owned(),
        is_snippet: false,
        replace_range: Some(range),
        replace_range_tab: None,
        additional_edits: Vec::new(),
        commit_characters: Vec::new(),
        data: None,
        command: None,
        server: ide_core::ServerId(0),
        distance: None,
    }
}

/// The project's top-level Python names that match the word typed at `word`, each with the import it needs.
async fn project_names(
    host: &Host,
    window: &str,
    path: PathBuf,
    text: String,
    word: Range<usize>,
) -> ide_core::IdeResult<Vec<CompletionItem>> {
    use ide_core::SymbolKind;
    use ide_lsp::types::CompletionKind;
    let query = text[word.clone()].to_owned();
    let found = ide_host::ops::nav::nav_python_names(host, window, path.into(), query).await?;
    let edits = tokio::task::spawn_blocking(move || {
        let names: Vec<_> = found.iter().map(|f| (f.name.clone(), f.module.clone())).collect();
        let edits = ide_language::Syntax::new().python_imports_for(&text, word.start, &names);
        let rope = Rope::from(text);
        let item = |(f, edit): (&ide_host::ops::nav::PythonProjectName, Option<(usize, String)>)| {
            let (at, new_text) = edit?;
            let at = pos_at(&rope, at);
            let kind = match f.kind {
                SymbolKind::Function => CompletionKind::Function,
                SymbolKind::Variable => CompletionKind::Variable,
                SymbolKind::Constant => CompletionKind::Constant,
                SymbolKind::Interface | SymbolKind::Trait => CompletionKind::Interface,
                _ => CompletionKind::Class,
            };
            let range = ide_core::Range { start: at, end: at };
            Some(CompletionItem {
                kind: Some(kind),
                additional_edits: vec![ide_core::TextEdit { range, new_text }],
                ..named_item(&f.name, &f.module, &rope, word.end)
            })
        };
        found.iter().zip(edits).filter_map(item).collect()
    });
    Ok(edits.await.unwrap_or_default())
}

/// Whether the caret at `offset` is outside strings and comments: the byte
/// after the caret is not inside one, nor the byte before unless that is the closing quote of a string.
pub fn in_code(state: &gpui_kit::component::input::EditorState, offset: usize) -> bool {
    // The request may be older than the text: a held backspace shortens it before the answer is built.
    if offset > state.text().len() {
        return true;
    }
    let Some(prev) = state.text().chars_at(offset).reversed().next() else { return true };
    let before = state.in_string_or_comment(offset - prev.len_utf8());
    !(before && (state.in_string_or_comment(offset) || !matches!(prev, '"' | '\'' | '`')))
}

/// The text of up to 300 lines before `offset`: what the templates read (class and function names are scanned back from it).
pub fn text_before(text: &Rope, offset: usize) -> String {
    let from = text.line_start_offset(text.offset_to_point(offset).row.saturating_sub(300));
    text.slice(from..offset).to_string()
}

/// Bold letters of the label the typed text matched.
pub fn highlight(typed: &str, item: &lsp_types::CompletionItem) -> Vec<Range<usize>> {
    let name = filter_label(&item.label, item.filter_text.as_deref());
    if name != item.label {
        return Vec::new();
    }
    let word = typed.rsplit(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap_or(typed);
    let Some(m) = crate::ui::fuzzy::fuzzy(word, name) else { return Vec::new() };
    let at: Vec<usize> = name.char_indices().map(|(i, _)| i).chain([name.len()]).collect();
    m.ranges.into_iter().map(|r| at[r.start]..at[r.end]).collect()
}

/// The icon name of a completion kind. Keywords have none; an operator
/// (kotlin-lsp `rangeTo`) is drawn as a function.
pub(super) fn kind_icon_name(kind: lsp_types::CompletionItemKind) -> &'static str {
    use lsp_types::CompletionItemKind as K;
    match kind {
        K::METHOD => "symbol-method",
        K::FUNCTION | K::OPERATOR => "symbol-function",
        K::CONSTRUCTOR => "symbol-constructor",
        K::FIELD | K::EVENT => "symbol-field",
        K::PROPERTY => "symbol-property",
        K::VARIABLE | K::REFERENCE => "symbol-variable",
        K::CLASS => "symbol-class",
        K::STRUCT => "symbol-struct",
        K::INTERFACE => "symbol-interface",
        K::MODULE => "symbol-module",
        K::ENUM | K::ENUM_MEMBER => "symbol-enum",
        K::CONSTANT | K::VALUE | K::UNIT | K::COLOR => "symbol-constant",
        K::SNIPPET => "symbol-snippet",
        K::TYPE_PARAMETER => "symbol-type",
        K::FOLDER => "symbol-package",
        K::FILE => "folder",
        K::TEXT => "symbol-variable",
        _ => "",
    }
}

/// The expui symbol icon of a completion kind.
pub fn kind_icon(kind: lsp_types::CompletionItemKind, cx: &App) -> AnyElement {
    crate::ui::icons::icon(kind_icon_name(kind), px(16.), cx)
}

const CALLABLE: [ide_lsp::types::CompletionKind; 3] = [
    ide_lsp::types::CompletionKind::Function,
    ide_lsp::types::CompletionKind::Method,
    ide_lsp::types::CompletionKind::Constructor,
];

/// Whether `()` follows the name of a call completion, and if so whether the caret goes inside: no for a
/// signature without parameters. None when the name is followed by `(` or a word, or names an import.
fn call_parens(item: &CompletionItem, text: &Rope, range: &Range<usize>) -> Option<bool> {
    if item.is_snippet || item.insert_text.is_empty() || !item.kind.is_some_and(|k| CALLABLE.contains(&k)) {
        return None;
    }
    if item.insert_text.contains(['(', '<', '[', '{']) {
        return None;
    }
    // rust-analyzer gives the macro of `#[derive(Debug)]` or `#[test]` the kind of a function.
    if item.detail.as_deref().is_some_and(|d| d.starts_with("macro ")) {
        return None;
    }
    let row = text.offset_to_point(range.start).row;
    let (line_start, line_end) = (text.line_start_offset(row), text.line_end_offset(row));
    let next = text.slice(range.end.min(line_end)..line_end).to_string().chars().next();
    if next.is_some_and(|c| c.is_alphanumeric() || matches!(c, '(' | '_' | '$' | '\'' | '"' | '`')) {
        return None;
    }
    let before = text.slice(line_start..range.start).to_string();
    let head = before.trim_start();
    let import = ["import", "from", "use", "pub use", "export {", "#include", "require"]
        .iter()
        .any(|k| head.strip_prefix(k).is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_')));
    if import {
        return None;
    }
    let sig = item.label_detail.as_deref().or(item.detail.as_deref()).unwrap_or("").trim_start();
    let sig = sig.strip_prefix("fn").map_or(sig, str::trim_start);
    let empty = sig.strip_prefix('(').is_some_and(|rest| rest.trim_start().starts_with(')'));
    Some(!empty)
}

/// A call whose signature lists parameters: the caret goes inside the `()` the server inserts.
pub(super) fn takes_arguments(item: &CompletionItem) -> bool {
    let sig = item.label_detail.as_deref().or(item.detail.as_deref()).unwrap_or("").trim_start();
    sig.strip_prefix('(').is_some_and(|rest| rest.trim_start().chars().next().is_some_and(|c| c != ')'))
}

/// kotlin-lsp sends no text: the item's command makes the server insert it, after the typed prefix.
pub(super) fn server_inserts(item: &CompletionItem) -> bool {
    item.insert_text.is_empty() && item.command.as_ref().is_some_and(|c| !c.command.starts_with("editor."))
}

/// What accepting `item` replaces and inserts, with the tab stops of the inserted text.
pub(super) fn insertion(item: &CompletionItem, text: &Rope, offset: usize, parens: bool) -> (Range<usize>, Snippet) {
    let range = if server_inserts(item) {
        offset..offset
    } else {
        item.replace_range
            .map_or(word_start(text, offset)..offset, |r| offset_of(text, r.start)..offset_of(text, r.end))
    };
    let snippet = if item.is_snippet {
        let mut s = snippet::parse(&item.insert_text);
        let bare_call = item.kind.is_some_and(|k| CALLABLE.contains(&k))
            && item.insert_text.ends_with("()")
            && !item.insert_text.contains('$');
        if parens && bare_call && s.stops.is_empty() {
            let at = s.text.len() - 1;
            s.stops = vec![vec![at..at], vec![at + 1..at + 1]];
        }
        s
    } else {
        let mut text_in = item.insert_text.clone();
        let mut stops = Vec::new();
        if let Some(inside) = call_parens(item, text, &range).filter(|_| parens) {
            text_in.push_str("()");
            if inside {
                let at = text_in.len() - 1;
                stops = vec![vec![at..at], vec![at + 1..at + 1]];
            }
        }
        Snippet { text: text_in, stops }
    };
    (range, snippet)
}

/// `snippet` with the `}` of the replacement field it completes; the caret ends up behind it.
fn with_brace(mut snippet: Snippet) -> Snippet {
    let end = snippet.text.len();
    snippet.text.push('}');
    if let Some(last) = snippet.stops.last_mut().filter(|last| last.iter().all(|r| *r == (end..end))) {
        last.clear();
        last.push(end + 1..end + 1);
    }
    snippet
}

/// A row the server sent without a kind still gets an icon: a function when its detail has a signature, else a variable.
fn fallback_kind(item: &CompletionItem) -> lsp_types::CompletionItemKind {
    let call = item.label_detail.as_deref().into_iter().chain(item.detail.as_deref()).any(|d| d.contains('('));
    if call { lsp_types::CompletionItemKind::FUNCTION } else { lsp_types::CompletionItemKind::VARIABLE }
}

pub(super) fn lsp_item(
    item: &CompletionItem,
    text: &Rope,
    offset: usize,
    index: usize,
    parens: bool,
) -> lsp_types::CompletionItem {
    let (range, snippet) = insertion(item, text, offset, parens);
    let range = lsp_types::Range::new(text.offset_to_position(range.start), text.offset_to_position(range.end));
    let new_text = snippet.text;
    let (detail, description) = label_columns(item);
    lsp_types::CompletionItem {
        label: item.label.clone(),
        label_details: Some(lsp_types::CompletionItemLabelDetails { detail, description }),
        detail: item.detail.clone(),
        filter_text: item.filter_text.clone(),
        sort_text: item.sort_text.clone(),
        kind: Some(item.kind.map_or_else(|| fallback_kind(item), completion_kind)),
        documentation: documentation(item),
        data: Some(index.into()),
        deprecated: item.deprecated.then_some(true),
        commit_characters: Some(item.commit_characters.clone()).filter(|c| !c.is_empty()),
        preselect: Some(item.preselect),
        text_edit: Some(lsp_types::CompletionTextEdit::Edit(lsp_types::TextEdit { range, new_text })),
        ..Default::default()
    }
}

/// rust-analyzer's note of the import an item brings: ` (use std::time::Duration)`.
static RUST_IMPORT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s*\(use ([^\s,()]+)[^()]*\)").expect("a valid pattern"));

/// What stands beside the label and in the type column. An item that brings an import names its module there: types of
/// the same name are told apart by it.
pub(super) fn label_columns(item: &CompletionItem) -> (Option<String>, Option<String>) {
    let described = item.label_description.clone().or_else(|| item.detail.clone());
    let detail = item.label_detail.as_deref().unwrap_or_default();
    let Some(path) = RUST_IMPORT.captures(detail).map(|c| c[1].to_owned()) else {
        return (item.label_detail.clone(), described);
    };
    let bare = |label: &str| label.trim().split(['(', '<', '!']).next().unwrap_or_default().to_owned();
    // The whole path when it names something else: the trait of a method.
    let module = match path.rsplit_once("::") {
        Some((module, name)) if name == bare(&item.label) => module.to_owned(),
        _ => path,
    };
    let detail = Some(RUST_IMPORT.replace(detail, "").into_owned()).filter(|d| !d.is_empty());
    let described = match described {
        Some(d) if bare(&d) != bare(&item.label) => format!("{d} ({module})"),
        _ => module,
    };
    (detail, Some(described))
}

fn documentation(item: &CompletionItem) -> Option<lsp_types::Documentation> {
    let doc = item.documentation.as_ref().filter(|d| !d.value.is_empty());
    let signature = item.detail.as_ref().filter(|d| !d.is_empty()).map(|d| format!("```\n{d}\n```"));
    let body = match (signature, doc) {
        (Some(s), Some(d)) => format!("{s}\n\n{}", d.value),
        (Some(s), None) => s,
        (None, Some(d)) => d.value.clone(),
        (None, None) => return None,
    };
    Some(lsp_types::Documentation::MarkupContent(lsp_types::MarkupContent {
        kind: lsp_types::MarkupKind::Markdown,
        value: body,
    }))
}

pub fn completion_kind(kind: ide_lsp::types::CompletionKind) -> lsp_types::CompletionItemKind {
    use ide_lsp::types::CompletionKind as K;
    use lsp_types::CompletionItemKind as L;
    match kind {
        K::Text => L::TEXT,
        K::Method => L::METHOD,
        K::Function => L::FUNCTION,
        K::Constructor => L::CONSTRUCTOR,
        K::Field => L::FIELD,
        K::Variable => L::VARIABLE,
        K::Class => L::CLASS,
        K::Interface => L::INTERFACE,
        K::Module => L::MODULE,
        K::Property => L::PROPERTY,
        K::Unit => L::UNIT,
        K::Value => L::VALUE,
        K::Enum => L::ENUM,
        K::Keyword => L::KEYWORD,
        K::Snippet => L::SNIPPET,
        K::Color => L::COLOR,
        K::File => L::FILE,
        K::Reference => L::REFERENCE,
        K::Folder => L::FOLDER,
        K::EnumMember => L::ENUM_MEMBER,
        K::Constant => L::CONSTANT,
        K::Struct => L::STRUCT,
        K::Event => L::EVENT,
        K::Operator => L::OPERATOR,
        K::TypeParameter => L::TYPE_PARAMETER,
    }
}

/// The Position of UTF-16 offset `at` in `text`.
fn utf16_pos(text: &str, at: u32) -> Pos {
    let (mut line, mut col, mut seen) = (0u32, 0u32, 0u32);
    for c in text.chars() {
        if seen >= at {
            break;
        }
        seen += c.len_utf16() as u32;
        if c == '\n' {
            (line, col) = (line + 1, 0);
        } else {
            col += c.len_utf16() as u32;
        }
    }
    Pos::new(line, col)
}

/// Repository suggestions for the coordinate part at the caret, in the order the host ranked them.
fn coordinate_items(
    text: &str,
    pom: bool,
    found: ide_build::maven::completion::PomCompletion,
) -> ide_lsp::types::CompletionList {
    use ide_build::maven::completion::PomCompletionKind as K;
    let range = ide_core::Range::new(utf16_pos(text, found.from), utf16_pos(text, found.to));
    let kind = match found.kind {
        K::GroupId => ide_lsp::types::CompletionKind::Module,
        K::ArtifactId => ide_lsp::types::CompletionKind::Unit,
        K::Version => ide_lsp::types::CompletionKind::Value,
    };
    let at = found.kind == K::ArtifactId;
    let at = at.then(|| crate::lang::rust::packages::manifest::bytes(text, found.from)).filter(|_| pom);
    let siblings = |o: &ide_build::maven::completion::PomCompletionOption| {
        let edits = at.map(|at| ide_buildfiles::pomcomplete::siblings(text, at, o)).unwrap_or_default();
        let pos = |byte: usize| utf16_pos(text, crate::lang::rust::packages::manifest::units(text, byte));
        let edit = |(r, new_text): (Range<usize>, String)| ide_core::TextEdit {
            range: ide_core::Range::new(pos(r.start), pos(r.end)),
            new_text,
        };
        edits.into_iter().map(edit).collect::<Vec<_>>()
    };
    let items = found
        .options
        .into_iter()
        .enumerate()
        .map(|(n, o)| CompletionItem {
            label: o.label.clone(),
            label_detail: None,
            // Of an artifact found without its group: the group, then the version.
            label_description: match (&o.detail, &o.version) {
                (Some(d), Some(v)) if pom && Some(d) == o.group_id.as_ref() => Some(format!("{d} {v}")),
                _ => o.detail.clone(),
            },
            additional_edits: siblings(&o),
            detail: o.detail,
            kind: Some(kind),
            documentation: None,
            sort_text: Some(format!("{n:05}")),
            filter_text: Some(o.label.clone()),
            preselect: n == 0,
            deprecated: false,
            insert_text: o.label,
            is_snippet: false,
            replace_range: Some(range),
            replace_range_tab: None,
            commit_characters: Vec::new(),
            command: None,
            data: None,
            server: ide_core::ServerId(0),
            distance: None,
        })
        .collect();
    ide_lsp::types::CompletionList { is_incomplete: true, items }
}

/// How long typing pauses before a suggestion is asked for, unless the settings name a pause.
const INLINE_DELAY: Duration = Duration::from_millis(75);

/// How long typing doesn't ask again once neither a server nor a plugin offers suggestions for the document.
const INLINE_BACKOFF: Duration = Duration::from_secs(30);

/// What `item` adds at the caret: its text without what is typed already and without what follows the caret and it
/// keeps. `None` when it would change other text.
fn inline_rest(item: &ide_lsp::types::InlineCompletionItem, text: &Rope, offset: usize) -> Option<String> {
    let range = item.range.as_ref().map_or(offset..offset, |r| offset_of(text, r.start)..offset_of(text, r.end));
    if range.start > offset || range.end < offset {
        return None;
    }
    let rest = item.insert_text.strip_prefix(text.slice(range.start..offset).to_string().as_str())?;
    let rest = rest.strip_suffix(text.slice(offset..range.end).to_string().as_str())?;
    (!rest.is_empty()).then(|| rest.to_owned())
}

impl CompletionProvider for Provider {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        trigger: lsp_types::CompletionContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<lsp_types::CompletionResponse>> {
        let (text, pos) = (text.clone(), pos_at(text, offset));
        let explicit = trigger.trigger_kind == lsp_types::CompletionTriggerKind::INVOKED;
        let character = trigger
            .trigger_character
            .filter(|_| trigger.trigger_kind == lsp_types::CompletionTriggerKind::TRIGGER_CHARACTER)
            .and_then(|t| t.chars().last().map(String::from))
            .filter(|t| !t.chars().all(|c| c.is_alphanumeric() || c == '_'));
        let only_templates = self.templates_only.get();
        // In a Gradle script or version catalog, a `group:artifact:version` string completes from the repositories, as
        // does a coordinate element of a POM.
        let coordinates = self
            .view
            .upgrade()
            // Insert Live Template asks from inside the editor's own update, which a read of the view would panic in.
            .filter(|_| !only_templates)
            .and_then(|v| v.read(cx).path.file_name().map(|n| n.to_string_lossy().into_owned()))
            .filter(|n| self.pom.get() || ide_workspace::dependencies::gradle::is_gradle_file(n))
            .map(|_| text.to_string());
        let elements = self.view.upgrade().filter(|_| !only_templates && self.pom.get()).and_then(|v| {
            let unit = v.read(cx).indent.unit();
            ide_buildfiles::pomcomplete::elements(&text.to_string(), offset, &unit)
        });
        let manifest =
            self.cargo_manifest.get().then(|| crate::lang::rust::packages::manifest::units(&text.to_string(), offset));
        let feature_of = manifest
            .map(|_| text.to_string())
            .filter(|t| crate::lang::rust::packages::manifest::in_word_string(t, offset));
        // A package.json completes the versions of a dependency's requirement from the npm registry.
        let package_json = self
            .view
            .upgrade()
            .filter(|_| !only_templates)
            .filter(|v| v.read(cx).path.file_name().is_some_and(|n| n == "package.json"))
            .map(|_| text.to_string());
        // In a Docker Compose file, references complete from the file's own declarations, ahead of the server's keys;
        // `.editorconfig` has the properties the IDE knows.
        let own_rows = self
            .view
            .upgrade()
            .filter(|_| !only_templates)
            .map(|v| v.read(cx).path.clone())
            .filter(|p| {
                ide_buildfiles::compose::is_yaml(p)
                    || crate::lang::config::editorconfig::applies(p)
                    || crate::lang::native::fastlane::is_fastfile(&p.to_string_lossy())
            })
            .and_then(|p| {
                let whole = text.to_string();
                if crate::lang::native::fastlane::is_fastfile(&p.to_string_lossy()) {
                    return crate::lang::native::fastlane::complete(&whole, offset);
                }
                if crate::lang::config::editorconfig::applies(&p) {
                    return crate::lang::config::editorconfig::complete(&whole, offset);
                }
                ide_buildfiles::compose::is_compose(&p, &whole)
                    .then(|| ide_buildfiles::compose::complete(&whole, offset))
                    .flatten()
            });
        // The id of a `language=` comment.
        let ids = self.view.upgrade().filter(|_| !only_templates).and_then(|v| {
            let v = v.read(cx);
            crate::code::analysis::langcomments::complete(&v.backend.host, &v.language, &text, offset)
        });
        // The tags of a Python docstring.
        let ids = ids.or_else(|| {
            let v = self.view.upgrade().filter(|_| self.python && !only_templates)?.read(cx);
            let settings = v.backend.effective();
            let format = settings.editor.docstring_format.as_str();
            let whole = text.to_string();
            let (range, tags) =
                v.backend.host.syntax().python_docstring_tags(&whole, offset, format, &v.indent.unit())?;
            // Spaces alone do not open the list, only a request for it does.
            let wanted = !range.is_empty() || explicit;
            let item =
                |(tag, insert): (&str, String)| ide_buildfiles::compose::Item { label: tag.into(), insert, detail: "" };
            wanted.then(|| (range, tags.into_iter().map(item).collect()))
        });
        // A server has nothing to say there.
        let in_id = ids.is_some();
        let own_rows = ids.or(own_rows);
        // A name typed after `{` in a plain Python string: accepting it makes the literal an f-string.
        let fstring = (self.python && !only_templates && text_before(&text, offset).contains('{'))
            .then(|| crate::lang::py::fstring::request(&text.to_string(), offset))
            .flatten();
        let close = fstring.as_ref().and_then(|f| f.close).map(|at| offset_of(&text, at));
        let path = self.view.upgrade().filter(|_| fstring.is_some()).map(|v| v.read(cx).path.clone());
        let makefile = self
            .view
            .upgrade()
            .filter(|_| !only_templates)
            .filter(|v| v.read(cx).language == "makefile")
            .map(|v| (v.read(cx).path.clone(), text.clone()));
        let django = self
            .view
            .upgrade()
            .filter(|v| !only_templates && crate::lang::py::django::applies(&v.read(cx).language))
            .map(|v| (v.read(cx).path.clone(), text.clone(), v.read(cx).language.clone()));
        let sql = self.view.upgrade().filter(|_| !only_templates).and_then(|v| {
            let v = v.read(cx);
            if !crate::database::sqlstrings::applies(&v.language) {
                return None;
            }
            let (state, language) = (v.state.clone(), v.language.clone());
            let (tell, likely) = futures::channel::oneshot::channel();
            // The editor asks from inside its own update, where its syntax tree cannot be read.
            cx.spawn({
                let language = language.clone();
                async move |cx| {
                    let may =
                        |cx: &mut App| crate::database::sqlstrings::may_complete(&language, state.read(cx), offset);
                    tell.send(cx.update(may)).ok();
                }
            })
            .detach();
            Some((text.clone(), language, likely))
        });
        // `getByTestId("|")`: only the line is read to see whether the project's files are worth searching.
        let test_id = self.view.upgrade().filter(|_| !only_templates).and_then(|v| {
            let v = v.read(cx);
            let (start, end) = (text.line_start_offset(pos.line as usize), text.line_end_offset(pos.line as usize));
            let line = text.slice(start..end).to_string();
            let (language, at) = (&*v.language, offset - start);
            // `process.env.|`: a variable of the `.env` files.
            let env = ide_language::ENV_LANGUAGES.contains(&language)
                && ide_language::env_name_at(language, &line, at).is_some();
            let wanted = env || ide_language::test_id_place(language, &line, at).is_some();
            wanted.then(|| (v.path.clone(), text.clone(), env))
        });
        let requirements = self
            .view
            .upgrade()
            .filter(|_| !only_templates)
            .map(|v| v.read(cx).path.clone())
            .filter(|p| {
                crate::lang::py::packages::requirements::is_manifest(p) && p.extension().is_some_and(|e| e == "txt")
            })
            .and_then(|p| {
                let start = crate::lang::py::packages::reqcomplete::name_start(&text.to_string(), offset)?;
                Some((p, ide_core::Range::new(pos_at(&text, start), pos)))
            });
        // Requests and their scripts have no server.
        let http = self
            .view
            .upgrade()
            .filter(|_| !only_templates)
            .filter(|v| v.read(cx).language == "http")
            .and_then(|_| crate::http::httpedit::complete(&text.to_string(), offset, explicit));
        let expression = self.view.upgrade().filter(|_| !only_templates).and_then(|v| {
            let path = &v.read(cx).path;
            Some((crate::lang::config::workflowexpr::file(path)?, path.clone(), text.clone()))
        });
        // The rest of an answer whose first items are on screen.
        let arrived = match self.remainder.take() {
            Remainder::Arrived(asked, at, list) if at == offset && asked == text => Some(list),
            _ => None,
        };
        let (early_tx, early_rx) = futures::channel::oneshot::channel();
        let early_tx = std::sync::Mutex::new(Some(early_tx));
        let on_early = ide_host::ops::Channel::new(move |list| {
            if let Some(tx) = early_tx.lock().ok().and_then(|mut tx| tx.take()) {
                let _ = tx.send(list);
            }
        });
        // The aliases of a Gradle version catalog in `libs.findLibrary("…")`, and its accessors, `libs.ktor.client`, in a
        // build script. The catalogs are files that may be long.
        let from_catalogs = self.view.upgrade().filter(|_| !only_templates).and_then(|v| {
            use crate::lang::jvm::build::{catalog, cataloglookup};
            let v = v.read(cx);
            let line = line_before(&text, offset);
            let looks_up = line.contains("find") && cataloglookup::applies(&v.path);
            let accesses = line.contains('.') && catalog::is_script(&v.path);
            // The catalogs of a project on another machine are not here.
            if !looks_up && !accesses || self.backend.is_remote() {
                return None;
            }
            let path = v.path.clone();
            let root = v.root.clone().or_else(|| path.parent().map(Path::to_path_buf)).unwrap_or_default();
            let text = text.clone();
            Some(cx.background_spawn(async move {
                let text = text.to_string();
                let aliases = looks_up.then(|| cataloglookup::complete(&path, &root, &text, offset)).flatten();
                let accessors = accesses.then(|| catalog::complete(&path, &root, &text, offset)).flatten();
                (aliases, accessors)
            }))
        });
        let pom = self.pom.get();
        let ask = (!only_templates && !in_id && arrived.is_none()).then(|| {
            self.ask(&self.completion, text.len(), cx, move |host, w, id, doc| async move {
                if let Some((path, rope)) = makefile {
                    let whole = rope.to_string();
                    let found = tokio::task::spawn_blocking(move || {
                        ide_buildfiles::makefile_names::completion(&path, &whole, offset)
                    });
                    let items = found.await.ok().flatten().map(|(range, kind, names)| {
                        let detail =
                            if kind == ide_buildfiles::makefile_names::Kind::Target { "target" } else { "variable" };
                        let item =
                            |label: String| ide_buildfiles::compose::Item { insert: label.clone(), label, detail };
                        names.into_iter().map(|n| compose_item(&item(n), &rope, range.clone())).collect()
                    });
                    let items = items.unwrap_or_default();
                    return Ok((ide_lsp::types::CompletionList { is_incomplete: false, items }, false));
                }
                if let Some((path, rope, language)) = django
                    && let Some((from, found)) =
                        crate::lang::py::django::complete(&host, &w, path, rope.to_string(), offset, &language).await
                {
                    let items = found.iter().map(|o| django_item(o, &rope, from..offset)).collect();
                    return Ok((ide_lsp::types::CompletionList { is_incomplete: false, items }, false));
                }
                if let Some((rope, language, likely)) = sql
                    && likely.await.unwrap_or(true)
                    && let Some((range, names)) =
                        crate::database::sqlstrings::complete(&host, &w, &language, &rope.to_string(), offset).await
                {
                    let items = names.iter().map(|n| sql_item(n, &rope, range.clone())).collect();
                    return Ok((ide_lsp::types::CompletionList { is_incomplete: false, items }, false));
                }
                if let Some((path, rope, env)) = test_id
                    && let (whole, at) = (rope.to_string(), offset as u32)
                    && let Ok(Some(found)) = if env {
                        ide_host::ops::nav::nav_env_names(&host, &w, path, whole, at).await
                    } else {
                        ide_host::ops::nav::nav_test_id_names(&host, &w, path, whole, at, id).await
                    }
                    && !found.names.is_empty()
                {
                    let items = found.names.iter().map(|n| test_id_item(n, &rope, found.replace.clone())).collect();
                    return Ok((ide_lsp::types::CompletionList { is_incomplete: false, items }, false));
                }
                if let Some((path, range)) = requirements
                    && let Some(list) =
                        crate::lang::py::packages::reqcomplete::complete(&host, &w, &path, range, id).await
                {
                    return Ok((list, false));
                }
                if let Some((file, path, rope)) = expression {
                    let whole = rope.to_string();
                    let (host, w) = (host.clone(), w.clone());
                    let found = tokio::task::spawn_blocking(move || {
                        let read = |uses: &str| {
                            let used = crate::lang::config::workflows::local_file(&path, uses)?;
                            crate::backend::text_of(&host, &w, &used).ok()
                        };
                        crate::lang::config::workflowexpr::complete(&whole, offset, file, explicit, &read)
                    });
                    if let Ok(Some(found)) = found.await {
                        let range = found.range;
                        let item = |i| expression_item(i, &rope, range.clone());
                        let items = found.items.into_iter().map(item).collect();
                        return Ok((ide_lsp::types::CompletionList { is_incomplete: false, items }, false));
                    }
                }
                if let Some((request, path)) = fstring.zip(path) {
                    let (copy, at) = (request.text.clone(), request.pos);
                    let found = ide_host::ops::lsp::lsp_snapshot_completion(&host, &w, path, copy, at, id).await?;
                    let items = found.into_iter().filter_map(|i| request.item(i)).collect();
                    return Ok((ide_lsp::types::CompletionList { is_incomplete: false, items }, false));
                }
                // What pops up while typing waits for the user to ask when background requests are blocked.
                let online = explicit || !host.background_requests_blocked();
                if let Some(whole) = coordinates.filter(|_| online) {
                    let at = whole[..offset.min(whole.len())].encode_utf16().count() as u32;
                    let found =
                        ide_host::ops::build::maven_dependency_completion(&host, &w, doc, at, RequestId::next()).await;
                    if let Ok(Some(found)) = found
                        && !found.options.is_empty()
                    {
                        return Ok((coordinate_items(&whole, pom, found), false));
                    }
                }
                if let Some(whole) = package_json.filter(|_| online) {
                    let at = crate::lang::rust::packages::manifest::units(&whole, offset);
                    let found = ide_host::ops::dependencies::dependency_versions(&host, &w, doc, Some(at), id).await;
                    if let Some(item) =
                        found.ok().into_iter().flatten().find(|i| i.dependency.from <= at && at <= i.dependency.to)
                    {
                        return Ok((crate::lang::rust::packages::manifest::version_list(&whole, at, &item), true));
                    }
                }
                // The features of a dependency whose sources are here come from its own manifest, also offline.
                if let Some((offset, whole)) = manifest.zip(feature_of)
                    && let Ok(Some(found)) =
                        ide_host::ops::dependencies::cargo_dependency_features(&host, &w, doc, offset, id).await
                {
                    return Ok((crate::lang::rust::packages::manifest::feature_list(&whole, found), false));
                }
                // A Cargo.toml completes crate names, versions and features from crates.io, in the host's order.
                let cargo = ide_host::ops::dependencies::cargo_completion;
                if let Some(offset) = manifest.filter(|_| online)
                    && let Ok(Some(found)) = cargo(&host, &w, doc, offset, id).await
                {
                    return Ok((crate::lang::rust::packages::manifest::completion_list(found), true));
                }
                ide_host::ops::lsp::lsp_completion(&host, &w, id, doc, pos, character, on_early)
                    .await
                    .map(|list| (list, false))
            })
        });
        let before = text_before(&text, offset);
        let pydantic = self.python && crate::lang::py::python::maybe_pydantic_slot(&before);
        let at_fixture = pydantic || self.python && crate::lang::py::python::maybe_fixture_slot(&before);
        let in_django = (self.python && !only_templates && crate::lang::py::django::maybe_name(&before))
            .then(|| self.view.upgrade().map(|v| (v.read(cx).path.clone(), text.to_string())))
            .flatten();
        // The name of a Flask endpoint has dots.
        let endpoint = in_django.as_ref().and_then(|(_, whole)| crate::lang::py::django::endpoint_start(whole, offset));
        let named = in_django.map(|(path, whole)| {
            self.ask(&Slot::default(), text.len(), cx, move |host, w, _, _| async move {
                Ok(crate::lang::py::django::python_names(&host, &w, path, whole, offset).await)
            })
        });
        let fixtures = (at_fixture && !only_templates).then(|| {
            self.ask(&Slot::default(), text.len(), cx, move |host, w, _, doc| async move {
                Ok(crate::lang::py::python::fixture_completions(&host, &w, doc, pos, pydantic).await)
            })
        });
        // Phoxite leaves out the keywords that go on with a `switch`, a `try` or an expression.
        let keywords = self
            .view
            .upgrade()
            .filter(|v| !only_templates && v.read(cx).language == "php")
            .map(|_| (self.backend.host.syntax(), text.to_string()))
            .map(|(syntax, text)| cx.background_spawn(async move { syntax.php_continuing_keywords(&text, offset) }));
        let word = word_start(&text, offset);
        if self.project_names.get().is_some_and(|start| start != word) {
            self.project_names.set(None);
        }
        let wanted = self.python && !only_templates && word < offset && self.project_names.get().is_some();
        let project_names = self.view.upgrade().filter(|_| wanted).map(|v| {
            let (path, whole) = (v.read(cx).path.clone(), text.to_string());
            self.ask(&Slot::default(), text.len(), cx, move |host, w, _, _| async move {
                project_names(&host, &w, path, whole, word..offset).await
            })
        });
        let sass = self.view.upgrade().filter(|_| !only_templates).and_then(|v| {
            let language = &v.read(cx).language;
            matches!(language.as_str(), "scss" | "vue" | "svelte")
                .then(|| crate::lang::web::sassmembers::prefix(language, &text.to_string(), offset))
                .flatten()
        });
        let sass = sass.map(|at| {
            let from = at.from;
            let task = self.ask(&Slot::default(), text.len(), cx, move |host, w, _, doc| async move {
                let members = ide_host::ops::nav::web_sass_members(&host, &w, doc).await?;
                Ok(crate::lang::web::sassmembers::items(&members, &at))
            });
            (from, task)
        });
        let parens = self.parens();
        let docs_on = self.backend.effective().editor.completion.show_documentation;
        let extras_cell = self.extras.clone();
        let listed_cell = self.listed.clone();
        let (view, config) = (self.view.clone(), self.backend.dirs.config.clone());
        let backend = self.backend.clone();
        let (remainder, window) = (self.remainder.clone(), window.window_handle());
        let asking = Rc::new(offset);
        *self.asking.borrow_mut() = Rc::downgrade(&asking);
        cx.spawn(async move |cx| {
            let _asking = asking;
            let asked = match ask {
                Some(task) => match futures::future::select(task, early_rx).await {
                    Either::Left((all, _)) => all,
                    Either::Right((Ok(first), rest)) if any_matches(&first.items, &text, offset) => {
                        let (view, text) = (view.clone(), text.clone());
                        let waiting = cx.spawn({
                            let remainder = remainder.clone();
                            async move |cx| {
                                let Ok((list, _)) = rest.await else { return };
                                // Ends this task: nothing may be awaited from here on.
                                let last = remainder.replace(Remainder::Arrived(text, offset, list));
                                window
                                    .update(cx, |_, window, cx| -> Result<()> {
                                        let state = view.read_with(cx, |v, _| v.state.clone())?;
                                        state.update(cx, |s, cx| s.refresh_completions(window, cx));
                                        Ok(())
                                    })
                                    .ok();
                                drop(last);
                            }
                        });
                        *remainder.borrow_mut() = Remainder::Waiting(waiting);
                        Ok((first, false))
                    }
                    // Nothing the plugins sent matches what is typed: wait for everyone.
                    Either::Right((_, rest)) => rest.await,
                },
                None => {
                    let none = || ide_lsp::types::CompletionList { is_incomplete: false, items: Vec::new() };
                    Ok((arrived.unwrap_or_else(none), false))
                }
            };
            let own_order = asked.as_ref().is_ok_and(|(_, own)| *own);
            let asked = asked.map(|(list, _)| list);
            let go_return = match view.read_with(cx, |v, cx| go_return(&backend, &v.language, &text, offset, cx)) {
                Ok(task) => task.await,
                Err(_) => None,
            };
            let rows = template_rows(&view, &config, &text, offset, only_templates, go_return.as_deref(), cx);
            let mut fixtures = match fixtures {
                Some(task) => task.await.unwrap_or_default(),
                None => Vec::new(),
            };
            if let Some(task) = named {
                fixtures.extend(task.await.unwrap_or_default());
            }
            let project_names = match project_names {
                Some(task) => task.await.unwrap_or_default(),
                None => Vec::new(),
            };
            let (sass_from, sass) = match sass {
                Some((from, task)) => (from, task.await.unwrap_or_default()),
                None => (offset, Vec::new()),
            };
            let keywords = match keywords {
                Some(task) => task.await,
                None => Vec::new(),
            };
            let (aliases, accessors) = match from_catalogs {
                Some(task) => task.await,
                None => (None, None),
            };
            let mut list = match asked {
                Ok(list) => list,
                Err(e)
                    if rows.is_empty()
                        && keywords.is_empty()
                        && fixtures.is_empty()
                        && project_names.is_empty()
                        && sass.is_empty()
                        && own_rows.is_none()
                        && aliases.is_none()
                        && accessors.is_none()
                        && elements.is_none()
                        && http.is_none() =>
                {
                    *listed_cell.borrow_mut() = Listed { text: Some(text), offset, items: Vec::new() };
                    return Err(e);
                }
                Err(_) => ide_lsp::types::CompletionList { is_incomplete: false, items: Vec::new() },
            };
            // A server snippet named like a template would be listed twice; the template wins.
            let own: std::collections::HashSet<&str> = rows.iter().map(|r| r.label.as_str()).collect();
            list.items
                .retain(|i| i.kind != Some(ide_lsp::types::CompletionKind::Snippet) || !own.contains(i.label.as_str()));
            without_duplicates(&mut list.items);
            let is_keyword = |i: &CompletionItem| i.kind == Some(ide_lsp::types::CompletionKind::Keyword);
            for keyword in keywords {
                if !list.items.iter().any(|i| is_keyword(i) && i.label == keyword) {
                    let item = named_item(keyword, "", &text, offset);
                    let kind = Some(ide_lsp::types::CompletionKind::Keyword);
                    list.items.push(CompletionItem { kind, ..item });
                }
            }
            // A server that knows the catalog names the next part of an accessor.
            let accessors = accessors.as_ref().filter(|(range, found)| {
                let part = text.slice(range.start..offset).to_string().matches('.').count();
                let known = |a: &str| list.items.iter().any(|i| Some(i.label.as_str()) == a.split('.').nth(part));
                !found.iter().any(|(a, _)| known(a))
            });
            let word = word_start(&text, offset);
            let typed = if own_order { String::new() } else { text.slice(word..offset).to_string() };
            // An item replacing more than the word (`kotlinx-coroutines-c` in a coordinate) is matched on all of it.
            let typed_for = |i: &CompletionItem| match i.replace_range.as_ref().map(|r| offset_of(&text, r.start)) {
                Some(start) if start < word && !own_order => text.slice(start..offset).to_string(),
                _ => typed.clone(),
            };
            let mut all: Vec<(i32, String, CompletionItem)> =
                std::mem::take(&mut list.items).into_iter().map(|i| (0, typed_for(&i), i)).collect();
            all.extend(rows.iter().map(|r| (r.boost, r.typed.clone(), template_item(r, &text, offset))));
            // Nearest first, as pytest picks them, and ahead of the server's names.
            let n = fixtures.len() as i32;
            let fixture = |(i, (name, place)): (usize, &(String, String))| {
                let mut item = named_item(name, place, &text, offset);
                let Some(from) = endpoint else { return (50 + n - i as i32, typed.clone(), item) };
                item.replace_range = Some(ide_core::Range { start: pos_at(&text, from), end: pos_at(&text, offset) });
                (50 + n - i as i32, text.slice(from..offset).to_string(), item)
            };
            all.extend(fixtures.iter().enumerate().map(fixture));
            // The server lists some of them itself, from the same module.
            let listed = |i: &CompletionItem| {
                all.iter().any(|(_, _, o)| {
                    o.label == i.label
                        && (o.additional_edits == i.additional_edits || o.label_description == i.label_description)
                })
            };
            let extra: Vec<_> = project_names.into_iter().filter(|i| !listed(i)).collect();
            all.extend(extra.into_iter().map(|i| (0, typed.clone(), i)));
            if let Some((range, found)) = &own_rows {
                let typed = text.slice(range.start..offset).to_string();
                all.extend(found.iter().map(|i| (60, typed.clone(), compose_item(i, &text, range.clone()))));
            }
            if let Some((range, found)) = &http {
                // The methods in the order they are used.
                let typed = text.slice(range.start..offset).to_string();
                let item = |(n, i): (usize, &crate::http::httpedit::Item)| {
                    let row =
                        CompletionItem { sort_text: Some(format!("{n:02}")), ..http_item(i, &text, range.clone()) };
                    (60, typed.clone(), row)
                };
                all.extend(found.iter().enumerate().map(item));
            }
            let typed_name = text.slice(sass_from..offset).to_string();
            all.extend(sass.iter().map(|i| (0, typed_name.clone(), sass_item(i, &text, sass_from, offset))));
            if let Some((range, found)) = &elements {
                let typed = text.slice(range.start + 1..offset).to_string();
                let replaced = ide_core::Range { start: pos_at(&text, range.start), end: pos_at(&text, range.end) };
                // An XML server's own row for the element would insert less.
                all.retain(|(_, _, i)| !found.iter().any(|e| i.label.trim_matches(['<', '>', '/']) == e.name));
                all.extend(found.iter().enumerate().map(|(n, e)| {
                    let item = CompletionItem {
                        insert_text: e.snippet.clone(),
                        is_snippet: true,
                        sort_text: Some(format!("{n:02}")),
                        kind: Some(ide_lsp::types::CompletionKind::Property),
                        replace_range: Some(replaced),
                        ..named_item(e.name, "", &text, offset)
                    };
                    (60, typed.clone(), item)
                }));
            }
            for (range, found) in aliases.iter().chain(accessors) {
                let typed = text.slice(range.start..offset).to_string();
                let replaced = ide_core::Range { start: pos_at(&text, range.start), end: pos_at(&text, range.end) };
                all.extend(found.iter().map(|(alias, detail)| {
                    let item = named_item(alias, detail, &text, offset);
                    (60, typed.clone(), CompletionItem { replace_range: Some(replaced), ..item })
                }));
            }
            list.items = rank(all);
            let extras: Vec<Extra> = list
                .items
                .iter()
                .enumerate()
                .map(|(index, i)| {
                    let (range, snippet) = insertion(i, &text, offset, parens);
                    let snippet = if close.is_some() { with_brace(snippet) } else { snippet };
                    let edits = i.additional_edits.clone();
                    let behind = edits
                        .iter()
                        .map(|e| (offset_of(&text, e.range.start)..offset_of(&text, e.range.end), e))
                        .filter(|(r, _)| r.start >= range.end && r.end > range.start)
                        .map(|(r, e)| (r.start - range.end..r.end - range.end, e.new_text.clone()))
                        .collect();
                    Extra { index, start: range.start, snippet, edits, behind, resolved: false }
                })
                .collect();
            let items = list
                .items
                .iter()
                .enumerate()
                .map(|(n, i)| {
                    let mut item = lsp_item(i, &text, offset, n, parens);
                    if let Some(close) = close
                        && let Some(lsp_types::CompletionTextEdit::Edit(edit)) = &mut item.text_edit
                    {
                        edit.new_text = with_brace(insertion(i, &text, offset, parens).1).text;
                        edit.range.end = edit.range.end.max(text.offset_to_position(close));
                    }
                    // Docs the server sent inline have nothing to resolve; they wait for the setting.
                    if docs_on && i.data.is_none() {
                        item
                    } else {
                        lsp_types::CompletionItem { documentation: None, ..item }
                    }
                })
                .collect();
            *extras_cell.0.borrow_mut() = extras;
            *listed_cell.borrow_mut() = Listed { text: Some(text), offset, items: list.items };
            Ok(lsp_types::CompletionResponse::Array(items))
        })
    }

    fn inline_completion(
        &self,
        text: &Rope,
        offset: usize,
        _: lsp_types::InlineCompletionContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<lsp_types::InlineCompletionResponse>> {
        let none = || Task::ready(Ok(lsp_types::InlineCompletionResponse::Array(Vec::new())));
        let settings = self.backend.effective().editor.inline_completion;
        let language = self.view.upgrade().map(|v| v.read(cx).language.clone());
        if !settings.enabled
            || language.is_none_or(|l| settings.disabled_languages.contains(&l))
            || self.inline_backoff.get().is_some_and(|until| Instant::now() < until)
        {
            return none();
        }
        let (text, pos) = (text.clone(), pos_at(text, offset));
        let ask = self.ask(&self.inline, text.len(), cx, move |host, w, id, doc| async move {
            ide_host::ops::lsp::lsp_inline_completion(&host, &w, id, doc, pos, true).await
        });
        let backoff = self.inline_backoff.clone();
        cx.spawn(async move |_| {
            let items = match ask.await {
                Ok(items) => items,
                Err(e) => {
                    let unavailable = e
                        .downcast_ref::<ide_core::IdeError>()
                        .is_some_and(|e| e.kind == ide_core::error::ErrorKind::Unavailable);
                    if unavailable {
                        backoff.set(Some(Instant::now() + INLINE_BACKOFF));
                    }
                    return Err(e);
                }
            };
            let items = items.iter().filter_map(|i| inline_rest(i, &text, offset));
            let items = items.map(|insert_text| lsp_types::InlineCompletionItem {
                insert_text,
                filter_text: None,
                range: None,
                command: None,
                insert_text_format: None,
            });
            Ok(lsp_types::InlineCompletionResponse::Array(items.collect()))
        })
    }

    fn inline_completion_debounce(&self) -> Duration {
        let settings = self.backend.effective().editor.inline_completion;
        if settings.only_on_pause { Duration::from_millis(settings.pause_ms.into()) } else { INLINE_DELAY }
    }

    fn resolve_item(&self, item: &lsp_types::CompletionItem, cx: &mut App) -> Task<Result<lsp_types::CompletionItem>> {
        let index = item.data.as_ref().and_then(|d| d.as_u64()).map(|n| n as usize);
        let found = {
            let listed = self.listed.borrow();
            index
                .and_then(|n| listed.items.get(n))
                .filter(|i| i.data.is_some())
                .cloned()
                .zip(listed.text.clone())
                .map(|(i, t)| (i, t, listed.offset))
        };
        let (Some(index), Some((host_item, text, offset))) = (index, found) else {
            return Task::ready(Ok(item.clone()));
        };
        let asked = host_item.clone();
        let ask = self.ask(&self.resolving, text.len(), cx, move |host, w, _, doc| async move {
            ide_host::ops::lsp::lsp_resolve_completion(&host, &w, doc, asked).await
        });
        let (extras, parens) = (self.extras.clone(), self.parens());
        let completion = self.backend.effective().editor.completion;
        cx.spawn(async move |cx| {
            let mut resolved = ask.await?;
            if resolved.documentation.is_none() {
                resolved.documentation = host_item.documentation.clone();
            }
            extras.resolved(index, resolved.additional_edits.clone());
            let mut item = lsp_item(&resolved, &text, offset, index, parens);
            if completion.show_documentation {
                cx.background_executor().timer(Duration::from_millis(completion.documentation_delay.into())).await;
            } else {
                item.documentation = None;
            }
            Ok(item)
        })
    }

    fn is_completion_trigger(&self, at: usize, new_text: &str, cx: &mut App) -> bool {
        let mut chars = new_text.chars();
        if self.pom.get() && matches!(new_text, "<" | "-") {
            return true;
        }
        // `@param` in a docstring, the names and filters of a template.
        let language = || self.view.upgrade().map(|v| v.read(cx).language.clone()).unwrap_or_default();
        if self.python && new_text == "@"
            || matches!(new_text, "'" | "\"" | "''" | "\"\"" | "/" | "|")
                && crate::lang::py::django::applies(&language())
        {
            return true;
        }
        let (Some(c), None) = (chars.next(), chars.next()) else { return false };
        if c.is_alphanumeric() || matches!(c, '_' | '.' | ':') {
            return true;
        }
        let language = language();
        if c == '>' && matches!(language.as_str(), "c" | "cpp" | "objective-c" | "objective-cpp" | "php") {
            return self.view.upgrade().is_some_and(|v| v.read(cx).typed_after(at, '-'));
        }
        // The address, the heading and the label of a link; elsewhere nothing is offered.
        if language == "markdown" && matches!(c, '(' | '[' | '#' | '/') {
            return true;
        }
        if has_own_triggers(&language) || c.is_whitespace() {
            return false;
        }
        if let Some(known) = &*self.triggers.borrow() {
            return known.iter().any(|t| t == new_text);
        }
        self.learn_triggers(&language, cx);
        false
    }
}
