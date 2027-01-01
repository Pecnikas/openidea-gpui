//! Patches (`ApplyPatch.tsx` and the patch actions of `vcs/actions.tsx`): Apply Patch from a file or the clipboard
//! with a preview of its files and the hunks that do not apply, Create Patch from Local Changes, and a shelf
//! exported as a patch or imported from one.

use super::Git;
use crate::ui::prompt::{Choice, Level, Prompt};
use crate::ui::theme::{self, metrics};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{IdeError, IdeResult};
use ide_host::Host;
use ide_host::ops::vcs::commands::{self as vcs, PatchSource};
use ide_vcs::{ApplyOutcome, PatchDiffContent, PatchFile, PatchPathMapping, ShelvedChangeList};
use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

/// A file name for a patch made of `text` (a commit summary, a shelf or changelist name).
pub fn patch_file_name(text: &str) -> String {
    let name: String = text
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect::<String>()
        .trim_matches('_')
        .chars()
        .take(60)
        .collect();
    format!("{}.patch", if name.is_empty() { "changes" } else { &name })
}

/// The section of `patch` that changes `path` (its `diff --git` header and hunks).
pub fn patch_section(patch: &str, path: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for line in patch.split_inclusive('\n') {
        if line.starts_with("diff ") {
            let header = line.trim_end();
            inside = header.ends_with(&format!(" b/{path}")) || header.ends_with(&format!(" {path}"));
        }
        if inside {
            out.push_str(line);
        }
    }
    out
}

/// Remembers Group by Directory of the Apply Patch dialog.
const BY_DIRECTORY: &str = "apply-patch-by-directory";

