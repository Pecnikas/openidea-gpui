//! Django and Jinja2 templates in an editor: what completes, where names lead, what is marked and fixed.
#![cfg(unix)]

use crate::common;

use common::Rig;
use gpui_kit::component::input::EditorState;
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::edit::editor::DocView;

const FILES: &[(&str, &[u8])] = &[
    ("manage.py", b"import django\n"),
    ("config/settings.py", b"ROOT_URLCONF = 'config.urls'\nINSTALLED_APPS = ['shop']\n"),
    ("config/urls.py", b"from django.urls import path\nurlpatterns = [\n    path('cart/', cart, name='cart'),\n]\n"),
    ("shop/templates/shop/base.html", b"{% block body %}{% endblock %}\n"),
    ("shop/templatetags/__init__.py", b""),
    (
        "shop/templatetags/prices.py",
        b"from django import template\nregister = template.Library()\n@register.filter\ndef euros(v): ...\n",
    ),
];

/// The project above with a template whose caret is at `¦`.
fn open(cx: &mut TestAppContext, marked: &str) -> (Rig, Entity<DocView>, Entity<EditorState>) {
    open_file(cx, FILES, "shop/templates/shop/page.html", "django-html", marked)
}

fn open_file(
    cx: &mut TestAppContext,
    files: &[(&str, &[u8])],
    name: &str,
    language: &str,
    marked: &str,
) -> (Rig, Entity<DocView>, Entity<EditorState>) {
    let caret = marked.find('¦').expect("a caret");
    let text = marked.replacen('¦', "", 1);
    let mut files = files.to_vec();
    files.push((name, text.as_bytes()));
    let mut rig = common::rig_prepared(cx, &files, false, |project| {
        let python = project.join(".venv/bin/python");
        std::fs::create_dir_all(python.parent().unwrap()).unwrap();
        std::fs::create_dir_all(project.join(".venv/lib/python3.13/site-packages")).unwrap();
        std::fs::write(project.join(".venv/pyvenv.cfg"), "version = 3.13.0\n").unwrap();
        std::fs::write(&python, "#!/bin/sh\nexit 1\n").unwrap();
        common::make_executable(&python);
    });
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    rig.trust();
    let file = dunce::canonicalize(rig.project()).unwrap().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    assert_eq!(view.read_with(&rig.cx, |v, _| v.language.clone()), language);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(caret..caret, cx);
        s.focus(window, cx);
    });
    (rig, view, state)
}

fn problems(rig: &mut Rig, view: &Entity<DocView>, want: &[&str]) {
    let (ws, path) = (rig.ws.clone(), view.read_with(&rig.cx, |v, _| v.path.clone()));
    rig.until_clocked(&format!("{want:?}"), |cx| {
        let mut found: Vec<String> = ws.read_with(cx, |w, cx| {
            let all = w.intel().read(cx).diagnostics_for(&path);
            all.iter()
                .filter(|d| matches!(d.source.as_deref(), Some("Django" | "Jinja2")))
                .map(|d| d.message.clone())
                .collect()
        });
        found.sort();
        found == want
    });
}

fn titles(state: &Entity<EditorState>, cx: &gpui_kit::VisualTestContext) -> Vec<String> {
    state.read_with(cx, |s, _| s.code_action_menu_state().items.iter().map(|i| i.action.title.clone()).collect())
}

fn run(rig: &mut Rig, state: &Entity<EditorState>, title: &str) {
    rig.cx.simulate_keystrokes("alt-enter");
    rig.until_clocked(title, |cx| titles(state, cx).iter().any(|t| t == title));
    for _ in 0..titles(state, &rig.cx).iter().position(|t| t == title).unwrap() {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn names_of_the_project_complete_in_tags(cx: &mut TestAppContext) {
    let (mut rig, _, state) = open(cx, "<a href=\"{% url 'c¦' %}\">\n");
    assert_eq!(take(&mut rig, &state, "cart"), "<a href=\"{% url 'cart' %}\">\n");
}

fn text(state: &Entity<EditorState>, cx: &gpui_kit::VisualTestContext) -> String {
    state.read_with(cx, |s, _| s.text().to_string())
}

fn menu(state: &Entity<EditorState>, cx: &gpui_kit::VisualTestContext) -> Vec<String> {
    state.read_with(cx, |s, _| s.completion_menu_state().items.iter().map(|i| i.label.clone()).collect())
}

#[gpui_kit::test]
fn go_to_declaration_opens_the_template_a_tag_names(cx: &mut TestAppContext) {
    let (mut rig, _, _) = open(cx, "{% extends 'shop/ba¦se.html' %}\n");
    rig.cx.simulate_keystrokes(common::GO_TO_DECLARATION);
    let ws = rig.ws.clone();
    rig.until_clocked("the base template", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with("shop/base.html")))
    });
}

