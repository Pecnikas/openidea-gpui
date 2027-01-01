//! `lsp-types` ⇄ IDE type mapping, including position-encoding conversion.

use super::text::{DocText, Encoding, convert_offsets};
use super::uri::{uri_target, uri_to_path};
use crate::types::*;
use ide_core::{
    Diagnostic, FileEdit, Location, OutlineItem, Pos, Range, ServerId, Severity, SymbolKind, TextEdit, WorkspaceEdit,
};
use lsp_types as lsp;
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub type Lookup<'a> = Box<dyn Fn(&Path) -> Option<Arc<DocText>> + Send + Sync + 'a>;

/// Converts server positions to IDE coordinates. For UTF-16 servers this is
/// the identity; otherwise line text comes from open documents or disk.
type MapLocation<'a> = Box<dyn Fn(Location) -> Option<Location> + Send + Sync + 'a>;
type MapEdit<'a> = Box<dyn Fn(&mut WorkspaceEdit) + Send + Sync + 'a>;

pub struct Conv<'a> {
    pub enc: Encoding,
    map_location: Option<MapLocation<'a>>,
    map_edit: Option<MapEdit<'a>>,
    lookup: Lookup<'a>,
    cache: Mutex<HashMap<PathBuf, Option<Arc<DocText>>>>,
}

impl<'a> Conv<'a> {
    pub fn new(enc: Encoding, lookup: impl Fn(&Path) -> Option<Arc<DocText>> + Send + Sync + 'a) -> Self {
        Self { enc, lookup: Box::new(lookup), cache: Mutex::new(HashMap::new()), map_location: None, map_edit: None }
    }

    pub fn with_injections(
        mut self,
        location: impl Fn(Location) -> Option<Location> + Send + Sync + 'a,
        edit: impl Fn(&mut WorkspaceEdit) + Send + Sync + 'a,
    ) -> Self {
        self.map_location = Some(Box::new(location));
        self.map_edit = Some(Box::new(edit));
        self
    }

    #[cfg(test)]
    pub fn utf16() -> Conv<'static> {
        Conv::new(Encoding::Utf16, |_| None)
    }

    fn text(&self, path: &Path) -> Option<Arc<DocText>> {
        // A hit is the common case (`pos` runs for every token, diagnostic and edit), so look
        // it up by borrowed key rather than allocating one. The lookup and file read of a miss
        // run outside the lock: they can be slow and lookup takes locks of its own.
        let cached = self.cache.lock().get(path).cloned();
        if let Some(cached) = cached {
            return cached;
        }
        let text =
            (self.lookup)(path).or_else(|| std::fs::read_to_string(path).ok().map(|t| Arc::new(DocText::new(&t))));
        self.cache.lock().entry(path.to_owned()).or_insert(text).clone()
    }

    pub fn pos(&self, path: &Path, p: lsp::Position) -> Pos {
        if self.enc == Encoding::Utf16 {
            return Pos::new(p.line, p.character);
        }
        match self.text(path) {
            Some(text) => text.lsp_to_ide(self.enc, p),
            None => Pos::new(p.line, p.character),
        }
    }

    /// IDE → server, for a file that may not be open; `None` when its text can't be read.
    pub fn lsp_pos(&self, path: &Path, p: Pos) -> Option<lsp::Position> {
        if self.enc == Encoding::Utf16 {
            return Some(lsp::Position::new(p.line, p.col));
        }
        Some(self.text(path)?.ide_to_lsp(self.enc, p))
    }

    pub fn range(&self, path: &Path, r: lsp::Range) -> Range {
        Range::new(self.pos(path, r.start), self.pos(path, r.end))
    }

    /// Non-`file:` targets (library classes from `jdt://` and the like) are
    /// kept as virtual locations rather than dropped.
    pub fn location(&self, loc: &lsp::Location) -> Option<Location> {
        let (path, uri) = uri_target(loc.uri.as_str());
        let range = self.range(&path, loc.range);
        let loc = Location { path: path.into(), range, uri };
        match &self.map_location {
            Some(map) => map(loc),
            None => Some(loc),
        }
    }

    pub fn text_edit(&self, path: &Path, e: lsp::TextEdit) -> TextEdit {
        TextEdit { range: self.range(path, e.range), new_text: e.new_text }
    }

    pub fn text_edits(&self, path: &Path, edits: Vec<lsp::TextEdit>) -> Vec<TextEdit> {
        edits.into_iter().map(|e| self.text_edit(path, e)).collect()
    }
}

/// IDE → server for positions inside an open document.
pub fn lsp_range(text: &DocText, enc: Encoding, r: Range) -> lsp::Range {
    lsp::Range::new(text.ide_to_lsp(enc, r.start), text.ide_to_lsp(enc, r.end))
}

pub fn lsp_text_edit(text: &DocText, enc: Encoding, e: &TextEdit) -> lsp::TextEdit {
    lsp::TextEdit { range: lsp_range(text, enc, e.range), new_text: e.new_text.clone() }
}

/// Saturates the `line` and `character` of each position in a server's message to `u32`, the type
/// they are read into, where one out of range rejects the whole message. bash-language-server
/// formats a file up to `Number.MAX_VALUE` (a float on the wire); applying an edit clamps a
/// position past the end of the text.
pub(crate) fn clamp_positions(value: &mut Value) {
    match value {
        Value::Array(values) => values.iter_mut().for_each(clamp_positions),
        Value::Object(fields) => {
            if fields.contains_key("line") && fields.contains_key("character") {
                for key in ["line", "character"] {
                    if let Some(number) = fields.get_mut(key) {
                        saturate(number);
                    }
                }
            }
            for (key, value) in fields.iter_mut() {
                // Opaque payloads must survive resolve/execute round trips unchanged.
                if !matches!(key.as_str(), "data" | "arguments") {
                    clamp_positions(value);
                }
            }
        }
        _ => {}
    }
}

/// Makes a number that isn't a `u32` one: saturated, without its fraction.
fn saturate(number: &mut Value) {
    let Some(n) = number.as_f64() else { return };
    let saturated = n.clamp(0.0, f64::from(u32::MAX)) as u32;
    if number.as_u64() != Some(u64::from(saturated)) {
        *number = saturated.into();
    }
}

