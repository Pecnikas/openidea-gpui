//! The merge conflict resolver: the conflicted files, accepting a whole side, and the three pane view
//! (your version, the editable result, their version) as `MergeEditor.tsx`. Applying writes the result and
//! marks the file resolved.

pub(super) mod imports;
pub(super) mod scroll;
pub(super) mod words;

use super::{Git, RepoState};
use crate::edit::actions::{Out, Sel};
use crate::edit::indent::Indent;
use crate::edit::paint::decor::BraceMarks;
use crate::ui::ctxpop;
use crate::ui::prompt::{Choice, Level, Prompt};
use crate::ui::theme::{self, metrics};
use crate::vcs::difftab::{DiffTab, NextChange, PreviousChange};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{
    Editor, EditorState, GutterColumn, InputEditsEvent, RangeDecoration, RangeDecorationCollection,
    RangeDecorationStyle,
};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_host::ops::doc;
use ide_host::ops::lsp::lsp_format_text;
use ide_host::ops::vcs::commands as vcs;
use ide_vcs::{ChangeKind, ConflictSide, MergeVersions};
use scroll::Scrolls;
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

actions!(merge, [ApplyMerge]);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub from: usize,
    pub to: usize,
    pub ours: String,
    pub base: Option<String>,
    pub theirs: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    Ours,
    Theirs,
    Both,
    Base,
}

fn marker(line: &str, m: &str) -> bool {
    line.starts_with(m) && matches!(line.as_bytes().get(7), None | Some(b' ' | b'\r' | b'\n'))
}

/// The well-formed conflict blocks of `text` (`conflicts.ts` `parseConflicts`).
pub fn parse(text: &str) -> Vec<Block> {
    let mut lines: Vec<(usize, &str)> = Vec::new();
    let mut at = 0;
    for l in text.split_inclusive('\n') {
        lines.push((at, l));
        at += l.len();
    }
    let slice = |a: usize, b: usize| -> String {
        if a >= b { String::new() } else { lines[a..b].iter().map(|l| l.1).collect() }
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if !marker(lines[i].1, "<<<<<<<") {
            i += 1;
            continue;
        }
        let (mut base, mut sep, mut end) = (None, None, None);
        for (j, &(_, t)) in lines.iter().enumerate().skip(i + 1) {
            if marker(t, "<<<<<<<") {
                break;
            }
            if sep.is_none() && base.is_none() && marker(t, "|||||||") {
                base = Some(j);
            } else if sep.is_none() && marker(t, "=======") {
                sep = Some(j);
            } else if sep.is_some() && marker(t, ">>>>>>>") {
                end = Some(j);
                break;
            }
        }
        let (Some(sep), Some(end)) = (sep, end) else {
            i += 1;
            continue;
        };
        out.push(Block {
            from: lines[i].0,
            to: lines[end].0 + lines[end].1.len(),
            ours: slice(i + 1, base.unwrap_or(sep)),
            base: base.map(|b| slice(b + 1, sep)),
            theirs: slice(sep + 1, end),
        });
        i = end + 1;
    }
    out
}

/// What replaces `block`; the blocks come from `MergeVersions::merged`, whose sides are already the user's.
pub fn resolution(block: &Block, how: How) -> String {
    let (yours, theirs) = (&block.ours, &block.theirs);
    match how {
        How::Ours => yours.clone(),
        How::Theirs => theirs.clone(),
        How::Base => block.base.clone().unwrap_or_default(),
        How::Both if !yours.is_empty() && !yours.ends_with('\n') => format!("{yours}\n{theirs}"),
        How::Both => format!("{yours}{theirs}"),
    }
}

pub fn resolve_block(text: &str, block: &Block, how: How) -> String {
    format!("{}{}{}", &text[..block.from], resolution(block, how), &text[block.to..])
}

pub fn resolve_all(text: &str, blocks: &[Block], how: How) -> String {
    let mut out = String::new();
    let mut at = 0;
    for b in blocks {
        out.push_str(&text[at..b.from]);
        out.push_str(&resolution(b, how));
        at = b.to;
    }
    out + &text[at..]
}

/// Whether `line` holds what may be left of a conflict marker: indented, commented out, or joined with other text.
fn suspicious(line: &str) -> bool {
    let runs = |c: char| {
        let mut runs = Vec::new();
        let mut rest = line;
        while let Some(start) = rest.find(c) {
            let run = rest[start..].len() - rest[start..].trim_start_matches(c).len();
            runs.push(run);
            rest = &rest[start + run..];
        }
        runs
    };
    // A row of `=` is common in Markdown: only one of a marker's length, at an end of the line, counts.
    let edge = line.starts_with('=') || line.ends_with('=');
    ['<', '|', '>'].iter().any(|c| runs(*c).iter().any(|n| *n >= 7))
        || edge && [runs('=').first(), runs('=').last()].contains(&Some(&7))
}

/// What the versions of a file hold by themselves that looks like a conflict: a heading in Markdown, a test fixture.
#[derive(Default)]
struct Held {
    texts: Vec<String>,
    /// The suspicious lines, and how often one version has each.
    lines: HashMap<String, usize>,
}

impl Held {
    fn of(versions: &MergeVersions) -> Self {
        Self::by([&versions.base, &versions.ours, &versions.theirs].into_iter().flatten().map(String::as_str))
    }

    fn by<'a>(texts: impl Iterator<Item = &'a str>) -> Self {
        let mut held = Self::default();
        for text in texts {
            let mut own: HashMap<&str, usize> = HashMap::new();
            for line in text.lines().map(str::trim).filter(|l| suspicious(l)) {
                *own.entry(line).or_default() += 1;
            }
            for (line, n) in own {
                let most = held.lines.entry(line.to_owned()).or_default();
                *most = n.max(*most);
            }
            held.texts.push(text.replace("\r\n", "\n"));
        }
        held
    }

    /// The conflicts of `text`, without the blocks a version has as its own content.
    fn conflicts(&self, text: &str) -> Vec<Block> {
        let mut blocks = parse(text);
        blocks.retain(|b| {
            let block = text[b.from..b.to].replace("\r\n", "\n");
            !self.texts.iter().any(|t| t.contains(&block))
        });
        blocks
    }

    /// The lines of `text`, from 1, that look like conflict markers and are more than a version holds.
    fn leftovers(&self, text: &str) -> Vec<usize> {
        let mut found: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, line) in text.lines().map(str::trim).enumerate().filter(|(_, l)| suspicious(l)) {
            found.entry(line).or_default().push(i + 1);
        }
        found.retain(|line, at| at.len() > self.lines.get(*line).copied().unwrap_or(0));
        let mut lines: Vec<usize> = found.into_values().flatten().collect();
        lines.sort_unstable();
        lines
    }
}

