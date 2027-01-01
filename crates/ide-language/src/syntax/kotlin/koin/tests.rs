use super::*;

const HEAD: &str = "package com.example\n\nimport org.koin.core.annotation.*\nimport org.koin.core.component.KoinComponent\nimport org.koin.core.qualifier.named\nimport org.koin.dsl.module\n\n";

fn unit(code: &str) -> KoinUnit {
    thread_local!(static SYNTAX: Syntax = Syntax::new());
    SYNTAX.with(|s| s.koin_unit(code)).unwrap()
}

fn qualified(qualifier: &Option<KoinQualifier>) -> String {
    match qualifier {
        None => String::new(),
        Some(KoinQualifier::Name(name)) => format!(" \"{name}\""),
        Some(KoinQualifier::Type(name)) => format!(" <{name}>"),
        Some(KoinQualifier::Constant(name)) => format!(" {name}"),
        Some(KoinQualifier::Unknown) => " ?".into(),
    }
}

/// `Type "qualifier" binds…` of each definition; a `~` stands before one known by a call.
fn defined(code: &str) -> Vec<String> {
    let line = |d: &KoinDefinition| {
        let created = match &d.created {
            KoinCreated::Type(name) => name.clone(),
            KoinCreated::Called(name) => format!("~{name}"),
        };
        let binds: String = d.binds.iter().map(|b| format!(" +{b}")).collect();
        format!("{created}{}{binds}{}", qualified(&d.qualifier), if d.supertypes { " +…" } else { "" })
    };
    unit(&format!("{HEAD}{code}")).definitions.iter().map(line).collect()
}

fn asked(code: &str) -> Vec<String> {
    in_file(&format!("{HEAD}{code}"))
}

fn in_file(text: &str) -> Vec<String> {
    let line = |r: &KoinRequest| {
        let wanted = match &r.wanted {
            KoinWanted::Type(name) => name.clone(),
            KoinWanted::Argument { callee, index, name, wrapped } => {
                let place = name.clone().unwrap_or_else(|| index.to_string());
                format!("{callee}({place}){}", if *wrapped { "*" } else { "" })
            }
        };
        format!("{}{wanted}{}", if r.all { "all " } else { "" }, qualified(&r.qualifier))
    };
    unit(text).requests.iter().map(line).collect()
}

fn module(code: &str) -> Vec<String> {
    defined(&format!("val m = module {{\n    {code}\n}}\n"))
}

#[test]
fn definitions_by_a_block() {
    assert_eq!(module("single { Impl(get()) }"), ["~Impl"]);
    assert_eq!(module("single<Api> { Impl(get()) }"), ["Api"]);
    assert_eq!(module("factory { (id: Int) -> Impl(id, get()) }"), ["~Impl"]);
    assert_eq!(module("single { Impl(get()) as Api }"), ["Api"]);
    assert_eq!(module("single {\n        val a = make()\n        Impl(a).apply { start() }\n    }"), ["~Impl"]);
    assert_eq!(module("single { RepoImpl<Item>(get()) }"), ["~RepoImpl"]);
    assert_eq!(module("single<Repo<Item>> { RepoImpl(get()) }"), ["Repo"]);
    assert_eq!(module("single { Outer.Impl(get()) }"), ["~Outer.Impl"]);
    assert_eq!(module("single { com.example.db.Impl(get()) }"), ["~com.example.db.Impl"]);
    assert_eq!(module("viewModel { OrdersModel(get()) }\n    worker { Sync(get()) }"), ["~OrdersModel", "~Sync"]);
    assert_eq!(module("single { create(::client) }\n    single { new(::Impl) }"), ["~client", "~Impl"]);
    assert_eq!(module("scope<Session> {\n        scoped { Cart() }\n    }"), ["~Cart"]);
    assert_eq!(defined("fun Module.data() {\n    single { Impl() }\n}\n"), [""; 0], "Module of no import");
    let own = "import org.koin.core.module.Module\n\nfun Module.data() {\n    single { Impl() }\n}\n";
    assert_eq!(unit(own).definitions.len(), 1);
}

