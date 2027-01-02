//! View Options of the Database tree: the order of a schema's tables and views, and groups of names that start the same.

use super::*;
use crate::ui::ctxpop::{self, Row as MenuRow};
use std::cmp::Ordering;

const NATURAL_KEY: &str = "db-natural-order";
const PREFIX_KEY: &str = "db-group-by-prefix";

pub(super) struct ViewOptions {
    pub natural: bool,
    pub by_prefix: bool,
    menu: Option<Point<Pixels>>,
}

impl ViewOptions {
    /// What was picked last, else natural order and no groups.
    pub(super) fn load(data: &Path) -> Self {
        let on = |key: &str, default: bool| crate::app::session::ui_load(data, key).unwrap_or(default);
        Self { natural: on(NATURAL_KEY, true), by_prefix: on(PREFIX_KEY, false), menu: None }
    }
}

/// Names ignoring case, with `t2` before `t10`.
fn natural(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a, b);
    loop {
        let (Some(c), Some(d)) = (x.chars().next(), y.chars().next()) else {
            return x.len().cmp(&y.len()).then_with(|| a.cmp(b));
        };
        let order = if c.is_ascii_digit() && d.is_ascii_digit() {
            let digits = |s: &str| s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
            let ((n, rest_x), (m, rest_y)) = (x.split_at(digits(x)), y.split_at(digits(y)));
            (x, y) = (rest_x, rest_y);
            let (n, m) = (n.trim_start_matches('0'), m.trim_start_matches('0'));
            n.len().cmp(&m.len()).then_with(|| n.cmp(m))
        } else {
            (x, y) = (&x[c.len_utf8()..], &y[d.len_utf8()..]);
            c.to_lowercase().cmp(d.to_lowercase())
        };
        if order != Ordering::Equal {
            return order;
        }
    }
}

/// The start of `name` that tables are grouped by: up to and including its first `_`, `-` or `$`. `None` when it has
/// none, or nothing after it.
fn prefix(name: &str) -> Option<&str> {
    let length = name.find(['_', '-', '$'])? + 1;
    (length < name.len()).then(|| &name[..length])
}

/// What a schema lists: a table, or the tables whose names start with the same prefix.
pub(super) enum Entry<'a> {
    Table(&'a TableInfo),
    Group(&'a str, Vec<&'a TableInfo>),
}

/// Two and more tables of one prefix as a group, where the first of them was.
fn grouped<'a>(tables: Vec<&'a TableInfo>) -> Vec<Entry<'a>> {
    let mut groups: HashMap<&str, Vec<&'a TableInfo>> = HashMap::new();
    for t in &tables {
        if let Some(p) = prefix(&t.name) {
            groups.entry(p).or_default().push(t);
        }
    }
    groups.retain(|_, members| members.len() > 1);
    let mut out = Vec::new();
    for t in tables {
        match prefix(&t.name) {
            Some(p) if groups.contains_key(p) => out.push(Entry::Group(p, groups.remove(p).unwrap_or_default())),
            Some(p) if out.iter().any(|e| matches!(e, Entry::Group(q, _) if *q == p)) => {}
            _ => out.push(Entry::Table(t)),
        }
    }
    out
}

impl DatabasePanel {
    /// `tables` of a schema in the order of the tree. The rows are made on every frame, so sorting happens once, when
    /// the tables arrive or the option changes.
    pub(super) fn arrange(&self, mut tables: Vec<TableInfo>) -> Vec<TableInfo> {
        if self.view.natural {
            tables.sort_by(|a, b| natural(&a.name, &b.name));
        }
        tables
    }

