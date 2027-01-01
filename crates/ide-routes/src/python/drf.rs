//! Django REST Framework: the URLs that the ViewSets registered with a router get where a URLconf takes `router.urls`.

use crate::ops::routes::django::{callee, regex_path, trim};
use crate::ops::routes::python::{File, Modules, Span, is_name, join_module, normalized};
use crate::ops::routes::{Endpoint, found};
use std::ops::Range;

/// The actions of `ModelViewSet`: name, method, whether they are of one object.
const STANDARD: [(&str, &str, bool); 6] = [
    ("list", "GET", false),
    ("create", "POST", false),
    ("retrieve", "GET", true),
    ("update", "PUT", true),
    ("partial_update", "PATCH", true),
    ("destroy", "DELETE", true),
];

/// The standard actions a class of the framework has; `None` for one that has nothing to do with them.
fn framework(class: &str) -> Option<&'static [&'static str]> {
    Some(match class {
        "ModelViewSet" => &["list", "create", "retrieve", "update", "partial_update", "destroy"],
        "ReadOnlyModelViewSet" => &["list", "retrieve"],
        "ViewSet" | "GenericViewSet" | "ViewSetMixin" => &[],
        "ListModelMixin" => &["list"],
        "CreateModelMixin" => &["create"],
        "RetrieveModelMixin" => &["retrieve"],
        "UpdateModelMixin" => &["update", "partial_update"],
        "DestroyModelMixin" => &["destroy"],
        _ => return None,
    })
}

const MAX_HOPS: usize = 8;

/// Where a name is defined: the file, unless it is not one of the project's, and its name there.
type Defined = (Option<usize>, String);

#[derive(Clone)]
struct Action {
    name: String,
    methods: Vec<String>,
    detail: bool,
    path: String,
    /// The method, in the file that has it.
    at: Option<(usize, usize)>,
}

#[derive(Default)]
struct ViewSet {
    is_view_set: bool,
    actions: Vec<Action>,
    lookup: Option<String>,
    argument: Option<String>,
}

impl ViewSet {
    fn set(&mut self, action: Action) {
        match self.actions.iter_mut().find(|a| a.name == action.name) {
            Some(own) => *own = action,
            None => self.actions.push(action),
        }
    }
}

fn defines(file: &File, name: &str) -> bool {
    file.classes.contains_key(name) || file.constants.contains_key(name)
}

fn definition(modules: &Modules, file: usize, dotted: &str, hops: usize) -> Defined {
    let f = &modules.files[file];
    let (head, rest) = dotted.split_once('.').map_or((dotted, None), |(head, rest)| (head, Some(rest)));
    if rest.is_none() && defines(f, head) {
        return (Some(file), head.to_owned());
    }
    let last = || (None, dotted.rsplit('.').next().unwrap_or(dotted).to_owned());
    let Some(bound) = f.imports.get(head) else {
        let mut all = f.imports.iter().filter(|(name, _)| rest.is_none() && name.starts_with('*'));
        let from =
            all.find_map(|(_, i)| modules.file_of(&i.module, file).filter(|&o| defines(&modules.files[o], head)));
        return from.map_or_else(last, |owner| (Some(owner), head.to_owned()));
    };
    let whole = join_module(&bound.module, bound.name.as_deref().unwrap_or_default());
    let whole = join_module(&whole, rest.unwrap_or_default());
    let Some((module, name)) = whole.rsplit_once('.').filter(|_| hops < MAX_HOPS) else { return last() };
    match modules.file_of(module, file) {
        Some(owner) => definition(modules, owner, name, hops + 1),
        None => (None, name.to_owned()),
    }
}

struct Class {
    bases: Vec<String>,
    body: Range<usize>,
}

/// The class `name` at the top of a file.
fn class(file: &File, name: &str) -> Option<Class> {
    let code = &file.src.code;
    let at = file.src.words(name).find(|&at| {
        let line = code[..at].rfind('\n').map_or(0, |n| n + 1);
        code[line..at].strip_prefix("class").is_some_and(|gap| !gap.is_empty() && gap.trim().is_empty())
    })?;
    let open = file.src.skip_space(at + name.len());
    let mut bases = Vec::new();
    if file.src.bytes().get(open) == Some(&b'(') {
        let args = file.call(open);
        bases = (0..).map_while(|n| args.positional(n)).map(|r| code[trim(file, r)].to_owned()).collect();
    }
    let start = file.src.statement_end(at);
    let mut end = start;
    for line in code[start..].split_inclusive('\n') {
        // What a bracket keeps open may stand at the margin.
        if !line.trim().is_empty() && !line.starts_with([' ', '\t', ')', ']', '}', '#']) {
            break;
        }
        end += line.len();
    }
    Some(Class { bases, body: start..end })
}

