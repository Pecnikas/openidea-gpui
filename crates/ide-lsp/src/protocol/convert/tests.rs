use super::*;
use serde_json::json;

#[test]
fn positions_are_saturated_to_u32_and_nothing_else_changes() {
    let mut value = json!({
        "range": { "start": { "line": -1, "character": 2.5 }, "end": { "line": f64::MAX, "character": 7 } },
        "position": { "line": 4_294_967_296_u64, "character": 3 },
        "foldingRange": { "startLine": 1e10, "endLine": 2 },
        "data": { "line": -1, "character": 0.5 },
    });
    clamp_positions(&mut value);
    assert_eq!(
        value,
        json!({
            "range": { "start": { "line": 0, "character": 2 }, "end": { "line": u32::MAX, "character": 7 } },
            "position": { "line": u32::MAX, "character": 3 },
            "foldingRange": { "startLine": 1e10, "endLine": 2 },
            "data": { "line": -1, "character": 0.5 },
        })
    );
}

#[test]
fn code_action_diagnostics_use_ide_coordinates_and_round_trip_for_resolve() {
    let path = Path::new("/go.mod");
    let conv = Conv::new(Encoding::Utf8, |_| Some(Arc::new(DocText::new("😀 dependency"))));
    let raw: lsp::Diagnostic = serde_json::from_value(json!({
        "range": { "start": { "line": 0, "character": 5 }, "end": { "line": 0, "character": 15 } },
        "message": "github.com/sergi/go-diff is not used in this module",
        "severity": 2,
        "code": 123,
        "source": "go mod tidy",
        "data": { "fix": "remove" }
    }))
    .unwrap();
    let incoming = lsp::CodeAction {
        title: "Remove dependency: github.com/sergi/go-diff".into(),
        diagnostics: Some(vec![raw.clone()]),
        ..Default::default()
    };
    let action = code_action(&conv, path, lsp::CodeActionOrCommand::CodeAction(incoming), ServerId(1), "gopls");
    assert_eq!(action.diagnostics, vec![diagnostic(&conv, path, raw.clone(), "gopls")]);
    assert_eq!(action.diagnostics[0].range, Range::new(Pos::new(0, 3), Pos::new(0, 13)));
    assert_eq!(action.diagnostics[0].code.as_deref(), Some("123"));
    let action: CodeAction = serde_json::from_value(serde_json::to_value(action).unwrap()).unwrap();
    assert_eq!(lsp_code_action(&action).diagnostics, Some(vec![raw.clone()]));
    let resolved = merge_code_action(&conv, action, lsp::CodeAction::default());
    assert_eq!(lsp_code_action(&resolved).diagnostics, Some(vec![raw]));
    assert_eq!(resolved.diagnostics.len(), 1);
}

#[test]
fn code_actions_without_diagnostics_keep_them_absent_for_resolve() {
    let conv = Conv::utf16();
    for incoming in [
        lsp::CodeActionOrCommand::CodeAction(lsp::CodeAction { title: "Fix".into(), ..Default::default() }),
        lsp::CodeActionOrCommand::Command(lsp::Command { title: "Fix".into(), command: "fix".into(), arguments: None }),
    ] {
        let action = code_action(&conv, Path::new("/a"), incoming, ServerId(1), "srv");
        assert!(action.diagnostics.is_empty());
        assert!(lsp_code_action(&action).diagnostics.is_none());
    }
    let raw = lsp::Diagnostic::new_simple(lsp::Range::default(), "problem".into());
    let expected = diagnostic(&conv, Path::new("/a"), raw.clone(), "srv");
    let action = code_action(
        &conv,
        Path::new("/a"),
        lsp::CodeActionOrCommand::CodeAction(lsp::CodeAction { diagnostics: Some(vec![raw]), ..Default::default() }),
        ServerId(1),
        "srv",
    );
    assert_eq!(action.diagnostics, vec![expected]);
    assert_eq!(action.diagnostics[0].source.as_deref(), Some("srv"));
}

#[test]
fn merged_rename_edits_keep_the_first_servers_ones() {
    let edit = |l: u32, c: u32, text: &str| TextEdit {
        range: Range::new(Pos::new(l, c), Pos::new(l, c + 5)),
        new_text: text.into(),
    };
    let file = |p: &str, edits: Vec<TextEdit>| FileEdit::Edit { path: PathBuf::from(p).into(), edits, version: None };
    // vtsls renames a shorthand property with an alias; the Angular server
    // renames it plainly and adds the template.
    let mut merged = WorkspaceEdit {
        files: vec![file("/a.ts", vec![edit(3, 2, "items: entries"), edit(9, 4, "entries")])],
        ..Default::default()
    };
    let angular = WorkspaceEdit {
        files: vec![
            file("/a.ts", vec![edit(9, 4, "entries"), edit(3, 2, "entries"), edit(1, 14, "entries")]),
            file("/a.html", vec![edit(0, 7, "entries")]),
        ],
        ..Default::default()
    };
    merge_workspace_edit(&mut merged, angular);
    assert_eq!(
        merged.files,
        [
            file("/a.ts", vec![edit(1, 14, "entries"), edit(3, 2, "items: entries"), edit(9, 4, "entries")]),
            file("/a.html", vec![edit(0, 7, "entries")]),
        ]
    );
}