    pub(super) fn entries<'a>(&self, top: Vec<&'a TableInfo>) -> Vec<Entry<'a>> {
        if self.view.by_prefix { grouped(top) } else { top.into_iter().map(Entry::Table).collect() }
    }

    /// The group that holds `table`, one of `top`.
    pub(super) fn group_of(&self, table: &str, top: Vec<&TableInfo>) -> Option<String> {
        let p = prefix(table).filter(|_| self.view.by_prefix)?;
        (top.iter().filter(|t| prefix(&t.name) == Some(p)).count() > 1).then(|| p.to_owned())
    }

    /// Schema Objects by Prefix.
    pub fn toggle_prefix_groups(&mut self, cx: &mut Context<Self>) {
        self.view.by_prefix = !self.view.by_prefix;
        crate::app::session::ui_store(&self.backend.dirs.data, PREFIX_KEY, &self.view.by_prefix);
        // What was open or selected stays in sight: a group around it opens, and one that is gone gives way to its schema.
        let kept: Vec<Node> = self.expanded.iter().chain(&self.selected).cloned().collect();
        for node in kept {
            let mut at = Some(node);
            while let Some(node) = at {
                at = self.listed_under(&node);
                if let Some(group @ Node::Prefix(..)) = &at {
                    self.expanded.insert(group.clone());
                }
            }
        }
        if !self.view.by_prefix {
            self.expanded.retain(|n| !matches!(n, Node::Prefix(..)));
            if let Some(Node::Prefix(id, schema, _)) = &self.selected {
                self.selected = Some(Node::Schema(id.clone(), schema.clone()));
            }
            self.tree.unmark(|n| matches!(n, Node::Prefix(..)));
        }
        cx.notify();
    }

    /// Use Natural Order When Sorting: `t2` before `t10`, ignoring case, instead of the order of the database.
    pub fn toggle_natural_order(&mut self, cx: &mut Context<Self>) {
        self.view.natural = !self.view.natural;
        crate::app::session::ui_store(&self.backend.dirs.data, NATURAL_KEY, &self.view.natural);
        if self.view.natural {
            let tables = std::mem::take(&mut self.tables);
            self.tables = tables.into_iter().map(|(k, t)| (k, self.arrange(t))).collect();
        } else {
            for (id, schema) in self.tables.keys().cloned().collect::<Vec<_>>() {
                self.load_tables(id, schema, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn view_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        grid::tool_button("db-view-options", "eye", "View Options", cx).on_click(cx.listener(
            |this, e: &ClickEvent, _, cx| {
                this.view.menu = Some(e.position());
                cx.notify();
            },
        ))
    }

    pub(super) fn view_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let at = self.view.menu?;
        let rows = [
            MenuRow::item(0, "Schema Objects by Prefix").active(self.view.by_prefix),
            MenuRow::item(1, "Use Natural Order When Sorting").active(self.view.natural),
            MenuRow::Sep,
            MenuRow::item(2, "Show Table Sizes").active(self.tree.show_sizes),
        ];
        let (pick, close) = (cx.entity(), cx.entity());
        let menu = ctxpop::menu(
            "db-view",
            at,
            &rows,
            move |i| {
                let panel = pick.clone();
                Box::new(move |_, window, cx| {
                    panel.update(cx, |this, cx| {
                        this.view.menu = None;
                        window.focus(&this.focus, cx);
                        match i {
                            0 => this.toggle_prefix_groups(cx),
                            1 => this.toggle_natural_order(cx),
                            _ => this.toggle_sizes(cx),
                        }
                    })
                })
            },
            move |_, cx| {
                close.update(cx, |this, cx| {
                    this.view.menu = None;
                    cx.notify()
                })
            },
            cx,
        );
        Some(menu.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn shown(names: &[&str]) -> Vec<String> {
        let tables: Vec<TableInfo> = names
            .iter()
            .map(|n| TableInfo { name: (*n).into(), kind: ide_db::DbTableKind::Table, comment: None, parent: None })
            .collect();
        grouped(tables.iter().collect())
            .iter()
            .map(|e| match e {
                Entry::Table(t) => t.name.clone(),
                Entry::Group(p, members) => {
                    format!("{p}: {}", members.iter().map(|t| t.name.as_str()).collect::<Vec<_>>().join(" "))
                }
            })
            .collect()
    }

    #[test]
    fn names_group_by_what_is_before_the_first_separator() {
        for (name, expected) in [
            ("account_users_old", Some("account_")),
            ("order-items", Some("order-")),
            ("sys$jobs", Some("sys$")),
            ("customers", None),
            ("account_", None),
            ("_internal", Some("_")),
        ] {
            assert_eq!(prefix(name), expected, "{name}");
        }
        assert_eq!(
            shown(&["products", "order_refunds", "customers", "order_items", "order_", "single_one"]),
            ["products", "order_: order_refunds order_items", "customers", "order_", "single_one"]
        );
    }

    #[test]
    fn natural_order_is_on_until_it_is_turned_off() {
        let dir = tempfile::tempdir().unwrap();
        let natural = || ViewOptions::load(dir.path()).natural;
        assert!(natural(), "nothing stored");
        crate::app::session::ui_store(dir.path(), "db-table-sizes", &true);
        assert!(natural(), "stored by a version without the option");
        for picked in [false, true] {
            crate::app::session::ui_store(dir.path(), NATURAL_KEY, &picked);
            assert_eq!(natural(), picked);
        }
    }

    #[test]
    fn natural_order_counts_numbers_and_ignores_case() {
        let mut names = ["t10", "T2", "t1", "b", "A", "t02", "t", "t2x"];
        names.sort_by(|a, b| natural(a, b));
        assert_eq!(names, ["A", "b", "t", "t1", "T2", "t02", "t2x", "t10"]);
        let mut names = ["Zebra", "item10", "apple", "item2", "Banana", "item1"];
        names.sort_by(|a, b| natural(a, b));
        assert_eq!(names, ["apple", "Banana", "item1", "item2", "item10", "Zebra"]);
    }
}
