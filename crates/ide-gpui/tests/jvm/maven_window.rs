//! The Maven tool window over the POMs of a project, and the banner that offers to load a changed build file.

use crate::common;

use common::rig_with;
use gpui_kit::TestAppContext;
use ide_gpui::lang::jvm::build::loadchanges::LoadTool;
use ide_gpui::shell::workspace::ToolId;
use std::time::Duration;

const FILES: &[(&str, &[u8])] = &[
    (
        "pom.xml",
        b"<project><modelVersion>4.0.0</modelVersion><groupId>demo</groupId><artifactId>shop</artifactId>
<version>1</version><packaging>pom</packaging><modules><module>app</module></modules>
<profiles><profile><id>prod</id></profile></profiles></project>\n",
    ),
    (
        "app/pom.xml",
        b"<project><modelVersion>4.0.0</modelVersion>
<parent><groupId>demo</groupId><artifactId>shop</artifactId><version>1</version></parent>
<artifactId>app</artifactId>
<dependencies>
<dependency><groupId>junit</groupId><artifactId>junit</artifactId><version>4.13.2</version><scope>test</scope></dependency>
</dependencies></project>\n",
    ),
];

fn rig_maven(
    cx: &mut TestAppContext,
) -> (common::Rig, gpui_kit::Entity<ide_gpui::lang::jvm::build::maven::MavenPanel>) {
    let mut rig = rig_with(cx, FILES);
    rig.trust();
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Maven, cx)));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.maven().clone());
    rig.until("the POMs", |cx| panel.read_with(cx, |p, _| p.model().is_some_and(|m| m.projects.len() == 2)));
    (rig, panel)
}

fn key_of(
    rig: &common::Rig,
    panel: &gpui_kit::Entity<ide_gpui::lang::jvm::build::maven::MavenPanel>,
    label: &str,
    nth: usize,
) -> String {
    let rows = panel.read_with(&rig.cx, |p, cx| p.rows(cx));
    rows.into_iter().filter(|r| r.label == label).nth(nth).unwrap_or_else(|| panic!("no row {label}")).key
}

#[gpui_kit::test]
fn the_window_lists_the_modules_and_makes_runs_of_their_phases(cx: &mut TestAppContext) {
    let (mut rig, panel) = rig_maven(cx);
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.pinned(ToolId::Maven)), "a Maven project shows the button");
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.expand_all(cx)));
    let rows = panel.read_with(&rig.cx, |p, cx| p.visible_rows(cx));
    for row in ["Profiles", "  prod", "shop", "  app", "    Dependencies", "      junit:junit:4.13.2"] {
        assert!(rows.iter().any(|r| r == row), "{row:?} in {rows:#?}");
    }
    let test = key_of(&rig, &panel, "test", 1);
    let config = panel.read_with(&rig.cx, |p, cx| p.config(&test, cx)).unwrap();
    assert_eq!((config.kind.as_str(), config.args.as_slice()), ("maven", ["test".to_owned()].as_slice()));
    assert_eq!(config.cwd.unwrap().0, rig.project().join("app"));

    // Every phase, once Show Basic Phases Only is off; the choice is kept.
    assert!(!rows.iter().any(|r| r.trim() == "generate-sources"));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_basic_phases(false, cx)));
    let rows = panel.read_with(&rig.cx, |p, cx| p.visible_rows(cx));
    assert!(rows.iter().any(|r| r.trim() == "generate-sources"));
    let root = rig.project();
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.project_opened(root, cx)));
    assert!(!panel.read_with(&rig.cx, |p, _| p.options().basic_phases));
}

#[gpui_kit::test]
fn a_click_on_a_profile_reaches_the_next_run(cx: &mut TestAppContext) {
    let (mut rig, panel) = rig_maven(cx);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.expand_all(cx)));
    let test = key_of(&rig, &panel, "test", 0);
    let args = |rig: &common::Rig| panel.read_with(&rig.cx, |p, cx| p.config(&test, cx)).unwrap().args;
    assert_eq!(args(&rig), ["test"]);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.toggle_profile("prod", cx)));
    assert_eq!(args(&rig), ["test", "-Pprod"]);
}