#[test]
fn snippet_text_takes_placeholder_defaults() {
    assert_eq!(snippet_text("foo(${1:a}, $2)$0"), "foo(a, )");
    assert_eq!(snippet_text("${1:outer ${2:inner}} \\$x ${3|one,two|}${TM_FILENAME}"), "outer inner $x one");
    assert_eq!(snippet_text("plain"), "plain");
}

#[test]
fn inline_completion_shapes() {
    let conv = Conv::utf16();
    let path = Path::new("/a.rs");
    let list = inline_completion_items(&conv, path, json!([{ "insertText": "x" }]), ServerId(1));
    assert_eq!(list.len(), 1);
    assert!(inline_completion_items(&conv, path, Value::Null, ServerId(1)).is_empty());
    assert!(inline_completion_items(&conv, path, json!({ "items": [{ "label": "no text" }] }), ServerId(1)).is_empty());
}

fn p(l: u32, c: u32) -> Pos {
    Pos::new(l, c)
}

#[test]
fn type_hierarchy_items_accept_tag_arrays() {
    let r = json!({ "start": { "line": 2, "character": 13 }, "end": { "line": 2, "character": 16 } });
    let item = json!({
        "name": "Base", "kind": 5, "tags": [1], "uri": "file:///p/Base.java",
        "range": r, "selectionRange": r, "data": { "element": "=x" }
    });
    let parsed = type_item_from_json(&item).expect("parsed");
    assert_eq!(parsed.name, "Base");
    assert!(type_item_from_json(&json!({ "name": "x" })).is_none());
}

#[test]
fn locations_keep_virtual_targets() {
    let conv = Conv::utf16();
    let jdt = "jdt://contents/a.jar/p/C.class?=x/%5C/a.jar%3Cp%28C.class";
    let range = lsp::Range::new(lsp::Position::new(1, 2), lsp::Position::new(1, 5));
    let links = lsp::GotoDefinitionResponse::Link(vec![lsp::LocationLink {
        origin_selection_range: None,
        target_uri: jdt.parse().unwrap(),
        target_range: range,
        target_selection_range: range,
    }]);
    let locs = goto_response(&conv, links);
    assert_eq!(locs, vec![Location { path: jdt.into(), range: Range::new(p(1, 2), p(1, 5)), uri: Some(jdt.into()) }]);

    #[cfg(unix)]
    {
        let file = conv.location(&lsp::Location::new("file:///src/a.rs".parse().unwrap(), range)).unwrap();
        assert_eq!(file, Location::file(PathBuf::from("/src/a.rs"), Range::new(p(1, 2), p(1, 5))));
    }

    let item = lsp::TypeHierarchyItem {
        name: "C".into(),
        kind: lsp::SymbolKind::CLASS,
        tags: None,
        detail: None,
        uri: jdt.parse().unwrap(),
        range,
        selection_range: range,
        data: None,
    };
    let h = type_item(&conv, &item).unwrap();
    assert_eq!((h.path.into_path_buf(), h.uri.as_deref()), (PathBuf::from(jdt), Some(jdt)));

    // Flat document symbols of a virtual document match by URI.
    let flat = lsp::DocumentSymbolResponse::Flat(vec![
        #[allow(deprecated)]
        lsp::SymbolInformation {
            name: "C".into(),
            kind: lsp::SymbolKind::CLASS,
            tags: None,
            deprecated: None,
            location: lsp::Location::new(jdt.parse().unwrap(), range),
            container_name: None,
        },
    ]);
    assert_eq!(document_symbols(&conv, Path::new(jdt), flat).len(), 1);
}

#[test]
fn kotlin_lsp_java_members_without_kind_get_one_from_the_label_detail() {
    let conv = Conv::utf16();
    let kind =
        |v: Value| completion_item(&conv, Path::new("/a.kt"), serde_json::from_value(v).unwrap(), ServerId(1)).kind;
    let ld = |d: &str| json!({ "label": "x", "labelDetails": { "detail": d, "description": "Int" } });
    assert_eq!(kind(ld(" (from getYear()/setYear())")), Some(CompletionKind::Property));
    assert_eq!(kind(ld("(`when`: Date!)")), Some(CompletionKind::Method));
    assert_eq!(kind(ld(" for T in kotlin")), None);
    let mut with_kind = ld("(a: Int)");
    with_kind["kind"] = json!(3);
    assert_eq!(kind(with_kind), Some(CompletionKind::Function));
}