/// `lines` for a message: the first few of them.
fn listed(lines: &[usize]) -> String {
    const SHOWN: usize = 5;
    let first: Vec<String> = lines.iter().take(SHOWN).map(usize::to_string).collect();
    format!("{}{}", first.join(", "), if lines.len() > SHOWN { ", \u{2026}" } else { "" })
}

/// What to put where in `from` to make it `to`: all between the text they start and end with.
fn difference<'a>(from: &str, to: &'a str) -> (Range<usize>, &'a str) {
    let same = |pairs: &mut dyn Iterator<Item = (char, char)>| -> usize {
        pairs.take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum()
    };
    let start = same(&mut from.chars().zip(to.chars()));
    let end = same(&mut from[start..].chars().rev().zip(to[start..].chars().rev()));
    (start..from.len() - end, &to[start..to.len() - end])
}

struct Loaded {
    path: PathBuf,
    versions: MergeVersions,
    held: Held,
    yours: Entity<EditorState>,
    result: Entity<EditorState>,
    theirs: Entity<EditorState>,
    scrolls: Scrolls,
    /// Whether the text holds a conflict of changes to different words; `None` until looked at after an edit.
    simple: Option<bool>,
    start: String,
    tint: RangeDecorationCollection,
    tinted: Vec<Range<usize>>,
    java: bool,
    indent: Indent,
    /// Of your version, the result and their version.
    braces: [BraceMarks; 3],
    _edits: Subscription,
    _carets: [Subscription; 3],
}

/// Two of the texts of a merge beside each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Comparison {
    YoursResult,
    ResultTheirs,
    YoursTheirs,
    BaseYours,
    BaseTheirs,
    BaseResult,
}

impl Comparison {
    const ALL: [(Self, &str); 6] = [
        (Self::YoursResult, "Your Version and Result"),
        (Self::ResultTheirs, "Result and Their Version"),
        (Self::YoursTheirs, "Your Version and Their Version"),
        (Self::BaseYours, "Base and Your Version"),
        (Self::BaseTheirs, "Base and Their Version"),
        (Self::BaseResult, "Base and Result"),
    ];

    fn label(self) -> &'static str {
        Self::ALL.iter().find(|(c, _)| *c == self).map_or("", |(_, label)| label)
    }

    fn needs_base(self) -> bool {
        matches!(self, Self::BaseYours | Self::BaseTheirs | Self::BaseResult)
    }
}

const RESOLVE_IMPORTS: &str = "merge-resolve-imports";

pub struct ConflictsDialog {
    git: Entity<Git>,
    open: bool,
    selected: Option<PathBuf>,
    loaded: Option<Loaded>,
    error: Option<String>,
    generation: u64,
    focus: FocusHandle,
    task: Option<Task<()>>,
    kept: HashMap<PathBuf, String>,
    /// Resolve Conflicts in Import Statements: conflicts of Java imports alone resolve when a file opens.
    resolve_imports: bool,
    /// What Reformat Code said last.
    notice: Option<String>,
    /// The name and command of the plugin that resolves the selected file, when Settings chooses one.
    plugin: Option<(String, crate::plugins::ui::RunCommand)>,
    /// Compare Contents: the diff in place of the three panes.
    comparing: Option<(Comparison, Entity<DiffTab>)>,
    compare_menu: Option<Point<Pixels>>,
    /// The file a plugin marked resolved; the dialog comes back for the rest once the status says so.
    resolved: Option<PathBuf>,
    /// What had the focus before the dialog; it gets it back.
    restore: Option<FocusHandle>,
}

/// The language of the file, which the kit takes from its extension.
fn language_of(path: &Path) -> String {
    path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default()
}

fn editor(
    text: &str,
    lang: &str,
    readonly: bool,
    window: &mut Window,
    cx: &mut Context<ConflictsDialog>,
) -> Entity<EditorState> {
    cx.new(|cx| {
        let mut state = EditorState::new(window, cx)
            .language(lang.to_owned())
            .line_number(true)
            .gutter_order([GutterColumn::LineNumbers])
            .searchable(false)
            .default_value(text.to_owned());
        if readonly {
            state.set_readonly(true, cx);
        }
        state
    })
}