#[gpui_kit::test]
fn jump_to_source_opens_the_declaration_of_a_dependency(cx: &mut TestAppContext) {
    let (mut rig, panel) = rig_maven(cx);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.expand_all(cx)));
    let dependency = key_of(&rig, &panel, "junit:junit:4.13.2", 0);
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.jump_to_dependency(&dependency, window, cx)));
    let pom = rig.project().join("app/pom.xml");
    let ws = rig.ws.clone();
    rig.until("the declaration", |cx| {
        ws.read_with(cx, |w, cx| {
            w.active_editor(cx).is_some_and(|v| {
                let v = v.read(cx);
                v.path == pom && v.state.read(cx).cursor_position().line == 4
            })
        })
    });
}

#[gpui_kit::test]
fn a_changed_pom_offers_to_load_the_changes(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_maven(cx);
    let pom = rig.project().join("pom.xml");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(pom.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == pom)));
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("load-changes-banner").is_none(), "nothing changed");

    let changes = rig.ws.read_with(&rig.cx, |w, _| w.load_changes().clone());
    let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = asked.clone();
    let _events = rig.cx.update(|_, cx| {
        cx.subscribe(&changes, move |_, e: &ide_gpui::lang::jvm::build::loadchanges::LoadRequested, _| {
            seen.borrow_mut().push(e.0)
        })
    });
    changes.update(&mut rig.cx, |c, cx| c.set(LoadTool::Maven, [(pom, None)].into(), cx));
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("load-changes-banner").is_some());
    let button = rig.cx.debug_bounds("load-changes").expect("Load Maven Changes").center();
    rig.cx.simulate_click(button, Default::default());
    rig.cx.run_until_parked();
    assert_eq!(*asked.borrow(), [LoadTool::Maven]);
}

/// A `<module>` can name a file.
#[gpui_kit::test]
fn a_pom_under_another_name_is_a_build_file_too(cx: &mut TestAppContext) {
    let tool = |artifact: &str| {
        format!(
            "<project><modelVersion>4.0.0</modelVersion><groupId>demo</groupId><artifactId>{artifact}</artifactId>\
             <version>1</version></project>\n"
        )
    };
    let top = String::from_utf8(FILES[0].1.to_vec()).unwrap();
    let top = top.replace("<module>app</module>", "<module>app</module><module>tool/build.xml</module>");
    let before = tool("before");
    let files = [("pom.xml", top.as_bytes()), FILES[1], ("tool/build.xml", before.as_bytes())];
    let mut rig = rig_with(cx, &files);
    rig.trust();
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.maven().clone());
    let listed = |cx: &gpui_kit::VisualTestContext, artifact: &str| {
        let of = |m: &ide_build::MavenModel| m.projects.iter().any(|p| p.artifact_id == artifact);
        panel.read_with(cx, |p, _| p.model().is_some_and(of))
    };
    rig.until("the module", |cx| listed(cx, "before"));
    let pom = rig.project().join("tool/build.xml");
    std::fs::write(&pom, tool("after")).unwrap();
    rig.until("the changed module", |cx| {
        cx.executor().advance_clock(Duration::from_millis(200));
        listed(cx, "after")
    });

    let changes = rig.ws.read_with(&rig.cx, |w, _| w.load_changes().clone());
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(pom.clone(), None, window, cx)));
    changes.update(&mut rig.cx, |c, cx| c.set(LoadTool::Maven, [(pom, None)].into(), cx));
    rig.until("the banner", |cx| cx.debug_bounds("load-changes-banner").is_some());
}

#[gpui_kit::test]
fn a_module_entry_leads_to_the_pom_of_the_module(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_maven(cx);
    let root = rig.project();
    let pom = root.join("pom.xml");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(pom.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    let open = |cx: &gpui_kit::VisualTestContext, path: &std::path::Path| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == path))
    };
    rig.until("the tab", |cx| open(cx, &pom));
    let editor = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap());
    let state = editor.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| {
        ide_gpui::shell::keymap::bind(cx);
        state.update(cx, |s, cx| {
            s.focus(window, cx);
            let at = s.text().to_string().find("app</module>").unwrap() + 1;
            let pos = ide_gpui::code::lsp::pos_at(s.text(), at);
            s.set_cursor_position(gpui_kit::component::input::Position::new(pos.line, pos.col), window, cx);
        })
    });
    rig.cx.dispatch_action(gpui_kit::component::input::GoToDefinition);
    rig.until("the module's POM", |cx| open(cx, &root.join("app/pom.xml")));
}

