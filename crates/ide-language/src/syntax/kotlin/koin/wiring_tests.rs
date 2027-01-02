use super::super::KoinUnit;
use super::*;
use crate::syntax::Syntax;

const HEAD: &str = "package com.example\n\nimport org.koin.compose.KoinApplication\nimport org.koin.core.component.*\nimport org.koin.core.context.startKoin\nimport org.koin.core.module.Module\nimport org.koin.core.qualifier.named\nimport org.koin.dsl.*\n\n";

fn unit(code: &str) -> KoinUnit {
    Syntax::new().koin_unit(&format!("{HEAD}{code}\n")).unwrap()
}

fn wiring(code: &str) -> KoinWiring {
    unit(code).wiring
}

#[test]
fn the_modules_of_an_application_are_read_by_name() {
    let found = wiring(
        "val a = module { includes(b, c()) }\nval b by lazy { 1 }\nfun c() = module { }\nval g: Module get() = module { }\nval all = listOf(a, c()) + g\nfun main() {\n    startKoin {\n        printLogger()\n        modules(all + a, module { })\n    }\n    loadKoinModules(listOf(late))\n}",
    );
    assert_eq!(found.modules, ["a", "c", "g"]);
    assert_eq!(found.lists, [("all".to_owned(), vec!["a".to_owned(), "c".to_owned(), "g".to_owned()])]);
    assert_eq!(found.loaded, ["b", "c", "all", "a", "late"]);
    assert!(!found.open && !found.parameters && !found.linked);
}

#[test]
fn what_may_bring_other_definitions_leaves_it_open() {
    for open in [
        "fun f() { startKoin { modules(AppModule().module) } }",
        "fun f() { startKoin { modules(*load()) ; extra() } }",
        "fun f() { startKoin { modules(if (a) b else c) } }",
        "fun f() { startKoin { modules(ServiceLoader.load(Module::class.java).toList()) } }",
        "fun f(more: KoinAppDeclaration) { startKoin { more() } }",
        "fun f(more: KoinAppDeclaration) { startKoin { more(this) } }",
        "fun f(more: KoinAppDeclaration) = startKoin(more)",
        "fun f() = startKoin<App>()",
        "fun f() { KoinApplication(application = { more() }) { Screen() } }",
        "fun f() { getKoin().declare(Api()) }",
        "val m = module { Registry.fill(this) }",
        "val m = module { names.associateWith { single { Api() } } }",
        "val m = module { single { ",
    ] {
        assert!(wiring(open).open, "{open}");
    }
    for closed in [
        "fun f() { startKoin { androidContext(this@App)\n modules(a) } }",
        "val m = module {\n    single { Api() }.onClose { it?.stop() }\n    listOf(1).forEach { single(named(\"$it\")) { Api() } }\n}",
        "class A : KoinComponent { val a = get<Api>().also { it.start() } }",
    ] {
        assert!(!wiring(closed).open, "{closed}");
    }
}

#[test]
fn functions_called_in_a_module_and_definitions_without_a_type_are_kept() {
    let found = wiring(
        "fun Module.data() { single { Api() } }\nval m = module {\n    data()\n    network(url())\n    single(named(\"a\")) { builder.build() }\n    scope<Session> { scoped { make(1).done } }\n}",
    );
    assert_eq!(found.extensions, ["data"]);
    assert_eq!(found.called, ["data", "network"]);
    let session = KoinScope::Of(KoinQualifier::Type("Session".into()));
    assert_eq!(found.unknown, [(Some(KoinQualifier::Name("a".into())), KoinScope::Root), (None, session)]);
}

#[test]
fn definitions_and_requests_have_their_scope() {
    let found = unit(
        "val m = module {\n    single { Api(get()) }\n    scope<Session> { scoped { Cart(get()) } }\n    scope(named(\"s\")) { scopedOf(::Cart) }\n    activityScope { scoped { Cart(get()) } }\n}",
    );
    let asks = unit(
        "class Plain : KoinComponent {\n    val a: A by inject()\n}\nopen class Other : KoinComponent {\n    val a: A by inject()\n    val b = getKoin().get<A>()\n}\nclass Scoped : KoinScopeComponent {\n    val a: A by inject()\n}",
    );
    let of = |s: &KoinScope| match s {
        KoinScope::Root => "root".to_owned(),
        KoinScope::Unknown => "?".to_owned(),
        KoinScope::Of(KoinQualifier::Type(name) | KoinQualifier::Name(name)) => name.clone(),
        KoinScope::Of(other) => format!("{other:?}"),
    };
    assert_eq!(found.definitions.iter().map(|d| of(&d.scope)).collect::<Vec<_>>(), ["root", "Session", "s", "?"]);
    let asked: Vec<_> = found.requests.iter().chain(&asks.requests).map(|r| (of(&r.scope), r.defining)).collect();
    let expected =
        [("root", true), ("Session", true), ("?", true), ("root", false), ("?", false), ("root", false), ("?", false)];
    assert_eq!(asked, expected.map(|(s, d)| (s.to_owned(), d)));
    let wired: Vec<_> = found.definitions.iter().filter_map(|d| d.wired.as_ref()).collect();
    assert_eq!((wired.len(), wired[0].callee.as_str(), wired[0].start.col, wired[0].end.col), (1, "Cart", 33, 39));
}