impl ConflictsDialog {
    pub fn new(git: Entity<Git>, cx: &mut Context<Self>) -> Self {
        cx.observe(&git, |_, _, cx| cx.notify()).detach();
        let data = git.read(cx).backend().dirs.data.clone();
        let resolve_imports = crate::app::session::ui_load(&data, RESOLVE_IMPORTS).unwrap_or(false);
        Self {
            git,
            open: false,
            selected: None,
            loaded: None,
            error: None,
            generation: 0,
            focus: cx.focus_handle(),
            task: None,
            kept: HashMap::new(),
            resolve_imports,
            notice: None,
            plugin: None,
            comparing: None,
            compare_menu: None,
            resolved: None,
            restore: None,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn selected(&self) -> Option<&PathBuf> {
        self.selected.as_ref()
    }

    pub fn result(&self) -> Option<&Entity<EditorState>> {
        self.loaded.as_ref().map(|l| &l.result)
    }

    /// The ranges of the result that hold a conflict, tinted the way the web marks a conflict block.
    pub fn tinted(&self) -> &[Range<usize>] {
        self.loaded.as_ref().map_or(&[], |l| &l.tinted)
    }

    /// The first line on screen of your version, the result and their version.
    pub fn top_lines(&self, cx: &App) -> [usize; 3] {
        let line = |s: &Entity<EditorState>| {
            let s = s.read(cx);
            crate::vcs::difftab::panes::line_at(s, s.target_scroll_y_f64()).0
        };
        self.loaded.as_ref().map(|l| [&l.yours, &l.result, &l.theirs].map(line)).unwrap_or_default()
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn conflicted(git: &Git) -> Vec<(PathBuf, String)> {
        git.changes
            .iter()
            .filter(|c| c.staged == Some(ChangeKind::Conflicted) || c.unstaged == Some(ChangeKind::Conflicted))
            .map(|c| (c.path.0.clone(), c.rel_path.clone()))
            .collect()
    }

    pub fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_file(None, window, cx);
    }

    /// Opens the dialog on `file`, or on the first one when it has no conflict.
    pub fn show_file(&mut self, file: Option<&Path>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.open {
            self.restore = window.focused(cx);
        }
        self.open = true;
        self.error = None;
        window.focus(&self.focus, cx);
        let files: Vec<PathBuf> = Self::conflicted(self.git.read(cx)).into_iter().map(|f| f.0).collect();
        let at = files.iter().position(|f| Some(f.as_path()) == file).unwrap_or(0);
        match files.into_iter().nth(at) {
            Some(path) => self.select(path, window, cx),
            None => cx.notify(),
        }
    }

    /// Remembers an edited result until it is applied, so leaving the file or the window loses nothing.
    fn keep(&mut self, cx: &App) {
        if let Some(l) = &self.loaded {
            let text = l.result.read(cx).value().to_string();
            if text != l.start {
                self.kept.insert(l.path.clone(), text);
            }
        }
    }

    /// The file is about to be resolved on disk: its edited text must not come back for a later conflict.
    fn settle(&mut self, path: &PathBuf, text: &str) {
        self.kept.remove(path);
        if let Some(l) = self.loaded.as_mut().filter(|l| &l.path == path) {
            l.start = text.to_owned();
        }
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.keep(cx);
        self.open = false;
        self.loaded = None;
        (self.comparing, self.compare_menu) = (None, None);
        self.selected = None;
        self.generation += 1;
        cx.notify();
    }

    pub fn select(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.keep(cx);
        self.selected = Some(path.clone());
        self.loaded = None;
        (self.comparing, self.compare_menu) = (None, None);
        self.error = None;
        self.notice = None;
        self.generation += 1;
        self.plugin = crate::plugins::merge::editor_of(&path, self.git.read(cx).backend(), cx);
        if self.plugin.is_some() {
            self.task = None;
            return cx.notify();
        }
        let generation = self.generation;
        let task = self.git.read(cx).backend.call_trusted(cx, {
            let path = path.clone();
            move |host, w| async move {
                let versions = vcs::vcs_conflict_versions(&host, &w, path.clone()).await?;
                let own = match doc::doc_open(&host, &w, path).await {
                    Ok(info) => {
                        doc::doc_close(&host, &w, info.id).await.ok();
                        Some((info.text, info.language, info.editorconfig))
                    }
                    Err(_) => None,
                };
                Ok((versions, own))
            }
        });
        self.task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok((versions, own)) => {
                        let (own, language, editorconfig) = match own {
                            Some((text, language, editorconfig)) => (Some(text), Some(language), editorconfig),
                            None => (None, None, None),
                        };
                        let indent = {
                            let backend = this.git.read(cx).backend();
                            let settings = ide_host::ops::project::settings_get(&backend.host, &backend.window);
                            let language = language.as_ref().map_or("plaintext", |l| l.as_str());
                            let known = crate::edit::indent::convention(&backend.host, language);
                            crate::edit::indent::effective(&settings, language, known, editorconfig.as_ref(), None)
                        };
                        let java = path.extension().is_some_and(|e| e == "java");
                        let held = Held::of(&versions);
                        let own = own.filter(|t| versions.merged.is_some() && held.conflicts(t).is_empty());
                        let start = match (&this.kept.get(&path), own, &versions.merged) {
                            (Some(kept), ..) => (*kept).clone(),
                            (None, Some(own), _) => own,
                            (None, None, Some(m)) => m.clone(),
                            (None, None, None) => {
                                versions.ours.clone().or_else(|| versions.theirs.clone()).unwrap_or_default()
                            }
                        };
                        let start = match java && this.resolve_imports {
                            true => imports::resolve(&start).unwrap_or(start),
                            false => start,
                        };
                        let lang = language_of(&path);
                        let yours = editor(versions.ours.as_deref().unwrap_or(""), &lang, true, window, cx);
                        let theirs = editor(versions.theirs.as_deref().unwrap_or(""), &lang, true, window, cx);
                        let result = editor(&start, &lang, false, window, cx);
                        let tint = result.update(cx, |r, cx| r.create_range_decorations_collection(Vec::new(), cx));
                        let edits = cx.subscribe(&result, |this, _, _: &InputEditsEvent, cx| {
                            if let Some(l) = &mut this.loaded {
                                l.braces[1].reset();
                                l.scrolls.edited();
                                l.simple = None;
                            }
                            cx.notify();
                        });
                        let panes = [&yours, &result, &theirs];
                        let braces = panes.map(|s| s.update(cx, BraceMarks::new));
                        let carets = [0, 1, 2].map(|i| {
                            cx.observe(panes[i], move |this, state, cx| {
                                if let Some(l) = &mut this.loaded {
                                    l.braces[i].follow(&state, cx);
                                    let panes = [l.yours.clone(), l.result.clone(), l.theirs.clone()];
                                    l.scrolls.follow(i, &panes, cx);
                                }
                            })
                        });
                        this.loaded = Some(Loaded {
                            path,
                            versions,
                            held,
                            yours,
                            result,
                            theirs,
                            scrolls: Scrolls::default(),
                            simple: None,
                            start,
                            tint,
                            tinted: Vec::new(),
                            java,
                            indent,
                            braces,
                            _edits: edits,
                            _carets: carets,
                        });
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Has the chosen plugin resolve the selected file, in a view of its own.
    pub fn merge_in_plugin(&mut self, cx: &mut Context<Self>) {
        let Some((_, run)) = self.plugin.take() else { return };
        let workspace = self.git.read(cx).workspace.clone();
        self.close(cx);
        self.restore = None;
        cx.defer(move |cx| {
            workspace.update(cx, |w, cx| w.run_plugin(run, cx)).ok();
        });
    }

    /// A plugin's merge editor marked `path` resolved: as after Apply, the files that are left come up.
    pub fn resolved_by_plugin(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.kept.remove(&path);
        self.resolved = Some(path);
        self.git.update(cx, |g, cx| g.refresh(cx));
        cx.notify();
    }

    fn show_rest(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = &self.resolved else { return };
        let left = Self::conflicted(self.git.read(cx));
        if left.iter().any(|f| &f.0 == path) {
            return;
        }
        self.resolved = None;
        if !self.open && !left.is_empty() {
            self.show(window, cx);
        }
    }

    fn text(&self, cx: &App) -> String {
        self.loaded.as_ref().map_or_else(String::new, |l| l.result.read(cx).value().to_string())
    }

    fn blocks(&self, text: &str) -> Vec<Block> {
        self.loaded.as_ref().map_or_else(Vec::new, |l| l.held.conflicts(text))
    }

    /// The lines of the result, from 1, that look like conflict markers but are not part of a conflict listed.
    pub fn leftovers(&self, cx: &App) -> Vec<usize> {
        self.loaded.as_ref().map_or_else(Vec::new, |l| l.held.leftovers(&self.text(cx)))
    }

    /// Resolves one block (`Some`) or every block of the result the way `how` says.
    pub fn resolve(&mut self, block: Option<usize>, how: How, window: &mut Window, cx: &mut Context<Self>) {
        self.notice = None;
        let text = self.text(cx);
        let next = match block {
            Some(i) => match self.blocks(&text).get(i) {
                Some(b) => resolve_block(&text, b, how),
                None => return,
            },
            None => resolve_all(&text, &self.blocks(&text), how),
        };
        self.replace(&next, window, cx);
    }

    /// Makes the result `next` with one edit of what differs, which Undo takes back.
    fn replace(&mut self, next: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(result) = self.result().cloned() else { return };
        let text = self.text(cx);
        if text != next {
            let (range, insert) = difference(&text, next);
            let caret = Sel { anchor: range.start, head: range.start };
            let out = Out { edits: vec![(range, insert.to_owned())], sels: vec![caret] };
            result.update(cx, |r, cx| crate::edit::actions::apply(r, out, window, cx));
        }
        // Undo works right after a button of the toolbar.
        result.update(cx, |r, cx| r.focus(window, cx));
        cx.notify();
    }

    /// Resolve Simple Conflicts: those whose sides changed different words get both changes.
    pub fn resolve_simple(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.notice = None;
        let text = self.text(cx);
        if let Some(next) = words::resolve(&text, &self.blocks(&text)) {
            self.replace(&next, window, cx);
        }
    }

    /// The result as Git left it, with every conflict it had.
    pub fn revert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.notice = None;
        if let Some(merged) = self.loaded.as_ref().and_then(|l| l.versions.merged.clone()) {
            self.replace(&merged, window, cx);
        }
    }

    /// Goes to the next or the previous conflict from the caret of the result, round the ends.
    pub fn step(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(result) = self.result().cloned() else { return };
        let blocks = self.blocks(&self.text(cx));
        let at = result.read(cx).selected_range().start;
        let found = match forward {
            true => blocks.iter().find(|b| b.from > at).or(blocks.first()),
            false => blocks.iter().rev().find(|b| b.from < at).or(blocks.last()),
        };
        let Some(from) = found.map(|b| b.from) else { return };
        result.update(cx, |r, cx| {
            r.set_selected_range(from..from, cx);
            crate::edit::editor::reveal_caret(r, cx);
            r.focus(window, cx);
        });
        cx.notify();
    }

    /// Compare Contents: two of the texts as they are now, in place of the three panes.
    pub fn compare(&mut self, what: Comparison, cx: &mut Context<Self>) {
        let Some(l) = &self.loaded else { return };
        let base = l.versions.base.clone().unwrap_or_default();
        let yours = l.versions.ours.clone().unwrap_or_default();
        let theirs = l.versions.theirs.clone().unwrap_or_default();
        let result = self.text(cx);
        let name = |source: &str| crate::app::locale::text(source).to_string();
        let (your, their) = (name("Your version"), name("Their version"));
        let (sides, names) = match what {
            Comparison::YoursResult => ((yours, result), (your, name("Result"))),
            Comparison::ResultTheirs => ((result, theirs), (name("Result"), their)),
            Comparison::YoursTheirs => ((yours, theirs), (your, their)),
            Comparison::BaseYours => ((base, yours), (name("Base"), your)),
            Comparison::BaseTheirs => ((base, theirs), (name("Base"), their)),
            Comparison::BaseResult => ((base, result), (name("Base"), name("Result"))),
        };
        let (path, git, workspace) = (l.path.clone(), self.git.clone(), self.git.read(cx).workspace.clone());
        let tab = cx.new(|cx| DiffTab::texts(git, workspace, path, sides, names, cx));
        self.comparing = Some((what, tab));
        cx.notify();
    }

    pub fn comparing(&self) -> Option<&(Comparison, Entity<DiffTab>)> {
        self.comparing.as_ref()
    }

    /// Back from Compare Contents to the panes, with the keyboard in the result.
    pub fn stop_comparing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.comparing = None;
        if let Some(result) = self.result().cloned() {
            result.update(cx, |r, cx| r.focus(window, cx));
        }
        cx.notify();
    }

    fn compare_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let at = self.compare_menu?;
        let based = self.loaded.as_ref().is_some_and(|l| l.versions.base.is_some());
        let mut rows = Vec::new();
        for (i, (what, label)) in Comparison::ALL.iter().enumerate() {
            if what.needs_base() && !Comparison::ALL[i - 1].0.needs_base() {
                rows.push(ctxpop::Row::Sep);
            }
            rows.push(ctxpop::Row::item(i, *label).when(based || !what.needs_base()));
        }
        let me = cx.weak_entity();
        let pick = {
            let me = me.clone();
            move |id: usize| -> ctxpop::Pick {
                let me = me.clone();
                Box::new(move |_, _, cx| {
                    me.update(cx, |d, cx| {
                        d.compare_menu = None;
                        d.compare(Comparison::ALL[id].0, cx);
                    })
                    .ok();
                })
            }
        };
        let close = move |_: &mut Window, cx: &mut App| {
            me.update(cx, |d, cx| {
                d.compare_menu = None;
                cx.notify();
            })
            .ok();
        };
        Some(ctxpop::menu("merge-compare-menu", at, &rows, pick, close, cx).into_any_element())
    }

    /// Optimize Imports: the Java imports of the result sorted, grouped and each there once. What is unused shows only
    /// in the applied file, so nothing is removed for that.
    pub fn optimize_imports(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(l) = &self.loaded else { return };
        if !l.java {
            self.notice = Some(crate::app::locale::text("Apply the result to optimize its imports.").to_string());
            return cx.notify();
        }
        let text = self.text(cx);
        if let Some(next) = imports::organize(&text, &self.blocks(&text)) {
            self.replace(&next, window, cx);
        }
        let notice = "Unused imports can be removed only after the result is applied.";
        self.notice = Some(crate::app::locale::text(notice).to_string());
        cx.notify();
    }

    pub fn resolves_imports(&self) -> bool {
        self.resolve_imports
    }

    /// Resolve Conflicts in Import Statements, remembered for the next files; on, the shown one follows at once.
    pub fn set_resolve_imports(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.resolve_imports = on;
        crate::app::session::ui_store(&self.git.read(cx).backend().dirs.data, RESOLVE_IMPORTS, &on);
        let next = on.then(|| imports::resolve(&self.text(cx))).flatten();
        if let (Some(next), true) = (next, self.loaded.as_ref().is_some_and(|l| l.java)) {
            self.replace(&next, window, cx);
        }
        cx.notify();
    }

    /// The braces marked in your version, the result and their version.
    pub fn brace_ranges(&self, cx: &App) -> [Vec<Range<usize>>; 3] {
        self.loaded.as_ref().map(|l| l.braces.each_ref().map(|b| b.ranges(cx))).unwrap_or_default()
    }

    /// Reformat Code: the result as the file it will be written to, or only its selected lines.
    pub fn format(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(l) = &self.loaded else { return };
        let text = self.text(cx);
        if !self.blocks(&text).is_empty() {
            self.notice = Some(crate::app::locale::text("Resolve the conflicts to reformat the result.").to_string());
            return cx.notify();
        }
        let (path, result, generation) = (l.path.clone(), l.result.clone(), self.generation);
        let options = ide_lsp::types::FormatOptions {
            tab_size: if l.indent.insert_spaces { l.indent.width() } else { l.indent.tab_size } as u32,
            insert_spaces: l.indent.insert_spaces,
            on_save: false,
            tool: None,
        };
        let sent = text.clone();
        let task = self
            .git
            .read(cx)
            .backend
            .call_trusted(cx, move |host, w| async move { lsp_format_text(&host, &w, path, sent, options).await });
        self.task = Some(cx.spawn_in(window, async move |this, cx| {
            let found = task.await;
            this.update_in(cx, |this, window, cx| {
                if this.generation != generation || this.text(cx) != text {
                    return;
                }
                let message = match found {
                    Ok(mut edits) => {
                        result.update(cx, |state, cx| {
                            let selected = state.selected_range();
                            let at = |pos| crate::code::lsp::offset_of(state.text(), pos);
                            if !selected.is_empty() {
                                edits
                                    .retain(|e| at(e.range.start) >= selected.start && at(e.range.end) <= selected.end);
                            }
                            crate::edit::editor::apply_text_edits(state, &edits, &[], window, cx);
                        });
                        crate::edit::editor::formatted_message(crate::edit::editor::formatted_lines(&edits))
                    }
                    Err(e) => e.message,
                };
                this.notice = Some(message);
                cx.notify();
            })
            .ok();
        }));
    }

    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// Writes the result, then marks the file resolved. A result with what may be left of a conflict asks first.
    pub fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(loaded) = &self.loaded else { return };
        let (path, text) = (loaded.path.clone(), self.text(cx));
        if !self.blocks(&text).is_empty() {
            self.error = Some("Unresolved conflicts are left in the result.".into());
            return cx.notify();
        }
        self.error = None;
        let leftovers = self.leftovers(cx);
        if leftovers.is_empty() {
            return self.write(path, text, cx);
        }
        let me = cx.entity();
        let prompt = Prompt {
            title: "Apply with Conflict Markers?".into(),
            body: crate::app::locale::message(
                "The result has lines that look like conflict markers: {lines}. Apply saves them in the file and marks it resolved.",
                "lines",
                &listed(&leftovers),
            ),
            input: None,
            choices: vec![
                Choice::new("Apply Anyway", move |_, _, cx| me.update(cx, |this, cx| this.write(path, text, cx))),
                Choice::cancel(),
            ],
        };
        if let Ok(overlay) = self.git.read(cx).workspace.read_with(cx, |w, _| w.overlay().clone()) {
            overlay.update(cx, |o, cx| o.ask_with_level(prompt, Level::Warning, window, cx));
        }
    }