thread_local! {
    /// The file the user agreed to replace, for the next `save_patch` on it.
    static REPLACING: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

pub(super) type MakePatch = Rc<dyn Fn(&mut Git, Option<PathBuf>, &mut Context<Git>)>;

impl Git {
    /// Asks where a patch goes: the file (prefilled with `file`) or the clipboard; `make` writes it there.
    pub(super) fn ask_patch_target(
        &mut self,
        body: String,
        file: PathBuf,
        make: MakePatch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (to_file, to_clip) = (cx.entity(), cx.entity());
        let make_clip = make.clone();
        let prompt = Prompt {
            title: "Create Patch".into(),
            body: format!("{body}\nSave to file:"),
            input: Some(file.to_string_lossy().into_owned()),
            choices: vec![
                Choice::new("Create", move |path, window, cx| {
                    let path = PathBuf::from(path.unwrap_or_default().trim());
                    to_file.update(cx, |g, cx| g.write_patch_unless_there(path, make, window, cx));
                })
                .primary(),
                Choice::new("Copy to Clipboard", move |_, _, cx| {
                    to_clip.update(cx, |g, cx| make_clip(g, None, cx));
                }),
                Choice::cancel(),
            ],
        };
        self.ask(prompt, window, cx);
    }

    /// Runs `make` for `path`, after a question when a file is already there.
    fn write_patch_unless_there(
        &mut self,
        path: PathBuf,
        make: MakePatch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !path.exists() {
            return make(self, Some(path), cx);
        }
        let git = cx.entity();
        let name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let prompt = Prompt {
            title: format!("Replace {name}?"),
            body: format!("{} already exists; its contents are lost.", path.display()),
            input: None,
            choices: vec![
                Choice::new("Replace", move |_, _, cx| {
                    REPLACING.set(Some(path.clone()));
                    git.update(cx, |g, cx| make(g, Some(path), cx))
                })
                .danger(),
                Choice::cancel(),
            ],
        };
        self.ask(prompt, window, cx);
    }

    /// The patch `make` builds, written to `file` or put on the clipboard.
    pub(super) fn save_patch<Fut>(
        &mut self,
        file: Option<PathBuf>,
        make: impl FnOnce(Arc<Host>, Arc<str>) -> Fut + Send + 'static,
        cx: &mut Context<Self>,
    ) where
        Fut: Future<Output = IdeResult<String>> + Send + 'static,
    {
        let replace = REPLACING.take().is_some_and(|p| file.as_ref() == Some(&p));
        if self.busy.is_some() || file.as_ref().is_some_and(|f| f.as_os_str().is_empty()) {
            return;
        }
        let target = file.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let patch = make(host.clone(), w.clone()).await?;
            if patch.is_empty() {
                return Err(IdeError::invalid("There are no changes to put in a patch"));
            }
            if let Some(path) = target {
                vcs::vcs_write_patch(&host, &w, path, patch.clone(), None, Some(!replace)).await?;
            }
            let after = crate::app::backend::effective_settings(&host, &w).vcs.confirmation.on_patch_created;
            Ok((patch, after))
        });
        self.exec("Creating the patch\u{2026}", task, cx, move |this, (patch, after), cx| match file {
            Some(path) => this.patch_saved(path, &after, cx),
            None => {
                cx.write_to_clipboard(ClipboardItem::new_string(patch));
                this.done("Patch copied to the clipboard".into(), cx);
            }
        });
    }

    /// The notice of a patch written to `path`; `after` is the setting that says whether to reveal it.
    fn patch_saved(&mut self, path: PathBuf, after: &str, cx: &mut Context<Self>) {
        let name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let text = format!("Patch saved to {name}");
        match after {
            "ask" => {
                let Ok(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()) else { return };
                let reveal = Rc::new(move |_: &mut Window, cx: &mut App| cx.reveal_path(&path));
                overlay.update(cx, |o, cx| {
                    o.notify_with(Level::Info, text, vec![(crate::shell::ctxmenu::FILE_MANAGER, reveal)], cx)
                });
            }
            "reveal" => {
                cx.reveal_path(&path);
                self.done(text, cx);
            }
            _ => self.done(text, cx),
        }
    }

    /// Create Patch from Local Changes: `files` (the checked or selected changes, else every change).
    pub fn ask_changes_patch(&mut self, files: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let files = if files.is_empty() { self.changes.iter().map(|c| c.path.0.clone()).collect() } else { files };
        let Some(root) = self.key.clone() else { return };
        if files.is_empty() {
            return self.fail("There are no local changes to put in a patch".into(), cx);
        }
        let list = self.lists.lists.iter().find(|l| l.id == self.lists.active).map(|l| l.name.clone());
        let body = match files.as_slice() {
            [one] => one.strip_prefix(&root).unwrap_or(one).to_string_lossy().into_owned(),
            _ => format!("{} files", files.len()),
        };
        let file = root.join(patch_file_name(list.as_deref().unwrap_or_default()));
        let make: MakePatch = Rc::new(move |g, file, cx| g.create_changes_patch(files.clone(), file, cx));
        self.ask_patch_target(body, file, make, window, cx);
    }

    pub fn create_changes_patch(&mut self, files: Vec<PathBuf>, file: Option<PathBuf>, cx: &mut Context<Self>) {
        let paths = files.into_iter().map(Into::into).collect();
        self.save_patch(
            file,
            move |host, w| async move {
                vcs::vcs_create_patch(&host, &w, None, PatchSource::Changes { paths, reverse: false }, None).await
            },
            cx,
        );
    }

    /// Create Patch of a shelf (the shelf's patch, as IDEA exports it).
    pub(super) fn ask_export_shelf(&mut self, shelf: ShelvedChangeList, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.key.clone() else { return };
        let file = root.join(patch_file_name(&shelf.name));
        let id = shelf.id.clone();
        let make: MakePatch = Rc::new(move |g, file, cx| g.export_shelf(id.clone(), file, cx));
        self.ask_patch_target(shelf.name, file, make, window, cx);
    }

    pub fn export_shelf(&mut self, id: String, file: Option<PathBuf>, cx: &mut Context<Self>) {
        self.save_patch(file, move |host, w| async move { vcs::vcs_shelf_patch(&host, &w, id, None, None).await }, cx);
    }

    /// Import Patches: a patch file chosen on disk becomes a shelf named after the file.
    pub(super) fn choose_shelf_import(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update(cx, |g, cx| g.import_shelf(path, cx)).ok();
            }
        })
        .detach();
    }

    pub fn import_shelf(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let name = path.file_stem().map_or_else(|| "Imported".to_owned(), |n| n.to_string_lossy().into_owned());
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let patch = vcs::vcs_read_patch(&host, &w, path).await?;
            vcs::vcs_shelf_import(&host, &w, None, name, patch).await
        });
        self.exec("Importing the patch\u{2026}", task, cx, |this, (), cx| {
            this.done("Patch imported to the shelf".into(), cx)
        });
    }
}

