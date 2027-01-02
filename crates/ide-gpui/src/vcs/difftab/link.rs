//! What the code of a diff means. A language server reads the files on disk and nothing else, so a side of a diff that
//! is no document asks about the same line of the document: exact for the lines both have. A changed or removed line has
//! no such place: its names are looked up in the changed files of the diff and in the project index.

use super::side::Side;
use super::{ChainFile, DiffSide, DiffTab, Hunk};
use crate::code::lsp::{self, GotoImplementation, GotoSuperMethod, GotoTypeDeclaration, QuickDocumentation};
use crate::code::syntaxnav::INDEX_NOTE;
use crate::edit::editor::{DocView, EditorArea};
use crate::edit::paint::decor::MarkKind;
use crate::ui::prompt::Level;
use crate::ui::theme;
use gpui_kit::component::input::{
    DefinitionProvider, EditorState, HoverProvider, LineDecoration, LineDecorationProvider, RangeDecoration,
    RangeDecorationStyle, Rope, RopeExt as _,
};
use gpui_kit::*;
use ide_core::{Location, Pos};
use std::cell::RefCell;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// Files of a change read for the names they declare, and the largest one read.
const INDEXED_FILES: usize = 400;
const INDEXED_BYTES: usize = 512 * 1024;
/// As in the editor of a document.
const OCCURRENCES_AFTER: Duration = Duration::from_millis(100);

/// A name one of the changed files declares, in its newer version.
#[derive(Clone, Debug, PartialEq)]
pub struct Declared {
    pub name: String,
    /// The file's place in the chain of the diff.
    pub file: usize,
    pub at: Pos,
    definition: bool,
}

/// The revision, the number of files and the diff that names were read for, and the names.
pub(super) type Names = ((Option<String>, usize, u64), futures::future::Shared<Task<Arc<Vec<Declared>>>>);

/// Where Go to Declaration of a changed line leads.
#[derive(Clone, Debug, PartialEq)]
enum Target {
    Diff(usize, Pos),
    File(Location),
}

/// The document the sides of a diff ask, and how their lines lie in it.
#[derive(Default)]
pub(super) struct Link {
    /// A view of the document nobody sees: its caret goes where the question is.
    pub doc: Option<Entity<DocView>>,
    /// The differences between the old and the new side and the document's text (`new` of a hunk is the document).
    pub maps: [Vec<Hunk>; 2],
    /// The maps are for this text.
    pub edits: Option<u64>,
}

impl Link {
    /// The line of the document that is line `line` of a side; none for a changed one.
    pub fn to_live(&self, side: DiffSide, line: usize) -> Option<usize> {
        let mut shift = 0isize;
        for h in &self.maps[super::merged::index(side)] {
            if h.old.contains(&line) {
                return None;
            }
            if h.old.start > line {
                break;
            }
            shift += h.new.len() as isize - h.old.len() as isize;
        }
        usize::try_from(line as isize + shift).ok()
    }

    /// The line of a side that is line `line` of the document.
    pub fn of_live(&self, side: DiffSide, line: usize) -> Option<usize> {
        let mut shift = 0isize;
        for h in &self.maps[super::merged::index(side)] {
            if h.new.contains(&line) {
                return None;
            }
            if h.new.start > line {
                break;
            }
            shift += h.old.len() as isize - h.new.len() as isize;
        }
        usize::try_from(line as isize + shift).ok()
    }
}

pub(super) type Shared = Rc<RefCell<Link>>;
/// The version and the line of it that a row of the editor shows, and back.
pub(super) type Places = Rc<RefCell<super::side::Rows>>;

/// The place in the document of byte `offset` of a side's `text`; none when the line is not in the document.
fn live_place(
    link: &Shared,
    places: &Places,
    text: &Rope,
    offset: usize,
    cx: &App,
) -> Option<(Entity<DocView>, usize)> {
    let link = link.borrow();
    let doc = link.doc.clone()?;
    let at = text.offset_to_point(offset.min(text.len()));
    let (side, line) = places.borrow().place(at.row)?;
    let live = doc.read(cx).state.read(cx).text();
    let row = link.to_live(side, line).filter(|row| *row < live.lines_len())?;
    let line_of =
        |text: &Rope, row: usize| text.slice(text.line_start_offset(row)..text.line_end_offset(row)).to_string();
    // The document may be a keystroke ahead of the map.
    (line_of(live, row) == line_of(text, at.row)).then(|| (doc.clone(), live.line_start_offset(row) + at.column))
}