    fn write(&mut self, path: PathBuf, text: String, cx: &mut Context<Self>) {
        self.settle(&path, &text);
        self.git.update(cx, |g, cx| g.apply_merge(path, text, cx));
    }

    pub fn accept(&mut self, side: ConflictSide, cx: &mut Context<Self>) {
        let Some(path) = self.selected.clone() else { return };
        let text = self.text(cx);
        self.settle(&path, &text);
        self.git.update(cx, |g, cx| g.accept_side(vec![path], side, cx));
    }

    /// Follows the model: when the shown file is no longer conflicted the next one loads.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let files = Self::conflicted(self.git.read(cx));
        let still = self.selected.as_ref().is_some_and(|s| files.iter().any(|f| &f.0 == s));
        if still || self.git.read(cx).busy.is_some() {
            return;
        }
        match files.first() {
            Some((path, _)) => self.select(path.clone(), window, cx),
            None => {
                self.selected = None;
                self.loaded = None;
                self.kept.clear();
            }
        }
    }

    /// What acts on every conflict of the result.
    fn toolbar(
        &self,
        conflicts: usize,
        simple: bool,
        changed: bool,
        p: &theme::Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        type Run = fn(&mut ConflictsDialog, &mut Window, &mut Context<ConflictsDialog>);
        let tagged = |id: &'static str, button: Button, enabled: bool, run: Run, cx: &mut Context<Self>| {
            div().debug_selector(move || id.to_owned()).child(
                button
                    .ghost()
                    .small()
                    .disabled(!enabled)
                    .on_click(cx.listener(move |this, _, window, cx| run(this, window, cx))),
            )
        };
        let text = crate::app::locale::text;
        // The keys of the dialog: a diff has others for the same actions.
        let tip =
            |label: &str, action: &dyn Action| match crate::shell::ctxmenu::shortcut(window, action, Some(&self.focus))
            {
                Some(keys) => format!("{} ({keys})", text(label)),
                None => text(label).to_string(),
            };
        let icon = |id: &'static str, name, tip: String, enabled: bool, run: Run, cx: &mut Context<Self>| {
            crate::edit::find::icon_button(id, name, tip, false, cx)
                .debug_selector(move || id.to_owned())
                .when(!enabled, |el| el.opacity(0.4))
                .when(enabled, |el| el.on_click(cx.listener(move |this, _, window, cx| run(this, window, cx))))
        };
        let label = |id: &'static str, name: &'static str| Button::new(id).label(text(name));
        let any = conflicts > 0;
        div()
            .flex_none()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(p.border)
            .child(icon(
                "merge-previous",
                "arrow-up",
                tip("Previous Conflict", &PreviousChange),
                any,
                |this, window, cx| this.step(false, window, cx),
                cx,
            ))
            .child(icon(
                "merge-next",
                "arrow-down",
                tip("Next Conflict", &NextChange),
                any,
                |this, window, cx| this.step(true, window, cx),
                cx,
            ))
            .child(div().pl_2().text_color(p.fg_muted).child(text("All conflicts:")))
            .child(tagged(
                "merge-all-yours",
                label("merge-all-yours", "Yours"),
                any,
                |this, window, cx| this.resolve(None, How::Ours, window, cx),
                cx,
            ))
            .child(tagged(
                "merge-all-theirs",
                label("merge-all-theirs", "Theirs"),
                any,
                |this, window, cx| this.resolve(None, How::Theirs, window, cx),
                cx,
            ))
            .child(tagged(
                "merge-all-both",
                label("merge-all-both", "Both"),
                any,
                |this, window, cx| this.resolve(None, How::Both, window, cx),
                cx,
            ))
            .child(tagged(
                "merge-simple",
                label("merge-simple", "Resolve Simple Conflicts")
                    .tooltip(text("Takes both changes where the sides changed different words")),
                simple,
                Self::resolve_simple,
                cx,
            ))
            .child(icon("merge-revert", "revert", text("Restore All Conflicts").to_string(), changed, Self::revert, cx))
            .when(self.loaded.as_ref().is_some_and(|l| l.java), |d| {
                d.child(tagged(
                    "merge-optimize-imports",
                    label("merge-optimize-imports", "Optimize Imports")
                        .tooltip(tip("Optimize Imports", &crate::edit::actions::OptimizeImports)),
                    true,
                    Self::optimize_imports,
                    cx,
                ))
            })
            .child(tagged(
                "merge-compare",
                label("merge-compare", "Compare Contents"),
                true,
                |this, window, cx| {
                    this.compare_menu = Some(window.mouse_position());
                    cx.notify();
                },
                cx,
            ))
    }

    fn pane(&self, id: &'static str, title: String, state: &Entity<EditorState>, readonly: bool, cx: &App) -> Div {
        let p = *theme::palette(cx);
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(p.border)
            .child(
                div()
                    .h(px(24.))
                    .px_2()
                    .flex()
                    .items_center()
                    .text_color(p.fg_muted)
                    .text_size(metrics::fs_small())
                    .child(title),
            )
            .child(
                div().id(id).flex_1().min_h_0().child(
                    Editor::new(state)
                        .readonly(readonly)
                        .h(relative(1.))
                        .bordered(false)
                        .text_size(crate::shell::viewopts::code_size())
                        .line_height(crate::shell::viewopts::code_line_height()),
                ),
            )
    }
}