/// `cargo test -p ide-gpui --test jvm maven_window:: -- --ignored` (needs `mvn`, a JDK and Maven Central).
#[gpui_kit::test]
#[ignore = "runs a real Maven"]
fn a_reload_reads_the_build_and_an_edit_makes_it_stale(cx: &mut TestAppContext) {
    let (mut rig, panel) = rig_maven(cx);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.reload(cx)));
    rig.until("the reload", |cx| panel.read_with(cx, |p, _| !p.is_syncing()));
    panel.read_with(&rig.cx, |p, _| {
        assert_eq!(p.error(), None);
        assert!(p.model().unwrap().synced_at.is_some());
    });
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.expand_all(cx)));
    let changes = rig.ws.read_with(&rig.cx, |w, _| w.load_changes().clone());
    let pom = rig.project().join("app/pom.xml");
    assert!(changes.read_with(&rig.cx, |c, _| c.of(&pom)).is_none());
    let text = std::fs::read_to_string(&pom).unwrap().replace("4.13.2", "4.13.1");
    std::fs::write(&pom, text).unwrap();
    rig.until("the change", |cx| {
        cx.executor().advance_clock(Duration::from_millis(200));
        changes.read_with(cx, |c, _| c.of(&pom).is_some())
    });
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_reload_shows_what_maven_printed(cx: &mut TestAppContext) {
    let (mut rig, panel) = rig_maven(cx);
    let wrapper = rig.project().join("mvnw");
    let script = "#!/bin/sh\necho '[INFO] Scanning for projects...'\necho '[ERROR] no such parent'\nexit 1\n";
    std::fs::write(&wrapper, script).unwrap();
    ide_core::script::make_executable(&wrapper);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.reload(cx)));
    rig.until("the reload", |cx| panel.read_with(cx, |p, _| !p.is_syncing()));
    let output = panel.read_with(&rig.cx, |p, _| p.output().clone());
    rig.until("the output", |cx| output.read_with(cx, |o, _| o.lines().iter().any(|l| l == "[ERROR] no such parent")));
    assert!(output.read_with(&rig.cx, |o, _| o.lines()[0].contains("mvnw")), "the command line comes first");
    assert!(panel.read_with(&rig.cx, |p, _| p.error().is_some()));

    assert!(rig.cx.debug_bounds("sync-output").is_none());
    let button = rig.cx.debug_bounds("maven-output").expect("the button").center();
    rig.cx.simulate_click(button, Default::default());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("sync-output").is_some());
}

/// Maven only warns about a dependency whose POM it can't find: the reload worked, and the window names it.
#[cfg(unix)]
#[gpui_kit::test]
fn a_reload_names_a_dependency_without_a_pom(cx: &mut TestAppContext) {
    let (mut rig, panel) = rig_maven(cx);
    let folder = rig.project().join("repo/junit/junit/4.13.2");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("junit-4.13.2.pom.lastUpdated"), "").unwrap();
    std::fs::create_dir(rig.project().join(".mvn")).unwrap();
    let repo = format!("-Dmaven.repo.local={}", rig.project().join("repo").display());
    std::fs::write(rig.project().join(".mvn/maven.config"), repo).unwrap();
    let wrapper = rig.project().join("mvnw");
    let script = "#!/bin/sh
echo '[WARNING] The POM for junit:junit:jar:4.13.2 is missing, no dependency information available'
echo '[INFO] --- dependency:3.8.1:tree (default-cli) @ app ---'
echo '[INFO] demo:app:jar:1'
echo '[INFO] \\- junit:junit:jar:4.13.2:test'
";
    std::fs::write(&wrapper, script).unwrap();
    ide_core::script::make_executable(&wrapper);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.reload(cx)));
    rig.until("the reload", |cx| panel.read_with(cx, |p, _| !p.is_syncing()));
    panel.read_with(&rig.cx, |p, _| {
        assert_eq!(p.error(), None);
        assert_eq!(p.missing_poms(), ["Missing POM: junit:junit:4.13.2 (app)"]);
    });
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("maven-banner").is_some());
}

