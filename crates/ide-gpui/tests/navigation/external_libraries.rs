//! SDKs and archives under External Libraries in the Project view.

use crate::common;

use common::{Rig, rig_java, rig_with};
use gpui_kit::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext};
use std::io::Write;
use std::path::Path;

fn jar(path: &Path, entry: &str, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    zip.start_file(entry, zip::write::SimpleFileOptions::default()).unwrap();
    zip.write_all(text.as_bytes()).unwrap();
    zip.finish().unwrap();
}

/// Presses the row at `index` `count` times.
fn press(rig: &mut Rig, index: usize, count: usize) {
    rig.cx.run_until_parked();
    let row: &'static str = Box::leak(format!("tree-row-{index}").into_boxed_str());
    let position = rig.cx.debug_bounds(row).unwrap_or_else(|| panic!("{row} is not shown")).center();
    for click_count in 1..=count {
        let (button, modifiers) = (MouseButton::Left, Modifiers::default());
        rig.cx.simulate_event(MouseDownEvent { position, modifiers, button, click_count, first_mouse: false });
        rig.cx.simulate_event(MouseUpEvent { position, modifiers, button, click_count });
    }
    rig.cx.run_until_parked();
}

fn names(rig: &Rig) -> Vec<String> {
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    tree.read_with(&rig.cx, |t, _| t.visible())
}

fn wait_for(rig: &mut Rig, name: &'static str) {
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    rig.until(name, |cx| tree.read_with(cx, |t, _| t.visible().iter().any(|n| n == name)));
}

/// Clicks the row `name`, the last one with that name, as a user opens it.
fn click(rig: &mut Rig, name: &'static str) {
    wait_for(rig, name);
    let at = names(rig).iter().rposition(|n| n == name).unwrap() + 1;
    press(rig, at, 1);
}

/// The rows below External Libraries, which follow the project's.
fn open_libraries(rig: &mut Rig) {
    let at = names(rig).len();
    press(rig, at, 1);
}

#[gpui_kit::test]
fn a_dependency_jar_opens_in_place_and_its_entries_are_read_only(cx: &mut TestAppContext) {
    let gradle = tempfile::tempdir().unwrap();
    let files = gradle.path().join("caches/modules-2/files-2.1/org.demo/lib/1.0/ab");
    jar(&files.join("lib-1.0.jar"), "notes.txt", "from the jar");
    let build = b"dependencies { implementation 'org.demo:lib:1.0' }\n";
    let mut rig = rig_with(cx, &[("build.gradle", build)]);
    let gradle_home = Some(gradle.path().to_path_buf());
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    tree.update(&mut rig.cx, |t, _| {
        t.set_caches(ide_gpui::project::modules::Caches { gradle_home, ..Default::default() })
    });
    wait_for(&mut rig, "build.gradle");
    open_libraries(&mut rig);
    rig.cx.run_until_parked();
    assert!(!names(&rig).iter().any(|n| n == "lib-1.0.jar"), "the build is not read before the project is trusted");
    rig.trust();
    click(&mut rig, "lib-1.0.jar");
    wait_for(&mut rig, "notes.txt");
    let at = names(&rig).iter().position(|n| n == "notes.txt").unwrap() + 1;
    press(&mut rig, at, 2);
    let ws = rig.ws.clone();
    rig.until("the entry", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    view.read_with(&rig.cx, |v, cx| assert_eq!((v.text(cx).as_str(), v.read_only), ("from the jar", true)));
}

#[gpui_kit::test]
fn a_trusted_project_lists_its_sdk_groups_with_their_folders(cx: &mut TestAppContext) {
    let classpath = br#"<classpath><classpathentry kind="lib" path="libs"/></classpath>"#;
    let mut rig = rig_with(cx, &[(".classpath", classpath), ("libs/inside.txt", b"")]);
    wait_for(&mut rig, "libs");
    let group: &'static str = {
        let name = rig.project().file_name().unwrap().to_string_lossy().into_owned();
        Box::leak(format!(".classpath ({name})").into_boxed_str())
    };
    open_libraries(&mut rig);
    rig.cx.run_until_parked();
    assert!(!names(&rig).iter().any(|n| n == group), "no tool runs in a project that is not trusted");
    rig.trust();
    click(&mut rig, group);
    click(&mut rig, "libs");
    wait_for(&mut rig, "inside.txt");
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    rig.cx.update(|window, cx| tree.update(cx, |t, cx| t.new_from_template(0, 0, window, cx)));
    rig.cx.run_until_parked();
    assert!(tree.read_with(&rig.cx, |t, _| t.inline_input()).is_none(), "nothing is created in a library");
}