/// A range on one line of the document, moved to the row of `offset` in the side's text.
fn on_row(range: lsp_types::Range, text: &Rope, offset: usize) -> Option<lsp_types::Range> {
    let row = text.offset_to_position(offset).line;
    (range.start.line == range.end.line).then(|| {
        lsp_types::Range::new(
            lsp_types::Position::new(row, range.start.character),
            lsp_types::Position::new(row, range.end.character),
        )
    })
}

/// Hover, Quick Documentation and Go to Declaration of a side.
pub(super) struct Asker {
    pub link: Shared,
    pub places: Places,
    pub tab: WeakEntity<DiffTab>,
    /// The answer of the last Go to Declaration that came from no server.
    found: Rc<RefCell<Vec<Target>>>,
}

impl Asker {
    pub fn install(link: Shared, places: Places, tab: WeakEntity<DiffTab>, state: &Entity<EditorState>, cx: &mut App) {
        let found: Rc<RefCell<Vec<Target>>> = Rc::default();
        let asker = Rc::new(Self { link: link.clone(), places, tab: tab.clone(), found: found.clone() });
        state.update(cx, |state, _| {
            let lsp = state.lsp_mut();
            lsp.hover_provider = Some(asker.clone());
            lsp.definition_provider = Some(asker);
            lsp.show_document = Some(Rc::new(move |params, window, cx| {
                let targets = found.borrow().clone();
                if !targets.is_empty() {
                    let tab = tab.clone();
                    window.defer(cx, move |window, cx| {
                        tab.update(cx, |t, cx| t.go_to_declared(targets, window, cx)).ok();
                    });
                    return true;
                }
                let Some(doc) = link.borrow().doc.clone() else { return false };
                let show = doc.read(cx).state.read(cx).lsp().show_document.clone();
                show.is_some_and(|show| show(params, window, cx))
            }));
        });
    }
}

impl HoverProvider for Asker {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Option<lsp_types::Hover>>> {
        let Some((doc, at)) = live_place(&self.link, &self.places, text, offset, cx) else {
            return Task::ready(Ok(None));
        };
        let Some(provider) = doc.read(cx).provider() else { return Task::ready(Ok(None)) };
        let live = doc.read(cx).state.read(cx).text().clone();
        let answer = provider.hover(&live, at, window, cx);
        let text = text.clone();
        cx.spawn(async move |_| {
            let mut hover = answer.await?;
            if let Some(hover) = &mut hover {
                hover.range = hover.range.and_then(|r| on_row(r, &text, offset));
            }
            Ok(hover)
        })
    }
}

impl DefinitionProvider for Asker {
    fn definitions(
        &self,
        text: &Rope,
        offset: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::LocationLink>>> {
        self.found.borrow_mut().clear();
        if let Some((doc, at)) = live_place(&self.link, &self.places, text, offset, cx)
            && let Some(provider) = doc.read(cx).provider()
        {
            let live = doc.read(cx).state.read(cx).text().clone();
            let answer = provider.definitions(&live, at, window, cx);
            let text = text.clone();
            return cx.spawn(async move |_| {
                let mut links = answer.await?;
                for link in &mut links {
                    link.origin_selection_range = link.origin_selection_range.and_then(|r| on_row(r, &text, offset));
                }
                Ok(links)
            });
        }
        let name = text.word_at(offset);
        if !name.starts_with(|c: char| c.is_alphabetic() || c == '_') {
            return Task::ready(Ok(Vec::new()));
        }
        let Ok(names) = self.tab.update(cx, |t, cx| t.declared(name, cx)) else { return Task::ready(Ok(Vec::new())) };
        let (found, tab) = (self.found.clone(), self.tab.clone());
        let origin = text.word_range(offset).unwrap_or(offset..offset);
        let origin = lsp_types::Range::new(text.offset_to_position(origin.start), text.offset_to_position(origin.end));
        cx.spawn(async move |cx| {
            let targets = names.await;
            if targets.is_empty() {
                tab.update(cx, |t, cx| t.say("Cannot find a declaration: the line is not in the working tree", cx))
                    .ok();
                return Ok(Vec::new());
            }
            *found.borrow_mut() = targets;
            let start = lsp_types::Position::new(0, 0);
            let target = lsp_types::Range::new(start, start);
            // `show_document` goes by `found`; the address only says that there is an answer.
            Ok(vec![lsp_types::LocationLink {
                origin_selection_range: Some(origin),
                target_uri: "file:///diff".parse()?,
                target_range: target,
                target_selection_range: target,
            }])
        })
    }
}

/// The arrows to implementations and to what is overridden, on the lines that the document has too.
pub(super) struct Arrows {
    pub link: Shared,
    pub places: Places,
}

fn is_arrow(kind: &MarkKind) -> bool {
    matches!(kind, MarkKind::Implemented(_) | MarkKind::Overrides(_))
}

/// The document, its line, and the arrows there with their place among all icons of the line.
type OnLine = (Entity<DocView>, usize, Vec<(usize, MarkKind)>);

impl Arrows {
    /// The arrows of a row, with their place among all icons of the document's line.
    fn of(link: &Shared, places: &Places, row: usize, cx: &App) -> Option<OnLine> {
        let link = link.borrow();
        let doc = link.doc.clone()?;
        let (side, line) = places.borrow().place(row)?;
        let live = link.to_live(side, line)?;
        let (mut n, mut found) = (0, Vec::new());
        doc.read(cx).decor.marks.for_rows(live..live + 1, |m| {
            if is_arrow(&m.kind) {
                found.push((n, m.kind.clone()));
            }
            n += 1;
        });
        Some((doc, live, found))
    }