/// The wrapper and a dependency's sources come from the project's own Maven.
#[cfg(unix)]
#[gpui_kit::test]
fn the_wrapper_is_generated_and_sources_are_downloaded_with_the_projects_maven(cx: &mut TestAppContext) {
    let (mut rig, panel) = rig_maven(cx);
    let project = rig.project();
    let repo = project.join("repo");
    let attachment = repo.join("junit/junit/4.13.2/junit-4.13.2-sources.jar");
    std::fs::create_dir(project.join(".mvn")).unwrap();
    std::fs::write(project.join(".mvn/maven.config"), format!("-Dmaven.repo.local={}", repo.display())).unwrap();
    // As the wrapper goal and the download of the sources write them; the documentation is not published.
    let script = format!(
        "#!/bin/sh\ncase \"$*\" in\n*:wrapper*) echo generated > mvnw.cmd ;;\n*sources*) mkdir -p '{}'; echo jar > '{}' ;;\nesac\n",
        attachment.parent().unwrap().display(),
        attachment.display()
    );
    std::fs::write(project.join("mvnw"), script).unwrap();
    ide_core::script::make_executable(&project.join("mvnw"));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.reload(cx)));
    rig.until("the reload", |cx| panel.read_with(cx, |p, _| !p.is_syncing()));
    let ws = rig.ws.clone();
    let said = |cx: &gpui_kit::VisualTestContext, text: &str| {
        ws.read_with(cx, |w, cx| w.overlay().read(cx).log().iter().any(|e| e.text == text))
    };
    rig.cx.dispatch_action(ide_gpui::lang::jvm::build::maven::GenerateMavenWrapper);
    rig.until("the wrapper", |cx| said(cx, "Maven Wrapper generated"));
    assert_eq!(std::fs::read_to_string(project.join("mvnw.cmd")).unwrap(), "generated\n");
    rig.until("its reload", |cx| panel.read_with(cx, |p, _| !p.is_syncing()));

    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.expand_all(cx)));
    let rows = panel.read_with(&rig.cx, |p, cx| p.rows(cx));
    let key = rows.iter().find(|r| r.label.contains("junit:junit")).expect("the dependency").key.clone();
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.download_attachment(&key, "sources", cx)));
    rig.until("the sources", |cx| said(cx, "Downloaded the sources of junit:junit:4.13.2"));
    assert!(attachment.is_file());
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.download_attachment(&key, "javadoc", cx)));
    rig.until("the answer", |cx| said(cx, "No documentation is published for junit:junit:4.13.2"));
}

#[cfg(unix)]
#[gpui_kit::test]
fn the_effective_pom_of_the_last_reload_opens_and_follows_the_next_one(cx: &mut TestAppContext) {
    let (mut rig, panel) = rig_maven(cx);
    let wrapper = rig.project().join("mvnw");
    let module = |artifact: &str, version: &str| {
        format!(
            "<project><groupId>demo</groupId><artifactId>{artifact}</artifactId><version>{version}</version></project>"
        )
    };
    let maven_says = |version: &str| {
        let poms = format!("<projects>{}{}</projects>", module("shop", "1"), module("app", version));
        let script = format!(
            "#!/bin/sh\nfor a in \"$@\"; do case \"$a\" in *effective-pom-0.xml) printf '%s' '{poms}' > \"${{a#*=}}\";; esac; done\n"
        );
        std::fs::write(&wrapper, script).unwrap();
        ide_core::script::make_executable(&wrapper);
    };
    maven_says("1");
    let reload = |rig: &mut common::Rig| {
        rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.reload(cx)));
        rig.until("the reload", |cx| panel.read_with(cx, |p, _| !p.is_syncing()));
    };
    reload(&mut rig);
    let pom = rig.project().join("app/pom.xml");
    let app = panel.read_with(&rig.cx, |p, _| p.project_of(&pom));
    assert!(app.is_some());
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.show_effective_pom(app, window, cx)));
    let ws = rig.ws.clone();
    let shown = |cx: &gpui_kit::VisualTestContext| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).map(|v| (v.read(cx).tab_name(), v.read(cx).text(cx))))
    };
    let of = |version: &str| Some(("Effective POM (app/pom.xml)".to_owned(), module("app", version) + "\n"));
    rig.until("the effective POM", |cx| shown(cx) == of("1"));
    let path = rig.ws.read_with(&rig.cx, |w, cx| {
        let view = w.active_editor(cx).unwrap();
        ide_gpui::edit::paint::deco_ui::crumbs(view.read(cx), None, cx).into_iter().next().map(|c| c.label)
    });
    assert_eq!(path.as_deref(), Some("Effective POM (app/pom.xml)"), "not the code its path carries");
    let note = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap().read(cx).note());
    assert!(note.is_some_and(|n| n.contains("Maven") && !n.contains("Library source")), "{note:?}");
    maven_says("2");
    reload(&mut rig);
    rig.until("the new effective POM", |cx| shown(cx) == of("2"));
}