#[test]
fn definitions_by_a_constructor_or_type() {
    assert_eq!(module("singleOf(::Impl)\n    factoryOf(::Other)"), ["~Impl", "~Other"]);
    assert_eq!(module("viewModelOf(::OrdersModel)"), ["~OrdersModel"]);
    assert_eq!(
        module("single<Impl>()\n    factory<Other>()\n    viewModel<OrdersModel>()"),
        ["Impl", "Other", "OrdersModel"]
    );
    assert_eq!(module("single<Impl>(named(\"a\"))"), ["Impl \"a\""]);
}

#[test]
fn what_a_definition_also_stands_for() {
    assert_eq!(module("single { Impl() } bind Api::class"), ["~Impl +Api"]);
    assert_eq!(module("single { Impl() } bind Api::class bind Other::class"), ["~Impl +Api +Other"]);
    assert_eq!(module("single { Impl() } binds arrayOf(Api::class, Other::class)"), ["~Impl +Api +Other"]);
    assert_eq!(module("singleOf(::Impl).bind<Api>()"), ["~Impl +Api"]);
    assert_eq!(module("single<Impl>().bind(Api::class)"), ["Impl +Api"]);
    assert_eq!(module("single<Impl>(named(\"a\")) bind Api::class"), ["Impl \"a\" +Api"]);
    assert_eq!(module("singleOf(::Impl) { bind<Api>()\n        named(\"a\") }"), ["~Impl \"a\" +Api"]);
    assert_eq!(module("singleOf(::Impl) { binds(listOf(Api::class, Other::class)) }"), ["~Impl +Api +Other"]);
    assert_eq!(
        module("single { Impl() } withOptions {\n        qualifier = named<Local>()\n        bind<Api>()\n    }"),
        ["~Impl <Local> +Api"]
    );
    assert_eq!(module("single<Impl>().withOptions { bind<Api>() }"), ["Impl +Api"]);
}

#[test]
fn qualifiers_of_definitions() {
    assert_eq!(module("single(named(\"a\")) { Impl() }"), ["~Impl \"a\""]);
    assert_eq!(module("single(createdAtStart = true, qualifier = named<Local>()) { Impl() }"), ["~Impl <Local>"]);
    assert_eq!(module("single(createdAtStart = true) { Impl() }"), ["~Impl"]);
    assert_eq!(module("single(named(Names.IO)) { Impl() }"), ["~Impl IO"]);
    assert_eq!(module("single(named(\"a$b\")) { Impl() }"), ["~Impl ?"]);
    assert_eq!(module("single(named(name())) { Impl() }"), ["~Impl ?"]);
}

#[test]
fn annotated_definitions() {
    assert_eq!(defined("@Single\nclass Impl(val a: A) : Api\n"), ["Impl +…"]);
    assert_eq!(
        defined("@Factory(binds = [Api::class])\n@Named(\"a\")\nclass Impl : Api, Other\n"),
        ["Impl \"a\" +Api"]
    );
    assert_eq!(defined("@Single(binds = [])\nclass Impl : Api\n"), ["Impl"]);
    assert_eq!(defined("@KoinViewModel\ninternal class OrdersModel : ViewModel()\n"), ["OrdersModel +…"]);
    assert_eq!(
        defined(
            "@Module\nclass AppModule {\n    @Single\n    fun db(): Database = connect()\n    @Factory\n    fun impl() = Impl()\n}\n"
        ),
        ["Database", "~Impl"]
    );
    assert_eq!(defined("@Single\nfun db() = connect()\n"), [""; 0], "of a type written nowhere");
    let other = "import com.example.annotations.Single\nimport org.koin.dsl.module\n\n@Single\nclass Impl\n";
    assert_eq!(unit(other).definitions, []);
}

#[test]
fn what_is_no_definition() {
    for code in [
        "val x = list.single { it.ok }\n",
        "fun f() { single { Impl() } }\n",
        "val m = module { single { items.single { Impl() } } }\n",
        "val m = module { items.map { single { Impl() } } }\n",
        "val m = module { single { if (a) Impl() else Other() } }\n",
        "val m = module { single { builder.build() } }\n",
        "val m = module { single { impl } }\n",
        "val m = module { single(named(\"a\")) }\n",
        "inline fun <reified T : Any> Module.f() { single<T> { make() } }\n",
    ] {
        assert_eq!(defined(code), [""; 0], "{code}");
    }
    let other =
        "import org.koin.core.component.get\nimport com.example.module\n\nval m = module { single { Impl() } }\n";
    assert_eq!(unit(other).definitions, []);
}