pub fn symbol_kind(k: lsp::SymbolKind) -> SymbolKind {
    use lsp::SymbolKind as L;
    match k {
        L::FILE => SymbolKind::File,
        L::MODULE => SymbolKind::Module,
        L::NAMESPACE => SymbolKind::Namespace,
        L::PACKAGE => SymbolKind::Package,
        L::CLASS => SymbolKind::Class,
        L::METHOD => SymbolKind::Method,
        L::PROPERTY => SymbolKind::Property,
        L::FIELD => SymbolKind::Field,
        L::CONSTRUCTOR => SymbolKind::Constructor,
        L::ENUM => SymbolKind::Enum,
        L::INTERFACE => SymbolKind::Interface,
        L::FUNCTION => SymbolKind::Function,
        L::VARIABLE | L::ARRAY | L::OBJECT => SymbolKind::Variable,
        L::CONSTANT | L::STRING | L::NUMBER | L::BOOLEAN | L::NULL => SymbolKind::Constant,
        L::KEY => SymbolKind::Key,
        L::ENUM_MEMBER => SymbolKind::EnumMember,
        L::STRUCT => SymbolKind::Struct,
        L::EVENT => SymbolKind::Event,
        L::OPERATOR => SymbolKind::Operator,
        L::TYPE_PARAMETER => SymbolKind::TypeParameter,
        _ => SymbolKind::Unknown,
    }
}

pub fn completion_kind(k: lsp::CompletionItemKind) -> Option<CompletionKind> {
    use CompletionKind as C;
    use lsp::CompletionItemKind as L;
    Some(match k {
        L::TEXT => C::Text,
        L::METHOD => C::Method,
        L::FUNCTION => C::Function,
        L::CONSTRUCTOR => C::Constructor,
        L::FIELD => C::Field,
        L::VARIABLE => C::Variable,
        L::CLASS => C::Class,
        L::INTERFACE => C::Interface,
        L::MODULE => C::Module,
        L::PROPERTY => C::Property,
        L::UNIT => C::Unit,
        L::VALUE => C::Value,
        L::ENUM => C::Enum,
        L::KEYWORD => C::Keyword,
        L::SNIPPET => C::Snippet,
        L::COLOR => C::Color,
        L::FILE => C::File,
        L::REFERENCE => C::Reference,
        L::FOLDER => C::Folder,
        L::ENUM_MEMBER => C::EnumMember,
        L::CONSTANT => C::Constant,
        L::STRUCT => C::Struct,
        L::EVENT => C::Event,
        L::OPERATOR => C::Operator,
        L::TYPE_PARAMETER => C::TypeParameter,
        _ => return None,
    })
}

pub fn lsp_completion_kind(k: CompletionKind) -> lsp::CompletionItemKind {
    use CompletionKind as C;
    use lsp::CompletionItemKind as L;
    match k {
        C::Text => L::TEXT,
        C::Method => L::METHOD,
        C::Function => L::FUNCTION,
        C::Constructor => L::CONSTRUCTOR,
        C::Field => L::FIELD,
        C::Variable => L::VARIABLE,
        C::Class => L::CLASS,
        C::Interface => L::INTERFACE,
        C::Module => L::MODULE,
        C::Property => L::PROPERTY,
        C::Unit => L::UNIT,
        C::Value => L::VALUE,
        C::Enum => L::ENUM,
        C::Keyword => L::KEYWORD,
        C::Snippet => L::SNIPPET,
        C::Color => L::COLOR,
        C::File => L::FILE,
        C::Reference => L::REFERENCE,
        C::Folder => L::FOLDER,
        C::EnumMember => L::ENUM_MEMBER,
        C::Constant => L::CONSTANT,
        C::Struct => L::STRUCT,
        C::Event => L::EVENT,
        C::Operator => L::OPERATOR,
        C::TypeParameter => L::TYPE_PARAMETER,
    }
}

pub fn markup_content(m: lsp::MarkupContent) -> Markup {
    let kind = match m.kind {
        lsp::MarkupKind::Markdown => "markdown",
        lsp::MarkupKind::PlainText => "plaintext",
    };
    Markup { kind: kind.into(), value: m.value }
}

pub fn documentation(d: lsp::Documentation) -> Option<Markup> {
    let m = match d {
        lsp::Documentation::String(s) => Markup { kind: "plaintext".into(), value: s },
        lsp::Documentation::MarkupContent(m) => markup_content(m),
    };
    (!m.value.trim().is_empty()).then_some(m)
}

fn lsp_documentation(m: &Markup) -> lsp::Documentation {
    lsp::Documentation::MarkupContent(lsp::MarkupContent {
        kind: if m.kind == "markdown" { lsp::MarkupKind::Markdown } else { lsp::MarkupKind::PlainText },
        value: m.value.clone(),
    })
}

fn marked_string(m: lsp::MarkedString) -> String {
    match m {
        lsp::MarkedString::String(s) => s,
        lsp::MarkedString::LanguageString(ls) => format!("```{}\n{}\n```", ls.language, ls.value),
    }
}

pub fn hover(conv: &Conv, path: &Path, h: lsp::Hover) -> Option<Hover> {
    let contents = match h.contents {
        lsp::HoverContents::Scalar(m) => Markup { kind: "markdown".into(), value: marked_string(m) },
        lsp::HoverContents::Array(ms) => Markup {
            kind: "markdown".into(),
            value: ms.into_iter().map(marked_string).filter(|s| !s.trim().is_empty()).collect::<Vec<_>>().join("\n\n"),
        },
        lsp::HoverContents::Markup(m) => markup_content(m),
    };
    if contents.value.trim().is_empty() {
        return None;
    }
    Some(Hover { contents, range: h.range.map(|r| conv.range(path, r)) })
}

/// kotlin-lsp sends no `kind` for Java members: a synthetic property reads ` (from getX()/setX())`, a method `(args)`.
fn kind_from_label_detail(detail: Option<&str>) -> Option<CompletionKind> {
    let d = detail?;
    if d.starts_with(" (from ") {
        Some(CompletionKind::Property)
    } else if d.starts_with('(') {
        Some(CompletionKind::Method)
    } else {
        None
    }
}

/// Applies `CompletionList.itemDefaults` (LSP 3.17) to a raw item.
pub fn apply_item_defaults(item: &mut Value, defaults: Option<&Value>) {
    let (Some(defaults), Some(obj)) = (defaults.and_then(Value::as_object), item.as_object_mut()) else { return };
    for key in ["commitCharacters", "insertTextFormat", "insertTextMode", "data"] {
        if let Some(v) = defaults.get(key)
            && !obj.contains_key(key)
        {
            obj.insert(key.into(), v.clone());
        }
    }
    if let Some(range) = defaults.get("editRange")
        && !obj.contains_key("textEdit")
    {
        let new_text = obj
            .get("textEditText")
            .or_else(|| obj.get("insertText"))
            .or_else(|| obj.get("label"))
            .cloned()
            .unwrap_or_default();
        let edit = if range.get("insert").is_some() {
            serde_json::json!({ "newText": new_text, "insert": range["insert"], "replace": range["replace"] })
        } else {
            serde_json::json!({ "newText": new_text, "range": range })
        };
        obj.insert("textEdit".into(), edit);
    }
}