    /// The rows with an arrow and whether it leads to implementations.
    pub fn rows(link: &Shared, places: &Places, cx: &App) -> Vec<(usize, bool)> {
        let rows = places.borrow().len();
        (0..rows)
            .filter_map(|row| Some((row, Self::of(link, places, row, cx)?.2)))
            .flat_map(|(row, arrows)| {
                arrows.into_iter().map(move |(_, kind)| (row, matches!(kind, MarkKind::Implemented(_))))
            })
            .collect()
    }

    /// Follows the arrow in `slot` of a row, if there is one.
    pub fn click(link: &Shared, places: &Places, row: usize, slot: usize, cx: &mut App) -> bool {
        let Some((doc, live, arrows)) = Self::of(link, places, row, cx) else { return false };
        let Some((n, _)) = arrows.get(slot) else { return false };
        doc.update(cx, |doc, cx| crate::edit::paint::decor::icon_click(doc, live, *n, cx))
    }
}

impl LineDecorationProvider for Arrows {
    fn line_decorations(&self, rows: Range<usize>, cx: &App) -> Vec<LineDecoration> {
        let color = theme::palette(cx).fg_icon;
        let mut out = Vec::new();
        for row in rows {
            let Some((_, _, arrows)) = Self::of(&self.link, &self.places, row, cx) else { continue };
            for (slot, (_, kind)) in arrows.iter().enumerate() {
                let icon = match kind {
                    MarkKind::Implemented(_) => crate::ui::icons::GUTTER_IMPLEMENTED,
                    _ => crate::ui::icons::GUTTER_OVERRIDING,
                };
                out.push(LineDecoration::new(row).with_gutter_icon(icon, color).with_slot(slot));
            }
        }
        out
    }

    fn has_gutter_icons(&self) -> bool {
        true
    }

