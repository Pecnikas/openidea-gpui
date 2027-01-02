//! JSON to Kotlin Data Class: the action starts from the selected JSON (never the clipboard), shows the classes with
//! editable names, and Insert adds the code and the imports it needs as one undo step.

use crate::common;

use common::rig_with;
use gpui_kit::{Action as _, ClipboardItem, Modifiers, TestAppContext};
use ide_gpui::lang::json::jsonstructs::JsonStructsDialog;
use ide_gpui::lang::jvm::kotlin::jsonkotlin::JsonToKotlinDataClass;

const JSON: &str = r#"{"user_id": 1, "profile": {"name": "Ann"}, "extra": null}"#;

#[gpui_kit::test]
fn the_selected_json_becomes_data_classes_and_one_undo_removes_them(cx: &mut TestAppContext) {
    let original = format!(
        "package com.example\n\nimport java.io.File\n\nval sample = \"\"\"{JSON}\"\"\"\n\nfun main() {{\n    println(sample)\n}}\n"
    );
    let mut rig = rig_with(cx, &[("Main.kt", original.as_bytes())]);
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let file = rig.project().join("Main.kt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let at = original.find(JSON).unwrap();
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(at..at + JSON.len(), cx)));
    rig.cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("never read".into())));

    rig.cx.update(|window, cx| window.dispatch_action(JsonToKotlinDataClass.boxed_clone(), cx));
    let open = |w: &ide_gpui::shell::workspace::Workspace| w.deploy_dialog::<JsonStructsDialog>();
    rig.until("the dialog", |cx| ws.read_with(cx, |w, _| open(w).is_some()));
    let dialog = rig.ws.read_with(&rig.cx, |w, _| open(w)).unwrap();
    rig.until("the preview", |cx| dialog.read_with(cx, |d, _| !d.code().is_empty()));
    assert!(dialog.read_with(&rig.cx, |d, _| d.ready()), "nothing has to be picked");
    let profile = dialog.read_with(&rig.cx, |d, cx| d.names(cx)).iter().position(|n| n == "Profile").unwrap();
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.rename(profile, "String", window, cx)));
    assert!(!dialog.read_with(&rig.cx, |d, _| d.ready()), "a name the code uses is refused");
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.rename(profile, "Person", window, cx)));
    let text = |rig: &common::Rig| view.read_with(&rig.cx, |v, cx| v.text(cx));
    assert_eq!(text(&rig), original, "nothing is written before Insert");

    rig.cx.run_until_parked();
    let insert = rig.cx.debug_bounds("json-structs-insert").unwrap().center();
    rig.cx.simulate_click(insert, Modifiers::none());
    rig.cx.run_until_parked();
    assert!(rig.ws.read_with(&rig.cx, |w, _| open(w)).is_none());
    let classes = "@Serializable\ndata class Root(\n    @SerialName(\"user_id\") val userId: Int,\n    val profile: Person,\n    val extra: JsonElement? = null,\n)\n\n@Serializable\ndata class Person(\n    val name: String,\n)\n";
    let imports = "import kotlinx.serialization.SerialName\nimport kotlinx.serialization.Serializable\nimport kotlinx.serialization.json.JsonElement\n";
    let expected = original
        .replace("import java.io.File\n", &format!("import java.io.File\n{imports}"))
        .replace("\nfun main", &format!("\n{classes}\nfun main"));
    assert_eq!(text(&rig), expected);
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.cx.run_until_parked();
    assert_eq!(text(&rig), original, "one undo removes the imports and the classes");
}