/// Parses a `textDocument/completion` result (array, list, or null).
pub fn parse_completion_response(v: Value) -> (bool, Vec<lsp::CompletionItem>) {
    let (incomplete, items, defaults) = match v {
        Value::Array(items) => (false, items, None),
        Value::Object(mut o) => {
            let incomplete = o.get("isIncomplete").and_then(Value::as_bool).unwrap_or(false);
            let items = match o.remove("items") {
                Some(Value::Array(a)) => a,
                _ => Vec::new(),
            };
            (incomplete, items, o.remove("itemDefaults"))
        }
        _ => (false, Vec::new(), None),
    };
    let items = items
        .into_iter()
        .filter_map(|mut item| {
            apply_item_defaults(&mut item, defaults.as_ref());
            serde_json::from_value(item).map_err(|e| tracing::debug!("skipping completion item: {e}")).ok()
        })
        .collect();
    (incomplete, items)
}

pub fn completion_item(conv: &Conv, path: &Path, item: lsp::CompletionItem, server: ServerId) -> CompletionItem {
    let mut out = CompletionItem {
        label: item.label.clone(),
        label_detail: None,
        label_description: None,
        detail: None,
        kind: None,
        documentation: None,
        sort_text: None,
        filter_text: None,
        preselect: false,
        deprecated: false,
        insert_text: String::new(),
        is_snippet: false,
        replace_range: None,
        replace_range_tab: None,
        additional_edits: Vec::new(),
        commit_characters: Vec::new(),
        command: None,
        data: None,
        server,
        distance: None,
    };
    overlay_completion(conv, path, &mut out, item, true);
    out
}

/// Writes the fields present in `item` onto `out`. With `full`, absent fields
/// reset to defaults (fresh items); otherwise they keep `out`'s values (resolve).
pub fn overlay_completion(conv: &Conv, path: &Path, out: &mut CompletionItem, item: lsp::CompletionItem, full: bool) {
    let lsp::CompletionItem {
        label,
        label_details,
        kind,
        detail,
        documentation: docs,
        deprecated,
        preselect,
        sort_text,
        filter_text,
        insert_text,
        insert_text_format,
        text_edit,
        additional_text_edits,
        command: cmd,
        commit_characters,
        data,
        tags,
        ..
    } = item;
    let description = label_details.as_ref().and_then(|d| d.description.clone());
    if let Some(d) = label_details.and_then(|d| d.detail) {
        out.label_detail = Some(d);
    }
    if let Some(d) = description.clone() {
        out.label_description = Some(d);
    }
    if let Some(d) = detail.or(description) {
        out.detail = Some(d);
    }
    if let Some(k) = kind.and_then(completion_kind) {
        out.kind = Some(k);
    }
    if out.kind.is_none() {
        out.kind = kind_from_label_detail(out.label_detail.as_deref());
    }
    if let Some(d) = docs.and_then(documentation) {
        out.documentation = Some(d);
    }
    if sort_text.is_some() || full {
        out.sort_text = sort_text;
    }
    if filter_text.is_some() || full {
        out.filter_text = filter_text;
    }
    if let Some(p) = preselect {
        out.preselect = p;
    }
    let tagged_deprecated = tags.is_some_and(|t| t.contains(&lsp::CompletionItemTag::DEPRECATED));
    if deprecated.is_some() || tagged_deprecated || full {
        out.deprecated = deprecated.unwrap_or(false) || tagged_deprecated;
    }
    let has_insert = text_edit.is_some() || insert_text.is_some();
    if has_insert || full {
        out.is_snippet = insert_text_format == Some(lsp::InsertTextFormat::SNIPPET);
        match text_edit {
            Some(lsp::CompletionTextEdit::Edit(e)) => {
                out.replace_range = Some(conv.range(path, e.range));
                out.replace_range_tab = None;
                out.insert_text = e.new_text;
            }
            Some(lsp::CompletionTextEdit::InsertAndReplace(e)) => {
                let insert = conv.range(path, e.insert);
                let replace = conv.range(path, e.replace);
                out.replace_range = Some(insert);
                out.replace_range_tab = (replace != insert).then_some(replace);
                out.insert_text = e.new_text;
            }
            None => {
                out.replace_range = None;
                out.replace_range_tab = None;
                out.insert_text = insert_text.unwrap_or(label);
            }
        }
    }
    if let Some(edits) = additional_text_edits {
        out.additional_edits = conv.text_edits(path, edits);
    } else if full {
        out.additional_edits.clear();
    }
    if let Some(c) = commit_characters {
        out.commit_characters = c;
    }
    if let Some(c) = cmd {
        out.command = Some(command(c));
    }
    if data.is_some() || full {
        out.data = data;
    }
}

/// Rebuilds the server-side item for `completionItem/resolve`.
pub fn lsp_completion_item(text: &DocText, enc: Encoding, item: &CompletionItem) -> lsp::CompletionItem {
    let text_edit = item.replace_range.map(|insert| match item.replace_range_tab {
        Some(replace) => lsp::CompletionTextEdit::InsertAndReplace(lsp::InsertReplaceEdit {
            new_text: item.insert_text.clone(),
            insert: lsp_range(text, enc, insert),
            replace: lsp_range(text, enc, replace),
        }),
        None => lsp::CompletionTextEdit::Edit(lsp::TextEdit {
            range: lsp_range(text, enc, insert),
            new_text: item.insert_text.clone(),
        }),
    });
    lsp::CompletionItem {
        label: item.label.clone(),
        label_details: (item.label_detail.is_some() || item.label_description.is_some()).then(|| {
            lsp::CompletionItemLabelDetails {
                detail: item.label_detail.clone(),
                description: item.label_description.clone(),
            }
        }),
        kind: item.kind.map(lsp_completion_kind),
        detail: item.detail.clone(),
        documentation: item.documentation.as_ref().map(lsp_documentation),
        deprecated: item.deprecated.then_some(true),
        preselect: item.preselect.then_some(true),
        sort_text: item.sort_text.clone(),
        filter_text: item.filter_text.clone(),
        insert_text: text_edit.is_none().then(|| item.insert_text.clone()),
        insert_text_format: Some(if item.is_snippet {
            lsp::InsertTextFormat::SNIPPET
        } else {
            lsp::InsertTextFormat::PLAIN_TEXT
        }),
        insert_text_mode: None,
        text_edit,
        additional_text_edits: (!item.additional_edits.is_empty())
            .then(|| item.additional_edits.iter().map(|e| lsp_text_edit(text, enc, e)).collect()),
        command: item.command.as_ref().map(lsp_command),
        commit_characters: (!item.commit_characters.is_empty()).then(|| item.commit_characters.clone()),
        data: item.data.clone(),
        tags: None,
    }
}