/// A file of the patch that does not apply, with its hunks as the patch has them.
pub struct Failing {
    pub path: String,
    pub hunks: String,
}

pub struct ApplyPatchDialog {
    git: Entity<Git>,
    path: Entity<InputState>,
    /// The patch came from the clipboard (no file field).
    clipboard: bool,
    patch: Option<String>,
    files: Vec<PatchFile>,
    /// The folder the paths of the patch start from when it spans repositories.
    base: Option<PathBuf>,
    /// The mappings the preview found for files that moved; Apply carries them.
    mappings: Vec<PatchPathMapping>,
    /// Counts source changes; a read or preview of an older source is dropped.
    seq: u64,
    /// Files that do not apply as they are but merge three-way.
    merging: Vec<String>,
    failing: Vec<Failing>,
    /// Files the user cleared.
    excluded: HashSet<String>,
    /// The files are shown under their directories.
    by_directory: bool,
    loading: bool,
    applying: bool,
    error: Option<String>,
    _path: Subscription,
}

/// Apply Patch: from `text` (the clipboard), else from a file chosen in the dialog.
pub fn open_apply_patch(
    git: Entity<Git>,
    text: Option<String>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ApplyPatchDialog> {
    let clipboard = text.is_some();
    let dialog = cx.new(|cx| ApplyPatchDialog::new(git, clipboard, window, cx));
    if let Some(text) = text {
        dialog.update(cx, |d, cx| d.load_text(text, cx));
    }
    let body = dialog.clone();
    window.open_dialog(cx, move |d, _, _| {
        // Enter in the field reads the file; it does not close the dialog.
        d.title(if clipboard { "Apply Patch from Clipboard" } else { "Apply Patch" })
            .w(px(640.))
            .on_ok(|_, _, _| false)
            .child(body.clone())
    });
    if !clipboard {
        let focus = dialog.read(cx).path.clone();
        window.defer(cx, move |window, cx| focus.update(cx, |s, cx| s.focus(window, cx)));
    }
    dialog
}

impl ApplyPatchDialog {
    fn new(git: Entity<Git>, clipboard: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let path = cx.new(|cx| InputState::new(window, cx).placeholder("Path to a .patch or .diff file"));
        let sub = cx.subscribe(&path, |this, input, event: &InputEvent, cx| match event {
            InputEvent::PressEnter { .. } => {
                let path = input.read(cx).value().trim().to_owned();
                this.load_file(PathBuf::from(path), cx);
            }
            InputEvent::Change => this.invalidate(cx),
            _ => {}
        });
        let by_directory = crate::app::session::ui_load(&git.read(cx).backend.dirs.data, BY_DIRECTORY).unwrap_or(false);
        Self {
            git,
            path,
            clipboard,
            patch: None,
            files: Vec::new(),
            base: None,
            mappings: Vec::new(),
            seq: 0,
            merging: Vec::new(),
            failing: Vec::new(),
            excluded: HashSet::new(),
            by_directory,
            loading: false,
            applying: false,
            error: None,
            _path: sub,
        }
    }

    pub fn loading(&self) -> bool {
        self.loading
    }

    pub fn applying(&self) -> bool {
        self.applying
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn files(&self) -> &[PatchFile] {
        &self.files
    }

    pub fn failing(&self) -> &[Failing] {
        &self.failing
    }

    /// How a file of the patch meets the working tree.
    pub fn state(&self, file: &PatchFile) -> &'static str {
        if file.applies {
            "Applies"
        } else if file.exists {
            "Already exists"
        } else if self.merging.contains(&file.path) {
            "Needs merge"
        } else {
            "Does not apply"
        }
    }

    /// Whether `file` can be applied: as it is, merged, or over the file that is already there.
    fn available(&self, file: &PatchFile) -> bool {
        file.applies || file.exists || self.merging.contains(&file.path)
    }

    /// Whether Apply takes the file.
    pub fn included(&self, file: &PatchFile) -> bool {
        self.available(file) && !self.excluded.contains(&file.path)
    }

    /// The files Apply changes.
    fn applicable(&self) -> Vec<String> {
        self.files.iter().filter(|f| self.included(f)).map(|f| f.path.clone()).collect()
    }

    /// Checks or clears `paths`.
    pub fn include(&mut self, paths: &[String], on: bool, cx: &mut Context<Self>) {
        for path in paths {
            if on {
                self.excluded.remove(path);
            } else {
                self.excluded.insert(path.clone());
            }
        }
        cx.notify();
    }

    pub fn by_directory(&self) -> bool {
        self.by_directory
    }

    pub fn group_by_directory(&mut self, on: bool, cx: &mut Context<Self>) {
        self.by_directory = on;
        crate::app::session::ui_store(&self.git.read(cx).backend.dirs.data, BY_DIRECTORY, &on);
        cx.notify();
    }

    /// Sets the file field and previews that file.
    pub fn set_path(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.path.update(cx, |s, cx| s.set_value(path.to_owned(), window, cx));
        self.load_file(PathBuf::from(path), cx);
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update_in(cx, |this, window, cx| this.set_path(&path.to_string_lossy(), window, cx)).ok();
            }
        })
        .detach();
    }

    fn reset(&mut self, cx: &mut Context<Self>) {
        self.invalidate(cx);
        self.loading = true;
    }

    fn invalidate(&mut self, cx: &mut Context<Self>) {
        self.seq += 1;
        (self.patch, self.base, self.error) = (None, None, None);
        self.files.clear();
        self.mappings.clear();
        self.merging.clear();
        self.failing.clear();
        self.excluded.clear();
        self.loading = false;
        cx.notify();
    }

    fn load_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if path.as_os_str().is_empty() || self.applying {
            return;
        }
        self.reset(cx);
        let seq = self.seq;
        let task = self
            .git
            .read(cx)
            .backend
            .call(cx, move |host, w| async move { vcs::vcs_read_patch(&host, &w, path).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                _ if this.seq != seq => {}
                Ok(text) => this.load_text(text, cx),
                Err(e) => this.failed(e.message, cx),
            })
            .ok();
        })
        .detach();
    }

    fn failed(&mut self, message: String, cx: &mut Context<Self>) {
        self.loading = false;
        self.error = Some(message);
        cx.notify();
    }

    /// Previews `text`: its files, how each meets the working tree, and the hunks of those that do not apply.
    pub fn load_text(&mut self, text: String, cx: &mut Context<Self>) {
        self.reset(cx);
        if text.trim().is_empty() {
            return self.failed("The patch is empty".into(), cx);
        }
        let seq = self.seq;
        let patch = text.clone();
        let task = self.git.read(cx).backend.call_trusted(cx, move |host, w| async move {
            let preview = vcs::vcs_patch_preview(&host, &w, None, patch.clone(), None, None).await?;
            let base: Option<PathBuf> = preview.base.map(Into::into);
            let mappings = preview.automatic_mappings;
            let (mut merging, mut failing) = (Vec::new(), Vec::new());
            for file in preview.files.iter().filter(|f| !f.applies && !f.exists) {
                let diff = vcs::vcs_patch_file_diff(
                    &host,
                    &w,
                    None,
                    base.clone(),
                    patch.clone(),
                    file.path.clone(),
                    (!mappings.is_empty()).then(|| mappings.clone()),
                )
                .await
                .map(|d| d.content);
                match diff {
                    Ok(PatchDiffContent::Conflict { .. }) => merging.push(file.path.clone()),
                    Ok(PatchDiffContent::Raw { patch, .. }) => {
                        failing.push(Failing { path: file.path.clone(), hunks: patch })
                    }
                    _ => failing.push(Failing { path: file.path.clone(), hunks: patch_section(&patch, &file.path) }),
                }
            }
            Ok((preview.files, base, mappings, merging, failing))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                _ if this.seq != seq => {}
                Ok((files, base, mappings, merging, failing)) => {
                    this.loading = false;
                    if files.is_empty() {
                        return this.failed("No file changes found in the patch".into(), cx);
                    }
                    (this.patch, this.files, this.base, this.mappings) = (Some(text), files, base, mappings);
                    (this.merging, this.failing) = (merging, failing);
                    cx.notify();
                }
                Err(e) => this.failed(e.message, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Applies the checked files that apply or merge; files with conflicts are left for the Commit window to resolve.
    /// Asks first which of the files that are already there are overwritten.
    pub fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.patch.is_none() || self.applying || self.loading {
            return;
        }
        let existing: Vec<String> =
            self.files.iter().filter(|f| f.exists && self.included(f)).map(|f| f.path.clone()).collect();
        if existing.is_empty() {
            return self.apply_files(self.applicable(), false, window, cx);
        }
        let dialog = cx.entity();
        let ask = cx.new(|_| OverwriteDialog { dialog, chosen: existing.iter().cloned().collect(), files: existing });
        window.open_dialog(cx, move |d, _, _| {
            // Enter does not answer: overwriting takes a press of the button.
            d.title(crate::app::locale::text("Overwrite Existing Files"))
                .w(px(460.))
                .on_ok(|_, _, _| false)
                .child(ask.clone())
        });
    }

    /// Applies with `chosen` of the existing files overwritten; the others are left out.
    pub fn apply_overwriting(&mut self, chosen: &HashSet<String>, window: &mut Window, cx: &mut Context<Self>) {
        let taken = self.files.iter().filter(|f| self.included(f) && (!f.exists || chosen.contains(&f.path)));
        let paths: Vec<String> = taken.clone().map(|f| f.path.clone()).collect();
        let overwrite = taken.into_iter().any(|f| f.exists);
        self.apply_files(paths, overwrite, window, cx);
    }

    fn apply_files(&mut self, paths: Vec<String>, overwrite: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(patch) = self.patch.clone().filter(|_| !paths.is_empty() && !self.applying && !self.loading) else {
            return;
        };
        let partial = paths.len() < self.files.len();
        let known: HashSet<String> = self.files.iter().filter(|f| f.exists).map(|f| f.path.clone()).collect();
        let base = self.base.clone();
        let mappings = self.mappings.clone();
        self.applying = true;
        self.error = None;
        cx.notify();
        let task = self.git.read(cx).backend.call_trusted(cx, move |host, w| async move {
            // A file that came since the preview was not in the question about overwriting.
            let now = vcs::vcs_patch_preview(&host, &w, None, patch.clone(), None, None).await?.files;
            if now.iter().any(|f| f.exists && !known.contains(&f.path) && paths.contains(&f.path)) {
                return Ok(Applied::Appeared(now));
            }
            let project = |out: vcs::ProjectPatchOutcome| match out.failures.into_iter().next() {
                Some(failure) => Err(failure.error),
                None => Ok(out.outcome),
            };
            if !mappings.is_empty() {
                return project(
                    vcs::vcs_apply_mapped_patch(&host, &w, None, base, patch, Some(paths), mappings, overwrite).await?,
                )
                .map(Applied::Done);
            }
            match base {
                Some(base) => {
                    project(vcs::vcs_apply_project_patch(&host, &w, base, patch, Some(paths), overwrite).await?)
                }
                None => vcs::vcs_apply_patch(&host, &w, None, patch, partial.then_some(paths), overwrite).await,
            }
            .map(Applied::Done)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.applying = false;
                match result {
                    Ok(Applied::Appeared(files)) => {
                        this.files = files;
                        this.apply(window, cx);
                    }
                    Ok(Applied::Done(outcome)) => {
                        window.close_dialog(cx);
                        this.git.update(cx, |g, cx| applied(g, outcome, cx));
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

/// What came of applying.
enum Applied {
    Done(ApplyOutcome),
    /// Nothing was changed: a file the patch creates came since the preview. The files as they are now.
    Appeared(Vec<PatchFile>),
}

/// The files the patch creates that are already there: the checked ones are overwritten, the others left alone.
pub struct OverwriteDialog {
    dialog: Entity<ApplyPatchDialog>,
    files: Vec<String>,
    chosen: HashSet<String>,
}

impl OverwriteDialog {
    /// Whether the patch would change no file with what is checked.
    fn nothing(&self, cx: &App) -> bool {
        let dialog = self.dialog.read(cx);
        self.chosen.is_empty() && dialog.files.iter().all(|f| f.exists || !dialog.included(f))
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.nothing(cx) {
            return;
        }
        window.close_dialog(cx);
        let chosen = std::mem::take(&mut self.chosen);
        // The dialog below comes up again first.
        let dialog = self.dialog.clone();
        window.defer(cx, move |window, cx| {
            dialog.update(cx, |d, cx| d.apply_overwriting(&chosen, window, cx));
        });
    }
}

impl Render for OverwriteDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let question =
            "The following files should be created by patch, but they already exist. Do you want to overwrite them?";
        let nothing = self.nothing(cx);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(crate::app::locale::text(question))
            .child(div().id("overwrite-files").max_h(px(220.)).overflow_y_scroll().children(
                self.files.iter().enumerate().map(|(i, path)| {
                    let (name, dir) = split(path);
                    let key = path.clone();
                    div()
                        .h(px(22.))
                        .px_2()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .debug_selector(move || format!("overwrite-file-{i}"))
                        .child(
                            Checkbox::new(("overwrite-check", i))
                                .checked(self.chosen.contains(path))
                                .accessibility_label(path.clone())
                                .on_click(cx.listener(move |this, on: &bool, _, cx| {
                                    if *on {
                                        this.chosen.insert(key.clone());
                                    } else {
                                        this.chosen.remove(&key);
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(crate::ui::icons::file_icon(name, metrics::ICON, cx))
                        .child(div().flex_none().text_color(p.vcs_added).child(name.to_owned()))
                        .child(div().flex_1().min_w_0().truncate().text_color(p.fg_muted).child(dir.to_owned()))
                }),
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("overwrite-cancel")
                            .small()
                            .label(crate::app::locale::text("Cancel"))
                            .on_click(cx.listener(|_, _, window, cx| window.close_dialog(cx))),
                    )
                    .child(
                        div().debug_selector(|| "overwrite-apply".to_owned()).child(
                            Button::new("overwrite-apply")
                                .small()
                                .danger()
                                .label(crate::app::locale::text("Overwrite"))
                                .disabled(nothing)
                                .on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx))),
                        ),
                    ),
            )
    }
}

/// The rows of the files: `Err` is a directory with the files below it, `Ok` a file. Files of the root come first.
fn patch_rows(files: &[PatchFile], by_directory: bool) -> Vec<Result<usize, (String, Vec<usize>)>> {
    if !by_directory {
        return (0..files.len()).map(Ok).collect();
    }
    let mut groups: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, file) in files.iter().enumerate() {
        groups.entry(split(&file.path).1).or_default().push(i);
    }
    let mut rows = Vec::new();
    for (dir, own) in groups {
        if !dir.is_empty() {
            rows.push(Err((dir.to_owned(), own.clone())));
        }
        rows.extend(own.into_iter().map(Ok));
    }
    rows
}

fn applied(git: &mut Git, outcome: ApplyOutcome, cx: &mut Context<Git>) {
    if outcome.conflicts.is_empty() {
        git.done("Patch applied".into(), cx);
    } else {
        git.fail(
            format!(
                "Patch applied with conflicts in {}: resolve them in the Commit window",
                outcome.conflicts.join(", ")
            ),
            cx,
        );
    }
    git.refresh(cx);
}

fn split(path: &str) -> (&str, &str) {
    match path.rsplit_once('/') {
        Some((dir, name)) => (name, dir),
        None => (path, ""),
    }
}

impl Render for ApplyPatchDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let busy = self.loading || self.applying;
        let applicable = self.applicable().len();
        let row = || div().flex().flex_row().items_center().gap_2();
        let source = if self.clipboard {
            row().text_color(p.fg_secondary).child("The patch on the clipboard").into_any_element()
        } else {
            row()
                .child(div().flex_none().text_color(p.fg_secondary).child("Patch file:"))
                .child(div().flex_1().child(Input::new(&self.path).small().disabled(self.applying)))
                .child(
                    Button::new("patch-browse")
                        .small()
                        .label("Browse\u{2026}")
                        .disabled(self.applying)
                        .on_click(cx.listener(|this, _, window, cx| this.browse(window, cx))),
                )
                .into_any_element()
        };
        let file_row = |i: usize, f: &PatchFile| {
            let (name, dir) = split(&f.path);
            let state = self.state(f);
            let color = match state {
                "Applies" => p.fg_muted,
                "Needs merge" | "Already exists" => p.warning,
                _ => p.danger,
            };
            let (shown, path) = (if self.by_directory { "" } else { dir }, f.path.clone());
            row()
                .id(("patch-file", i))
                .debug_selector(move || format!("patch-file-{i}"))
                .h(px(22.))
                .px_2()
                .when(self.by_directory && !dir.is_empty(), |d| d.pl(px(24.)))
                .child(
                    Checkbox::new(("patch-file-check", i))
                        .checked(self.included(f))
                        .disabled(busy || !self.available(f))
                        .accessibility_label(f.path.clone())
                        .on_click(cx.listener(move |this, on: &bool, _, cx| {
                            this.include(std::slice::from_ref(&path), *on, cx);
                        })),
                )
                .child(crate::ui::icons::file_icon(name, metrics::ICON, cx))
                .child(div().flex_none().child(name.to_owned()))
                .child(div().flex_1().min_w_0().truncate().text_color(p.fg_muted).child(shown.to_owned()))
                .when(!f.binary, |d| {
                    d.child(
                        div().flex_none().text_color(p.fg_muted).child(format!("+{} \u{2212}{}", f.added, f.removed)),
                    )
                })
                .child(div().flex_none().w(px(110.)).text_color(color).child(crate::app::locale::text(state)))
        };
        let dir_row = |n: usize, dir: String, own: Vec<usize>| {
            let below: Vec<&PatchFile> = own.iter().map(|&i| &self.files[i]).filter(|f| self.available(f)).collect();
            let on = below.iter().filter(|f| self.included(f)).count();
            let paths: Vec<String> = below.iter().map(|f| f.path.clone()).collect();
            let all = !paths.is_empty() && on == paths.len();
            row()
                .id(("patch-dir", n))
                .debug_selector(move || format!("patch-dir-{n}"))
                .h(px(22.))
                .px_2()
                .child(
                    Checkbox::new(("patch-dir-check", n))
                        .checked(all)
                        .indeterminate(on > 0 && !all)
                        .disabled(busy || paths.is_empty())
                        .accessibility_label(dir.clone())
                        .on_click(cx.listener(move |this, _: &bool, _, cx| this.include(&paths, !all, cx))),
                )
                .child(crate::ui::icons::icon("folder", metrics::ICON, cx))
                .child(div().min_w_0().truncate().child(dir))
                .child(div().flex_none().text_color(p.fg_muted).child(super::commit::file_count(own.len())))
        };
        let toolbar = (!self.files.is_empty()).then(|| {
            row().justify_end().child(
                crate::edit::find::icon_button(
                    "patch-by-directory",
                    "folder",
                    crate::app::locale::text("Group by Directory").into(),
                    self.by_directory,
                    cx,
                )
                .debug_selector(|| "patch-by-directory".to_owned())
                .on_click(cx.listener(|this, _, _, cx| this.group_by_directory(!this.by_directory, cx))),
            )
        });
        let files = div().id("patch-files").max_h(px(220.)).overflow_y_scroll().children(
            patch_rows(&self.files, self.by_directory).into_iter().enumerate().map(|(n, item)| match item {
                Ok(i) => file_row(i, &self.files[i]).into_any_element(),
                Err((dir, own)) => dir_row(n, dir, own).into_any_element(),
            }),
        );
        let hunks = (!self.failing.is_empty()).then(|| {
            div().flex().flex_col().gap_1().child(div().text_color(p.danger).child("Hunks that do not apply:")).child(
                div()
                    .id("patch-failing")
                    .max_h(px(200.))
                    .overflow_y_scroll()
                    .p_2()
                    .rounded(metrics::control_radius())
                    .bg(p.island)
                    .border_1()
                    .border_color(p.border)
                    .font_family(theme::CODE_FONT)
                    .text_size(metrics::fs_small())
                    .children(self.failing.iter().map(|f| {
                        div()
                            .flex()
                            .flex_col()
                            .child(div().text_color(p.fg_strong).child(f.path.clone()))
                            .children(f.hunks.lines().map(|l| div().whitespace_nowrap().child(l.to_owned())))
                    })),
            )
        });
        let status = if self.loading {
            Some((p.fg_muted, "Reading the patch\u{2026}".to_owned()))
        } else if self.applying {
            Some((p.fg_muted, "Applying\u{2026}".to_owned()))
        } else if let Some(e) = &self.error {
            Some((p.danger, e.clone()))
        } else if !self.files.is_empty() && !self.files.iter().any(|f| self.available(f)) {
            Some((p.danger, "The patch does not apply: nothing will be changed".to_owned()))
        } else if applicable < self.files.len() {
            Some((p.fg_muted, format!("{} of {} files will be applied", applicable, self.files.len())))
        } else {
            None
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(source)
            .children(toolbar)
            .child(files)
            .children(hunks)
            .child(
                div()
                    .min_h(px(20.))
                    .text_size(metrics::fs_small())
                    .children(status.map(|(color, text)| div().text_color(color).child(text))),
            )
            .child(
                row()
                    .justify_end()
                    .child(
                        Button::new("patch-cancel")
                            .small()
                            .label("Cancel")
                            .disabled(self.applying)
                            .on_click(cx.listener(|_, _, window, cx| window.close_dialog(cx))),
                    )
                    .child(
                        Button::new("patch-apply")
                            .small()
                            .primary()
                            .label("Apply")
                            .disabled(busy || applicable == 0)
                            .on_click(cx.listener(|this, _, window, cx| this.apply(window, cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{patch_file_name, patch_section, split};

    #[test]
    fn names_and_paths() {
        assert_eq!(patch_file_name("Fix: the bug!"), "Fix__the_bug.patch");
        assert_eq!(patch_file_name("  "), "changes.patch");
        assert_eq!(split("src/a/b.rs"), ("b.rs", "src/a"));
        assert_eq!(split("b.rs"), ("b.rs", ""));
        let patch = "diff --git a/x b/x\n-1\n+2\ndiff --git a/y b/y\n-3\n+4\n";
        assert_eq!(patch_section(patch, "y"), "diff --git a/y b/y\n-3\n+4\n");
    }
}
