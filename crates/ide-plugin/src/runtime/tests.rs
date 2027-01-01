use super::*;

#[test]
fn stopping_writes_survives_call_reset_without_cancelling_other_work() {
    let cancel = CallCancel::default();
    cancel.cancel();
    cancel.reset();
    assert!(!cancel.writes_stopped(), "ordinary call cancellation must not stop future writes");

    let running = cancel.token();
    cancel.stop_writes();
    assert!(cancel.writes_stopped());
    assert!(!running.is_cancelled());
    cancel.reset();
    assert!(cancel.writes_stopped(), "queued calls and deactivate must not restore writes");
    assert!(!cancel.is_set() && !cancel.token().is_cancelled());
}

#[test]
fn the_revision_comparison_import_links() {
    let engine = PluginEngine::new();
    let fixture = r#"(component
            (import "openidea:plugin/types@1.26.0" (instance $types
                (type $error (variant (case "denied" string) (case "stale")
                    (case "not-found" string) (case "invalid" string)
                    (case "cancelled") (case "failed" string)))
                (export "error" (type (eq $error)))))
            (alias export $types "error" (type $error))
            (import "openidea:plugin/views@1.26.0" (instance
                (export "error" (type $view-error (eq $error)))
                (type $comparison (record (field "repository" string)
                    (field "left" string) (field "right" string)
                    (field "left-label" (option string)) (field "right-label" (option string))))
                (export "revision-comparison" (type $view-comparison (eq $comparison)))
                (export "open-revision-comparison" (func (param "comparison" $view-comparison)
                    (result (result (error $view-error))))))))"#;
    let component = engine.compile_bytes(&wat::parse_str(fixture).unwrap()).unwrap();
    engine.linker().unwrap().instantiate_pre(&component).unwrap();
}

#[test]
fn describe_trap_reports_plugin_limits() {
    use wasmtime::ResourceLimiter;

    let limits = Limits { memory_bytes: 32 << 20, table_elements: 100, ..Limits::default() };
    let mut limiter = PluginLimiter::new(&limits);
    let memory = limiter.memory_growing(0, limits.memory_bytes + 1, None).unwrap_err();
    let table = limiter.table_growing(0, limits.table_elements + 1, None).unwrap_err();
    assert!(describe_trap(&memory, &limits, limits.fuel).contains("(memory limit 32 MiB)"));
    assert!(describe_trap(&table, &limits, limits.fuel).contains("(table limit 100 elements)"));
}

/// The second compile of the same component loads the cached one instead of compiling and
/// writing it again (a failed load deletes and rewrites the file).
#[test]
fn a_precompiled_component_is_loaded_from_the_cache() {
    let engine = PluginEngine::new();
    let wasm = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hello/dist/plugin.wasm");
    let cache = tempfile::tempdir().unwrap();
    engine.compile_cached(&wasm, cache.path()).unwrap();
    let cached = || {
        let entries: Vec<_> = std::fs::read_dir(cache.path()).unwrap().flatten().map(|e| e.path()).collect();
        assert_eq!(entries.len(), 1, "{entries:?}");
        let file = entries[0].clone();
        (std::fs::metadata(&file).unwrap().modified().unwrap(), file)
    };
    let before = cached();
    std::thread::sleep(std::time::Duration::from_millis(20));
    engine.compile_cached(&wasm, cache.path()).unwrap();
    assert_eq!(cached(), before, "loaded, not compiled and stored again");
}

#[test]
fn the_engine_is_made_for_the_first_component_and_the_linker_to_check_it() {
    let engine = PluginEngine::new();
    // A missing file fails before anything is made.
    assert!(engine.compile(Path::new("/nowhere/plugin.wasm")).unwrap_err().contains("plugin.wasm"));
    assert!(!engine.is_created());

    let component = engine.compile_bytes(&wat::parse_str("(component)").unwrap()).unwrap();
    assert!(engine.is_created());
    assert!(engine.linker.value.get().is_none(), "compiling needs no host functions");
    assert!(engine.check_component(&component).is_err(), "it exports no plugin");
    assert!(engine.linker.value.get().is_some());
    assert!(!*engine.epoch_started.lock(), "nothing ran");
}

#[test]
fn a_lazy_value_is_made_once_and_a_failure_is_tried_again() {
    let lazy = Lazy::default();
    assert_eq!(lazy.get(|| Err::<u32, _>("no memory".into())), Err("no memory".into()));
    let made = AtomicU64::new(0);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                let value = lazy.get(|| {
                    made.fetch_add(1, Ordering::SeqCst);
                    Ok(7)
                });
                assert_eq!(value, Ok(&7));
            });
        }
    });
    assert_eq!(made.load(Ordering::SeqCst), 1);
}

#[test]
fn epoch_is_lazy_and_can_be_requested_concurrently() {
    let engine = PluginEngine::new();
    assert!(!*engine.epoch_started.lock());
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| engine.ensure_epoch().unwrap());
        }
    });
    assert!(*engine.epoch_started.lock());
}