#[gpui_kit::test]
fn go_to_declaration_works_right_after_typing(cx: &mut TestAppContext) {
    let (mut rig, _, state) = open(cx, "{% extends 'shop/ba¦se.html' %}\n");
    // The host gets the text while the template is looked up.
    rig.cx.update(|window, cx| {
        state.update(cx, |s, cx| {
            let (end, caret) = (s.text().len(), s.cursor());
            s.edit_atomic(&[(end..end, "typed\n".to_owned())], &[(caret..caret, false)], window, cx)
        });
        window.dispatch_action(Box::new(gpui_kit::component::input::GoToDefinition), cx);
    });
    let ws = rig.ws.clone();
    rig.until_clocked("the base template", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with("shop/base.html")))
    });
}

#[gpui_kit::test]
fn unknown_references_are_marked_and_a_missing_template_is_created(cx: &mut TestAppContext) {
    let (mut rig, view, state) =
        open(cx, "{% include 'shop/ro¦w.html' %}{% url 'cart' %}{% url 'gone' %}{% if a==1 %}{% endif %}\n");
    problems(
        &mut rig,
        &view,
        &[
            "Template 'shop/row.html' not found",
            "URL name 'gone' not found",
            "Whitespace expected before and after comparison operator",
        ],
    );
    run(&mut rig, &state, "Create template 'shop/row.html'");
    let ws = rig.ws.clone();
    rig.until("the new template", |cx| {
        ws.read_with(cx, |w, cx| {
            w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with("templates/shop/row.html"))
        })
    });
    assert!(rig.project().join("templates/shop/row.html").is_file());
}

#[gpui_kit::test]
fn a_filter_of_a_library_not_loaded_is_marked_and_loaded(cx: &mut TestAppContext) {
    let (mut rig, view, state) = open(cx, "{% extends 'shop/base.html' %}\n{{ price|eu¦ros }}\n");
    problems(&mut rig, &view, &["Unresolved filter 'euros'"]);
    run(&mut rig, &state, "Load from 'prices'");
    assert_eq!(text(&state, &rig.cx), "{% extends 'shop/base.html' %}\n{% load prices %}\n{{ price|euros }}\n");
    problems(&mut rig, &view, &[]);
}

/// Completes at the caret, takes `label` and gives the text back. As with Go to Declaration, the request waits for the
/// host to have the text, on a timer.
fn take(rig: &mut Rig, state: &Entity<EditorState>, label: &str) -> String {
    rig.cx.simulate_keystrokes("ctrl-space");
    let before = text(state, &rig.cx);
    // The only one is taken at once.
    rig.until_clocked(label, |cx| menu(state, cx).iter().any(|l| l == label) || text(state, cx) != before);
    if text(state, &rig.cx) != before {
        return text(state, &rig.cx);
    }
    for _ in 0..menu(state, &rig.cx).iter().position(|l| l == label).unwrap() {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    text(state, &rig.cx)
}

#[gpui_kit::test]
fn a_constant_of_the_settings_completes_and_leads_to_them(cx: &mut TestAppContext) {
    let code = "from django.conf import settings\n\nx = settings.¦\n";
    let (mut rig, _, state) = open_file(cx, FILES, "shop/views.py", "python", code);
    assert!(take(&mut rig, &state, "ROOT_URLCONF").ends_with("x = settings.ROOT_URLCONF\n"));
    rig.cx.simulate_keystrokes(common::GO_TO_DECLARATION);
    let ws = rig.ws.clone();
    rig.until_clocked("the settings", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with("config/settings.py")))
    });
}

#[gpui_kit::test]
fn options_of_a_model_complete_in_its_meta(cx: &mut TestAppContext) {
    let code = "from django.db import models\n\n\nclass A(models.Model):\n    class Meta:\n        ver¦\n";
    let (mut rig, _, state) = open_file(cx, FILES, "shop/models.py", "python", code);
    assert!(take(&mut rig, &state, "verbose_name_plural").ends_with("        verbose_name_plural\n"));
}

