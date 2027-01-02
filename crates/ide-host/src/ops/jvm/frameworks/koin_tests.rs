use super::*;
use crate::ops::jvm::kotlin_files::{read, scan};

const HEAD: &str = "import org.koin.core.annotation.*\nimport org.koin.core.component.*\nimport org.koin.core.qualifier.named\nimport org.koin.dsl.module\n\n";

/// Writes the files, each `path` with its text; a `|` marks the caret and is left out.
fn from(files: &[(&str, &str)]) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let mut caret = None;
    for (name, text) in files {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        if let Some(at) = text.find('|') {
            caret = Some((path.clone(), text.replace('|', ""), at));
        }
        std::fs::write(path, text.replace('|', "")).unwrap();
    }
    let syntax = Syntax::new();
    let files = scan(&syntax, &[(root.clone(), Vec::new())], &[]);
    let (path, text, at) = caret.unwrap();
    let found = related(&syntax, &files, &root, &path, &text, at);
    let place = |p: &KoinPlace| {
        let name = p.path.0.file_name().unwrap().to_string_lossy().into_owned();
        format!("{name}: {}", p.text)
    };
    found.iter().map(place).collect()
}

fn file(package: &str, code: &str) -> String {
    format!("package {package}\n\n{HEAD}{code}")
}

const TYPES: &str = "package com.example.db\n\ninterface Api\nabstract class Base\nopen class Open\nclass Impl(val other: Other, val lazy: Lazy<Api>) : Api, Base()\nclass Other\nclass Two(val a: Other) { constructor(a: Api) : this(Other()) }\nclass Box<T>(val a: T)\nfun api(other: Other): Api = Impl(other, lazy { TODO() })\n";

const M: &str = "src/main/kotlin/Modules.kt";
const S: &str = "src/main/kotlin/Screen.kt";
const T: &str = "src/main/kotlin/Types.kt";

/// What a request in a class finds among the definitions of a module.
fn definitions(module: &str, request: &str) -> Vec<String> {
    let modules = file("com.example.app", &format!("import com.example.db.*\n\nval m = module {{\n{module}\n}}\n"));
    let screen = file(
        "com.example.ui",
        &format!(
            "import com.example.db.Api\nimport com.example.db.Impl\nimport com.example.db.Other\n\nclass Screen : KoinComponent {{\n{request}\n}}\n"
        ),
    );
    from(&[(T, TYPES), (M, &modules), (S, &screen)])
}

#[test]
fn a_request_finds_its_definitions() {
    assert_eq!(
        definitions("single<Api> { Impl(get(), inject()) }\nsingle { Other() }", "val a: |Api by inject()"),
        ["Modules.kt: single<Api> { Impl(get(), inject()) }"]
    );
    assert_eq!(definitions("single { Impl(get(), inject()) } bind Api::class", "val a by in|ject<Api>()").len(), 1);
    assert_eq!(definitions("singleOf(::Impl) { bind<Api>() }", "val a: Impl = g|et()").len(), 1);
    assert_eq!(definitions("singleOf(::api)", "val a: Api = g|et()").len(), 1, "by the type of the function");
    assert_eq!(definitions("single { create(::api) }", "val a: Api = g|et()").len(), 1);
}

#[test]
fn a_request_without_a_definition_finds_nothing() {
    // Koin knows an implementation by its own type alone.
    assert_eq!(definitions("single { Impl(get(), inject()) }", "val a: |Api by inject()"), [""; 0]);
    assert_eq!(definitions("single<Api> { Impl(get(), inject()) }", "val a: |Impl by inject()"), [""; 0]);
    assert_eq!(definitions("single(named(\"a\")) { Other() }", "val a: |Other by inject()"), [""; 0]);
    assert_eq!(definitions("single { Other() }", "val a: |Other by inject(named(\"a\"))"), [""; 0]);
    assert_eq!(definitions("single(named(x())) { Other() }", "val a: |Other by inject(named(x()))"), [""; 0]);
    // The caret on something else.
    assert_eq!(definitions("single { Other() }", "val a: Other by inject()\nval |b = 1"), [""; 0]);
}