/// `InlineCompletionList | InlineCompletionItem[] | null` → items (malformed ones skipped).
pub fn inline_completion_items(conv: &Conv, path: &Path, v: Value, server: ServerId) -> Vec<InlineCompletionItem> {
    let items = match v {
        Value::Array(a) => a,
        Value::Object(mut o) => match o.remove("items") {
            Some(Value::Array(a)) => a,
            _ => Vec::new(),
        },
        _ => Vec::new(),
    };
    items
        .into_iter()
        .filter_map(|it| {
            let insert_text = match it.get("insertText")? {
                Value::String(s) => s.clone(),
                Value::Object(o) if o.get("kind").and_then(Value::as_str) == Some("snippet") => {
                    snippet_text(o.get("value")?.as_str()?)
                }
                _ => return None,
            };
            let range = it
                .get("range")
                .and_then(|r| serde_json::from_value::<lsp::Range>(r.clone()).ok())
                .map(|r| conv.range(path, r));
            let filter_text = it.get("filterText").and_then(Value::as_str).map(str::to_owned);
            let cmd = it.get("command").and_then(|c| serde_json::from_value::<lsp::Command>(c.clone()).ok());
            Some(InlineCompletionItem { insert_text, range, filter_text, command: cmd.map(command), server })
        })
        .filter(|i| !i.insert_text.is_empty())
        .collect()
}

/// The text a snippet inserts with every placeholder at its default:
/// `foo(${1:a}, $2)$0` → `foo(a, )`; a choice takes its first option.
pub fn snippet_text(snippet: &str) -> String {
    fn parse(chars: &[char], i: &mut usize, out: &mut String, nested: bool) {
        while let Some(&ch) = chars.get(*i) {
            let next = chars.get(*i + 1).copied();
            match ch {
                '\\' if next.is_some() => {
                    out.extend(next);
                    *i += 2;
                }
                '}' if nested => {
                    *i += 1;
                    return;
                }
                '$' if next.is_some_and(|c| c.is_ascii_digit()) => {
                    *i += 1;
                    while chars.get(*i).is_some_and(char::is_ascii_digit) {
                        *i += 1;
                    }
                }
                '$' if next == Some('{') => {
                    *i += 2;
                    while chars.get(*i).is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_') {
                        *i += 1;
                    }
                    match chars.get(*i) {
                        Some(':') => {
                            *i += 1;
                            parse(chars, i, out, true);
                        }
                        Some('|') => {
                            *i += 1;
                            let mut first = true;
                            while let Some(&c) = chars.get(*i).filter(|c| **c != '|') {
                                first &= c != ',';
                                if first {
                                    out.push(c);
                                }
                                *i += 1;
                            }
                            *i = (*i + 2).min(chars.len());
                        }
                        // `${1}`, or a variable without a default.
                        Some('}') => *i += 1,
                        _ => {}
                    }
                }
                _ => {
                    out.push(ch);
                    *i += 1;
                }
            }
        }
    }
    let chars: Vec<char> = snippet.chars().collect();
    let mut out = String::new();
    parse(&chars, &mut 0, &mut out, false);
    out
}

pub fn command(c: lsp::Command) -> Command {
    Command { title: c.title, command: c.command, arguments: c.arguments.unwrap_or_default() }
}

pub fn lsp_command(c: &Command) -> lsp::Command {
    lsp::Command {
        title: c.title.clone(),
        command: c.command.clone(),
        arguments: (!c.arguments.is_empty()).then(|| c.arguments.clone()),
    }
}

pub fn code_action(
    conv: &Conv,
    path: &Path,
    a: lsp::CodeActionOrCommand,
    server: ServerId,
    server_name: &str,
) -> CodeAction {
    match a {
        lsp::CodeActionOrCommand::Command(c) => CodeAction {
            title: c.title.clone(),
            diagnostics: Vec::new(),
            original_diagnostics: None,
            kind: None,
            is_preferred: false,
            disabled_reason: None,
            edit: None,
            command: Some(command(c)),
            data: None,
            server,
        },
        lsp::CodeActionOrCommand::CodeAction(a) => CodeAction {
            title: a.title,
            original_diagnostics: a.diagnostics.as_ref().and_then(|d| serde_json::to_string(d).ok()),
            diagnostics: a
                .diagnostics
                .unwrap_or_default()
                .into_iter()
                .map(|d| diagnostic(conv, path, d, server_name))
                .collect(),
            kind: a.kind.map(|k| k.as_str().to_owned()),
            is_preferred: a.is_preferred.unwrap_or(false),
            disabled_reason: a.disabled.map(|d| d.reason),
            edit: a.edit.map(|e| workspace_edit(conv, e)),
            command: a.command.map(command),
            data: a.data,
            server,
        },
    }
}

pub fn lsp_code_action(a: &CodeAction) -> lsp::CodeAction {
    lsp::CodeAction {
        title: a.title.clone(),
        kind: a.kind.clone().map(lsp::CodeActionKind::from),
        diagnostics: a.original_diagnostics.as_deref().and_then(|d| serde_json::from_str(d).ok()),
        edit: None,
        command: a.command.as_ref().map(lsp_command),
        is_preferred: a.is_preferred.then_some(true),
        disabled: a.disabled_reason.clone().map(|reason| lsp::CodeActionDisabled { reason }),
        data: a.data.clone(),
    }
}

/// Merges a resolved action into the original, keeping fields the server omitted.
pub fn merge_code_action(conv: &Conv, mut original: CodeAction, resolved: lsp::CodeAction) -> CodeAction {
    if let Some(e) = resolved.edit {
        original.edit = Some(workspace_edit(conv, e));
    }
    if let Some(c) = resolved.command {
        original.command = Some(command(c));
    }
    if resolved.data.is_some() {
        original.data = resolved.data;
    }
    if let Some(d) = resolved.disabled {
        original.disabled_reason = Some(d.reason);
    }
    original
}

fn uri_path(uri: &lsp::Uri) -> Option<PathBuf> {
    let p = uri_to_path(uri.as_str());
    if p.is_none() {
        tracing::debug!("ignoring non-file URI {}", uri.as_str());
    }
    p
}

