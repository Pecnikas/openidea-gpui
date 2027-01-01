//! The tree of the Database tool window: data sources, schemas, tables and their columns; several nodes can be
//! selected, tables and views dropped together, and column names dragged into a console.

use super::viewopts::Entry;
use super::*;
use crate::ui::ctxpop::{self, Row as MenuRow};
use ide_db::{DbTableKind, TableSize, assist};

/// The first entry a plugin adds to the menu.
const PLUGIN: usize = 100;
const SIZES_KEY: &str = "db-table-sizes";

pub(super) struct Row {
    depth: usize,
    pub(super) node: Node,
    label: String,
    detail: Option<String>,
    /// The whole detail, where `detail` is shortened.
    tip: Option<String>,
    /// The table's size, at the right edge.
    size: Option<String>,
    icon: &'static str,
    /// `None`: a leaf.
    expanded: Option<bool>,
    selector: String,
}

/// What the tree shows beyond its nodes.
pub(super) struct Tree {
    /// Every selected node, the current one included; empty when only that one is.
    marked: Vec<Node>,
    /// Where a Shift selection starts.
    anchor: Option<Node>,
    menu: Option<Point<Pixels>>,
    plugin: menu::PluginEntries,
    scroll: ScrollHandle,
    pub(super) show_sizes: bool,
    sizes: HashMap<(String, String), HashMap<String, TableSize>>,
}

impl Tree {
    pub(super) fn load(backend: &Backend) -> Self {
        Self {
            marked: Vec::new(),
            anchor: None,
            menu: None,
            plugin: Default::default(),
            scroll: ScrollHandle::new(),
            show_sizes: crate::app::session::ui_load(&backend.dirs.data, SIZES_KEY).unwrap_or(false),
            sizes: HashMap::new(),
        }
    }

    pub(super) fn unmark(&mut self, gone: impl Fn(&Node) -> bool) {
        self.marked.retain(|n| !gone(n));
    }

    pub(super) fn forget_sizes(&mut self, source: &str) {
        self.sizes.retain(|(id, _), _| id != source);
    }
}

/// The columns dragged out of the tree, as they are written in SQL.
#[derive(Clone)]
pub struct ColumnDrag(pub Vec<String>);

impl ColumnDrag {
    pub fn text(&self) -> String {
        self.0.join(", ")
    }
}

impl Render for ColumnDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        div()
            .px_2()
            .py_1()
            .rounded(metrics::control_radius())
            .border_1()
            .border_color(p.border)
            .bg(p.island)
            .text_color(p.fg)
            .text_size(metrics::fs_ui())
            .child(self.text())
    }
}

/// `bigint = nextval('orders_id_seq')`.
fn column_detail(c: &ColumnInfo) -> String {
    match &c.default {
        Some(default) => format!("{} = {}", c.data_type, default.replace('\n', " ")),
        None => c.data_type.clone(),
    }
}

fn column_comment(c: &ColumnInfo) -> Option<String> {
    let words: Vec<&str> = c.comment.as_deref()?.split_whitespace().collect();
    (!words.is_empty()).then(|| words.join(" "))
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let short: String = text.chars().take(max - 1).collect();
    format!("{}\u{2026}", short.trim_end())
}

/// `512 B`, `12.5 MB`.
fn size_text(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let (mut n, mut unit) = (bytes as f64, 0);
    while n >= 1024. && unit + 1 < UNITS.len() {
        n /= 1024.;
        unit += 1;
    }
    let n = if unit == 0 || n >= 100. { format!("{n:.0}") } else { format!("{n:.1}") };
    format!("{} {}", n.strip_suffix(".0").unwrap_or(&n), UNITS[unit])
}

/// Tables and views that can be dropped together, in the order to drop them: views before the tables they read.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Drop {
    pub id: String,
    pub schema: String,
    pub objects: Vec<(String, DbTableKind)>,
}

fn sizes_known(driver: DbDriver) -> bool {
    matches!(driver, DbDriver::Postgres | DbDriver::Mysql)
}

impl DatabasePanel {
    /// The selected nodes in the order of the tree.
    pub fn selection(&self) -> Vec<Node> {
        if self.tree.marked.is_empty() {
            return self.selected.iter().cloned().collect();
        }
        self.rows().into_iter().map(|r| r.node).filter(|n| self.tree.marked.contains(n)).collect()
    }