#[test]
fn qualifiers_tell_definitions_apart() {
    let module =
        "single(named(\"a\")) { Other() }\nsingle(named(\"b\")) { Other() }\nsingle(named(Names.C)) { Other() }";
    let found = |request: &str| definitions(module, request);
    assert_eq!(found("val a: |Other by inject(named(\"b\"))"), ["Modules.kt: single(named(\"b\")) { Other() }"]);
    assert_eq!(found("val a: |Other by inject(named(C))"), ["Modules.kt: single(named(Names.C)) { Other() }"]);
    assert_eq!(found("val a = getA|ll<Other>()").len(), 3);
}

#[test]
fn classes_of_the_same_name_are_told_apart() {
    let one = "package com.example.one\n\nclass Orders\n";
    let two = "package com.example.two\n\nclass Orders\n";
    let modules = file("com.example.app", "import com.example.one.Orders\n\nval m = module { single { Orders() } }\n");
    let other = file("com.example.app", "import com.example.two.*\n\nval n = module { single { Orders() } }\n");
    let screen = file(
        "com.example.ui",
        "import com.example.two.Orders as Mine\n\nclass Screen : KoinComponent { val a: |Mine by inject() }\n",
    );
    let files =
        [("a.kt", one), ("b.kt", two), (M, modules.as_str()), ("src/main/kotlin/Other.kt", &other), (S, &screen)];
    assert_eq!(from(&files), ["Other.kt: val n = module { single { Orders() } }"]);
}

#[test]
fn types_of_libraries_are_known_by_their_imports() {
    let modules = |import: &str| {
        file("com.example.app", &format!("import {import}\n\nval m = module {{ single {{ Client() }} }}\n"))
    };
    let screen = file(
        "com.example.ui",
        "import org.lib.Client\n\nclass Screen : KoinComponent { val a: |Client by inject() }\n",
    );
    for (import, count) in [("org.lib.Client", 1), ("org.lib.*", 1), ("org.other.Client", 0)] {
        assert_eq!(from(&[(M, &modules(import)), (S, &screen)]).len(), count, "{import}");
    }
}

#[test]
fn an_argument_is_known_by_its_parameter() {
    let found = |module: &str| {
        let modules = file("com.example.app", &format!("import com.example.db.*\n\nval m = module {{\n{module}\n}}\n"));
        from(&[(T, TYPES), (M, &modules)])
    };
    assert_eq!(found("single { Other() }\nsingle { Impl(g|et(), inject()) }"), ["Modules.kt: single { Other() }"]);
    assert_eq!(found("single<Api> { a() }\nsingle { Impl(lazy = inj|ect(), other = get()) }").len(), 1);
    assert_eq!(found("single { Other() }\nsingle { api(g|et()) }"), ["Modules.kt: single { Other() }"]);
    for silent in ["Two(g|et())", "Box<Other>(g|et())", "Unknown(g|et())", "Impl(get(), inject(), g|et())"] {
        assert_eq!(found(&format!("single {{ Other() }}\nsingle {{ {silent} }}")), [""; 0], "{silent}");
    }
}

#[test]
fn a_definition_finds_its_requests() {
    let modules = file(
        "com.example.app",
        "import com.example.db.*\n\nval m = module {\n    single { Other() }\n    sin|gle<Api> { Impl(get(), inject()) }\n}\n",
    );
    let screen = file(
        "com.example.ui",
        "import com.example.db.*\n\nclass Screen : KoinComponent {\n    val a: Api by inject()\n    val b: Impl by inject()\n    val c = getAll<Api>()\n}\n",
    );
    assert_eq!(
        from(&[(T, TYPES), (M, &modules), (S, &screen)]),
        [
            "Modules.kt: single<Api> { Impl(get(), inject()) }",
            "Screen.kt: val a: Api by inject()",
            "Screen.kt: val c = getAll<Api>()",
        ]
    );
}

