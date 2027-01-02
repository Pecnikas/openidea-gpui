//! Context actions that change the text of their editor: an action carries its edits, which are made when it is chosen.

use gpui_kit::component::input::{CodeActionProvider, EditorState};
use gpui_kit::*;
use std::hash::{Hash as _, Hasher as _};
use std::ops::Range;

pub(crate) fn stamp(text: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// What an action carries to `perform_code_action`: its edits, for the text it was computed on.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct Carried {
    pub stamp: u64,
    pub edits: Vec<(usize, usize, String)>,
    pub select: (usize, usize),
    /// A second selection, typed over together with the first.
    #[serde(default)]
    pub also: Option<(usize, usize)>,
}

/// Makes the edits `action` carries, unless the text has changed since.
pub(crate) fn perform(state: Entity<EditorState>, action: lsp_types::CodeAction, window: &mut Window, cx: &mut App) {
    let Some(carried) = action.data.and_then(|d| serde_json::from_value::<Carried>(d).ok()) else { return };
    // The kit calls this inside the editor state's update: the edit is made once it returns.
    window.defer(cx, move |window, cx| {
        state.update(cx, |s, cx| {
            if stamp(&s.text().to_string()) != carried.stamp {
                return;
            }
            let edits: Vec<_> = carried.edits.into_iter().map(|(from, to, text)| (from..to, text)).collect();
            let after: Vec<_> =
                carried.also.into_iter().chain([carried.select]).map(|(from, to)| (from..to, false)).collect();
            s.edit_atomic(&edits, &after, window, cx);
        });
    });
}

/// A provider whose actions all carry their edits ([`Carried`]); [`CarriedEdits`] makes it one for the editor.
pub trait EditActions {
    fn id(&self) -> SharedString;

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>>;
}

/// The [`CodeActionProvider`] of an [`EditActions`].
pub struct CarriedEdits<T>(pub T);

impl<T: EditActions> CodeActionProvider for CarriedEdits<T> {
    fn id(&self) -> SharedString {
        self.0.id()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        self.0.code_actions(state, range, window, cx)
    }

    fn perform_code_action(
        &self,
        state: Entity<EditorState>,
        action: lsp_types::CodeAction,
        _: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        perform(state, action, window, cx);
        Task::ready(Ok(()))
    }
}
