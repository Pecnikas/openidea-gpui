//! `structure.json`: `[text, [[producer, from, to, message], …]]` in UTF-16 offsets, as the web version found them;
//! `{%- if a==b -%}` is read here too.

use super::*;

fn units(text: &str, bytes: usize) -> usize {
    text[..bytes].encode_utf16().count()
}

#[test]
fn structure_problems_are_those_of_the_web_version() {
    type Row = (String, Vec<(String, usize, usize, String)>);
    let rows: Vec<Row> = serde_json::from_str(include_str!("structure.json")).unwrap();
    assert!(rows.len() > 60);
    let mut wrong = Vec::new();
    for (text, expected) in &rows {
        let found = structure_problems(text).into_iter();
        let mut found: Vec<_> = found
            .map(|p| (p.producer.to_owned(), units(text, p.bytes.start), units(text, p.bytes.end), p.message))
            .collect();
        found.sort();
        if found != *expected {
            wrong.push(format!("{text}\n  expected {expected:?}\n  found    {found:?}"));
        }
    }
    assert!(wrong.is_empty(), "{} of {}:\n{}", wrong.len(), rows.len(), wrong.join("\n\n"));
}

type Found = (usize, usize, usize, usize);
type Mark = (String, usize, usize);
type UrlCase = (String, Vec<String>, Vec<String>, Vec<Mark>);

/// `references.json`: what the web version found, offsets in UTF-16. It reported no name outside a namespace while
/// any namespace was open; here only the open one is spared.
#[derive(serde::Deserialize)]
struct References {
    /// Text, caret, `[from, to, line, column]` of the name and its declaration.
    navigation: Vec<(String, usize, Option<Found>)>,
    partials: Vec<(String, Vec<Mark>)>,
    /// Text, known names, namespaces with unknown names, missing names.
    urls: Vec<UrlCase>,
    /// Source, tags, filters.
    libraries: Vec<(String, Vec<String>, Vec<String>)>,
}

fn references() -> References {
    serde_json::from_str(include_str!("references.json")).unwrap()
}

fn bytes(text: &str, units: usize) -> usize {
    let mut left = units;
    let at = text.char_indices().find(|(_, c)| {
        let here = left == 0;
        left = left.saturating_sub(c.len_utf16());
        here
    });
    at.map_or(text.len(), |(i, _)| i)
}

const PAGE: &str = "/p/shop/templates/shop/page.html";

fn missing(text: &str, project: &DjangoProject) -> Vec<(String, usize, usize)> {
    let name = |b: &std::ops::Range<usize>| (text[b.clone()].to_owned(), units(text, b.start), units(text, b.end));
    problems(text, PAGE.as_ref(), project, |_| true).iter().map(|p| name(&p.bytes)).collect()
}

fn named(names: &[(&str, &str)]) -> Vec<Named> {
    let place = |path: &str| Place { path: std::path::PathBuf::from(path).into(), line: 0, col: 0 };
    names.iter().map(|(name, path)| Named { name: (*name).into(), place: place(path) }).collect()
}

fn urls(names: &[String]) -> Vec<Url> {
    let place = Place { path: std::path::PathBuf::from("/p/urls.py").into(), line: 0, col: 0 };
    let url = |n: &String| Url { name: n.clone(), place: place.clone(), url: Some(format!("/{n}/")), arguments: None };
    names.iter().map(url).collect()
}