#[test]
fn annotated_classes_stand_for_their_interfaces() {
    let found = |annotation: &str, ty: &str| {
        let code = "interface Api\ninterface More\nabstract class Base\nopen class Open\n";
        let own = file(
            "com.example",
            &format!("{code}{annotation}\nclass Impl : Base(), Api, More\n@Single class Last : Open()\n"),
        );
        let screen = file("com.example", &format!("class Screen : KoinComponent {{ val a: |{ty} by inject() }}\n"));
        from(&[("src/main/kotlin/Impl.kt", &own), (S, &screen)])
    };
    for ty in ["Impl", "Api", "More", "Base"] {
        assert_eq!(found("@Single", ty), ["Impl.kt: class Impl : Base(), Api, More"], "{ty}");
    }
    assert_eq!(found("@Single", "Open"), [""; 0]);
    assert_eq!(found("@Single(binds = [Api::class])", "Api").len(), 1);
    assert_eq!(found("@Single(binds = [Api::class])", "More"), [""; 0], "`binds` stands for all of them");
}

#[test]
fn modules_of_tests_come_last() {
    let module = |name: &str| {
        file("com.example", &format!("class {name}\nval m{name} = module {{ single<Api> {{ {name}() }} }}\n"))
    };
    let screen = file("com.example", "interface Api\nclass Screen : KoinComponent { val a: |Api by inject() }\n");
    let files = [
        ("app/src/test/kotlin/A.kt", module("Fake")),
        ("app/src/main/kotlin/B.kt", module("Real")),
        ("app/src/main/kotlin/Screen.kt", screen),
    ];
    let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
    assert_eq!(
        from(&files),
        ["B.kt: val mReal = module { single<Api> { Real() } }", "A.kt: val mFake = module { single<Api> { Fake() } }",]
    );
}

#[test]
fn cyrillic_names_and_windows_line_endings() {
    let types = "package магазин.данные\n\ninterface Книги\nclass Память(val часы: Часы) : Книги\nclass Часы\n";
    let modules = file(
        "магазин",
        "import магазин.данные.*\n\nval м = module {\n    single { Часы() }\n    single<Книги> { Память(g|et()) }\n}\n",
    );
    let files = [("модуль/src/main/kotlin/Типы.kt", types), ("модуль/src/main/kotlin/Модули.kt", &modules)];
    assert_eq!(from(&files), ["Модули.kt: single { Часы() }"]);
    let screen =
        file("магазин.экран", "class Экран : KoinComponent {\n    val к by inject<магазин.данные.Кн|иги>()\n}\n");
    let modules = modules.replace('|', "");
    let windows = [types, &modules, &screen].map(|t| t.replace('\n', "\r\n"));
    let files = [("src/main/kotlin/Типы.kt", windows[0].as_str()), ("src/main/kotlin/Модули.kt", &windows[1])];
    assert_eq!(
        from(&[files[0], files[1], ("src/main/kotlin/Экран.kt", &windows[2])]),
        ["Модули.kt: single<Книги> { Память(get()) }"]
    );
}

#[test]
fn only_changed_files_are_read_again() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a.kt"), dir.path().join("b.kt"));
    std::fs::write(&a, "package a\n\nclass A\n").unwrap();
    std::fs::write(&b, "package b\n\nclass B\n").unwrap();
    let syntax = Syntax::new();
    let roots = [(dir.path().to_path_buf(), Vec::new())];
    let first = scan(&syntax, &roots, &[]);
    std::fs::write(&b, "package b\n\nclass Bigger\n").unwrap();
    let second = scan(&syntax, &roots, &first);
    assert!(Arc::ptr_eq(&first[0], &second[0]));
    assert_eq!(second[1].names, ["Bigger"]);
    std::fs::remove_file(&a).unwrap();
    assert_eq!(scan(&syntax, &roots, &second).len(), 1);
}