/// The diff of Compare Contents under a bar that names it and leads back.
fn comparison(
    what: Comparison,
    tab: &Entity<DiffTab>,
    p: &theme::Palette,
    cx: &mut Context<ConflictsDialog>,
) -> impl IntoElement {
    div()
        .debug_selector(|| "merge-comparison".to_owned())
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            div()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .border_b_1()
                .border_color(p.border)
                .child(
                    div().debug_selector(|| "merge-compare-back".to_owned()).child(
                        Button::new("merge-compare-back")
                            .ghost()
                            .small()
                            .label(crate::app::locale::text("Back to Merge"))
                            .on_click(cx.listener(|this, _, window, cx| this.stop_comparing(window, cx))),
                    ),
                )
                .child(div().text_color(p.fg_muted).child(crate::app::locale::text(what.label()))),
        )
        .child(div().flex_1().min_h_0().child(tab.clone()))
}

impl Render for ConflictsDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.show_rest(window, cx);
        if !self.open
            && let Some(before) = self.restore.take()
            && window.focused(cx).is_none_or(|f| self.focus.contains(&f, window))
        {
            window.defer(cx, move |window, cx| window.focus(&before, cx));
        }
        if !self.open || self.git.read(cx).repo != RepoState::Repo {
            return div().into_any_element();
        }
        self.follow(window, cx);
        let p = *theme::palette(cx);
        let files = Self::conflicted(self.git.read(cx));
        let busy = self.git.read(cx).busy.is_some();
        let rows: Vec<AnyElement> = files
            .iter()
            .enumerate()
            .map(|(i, (path, rel))| {
                let on = self.selected.as_ref() == Some(path);
                let path = path.clone();
                div()
                    .id(("conflict-file", i))
                    .h(px(26.))
                    .px_2()
                    .flex()
                    .items_center()
                    .truncate()
                    .cursor_pointer()
                    .when(on, |d| d.bg(p.selected))
                    .when(!on, |d| d.hover(|d| d.bg(p.hover)))
                    .text_color(p.vcs_conflict)
                    .child(rel.clone())
                    .on_click(cx.listener(move |this, _, window, cx| this.select(path.clone(), window, cx)))
                    .into_any_element()
            })
            .collect();
        let summary = match files.len() {
            0 => crate::app::locale::text("All conflicts resolved").to_string(),
            1 => crate::app::locale::text("1 file with conflicts").to_string(),
            n => crate::app::locale::message("{n} files with conflicts", "n", &n.to_string()),
        };
        let text = self.text(cx);
        let blocks = self.blocks(&text);
        let simple = self
            .loaded
            .as_mut()
            .is_some_and(|l| *l.simple.get_or_insert_with(|| words::resolve(&text, &blocks).is_some()));
        let ranges: Vec<_> = blocks.iter().map(|b| b.from..b.to).collect();
        if let Some(l) = self.loaded.as_mut().filter(|l| l.tinted != ranges) {
            let color = p.vcs_conflict.opacity(0.2);
            let marks = ranges
                .iter()
                .map(|r| RangeDecoration::new(r.clone()).with_style(RangeDecorationStyle::Fill).with_color(color))
                .collect();
            l.tint.set(marks, cx);
            l.tinted = ranges;
        }
        let right = match &self.loaded {
            Some(l) if l.versions.binary => {
                div().p_3().child(crate::app::locale::text("Binary file: accept one side as a whole."))
            }
            Some(l) => {
                let sides = &l.versions.sides;
                let version = |source: &str, branch: &Option<String>| match branch {
                    Some(b) => crate::app::locale::message(&format!("{source} ({{branch}})"), "branch", b),
                    None => crate::app::locale::text(source).to_string(),
                };
                let yours = version("Your version", &sides.branch);
                let theirs = version("Their version", &sides.other_branch);
                let strip: Vec<AnyElement> = blocks
                    .iter()
                    .enumerate()
                    .map(|(i, _)| {
                        let button = |id: &'static str, label: &'static str, how: How, cx: &mut Context<Self>| {
                            Button::new((id, i)).ghost().small().label(crate::app::locale::text(label)).on_click(
                                cx.listener(move |this, _, window, cx| this.resolve(Some(i), how, window, cx)),
                            )
                        };
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .child(div().text_color(p.fg_muted).child(crate::app::locale::message(
                                "Conflict {number}",
                                "number",
                                &(i + 1).to_string(),
                            )))
                            .child(button("conflict-yours", "Yours", How::Ours, cx))
                            .child(button("conflict-theirs", "Theirs", How::Theirs, cx))
                            .child(button("conflict-both", "Both", How::Both, cx))
                            .children(blocks[i].base.is_some().then(|| button("conflict-base", "Base", How::Base, cx)))
                            .into_any_element()
                    })
                    .collect();
                let leftovers = if blocks.is_empty() { l.held.leftovers(&text) } else { Vec::new() };
                let changed = l.versions.merged.as_ref().is_some_and(|m| *m != text);
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    // The buttons act on the result, which a comparison hides.
                    .when(self.comparing.is_none(), |d| {
                        d.child(self.toolbar(blocks.len(), simple, changed, &p, window, cx))
                    })
                    .children(self.compare_menu(cx))
                    .map(|d| match &self.comparing {
                        Some((what, tab)) => d.child(comparison(*what, tab, &p, cx)),
                        None => d
                            .child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .gap_3()
                                    .px_2()
                                    .py_1()
                                    .border_b_1()
                                    .border_color(p.border)
                                    .children(strip)
                                    .when(blocks.is_empty(), |d| {
                                        d.child(match leftovers.as_slice() {
                                            [] => div()
                                                .text_color(p.success)
                                                .child(crate::app::locale::text("All changes have been processed.")),
                                            lines => div()
                                                .debug_selector(|| "merge-leftovers".to_owned())
                                                .text_color(p.warning)
                                                .child(crate::app::locale::message(
                                                    "Lines that look like conflict markers: {lines}",
                                                    "lines",
                                                    &listed(lines),
                                                )),
                                        })
                                    }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_h_0()
                                    .flex()
                                    .flex_row()
                                    .child(self.pane("conflict-yours-pane", yours, &l.yours, true, cx))
                                    .child(self.pane(
                                        "conflict-result-pane",
                                        crate::app::locale::text("Result").to_string(),
                                        &l.result,
                                        false,
                                        cx,
                                    ))
                                    .child(self.pane("conflict-theirs-pane", theirs, &l.theirs, true, cx)),
                            ),
                    })
            }
            None if let Some((name, _)) = &self.plugin => div()
                .p_3()
                .flex()
                .flex_col()
                .items_start()
                .gap_2()
                .child(crate::app::locale::message("{name} resolves the conflicts of this file.", "name", name))
                .child(
                    div().debug_selector(|| "conflict-plugin".to_owned()).child(
                        Button::new("conflict-plugin")
                            .label(crate::app::locale::text("Merge\u{2026}"))
                            .on_click(cx.listener(|this, _, _, cx| this.merge_in_plugin(cx))),
                    ),
                ),
            None => div().p_3().text_color(p.fg_muted).child(
                self.error.as_deref().map(|e| crate::app::locale::text(e).to_string()).unwrap_or_else(|| {
                    if files.is_empty() {
                        crate::app::locale::text("No conflicts").to_string()
                    } else {
                        crate::app::locale::text("Loading\u{2026}").to_string()
                    }
                }),
            ),
        };
        let can_apply = self.loaded.as_ref().is_some_and(|l| !l.versions.binary) && blocks.is_empty() && !busy;
        let whole = |id: &'static str, label: &'static str, side: ConflictSide, cx: &mut Context<Self>| {
            Button::new(id)
                .label(crate::app::locale::text(label))
                .disabled(busy || self.selected.is_none())
                .on_click(cx.listener(move |this, _, _, cx| this.accept(side, cx)))
        };
        let this = cx.entity();
        let close = move |_: &mut Window, cx: &mut App| this.update(cx, |this, cx| this.close(cx));
        crate::ui::dialog::shield_in("MergeEditor Modal", div().id("conflicts-scrim"), close)
            .absolute()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(p.scrim)
            .track_focus(&self.focus)
            .occlude()
            .on_action(cx.listener(|this, _: &NextChange, window, cx| this.step(true, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousChange, window, cx| this.step(false, window, cx)))
            .on_action(cx.listener(|this, _: &ApplyMerge, window, cx| {
                if this.git.read(cx).busy.is_none() {
                    this.apply(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &crate::code::lsp::FormatDocument, window, cx| this.format(window, cx)))
            .on_action(cx.listener(|this, _: &crate::edit::actions::OptimizeImports, window, cx| {
                this.optimize_imports(window, cx)
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| match event.keystroke.key.as_str() {
                "escape" if this.comparing.is_some() => this.stop_comparing(window, cx),
                "escape" => this.close(cx),
                "enter" if this.plugin.is_some() => this.merge_in_plugin(cx),
                _ => {}
            }))
            .child(
                div()
                    .debug_selector(|| "conflicts-dialog".to_owned())
                    .w(relative(0.9))
                    .h(relative(0.85))
                    .flex()
                    .flex_col()
                    .rounded(metrics::DIALOG_RADIUS)
                    .border_1()
                    .border_color(p.border_popup)
                    .bg(p.dialog)
                    .text_color(p.fg)
                    .shadow_lg()
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .px_3()
                            .h(px(40.))
                            .border_b_1()
                            .border_color(p.border)
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.fg_strong)
                                    .child(crate::app::locale::text("Conflicts")),
                            )
                            .child(div().flex_1().text_color(p.fg_muted).child(summary))
                            .children(
                                self.error
                                    .clone()
                                    .filter(|_| self.loaded.is_some())
                                    .map(|e| div().text_color(p.danger).child(crate::app::locale::text(&e))),
                            )
                            .children(
                                self.notice
                                    .clone()
                                    .map(|n| div().text_color(p.fg_muted).child(crate::app::locale::text(&n))),
                            )
                            .when(self.loaded.as_ref().is_some_and(|l| l.java), |d| {
                                d.child(
                                    div().debug_selector(|| "conflict-imports".to_owned()).child(
                                        Checkbox::new("conflict-imports")
                                            .label(crate::app::locale::text("Resolve Conflicts in Import Statements"))
                                            .checked(self.resolve_imports)
                                            .on_click(cx.listener(|this, on: &bool, window, cx| {
                                                this.set_resolve_imports(*on, window, cx)
                                            })),
                                    ),
                                )
                            })
                            .child(whole("conflict-accept-yours", "Accept Yours", ConflictSide::Ours, cx))
                            .child(whole("conflict-accept-theirs", "Accept Theirs", ConflictSide::Theirs, cx))
                            .child(
                                Button::new("conflict-apply")
                                    .primary()
                                    .label(crate::app::locale::text("Apply"))
                                    .disabled(!can_apply)
                                    .on_click(cx.listener(|this, _, window, cx| this.apply(window, cx))),
                            )
                            .child(
                                Button::new("conflict-close")
                                    .label(crate::app::locale::text("Close"))
                                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_row()
                            .child(
                                div()
                                    .id("conflict-files")
                                    .w(px(240.))
                                    .flex_none()
                                    .h_full()
                                    .overflow_y_scroll()
                                    .border_r_1()
                                    .border_color(p.border)
                                    .children(rows),
                            )
                            .child(right),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Held, How, difference, language_of, parse, resolve_all, resolve_block};

    const TEXT: &str = "top\n<<<<<<< ours\nmine\n||||||| base\norig\n=======\ntheirs\n>>>>>>> other\nmiddle\n<<<<<<< ours\na\n=======\nb\n>>>>>>> other\nend\n";

    #[test]
    fn blocks_are_found_with_their_base() {
        let blocks = parse(TEXT);
        assert_eq!(blocks.len(), 2);
        assert_eq!(
            (blocks[0].ours.as_str(), blocks[0].base.as_deref(), blocks[0].theirs.as_str()),
            ("mine\n", Some("orig\n"), "theirs\n")
        );
        assert_eq!(blocks[1].base, None);
    }

    #[test]
    fn a_change_of_the_result_covers_only_what_differs() {
        assert_eq!(difference("a\nй\nc\n", "a\nи\nc\n"), (2..4, "и"));
        assert_eq!(difference("aa", "a"), (1..2, ""));
        assert_eq!(difference("", "x"), (0..0, "x"));
    }

    #[test]
    fn what_is_left_of_a_conflict_is_noticed_and_what_a_version_holds_is_not() {
        let held = Held::by(["Title\n=======\n", "Title\n=======\nmore\n"].into_iter());
        assert_eq!(held.leftovers("Title\n=======\n"), Vec::<usize>::new());
        assert_eq!(held.leftovers("Title\r\n=======\r\n"), Vec::<usize>::new());
        assert_eq!(held.leftovers("Title\n=======\na\n=======\nb\n"), [2, 4], "a separator beside the heading");
        for text in [
            "  <<<<<<< yours\na\n",
            "// <<<<<<< yours\n",
            "a<<<<<<< yours\n",
            "\t||||||| base\n",
            "# =======\n",
            "=======b\n",
            ">>>>>>> theirs\n",
            "<<<<<<<<<< HEAD\n",
        ] {
            assert_eq!(held.leftovers(text), [1], "{text}");
        }
        for text in ["==========\n", "a = b\n", "== a ==\n", "cout << a << b;\n", "| a | b |\n", "f(a ======= b)\n"] {
            assert_eq!(held.leftovers(text), Vec::<usize>::new(), "{text}");
        }
    }

    #[test]
    fn a_block_that_a_version_holds_is_not_a_conflict() {
        let fixture = "<<<<<<< a\n1\n=======\n2\n>>>>>>> b\n";
        let held = Held::by([fixture].into_iter());
        assert!(held.conflicts(fixture).is_empty() && held.leftovers(fixture).is_empty());
        assert_eq!(held.conflicts(&format!("{fixture}{TEXT}")).len(), 2);
        // A conflict around it is malformed for the parser, and still noticed.
        let around = format!("<<<<<<< yours\n{fixture}||||||| base\n=======\nx\n>>>>>>> theirs\n");
        assert_eq!(held.leftovers(&around), [1, 4, 7, 8, 10]);
    }

    #[test]
    fn the_language_comes_from_the_extension() {
        assert_eq!(language_of(std::path::Path::new("src/main.rs")), "rs");
        assert_eq!(language_of(std::path::Path::new("Makefile")), "");
    }

    #[test]
    fn a_block_or_all_resolve_to_a_side_and_a_rebase_swaps_them() {
        let blocks = parse(TEXT);
        assert_eq!(
            resolve_block(TEXT, &blocks[0], How::Theirs),
            TEXT.replacen(&TEXT[blocks[0].from..blocks[0].to], "theirs\n", 1)
        );
        assert_eq!(resolve_all(TEXT, &blocks, How::Ours), "top\nmine\nmiddle\na\nend\n");
        assert_eq!(resolve_all(TEXT, &blocks, How::Both), "top\nmine\ntheirs\nmiddle\na\nb\nend\n");
        assert_eq!(resolve_all(TEXT, &blocks, How::Base), "top\norig\nmiddle\nend\n");
    }
}