/// Whether `dotted` is one of the framework's routers or a class derived from one.
fn is_router(modules: &Modules, file: usize, dotted: &str, hops: usize) -> bool {
    match definition(modules, file, dotted, 0) {
        (None, name) => matches!(name.as_str(), "DefaultRouter" | "SimpleRouter"),
        (Some(owner), name) => {
            let bases = class(&modules.files[owner], &name).map(|c| c.bases).unwrap_or_default();
            hops < MAX_HOPS && bases.iter().any(|base| is_router(modules, owner, base, hops + 1))
        }
    }
}

/// The router `dotted` is: its file and name, and where the arguments of its class open.
fn router(modules: &Modules, file: usize, dotted: &str) -> Option<(usize, String, usize)> {
    let (Some(owner), name) = definition(modules, file, dotted, 0) else { return None };
    let f = &modules.files[owner];
    let (class, open) = callee(f, f.constants.get(&name)?.clone())?;
    is_router(modules, owner, class, 0).then_some((owner, name, open))
}

fn action(modules: &Modules, file: usize, at: usize, end: usize) -> Option<(Vec<String>, bool, Option<String>)> {
    let f = &modules.files[file];
    let start = f.src.skip_space(at + 1);
    let name = f.src.word(start, true);
    let own = f.imports.get(name).and_then(|b| b.name.as_deref()).unwrap_or(name);
    if own.rsplit('.').next() != Some("action") {
        return None;
    }
    let open = f.src.skip_space(start + name.len());
    let is = |span: Option<Span>, value: &str| span.is_some_and(|r| f.src.code[trim(f, r)] == *value);
    let get = || vec!["GET".to_owned()];
    if open >= end || f.src.bytes().get(open) != Some(&b'(') {
        return Some((get(), false, None));
    }
    let args = f.call(open);
    let argument = |name, place| args.named(name).or_else(|| args.positional(place));
    let methods = match argument("methods", 0) {
        Some(span) if !is(Some(span.clone()), "None") => {
            modules.strings(file, span).unwrap_or_default().iter().map(|m| m.to_uppercase()).collect()
        }
        _ => get(),
    };
    let path = argument("url_path", 2).and_then(|span| modules.string(file, span));
    Some((methods, is(argument("detail", 1), "True"), path))
}

/// What the class `name` of a file and those it derives from handle.
fn view_set(modules: &Modules, file: usize, name: &str, hops: usize) -> ViewSet {
    let mut out = ViewSet::default();
    let f = &modules.files[file];
    let Some(class) = class(f, name).filter(|_| hops < MAX_HOPS) else { return out };
    let attribute = |key: &str| {
        let span = f.classes.get(name).and_then(|c| c.get(key));
        span.and_then(|span| modules.string(file, span.clone()))
    };
    (out.lookup, out.argument) = (attribute("lookup_field"), attribute("lookup_url_kwarg"));
    let standard = |name: &str, at| {
        let (name, method, detail) = STANDARD.into_iter().find(|(n, ..)| *n == name)?;
        Some(Action { name: name.into(), methods: vec![method.into()], detail, path: String::new(), at })
    };
    // The first base wins.
    for base in class.bases.iter().rev().filter(|b| is_name(b, true)) {
        match definition(modules, file, base, 0) {
            (Some(owner), name) => {
                let base = view_set(modules, owner, &name, hops + 1);
                out.is_view_set |= base.is_view_set;
                base.actions.into_iter().for_each(|a| out.set(a));
                out.lookup = out.lookup.or(base.lookup);
                out.argument = out.argument.or(base.argument);
            }
            (None, name) => {
                let Some(actions) = framework(&name) else { continue };
                out.is_view_set |= name.contains("ViewSet");
                actions.iter().filter_map(|a| standard(a, None)).for_each(|a| out.set(a));
            }
        }
    }
    let code = &f.src.code;
    let (mut at, mut body, mut decorated) = (class.body.start, None, None);
    while at < class.body.end {
        let line = code[at..].split_inclusive('\n').next().unwrap_or_default();
        let text = line.trim();
        let start = at + line.len() - line.trim_start().len();
        let next = at + line.len().max(1);
        at = next;
        if text.is_empty() || start - (next - line.len()) != *body.get_or_insert(start - (next - line.len())) {
            continue;
        }
        if text.starts_with('@') {
            let end = f.src.statement_end(start);
            decorated = action(modules, file, start, end).or(decorated);
            at = (end + 1).max(next);
            continue;
        }
        let action = decorated.take();
        let def = text.strip_prefix("async").map_or(text, str::trim_start).strip_prefix("def ");
        let Some(def) = def.map(str::trim_start) else { continue };
        let name = &def[..def.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(def.len())];
        let place = Some((file, start));
        match action {
            Some((methods, detail, path)) if !methods.is_empty() => {
                let path = path.unwrap_or_else(|| name.to_owned());
                out.set(Action { name: name.into(), methods, detail, path, at: place });
            }
            Some(_) => {}
            None => match standard(name, place) {
                Some(action) => out.set(action),
                None => out.actions.retain(|a| a.name != name),
            },
        }
    }
    // The order of the standard ones is always the same.
    let place = |a: &Action| STANDARD.iter().position(|(n, ..)| *n == a.name).unwrap_or(STANDARD.len());
    out.actions.sort_by_key(place);
    out
}

