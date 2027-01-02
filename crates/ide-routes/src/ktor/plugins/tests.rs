use super::*;
use crate::ktor::config::key_at;

const HEAD: &str = "package com.example\nimport io.ktor.server.application.*\nimport io.ktor.server.auth.*\n";

fn sources(files: &[(&str, &str)]) -> Vec<RouteSource> {
    let text = |t: &str| format!("{HEAD}{}", t.replacen('|', "", 1));
    files.iter().map(|(p, t)| RouteSource { path: PathBuf::from(p).into(), text: text(t) }).collect()
}

/// `file:line:text` of what `find` answers at the `|` of the first file.
fn at(files: &[(&str, &str)], find: impl Fn(&[RouteSource], &Path, usize) -> Vec<(PathBuf, Range)>) -> Vec<String> {
    let all = sources(files);
    let offset = HEAD.len() + files[0].1.find('|').unwrap();
    let shown = |(path, r): &(PathBuf, Range)| {
        let text = &all.iter().find(|s| s.path.0 == *path).unwrap().text;
        let line: Vec<u16> = text.lines().nth(r.start.line as usize).unwrap().encode_utf16().collect();
        let own = String::from_utf16_lossy(&line[r.start.col as usize..r.end.col as usize]);
        format!("{}:{}:{own}", path.file_name().unwrap().to_string_lossy(), r.start.line - 3)
    };
    find(&all, Path::new(files[0].0), offset).iter().map(shown).collect()
}

const ROUTES: &str = "app/src/main/kotlin/Routes.kt";
const AUTH_KT: &str = "app/src/main/kotlin/Auth.kt";
const PROVIDERS: &str = "const val ADMIN = \"admin\"\nfun Application.security() {\n    install(Authentication) {\n        basic(\"staff\") { validate { check(\"admin\") } }\n        /* é */ jwt(ADMIN) { realm = \"admin\" }\n        if (dev) form(name = \"форма\") { }\n    }\n    other { basic(\"staff\") { } }\n}\nfun AuthenticationConfig.more() { bearer(\"token\") { } }\n";

#[test]
fn a_provider_is_found_by_the_name_that_a_route_asks_for() {
    let of = |routes: &str| at(&[(ROUTES, routes), (AUTH_KT, PROVIDERS)], providers_at);
    assert_eq!(of("fun Route.a() { authenticate(\"st|aff\") { } }"), ["Auth.kt:3:\"staff\""]);
    assert_eq!(of("fun Route.a() { authenticate(\"staff\", \"ad|min\", optional = true) { } }"), ["Auth.kt:4:ADMIN"]);
    assert_eq!(of("fun Route.a() { authenticate(\"фо|рма\") { } }"), ["Auth.kt:5:\"форма\""]);
    assert_eq!(of("fun Route.a() { authenticate(\"to|ken\") { } }"), ["Auth.kt:9:\"token\""]);
    for none in ["authenticate(\"no|ne\") { }", "authenticate(\"$na|me\") { }", "get(\"st|aff\") { }"] {
        assert_eq!(of(&format!("fun Route.a(name: String) {{ {none} }}")), [""; 0], "{none}");
    }
}

#[test]
fn the_provider_of_the_own_module_goes_first_and_tests_keep_theirs() {
    let own = "fun Route.a() { authenticate(\"st|aff\") { } }";
    let provider = "fun Application.s() { authentication { basic(\"staff\") { } } }";
    let (other, tests) = ("other/src/main/kotlin/Other.kt", "app/src/test/kotlin/Test.kt");
    assert_eq!(at(&[(ROUTES, own), (other, provider), (tests, provider)], providers_at), ["Other.kt:0:\"staff\""]);
    assert_eq!(at(&[(ROUTES, own), (AUTH_KT, provider), (other, provider)], providers_at), ["Auth.kt:0:\"staff\""]);
}

#[test]
fn a_call_and_what_it_names_are_related() {
    let places = |sources: &[RouteSource], path: &Path, at| settings(sources, path, at).places;
    let of = |routes: &str| at(&[(ROUTES, routes), (AUTH_KT, PROVIDERS)], places);
    assert_eq!(of("fun Route.a() { authen|ticate(ADMIN, \"staff\") { } }"), ["Auth.kt:3:\"staff\"", "Auth.kt:4:ADMIN"]);
    assert_eq!(of("fun Route.a() { authenticate(ADMIN) { ge|t { } } }"), [""; 0]);
    let routes = "fun Route.a() { authenticate(\"x\", \"staff\") { } }";
    let marked = PROVIDERS.replace("basic(\"staff\") { validate", "ba|sic(\"staff\") { validate");
    assert_eq!(at(&[(AUTH_KT, &marked), (ROUTES, routes)], places), ["Routes.kt:0:\"staff\""]);
}

#[test]
fn a_plugin_leads_to_the_class_of_its_settings() {
    let places = |sources: &[RouteSource], path: &Path, at| settings(sources, path, at).places;
    let timer = "class TimerConfig { var header = \"\" }\nval Timer = createApplicationPlugin(\"Timer\", ::TimerConfig) { }\nval Plain = createApplicationPlugin(\"Plain\") { }\n";
    let old = "class Old(c: Configuration) {\n    class Configuration { var a = 1 }\n    companion object Plugin : BaseApplicationPlugin<Application, Configuration, Old> { }\n}\nclass Configuration\n";
    let of = |call: &str| {
        let app = format!("fun Application.m() {{ {call} }}");
        at(&[(ROUTES, &app), (AUTH_KT, timer), ("app/src/main/kotlin/Old.kt", old)], places)
    };
    assert_eq!(of("inst|all(Timer) { header = \"\" }"), ["Auth.kt:0:TimerConfig"]);
    assert_eq!(of("install(Ti|mer)"), ["Auth.kt:0:TimerConfig"]);
    assert_eq!(of("install(O|ld)"), ["Old.kt:1:Configuration"]);
    for none in ["install(Pl|ain)", "install(CO|RS)", "install(Timer) { hea|der = \"\" }"] {
        assert_eq!(of(none), [""; 0], "{none}");
    }
}

#[test]
fn a_plugin_names_the_key_of_its_settings() {
    for maker in [
        "createApplicationPlugin(name = \"Timer\", configurationPath = \"http.|timer\", createConfiguration = ::TimerConfig)",
        "createRouteScopedPlugin(\"Timer\", \"http.|timer\", ::TimerConfig)",
    ] {
        let timer = format!("class TimerConfig(config: ApplicationConfig)\nval Timer = {maker} {{ }}\n");
        let key = ["http".to_owned(), "timer".to_owned()];
        let all = sources(&[(AUTH_KT, &timer)]);
        assert_eq!(key_at(&all, Path::new(AUTH_KT), HEAD.len() + timer.find('|').unwrap()).unwrap(), key);
        let app = "fun Application.m() { inst|all(Timer) }";
        let all = sources(&[(ROUTES, app), (AUTH_KT, &timer)]);
        let found = settings(&all, Path::new(ROUTES), HEAD.len() + app.find('|').unwrap());
        assert_eq!(found.key, Some((PathBuf::from(AUTH_KT), key.to_vec())));
        assert_eq!(found.places.len(), 1);
    }
}
