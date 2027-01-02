//! Files and pictures dropped on the composer or pasted into it.

use crate::ai::agent::AgentPanel;
use crate::project::tree::TreeDrag;
use crate::ui::theme;
use crate::vcs::git::commit::ChangesDrag;
use gpui_kit::*;

/// Takes files dragged from the project tree, the changes list and other applications.
pub(in crate::ai::agent) fn accept_files(composer: Div, cx: &mut Context<AgentPanel>) -> Div {
    composer
        .drag_over::<TreeDrag>(|d, _, _, cx| d.bg(theme::palette(cx).hover))
        .drag_over::<ChangesDrag>(|d, _, _, cx| d.bg(theme::palette(cx).hover))
        .drag_over::<ExternalPaths>(|d, _, _, cx| d.bg(theme::palette(cx).hover))
        .on_drop(cx.listener(|this, drag: &TreeDrag, window, cx| this.dropped(drag.paths.clone(), window, cx)))
        .on_drop(cx.listener(|this, drag: &ChangesDrag, window, cx| this.dropped(drag.paths.clone(), window, cx)))
        .on_drop(cx.listener(|this, drop: &ExternalPaths, window, cx| {
            cx.stop_propagation();
            this.attach_files_here(drop.paths().to_vec(), cx);
            this.composer.update(cx, |c, cx| c.focus(window, cx));
        }))
}

impl AgentPanel {
    /// Files of the project, dragged from another view of this window.
    fn dropped(&mut self, paths: Vec<std::path::PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.attach_paths(paths, cx);
        self.composer.update(cx, |c, cx| c.focus(window, cx));
    }

    /// Attaches copied files, or a copied picture that has no text with it; `false` leaves the paste to the composer.
    pub fn paste(&mut self, item: &ClipboardItem, cx: &mut Context<Self>) -> bool {
        let paths: Vec<_> = item
            .entries()
            .iter()
            .filter_map(|e| match e {
                ClipboardEntry::ExternalPaths(paths) => Some(paths.paths().to_vec()),
                _ => None,
            })
            .flatten()
            .collect();
        if !paths.is_empty() {
            self.attach_files_here(paths, cx);
            return true;
        }
        if item.text().is_some_and(|t| !t.trim().is_empty()) {
            return false;
        }
        let mut taken = false;
        for entry in item.entries() {
            if let ClipboardEntry::Image(image) = entry {
                self.attach_picture(image.format.mime_type().into(), image.bytes.clone(), None, cx);
                taken = true;
            }
        }
        taken
    }
}
