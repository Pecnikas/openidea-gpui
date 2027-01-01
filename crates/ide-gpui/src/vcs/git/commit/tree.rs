//! The changes as a tree of change lists, or of staged and unstaged files, and folders.

use super::*;

pub(super) const UNVERSIONED: &str = "unversioned";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    List { id: String, name: String, active: bool },
    Dir { name: String },
    File { path: PathBuf, rel: String },
}

/// Changed files dragged out of the list, for an agent's composer or the other half of the staging area.
#[derive(Clone)]
pub(crate) struct ChangesDrag {
    pub paths: Vec<PathBuf>,
    /// The half the row is in and the dragged files of that half.
    staged: Option<(Staging, Vec<PathBuf>)>,
    label: String,
}

impl Render for ChangesDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::project::tree::drag_label(&self.label, cx)
    }
}

/// One visible row of the changes tree with every file below it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeRow {
    pub staging: Staging,
    pub key: String,
    pub depth: usize,
    pub item: Item,
    pub files: Vec<PathBuf>,
    pub collapsed: bool,
}

/// The rows of the tree: one group per change list (an empty one only when it is not the default)
/// and the unversioned files; inside a group the files sit under their folder or flat.
pub fn build(
    changes: &[FileStatus],
    lists: &ChangelistState,
    by_dir: bool,
    collapsed: &HashSet<String>,
) -> Vec<TreeRow> {
    let mut groups: Vec<(String, Item, Vec<&FileStatus>)> = lists
        .lists
        .iter()
        .map(|l| {
            let own = changes
                .iter()
                .filter(|c| c.unstaged != Some(ChangeKind::Untracked) && list_of(lists, &c.rel_path) == l.id)
                .collect();
            (
                format!("list:{}", l.id),
                Item::List { id: l.id.clone(), name: l.name.clone(), active: l.id == lists.active },
                own,
            )
        })
        .collect();
    let untracked: Vec<_> = changes.iter().filter(|c| c.unstaged == Some(ChangeKind::Untracked)).collect();
    groups.push((
        format!("list:{UNVERSIONED}"),
        Item::List { id: UNVERSIONED.into(), name: "Unversioned Files".into(), active: false },
        untracked,
    ));
    groups.retain(|(_, item, files)| {
        !files.is_empty() || matches!(item, Item::List { id, .. } if id != UNVERSIONED && id != &lists.active)
    });
    tree_rows(groups.into_iter().map(|(k, i, f)| (k, i, f, Staging::All)), by_dir, collapsed)
}

/// A partially staged file belongs to both groups. Each row has its own key and opens its own diff.
pub(super) fn staging_rows(changes: &[FileStatus], by_dir: bool, collapsed: &HashSet<String>) -> Vec<TreeRow> {
    let groups = [("Staged", Staging::Staged), ("Unstaged", Staging::Unstaged)].into_iter().map(|(name, side)| {
        let id = name.to_lowercase();
        let item = Item::List { id: id.clone(), name: name.into(), active: false };
        let files = changes
            .iter()
            .filter(|c| if side == Staging::Staged { c.staged.is_some() } else { c.unstaged.is_some() })
            .collect();
        (id, item, files, side)
    });
    tree_rows(groups, by_dir, collapsed)
}

fn tree_rows<'a>(
    groups: impl Iterator<Item = (String, Item, Vec<&'a FileStatus>, Staging)>,
    by_dir: bool,
    collapsed: &HashSet<String>,
) -> Vec<TreeRow> {
    let mut rows = Vec::new();
    for (key, item, mut files, staging) in groups {
        files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
        let closed = collapsed.contains(&key);
        rows.push(TreeRow {
            staging,
            key: key.clone(),
            depth: 0,
            item,
            files: files.iter().map(|f| f.path.0.clone()).collect(),
            collapsed: closed,
        });
        if closed {
            continue;
        }
        let file_row = |f: &FileStatus, depth| TreeRow {
            staging,
            key: if staging == Staging::All {
                format!("file:{}", f.path.0.display())
            } else {
                format!("{key}:file:{}", f.path.0.display())
            },
            depth,
            item: Item::File { path: f.path.0.clone(), rel: f.rel_path.clone() },
            files: vec![f.path.0.clone()],
            collapsed: false,
        };
        if !by_dir {
            rows.extend(files.iter().map(|f| file_row(f, 1)));
            continue;
        }
        let dir_of =
            |f: &FileStatus| Path::new(&f.rel_path).parent().map(|p| p.display().to_string()).unwrap_or_default();
        let mut dirs: Vec<(String, Vec<&FileStatus>)> = Vec::new();
        let mut at: HashMap<String, usize> = HashMap::new();
        for f in &files {
            let dir = dir_of(f);
            if dir.is_empty() {
                continue;
            }
            let i = *at.entry(dir.clone()).or_insert_with(|| {
                dirs.push((dir, Vec::new()));
                dirs.len() - 1
            });
            dirs[i].1.push(f);
        }
        for (dir, inside) in dirs {
            let dir_key = format!("dir:{key}:{dir}");
            let closed = collapsed.contains(&dir_key);
            rows.push(TreeRow {
                staging,
                key: dir_key,
                depth: 1,
                item: Item::Dir { name: dir },
                files: inside.iter().map(|f| f.path.0.clone()).collect(),
                collapsed: closed,
            });
            if !closed {
                rows.extend(inside.into_iter().map(|f| file_row(f, 2)));
            }
        }
        rows.extend(files.iter().filter(|f| dir_of(f).is_empty()).map(|f| file_row(f, 1)));
    }
    rows
}