#[test]
fn readonly_field_extensions_are_parsed_and_unknown_or_malformed_fields_are_skipped() {
    let fields = [
        ("label", r#""Title \"quoted\"""#),
        ("readonly-text", r#"{"text":"one\ntwo","multiline":true}"#),
        ("readonly-text", r#"{"text":"author"}"#),
        ("label", "{}"),
        ("readonly-text", r#"{"text":false}"#),
        ("future", "null"),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (kind, data))| wit_vt::Field {
        key: i.to_string(),
        label: "Field".into(),
        value: wit_vt::FieldValue::Other(wit_types::Extension { kind: kind.into(), data: data.into() }),
    })
    .collect();
    let view = view_from_wit(wit_vt::View { toolbar: vec![], body: wit_vt::Body::Form(fields), status: None });
    let ViewBody::Form(fields) = view.body else { panic!("form") };
    assert_eq!(fields.len(), 3);
    assert_eq!(fields[0].value, FieldValue::Label("Title \"quoted\"".into()));
    assert_eq!(fields[1].value, FieldValue::ReadonlyText { text: "one\ntwo".into(), multiline: true });
    assert_eq!(fields[2].value, FieldValue::ReadonlyText { text: "author".into(), multiline: false });
}

#[test]
fn a_closed_dialog_leaves_as_an_other_event() {
    let wit_vt::ViewEvent::Other(extension) = event_to_wit_view(ViewEvent::Closed) else { panic!("other") };
    assert_eq!((extension.kind.as_str(), extension.data.as_str()), ("closed", "{}"));
}

#[test]
fn table_row_events_leave_through_released_extension_case() {
    for (event, kind) in
        [(ViewEvent::TableSelect { row: 51 }, "table-select"), (ViewEvent::TableActivate { row: 51 }, "table-activate")]
    {
        let wit_vt::ViewEvent::Other(extension) = event_to_wit_view(event) else { panic!("other") };
        assert_eq!(extension.kind, kind);
        assert_eq!(extension.data, r#"{"row":51}"#);
    }
}

#[test]
fn a_java_classes_redefined_event_leaves_through_other() {
    let event = WorkbenchEvent::JavaClassesRedefined(crate::JavaClassesRedefined {
        session: "3".into(),
        config: Some("orders-service".into()),
        classes: vec!["com.x.App".into(), "com.x.App$Inner".into()],
        error: None,
    });
    let wit_events::Event::Other(extension) = event_to_wit(event) else { panic!("other") };
    assert_eq!(extension.kind, "java-classes-redefined");
    assert_eq!(
        extension.data,
        r#"{"session":"3","config":"orders-service","classes":["com.x.App","com.x.App$Inner"],"error":null}"#
    );
}

#[cfg(windows)]
#[test]
fn provider_and_resolved_action_paths_match_ipc_events() {
    for (path, expected) in [
        (r"C:\project\Example.java", "C:/project/Example.java"),
        (r"\\?\C:\project\Example.java", "C:/project/Example.java"),
        (r"\\server\share\Example.java", "//server/share/Example.java"),
    ] {
        let doc = ProviderDocument { path: path.into(), ..Default::default() };
        assert_eq!(doc_to_wit(&doc).path, expected);
        let action = CodeAction {
            title: "Fix".into(),
            kind: None,
            preferred: false,
            edits: vec![(path.into(), Vec::new())],
            operations: Vec::new(),
            open: None,
            data: None,
            file_action: false,
        };
        assert_eq!(super::providers::code_action_to_wit(&action).edits[0].path, expected);
    }
}

fn ext(kind: &str) -> wit_types::Extension {
    wit_types::Extension { kind: kind.into(), data: "{}".into() }
}

#[test]
fn bodies_and_fields_of_a_newer_api_degrade() {
    let view = |body| wit_vt::View { toolbar: Vec::new(), body, status: None };
    let shown = view_from_wit(view(wit_vt::Body::Other(ext("markdown"))));
    assert_eq!(shown.body, ViewBody::Message("This view needs a newer version of OpenIDEA (markdown).".into()));
    let field = |key: &str, value| wit_vt::Field { key: key.into(), label: key.into(), value };
    let form = view_from_wit(view(wit_vt::Body::Form(vec![
        field("color", wit_vt::FieldValue::Other(ext("color"))),
        field("name", wit_vt::FieldValue::Text("n".into())),
    ])));
    let ViewBody::Form(fields) = form.body else { panic!("a form") };
    assert_eq!(fields.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(), ["name"], "unknown fields are left out");
}

#[test]
fn a_sortable_table_arrives_through_other() {
    let view = |data: &str| wit_vt::View {
        toolbar: Vec::new(),
        body: wit_vt::Body::Other(wit_types::Extension { kind: "table".into(), data: data.into() }),
        status: None,
    };
    let shown = view_from_wit(view(
        r#"{"columns":["ext","files"],"totalRows":3,"firstRow":1,"rows":[["rs","2"],["md","1"]],
                "editable":false,"sort":{"column":1,"descending":true}}"#,
    ));
    let ViewBody::Table(t) = shown.body else { panic!("{shown:?}") };
    assert_eq!(t.columns, ["ext".to_owned(), "files".into()]);
    assert_eq!((t.total_rows, t.first_row, t.editable), (3, 1, false));
    assert!(t.sortable, "a `table` through `other` opts the headers in");
    assert_eq!(t.sort, Some(TableSort { column: 1, descending: true }));

    // No sort yet: still clickable headers, just no arrow.
    let fresh =
        view_from_wit(view(r#"{"columns":["a"],"totalRows":0,"firstRow":0,"rows":[],"editable":false,"sort":null}"#));
    let ViewBody::Table(t) = fresh.body else { panic!("{fresh:?}") };
    assert!(t.sortable);
    assert_eq!(t.sort, None);

    // Broken JSON degrades like any body the host doesn't know.
    let broken = view_from_wit(view("{not json"));
    assert!(matches!(broken.body, ViewBody::Message(_)), "{broken:?}");
}

#[test]
fn a_sort_click_leaves_as_an_other_extension() {
    let wit = event_to_wit_view(ViewEvent::Sort { column: 2, descending: true });
    let wit_vt::ViewEvent::Other(e) = wit else { panic!("{wit:?}") };
    assert_eq!((e.kind.as_str(), e.data.as_str()), ("sort", r#"{"column":2,"descending":true}"#));
}