    /// Makes `node` the current one: alone, added to or taken from the selection (`toggle`), or with every node from
    /// the last single pick on (`extend`).
    pub fn pick(&mut self, node: Node, toggle: bool, extend: bool, cx: &mut Context<Self>) {
        if extend {
            let nodes: Vec<Node> = self.rows().into_iter().map(|r| r.node).collect();
            let anchor = self.tree.anchor.clone().or_else(|| self.selected.clone()).unwrap_or_else(|| node.clone());
            let at = |n: &Node| nodes.iter().position(|x| x == n);
            if let (Some(a), Some(b)) = (at(&anchor), at(&node)) {
                self.tree.marked = nodes[a.min(b)..=a.max(b)].to_vec();
            }
            self.tree.anchor = Some(anchor);
            self.selected = Some(node);
        } else if toggle {
            let mut marked = self.selection();
            if marked.contains(&node) {
                marked.retain(|n| *n != node);
                self.selected = marked.last().cloned();
            } else {
                marked.push(node.clone());
                self.selected = Some(node.clone());
            }
            self.tree.marked = marked;
            self.tree.anchor = Some(node);
        } else {
            self.tree.marked.clear();
            self.tree.anchor = None;
            self.selected = Some(node);
        }
        cx.notify();
    }

    pub(super) fn load_columns(&mut self, node: Node, cx: &mut Context<Self>) {
        let Node::Table(id, schema, table) = node.clone() else { return };
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::db::db_table_details(&host, &w, id, schema, table).await
        });
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok(details) => {
                        this.columns.insert(node.clone(), details);
                        this.listed(&node, cx);
                    }
                    Err(e) => {
                        this.expanded.remove(&node);
                        this.error = Some(e.message);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The columns shown under a table, once read, with their type and default value.
    pub fn columns(&self, id: &str, schema: &str, table: &str) -> Option<Vec<(String, String)>> {
        let node = Node::Table(id.to_owned(), schema.to_owned(), table.to_owned());
        self.columns.get(&node).map(|d| d.columns.iter().map(|c| (c.name.clone(), column_detail(c))).collect())
    }

    // -- Table sizes

    /// Show Table Sizes: the size of every table with its indexes, off until asked for.
    pub fn toggle_sizes(&mut self, cx: &mut Context<Self>) {
        self.tree.show_sizes = !self.tree.show_sizes;
        crate::app::session::ui_store(&self.backend.dirs.data, SIZES_KEY, &self.tree.show_sizes);
        let schemas: Vec<_> = self.tables.keys().cloned().collect();
        for (id, schema) in schemas {
            self.load_sizes(id, schema, cx);
        }
        cx.notify();
    }

    pub(super) fn load_sizes(&mut self, id: String, schema: String, cx: &mut Context<Self>) {
        if !self.tree.show_sizes || !self.source(&id).is_some_and(|s| sizes_known(s.driver)) {
            return;
        }
        let key = (id.clone(), schema.clone());
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { ops::db::db_table_sizes(&host, &w, id, schema).await });
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok(sizes) => {
                        this.tree.sizes.insert(key, sizes.into_iter().map(|s| (s.name.clone(), s)).collect());
                    }
                    // The tree is complete without them.
                    Err(e) => tracing::warn!("table sizes of {}.{}: {}", key.0, key.1, e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // -- Drop

    /// What Drop would drop: a selection of tables and views of one schema, or of materialized views alone; `None`
    /// for any other selection and for a read-only source.
    pub(super) fn drop_target(&self) -> Option<Drop> {
        let nodes = self.selection();
        let Node::Table(id, schema, _) = nodes.first()? else { return None };
        let source = self.source(id).filter(|s| !s.read_only && s.driver != DbDriver::Jdbc && runs_sql(s.driver))?;
        let known = self.tables.get(&(id.clone(), schema.clone()))?;
        let mut objects = Vec::new();
        for node in &nodes {
            let Node::Table(i, s, name) = node else { return None };
            if (i, s) != (&source.id, schema) {
                return None;
            }
            objects.push((name.clone(), known.iter().find(|t| t.name == *name)?.kind));
        }
        let materialized = objects.iter().filter(|(_, k)| *k == DbTableKind::MaterializedView).count();
        if materialized != 0 && materialized != objects.len() {
            return None;
        }
        objects.sort_by_key(|(_, kind)| matches!(kind, DbTableKind::Table | DbTableKind::ForeignTable));
        Some(Drop { id: id.clone(), schema: schema.clone(), objects })
    }

    /// Drop…: asks with the names and the statements, then drops the selected tables and views.
    pub fn ask_drop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.drop_target() else { return };
        let Some(driver) = self.source(&target.id).map(|s| s.driver) else { return };
        let names: Vec<&str> = target.objects.iter().map(|(n, _)| n.as_str()).collect();
        let sql = statements(driver, &target, false).join(";\n");
        let question = locale::message("Drop {names}? This cannot be undone.", "names", &names.join(", "));
        let answer = |cascade: bool| {
            let (panel, target) = (cx.entity(), target.clone());
            move |_: Option<String>, _: &mut Window, cx: &mut App| {
                panel.update(cx, |this, cx| this.drop_objects(target, cascade, cx))
            }
        };
        let mut choices = vec![Choice::new("Drop", answer(false)).danger().primary()];
        if driver == DbDriver::Postgres {
            choices.push(Choice::new("Drop Cascade", answer(true)).danger());
        }
        choices.push(Choice::cancel());
        let prompt =
            Prompt { title: "Confirm Drop".into(), body: format!("{question}\n\n{sql}"), input: None, choices };
        self.overlay.clone().update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    fn drop_objects(&mut self, target: Drop, cascade: bool, cx: &mut Context<Self>) {
        let Some(driver) = self.source(&target.id).map(|s| s.driver) else { return };
        let statements = statements(driver, &target, cascade)
            .into_iter()
            .map(|text| SqlStatement { from: 0, to: text.encode_utf16().count() as u32, text })
            .collect();
        let id = target.id.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::db::db_execute(&host, &w, RequestId::next(), id, statements, 0, 1, None, None, None, None).await
        });
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                let total = target.objects.len();
                // The run stops at the first failure.
                let (dropped, failure) = match &result {
                    Ok(outcomes) => {
                        let done = outcomes.iter().take_while(|o| o.error.is_none()).count();
                        (done, outcomes.get(done).and_then(|o| o.error.clone()))
                    }
                    Err(e) => (0, Some(e.message.clone())),
                };
                if let Some(error) = failure {
                    let text = locale::messages(
                        "Dropped {done} of {total}. Failed on {name}: {error}",
                        &[
                            ("done", &dropped.to_string()),
                            ("total", &total.to_string()),
                            ("name", target.objects.get(dropped).map_or("", |o| o.0.as_str())),
                            ("error", &error),
                        ],
                    );
                    this.overlay.clone().update(cx, |o, cx| o.notify(Level::Error, text, cx));
                }
                for (name, _) in &target.objects[..dropped] {
                    let gone = Node::Table(target.id.clone(), target.schema.clone(), name.clone());
                    this.tree.marked.retain(|n| *n != gone);
                    this.columns.remove(&gone);
                    this.expanded.remove(&gone);
                    if this.selected.as_ref() == Some(&gone) {
                        this.selected = None;
                    }
                }
                if this.selected.is_none() {
                    this.selected = Some(
                        this.tree
                            .marked
                            .last()
                            .cloned()
                            .unwrap_or_else(|| Node::Schema(target.id.clone(), target.schema.clone())),
                    );
                }
                this.load_tables(target.id, target.schema, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // -- Keyboard and menu

    fn key(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let held = e.keystroke.modifiers;
        if held.secondary(cx) || held.alt {
            return;
        }
        let rows = self.rows();
        let at = self.selected.as_ref().and_then(|n| rows.iter().position(|r| r.node == *n));
        let last = rows.len().saturating_sub(1);
        let row = at.map(|i| &rows[i]);
        let next = match e.keystroke.key.as_str() {
            "enter" => {
                if let Some(node) = self.selected.clone() {
                    self.open(&node, cx);
                    cx.stop_propagation();
                }
                return;
            }
            "down" => at.map_or(0, |i| (i + 1).min(last)),
            "up" => at.map_or(0, |i| i.saturating_sub(1)),
            "home" => 0,
            "end" => last,
            "right" => match row {
                Some(Row { expanded: Some(false), node, .. }) => {
                    self.toggle(node.clone(), cx);
                    return cx.stop_propagation();
                }
                _ => at.map_or(0, |i| (i + 1).min(last)),
            },
            "left" => match row {
                Some(Row { expanded: Some(true), node, .. }) => {
                    self.toggle(node.clone(), cx);
                    return cx.stop_propagation();
                }
                Some(Row { depth, .. }) => {
                    let at = at.unwrap_or(0);
                    rows[..at].iter().rposition(|r| r.depth < *depth).unwrap_or(at)
                }
                None => 0,
            },
            _ => return,
        };
        if let Some(row) = rows.get(next) {
            self.pick(row.node.clone(), false, held.shift, cx);
            self.tree.scroll.scroll_to_item(next);
        }
        cx.stop_propagation();
    }

    fn tree_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let at = self.tree.menu?;
        let source = self.selected.as_ref().and_then(|n| self.source(n.source()));
        let connected = source.is_some_and(|s| self.connected.contains(&s.id));
        let one = self.selection().len() == 1;
        let sql = source.is_none_or(|s| runs_sql(s.driver));
        let is_source = matches!(self.selected, Some(Node::Source(_)));
        let opens = matches!(self.selected, Some(Node::Table(..) | Node::Column(..)));
        let mut rows = vec![
            MenuRow::item(0, "Edit Data").when(one && opens && sql),
            MenuRow::item(1, "Open Query Console").when(source.is_some() && sql),
            MenuRow::item(8, "Go to DDL").when(one && opens && sql),
            MenuRow::item(2, "Run SQL Script\u{2026}").when(!self.script_targets().is_empty() && self.script.is_none()),
            MenuRow::Sep,
            MenuRow::item(3, "Refresh"),
            MenuRow::item(4, "Show Table Sizes")
                .active(self.tree.show_sizes)
                .when(source.is_some_and(|s| sizes_known(s.driver))),
            MenuRow::Sep,
        ];
        if is_source {
            rows.push(MenuRow::item(5, "Disconnect").when(connected));
            rows.push(MenuRow::item(6, "Remove Data Source").when(one));
        } else {
            rows.push(MenuRow::item(7, "Drop\u{2026}").when(self.drop_target().is_some()));
        }
        if !self.tree.plugin.list.is_empty() {
            rows.push(MenuRow::Sep);
            rows.extend(crate::plugins::ui::rows(&self.tree.plugin.list, PLUGIN));
        }
        let (pick, close) = (cx.entity(), cx.entity());
        let menu = ctxpop::menu(
            "db-menu",
            at,
            &rows,
            move |i| {
                let panel = pick.clone();
                Box::new(move |_, window, cx| {
                    panel.update(cx, |this, cx| {
                        this.tree.menu = None;
                        window.focus(&this.focus, cx);
                        match i {
                            0 => {
                                if let Some(node) = this.selected.clone() {
                                    this.open(&node, cx)
                                }
                            }
                            1 => this.open_console_for_selected(cx),
                            2 => this.ask_script(window, cx),
                            3 => match this.selected.clone() {
                                Some(node) => this.reload(&node, cx),
                                None => this.refresh(cx),
                            },
                            4 => this.toggle_sizes(cx),
                            5 => this.disconnect_selected(cx),
                            6 => this.remove_selected(cx),
                            7 => this.ask_drop(window, cx),
                            8 => this.open_ddl(cx),
                            _ => this.tree.plugin.run(i - PLUGIN, window, cx),
                        }
                        cx.notify();
                    })
                })
            },
            move |_, cx| {
                close.update(cx, |this, cx| {
                    this.tree.menu = None;
                    cx.notify()
                })
            },
            cx,
        );
        Some(menu.into_any_element())
    }

    /// Reads the sources again and folds the tree, whose content is read anew when it is unfolded.
    pub(super) fn refresh(&mut self, cx: &mut Context<Self>) {
        self.schemas.clear();
        self.tables.clear();
        self.columns.clear();
        self.tree.sizes.clear();
        self.tree.marked.clear();
        self.expanded.clear();
        self.load(cx);
    }

    /// The columns dragged from `node`: the selected ones of its table when it is among them.
    fn dragged(&self, node: &Node, selection: &[Node]) -> Option<ColumnDrag> {
        let Node::Column(id, schema, table, _) = node else { return None };
        let driver = self.source(id)?.driver;
        let nodes = if selection.contains(node) { selection } else { std::slice::from_ref(node) };
        let names = nodes.iter().filter_map(|n| match n {
            Node::Column(i, s, t, name) if (i, s, t) == (id, schema, table) => Some(assist::written(name, driver)),
            _ => None,
        });
        Some(ColumnDrag(names.collect()))
    }

    /// Selects `node` in the tree, or its nearest ancestor that is listed; nothing is connected to for it.
    pub fn reveal(&mut self, node: Node, cx: &mut Context<Self>) {
        let mut path = vec![node];
        while let Some(parent) = path.last().and_then(|n| self.listed_under(n)) {
            path.push(parent);
        }
        for ancestor in &path[1..] {
            let listed = match ancestor {
                Node::Source(id) => self.schemas.contains_key(id),
                Node::Schema(id, schema) => self.tables.contains_key(&(id.clone(), schema.clone())),
                _ => true,
            };
            if listed {
                self.expanded.insert(ancestor.clone());
                if matches!(ancestor, Node::Table(..)) && !self.columns.contains_key(ancestor) {
                    self.load_columns(ancestor.clone(), cx);
                }
            }
        }
        let rows = self.rows();
        let found = path.into_iter().find_map(|n| rows.iter().position(|r| r.node == n));
        if let Some(at) = found {
            self.pick(rows[at].node.clone(), false, false, cx);
            self.tree.scroll.scroll_to_item(at);
        }
        cx.notify();
    }

    pub(super) fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for s in &self.sources {
            let node = Node::Source(s.id.clone());
            let open = self.expanded.contains(&node);
            rows.push(Row {
                depth: 0,
                label: s.name.clone(),
                detail: s.file.as_ref().map(|f| f.0.display().to_string()),
                tip: None,
                size: None,
                icon: source_icon(s),
                expanded: Some(open),
                selector: format!("db-node-{}", s.name),
                node,
            });
            if !open {
                continue;
            }
            for schema in self.schemas.get(&s.id).into_iter().flatten() {
                let node = Node::Schema(s.id.clone(), schema.clone());
                let open = self.expanded.contains(&node);
                rows.push(Row {
                    depth: 1,
                    label: schema.clone(),
                    detail: None,
                    tip: None,
                    size: None,
                    icon: "db-schema",
                    expanded: Some(open),
                    selector: format!("db-node-{}/{schema}", s.name),
                    node,
                });
                if !open {
                    continue;
                }
                let key = (s.id.clone(), schema.clone());
                let sizes = self.tree.sizes.get(&key).filter(|_| self.tree.show_sizes);
                let level = Shown { source: s, schema, sizes };
                let tables = self.tables.get(&key).map_or(&[][..], Vec::as_slice);
                for entry in self.entries(top(schema, tables)) {
                    let (prefix, members) = match entry {
                        Entry::Table(t) => {
                            self.table_rows(&level, t, tables, 2, &mut rows);
                            continue;
                        }
                        Entry::Group(prefix, members) => (prefix, members),
                    };
                    let node = Node::Prefix(s.id.clone(), schema.clone(), prefix.to_owned());
                    let open = self.expanded.contains(&node);
                    rows.push(Row {
                        depth: 2,
                        label: prefix.to_owned(),
                        detail: Some(members.len().to_string()),
                        tip: None,
                        size: None,
                        icon: "db-prefix-group",
                        expanded: Some(open),
                        selector: format!("db-prefix-{}/{schema}/{prefix}", s.name),
                        node,
                    });
                    if open {
                        for t in members {
                            let at = rows.len();
                            self.table_rows(&level, t, tables, 3, &mut rows);
                            rows[at].label = t.name[prefix.len()..].to_owned();
                            rows[at].tip = Some(t.name.clone());
                        }
                    }
                }
            }
        }
        rows
    }

    /// A table with its columns, and its partitions in a folder of their own.
    fn table_rows(&self, level: &Shown, t: &TableInfo, tables: &[TableInfo], depth: usize, rows: &mut Vec<Row>) {
        let (s, schema) = (level.source, level.schema);
        let at = || (s.id.clone(), schema.to_owned(), t.name.clone());
        let (id, sc, name) = at();
        let node = Node::Table(id, sc, name);
        let open = self.expanded.contains(&node);
        rows.push(Row {
            depth,
            label: t.name.clone(),
            detail: t.comment.clone(),
            tip: None,
            size: level.sizes.and_then(|m| m.get(&t.name)).map(|t| size_text(t.total_bytes)),
            icon: table_icon(t.kind),
            expanded: Some(open),
            selector: format!("db-node-{}/{schema}/{}", s.name, t.name),
            node: node.clone(),
        });
        if !open {
            return;
        }
        if let Some(details) = self.columns.get(&node) {
            for c in &details.columns {
                let key = c.primary_key || menu::is_foreign(details, &c.name);
                let (id, sc, name) = at();
                rows.push(Row {
                    depth: depth + 1,
                    label: c.name.clone(),
                    tip: column_comment(c).map(|text| format!("{} \u{b7} {text}", column_detail(c))),
                    detail: Some(match column_comment(c) {
                        Some(text) => format!("{} \u{b7} {}", column_detail(c), clip(&text, 40)),
                        None => column_detail(c),
                    }),
                    size: None,
                    icon: if key { "db-column-key" } else { "db-column" },
                    expanded: None,
                    selector: format!("db-node-{}/{schema}/{}/{}", s.name, t.name, c.name),
                    node: Node::Column(id, sc, name, c.name.clone()),
                });
            }
        }
        let parts: Vec<_> = tables.iter().filter(|p| parent_of(schema, p, tables) == Some(t.name.as_str())).collect();
        if parts.is_empty() {
            return;
        }
        let (id, sc, name) = at();
        let node = Node::Partitions(id, sc, name);
        let open = self.expanded.contains(&node);
        rows.push(Row {
            depth: depth + 1,
            label: locale::text("partitions").to_string(),
            detail: Some(parts.len().to_string()),
            tip: None,
            size: None,
            icon: "folder",
            expanded: Some(open),
            selector: format!("db-partitions-{}/{schema}/{}", s.name, t.name),
            node,
        });
        if open {
            for part in parts {
                self.table_rows(level, part, tables, depth + 2, rows);
            }
        }
    }

    /// The node `node` is listed under: for a grouped partition the folder of its parent.
    pub(super) fn listed_under(&self, node: &Node) -> Option<Node> {
        if let Node::Table(id, schema, name) = node
            && let Some(tables) = self.tables.get(&(id.clone(), schema.clone()))
            && let Some(parent) = tables.iter().find(|t| t.name == *name).and_then(|t| parent_of(schema, t, tables))
        {
            return Some(Node::Partitions(id.clone(), schema.clone(), parent.to_owned()));
        }
        if let Node::Table(id, schema, name) = node
            && let Some(tables) = self.tables.get(&(id.clone(), schema.clone()))
            && let Some(prefix) = self.group_of(name, top(schema, tables))
        {
            return Some(Node::Prefix(id.clone(), schema.clone(), prefix));
        }
        node.parent()
    }
}