#[test]
fn completion_with_defaults_and_insert_replace() {
    let (incomplete, items) = parse_completion_response(json!({
        "isIncomplete": true,
        "itemDefaults": {
            "editRange": { "insert": {"start": {"line":0,"character":4}, "end": {"line":0,"character":6}},
                           "replace": {"start": {"line":0,"character":4}, "end": {"line":0,"character":9}} },
            "insertTextFormat": 2,
            "data": {"k": 1}
        },
        "items": [
            { "label": "println!", "kind": 3, "insertText": "println!($0)", "labelDetails": {"detail": "(…)", "description": "std"} },
            { "label": "bad", "kind": "not-a-number" },
            { "label": "x", "textEdit": {"range": {"start": {"line":0,"character":0}, "end": {"line":0,"character":1}}, "newText": "xx"},
              "insertTextFormat": 1, "tags": [1], "data": {"own": true} }
        ]
    }));
    assert!(incomplete);
    assert_eq!(items.len(), 2);
    let conv = Conv::utf16();
    let path = Path::new("/a.rs");
    let a = completion_item(&conv, path, items[0].clone(), ServerId(1));
    assert_eq!(a.insert_text, "println!($0)");
    assert!(a.is_snippet);
    assert_eq!(a.label_detail.as_deref(), Some("(…)"));
    assert_eq!(a.label_description.as_deref(), Some("std"));
    assert_eq!(a.detail.as_deref(), Some("std"), "no `detail` from the server: the description stands in");
    assert_eq!(a.kind, Some(CompletionKind::Function));
    assert_eq!(a.replace_range, Some(Range::new(p(0, 4), p(0, 6))));
    assert_eq!(a.replace_range_tab, Some(Range::new(p(0, 4), p(0, 9))));
    assert_eq!(a.data, Some(json!({"k": 1})));
    let b = completion_item(&conv, path, items[1].clone(), ServerId(1));
    assert_eq!(b.insert_text, "xx");
    assert!(!b.is_snippet && b.deprecated);
    assert_eq!(b.replace_range_tab, None);
    assert_eq!(b.data, Some(json!({"own": true})));

    // Round trip for resolve.
    let text = DocText::new("let printl");
    let back = lsp_completion_item(&text, Encoding::Utf16, &a);
    assert_eq!(back.data, Some(json!({"k": 1})));
    assert!(matches!(back.text_edit, Some(lsp::CompletionTextEdit::InsertAndReplace(_))));
    let details = back.label_details.expect("label details survive the resolve round trip");
    assert_eq!(details.detail.as_deref(), Some("(…)"));
    assert_eq!(details.description.as_deref(), Some("std"));
}

#[test]
fn jdtls_completion_defaults_preserve_prefix_range_and_edit_text() {
    // JDT.LS 1.63: request after `System.out.` or `System.out.Print`.
    for end in [19, 24] {
        let (_, items) = parse_completion_response(json!({
            "isIncomplete": false,
            "itemDefaults": {
                "editRange": {
                    "insert": {"start": {"line":2,"character":19}, "end": {"line":2,"character":end}},
                    "replace": {"start": {"line":2,"character":19}, "end": {"line":2,"character":end}}
                },
                "insertTextFormat": 2,
                "data": {"completionKinds": [2, 6]}
            },
            "items": [{
                "label": "print",
                "labelDetails": {"detail": "(Object obj)", "description": "void"},
                "kind": 2,
                "detail": "PrintStream.print(Object obj) : void",
                "filterText": "print(Object obj) : void",
                "insertText": "print",
                "textEditText": "print(${0});",
                "data": {"pid": "0", "rid": "0"}
            }]
        }));
        let item = completion_item(&Conv::utf16(), Path::new("/Main.java"), items[0].clone(), ServerId(1));
        assert_eq!(item.replace_range, Some(Range::new(p(2, 19), p(2, end))));
        assert_eq!(item.replace_range_tab, None);
        // The list shows `print (Object obj)` and `void`; the long signature is only for the docs panel.
        assert_eq!(item.label_detail.as_deref(), Some("(Object obj)"));
        assert_eq!(item.label_description.as_deref(), Some("void"));
        assert_eq!(item.detail.as_deref(), Some("PrintStream.print(Object obj) : void"));
        assert_eq!(item.filter_text.as_deref(), Some("print(Object obj) : void"));
        assert_eq!(item.insert_text, "print(${0});");
        assert!(item.is_snippet);
    }
}

#[test]
fn hover_normalisation() {
    let conv = Conv::utf16();
    let h: lsp::Hover = serde_json::from_value(json!({
        "contents": [ "plain *md*", { "language": "rust", "value": "fn f()" } ]
    }))
    .unwrap();
    let h = hover(&conv, Path::new("/a"), h).unwrap();
    assert_eq!(h.contents.kind, "markdown");
    assert_eq!(h.contents.value, "plain *md*\n\n```rust\nfn f()\n```");
    let empty: lsp::Hover =
        serde_json::from_value(json!({ "contents": { "kind": "markdown", "value": " " } })).unwrap();
    assert!(hover(&conv, Path::new("/a"), empty).is_none());
}