    fn gutter_icon_slots(&self) -> usize {
        2
    }
}

/// Marks the other places of the symbol at the caret of `side` that the document knows, on the lines the side shares
/// with it.
pub(super) fn occurrences(side: &mut Side, link: &Shared, cx: &mut Context<DiffTab>) {
    side.set_occurrences(Vec::new(), cx);
    let state = side.state.clone();
    let place = {
        let s = state.read(cx);
        let blank = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric() && c != '_');
        let at = s.cursor();
        let (before, after) = (s.text().chars_at(at).reversed().next(), s.text().chars_at(at).next());
        let named = s.selected_range().is_empty() && !(blank(before) && blank(after));
        named.then(|| live_place(link, &side.places, s.text(), at, cx)).flatten()
    };
    let Some((doc, at)) = place else { return side.set_asked(None) };
    let Some(provider) = doc.read(cx).provider() else { return side.set_asked(None) };
    let (link, places) = (link.clone(), side.places.clone());
    let caret = state.read(cx).selected_range();
    let task = cx.spawn(async move |this, cx| {
        cx.background_executor().timer(OCCURRENCES_AFTER).await;
        let ask = cx.update(|cx| {
            let text = doc.read(cx).state.read(cx).text().clone();
            let pos = lsp::pos_at(&text, at.min(text.len()));
            provider.ask(&lsp::Slot::default(), text.len(), cx, move |host, w, _, id| async move {
                ide_host::ops::lsp::lsp_document_highlights(&host, &w, id, pos).await
            })
        });
        let Ok(found) = ask.await else { return };
        this.update(cx, |this, cx| {
            let p = *theme::palette(cx);
            let s = state.read(cx);
            if s.selected_range() != caret {
                return;
            }
            let text = s.text().clone();
            let live = doc.read(cx).state.read(cx).text().clone();
            let (link, rows) = (link.borrow(), places.borrow());
            let marks = found
                .into_iter()
                .filter(|h| h.range.start.line == h.range.end.line)
                .filter_map(|h| {
                    let line = h.range.start.line as usize;
                    let row = [DiffSide::Modified, DiffSide::Original].into_iter().find_map(|side| {
                        let row = rows.row_of(side, link.of_live(side, line)?);
                        // A side with one version knows the lines of that one only.
                        rows.place(row).is_some_and(|(shown, _)| shown == side).then_some(row)
                    })?;
                    let (from, start) = (live.line_start_offset(line), text.line_start_offset(row));
                    let (a, b) = (lsp::offset_of(&live, h.range.start), lsp::offset_of(&live, h.range.end));
                    let range = start + a - from..start + b - from;
                    let write = h.kind == ide_lsp::types::HighlightKind::Write;
                    let color = if write { p.identifier_write } else { p.identifier_read };
                    (range.end <= text.len())
                        .then(|| RangeDecoration::new(range).with_style(RangeDecorationStyle::Fill).with_color(color))
                })
                .collect();
            drop((link, rows));
            if let Some(side) = this.side_of(&state) {
                side.set_occurrences(marks, cx);
            }
        })
        .ok();
    });
    side.set_asked(Some(task));
}

/// A question about the symbol at the caret.
#[derive(Clone, Copy)]
pub(super) enum Ask {
    Implementations,
    TypeDeclaration,
    Super,
    FindUsages,
    ShowUsages,
}

impl DiffTab {
    fn say(&self, text: &'static str, cx: &mut App) {
        if let Ok(overlay) = self.workspace.update(cx, |w, _| w.overlay().clone()) {
            overlay.update(cx, |o, cx| o.notify(Level::Info, text, cx));
        }
    }

    /// The file a document could be opened for: a path of the project, no name a plugin gave to a text.
    fn document_path(&self) -> Option<PathBuf> {
        (self.path.is_absolute() && self.images.is_none() && self.three.is_none()).then(|| self.path.clone())
    }