/// Select Opened File finds the class of a jar under External Libraries, whether the tab is the entry
/// itself or the document jdtls opened it as.
#[gpui_kit::test]
fn select_opened_file_shows_a_library_class_in_its_jar(cx: &mut TestAppContext) {
    let gradle = tempfile::tempdir().unwrap();
    let files = gradle.path().join("caches/modules-2/files-2.1/org.demo/lib/1.0/ab");
    let archive = files.join("lib-1.0.jar");
    jar(&archive, "org/demo/Greeter.class", "class");
    let build = b"dependencies { implementation 'org.demo:lib:1.0' }\n";
    let mut rig = rig_with(cx, &[("build.gradle", build)]);
    let gradle_home = Some(gradle.path().to_path_buf());
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    tree.update(&mut rig.cx, |t, _| {
        t.set_caches(ide_gpui::project::modules::Caches { gradle_home, ..Default::default() })
    });
    rig.trust();
    wait_for(&mut rig, "build.gradle");
    rig.until("the library", |cx| tree.read_with(cx, |t, _| !t.library_archives().is_empty()));
    let entry = ide_vfs::archive_entry_path(&archive, "org/demo/Greeter.class");
    let uri = format!("jar:file://{}!/org/demo/Greeter.class", archive.display());
    for opened in [entry.clone(), uri.into()] {
        rig.cx.update(|window, cx| tree.update(cx, |t, cx| t.select_opened(&opened, window, cx)));
        rig.until("the class", |cx| tree.read_with(cx, |t, _| t.selected() == Some(&*entry)));
        assert!(names(&rig).iter().any(|n| n == "Greeter.class"));
        let project = rig.project();
        rig.cx.update(|window, cx| tree.update(cx, |t, cx| t.select_opened(&project.join("build.gradle"), window, cx)));
        rig.until("the build file", |cx| tree.read_with(cx, |t, _| t.selected() != Some(&*entry)));
    }
    // A class the jar does not have is not looked for in it, and nothing is reported.
    let missing = ide_vfs::archive_entry_path(&archive, "org/demo/Gone.class");
    rig.cx.update(|window, cx| tree.update(cx, |t, cx| t.select_opened(&missing, window, cx)));
    rig.cx.run_until_parked();
    assert_ne!(tree.read_with(&rig.cx, |t, _| t.selected().map(Path::to_path_buf)), Some(missing));
}

/// The build file names no version: the BOM sets it, and the Java server knows it after its import.
#[gpui_kit::test]
fn a_gradle_dependency_without_a_version_is_listed_once_the_java_server_imported_the_build(cx: &mut TestAppContext) {
    let gradle = tempfile::tempdir().unwrap();
    let cache = gradle.path().join("caches/modules-2/files-2.1/org.demo");
    let resolved = cache.join("managed/2.0/cd/managed-2.0.jar");
    jar(&resolved, "notes.txt", "");
    jar(&cache.join("lib/1.0/ab/lib-1.0.jar"), "notes.txt", "");
    let build = b"dependencies {\n  implementation 'org.demo:lib:1.0'\n  implementation 'org.demo:managed'\n}\n";
    let files: [(&str, &[u8]); 2] = [("build.gradle", build), ("A.java", b"class A {}")];
    let (mut rig, _) = rig_java(cx, &files, &format!("FAKE_LS_CLASSPATH = '{}'", resolved.display()));
    let gradle_home = Some(gradle.path().to_path_buf());
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    tree.update(&mut rig.cx, |t, _| {
        t.set_caches(ide_gpui::project::modules::Caches { gradle_home, ..Default::default() })
    });
    wait_for(&mut rig, "build.gradle");
    open_libraries(&mut rig);
    wait_for(&mut rig, "lib-1.0.jar");
    assert!(!names(&rig).iter().any(|n| n == "managed-2.0.jar"), "no server runs yet");
    let file = rig.project().join("A.java");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    wait_for(&mut rig, "managed-2.0.jar");
    assert_eq!(names(&rig).iter().filter(|n| *n == "lib-1.0.jar").count(), 1);
}