pub fn workspace_edit(conv: &Conv, e: lsp::WorkspaceEdit) -> WorkspaceEdit {
    let mut files = Vec::new();
    let doc_edit = |files: &mut Vec<FileEdit>, e: lsp::TextDocumentEdit| {
        let Some(path) = uri_path(&e.text_document.uri) else { return };
        let edits = e
            .edits
            .into_iter()
            .map(|e| match e {
                lsp::OneOf::Left(e) => e,
                lsp::OneOf::Right(a) => a.text_edit,
            })
            .map(|e| conv.text_edit(&path, e))
            .collect();
        files.push(FileEdit::Edit { path: path.into(), edits, version: e.text_document.version });
    };
    if let Some(changes) = e.document_changes {
        match changes {
            lsp::DocumentChanges::Edits(edits) => edits.into_iter().for_each(|e| doc_edit(&mut files, e)),
            lsp::DocumentChanges::Operations(ops) => {
                for op in ops {
                    match op {
                        lsp::DocumentChangeOperation::Edit(e) => doc_edit(&mut files, e),
                        // An operation its `ignoreIfExists` / `ignoreIfNotExists` makes a no-op is
                        // left out (vtsls' extractions "create" the file they then edit).
                        lsp::DocumentChangeOperation::Op(lsp::ResourceOp::Create(c)) => {
                            if let Some(path) = uri_path(&c.uri) {
                                let overwrite = c.options.as_ref().and_then(|o| o.overwrite).unwrap_or(false);
                                let ignore = c.options.and_then(|o| o.ignore_if_exists).unwrap_or(false);
                                if !(ignore && !overwrite && path.exists()) {
                                    files.push(FileEdit::Create { path: path.into(), overwrite });
                                }
                            }
                        }
                        lsp::DocumentChangeOperation::Op(lsp::ResourceOp::Rename(r)) => {
                            if let (Some(from), Some(to)) = (uri_path(&r.old_uri), uri_path(&r.new_uri)) {
                                let o = r.options.as_ref();
                                let overwrite = o.and_then(|o| o.overwrite).unwrap_or(false);
                                let ignore = o.and_then(|o| o.ignore_if_exists).unwrap_or(false);
                                if !(ignore && !overwrite && to.exists()) {
                                    files.push(FileEdit::Rename { from: from.into(), to: to.into() });
                                }
                            }
                        }
                        lsp::DocumentChangeOperation::Op(lsp::ResourceOp::Delete(d)) => {
                            if let Some(path) = uri_path(&d.uri) {
                                let recursive = d.options.as_ref().and_then(|o| o.recursive).unwrap_or(false);
                                let ignore = d.options.and_then(|o| o.ignore_if_not_exists).unwrap_or(false);
                                if !(ignore && !path.exists()) {
                                    files.push(FileEdit::Delete { path: path.into(), recursive });
                                }
                            }
                        }
                    }
                }
            }
        }
    } else if let Some(changes) = e.changes {
        let mut changes: Vec<_> = changes.into_iter().collect();
        changes.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
        for (uri, edits) in changes {
            if let Some(path) = uri_path(&uri) {
                let edits = conv.text_edits(&path, edits);
                files.push(FileEdit::Edit { path: path.into(), edits, version: None });
            }
        }
    }
    let mut edit = WorkspaceEdit { files, ..Default::default() };
    if let Some(map) = &conv.map_edit {
        map(&mut edit);
    }
    edit.deduplicate();
    edit
}

/// Adds the changes of `extra`, another server's edit for the same request, to
/// `edit` where they leave its own alone: what only the other server sees
/// (Angular templates next to vtsls's TypeScript).
pub fn merge_workspace_edit(edit: &mut WorkspaceEdit, extra: WorkspaceEdit) {
    edit.preconditions.extend(extra.preconditions);
    let overlap =
        |a: &TextEdit, b: &TextEdit| a.range == b.range || (a.range.start < b.range.end && b.range.start < a.range.end);
    for file in extra.files {
        let FileEdit::Edit { path, edits, version } = file else {
            if !edit.files.contains(&file) {
                edit.files.push(file);
            }
            continue;
        };
        let own = edit.files.iter_mut().find_map(|f| match f {
            FileEdit::Edit { path: p, edits, version } if *p == path => Some((edits, version)),
            _ => None,
        });
        match own {
            Some((own, own_version)) => {
                // Conflicting versions cannot describe one consistent edit. Keep both
                // operations so transaction preflight rejects them instead of dropping a guard.
                if own_version.is_some() && version.is_some() && *own_version != version {
                    edit.files.push(FileEdit::Edit { path, edits, version });
                    continue;
                }
                *own_version = own_version.or(version);
                let added: Vec<TextEdit> = edits.into_iter().filter(|e| !own.iter().any(|o| overlap(o, e))).collect();
                if !added.is_empty() {
                    own.extend(added);
                    own.sort_by_key(|e| e.range.start);
                }
            }
            None => edit.files.push(FileEdit::Edit { path, edits, version }),
        }
    }
}

pub fn goto_response(conv: &Conv, r: lsp::GotoDefinitionResponse) -> Vec<Location> {
    let mut out: Vec<Location> = match r {
        lsp::GotoDefinitionResponse::Scalar(l) => conv.location(&l).into_iter().collect(),
        lsp::GotoDefinitionResponse::Array(ls) => ls.iter().filter_map(|l| conv.location(l)).collect(),
        lsp::GotoDefinitionResponse::Link(links) => links
            .into_iter()
            .filter_map(|l| conv.location(&lsp::Location::new(l.target_uri, l.target_selection_range)))
            .collect(),
    };
    dedup_locations(&mut out);
    out
}

/// Incremental location canonicalizer and deduplicator shared across whole-list
/// and streaming reference passes so each unique path is canonicalized at most once.
#[derive(Default)]
pub(crate) struct LocationDeduper {
    canonical: HashMap<ide_core::IpcPath, Option<PathBuf>>,
    seen: std::collections::HashSet<Location>,
}

impl LocationDeduper {
    /// Canonicalizes `location` (preserving Roslyn metadata source spellings) and
    /// returns `true` when this location has not been seen before.
    pub(crate) fn insert(&mut self, location: &mut Location) -> bool {
        let mut key = location.clone();
        if location.uri.is_none() {
            let real =
                self.canonical.entry(location.path.clone()).or_insert_with(|| dunce::canonicalize(&location.path).ok());
            if let Some(real) = real {
                key.path = real.clone().into();
                if !roslyn_metadata_source(&location.path) || !roslyn_metadata_source(real) {
                    location.path = key.path.clone();
                }
            }
        }
        self.seen.insert(key)
    }
}