/// What the rows of one schema share.
struct Shown<'a> {
    source: &'a DataSource,
    schema: &'a str,
    sizes: Option<&'a HashMap<String, TableSize>>,
}

/// The tables of a schema that are not listed under another one.
fn top<'a>(schema: &str, tables: &'a [TableInfo]) -> Vec<&'a TableInfo> {
    tables.iter().filter(|t| parent_of(schema, t, tables).is_none()).collect()
}

/// The partitioned table of `tables` that `t` is a partition of; a partition of a table listed elsewhere has none.
fn parent_of<'a>(schema: &str, t: &TableInfo, tables: &'a [TableInfo]) -> Option<&'a str> {
    let name = t.parent.as_deref()?.strip_prefix(schema)?.strip_prefix('.')?;
    let parent = tables.iter().find(|p| p.kind == DbTableKind::Table && p.name == name)?;
    (parent.name != t.name).then_some(parent.name.as_str())
}

pub(super) fn table_icon(kind: DbTableKind) -> &'static str {
    match kind {
        DbTableKind::Table => "db-table",
        DbTableKind::ForeignTable => "db-foreign-table",
        DbTableKind::View => "db-view",
        DbTableKind::MaterializedView => "db-matview",
    }
}

pub(super) fn source_icon(source: &DataSource) -> &'static str {
    match source.driver {
        DbDriver::Sqlite => "db-sqlite",
        DbDriver::Postgres => "db-postgres",
        DbDriver::Mysql if source.vendor == "mariadb" => "db-mariadb",
        DbDriver::Mysql => "db-mysql",
        DbDriver::Oracle => "db-oracle",
        DbDriver::Clickhouse => "db-clickhouse",
        DbDriver::Mongodb => "db-mongodb",
        _ => "db-database",
    }
}