#[gpui_kit::test]
fn a_separate_pom_is_added_from_the_tree_and_unlinked_again(cx: &mut TestAppContext) {
    let tool: &[u8] = b"<project><modelVersion>4.0.0</modelVersion><groupId>demo</groupId>
<artifactId>tool</artifactId><version>1</version></project>\n";
    let mut files = FILES.to_vec();
    files.push(("a/b/c/d/e/tool/pom.xml", tool));
    let mut rig = rig_with(cx, &files);
    rig.trust();
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.maven().clone());
    let count = |rig: &mut common::Rig, n: usize| {
        let panel = panel.clone();
        rig.until("the model", move |cx| panel.read_with(cx, |p, _| p.model().is_some_and(|m| m.projects.len() == n)));
    };
    count(&mut rig, 2);
    let root = dunce::canonicalize(rig.project()).unwrap();
    let (folder, pom) = (root.join("a/b/c/d/e/tool"), root.join("a/b/c/d/e/tool/pom.xml"));
    let addable = |rig: &common::Rig, path: &std::path::Path| panel.read_with(&rig.cx, |p, _| p.addable(path));
    assert_eq!(addable(&rig, &folder), Some(pom.clone()));
    assert_eq!(addable(&rig, &root.join("app")), None, "already a module");
    assert_eq!(addable(&rig, &root.join("a")), None, "no pom.xml in it");

    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    tree.update_in(&mut rig.cx, |t, window, cx| {
        t.select(folder.clone(), cx);
        t.run_command(ide_gpui::project::tree::cmd::ADD_MAVEN, window, cx);
    });
    count(&mut rig, 3);
    assert_eq!(addable(&rig, &folder), None);
    // Unlinking what was added only takes the link back; a module of the project's own build is remembered as unlinked.
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_linked(&pom, false, cx)));
    count(&mut rig, 2);
    let app = root.join("app/pom.xml");
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_linked(&app, false, cx)));
    count(&mut rig, 1);
    let settings = |rig: &common::Rig| {
        let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
        let maven = backend.host.project(&backend.window).unwrap().settings.effective().languages.java.maven;
        (maven.linked_projects, maven.unlinked_projects)
    };
    assert_eq!(settings(&rig), (vec![], vec!["app/pom.xml".to_owned()]));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_linked(&app, true, cx)));
    count(&mut rig, 2);
    assert_eq!(settings(&rig), (vec![], vec![]));

    // An alternate POM next to the pom.xml of the same folder.
    let dev = root.join("pom-dev.xml");
    std::fs::write(&dev, tool).unwrap();
    assert_eq!(addable(&rig, &dev), Some(dev.clone()));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_linked(&dev, true, cx)));
    count(&mut rig, 3);
    let shown = panel.read_with(&rig.cx, |p, cx| p.visible_rows(cx));
    assert!(shown.iter().any(|r| r == "pom-dev.xml (tool)"), "{shown:#?}");
}

#[gpui_kit::test]
fn trusting_in_the_first_open_question_fills_the_window(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, FILES);
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.maven().clone());
    rig.until("the refusal", |cx| panel.read_with(cx, |p, _| p.error().is_some()));
    let root = rig.ws.read_with(&rig.cx, |w, _| w.project().unwrap().root.clone());
    let trust = ide_gpui::shell::entry::trust::Decision::TrustProject;
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.decide_trust(root, trust, cx)));
    rig.until("the POMs", |cx| {
        panel.read_with(cx, |p, _| p.error().is_none() && p.model().is_some_and(|m| m.projects.len() == 2))
    });
}