#[test]
fn signature_parameters() {
    let h: lsp::SignatureHelp = serde_json::from_value(json!({
        "signatures": [
            { "label": "fn f(a: i32, b: 😀)", "parameters": [ { "label": "a: i32" }, { "label": "b: 😀" } ], "activeParameter": 1 },
            { "label": "g(x)", "parameters": [ { "label": [2, 3] } ] }
        ],
        "activeSignature": 0
    }))
    .unwrap();
    let s = signature_help(Encoding::Utf16, h).unwrap();
    assert_eq!(s.signatures[0].parameters, vec![(5, 11), (13, 18)]);
    assert_eq!(s.signatures[1].parameters, vec![(2, 3)]);
    assert_eq!(s.active_parameter, 1);
}

#[test]
fn string_parameter_labels_are_whole_words_in_the_parameter_list() {
    let bolded = |label: &str, parameters: &[&str]| {
        let h: lsp::SignatureHelp = serde_json::from_value(json!({ "signatures": [{
            "label": label,
            "parameters": parameters.iter().map(|p| json!({ "label": p })).collect::<Vec<_>>(),
        }] }))
        .unwrap();
        let units: Vec<u16> = label.encode_utf16().collect();
        signature_help(Encoding::Utf16, h).unwrap().signatures[0]
            .parameters
            .iter()
            .map(|&(a, b)| (a, String::from_utf16(&units[a as usize..b as usize]).unwrap()))
            .collect::<Vec<_>>()
    };
    let at = |expected: &[(u32, &str)]| expected.iter().map(|&(a, p)| (a, p.to_owned())).collect::<Vec<_>>();
    // Roslyn labels parameters by name: not the `a` of `Take`, the `t` of `string` or the method `count`.
    assert_eq!(bolded("void Demo.Take(int a, int n)", &["a", "n"]), at(&[(19, "a"), (26, "n")]));
    assert_eq!(bolded("void Demo.Log(string t)", &["t"]), at(&[(21, "t")]));
    assert_eq!(bolded("int Demo.count(int count)", &["count"]), at(&[(19, "count")]));
    // Generic methods, indexers, a tuple return type, type arguments without a parameter list.
    assert_eq!(bolded("int Echo<value>(value value)", &["value"]), at(&[(16, "value")]));
    assert_eq!(bolded("int Grid[int row, int r]", &["row", "r"]), at(&[(13, "row"), (22, "r")]));
    assert_eq!(bolded("(int a, int b) Demo.Pair(int a)", &["a"]), at(&[(29, "a")]));
    assert_eq!(bolded("Demo.Echo<T>", &["T"]), at(&[(10, "T")]));
    // UTF-16 offsets after multi-byte names.
    assert_eq!(bolded("void 日本😀.f(int 名前)", &["名前"]), at(&[(16, "名前")]));
    // Not a whole word anywhere: the first occurrence.
    assert_eq!(bolded("f(xs)", &["x", "gone"]), at(&[(2, "x"), (0, "")]));
}

#[test]
fn location_links_use_target_selection_range() {
    let conv = Conv::utf16();
    let r: lsp::GotoDefinitionResponse = serde_json::from_value(json!([{
        "targetUri": "file:///x/a.rs",
        "targetRange": {"start": {"line": 1, "character": 0}, "end": {"line": 5, "character": 1}},
        "targetSelectionRange": {"start": {"line": 1, "character": 3}, "end": {"line": 1, "character": 7}}
    }]))
    .unwrap();
    let locs = goto_response(&conv, r);
    assert_eq!(locs.len(), 1);
    assert_eq!(locs[0].range, Range::new(p(1, 3), p(1, 7)));
    assert_eq!(locs[0].path, PathBuf::from("/x/a.rs"));
}

#[test]
fn flat_symbols_nest_by_range() {
    let conv = Conv::utf16();
    let sym = |name: &str, kind: u32, l0: u32, l1: u32| {
        json!({ "name": name, "kind": kind, "location": { "uri": "file:///a.ts",
            "range": {"start": {"line": l0, "character": 0}, "end": {"line": l1, "character": 0}} } })
    };
    let r: lsp::DocumentSymbolResponse =
        serde_json::from_value(json!([sym("m", 6, 2, 3), sym("C", 5, 1, 9), sym("f", 12, 10, 12), sym("n", 6, 4, 5)]))
            .unwrap();
    let out = document_symbols(&conv, Path::new("/a.ts"), r);
    assert_eq!(out.len(), 2);
    assert_eq!(out[0].name, "C");
    assert_eq!(out[0].kind, SymbolKind::Class);
    assert_eq!(out[0].children.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), vec!["m", "n"]);
    assert_eq!(out[1].name, "f");
}