/// Canonicalizes ordinary file locations for project membership and collapses aliases. Roslyn's
/// generated metadata sources keep their spelling so Roslyn recognizes them when opened.
pub fn dedup_locations(v: &mut Vec<Location>) {
    let mut deduper = LocationDeduper::default();
    v.retain_mut(|location| deduper.insert(location));
}

fn roslyn_metadata_source(path: &Path) -> bool {
    path.ancestors().skip(1).any(|dir| {
        dir.parent().and_then(Path::file_name).is_some_and(|name| name == "MetadataAsSource")
            && dir
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|id| id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
    })
}

pub fn highlight(conv: &Conv, path: &Path, h: lsp::DocumentHighlight) -> Highlight {
    let kind = match h.kind {
        Some(lsp::DocumentHighlightKind::READ) => HighlightKind::Read,
        Some(lsp::DocumentHighlightKind::WRITE) => HighlightKind::Write,
        _ => HighlightKind::Text,
    };
    Highlight { range: conv.range(path, h.range), kind }
}

pub fn document_symbols(conv: &Conv, path: &Path, r: lsp::DocumentSymbolResponse) -> Vec<OutlineItem> {
    match r {
        lsp::DocumentSymbolResponse::Nested(syms) => syms.into_iter().map(|s| document_symbol(conv, path, s)).collect(),
        lsp::DocumentSymbolResponse::Flat(syms) => {
            let mut flat: Vec<OutlineItem> = syms
                .into_iter()
                .filter(|s| uri_target(s.location.uri.as_str()).0 == path)
                .map(|s| {
                    let range = conv.range(path, s.location.range);
                    OutlineItem {
                        name: s.name,
                        detail: s.container_name,
                        kind: symbol_kind(s.kind),
                        range,
                        selection_range: range,
                        children: Vec::new(),
                        visibility: None,
                        implements: None,
                        self_type: None,
                    }
                })
                .collect();
            // Containers first: by start, then larger extent first.
            flat.sort_by(|a, b| a.range.start.cmp(&b.range.start).then(b.range.end.cmp(&a.range.end)));
            nest(flat)
        }
    }
}

fn document_symbol(conv: &Conv, path: &Path, s: lsp::DocumentSymbol) -> OutlineItem {
    OutlineItem {
        name: s.name,
        detail: s.detail.filter(|d| !d.is_empty()),
        kind: symbol_kind(s.kind),
        range: conv.range(path, s.range),
        selection_range: conv.range(path, s.selection_range),
        children: s.children.unwrap_or_default().into_iter().map(|c| document_symbol(conv, path, c)).collect(),
        visibility: None,
        implements: None,
        self_type: None,
    }
}

/// Builds a tree from flat items sorted by (start asc, end desc) using range containment.
fn nest(sorted: Vec<OutlineItem>) -> Vec<OutlineItem> {
    fn contains(outer: &Range, inner: &Range) -> bool {
        outer.start <= inner.start && inner.end <= outer.end && outer != inner
    }
    let mut roots: Vec<OutlineItem> = Vec::new();
    let mut stack: Vec<OutlineItem> = Vec::new();
    for item in sorted {
        while let Some(top) = stack.last() {
            if contains(&top.range, &item.range) {
                break;
            }
            let done = stack.pop().expect("non-empty");
            match stack.last_mut() {
                Some(parent) => parent.children.push(done),
                None => roots.push(done),
            }
        }
        stack.push(item);
    }
    while let Some(done) = stack.pop() {
        match stack.last_mut() {
            Some(parent) => parent.children.push(done),
            None => roots.push(done),
        }
    }
    roots
}

