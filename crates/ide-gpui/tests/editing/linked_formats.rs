//! justfiles, GraphQL documents and requirements files in the editor: problems without a server, and the recipe at the
//! caret as what Run starts.

use crate::common;

use common::{Rig, rig_with};
use gpui_kit::TestAppContext;

fn open(rig: &mut Rig, name: &str) -> std::path::PathBuf {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    file
}

fn reports(rig: &mut Rig, name: &str, message: &str) {
    let file = open(rig, name);
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    rig.until(message, |cx| {
        intel.read_with(cx, |i, _| i.diagnostics_for(&file).iter().any(|d| d.message.contains(message)))
    });
}

#[gpui_kit::test]
fn files_are_checked_with_the_ones_they_belong_to(cx: &mut TestAppContext) {
    let mut rig = rig_with(
        cx,
        &[
            ("justfile", b"import 'more.just'\n\nall: lint tset\n    echo\n"),
            ("more.just", b"lint:\n"),
            ("schema.graphql", b"type Query {\n  film: String\n}\n"),
            ("q.graphql", b"{ fil }\n"),
            ("requirements.txt", b"flask=3\n"),
        ],
    );
    rig.trust();
    reports(&mut rig, "justfile", "unknown dependency `tset`");
    reports(&mut rig, "q.graphql", "Did you mean \"film\"?");
    reports(&mut rig, "requirements.txt", "write flask==3");
}

#[test]
fn a_recipe_has_a_run_icon() {
    use ide_gpui::exec::targets::{Kind, find, has_language, title};
    let found = find("ci/release.just", "x := 'y'\n\n# Tags it.\ntag version:\n    git tag {{ version }}\n");
    assert_eq!((found.len(), found[0].row, found[0].kind), (1, 3, Kind::Just));
    assert_eq!(title(&found[0]), "Run 'tag'");
    assert!(has_language(std::path::Path::new("justfile")));
}