#[test]
fn workspace_edit_leaves_out_operations_their_ignore_options_make_no_ops() {
    let conv = Conv::utf16();
    let dir = tempfile::tempdir().unwrap();
    let existing = dir.path().join("e.ts");
    std::fs::write(&existing, "").unwrap();
    let missing = dir.path().join("m.ts");
    let uri = |p: &Path| crate::protocol::uri::path_to_uri_string(p);
    let e: lsp::WorkspaceEdit = serde_json::from_value(json!({
        "documentChanges": [
            { "kind": "create", "uri": uri(&existing), "options": { "ignoreIfExists": true } },
            { "kind": "create", "uri": uri(&missing), "options": { "ignoreIfExists": true } },
            { "kind": "rename", "oldUri": uri(&missing), "newUri": uri(&existing), "options": { "ignoreIfExists": true } },
            { "kind": "delete", "uri": uri(&dir.path().join("gone.ts")), "options": { "ignoreIfNotExists": true } },
            { "kind": "delete", "uri": uri(&existing), "options": { "ignoreIfNotExists": true } }
        ]
    }))
    .unwrap();
    let w = workspace_edit(&conv, e);
    assert_eq!(
        w.files,
        [
            FileEdit::Create { path: missing.into(), overwrite: false },
            FileEdit::Delete { path: existing.into(), recursive: false },
        ]
    );
}