pub fn workspace_symbols(conv: &Conv, r: lsp::WorkspaceSymbolResponse) -> Vec<WorkspaceSymbol> {
    match r {
        lsp::WorkspaceSymbolResponse::Flat(syms) => syms
            .into_iter()
            .filter_map(|s| {
                Some(WorkspaceSymbol {
                    location: conv.location(&s.location)?,
                    name: s.name,
                    kind: symbol_kind(s.kind),
                    container: s.container_name,
                })
            })
            .collect(),
        lsp::WorkspaceSymbolResponse::Nested(syms) => syms
            .into_iter()
            .filter_map(|s| {
                let location = match s.location {
                    lsp::OneOf::Left(l) => conv.location(&l)?,
                    lsp::OneOf::Right(w) => {
                        let (path, uri) = uri_target(w.uri.as_str());
                        {
                            let loc = Location { path: path.into(), range: Range::default(), uri };
                            match &conv.map_location {
                                Some(map) => map(loc)?,
                                None => loc,
                            }
                        }
                    }
                };
                Some(WorkspaceSymbol { name: s.name, kind: symbol_kind(s.kind), container: s.container_name, location })
            })
            .collect(),
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The first `(` or `[` right after a name (`Take(`, `Echo<T>(`, `Grid[`), else the label's start.
fn parameter_list_start(label: &str) -> usize {
    label
        .match_indices(['(', '['])
        .find(|(i, _)| label[..*i].chars().next_back().is_some_and(|c| is_word(c) || c == '>'))
        .map_or(0, |(i, _)| i)
}

/// Where the string parameter label `name` is in `label`, at or after `from`: as a whole word
/// (`a` is not the one in `max`), else anywhere.
fn find_parameter(label: &str, name: &str, from: usize) -> Option<usize> {
    let whole = |start: usize| {
        let glued = |a: Option<char>, b: Option<char>| a.is_some_and(is_word) && b.is_some_and(is_word);
        !glued(label[..start].chars().next_back(), name.chars().next())
            && !glued(name.chars().next_back(), label[start + name.len()..].chars().next())
    };
    let rest = &label[from..];
    let mut found = rest.match_indices(name).map(|(i, _)| from + i);
    found.find(|&start| whole(start)).or_else(|| rest.find(name).map(|i| from + i))
}

pub fn signature_help(conv_enc: Encoding, h: lsp::SignatureHelp) -> Option<SignatureHelp> {
    if h.signatures.is_empty() {
        return None;
    }
    let active_signature = h.active_signature.unwrap_or(0).min(h.signatures.len() as u32 - 1);
    let sig_active_param = h.signatures.get(active_signature as usize).and_then(|s| s.active_parameter);
    let active_parameter = sig_active_param.or(h.active_parameter).unwrap_or(0);
    let signatures = h
        .signatures
        .into_iter()
        .map(|s| {
            // Byte offset in the label: string labels are looked up from the parameter list on,
            // so a name in front of it isn't taken for the parameter.
            let mut search_from = parameter_list_start(&s.label);
            let parameters = s
                .parameters
                .unwrap_or_default()
                .into_iter()
                .map(|p| match p.label {
                    lsp::ParameterLabel::LabelOffsets([a, b]) => {
                        convert_offsets(&s.label, a as usize, b as usize, conv_enc)
                    }
                    lsp::ParameterLabel::Simple(name) => match find_parameter(&s.label, &name, search_from) {
                        Some(start) => {
                            search_from = start + name.len();
                            convert_offsets(&s.label, start, search_from, Encoding::Utf8)
                        }
                        None => (0, 0),
                    },
                })
                .collect();
            Signature { label: s.label, documentation: s.documentation.and_then(documentation), parameters }
        })
        .collect();
    Some(SignatureHelp { signatures, active_signature, active_parameter })
}

pub fn inlay_hint(conv: &Conv, path: &Path, h: lsp::InlayHint) -> InlayHint {
    let tooltip_text = |t: lsp::InlayHintTooltip| match t {
        lsp::InlayHintTooltip::String(s) => s,
        lsp::InlayHintTooltip::MarkupContent(m) => m.value,
    };
    let (label, parts) = match h.label {
        lsp::InlayHintLabel::String(s) => (s, Vec::new()),
        lsp::InlayHintLabel::LabelParts(parts) => {
            let label = parts.iter().map(|p| p.value.as_str()).collect();
            let parts = parts
                .into_iter()
                .map(|p| InlayLabelPart {
                    value: p.value,
                    tooltip: p.tooltip.map(|t| match t {
                        lsp::InlayHintLabelPartTooltip::String(s) => s,
                        lsp::InlayHintLabelPartTooltip::MarkupContent(m) => m.value,
                    }),
                    location: p.location.as_ref().and_then(|l| conv.location(l)),
                })
                .collect();
            (label, parts)
        }
    };
    let kind = match h.kind {
        Some(lsp::InlayHintKind::TYPE) => InlayKind::Type,
        Some(lsp::InlayHintKind::PARAMETER) => InlayKind::Parameter,
        _ => InlayKind::Other,
    };
    let tooltip = h.tooltip.map(tooltip_text);
    let text_edits = conv.text_edits(path, h.text_edits.unwrap_or_default());
    InlayHint {
        position: conv.pos(path, h.position),
        label,
        kind,
        padding_left: h.padding_left.unwrap_or(false),
        padding_right: h.padding_right.unwrap_or(false),
        tooltip,
        parts,
        text_edits,
    }
}

/// Decodes relative semantic token data into absolute UTF-16 quintuples, sorted by position.
/// Deltas are read as signed because some servers (JDT LS) emit tokens out of order; tokens that
/// land before the document start are dropped and exact duplicates removed.
pub fn decode_semantic_tokens(data: &[i64], enc: Encoding, text: Option<&DocText>) -> Vec<u32> {
    // Most servers emit tokens in document order: collect straight into the flat output, dropping
    // exact adjacent duplicates — what the stable sort + dedup below does on ordered input.
    let mut out: Vec<u32> = Vec::with_capacity(data.len() / 5 * 5);
    let mut prev_key = None;
    for token in semantic_token_quints(data, enc, text) {
        let key = (token[0], token[1]);
        if prev_key.is_some_and(|prev| key < prev) {
            // Out-of-order (JDT LS): decode again and sort stably.
            let mut tokens: Vec<[u32; 5]> = semantic_token_quints(data, enc, text).collect();
            tokens.sort_by_key(|t| (t[0], t[1]));
            tokens.dedup();
            return tokens.into_flattened();
        }
        prev_key = Some(key);
        if !out.ends_with(&token) {
            out.extend_from_slice(&token);
        }
    }
    out
}

fn semantic_token_quints<'a>(
    data: &'a [i64],
    enc: Encoding,
    text: Option<&'a DocText>,
) -> impl Iterator<Item = [u32; 5]> + 'a {
    let (mut line, mut start) = (0i64, 0i64);
    data.as_chunks::<5>().0.iter().filter_map(move |&[dl, ds, len, ty, mods]| {
        if dl == 0 {
            start = start.saturating_add(ds);
        } else {
            line = line.saturating_add(dl);
            start = ds;
        }
        let (Ok(line), Ok(start), Ok(len)) = (u32::try_from(line), u32::try_from(start), u32::try_from(len)) else {
            return None;
        };
        let (col, len16) = match (enc, text) {
            (Encoding::Utf16, _) | (_, None) => (start, len),
            (_, Some(t)) => {
                let (a, b) = convert_offsets(t.line(line as usize), start as usize, start as usize + len as usize, enc);
                (a, b - a)
            }
        };
        Some([line, col, len16, ty as u32, mods as u32])
    })
}

/// Applies a `SemanticTokensDelta`'s `edits` to the raw (relative) data they were computed
/// from. `None` when an edit is malformed, overlaps another or falls outside `base`.
pub fn apply_semantic_token_edits(base: &[i64], edits: &[Value]) -> Option<Vec<i64>> {
    let mut parsed = Vec::with_capacity(edits.len());
    for edit in edits {
        let start = usize::try_from(edit.get("start")?.as_u64()?).ok()?;
        let delete = usize::try_from(edit.get("deleteCount")?.as_u64()?).ok()?;
        let data = match edit.get("data") {
            None | Some(Value::Null) => &[][..],
            Some(Value::Array(a)) => a.as_slice(),
            Some(_) => return None,
        };
        parsed.push((start, delete, data));
    }
    parsed.sort_by_key(|&(start, ..)| start);
    let inserted: usize = parsed.iter().map(|(_, _, d)| d.len()).sum();
    let mut out = Vec::with_capacity(base.len() + inserted);
    let mut at = 0;
    for (start, delete, data) in parsed {
        if start < at || start.checked_add(delete)? > base.len() {
            return None;
        }
        out.extend_from_slice(&base[at..start]);
        for n in data {
            out.push(n.as_i64()?);
        }
        at = start + delete;
    }
    out.extend_from_slice(&base[at..]);
    Some(out)
}

pub fn code_lens(conv: &Conv, path: &Path, l: lsp::CodeLens) -> CodeLens {
    CodeLens { range: conv.range(path, l.range), command: l.command.map(command) }
}