#[gpui_kit::test]
fn enter_between_the_tags_of_a_block_opens_a_line(cx: &mut TestAppContext) {
    let (mut rig, _, state) = open(cx, "  {% if a %}¦{% endif %}\n");
    rig.cx.simulate_keystrokes("enter");
    rig.cx.simulate_input("x");
    assert_eq!(text(&state, &rig.cx), "  {% if a %}\n    x\n  {% endif %}\n");
}

#[gpui_kit::test]
fn selected_text_is_wrapped_for_translation(cx: &mut TestAppContext) {
    let (mut rig, _, state) = open(cx, "{% extends 'shop/base.html' %}\n<p>¦Hello</p>\n");
    state.update_in(&mut rig.cx, |s, _, cx| {
        let from = s.text().to_string().find("Hello").unwrap();
        s.set_selected_range(from..from + 5, cx);
    });
    run(&mut rig, &state, "Wrap with 'trans' tag");
    assert_eq!(
        text(&state, &rig.cx),
        "{% extends 'shop/base.html' %}\n{% load i18n %}\n<p>{% trans \"Hello\" %}</p>\n"
    );
}

const JINJA: &[(&str, &[u8])] = &[
    ("requirements.txt", b"flask\njinja2\n"),
    ("templates/ui.html.j2", b"{% macro badge(text) %}{{ text }}{% endmacro %}\n"),
];

#[gpui_kit::test]
fn a_macro_of_an_imported_jinja_template_completes_and_leads_to_it(cx: &mut TestAppContext) {
    let page = "{% import 'ui.html.j2' as ui %}\n{{ ui.¦ }}\n";
    let (mut rig, _, state) = open_file(cx, JINJA, "templates/page.html.j2", "jinja-html", page);
    assert_eq!(take(&mut rig, &state, "badge"), "{% import 'ui.html.j2' as ui %}\n{{ ui.badge() }}\n");
    state.update_in(&mut rig.cx, |s, _, cx| {
        let at = s.text().to_string().find("badge").unwrap();
        s.set_selected_range(at + 1..at + 1, cx);
    });
    rig.cx.simulate_keystrokes(common::GO_TO_DECLARATION);
    let ws = rig.ws.clone();
    rig.until_clocked("the macro", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with("ui.html.j2")))
    });
}

#[gpui_kit::test]
fn a_variable_of_a_jinja_template_completes(cx: &mut TestAppContext) {
    let page = "{% for product in products %}{{ pro¦ }}{% endfor %}\n";
    let (mut rig, _, state) = open_file(cx, JINJA, "templates/page.html.j2", "jinja-html", page);
    rig.cx.simulate_keystrokes("ctrl-space");
    let completed = "{% for product in products %}{{ product }}{% endfor %}\n";
    rig.until_clocked("the variable", |cx| {
        text(&state, cx) == completed || menu(&state, cx).contains(&"product".to_owned())
    });
    if text(&state, &rig.cx) != completed {
        rig.cx.simulate_keystrokes("enter");
        rig.cx.run_until_parked();
    }
    assert_eq!(text(&state, &rig.cx), completed);
}

#[gpui_kit::test]
fn a_missing_jinja_template_is_marked(cx: &mut TestAppContext) {
    let page = "{% include 'ui.html.j2' %}{% include 'go¦ne.html' %}\n";
    let (mut rig, view, _) = open_file(cx, JINJA, "templates/page.html.j2", "jinja-html", page);
    problems(&mut rig, &view, &["Template 'gone.html' not found"]);
}

#[gpui_kit::test]
fn a_flask_endpoint_completes_in_url_for_and_leads_to_its_view(cx: &mut TestAppContext) {
    let app = "from flask import Flask\nfrom .admin import bp\napp = Flask(__name__)\napp.register_blueprint(bp)\n";
    let admin = "from flask import Blueprint\nbp = Blueprint('admin', __name__)\n@bp.route('/')\ndef index(): ...\n";
    let files: &[(&str, &[u8])] = &[("shop/app.py", app.as_bytes()), ("shop/admin.py", admin.as_bytes())];
    let code = "from flask import url_for\n\nx = url_for('admin.in¦')\n";
    let (mut rig, _, state) = open_file(cx, files, "shop/views.py", "python", code);
    assert!(take(&mut rig, &state, "admin.index").ends_with("x = url_for('admin.index')\n"));
    rig.cx.simulate_keystrokes("left");
    rig.cx.simulate_keystrokes(common::GO_TO_DECLARATION);
    let ws = rig.ws.clone();
    rig.until_clocked("the view", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with("shop/admin.py")))
    });
}