/// The routes of `receiver.urls` in a file under the path `prefix`; `None` when that is no router.
pub(in crate::ops::routes) fn routes(
    modules: &Modules,
    file: usize,
    receiver: &str,
    prefix: Option<&str>,
) -> Option<Vec<Endpoint>> {
    let (owner, name, open) = router(modules, file, receiver)?;
    let Some(prefix) = prefix else { return Some(Vec::new()) };
    let slash = {
        let f = &modules.files[owner];
        let args = f.call(open);
        let given = args.named("trailing_slash").or_else(|| args.positional(0));
        if given.is_some_and(|r| f.src.code[trim(f, r)] == *"False") { "" } else { "/" }
    };
    let mut out = Vec::new();
    for (user, f) in modules.files.iter().enumerate() {
        for (start, open) in f.calls("register") {
            let receiver = f.src.word(start, true).strip_suffix(".register").unwrap_or_default();
            if !router(modules, user, receiver).is_some_and(|(o, n, _)| (o, n.as_str()) == (owner, name.as_str())) {
                continue;
            }
            let args = f.call(open);
            let path = args.positional(0).or_else(|| args.named("prefix"));
            let view = args.positional(1).or_else(|| args.named("viewset"));
            let Some((path, view)) = path.zip(view) else { continue };
            let Some(path) = modules.string(user, path).and_then(|p| regex_path(&p)) else { continue };
            let (Some(of), class) = definition(modules, user, &f.src.code[trim(f, view)], 0) else { continue };
            let set = view_set(modules, of, &class, 0);
            let object = set.argument.or(set.lookup).unwrap_or_else(|| "pk".into());
            for action in set.actions.into_iter().filter(|_| set.is_view_set) {
                let object = if action.detail { format!("{{{object}}}") } else { String::new() };
                let Some(own) = regex_path(&action.path) else { continue };
                let parts = [path.trim_matches('/'), &object, own.trim_matches('/')];
                let part = parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("/");
                let part = if part.is_empty() { part } else { part + slash };
                let url = normalized(&format!("/{prefix}{part}"));
                let (at_file, at) = action.at.unwrap_or((user, start));
                let place = &modules.files[at_file];
                let module = &modules.files[of].module;
                let short: Vec<&str> = module.rsplit('.').take(2).collect();
                let short = short.into_iter().rev().collect::<Vec<_>>().join(".");
                let handler = format!("{class}.{}", action.name);
                let route = |method: &String| {
                    found(&place.src, place.path, "Django", method, url.clone(), &short, &handler, at)
                };
                out.extend(action.methods.iter().map(route));
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use crate::ops::routes::RouteSource;
    use std::path::Path;

    const URLS: &str = "from django.urls import include, path\nfrom rest_framework.routers import DefaultRouter, SimpleRouter\nfrom shop.views import *\n";

    /// `METHOD url module handler file:line` of each route.
    fn routes(files: &[(&str, &str)]) -> Vec<String> {
        let source =
            |(p, t): &(&str, &str)| RouteSource { path: Path::new("/p").join(p).into(), text: (*t).to_owned() };
        let found = crate::ops::routes::python::endpoints(&files.iter().map(source).collect::<Vec<_>>());
        let show = |e: super::Endpoint| {
            let file = e.path.0.strip_prefix("/p").unwrap().to_string_lossy().replace('\\', "/");
            format!("{} {} {} {} {file}:{}", e.method, e.url, e.controller, e.method_name, e.line + 1)
        };
        found.into_iter().map(show).collect()
    }

    /// The methods and URLs of `views` registered as `urls` says, `users` for the first.
    fn urls(urls: &str, views: &str) -> Vec<String> {
        let found = routes(&[("config/urls.py", &format!("{URLS}{urls}")), ("shop/views.py", views)]);
        found.iter().map(|r| r.split(' ').take(2).collect::<Vec<_>>().join(" ")).collect()
    }

    const VIEWS: &str = "from rest_framework import viewsets\n\nclass UserViewSet(viewsets.ModelViewSet):\n    def list(self, request): ...\n    def retrieve(self, request, pk=None): ...\n";
    const ALL: [&str; 6] = [
        "GET /users/",
        "POST /users/",
        "GET /users/{pk}/",
        "PUT /users/{pk}/",
        "PATCH /users/{pk}/",
        "DELETE /users/{pk}/",
    ];

    #[test]
    fn a_router_lists_the_actions_of_its_view_sets() {
        let conf = "from django.urls import include, path\nfrom .routers import api\nurlpatterns = [\n    path('health/', health),\n    path('v1/', include(api.urls)),\n]\n";
        let routers = "from rest_framework.routers import DefaultRouter\nfrom shop.views import UserViewSet as U\napi = DefaultRouter()\napi.register(r'users', U, basename='user')\n";
        let settings = ("config/settings.py", "ROOT_URLCONF = 'config.urls'\n");
        let files = [settings, ("config/urls.py", conf), ("config/routers.py", routers), ("shop/views.py", VIEWS)];
        assert_eq!(
            routes(&files),
            [
                "ANY /health/ config.urls health config/urls.py:4",
                "GET /v1/users/ shop.views UserViewSet.list shop/views.py:4",
                "POST /v1/users/ shop.views UserViewSet.create config/routers.py:4",
                "GET /v1/users/{pk}/ shop.views UserViewSet.retrieve shop/views.py:5",
                "PUT /v1/users/{pk}/ shop.views UserViewSet.update config/routers.py:4",
                "PATCH /v1/users/{pk}/ shop.views UserViewSet.partial_update config/routers.py:4",
                "DELETE /v1/users/{pk}/ shop.views UserViewSet.destroy config/routers.py:4",
            ]
        );
        // A router of another module, named with it.
        let conf = "from django.urls import include, path\nfrom . import routers\nurlpatterns = [path('v1/', include(routers.api.urls))]\n";
        assert_eq!(routes(&[settings, ("config/urls.py", conf), files[2], files[3]]).len(), 6);
    }

    #[test]
    fn a_router_is_taken_however_the_patterns_name_it() {
        let register = "router = SimpleRouter()\nrouter.register(r'users', UserViewSet)\n";
        for patterns in [
            "urlpatterns = router.urls\n",
            "urlpatterns = []\nurlpatterns += router.urls\n",
            "urlpatterns = [*router.urls]\n",
            "urlpatterns = [path('', include(router.urls))]\n",
            "urlpatterns = router.urls\nurlpatterns += router.urls\n",
        ] {
            assert_eq!(urls(&format!("{register}{patterns}"), VIEWS), ALL, "{patterns}");
        }
        assert!(urls(&format!("{register}other.register('x', UserViewSet)\nurlpatterns = []\n"), VIEWS).is_empty());
    }

    #[test]
    fn view_sets_say_what_they_handle_and_where() {
        let one = |views: &str| {
            let views = format!(
                "from rest_framework import mixins, viewsets\nfrom rest_framework.decorators import action, action as act\n{views}"
            );
            let conf = "router = DefaultRouter()\nrouter.register('u', V)\nurlpatterns = router.urls\n";
            urls(conf, &views).join(", ")
        };
        assert_eq!(one("class V(viewsets.ReadOnlyModelViewSet):\n    pass\n"), "GET /u/, GET /u/{pk}/");
        assert_eq!(
            one("class V(mixins.CreateModelMixin, mixins.ListModelMixin, viewsets.GenericViewSet):\n    pass\n"),
            "GET /u/, POST /u/"
        );
        assert_eq!(
            one("class V(viewsets.ViewSet):\n    def retrieve(self, r, pk): ...\n    def helper(self): ...\n"),
            "GET /u/{pk}/"
        );
        assert_eq!(
            one(
                "class B(viewsets.ReadOnlyModelViewSet):\n    lookup_field = 'slug'\nclass V(B):\n    lookup_url_kwarg: str = 'id'\n"
            ),
            "GET /u/, GET /u/{id}/"
        );
        assert_eq!(
            one(
                "class V(viewsets.GenericViewSet):\n    @action(\n        detail=True, methods=['post'],\n        url_path='set-password',\n    )\n    @other\n    def set_password(self, r): ...\n\n    @action(detail=False, methods=['get', 'put'])\n    async def search(self, r): ...\n\n    @act()\n    def ping(self, r): ...\n\n    @action(methods=METHODS)\n    def unknown(self, r): ...\n"
            ),
            "POST /u/{pk}/set-password/, GET /u/search/, PUT /u/search/, GET /u/ping/"
        );
        assert_eq!(one("class V(APIView):\n    def list(self, r): ...\n"), "");
        let bare = "router = SimpleRouter(trailing_slash=False)\nrouter.register('', UserViewSet)\nurlpatterns = [path('a/', include(router.urls))]\n";
        assert_eq!(urls(bare, VIEWS)[..3], ["GET /a/", "POST /a/", "GET /a/{pk}"]);
    }
}