    /// Opens the document of the file out of sight, so that the sides that are no documents can ask it.
    pub(super) fn open_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.document_path().filter(|p| self.linked_for.as_ref() != Some(p)) else { return };
        self.linked_for = Some(path.clone());
        *self.link.borrow_mut() = Link::default();
        (self.link_claim, self.link_subs) = (None, Vec::new());
        let wanted = path.clone();
        let there = self.git.read(cx).backend().call(cx, move |host, _| async move {
            Ok(ide_host::ops::fs::fs_entry_kind(&host, wanted).await? == ide_vfs::EntryKind::File)
        });
        cx.spawn_in(window, async move |this, cx| {
            if !there.await.unwrap_or(false) {
                return;
            }
            this.update_in(cx, |this, window, cx| {
                if this.path != path {
                    return;
                }
                let Ok(editors) = this.workspace.update(cx, |w, cx| w.open_doc_behind(path, window, cx)) else {
                    return;
                };
                let sub =
                    cx.observe_in(&editors, window, |this, editors, window, cx| this.link_up(editors, window, cx));
                this.link_subs.push(sub);
                this.link_up(editors, window, cx);
            })
            .ok();
        })
        .detach();
    }

    fn link_up(&mut self, editors: Entity<EditorArea>, window: &mut Window, cx: &mut Context<Self>) {
        if self.link.borrow().doc.is_some() || self.linking {
            return;
        }
        let path = self.path.clone();
        let Some(tab) = editors.read(cx).tabs().iter().find(|t| t.read(cx).path == path).cloned() else { return };
        // The editor of the right side keeps the tab; for a question alone there is none.
        let quiet = !self.editable();
        let claim = self.link_claim.get_or_insert_with(|| {
            editors.update(cx, |a, cx| if quiet { a.claim_hidden(&tab, cx) } else { a.claim_doc(&tab) })
        });
        let claim = claim.clone();
        self.linking = true;
        let task = editors.update(cx, |a, cx| a.diff_sibling(tab.clone(), &claim, window, cx));
        cx.spawn_in(window, async move |this, cx| {
            let view = task.await;
            this.update_in(cx, |this, window, cx| {
                this.linking = false;
                let Some(view) = view else {
                    // The document moved on meanwhile: it says so when it settles.
                    let sub = cx
                        .observe_in(&tab, window, move |this, _, window, cx| this.link_up(editors.clone(), window, cx));
                    return this.link_subs.push(sub);
                };
                if view.read(cx).path != this.path {
                    return;
                }
                this.link_subs = vec![cx.observe(&view, |this, _, cx| this.map_link(cx))];
                this.link.borrow_mut().doc = Some(view);
                this.map_link(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Finds the lines that the sides share with the document, when either changed.
    pub(super) fn map_link(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let Some(doc) = self.link.borrow().doc.clone() else { return };
        let key = (doc.read(cx).edit_count(), self.version);
        if self.mapped == Some(key) {
            return;
        }
        let Some((old, new)) = self.sides.clone() else { return };
        self.mapped = Some(key);
        let live = doc.read(cx).text(cx);
        let work = cx.background_spawn(async move {
            let of = |text: &str| super::hunk_ranges(text, &live, super::Ignore::None);
            [of(&old), of(&new)]
        });
        self.mapping = Some(cx.spawn(async move |this, cx| {
            let maps = work.await;
            this.update(cx, |this, cx| {
                let mut link = this.link.borrow_mut();
                (link.maps, link.edits) = (maps, Some(key.0));
                cx.notify();
            })
            .ok();
        }));
    }

    /// Asks the document about the symbol at the caret of a side. Says so when the line is not in it.
    pub(super) fn ask(&mut self, ask: Ask, window: &mut Window, cx: &mut Context<Self>) {
        let Some(side) = self.focused_side(window, cx) else { return cx.propagate() };
        let place = {
            let state = side.state.read(cx);
            live_place(&self.link, &side.places, state.text(), state.cursor(), cx)
        };
        let Some((doc, at)) = place else {
            return self.say(
                match self.link.borrow().doc.is_some() {
                    true => "The line is not in the working tree: only Go to Declaration can look its names up",
                    false => "The file is not in the working tree: only Go to Declaration can look its names up",
                },
                cx,
            );
        };
        doc.update(cx, |doc, cx| {
            doc.state.update(cx, |s, cx| s.set_selected_range(at..at, cx));
            match ask {
                Ask::Implementations => {
                    doc.goto_kind(ide_lsp::types::GotoKind::Implementation, "Implementations", window, cx)
                }
                Ask::TypeDeclaration => {
                    doc.goto_kind(ide_lsp::types::GotoKind::TypeDefinition, "Type declarations", window, cx)
                }
                Ask::Super => doc.super_method(window, cx),
                Ask::FindUsages => doc.find_references(window, cx),
                Ask::ShowUsages => doc.show_usages_popup(window, cx),
            }
        });
    }

    /// The actions of the editor that a side answers through the document.
    pub(super) fn code_actions<E: InteractiveElement>(d: E, cx: &mut Context<Self>) -> E {
        d.on_action(cx.listener(|t, _: &GotoImplementation, w, cx| t.ask(Ask::Implementations, w, cx)))
            .on_action(cx.listener(|t, _: &GotoTypeDeclaration, w, cx| t.ask(Ask::TypeDeclaration, w, cx)))
            .on_action(cx.listener(|t, _: &GotoSuperMethod, w, cx| t.ask(Ask::Super, w, cx)))
            .on_action(cx.listener(|t, _: &lsp::FindReferences, w, cx| t.ask(Ask::FindUsages, w, cx)))
            .on_action(cx.listener(|t, _: &lsp::ShowUsages, w, cx| t.ask(Ask::ShowUsages, w, cx)))
            .on_action(cx.listener(|t, _: &QuickDocumentation, w, cx| {
                let Some(side) = t.focused_side(w, cx) else { return cx.propagate() };
                let state = side.state.clone();
                w.defer(cx, move |w, cx| state.update(cx, |s, cx| s.show_hover(w, cx)));
            }))
    }

    /// The declarations of `name` in the newer versions of the changed files, else in the project index.
    fn declared(&mut self, name: String, cx: &mut Context<Self>) -> Task<Vec<Target>> {
        let index = self.change_index(cx);
        let backend = self.git.read(cx).backend().clone();
        let (path, asked) = (self.path.clone(), name.clone());
        cx.spawn(async move |_, cx| {
            let mut own: Vec<Declared> = index.await.iter().filter(|d| d.name == name).cloned().collect();
            if own.iter().any(|d| d.definition) {
                own.retain(|d| d.definition);
            }
            if !own.is_empty() {
                return own.into_iter().map(|d| Target::Diff(d.file, d.at)).collect();
            }
            let found = cx.update(|cx| {
                backend.call(cx, move |host, w| async move {
                    Ok(crate::code::syntaxnav::named_like(&host, &w, &path, &asked).await)
                })
            });
            found.await.unwrap_or_default().into_iter().map(Target::File).collect()
        })
    }

    /// What the changed files of this diff declare, read once for the revision shown.
    fn change_index(&mut self, cx: &mut Context<Self>) -> futures::future::Shared<Task<Arc<Vec<Declared>>>> {
        use futures::FutureExt as _;
        let to = self.revs.as_ref().filter(|_| self.fixed.is_none()).map(|r| r.1.clone());
        let key = (to.clone(), self.chain.len(), if to.is_some() { 0 } else { self.version });
        if let Some((known, index)) = &self.names
            && *known == key
        {
            return index.clone();
        }
        let files: Vec<PathBuf> = self.chain.iter().take(INDEXED_FILES).map(|f: &ChainFile| f.path.clone()).collect();
        let shown = (self.at, self.path.clone(), self.sides.as_ref().map(|s| s.1.clone()).unwrap_or_default());
        let task = self.git.read(cx).backend().call(cx, move |host, w| async move {
            let (here, to) = (shown.0, to.filter(|to| to != super::WORKING_TREE));
            let mut texts = vec![shown];
            if let Some(rev) = to {
                for (i, path) in files.into_iter().enumerate().filter(|(i, _)| *i != here) {
                    let read = ide_host::ops::vcs::vcs_file_at(&host, &w, path.clone(), Some(rev.clone()));
                    if let Ok(Some(text)) = read.await {
                        texts.push((i, path, text));
                    }
                }
            }
            let (syntax, languages) = (host.syntax(), host.languages.clone());
            ide_host::ops::blocking(move || {
                let mut out = Vec::new();
                for (file, path, text) in texts.into_iter().filter(|t| t.2.len() <= INDEXED_BYTES) {
                    let language = languages.detect(&path, Some(&text));
                    let tags = syntax.tags(&language, &text).into_iter();
                    out.extend(tags.map(|t| Declared {
                        name: t.name,
                        file,
                        at: t.range.start,
                        definition: t.definition,
                    }));
                }
                Ok(out)
            })
            .await
        });
        let index = cx.background_spawn(async move { Arc::new(task.await.unwrap_or_default()) }).shared();
        self.names = Some((key, index.clone()));
        index
    }

    /// Opens what a changed line leads to: the diff of the file that declares it, or the file.
    fn go_to_declared(&mut self, targets: Vec<Target>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((file, at)) = targets.iter().find_map(|t| match t {
            Target::Diff(file, at) => Some((*file, *at)),
            Target::File(_) => None,
        }) {
            return self.reveal_declaration(file, at, window, cx);
        }
        let places: Vec<(String, PathBuf, Pos)> = targets
            .into_iter()
            .filter_map(|t| match t {
                Target::File(l) => {
                    let label = format!("{}:{}", l.path.display(), l.range.start.line + 1);
                    Some((label, l.path.to_path_buf(), l.range.start))
                }
                Target::Diff(..) => None,
            })
            .collect();
        let Ok(intel) = self.workspace.update(cx, |w, _| w.intel().clone()) else { return };
        intel.update(cx, |intel, cx| match places.as_slice() {
            [(_, path, at)] => intel.open(path.clone(), Some(*at), cx),
            _ => intel.pick(INDEX_NOTE, places, cx),
        });
        self.say(INDEX_NOTE, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_line_is_found_in_the_document_unless_it_changed() {
        let maps =
            [super::super::hunk_ranges("a\nb\nc\nd\n", "new\na\nB\nc\nd\n", super::super::Ignore::None), Vec::new()];
        let link = Link { maps, ..Link::default() };
        let old = DiffSide::Original;
        assert_eq!([0, 1, 2, 3].map(|l| link.to_live(old, l)), [Some(1), None, Some(3), Some(4)]);
        assert_eq!([0, 1, 2, 3, 4].map(|l| link.of_live(old, l)), [None, Some(0), None, Some(2), Some(3)]);
        assert_eq!(link.to_live(DiffSide::Modified, 2), Some(2), "the same text");
    }
}