impl CommitPanel {
    /// Whether the panel is too narrow for the name and the folder of a file row.
    fn cut_off(&self, row: &TreeRow, label: &str, hint: &str, window: &Window) -> bool {
        let width = |text: &str, size: Pixels| {
            let run = window.text_style().to_run(text.len());
            window.text_system().shape_line(text.to_owned().into(), size, &[run], None).width
        };
        let list = self.scroll.0.borrow().base_handle.bounds().size.width;
        // The paddings, the icon, the checkbox and the gaps between them.
        let rest = px(6. + 16. * row.depth as f32 + 8. + 3. * 4.) + metrics::ICON * 2.;
        list > px(0.) && width(label, metrics::fs_ui()) + width(hint, metrics::fs_small()) + rest > list
    }

    /// The path a hover over the file row `rel` shows: only of a row the panel cuts off.
    pub fn row_tooltip(&self, rel: &str, window: &Window) -> Option<String> {
        self.rows.iter().find_map(|r| match &r.item {
            Item::File { path, rel: own } if own == rel => {
                let name = path.file_name()?.to_string_lossy().into_owned();
                let dir = Path::new(rel).parent().filter(|_| !self.by_dir).map(|d| d.display().to_string());
                self.cut_off(r, &name, &dir.unwrap_or_default(), window).then(|| own.clone())
            }
            _ => None,
        })
    }