#[test]
fn requests_with_a_type() {
    let class = |code: &str| asked(&format!("class Screen : KoinComponent {{\n    {code}\n}}\n"));
    assert_eq!(class("val a by inject<Api>()"), ["Api"]);
    assert_eq!(class("val a: Api by inject()"), ["Api"]);
    assert_eq!(class("val a: Repo<Item> by inject(named(\"a\"))"), ["Repo \"a\""]);
    assert_eq!(class("val a: Api = get()"), ["Api"]);
    assert_eq!(class("val a: Api? = getOrNull(named<Local>())"), ["Api <Local>"]);
    assert_eq!(class("val a: Lazy<Api> = inject()"), ["Api"]);
    assert_eq!(class("val a: List<Api> = getAll()"), ["all Api"]);
    assert_eq!(class("val a = getAll<Api>()"), ["all Api"]);
    assert_eq!(class("val a = get<Api>(named(\"a\"))"), ["Api \"a\""]);
    assert_eq!(class("val a = get<Api>(qualifier = named(Names.IO)) { parametersOf(1) }"), ["Api IO"]);
    assert_eq!(class("val a = get<Outer.Api>()"), ["Outer.Api"]);
    assert_eq!(class("fun api(): Api = get()"), ["Api"]);
    assert_eq!(class("fun f(api: Api = get()) {}"), ["Api"]);
    assert_eq!(class("val a = getKoin().get<Api>()"), ["Api"]);
}

#[test]
fn requests_known_by_their_import() {
    let compose = "import org.koin.compose.koinInject\nimport org.koin.compose.viewmodel.koinViewModel\n\n";
    let code = "@Composable\nfun Screen(model: OrdersModel = koinViewModel(), api: Api = koinInject()) {\n    val b = koinInject<Other>(named(\"a\"))\n}\n";
    assert_eq!(in_file(&format!("{compose}{code}")), ["OrdersModel", "Api", "Other \"a\""]);
    let android =
        "import org.koin.androidx.viewmodel.ext.android.viewModel\nimport org.koin.android.ext.android.inject\n\n";
    let code = "class Main : Activity() {\n    val a: OrdersModel by viewModel()\n    val b by viewModel<Other> { parametersOf(1) }\n    private val c: Api by inject()\n}\n";
    assert_eq!(in_file(&format!("{android}{code}")), ["OrdersModel", "Other", "Api"]);
    let ktor = "import org.koin.ktor.ext.inject\n\nfun Application.orders() {\n    val a by inject<Api>()\n    val b by application.inject<Other>()\n}\n";
    assert_eq!(in_file(ktor), ["Api", "Other"]);
}

#[test]
fn requests_as_arguments() {
    assert_eq!(
        asked("val m = module { single { Impl(get(), b = get(named(\"a\")), c = get<Api>()) } }\n"),
        ["Impl(0)", "Impl(b) \"a\"", "Api"]
    );
    assert_eq!(asked("val m = module { single { Impl(inject()) } }\n"), ["Impl(0)*"]);
    assert_eq!(asked("val m = module { single { RepoImpl<Item>(get()) } }\n"), ["RepoImpl(0)"]);
    assert_eq!(asked("val m = module { single { (id: Int) -> Impl(id, get<Api>(named(\"a\"))) } }\n"), ["Api \"a\""]);
    assert_eq!(asked("val m = module { single { build(get()).run(get()) } }\n"), ["build(0)"]);
}

#[test]
fn what_is_no_request() {
    for code in [
        "val a = map.get<Api>()\n",
        "fun f() { val a: Api = get() }\n",
        "class A : KoinComponent { val a = get() }\n",
        "class A : KoinComponent { val a: Api = get(\"key\") }\n",
        "class A : KoinComponent { inline fun <reified T : Any> f(): T = get() }\n",
        "class A : KoinComponent { inline fun <reified T : Any> f() = get<T>() }\n",
        "val m = module { single { p -> Impl(p.get()) } }\n",
        "fun Route.orders() { get<Orders> { call.respond(1) } }\n",
        "class A { val a: Api by inject() }\n",
        "val a: Api by viewModel()\n",
    ] {
        assert_eq!(asked(code), [""; 0], "{code}");
    }
    let guice = "import com.google.inject.inject\nimport org.koin.dsl.module\n\nval a: Api by inject()\n";
    assert_eq!(in_file(guice), [""; 0]);
    let resources = "import io.ktor.server.resources.get\nimport org.koin.ktor.ext.get\n\nfun Route.a() {\n    get<Orders> { call.respond(get<Api>()) }\n}\n";
    assert_eq!(in_file(resources), ["Api"], "of two functions of a name the route is not Koin's");
}