/// A package of a library, on an `import` line, is selected in its jar under External Libraries.
#[gpui_kit::test]
fn go_to_declaration_on_a_library_package_selects_it_under_external_libraries(cx: &mut TestAppContext) {
    let gradle = tempfile::tempdir().unwrap();
    let archive = gradle.path().join("caches/modules-2/files-2.1/org.demo/lib/1.0/ab/lib-1.0.jar");
    jar(&archive, "org/demo/kit/Greeter.class", "class");
    let build = b"dependencies { implementation 'org.demo:lib:1.0' }\n";
    let mut rig = rig_with(cx, &[("build.gradle", build), ("A.java", b"import org.demo.kit.Greeter;\n")]);
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let gradle_home = Some(gradle.path().to_path_buf());
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    tree.update(&mut rig.cx, |t, _| {
        t.set_caches(ide_gpui::project::modules::Caches { gradle_home, ..Default::default() })
    });
    rig.trust();
    rig.until("the library", |cx| tree.read_with(cx, |t, _| !t.library_archives().is_empty()));
    let file = rig.project().join("A.java");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let state =
        rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap().read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        let at = "import org.demo.k".len();
        s.set_selected_range(at..at, cx)
    });
    rig.cx.simulate_keystrokes("cmd-b");
    let package = ide_vfs::archive_entry_path(&archive, "org/demo/kit");
    rig.until_clocked("the package", |cx| tree.read_with(cx, |t, _| t.selected() == Some(&*package)));
}

/// The modules of JARs without a descriptor, which a Java server has no declaration for, and a package.
#[gpui_kit::test]
fn go_to_declaration_reads_the_names_of_a_module_descriptor(cx: &mut TestAppContext) {
    let gradle = tempfile::tempdir().unwrap();
    let cache = gradle.path().join("caches/modules-2/files-2.1/org.demo");
    let (kit, named) = (cache.join("demo-kit/1.0/ab/demo-kit-1.0.jar"), cache.join("other/1.0/ab/other-1.0.jar"));
    jar(&kit, "org/demo/kit/Greeter.class", "class");
    jar(&named, "META-INF/MANIFEST.MF", "Manifest-Version: 1.0\nAutomatic-Module-Name: org.demo.named\n");
    let build = b"dependencies {\n implementation 'org.demo:demo-kit:1.0'\n implementation 'org.demo:other:1.0'\n}\n";
    let info = "module app {\n  requires demo.kit;\n  requires org.demo.named;\n  uses\n    org.demo.kit.Greeter;\n}\n";
    let path = "src/main/java/module-info.java";
    let mut rig = rig_with(cx, &[("build.gradle", build), (path, info.as_bytes())]);
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let gradle_home = Some(gradle.path().to_path_buf());
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    tree.update(&mut rig.cx, |t, _| {
        t.set_caches(ide_gpui::project::modules::Caches { gradle_home, ..Default::default() })
    });
    rig.trust();
    rig.until("the libraries", |cx| tree.read_with(cx, |t, _| t.library_archives().len() == 2));
    let file = rig.project().join(path);
    let ws = rig.ws.clone();
    let mut go = |before: &str| {
        rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
        rig.until("the tab", |cx| {
            ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == file))
        });
        let view = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
        let state = view.read_with(&rig.cx, |v, _| v.state.clone());
        let at = info.find(before).unwrap() + before.len();
        state.update_in(&mut rig.cx, |s, window, cx| {
            s.focus(window, cx);
            s.set_selected_range(at..at, cx)
        });
        rig.cx.simulate_keystrokes("cmd-b");
        if before == "org.demo.na" {
            let manifest = ide_vfs::archive_entry_path(&named, "META-INF/MANIFEST.MF");
            rig.until_clocked("the manifest", |cx| {
                ws.read_with(cx, |w, cx| {
                    let view = w.active_editor(cx).filter(|v| v.read(cx).path == manifest);
                    view.is_some_and(|v| v.read(cx).state.read(cx).cursor_position().line == 1)
                })
            });
        } else {
            let node = match before {
                "requires demo.k" => kit.clone(),
                _ => ide_vfs::archive_entry_path(&kit, "org/demo/kit"),
            };
            rig.until_clocked(before, |cx| tree.read_with(cx, |t, _| t.selected() == Some(&*node)));
        }
    };
    go("requires demo.k");
    go("org.demo.na");
    go("    org.demo.k");
}