#[test]
fn workspace_edit_document_changes() {
    let conv = Conv::utf16();
    let e: lsp::WorkspaceEdit = serde_json::from_value(json!({
        "documentChanges": [
            { "kind": "create", "uri": "file:///n.rs", "options": { "overwrite": true } },
            { "textDocument": { "uri": "file:///n.rs", "version": null },
              "edits": [ { "range": {"start": {"line":0,"character":0}, "end": {"line":0,"character":0}}, "newText": "x" },
                         { "range": {"start": {"line":1,"character":0}, "end": {"line":1,"character":0}}, "newText": "y", "annotationId": "a" } ] },
            { "kind": "rename", "oldUri": "file:///a.rs", "newUri": "file:///b.rs" },
            { "kind": "delete", "uri": "file:///d", "options": { "recursive": true } }
        ]
    }))
    .unwrap();
    let w = workspace_edit(&conv, e);
    assert_eq!(w.files.len(), 4);
    assert_eq!(w.files[0], FileEdit::Create { path: "/n.rs".into(), overwrite: true });
    match &w.files[1] {
        FileEdit::Edit { path, edits, .. } => {
            assert_eq!(path, Path::new("/n.rs"));
            assert_eq!(edits.len(), 2);
            assert_eq!(edits[1].new_text, "y");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(w.files[2], FileEdit::Rename { from: "/a.rs".into(), to: "/b.rs".into() });
    assert_eq!(w.files[3], FileEdit::Delete { path: "/d".into(), recursive: true });

    let e: lsp::WorkspaceEdit = serde_json::from_value(json!({ "changes": { "file:///z.rs": [
        { "range": {"start": {"line":0,"character":0}, "end": {"line":0,"character":1}}, "newText": "q" } ] } }))
    .unwrap();
    assert!(matches!(&workspace_edit(&conv, e).files[0], FileEdit::Edit { edits, .. } if edits[0].new_text == "q"));
}

#[test]
fn workspace_edits_preserve_document_versions_and_merge_guards() {
    let conv = Conv::utf16();
    let incoming = |version| {
        serde_json::from_value(json!({
        "documentChanges": [{
            "textDocument": { "uri": "file:///a.rs", "version": version },
            "edits": [{ "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 1 } }, "newText": "x" }]
        }]
    })).unwrap()
    };
    let mut edit = workspace_edit(&conv, incoming(Some(7)));
    assert!(matches!(edit.files[0], FileEdit::Edit { version: Some(7), .. }));
    merge_workspace_edit(&mut edit, workspace_edit(&conv, incoming(None::<i32>)));
    assert!(matches!(edit.files[0], FileEdit::Edit { version: Some(7), .. }));
    merge_workspace_edit(&mut edit, workspace_edit(&conv, incoming(Some(8))));
    assert_eq!(edit.files.len(), 2, "inconsistent version guards must not be discarded");
    assert!(matches!(edit.files[1], FileEdit::Edit { version: Some(8), .. }));
}

#[test]
fn semantic_token_decoding() {
    let data: [i64; 15] = [1, 2, 3, 0, 1, 0, 5, 2, 1, 0, 2, 0, 4, 2, 3];
    let out = decode_semantic_tokens(&data, Encoding::Utf16, None);
    assert_eq!(out, vec![1, 2, 3, 0, 1, 1, 7, 2, 1, 0, 3, 0, 4, 2, 3]);
    // UTF-8 server: "😀ab" token "ab" at byte 4 len 2 → utf16 col 2 len 2.
    let text = DocText::new("😀ab");
    assert_eq!(decode_semantic_tokens(&[0, 4, 2, 0, 0], Encoding::Utf8, Some(&text)), vec![0, 2, 2, 0, 0]);
}

#[test]
fn semantic_tokens_out_of_order() {
    // JDT LS for `public class Repro<T extends Number> extends\n        ArrayList<T> {`: the bound's
    // `extends` comes after `Number`, the superclass is emitted twice and the line goes backwards.
    let data: [i64; 95] = [
        0, 8, 4, 0, 0, 2, 7, 4, 0, 4096, 0, 5, 4, 0, 4096, 0, 5, 9, 1, 5184, 2, 0, 6, 11, 0, 0, 7, 5, 11, 0, 0, 6, 5,
        1, 1104, 0, 6, 1, 6, 16, 0, 10, 6, 1, 65, 0, -8, 7, 11, 0, 1, 8, 9, 1, 1088, 0, 10, 1, 6, 2048, -1, 37, 7, 11,
        0, 1, 8, 9, 1, 1088, 0, 10, 1, 6, 2048, 1, 4, 7, 11, 0, 0, 12, 5, 8, 144, 2, 9, 1, 7, 1040, 1, 8, 5, 8, 128,
    ];
    let out = decode_semantic_tokens(&data, Encoding::Utf16, None);
    let positions: Vec<(u32, u32)> = out.chunks(5).map(|t| (t[0], t[1])).collect();
    #[rustfmt::skip]
    assert_eq!(positions, [
        (0, 8), (2, 7), (2, 12), (2, 17),
        (4, 0), (4, 7), (4, 13), (4, 19), (4, 21), (4, 29), (4, 37),
        (5, 8), (5, 18), (6, 4), (6, 16), (8, 9), (9, 8),
    ]);
    // A token that would start before the document is dropped rather than wrapped.
    assert_eq!(decode_semantic_tokens(&[0, -1, 2, 0, 0, 0, 5, 1, 0, 0], Encoding::Utf16, None), [0, 4, 1, 0, 0]);
}

#[test]
fn semantic_tokens_sorted_keeps_same_position_types_and_dedups() {
    #[rustfmt::skip]
    let data: [i64; 35] = [
        // (0, 0) type 1, then its exact duplicate.
        0, 0, 3, 1, 0, 0, 0, 3, 1, 0,
        // Same position, different type: kept, as is a later token equal to the first.
        0, 0, 2, 2, 1, 0, 0, 2, 2, 1, 0, 0, 3, 1, 0,
        // (0, 5), then (1, 0).
        0, 5, 4, 3, 2, 1, 0, 1, 4, 0,
    ];
    #[rustfmt::skip]
    assert_eq!(decode_semantic_tokens(&data, Encoding::Utf16, None), [
        0, 0, 3, 1, 0,
        0, 0, 2, 2, 1,
        0, 0, 3, 1, 0,
        0, 5, 4, 3, 2,
        1, 0, 1, 4, 0,
    ]);
}

#[test]
fn semantic_tokens_out_of_order_dedups_after_sorting() {
    // (0, 0) A, (0, 5) B twice, then back to (0, 0) for C and A again: the stable sort
    // groups the (0, 0) tokens in input order and dedup drops only adjacent duplicates.
    #[rustfmt::skip]
    let data: [i64; 25] = [
        0, 0, 3, 1, 0,
        0, 5, 2, 2, 0,
        0, 0, 2, 2, 0,
        0, -5, 4, 3, 0,
        0, 0, 3, 1, 0,
    ];
    #[rustfmt::skip]
    assert_eq!(decode_semantic_tokens(&data, Encoding::Utf16, None), [
        0, 0, 3, 1, 0,
        0, 0, 4, 3, 0,
        0, 0, 3, 1, 0,
        0, 5, 2, 2, 0,
    ]);
}

#[test]
fn semantic_tokens_later_out_of_order_falls_back() {
    // Ordered prefix (0, 0), (0, 4), (1, 2), then the column moves backwards on line 1.
    #[rustfmt::skip]
    let data: [i64; 25] = [
        0, 0, 1, 1, 0,
        0, 4, 2, 2, 0,
        1, 2, 3, 3, 0,
        0, -1, 4, 4, 0,
        0, 2, 5, 5, 0,
    ];
    #[rustfmt::skip]
    assert_eq!(decode_semantic_tokens(&data, Encoding::Utf16, None), [
        0, 0, 1, 1, 0,
        0, 4, 2, 2, 0,
        1, 1, 4, 4, 0,
        1, 2, 3, 3, 0,
        1, 3, 5, 5, 0,
    ]);
}

#[test]
fn semantic_token_edits() {
    let base = [0, 0, 3, 1, 0, 1, 2, 4, 2, 0, 0, 6, 1, 3, 0];
    let edits = |v: Value| v.as_array().unwrap().clone();
    // Replace the second token, append one, out of order (the spec doesn't sort them).
    let out = apply_semantic_token_edits(
        &base,
        &edits(serde_json::json!([
            { "start": 15, "deleteCount": 0, "data": [1, 0, 2, 5, 0] },
            { "start": 5, "deleteCount": 5, "data": [1, 4, 4, 2, 1] },
        ])),
    );
    assert_eq!(out.unwrap(), [0, 0, 3, 1, 0, 1, 4, 4, 2, 1, 0, 6, 1, 3, 0, 1, 0, 2, 5, 0]);
    // A deletion without `data`.
    let out = apply_semantic_token_edits(&base, &edits(serde_json::json!([{ "start": 0, "deleteCount": 5 }])));
    assert_eq!(out.unwrap(), base[5..]);
    // Past the end, overlapping or malformed: rejected, so the caller asks for everything.
    for bad in [
        serde_json::json!([{ "start": 14, "deleteCount": 2 }]),
        serde_json::json!([{ "start": 0, "deleteCount": 6 }, { "start": 5, "deleteCount": 0, "data": [] }]),
        serde_json::json!([{ "start": 0, "deleteCount": 0, "data": ["x"] }]),
        serde_json::json!([{ "deleteCount": 0 }]),
    ] {
        assert_eq!(apply_semantic_token_edits(&base, &edits(bad)), None);
    }
}

#[test]
fn diagnostics_mapping() {
    let conv = Conv::utf16();
    let d: lsp::Diagnostic = serde_json::from_value(json!({
        "range": {"start": {"line":0,"character":1}, "end": {"line":0,"character":2}},
        "severity": 2, "code": 42, "message": "unused", "tags": [1, 2]
    }))
    .unwrap();
    let d = diagnostic(&conv, Path::new("/a"), d, "srv");
    assert_eq!(d.severity, Severity::Warning);
    assert_eq!(d.code.as_deref(), Some("42"));
    assert_eq!(d.source.as_deref(), Some("srv"));
    assert!(d.unnecessary && d.deprecated);
}

#[test]
fn svelte_unused_selector_is_unnecessary() {
    let conv = Conv::utf16();
    let svelte = |code: &str| {
        let d: lsp::Diagnostic = serde_json::from_value(json!({
            "range": {"start": {"line":5,"character":2}, "end": {"line":5,"character":15}},
            "severity": 2, "code": code, "source": "svelte", "message": "Unused CSS selector \".unused-class\""
        }))
        .unwrap();
        diagnostic(&conv, Path::new("/a.svelte"), d, crate::languages::web::svelte::SERVER)
    };
    // Svelte 5 and Svelte 4 codes; the server sends no `Unnecessary` tag for them.
    let unused = svelte("css_unused_selector");
    assert!(unused.unnecessary);
    assert_eq!((unused.severity, unused.code.as_deref()), (Severity::Warning, Some("css_unused_selector")));
    assert!(svelte("css-unused-selector").unnecessary);
    assert!(!svelte("a11y_missing_attribute").unnecessary);
}

#[test]
fn utf8_conversion_uses_lookup() {
    let lookup = |_: &Path| Some(Arc::new(DocText::new("é = 1")));
    let conv = Conv::new(Encoding::Utf8, lookup);
    assert_eq!(conv.pos(Path::new("/a"), lsp::Position::new(0, 2)), p(0, 1));
}

/// A miss runs the lookup outside the cache lock: converting another path from a second
/// thread must not wait for it.
#[test]
fn lookup_runs_without_holding_the_cache_lock() {
    let state = Arc::new((std::sync::Mutex::new((false, false)), std::sync::Condvar::new()));
    let lookup_state = state.clone();
    let conv = Arc::new(Conv::new(Encoding::Utf8, move |path: &Path| {
        if path == Path::new("/slow") {
            let (lock, condvar) = &*lookup_state;
            let mut flags = lock.lock().unwrap();
            flags.0 = true;
            condvar.notify_all();
            let (_guard, timeout) =
                condvar.wait_timeout_while(flags, std::time::Duration::from_secs(5), |f| !f.1).unwrap();
            assert!(!timeout.timed_out(), "the cache lock was held across the lookup");
        }
        Some(Arc::new(DocText::new("ab")))
    }));
    let slow = {
        let conv = conv.clone();
        std::thread::spawn(move || conv.pos(Path::new("/slow"), lsp::Position::new(0, 1)))
    };
    let (lock, condvar) = &*state;
    let mut flags = lock.lock().unwrap();
    while !flags.0 {
        flags = condvar.wait(flags).unwrap();
    }
    drop(flags);
    assert_eq!(conv.pos(Path::new("/fast"), lsp::Position::new(0, 1)), p(0, 1));
    lock.lock().unwrap().1 = true;
    condvar.notify_all();
    assert_eq!(slow.join().unwrap(), p(0, 1));
}

#[test]
fn inlay_label_parts_join() {
    let conv = Conv::utf16();
    let h: lsp::InlayHint = serde_json::from_value(json!({
        "position": {"line": 0, "character": 3}, "label": [{"value": ": "}, {"value": "Vec<u8>"}], "kind": 1,
        "paddingLeft": true
    }))
    .unwrap();
    let h = inlay_hint(&conv, Path::new("/a"), h);
    assert_eq!(h.label, ": Vec<u8>");
    assert_eq!(h.kind, InlayKind::Type);
    assert!(h.padding_left && !h.padding_right);
    assert_eq!(h.parts.len(), 2);
    assert!(h.parts.iter().all(|p| p.location.is_none()));
    assert!(h.text_edits.is_empty());
}

#[test]
fn inlay_text_edits_carry_over() {
    let conv = Conv::utf16();
    let h: lsp::InlayHint = serde_json::from_value(json!({
        "position": {"line": 2, "character": 5}, "label": ": Any", "kind": 1,
        "textEdits": [
            {"range": {"start": {"line": 2, "character": 5}, "end": {"line": 2, "character": 5}}, "newText": ": Any"},
            {"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}}, "newText": "from typing import Any\n"}
        ]
    }))
    .unwrap();
    let h = inlay_hint(&conv, Path::new("/a"), h);
    let edits: Vec<_> = h.text_edits.iter().map(|e| (e.range.start, e.new_text.as_str())).collect();
    assert_eq!(edits, [(p(2, 5), ": Any"), (p(0, 0), "from typing import Any\n")]);
}

#[cfg(unix)]
#[test]
fn inlay_label_parts_keep_locations() {
    let conv = Conv::utf16();
    let h: lsp::InlayHint = serde_json::from_value(json!({
        "position": {"line": 0, "character": 3},
        "label": [
            {"value": ": "},
            {"value": "Foo", "tooltip": "struct Foo",
             "location": {"uri": "file:///p/foo.rs", "range": {"start": {"line": 4, "character": 7}, "end": {"line": 4, "character": 10}}}}
        ]
    }))
    .unwrap();
    let h = inlay_hint(&conv, Path::new("/a"), h);
    assert_eq!(h.label, ": Foo");
    let part = &h.parts[1];
    assert_eq!(part.value, "Foo");
    assert_eq!(part.tooltip.as_deref(), Some("struct Foo"));
    let loc = part.location.as_ref().unwrap();
    assert_eq!(loc.path, PathBuf::from("/p/foo.rs"));
    assert_eq!(loc.range.start, p(4, 7));
    assert_eq!(h.kind, InlayKind::Other);
}

#[test]
fn document_colors_keep_their_server_and_clamp_components() {
    let conv = Conv::utf16();
    let info = serde_json::from_value::<lsp::ColorInformation>(json!({
        "range": { "start": { "line": 2, "character": 14 }, "end": { "line": 2, "character": 24 } },
        "color": { "red": 0.937, "green": 0.267, "blue": 0.267, "alpha": 1.5 },
    }))
    .unwrap();
    let c = document_color(&conv, Path::new("/p/a.html"), ServerId(3), info);
    assert_eq!(c.range, Range::new(p(2, 14), p(2, 24)));
    assert_eq!((c.red, c.green, c.blue, c.alpha), (0.937, 0.267, 0.267, 1.0));
    assert_eq!(c.server, ServerId(3));
}

#[test]
fn color_presentations_replace_the_color_unless_the_server_gives_an_edit() {
    let conv = Conv::utf16();
    let here = Path::new("/p/a.css");
    let color = Range::new(p(0, 7), p(0, 10));
    let plain = serde_json::from_value::<lsp::ColorPresentation>(json!({ "label": "#00ff00" })).unwrap();
    let plain = color_presentation(&conv, here, color, plain);
    assert_eq!(plain.label, "#00ff00");
    assert_eq!(plain.edits, vec![TextEdit { range: color, new_text: "#00ff00".into() }]);
    let edited = serde_json::from_value::<lsp::ColorPresentation>(json!({
        "label": "rgb(0 255 0)",
        "textEdit": {
            "range": { "start": { "line": 0, "character": 7 }, "end": { "line": 0, "character": 10 } },
            "newText": "rgb(0 255 0)",
        },
        "additionalTextEdits": [{
            "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 0 } },
            "newText": "/* x */",
        }],
    }))
    .unwrap();
    let edited = color_presentation(&conv, here, color, edited);
    assert_eq!(
        edited.edits,
        vec![
            TextEdit { range: color, new_text: "rgb(0 255 0)".into() },
            TextEdit { range: Range::new(p(0, 0), p(0, 0)), new_text: "/* x */".into() },
        ]
    );
}

#[cfg(unix)]
#[test]
fn document_links_split_file_targets_and_urls() {
    let conv = Conv::utf16();
    let link = |target: Option<&str>| {
        serde_json::from_value::<lsp::DocumentLink>(json!({
            "range": { "start": { "line": 0, "character": 6 }, "end": { "line": 0, "character": 15 } },
            "target": target,
        }))
        .unwrap()
    };
    let here = Path::new("/p/index.html");
    let file = document_link(&conv, here, link(Some("file:///p/a%20b.md#L12"))).unwrap();
    assert_eq!(file.path.as_deref(), Some(Path::new("/p/a b.md")));
    assert_eq!(file.fragment.as_deref(), Some("L12"));
    assert_eq!(file.range, Range::new(p(0, 6), p(0, 15)));
    let web = document_link(&conv, here, link(Some("https://example.com/#top"))).unwrap();
    assert_eq!((web.path, web.url.as_deref(), web.fragment), (None, Some("https://example.com/#top"), None));
    assert!(document_link(&conv, here, link(None)).is_none());
}