#[test]
fn the_fixture_is_connected() {
    let root = dunce::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/kotlin-koin")).unwrap();
    let syntax = Syntax::new();
    let files = scan(&syntax, &[(root.clone(), vec!["build/**".into()])], &[]);
    let at = |file: &str, before: &str| {
        let path = root.join("src/main/kotlin/com/example/library").join(file);
        let text = read(&path).unwrap();
        let caret = text.find(before).unwrap_or_else(|| panic!("{before}")) + before.len();
        let found = related(&syntax, &files, &root, &path, &text, caret);
        let name = |p: &KoinPlace| p.path.0.file_name().unwrap().to_string_lossy().into_owned();
        found.iter().map(|p| format!("{}: {}", name(p), p.text)).collect::<Vec<_>>()
    };
    assert_eq!(
        at("Library.kt", "val books: Boo"),
        [
            "Modules.kt: single<BookStore> { MemoryBookStore(get(), get(named(\"limit\"))) }",
            "LibraryTest.kt: single<BookStore> { EmptyBookStore() }",
        ]
    );
    assert_eq!(at("Modules.kt", "MemoryBookStore(ge"), ["Modules.kt: singleOf(::SystemClock) { bind<Clock>() }"]);
    assert_eq!(
        at("Modules.kt", "singleOf(::Syst"),
        ["Modules.kt: single<BookStore> { MemoryBookStore(get(), get(named(\"limit\"))) }"]
    );
    assert_eq!(at("Library.kt", "val notices by inj"), ["Notices.kt: class MailNotices : Notices {"]);
}

#[test]
fn lines_with_a_known_other_side_are_linked() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let modules = file(
        "com.example.db",
        "val m = module {\n    single { Other() }\n    single<Api> { Impl(get(), inject()) }\n    single { Box(1) }\n}\n",
    );
    let screen = file(
        "com.example.db",
        "class Screen : KoinComponent {\n    val a: Api by inject()\n    val b: Open by inject()\n    val c = Pair(get<Api>(), get<Other>())\n}\n",
    );
    for (name, text) in [(T, TYPES), (M, modules.as_str()), (S, screen.as_str())] {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let syntax = Syntax::new();
    let files = scan(&syntax, &[(root.clone(), Vec::new())], &[]);
    let linked = |name: &str, text: &str| {
        let line = |n: u32| text.lines().nth(n as usize).unwrap().trim().to_owned();
        let found = links(&syntax, &files, &root, &root.join(name), text);
        found.into_iter().map(|l| (line(l.line), l.defines, l.places.len())).collect::<Vec<_>>()
    };
    assert_eq!(
        linked(M, &modules),
        [
            // Asked for by the definition below and by the screen.
            ("single { Other() }".to_owned(), true, 2),
            // The box is asked for nowhere.
            ("single<Api> { Impl(get(), inject()) }".to_owned(), true, 3),
        ]
    );
    assert_eq!(
        linked(S, &screen),
        [
            // Nothing defines `Open`.
            ("val a: Api by inject()".to_owned(), false, 1),
            ("val c = Pair(get<Api>(), get<Other>())".to_owned(), false, 2),
        ]
    );
}

const APP: &str = "import org.koin.core.component.*\nimport org.koin.core.context.startKoin\nimport org.koin.core.qualifier.named\nimport org.koin.dsl.*\n\ninterface Api\nclass Other\nclass Impl(val other: Other, val api: Api? = null, val n: Int = 1) : Api\nclass Session\nclass Cart(val other: Other)\n\n";

/// What is missing in a file that has an application with these modules and this other code.
fn missing(modules: &str, code: &str) -> Vec<String> {
    missing_with(modules, code, "startKoin { modules(m) }", &[])
}