/// A library folder of an SDK is no archive, and its files must not be edited by mistake either.
#[gpui_kit::test]
fn a_file_of_an_sdk_folder_opens_read_only(cx: &mut TestAppContext) {
    let sdk = tempfile::tempdir().unwrap();
    let file = sdk.path().join("inside.txt");
    std::fs::write(&file, "from the library").unwrap();
    let settings = format!("[[projectStructure.libraries]]\nname = \"sdk\"\nclasses = ['{}']\n", sdk.path().display());
    let mut rig = rig_with(cx, &[(".openidea/settings.toml", settings.as_bytes()), ("own.txt", b"")]);
    rig.trust();
    wait_for(&mut rig, "own.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the library's file to be read-only", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == file && v.read(cx).read_only))
    });
    let own = rig.project().join("own.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(own.clone(), None, window, cx)));
    rig.until("the project's file", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == own))
    });
    assert!(!rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap().read(cx).read_only));
}

/// A class of a library opens as the source the Java server keeps of it, which nobody edits.
#[gpui_kit::test]
fn a_library_class_opens_as_the_java_servers_source_of_it(cx: &mut TestAppContext) {
    let outside = tempfile::tempdir().unwrap();
    let archive = outside.path().join("lib-1.0.jar");
    jar(&archive, "org/demo/Greeter.class", "class");
    let kept = dunce::canonicalize(outside.path()).unwrap().join("cache").join("Greeter.java");
    std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
    std::fs::write(&kept, "class Greeter {}").unwrap();
    let env = format!("FAKE_LS_CLASS = '{}'", kept.display());
    let (mut rig, _) = rig_java(cx, &[("A.java", b"class A {}")], &env);
    let class = ide_vfs::archive_entry_path(&archive, "org/demo/Greeter.class");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(class, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the source", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == kept && v.read(cx).read_only))
    });
}

/// A project with an SDK folder that holds `inside.txt`, and `own.txt` beside a folder `into`.
fn rig_with_sdk(cx: &mut TestAppContext, sdk: &Path) -> Rig {
    std::fs::write(sdk.join("inside.txt"), "from the library").unwrap();
    let settings = format!("[[projectStructure.libraries]]\nname = \"sdk\"\nclasses = ['{}']\n", sdk.display());
    let files: &[(&str, &[u8])] =
        &[(".openidea/settings.toml", settings.as_bytes()), ("own.txt", b"own"), ("into/kept.txt", b"")];
    let mut rig = rig_with(cx, files);
    rig.trust();
    wait_for(&mut rig, "own.txt");
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    let sdk = sdk.to_path_buf();
    // The SDKs are asked for when the node opens.
    open_libraries(&mut rig);
    rig.until("the library", |cx| tree.read_with(cx, |t, _| t.in_library(&sdk)));
    rig.cx.run_until_parked();
    rig
}