#[test]
fn declarations_of_a_file() {
    let found = unit(
        "package com.example\n\nimport com.example.db.Table as T\nimport com.example.web.*\n\nabstract class Base<A>(val a: A) : Api, Other<A>(1) {\n    class Inner(vararg val b: List<Api>)\n    constructor() : this(1)\n}\ninterface Api\nfun client(base: Lazy<Base>): Client = Client()\nfun Api.more() {}\n",
    );
    assert_eq!(found.package, "com.example");
    assert_eq!(found.imports, [("T".to_owned(), "com.example.db.Table".to_owned())]);
    assert_eq!(found.stars, ["com.example.web"]);
    let base = &found.classes[0];
    assert_eq!((base.name.as_str(), base.is_abstract, base.constructors), ("Base", true, true));
    assert_eq!(base.type_parameters, ["A"]);
    assert_eq!(base.supertypes, [("Api".to_owned(), false), ("Other".to_owned(), true)]);
    let inner = found.classes.iter().find(|c| c.name == "Base.Inner").unwrap();
    assert!(inner.parameters[0].vararg);
    assert_eq!(inner.parameters[0].ty, KoinType { name: "List".into(), argument: Some("Api".into()) });
    assert!(found.classes.iter().any(|c| c.name == "Api" && c.interface));
    assert_eq!(found.functions.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["client"]);
    assert_eq!(found.functions[0].returns.as_deref(), Some("Client"));
}

#[test]
fn names_at_the_top_level_without_a_tree() {
    let (package, names) = kotlin_top_level(
        "package com.example\n\n@Single(binds = [A::class]) internal data class Impl(val a: A)\nfun interface Api\nenum class Kind { A }\n    class Inner\nfun <T> client(): T\n",
    );
    assert_eq!(package, "com.example");
    assert_eq!(names, ["Api", "Impl", "Kind", "client"]);
}

#[test]
fn test_sources_by_their_folder() {
    for path in ["src/test/kotlin/A.kt", "app/src/commonTest/kotlin/A.kt", "src/testFixtures/kotlin/A.kt", "tests/A.kt"]
    {
        assert!(is_test_source(Path::new(path)), "{path}");
    }
    for path in ["src/main/kotlin/A.kt", "src/main/kotlin/com/Testing/A.kt", "src/commonMain/kotlin/testing/A.kt"] {
        assert!(!is_test_source(Path::new(path)), "{path}");
    }
}

#[test]
fn cyrillic_names() {
    assert_eq!(
        module("single<Хранилище<Книга>>(named(\"память\")) { ХранилищеВПамяти<Книга>(get()) } bind Архив::class"),
        ["Хранилище \"память\" +Архив"]
    );
    assert_eq!(asked("class Экран : KoinComponent { val а = get<Книга>(named(\"ж\")) }\n"), ["Книга \"ж\""]);
    let (package, names) = kotlin_top_level("package магазин.книги\n\nclass Книга<Т>(val т: Т)\n");
    assert_eq!((package.as_str(), names), ("магазин.книги", vec!["Книга".to_owned()]));
    assert!(is_test_source(Path::new("модуль/src/test/kotlin/Книга.kt")));
    assert!(!is_test_source(Path::new("тест/src/main/kotlin/Книга.kt")));
}

#[test]
fn places_and_broken_code() {
    let found = unit(&format!("{HEAD}val é = \"é\"; val m = module {{ single {{ Impl() }} bind Api::class }}\n"));
    assert_eq!((found.definitions[0].at.line, found.definitions[0].at.col), (7, 30));
    assert!(found.definitions[0].line.starts_with("val é"));
    for code in [
        "val m = module { single<",
        "val m = module { single { Impl(get(",
        "class A : KoinComponent { val a: by inject(",
    ] {
        unit(&format!("{HEAD}{code}"));
    }
}