fn missing_with(modules: &str, code: &str, start: &str, others: &[(&str, &str)]) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    for (name, text) in others {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let syntax = Syntax::new();
    let files = scan(&syntax, &[(root.clone(), Vec::new())], &[]);
    let text =
        format!("package com.example\n\n{APP}val m = module {{\n{modules}\n}}\nfun main() {{ {start} }}\n{code}\n");
    let found = missing::problems(&syntax, &files, &root, &root.join("src/main/kotlin/App.kt"), &text);
    let shown = |p: &KoinProblem| {
        let line: Vec<u16> = text.lines().nth(p.range.start.line as usize).unwrap().encode_utf16().collect();
        let at = String::from_utf16_lossy(&line[p.range.start.col as usize..p.range.end.col as usize]);
        let needed = p.needed_by.as_ref().map(|n| format!(" for {n}")).unwrap_or_default();
        let only = p.only_in.as_ref().map(|n| format!(" only in {n}")).unwrap_or_default();
        format!("{at}: {}{needed}{only}", p.wanted)
    };
    found.iter().map(shown).collect()
}

const ASKS: &str = "class Screen : KoinComponent { val a: Api by inject() }";

#[test]
fn a_request_without_a_definition_is_missing() {
    assert_eq!(missing("single { Impl(Other()) }", ASKS), ["inject: Api"], "an implementation is not its interface");
    assert_eq!(missing("single { Impl(Other()) } bind Api::class", ASKS), [""; 0]);
    assert_eq!(missing("single { Impl(get()) }", ""), ["get: Other"]);
    assert_eq!(missing("single(named(\"a\")) { Other() }\nsingle { Cart(get(named(\"b\"))) }", ""), ["get: Other"]);
    assert_eq!(missing("single(named(\"a\")) { Other() }\nsingle { Cart(get(named(\"a\"))) }", ""), [""; 0]);
    // What may be absent, and types that the project does not declare.
    let quiet = "class Screen : KoinComponent { val a = getKoin().getOrNull<Api>()\n val b = getAll<Api>()\n val c: Client by inject()\n val d: String by inject() }";
    assert_eq!(missing("single { Other() }", quiet), [""; 0]);
}

#[test]
fn the_parameters_of_a_constructor_are_compared() {
    assert_eq!(missing("singleOf(::Impl)", ""), ["::Impl: Other for Impl"], "one may be null, one has a value");
    assert_eq!(missing("singleOf(::Impl)\nfactoryOf(::Other)", ""), [""; 0]);
    assert_eq!(missing("single<Cart>()", ""), ["single: Other for Cart"]);
    assert_eq!(missing("singleOf(::Two)", "class Two(val a: Other) { constructor() : this(Other()) }"), [""; 0]);
    assert_eq!(missing("singleOf(::Box)", "class Box<T>(val a: T, val b: Lazy<Other>, vararg val c: Other)"), [""; 0]);
}

#[test]
fn a_definition_of_another_scope_is_not_found() {
    let scoped = "single { Other() }\nscope<Session> {\n scoped { Cart(get()) }\n scopedOf(::Page)\n}";
    let page = "class Page(val cart: Cart)\n";
    assert_eq!(missing(scoped, page), [""; 0]);
    let root = format!("{page}class Screen : KoinComponent {{ val a: Cart by inject() }}");
    assert_eq!(missing(scoped, &root), ["inject: Cart only in Session"]);
    assert_eq!(missing(&format!("{scoped}\nsingle {{ Page(get()) }}"), page), ["get: Cart only in Session"]);
    assert_eq!(
        missing(&format!("{scoped}\nscope<Api> {{ scopedOf(::Page) }}"), page),
        ["::Page: Cart for Page only in Session"]
    );
    for quiet in [
        "open class Screen : KoinComponent { val a: Cart by inject() }",
        "class Screen : KoinScopeComponent { val a: Cart by inject() }",
        "class Screen : Base(), KoinComponent { val a: Cart by inject() }",
        "class Screen : KoinComponent { val a = scope.run { get<Cart>() } }",
        "class Screen : KoinComponent { val a: Cart by inject()\n fun f() { scope.linkTo(other) } }",
    ] {
        assert_eq!(missing(scoped, &format!("{page}{quiet}")), [""; 0], "{quiet}");
    }
}