fn said(rig: &Rig, text: &str) -> bool {
    rig.ws.read_with(&rig.cx, |w, cx| w.overlay().read(cx).log().iter().any(|e| e.text.contains(text)))
}

#[gpui_kit::test]
fn files_of_an_sdk_folder_are_not_renamed_cut_or_deleted(cx: &mut TestAppContext) {
    use ide_gpui::project::tree::cmd;
    let sdk = tempfile::tempdir().unwrap();
    let mut rig = rig_with_sdk(cx, sdk.path());
    let (inside, own, into) =
        (sdk.path().join("inside.txt"), rig.project().join("own.txt"), rig.project().join("into"));
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    let run = |rig: &mut Rig, path: &Path, command: usize| {
        let path = path.to_path_buf();
        rig.cx.update(|window, cx| {
            tree.update(cx, |t, cx| {
                t.select(path, cx);
                t.run_command(command, window, cx)
            })
        });
        rig.cx.run_until_parked();
    };
    let asking = |rig: &Rig| rig.ws.read_with(&rig.cx, |w, cx| w.overlay().read(cx).is_open());
    for command in [cmd::RENAME, cmd::DELETE, cmd::SAFE_DELETE, cmd::MOVE, cmd::NEW_FILE] {
        run(&mut rig, &inside, command);
        assert!(!asking(&rig), "command {command} asks nothing for a library's file");
    }
    assert!(tree.read_with(&rig.cx, |t, _| t.inline_input().is_none()), "no new file in the library");
    assert!(said(&rig, "read-only"));

    let offers_new = |rig: &mut Rig, path: &Path| {
        let path = path.to_path_buf();
        rig.cx.update(|_, cx| {
            tree.update(cx, |t, cx| t.select(path, cx));
            tree.read(cx).offers_new(cx)
        })
    };
    assert!(offers_new(&mut rig, &own) && !offers_new(&mut rig, &inside));

    // Cut takes nothing of a library, Copy does; and nothing is pasted into one.
    run(&mut rig, &inside, cmd::CUT);
    run(&mut rig, &into, cmd::PASTE);
    assert!(inside.exists() && !into.join("inside.txt").exists());
    run(&mut rig, &own, cmd::COPY);
    run(&mut rig, &inside, cmd::PASTE);
    assert!(!sdk.path().join("own.txt").exists());
    run(&mut rig, &inside, cmd::COPY);
    run(&mut rig, &into, cmd::PASTE);
    let copy = into.join("inside.txt");
    rig.until("the copy in the project", |_| copy.exists());
    assert_eq!(std::fs::read_to_string(&inside).unwrap(), "from the library");
    run(&mut rig, &inside, cmd::COPY_TO);
    assert!(asking(&rig), "Copy offers a folder of the project");
}

#[gpui_kit::test]
fn the_host_moves_and_deletes_no_files_of_libraries(cx: &mut TestAppContext) {
    let sdk = tempfile::tempdir().unwrap();
    let mut rig = rig_with_sdk(cx, sdk.path());
    let (inside, own) = (sdk.path().join("inside.txt"), rig.project().join("own.txt"));
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let locked = {
        let (project, inside) = (backend.host.project(&backend.window).unwrap(), inside.clone());
        move || project.documents.check_not_library(&inside).is_err()
    };
    rig.until("the libraries to be locked", |_| locked());
    let moves = [(inside.clone(), rig.project().join("inside.txt")), (own.clone(), sdk.path().join("own.txt"))];
    for (from, to) in moves {
        let list = vec![ide_core::FileMove { from: from.clone().into(), to: to.clone().into() }];
        let task = rig.cx.update(|_, cx| {
            backend.call(cx, move |host, w| async move {
                let edit = Default::default();
                ide_host::ops::refactor::refactor_move_files(&host, &w, list, edit, "Move".into()).await
            })
        });
        let failed = rig.cx.foreground_executor().block_test(task).unwrap_err();
        assert!(failed.message.contains("read-only"), "{failed:?}");
        assert!(from.exists() && !to.exists());
    }
}