    pub(super) fn row_view(&self, i: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let row = &self.rows[i];
        let key = row.key.clone();
        let (ticked, selected) = (self.ticked(row), self.selected.contains(&row.key));
        let git = self.git.read(cx);
        let status = |path: &PathBuf| git.changes.iter().find(|c| c.path.0 == *path);
        let (label, hint, tone, sel) = match &row.item {
            Item::List { id, name, active } => {
                let shown = if id == UNVERSIONED || id == "staged" || id == "unstaged" {
                    crate::app::locale::text(name).to_string()
                } else {
                    name.clone()
                };
                let text = if *active { crate::app::locale::message("{name} (active)", "name", &shown) } else { shown };
                (text, file_count(row.files.len()), p.fg_strong, format!("commit-group-{name}"))
            }
            Item::Dir { name } => (name.clone(), file_count(row.files.len()), p.fg, format!("commit-dir-{name}")),
            Item::File { path, rel } => {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let name = match status(path).and_then(|c| c.renamed_from.as_deref()) {
                    Some(from) => format!("{} -> {name}", from.rsplit('/').next().unwrap_or(from)),
                    None => name,
                };
                let dir = Path::new(rel).parent().filter(|d| !self.by_dir && !d.as_os_str().is_empty());
                let kind = status(path).and_then(|c| match row.staging {
                    Staging::Staged => c.staged,
                    Staging::Unstaged => c.unstaged,
                    Staging::All => c.unstaged.or(c.staged),
                });
                let tone = match kind {
                    Some(ChangeKind::Added) => p.vcs_added,
                    Some(ChangeKind::Deleted) => p.vcs_deleted,
                    Some(ChangeKind::Untracked) => p.vcs_untracked,
                    Some(ChangeKind::Conflicted) => p.vcs_conflict,
                    _ => p.vcs_modified,
                };
                let mut hint = dir.map(|d| d.display().to_string()).unwrap_or_default();
                if git.is_submodule(path) {
                    hint = if hint.is_empty() {
                        crate::app::locale::text("submodule").to_string()
                    } else {
                        crate::app::locale::message("{hint} \u{b7} submodule", "hint", &hint)
                    };
                } else if let Some(repo) = git.repository_of(path) {
                    hint = if hint.is_empty() { repo } else { format!("{repo}/{hint}") };
                }
                (name, hint, tone, format!("commit-file-{rel}"))
            }
        };
        let is_file = matches!(row.item, Item::File { .. });
        let sel = match row.staging {
            Staging::Staged if row.depth > 0 => format!("{sel}-staged"),
            Staging::Unstaged if row.depth > 0 => format!("{sel}-unstaged"),
            _ => sel,
        };
        let icon = match &row.item {
            Item::File { path, .. } => {
                crate::ui::icons::file_icon(&path.file_name().unwrap_or_default().to_string_lossy(), metrics::ICON, cx)
            }
            _ => {
                crate::ui::icons::icon(if row.collapsed { "chevron-right" } else { "chevron-down" }, metrics::ICON, cx)
            }
        };
        let (click_key, menu_key, check_key) = (key.clone(), key.clone(), key.clone());
        let action = if row.staging == Staging::All {
            let check_id = SharedString::from(format!("{sel}-check"));
            let check_sel = format!("{sel}-check");
            div()
                .debug_selector(move || check_sel.clone())
                .child(
                    Checkbox::new(check_id)
                        .checked(ticked)
                        .on_click(cx.listener(move |this, _: &bool, _, cx| this.toggle_row(&check_key, cx))),
                )
                .into_any_element()
        } else if row.files.is_empty() {
            div().w(metrics::ICON).into_any_element()
        } else {
            let (icon, label) = if ticked { ("minus", "Unstage") } else { ("plus", "Stage") };
            let id = format!("{sel}-action");
            div()
                .id(SharedString::from(id.clone()))
                .debug_selector(move || id.clone())
                .tooltip(theme::tooltip(label))
                .rounded(metrics::TAB_RADIUS)
                .hover(|d| d.bg(p.toolbar_hover))
                .child(crate::ui::icons::icon(icon, metrics::ICON, cx))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_row(&check_key, cx);
                }))
                .into_any_element()
        };
        let path = if let Item::File { path, .. } = &row.item { Some(path.clone()) } else { None };
        let (collapsed, focused) = (row.collapsed, self.focus.contains_focused(window, cx));
        let whole = match &row.item {
            Item::File { rel, .. } if self.cut_off(row, &label, &hint, window) => Some(rel.clone()),
            _ => None,
        };
        let staging = row.staging;
        let line = div()
            .id(("commit-row", i))
            .debug_selector(move || sel.clone())
            .w_full()
            .rounded(metrics::control_radius())
            .h(px(22.))
            .pl(px(16. * row.depth as f32))
            .pr(px(2.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .cursor_pointer()
            .when(selected, |d| d.bg(if focused { p.selected } else { p.selected_inactive }))
            .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
            .when_some(whole, |d, rel| d.tooltip(theme::tooltip_raw(rel)))
            .when(staging != Staging::All, |d| {
                d.can_drop(move |any, _, _| {
                    any.downcast_ref::<ChangesDrag>()
                        .and_then(|d| d.staged.as_ref())
                        .is_some_and(|(from, _)| *from != staging)
                })
                .drag_over::<ChangesDrag>(move |d, _, _, _| d.bg(p.hover))
                .on_drop(cx.listener(|this, drag: &ChangesDrag, _, cx| {
                    if let Some((from, files)) = drag.staged.clone() {
                        this.change_stage(files, from, cx)
                    }
                }))
            })
            .child(icon)
            .child(action)
            .child(div().truncate().text_color(if is_file { tone } else { p.fg }).child(label))
            .child(div().flex_1().truncate().text_size(metrics::fs_small()).text_color(p.fg_muted).child(hint))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                window.focus(&this.focus, cx);
                this.select(&click_key, event.modifiers().platform, cx);
                if event.click_count() >= 2 {
                    if let Some(path) = path.clone() {
                        this.open_file(path, window, cx);
                    }
                } else if !is_file {
                    this.fold(&click_key, !collapsed, cx);
                }
            }))
            .when(!row.files.is_empty(), |d| {
                d.on_drag(self.dragged(row, selected), |drag, _, _, cx| cx.new(|_| drag.clone()))
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    this.open_menu(&menu_key, event.position, cx);
                }),
            );
        div().w_full().px(px(6.)).child(line).into_any_element()
    }

    /// What a drag of `row` carries: every selected file when the row is one of them.
    fn dragged(&self, row: &TreeRow, selected: bool) -> ChangesDrag {
        let files = |half: Option<Staging>| {
            let mut out: Vec<PathBuf> = Vec::new();
            for r in &self.rows {
                let dragged = if selected { self.selected.contains(&r.key) } else { r.key == row.key };
                if dragged && half.is_none_or(|h| r.staging == h) {
                    out.extend(r.files.iter().cloned());
                }
            }
            let mut seen = HashSet::new();
            out.retain(|f| seen.insert(f.clone()));
            out
        };
        let paths = files(None);
        let staged = (row.staging != Staging::All).then(|| (row.staging, files(Some(row.staging))));
        let label = match paths.as_slice() {
            [one] => one.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            many => file_count(many.len()),
        };
        ChangesDrag { paths, staged, label }
    }
}