fn statements(driver: DbDriver, target: &Drop, cascade: bool) -> Vec<String> {
    let one =
        |(name, kind): &(String, DbTableKind)| assist::drop_statement(driver, &target.schema, name, *kind, cascade);
    target.objects.iter().map(one).collect()
}

impl Render for DatabasePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.loaded {
            self.load(cx);
        }
        let p = *theme::palette(cx);
        if let Some(form) = &self.form {
            return self.network_form(form, cx);
        }
        let editable = self.selected_source().and_then(|id| self.source(&id)).is_some_and(|s| {
            (matches!(s.driver, DbDriver::Postgres | DbDriver::Mysql) && !s.url_only || s.driver == DbDriver::Mongodb)
                && s.plugin_owner.is_none()
        });
        let tool = grid::tool_button;
        let source_selected = matches!(self.selected, Some(Node::Source(_)));
        let toolbar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .child(
                tool("db-add-sqlite", "plus", "Add SQLite Data Source\u{2026}", cx)
                    .on_click(cx.listener(|this, _, window, cx| this.ask_sqlite(window, cx))),
            )
            .child(
                Button::new("db-network")
                    .debug_selector(|| "db-network".into())
                    .small()
                    .ghost()
                    .child(crate::ui::icons::icon("plus", metrics::ICON, cx))
                    .child(crate::app::locale::text_in_context("database", "Network"))
                    .tooltip(crate::app::locale::text("Add a Data Source on a Server"))
                    .on_click(cx.listener(|this, _, window, cx| this.show_network(false, window, cx))),
            )
            .when(editable, |d| {
                d.child(
                    Button::new("db-edit-source")
                        .small()
                        .ghost()
                        .label("Edit")
                        .on_click(cx.listener(|this, _, window, cx| this.show_network(true, window, cx))),
                )
            })
            .when(source_selected, |d| {
                d.child(
                    tool("db-remove", "minus", "Remove Data Source", cx)
                        .on_click(cx.listener(|this, _, _, cx| this.remove_selected(cx))),
                )
            })
            .child(
                tool("db-refresh", "refresh", "Refresh", cx).on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
            .child(
                tool("db-console", "db-console", "Open Query Console", cx)
                    .on_click(cx.listener(|this, _, _, cx| this.open_console_for_selected(cx))),
            )
            .child(self.view_button(cx))
            .when(self.selected_source().is_some_and(|id| self.connected.contains(&id)), |d| {
                d.child(
                    tool("db-disconnect", "db-disconnect", "Disconnect", cx)
                        .on_click(cx.listener(|this, _, _, cx| this.disconnect_selected(cx))),
                )
            });
        let rows = self.rows();
        let empty = rows.is_empty();
        let (marked, selection) = (&self.tree.marked, self.selection());
        let list = rows.into_iter().enumerate().map(|(i, row)| {
            let selected = self.selected.as_ref() == Some(&row.node) || marked.contains(&row.node);
            let node = row.node.clone();
            let toggle = row.node.clone();
            let context = row.node.clone();
            let drag = self.dragged(&row.node, &selection);
            let selector = row.selector.clone();
            div()
                .id(("db-row", i))
                .debug_selector(move || selector)
                .h(px(24.))
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .pl(px(8. + row.depth as f32 * 16.))
                .pr_2()
                .when(selected, |d| d.bg(p.selected))
                .when_some(row.tip, |d, tip| d.tooltip(theme::tooltip(tip)))
                .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
                .child(match row.expanded {
                    Some(open) => div()
                        .id(("db-twisty", i))
                        .child(icons::icon(if open { "chevron-down" } else { "chevron-right" }, px(16.), cx))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle(toggle.clone(), cx)
                        }))
                        .into_any_element(),
                    None => div().w(px(16.)).into_any_element(),
                })
                .child(icons::icon(row.icon, px(16.), cx))
                .child(div().whitespace_nowrap().child(row.label))
                .when_some(row.detail, |d, detail| {
                    d.child(div().text_color(p.fg_muted).whitespace_nowrap().overflow_hidden().child(detail))
                })
                .child(div().flex_1())
                .when_some(row.size, |d, size| d.child(div().flex_none().text_color(p.fg_muted).child(size)))
                .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                    let held = e.modifiers();
                    this.pick(node.clone(), held.secondary(cx), held.shift, cx);
                    window.focus(&this.focus, cx);
                    if e.click_count() >= 2 && !held.secondary(cx) && !held.shift {
                        this.open(&node, cx);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                        if !this.selection().contains(&context) {
                            this.pick(context.clone(), false, false, cx);
                        }
                        this.tree.menu = Some(e.position);
                        this.tree.plugin = this.plugin_entries(&context, cx);
                        window.focus(&this.focus, cx);
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .when_some(drag, |d, drag| d.on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone())))
        });
        div()
            .id("database-panel")
            .key_context("DatabasePanel")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_action(cx.listener(|this, _: &DropObjects, window, cx| this.ask_drop(window, cx)))
            .on_action(cx.listener(|this, _: &GoToDdl, _, cx| this.open_ddl(cx)))
            .on_action(cx.listener(|this, _: &RunSqlScript, window, cx| this.ask_script(window, cx)))
            .on_action(cx.listener(|this, _: &ShowTableSizes, _, cx| this.toggle_sizes(cx)))
            .on_action(cx.listener(|this, _: &GroupByPrefix, _, cx| this.toggle_prefix_groups(cx)))
            .on_action(cx.listener(|this, _: &NaturalOrder, _, cx| this.toggle_natural_order(cx)))
            .size_full()
            .flex()
            .flex_col()
            .text_size(metrics::fs_ui())
            .text_color(p.fg)
            .child(toolbar)
            .when_some(self.error.clone(), |d, e| {
                d.child(div().debug_selector(|| "db-error".into()).px_3().py_1().text_color(p.danger).child(e))
            })
            .child(
                div()
                    .id("db-tree")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.tree.scroll)
                    .children(list)
                    .when(empty, |d| {
                        d.child(div().p_3().text_color(p.fg_muted).child(crate::app::locale::text(
                            "Add a SQLite file, or a PostgreSQL, MySQL, SQL Server or MongoDB server with Network.",
                        )))
                    }),
            )
            .children(self.script_progress(cx))
            .children(self.tree_menu(cx))
            .children(self.view_menu(cx))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_partition_is_grouped_only_under_a_listed_table() {
        let table = |name: &str, parent: Option<&str>, kind| TableInfo {
            name: name.into(),
            kind,
            comment: None,
            parent: parent.map(Into::into),
        };
        let tables = [
            table("orders", None, DbTableKind::Table),
            table("orders_2024", Some("a.b.orders"), DbTableKind::Table),
            table("away", Some("other.orders"), DbTableKind::Table),
            table("hidden", Some("a.b.gone"), DbTableKind::Table),
        ];
        let parents: Vec<_> = tables.iter().map(|t| parent_of("a.b", t, &tables)).collect();
        assert_eq!(parents, [None, Some("orders"), None, None]);
    }

    #[test]
    fn sizes_and_defaults_read_short() {
        assert_eq!(size_text(512), "512 B");
        assert_eq!(size_text(8192), "8 KB");
        assert_eq!(size_text(13_107_200), "12.5 MB");
        assert_eq!(size_text(300 * 1024 * 1024), "300 MB");
        let mut c = ColumnInfo {
            name: "id".into(),
            data_type: "bigint".into(),
            nullable: false,
            default: None,
            primary_key: true,
            comment: None,
            default_constraint: None,
        };
        assert_eq!(column_detail(&c), "bigint");
        c.default = Some("nextval('s')".into());
        assert_eq!(column_detail(&c), "bigint = nextval('s')");
        assert_eq!(column_comment(&c), None);
        c.comment = Some(" the order's\n number ".into());
        assert_eq!(column_comment(&c).as_deref(), Some("the order's number"));
        assert_eq!(clip("the order's number", 11), "the order'\u{2026}");
        assert_eq!(clip("short", 5), "short");
    }
}
