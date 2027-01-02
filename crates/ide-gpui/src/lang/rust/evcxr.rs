//! The Rust console (View › Rust Console): `evcxr` in a Run tab on a terminal, in the Cargo workspace of the open file,
//! built on the IRB console's code, with the project's Rust toolchain first on its `PATH`. Restart is View › Restart
//! Rust Console, the first Stop kills it, and a closed project ends the process. Execute Selection in Rust Console
//! sends the selection, or the caret's line, as one bracketed paste from a Rust editor, starting the console first.
use crate::lang::ruby::irb;
use crate::shell::workspace::Workspace;
use crate::ui::prompt::Level;
use gpui_kit::*;
use ide_core::IdeResult;
use ide_host::ops::rust_console;
pub use ide_host::ops::rust_console::{CONFIG_ID, MISSING, NO_CARGO, cargo_root, console_config, find, with_toolchain};
use ide_run::RunConfig;

actions!(evcxr, [RunRustConsole, RestartRustConsole, ExecuteSelectionInRustConsole]);

pub const NO_PASTE: &str =
    "Execute Selection in Rust Console is not available on Windows: evcxr does not take pasted code there.";

/// `code` as one bracketed paste and its Enter: a line editor takes a multi-line snippet whole, and its keys (a tab)
/// stay text.
pub fn bracketed(code: &str) -> String {
    let text = code.trim_end().replace("\x1b[201~", "").replace("\r\n", "\n").replace('\n', "\r");
    format!("\x1b[200~{text}\x1b[201~\r")
}

/// Runs `then` with the console's configuration for the workspace of the active file, which the project's machine makes;
/// what is missing there is told.
fn prepared(
    ws: &mut Workspace,
    cx: &mut Context<Workspace>,
    then: impl FnOnce(&mut Workspace, RunConfig, &mut Context<Workspace>) + 'static,
) {
    let file = ws.active_editor(cx).map(|v| v.read(cx).path.clone());
    let run = move |ws: &mut Workspace, config: IdeResult<RunConfig>, cx: &mut Context<Workspace>| match config {
        Ok(config) => then(ws, config, cx),
        Err(e) => ws.notify(Level::Error, e.message, cx),
    };
    if !ws.backend().is_remote() {
        // At once: the launch takes its place before whatever the user does next.
        let config = rust_console::config_here(&ws.backend().host, &ws.backend().window, file.as_deref());
        return run(ws, config, cx);
    }
    let task =
        ws.backend().call(cx, move |host, w| async move { rust_console::rust_console_config(&host, &w, file).await });
    cx.spawn(async move |this, cx| {
        let config = task.await;
        this.update(cx, |ws, cx| run(ws, config, cx)).ok();
    })
    .detach();
}

/// Shows the running console, or starts one.
pub fn open(ws: &mut Workspace, cx: &mut Context<Workspace>) {
    prepared(ws, cx, irb::show_or_start);
}

/// Starts the console again (no values), built anew from the settings.
pub fn restart(ws: &mut Workspace, cx: &mut Context<Workspace>) {
    prepared(ws, cx, |ws, config, cx| {
        let run = ws.run_bar().read(cx).run().clone();
        cx.defer(move |cx| run.update(cx, |r, cx| r.kill_and_restart(config, cx)));
    });
}

/// Execute Selection in Rust Console, from the active Rust editor.
pub fn execute_selection(ws: &mut Workspace, cx: &mut Context<Workspace>) {
    if cfg!(windows) {
        ws.notify(Level::Info, NO_PASTE, cx);
        return;
    }
    let Some(code) = irb::editor_code(ws, "rust", cx) else { return };
    prepared(ws, cx, move |ws, config, cx| irb::send(ws, config, bracketed(&code), true, cx));
}

#[cfg(test)]
mod tests {
    use super::bracketed;
    use core::prelude::v1::test;

    #[test]
    fn a_snippet_is_one_bracketed_paste_without_an_end_marker_of_its_own() {
        assert_eq!(bracketed("let v = xs\n\t.len();\n"), "\x1b[200~let v = xs\r\t.len();\x1b[201~\r");
        assert_eq!(bracketed("a\x1b[201~b\r\nc"), "\x1b[200~ab\rc\x1b[201~\r");
    }
}