#[test]
fn template_names_lead_to_their_declarations() {
    let mut wrong = Vec::new();
    for (text, at, expected) in references().navigation {
        let found = declaration(&text, PAGE.as_ref(), bytes(&text, at), &DjangoProject::default(), &|_| None);
        let found = found.map(|(name, targets)| {
            let [Target::Here(to)] = &targets[..] else { panic!("{targets:?}") };
            let line = text[..to.start].rfind('\n').map_or(0, |n| n + 1);
            let place = (text[..to.start].matches('\n').count(), units(&text[line..], to.start - line));
            (units(&text, name.start), units(&text, name.end), place.0, place.1)
        });
        if found != expected {
            wrong.push(format!("{text} @{at}\n  expected {expected:?}\n  found    {found:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

#[test]
fn unknown_partials_and_url_names_are_found() {
    let references = references();
    for (text, expected) in references.partials {
        assert_eq!(missing(&text, &DjangoProject::default()), expected, "{text}");
    }
    let mut wrong = Vec::new();
    for (text, names, open, expected) in references.urls {
        let project = DjangoProject { urls: urls(&names), open_urls: open.into_iter().collect(), ..Default::default() };
        let found = missing(&text, &project);
        if found != expected {
            wrong.push(format!(
                "{text}\n{names:?} {:?}\n  expected {expected:?}\n  found    {found:?}",
                project.open_urls
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

#[test]
fn libraries_register_tags_and_filters() {
    for (text, tags, filters) in references().libraries {
        let mut library = Library::default();
        read_library(&text, &mut library);
        assert_eq!(library.tags.into_iter().collect::<Vec<_>>(), tags, "{text}");
        assert_eq!(library.filters.into_iter().collect::<Vec<_>>(), filters, "{text}");
    }
}

fn project() -> DjangoProject {
    DjangoProject {
        root: std::path::PathBuf::from("/p").into(),
        templates: named(&[
            ("base.html", "/p/templates/base.html"),
            ("shop/base.html", "/p/shop/templates/shop/base.html"),
            ("shop/base.html", "/p/other/templates/shop/base.html"),
        ]),
        other_templates: ["admin/base.html".to_owned()].into(),
        packages_known: true,
        libraries: vec![Library {
            name: "prices".into(),
            tags: ["price".to_owned()].into(),
            filters: ["euros".to_owned()].into(),
        }],
        urls: urls(&["home".to_owned(), "shop:item".to_owned()]),
        statics: named(&[
            ("shop/app.css", "/p/shop/static/shop/app.css"),
            ("shop/img/a.png", "/p/shop/static/shop/img/a.png"),
        ]),
        ..Default::default()
    }
}

/// The labels offered at `|` of `text`, and what is replaced.
fn offered(text: &str) -> (String, Vec<String>) {
    let at = text.find('¦').unwrap();
    let text = text.replacen('¦', "", 1);
    let read = |path: &std::path::Path| {
        path.ends_with("shop/templates/shop/base.html")
            .then(|| "{% extends 'base.html' %}{% block content %}{% endblock %}".to_owned())
            .or_else(|| Some("{% block title %}{% endblock %}{% block content %}{% endblock %}".to_owned()))
    };
    let Some(found) = complete(&text, PAGE.as_ref(), at, &project(), &read) else { return Default::default() };
    (text[found.from..at].to_owned(), found.options.into_iter().map(|o| o.label).collect())
}

#[test]
fn references_complete_from_the_project() {
    let labels = |text| offered(text).1;
    assert_eq!(offered("{% extends 'ba¦' %}"), ("ba".into(), vec!["base.html".into(), "shop/base.html".into()]));
    assert_eq!(offered("{% url \"shop:¦"), ("shop:".into(), vec!["home".into(), "shop:item".into()]));
    assert_eq!(labels("{% static 'shop/¦' %}"), ["shop/img/", "shop/app.css"]);
    assert_eq!(labels("{% static '¦' %}"), ["shop/"]);
    assert_eq!(labels("{% partialdef a-b %}{% endpartialdef %}{% partial a-¦ %}"), ["a-b"]);
    assert_eq!(labels("{% extends 'shop/base.html' %}{% block t¦ %}"), ["content", "title"]);
    assert_eq!(labels("{% extends 'shop/base.html' %}{% block content %}{% endblock %}{% block ¦ %}"), ["title"]);
    assert_eq!(labels("{% block a %}{% block b %}{% endblock ¦ %}"), ["b"]);
    assert_eq!(labels("{% for a, b in c %}{{ ¦ }}"), ["a", "b", "forloop"]);
    assert_eq!(labels("{% for a in c %}{{ forloop.¦ }}").len(), 7);
    assert_eq!(labels("{{ forloop.¦ }}"), Vec::<String>::new());
    assert!(labels("{% load ¦ %}").contains(&"prices".to_owned()));
    assert!(!labels("{% load prices ¦ %}").contains(&"prices".to_owned()));
}

#[test]
fn tags_and_filters_complete_once_loaded() {
    let has = |text, name: &str| offered(text).1.iter().any(|l| l == name);
    assert!(has("{% ¦ %}", "include") && !has("{% ¦ %}", "price"));
    assert!(has("{% load prices %}{% pr¦ %}", "price"));
    assert!(has("{% load price from prices %}{% ¦ %}", "price"));
    assert!(has("{{ a|¦ }}", "default") && !has("{{ a|¦ }}", "euros"));
    assert!(has("{% load prices %}{% if a|e¦ %}", "euros"));
    assert_eq!(offered("{% if a %}{% ¦").1[..3], ["endif", "elif", "else"]);
}

#[test]
fn what_is_not_there_is_reported() {
    let found = |text| missing(text, &project()).into_iter().map(|(name, ..)| name).collect::<Vec<_>>();
    assert_eq!(found("{% extends 'shop/base.html' %}{% include 'gone.html' %}"), ["gone.html"]);
    assert_eq!(
        found("{% extends 'admin/base.html' %}{% include name %}{% include '../x.html' %}"),
        Vec::<String>::new()
    );
    assert_eq!(found("{% load static %}{% static 'shop/b.css' %}{% static 'admin/b.css' %}"), ["shop/b.css"]);
    assert_eq!(found("{% price 1 %}{{ a|euros }}{% load prices %}{% price 1 %}{{ a|euros }}"), ["price", "euros"]);
    assert_eq!(found("{% unknown %}{{ a|unknown }}{% now 'Y' %}"), Vec::<String>::new());
    let loaded = DjangoProject { builtins: vec!["shop.templatetags.prices".into()], ..project() };
    assert_eq!(missing("{% price 1 %}", &loaded), []);
}

#[test]
fn a_load_goes_after_extends() {
    let after = |text: &str| {
        let (at, load) = load_edit(text, "i18n");
        format!("{}{load}{}", &text[..at], &text[at..])
    };
    assert_eq!(after("<p>"), "{% load i18n %}\n<p>");
    assert_eq!(after("{% extends 'a' %}\n<p>"), "{% extends 'a' %}\n{% load i18n %}\n<p>");
    assert_eq!(after("{% extends 'a' %}"), "{% extends 'a' %}\n{% load i18n %}");
}

#[test]
fn settings_tell_constants_builtins_and_static_folders() {
    let text = r#"
import os
DEBUG = True
if DEBUG:
    EXTRA: int = 1
def f():
    INNER = 1
TEMPLATES = [{"OPTIONS": {"builtins": ["shop.templatetags.prices"]}}]
STATICFILES_DIRS = [BASE_DIR / "assets", os.path.join(BASE_DIR, "a", "b"), unknown()]
STATIC_ROOT = str(BASE_DIR / "out")
"#;
    let settings = read_settings(text, "/p".as_ref());
    let names: Vec<_> = settings.constants.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["DEBUG", "EXTRA", "TEMPLATES", "STATICFILES_DIRS", "STATIC_ROOT"]);
    assert_eq!(settings.builtins, ["shop.templatetags.prices"]);
    assert_eq!(settings.static_dirs, ["/p/assets", "/p/a/b"].map(std::path::PathBuf::from));
    assert_eq!(settings.static_root, Some("/p/out".into()));
    assert_eq!(library_of("/p/shop/templatetags/prices.py".as_ref()).as_deref(), Some("prices"));
    assert_eq!(library_of("/p/shop/templatetags/__init__.py".as_ref()), None);
}

#[test]
fn settings_are_those_of_django() {
    let found = |marked: &str| {
        let at = marked.find('¦').unwrap();
        let text = marked.replacen('¦', "", 1);
        setting_at(&text, at).map(|word| text[word].to_owned())
    };
    assert_eq!(found("from django.conf import settings\nx = settings.DEB¦UG\n").as_deref(), Some("DEBUG"));
    assert_eq!(found("from django.conf import settings as conf\nconf.¦\n").as_deref(), Some(""));
    assert_eq!(found("import django.conf\nif django.conf.settings.D¦:\n    pass\n").as_deref(), Some("D"));
    assert_eq!(found("import django.conf as c\nc.settings.D¦").as_deref(), Some("D"));
    assert_eq!(found("from shop import settings\nsettings.D¦ # django\n"), None);
    assert_eq!(found("from django.conf import settings\n# settings.D¦\n"), None);
    assert_eq!(found("from django.conf import settings\nx = 'settings.D¦'\n"), None);
}

#[test]
fn options_are_offered_in_the_meta_of_a_model() {
    let found = |path: &str, marked: &str| {
        let at = marked.find('¦').unwrap();
        let text = marked.replacen('¦', "", 1);
        meta_options(&text, path.as_ref(), at).map(|(from, options)| (text[from..at].to_owned(), options.len()))
    };
    let model = "from django.db import models\n\nclass A(models.Model):\n    name = 1\n\n    class Meta:\n";
    assert_eq!(found("/p/a.py", &format!("{model}        ord¦\n")), Some(("ord".into(), 23)));
    assert_eq!(found("/p/a.py", &format!("{model}        abstract = True\n        ¦")), Some((String::new(), 22)));
    assert_eq!(found("/p/a.py", &format!("{model}        ordering = [\n            ¦\n        ]\n")), None);
    assert_eq!(found("/p/a.py", &format!("{model}        x = 1\n    na¦\n")), None);
    let derived = "class Base(Shared):\n    pass\nclass B(\n    Base,\n):\n    class Meta(Base.Meta):\n        ¦\n";
    assert!(found("/p/shop/models.py", derived).is_some() && found("/p/shop/forms.py", derived).is_none());
    let imported = "from shop.models import Base\nclass B(Base):\n    class Meta:\n        ¦\n";
    assert!(found("/p/shop/x.py", imported).is_some());
    let form = "from django import forms\nclass F(forms.ModelForm):\n    class Meta:\n        ¦\n";
    assert_eq!(found("/p/shop/models.py", form), None);
}

#[test]
fn enter_opens_a_line_between_the_tags_of_a_block() {
    let opens = |marked: &str| empty_block(&marked.replacen('¦', "", 1), marked.find('¦').unwrap());
    assert_eq!(opens("{% if x %}¦{% endif %}"), Some(0));
    assert_eq!(opens("<p>{% if x %} {# a #}¦ {% endif %}"), Some(3));
    assert_eq!(opens("{% card %}¦{% endcard %}"), Some(0));
    assert_eq!(opens("{% if a %}{% for x in y %}¦{% endfor %}{% endif %}"), Some(10));
    for plain in [
        "{% if a %}¦{% for x in y %}{% endfor %}{% endif %}",
        "{% if a %}¦{% else %}{% endif %}",
        "{% if a %}¦",
        "{% if a %}x¦{% endif %}",
        "{% if a %}\n¦{% endif %}",
        "{% verbatim %}{% if a %}¦{% endif %}{% endverbatim %}",
        "{% if ¦a %}{% endif %}",
    ] {
        assert_eq!(opens(plain), None, "{plain}");
    }
}

#[test]
fn selected_text_is_wrapped_for_translation() {
    let wrapped = |marked: &str| {
        let from = marked.find('¦').unwrap();
        let to = marked.rfind('¦').unwrap() - '¦'.len_utf8();
        let mut text = marked.replace('¦', "");
        for (at, new) in wrap_for_translation(&text, from..to)?.into_iter().rev() {
            text.replace_range(at, &new);
        }
        Some(text)
    };
    let is = |marked, expected: &str| assert_eq!(wrapped(marked).as_deref(), Some(expected));
    is("<p>¦Hello ¦</p>", "{% load i18n %}\n<p>{% trans \"Hello\" %} </p>");
    is("{% load i18n %}<p>¦'a b'¦</p>", "{% load i18n %}<p>{% trans 'a b' %}</p>");
    is("{% load i18n %}<p>¦say \"hi\"¦</p>", "{% load i18n %}<p>{% trans 'say \"hi\"' %}</p>");
    is(
        "{% extends 'a' %}\n<p>¦Hi {{ a }}¦</p>",
        "{% extends 'a' %}\n{% load i18n %}\n<p>{% blocktrans %}Hi {{ a }}{% endblocktrans %}</p>",
    );
    is("{% load i18n %}¦a \"b\" c'd¦", "{% load i18n %}{% blocktrans %}a \"b\" c'd{% endblocktrans %}");
    for none in [
        "<p ¦class¦='a'>",
        "<a href='{% url 'x' %}' ¦class¦='a'>",
        "¦{{ a }}¦",
        "{{ ¦a¦ }}",
        "a ¦b {% if c %}¦",
        "{% blocktrans %}¦a¦{% endblocktrans %}",
        "{# ¦a¦ #}",
        "¦ ¦",
    ] {
        assert_eq!(wrapped(none), None, "{none}");
    }
}

#[test]
fn arguments_of_a_url_are_those_its_pattern_takes() {
    let argument = |(name, pattern, optional): &(&str, &str, bool)| UrlArgument {
        name: (!name.is_empty()).then(|| (*name).to_owned()),
        pattern: (!pattern.is_empty()).then(|| (*pattern).to_owned()),
        optional: *optional,
    };
    let url = |name: &str, taken: &[(&str, &str, bool)], defaults: &[&str]| Url {
        arguments: Some(UrlArguments {
            taken: taken.iter().map(argument).collect(),
            defaults: defaults.iter().map(|d| (*d).to_owned()).collect(),
        }),
        ..urls(&[name.to_owned()]).remove(0)
    };
    let mut project = DjangoProject {
        urls: vec![
            url("article", &[("year", "[0-9]+", false), ("slug", "[-a-z]+", false)], &[]),
            url("custom", &[("value", "", false)], &[]),
            url("unnamed", &[("", r"\d+", false), ("", r"\w+", false)], &[]),
            url("default", &[("page", r"\d+", true)], &["page", "extra"]),
            url("shop:x", &[("pk", r"\d+", false)], &[]),
            url("same", &[("pk", r"\d+", false)], &[]),
            url("same", &[("pk", r"\d+", false)], &[]),
            url("other", &[("pk", r"\d+", false)], &[]),
            url("other", &[("slug", r"\d+", false)], &[]),
            urls(&["unknown".to_owned()]).remove(0),
        ],
        ..DjangoProject::default()
    };
    let found = |project: &DjangoProject, text: &str| {
        let found = problems(text, "/p/a.html".as_ref(), project, |p| p == "django-url-arguments");
        found.into_iter().map(|p| format!("{} @ {}", p.message, &text[p.bytes])).collect::<Vec<_>>()
    };
    for right in [
        "{% url 'article' 2024 'hello' as link %}",
        "{% url 'article' year=2024 slug='hello' %}",
        "{% url 'article' 2024 slug=post.slug|default:'a b' %}",
        "{% url 'article' year slug %}",
        "{% url 'custom' 1 %}",
        "{% url 'default' %}{% url 'default' extra=2 %}{% url 'default' 7 %}",
        "{% url 'shop:x' 1 %}{% url 'same' 1 %}{% url 'other' %}{% url 'unknown' 1 2 3 %}",
        "{% url 'article' year= %}{% url view 1 %}{% url 'article'|lower 1 %}{% url 'missing' 1 %}",
        "{% comment %}{% url 'article' %}{% endcomment %}{# {% url 'article' %} #}",
    ] {
        assert_eq!(found(&project, right), Vec::<String>::new(), "{right}");
    }
    let is = |text: &str, expected: &[&str]| assert_eq!(found(&project, text), expected, "{text}");
    is("{% url 'article' %}", &["The following arguments are missing: 'year', 'slug' @ {% url 'article' %}"]);
    is("{% url 'unnamed' 1 %}", &["The following arguments are missing: '#2' @ {% url 'unnamed' 1 %}"]);
    is("{% url 'article' 1 'a' 'b' as x %}", &["Unexpected argument 'b' @ 'b'"]);
    is("{% url 'shop:x' 1 page=2 %}", &["Unknown argument 'page' @ page=2"]);
    is(
        "{% url 'article' 'x' slug='A' %}",
        &[
            "Argument 'year' does not match the URL pattern @ 'x'",
            "Argument 'slug' does not match the URL pattern @ slug='A'",
        ],
    );
    let names = |marked: &str| {
        let at = marked.find('¦').unwrap();
        let text = marked.replacen('¦', "", 1);
        let found = complete(&text, "/p/a.html".as_ref(), at, &project, &|_| None);
        found.map(|c| c.options.into_iter().map(|o| o.label).collect::<Vec<_>>()).unwrap_or_default()
    };
    assert_eq!(names("{% url 'article' ¦ %}"), ["year=", "slug="]);
    assert_eq!(names("{% url 'article' year=1 s¦ %}"), ["slug="]);
    assert!(names("{% url 'article' as ¦ %}").is_empty());
    project.open_urls = ["shop".to_owned()].into();
    assert!(found(&project, "{% url 'shop:x' %}").is_empty());
    assert_eq!(found(&project, "{% url 'same' %}").len(), 1);
    project.open_urls = [String::new()].into();
    assert!(found(&project, "{% url 'same' %}").is_empty());
}

#[test]
fn endpoints_are_the_first_string_of_url_for() {
    let found = |marked: &str| {
        let at = marked.find('¦').unwrap();
        let text = marked.replacen('¦', "", 1);
        endpoint_at(&text, at).map(|word| text[word].to_owned())
    };
    assert_eq!(found("url_for('admin.in¦dex', id=1)").as_deref(), Some("admin.index"));
    assert_eq!(found("return flask.url_for(\n    \"¦\")").as_deref(), Some(""));
    assert_eq!(found("current_app.url_for(endpoint = 'a¦')").as_deref(), Some("a"));
    for none in
        ["url_for('a', '¦')", "my_url_for('¦')", "x.url_for('¦')", "a.flask.url_for('¦')", "f('¦')", "url_for(¦)"]
    {
        assert_eq!(found(none), None, "{none}");
    }
}