pub fn document_link(conv: &Conv, path: &Path, l: lsp::DocumentLink) -> Option<DocumentLink> {
    let target = l.target?;
    let target = target.as_str();
    let (file, url) = match uri_to_path(target) {
        Some(p) => (Some(p), None),
        None => (None, Some(target.to_owned())),
    };
    let fragment = file
        .as_ref()
        .and_then(|_| target.split_once('#'))
        .map(|(_, f)| percent_encoding::percent_decode_str(f).decode_utf8_lossy().into_owned())
        .filter(|f| !f.is_empty());
    Some(DocumentLink {
        range: conv.range(path, l.range),
        path: file.map(Into::into),
        fragment,
        url,
        tooltip: l.tooltip,
    })
}

pub fn document_color(conv: &Conv, path: &Path, server: ServerId, c: lsp::ColorInformation) -> DocumentColor {
    let unit = |v: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
    DocumentColor {
        range: conv.range(path, c.range),
        red: unit(c.color.red),
        green: unit(c.color.green),
        blue: unit(c.color.blue),
        alpha: unit(c.color.alpha),
        server,
    }
}

/// Without its own edit, a presentation's label replaces the color.
pub fn color_presentation(conv: &Conv, path: &Path, range: Range, p: lsp::ColorPresentation) -> ColorPresentation {
    let main = match p.text_edit {
        Some(e) => conv.text_edit(path, e),
        None => TextEdit { range, new_text: p.label.clone() },
    };
    let mut edits = vec![main];
    edits.extend(conv.text_edits(path, p.additional_text_edits.unwrap_or_default()));
    ColorPresentation { label: p.label, edits }
}

pub fn call_item(conv: &Conv, item: &lsp::CallHierarchyItem, from_ranges: Vec<Range>) -> Option<HierarchyItem> {
    let (path, uri) = uri_target(item.uri.as_str());
    Some(HierarchyItem {
        name: item.name.clone(),
        kind: symbol_kind(item.kind),
        detail: item.detail.clone(),
        range: conv.range(&path, item.range),
        selection_range: conv.range(&path, item.selection_range),
        path: path.into(),
        uri,
        from_ranges,
        from_path: None,
    })
}

/// A `TypeHierarchyItem` from JSON; `tags` is dropped since lsp-types expects
/// a single tag where the protocol (and jdtls) sends an array.
pub fn type_item_from_json(value: &serde_json::Value) -> Option<lsp::TypeHierarchyItem> {
    let mut v = value.clone();
    if let Some(o) = v.as_object_mut() {
        o.remove("tags");
    }
    serde_json::from_value(v).ok()
}

pub fn type_item(conv: &Conv, item: &lsp::TypeHierarchyItem) -> Option<HierarchyItem> {
    let (path, uri) = uri_target(item.uri.as_str());
    Some(HierarchyItem {
        name: item.name.clone(),
        kind: symbol_kind(item.kind),
        detail: item.detail.clone(),
        range: conv.range(&path, item.range),
        selection_range: conv.range(&path, item.selection_range),
        path: path.into(),
        uri,
        from_ranges: Vec::new(),
        from_path: None,
    })
}

pub fn diagnostic(conv: &Conv, path: &Path, d: lsp::Diagnostic, server_name: &str) -> Diagnostic {
    let severity = match d.severity {
        Some(lsp::DiagnosticSeverity::WARNING) => Severity::Warning,
        Some(lsp::DiagnosticSeverity::INFORMATION) => Severity::Info,
        Some(lsp::DiagnosticSeverity::HINT) => Severity::Hint,
        _ => Severity::Error,
    };
    let tags = d.tags.unwrap_or_default();
    // svelte-language-server reports an unused selector without the tag; IDEA greys it as unused code.
    let unused_selector = d.source.as_deref() == Some("svelte")
        && matches!(&d.code, Some(lsp::NumberOrString::String(c)) if c == "css_unused_selector" || c == "css-unused-selector");
    Diagnostic {
        range: conv.range(path, d.range),
        severity,
        message: d.message,
        source: Some(d.source.unwrap_or_else(|| server_name.to_owned())),
        code: d.code.map(|c| match c {
            lsp::NumberOrString::Number(n) => n.to_string(),
            lsp::NumberOrString::String(s) => s,
        }),
        unnecessary: unused_selector || tags.contains(&lsp::DiagnosticTag::UNNECESSARY),
        deprecated: tags.contains(&lsp::DiagnosticTag::DEPRECATED),
        server: Some(server_name.to_owned()),
    }
}

pub fn ranges_overlap(a: lsp::Range, b: lsp::Range) -> bool {
    let key = |p: lsp::Position| (p.line, p.character);
    key(a.start) <= key(b.end) && key(b.start) <= key(a.end)
}

#[cfg(test)]
mod tests;

#[cfg(all(test, unix))]
mod alias_tests {
    use super::*;

    #[test]
    fn a_single_alias_outside_the_workspace_resolves_inside_it() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("workspace");
        let src = workspace.join("Main.cs");
        let alias = dir.path().join("alias.cs");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(&src, "class Main {}").unwrap();
        std::os::unix::fs::symlink(&src, &alias).unwrap();
        let mut locations =
            vec![Location { path: alias.into(), range: Range::new(Pos::new(0, 6), Pos::new(0, 10)), uri: None }];
        dedup_locations(&mut locations);
        assert_eq!(locations[0].path.as_ref(), dunce::canonicalize(src).unwrap());
    }

    #[test]
    fn references_to_a_file_and_its_symlink_are_one_location() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("main.cpp");
        let alias = dir.path().join("alias.cpp");
        std::fs::write(&real, "add()").unwrap();
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        let mut locations: Vec<Location> = [real.clone(), alias]
            .into_iter()
            .map(|p| Location { path: p.into(), range: Range::new(Pos::new(0, 0), Pos::new(0, 3)), uri: None })
            .collect();
        dedup_locations(&mut locations);
        assert_eq!(locations.len(), 1);
        assert_eq!(locations[0].path.as_ref(), dunce::canonicalize(real).unwrap());
    }

    #[test]
    fn roslyn_metadata_locations_keep_the_servers_spelling() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(dir.path(), &link).unwrap();
        let file = link.join("MetadataAsSource/0123456789abcdef0123456789abcdef/DecompilationMetadataAsSourceFileProvider/JsonConvert.cs");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "class JsonConvert {}").unwrap();
        let at = |line| Location {
            path: file.clone().into(),
            range: Range::new(Pos::new(line, 0), Pos::new(line, 1)),
            uri: None,
        };
        let mut locations = vec![at(0), Location { path: dunce::canonicalize(&file).unwrap().into(), ..at(0) }, at(2)];
        dedup_locations(&mut locations);
        assert_eq!(locations, vec![at(0), at(2)]);
    }
}