#[test]
fn nothing_is_missing_where_a_definition_may_be_out_of_sight() {
    let of = |modules: &str, start: &str| missing_with(modules, ASKS, start, &[]);
    assert_eq!(of("", "startKoin { modules(listOf(m)) }"), ["inject: Api"]);
    for start in [
        "",
        "startKoin { modules(m, libraryModule) }",
        "startKoin { modules(m, AppModule().module) }",
        "startKoin { modules(modules()) }",
        "startKoin { declared(); modules(m) }",
        "startKoin { modules(m) }; loadKoinModules(find())",
        "startKoin { modules(m) }; getKoin().declare(make())",
    ] {
        assert_eq!(of("", start), [""; 0], "{start}");
    }
    for module in [
        "includes(libraryModule)",
        "single { factory.create(Api::class.java) }",
        "single { Impl(Other()) } binds types",
        "libraryDefinitions()",
        "names.associateWith { single { make(it) } }",
        "single<Alias> { Impl(Other()) }",
    ] {
        let code = format!("{ASKS}\ntypealias Alias = Api");
        assert_eq!(missing_with(module, &code, "startKoin { modules(m) }", &[]), [""; 0], "{module}");
    }
    // The parameters that a request gives answer the ones in the definition.
    let given = "class Screen : KoinComponent { val a: Cart by inject { parametersOf(Other()) } }";
    assert_eq!(missing("factory { Cart(get()) }", given), [""; 0]);
}

#[test]
fn modules_of_other_files_count_and_tests_are_left_alone() {
    let data = |definition: &str| {
        format!(
            "package com.example.data\n\nimport org.koin.dsl.module\nimport com.example.*\n\nval dataModule = module {{ {definition} }}\n"
        )
    };
    let of = |definition: &str| {
        let others = [("src/main/kotlin/Data.kt", &*data(definition))];
        missing_with("", ASKS, "startKoin { modules(m + dataModule) }", &others)
    };
    assert_eq!(of("single<Api> { Impl(Other()) }"), [""; 0]);
    assert_eq!(of("single { Other() }"), ["inject: Api"]);
    let test =
        "package com.example\n\nimport org.koin.core.context.startKoin\n\nfun t() { startKoin { modules(made()) } }\n";
    let found = missing_with("", ASKS, "startKoin { modules(m) }", &[("src/test/kotlin/T.kt", test)]);
    assert_eq!(found, ["inject: Api"]);
}

#[test]
fn nothing_is_missing_in_the_fixture() {
    let root = dunce::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/kotlin-koin")).unwrap();
    let syntax = Syntax::new();
    let files = scan(&syntax, &[(root.clone(), vec!["build/**".into()])], &[]);
    for file in files.iter() {
        let text = read(&file.path).unwrap();
        assert_eq!(missing::problems(&syntax, &files, &root, &file.path, &text), [], "{:?}", file.path);
    }
    let modules = root.join("src/main/kotlin/com/example/library/Modules.kt");
    let text = read(&modules).unwrap().replace("    singleOf(::SystemClock) { bind<Clock>() }\n", "");
    let found = missing::problems(&syntax, &files, &root, &modules, &text);
    assert_eq!(found.iter().map(|p| p.wanted.as_str()).collect::<Vec<_>>(), ["Clock"]);
}

#[test]
fn a_constructor_that_koin_calls_asks_for_its_parameters() {
    let modules = file(
        "com.example.app",
        "import com.example.db.*\nimport org.koin.core.module.dsl.*\n\nval m = module {\n    sin|gle { Other() }\n    singleOf(::Impl)\n    single<Two>()\n}\n",
    );
    assert_eq!(from(&[(T, TYPES), (M, &modules)]), ["Modules.kt: singleOf(::Impl)"]);
}

#[test]
fn definitions_of_the_own_scope_go_before_others() {
    let modules = file(
        "com.example.app",
        "import com.example.db.*\n\nval m = module {\n    scope<Api> {\n        scoped { Other() }\n        scoped { Impl(g|et(), lazy { a }) }\n    }\n    scope<Base> { scoped<Other> { Other() } }\n}\n",
    );
    assert_eq!(from(&[(T, TYPES), (M, &modules)]), ["Modules.kt: scoped { Other() }"]);
}
